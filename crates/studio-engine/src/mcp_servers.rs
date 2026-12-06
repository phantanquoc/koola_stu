//! MCP server NGOÀI mà người dùng khai báo cho agent (khác `mcp.rs`: MCP server của chính studio).
//!
//! Hai tầng: dùng chung (`mcp.toml` cạnh thư mục agent của người dùng) và theo project (`[mcp.<tên>]` + `mcp_off` trong
//! `projects/<slug>.toml`). Giá trị bí mật (header, biến môi trường) không bao giờ vào TOML hay DB: chúng nằm trong
//! `SecretStore` (keyring của hệ điều hành ở app/CLI) với tên tài khoản `mcp/<global|project:SLUG>/<server>/<header|env>/<KEY>`.
//! Lúc chạy, `resolve_mcp` ghép giá trị lại thành `ExternalMcp` trong `RunRequest`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use studio_core::mcp::{
    McpCandidate, check_unique, expand_vars, parse_claude_mcp_command, parse_mcp_json, parse_shared, serialize_project_fragment,
    serialize_shared, validate_name,
};
use studio_core::{AgentDef, ExternalMcp, McpServerDef, McpServerState, McpSource, McpTransport, ProjectDef, RuntimeKind};
use toml_edit::DocumentMut;

use crate::{Engine, EngineConfig};

// ---------------------------------------------------------------------------------------------------------------------
// Kho bí mật

/// Nơi giữ giá trị bí mật. App và CLI cắm bản keyring; test và mặc định dùng `MemorySecretStore`.
/// Tên tài khoản: `mcp/<global|project:SLUG>/<server>/<header|env>/<KEY>` (tên dịch vụ là việc của bản keyring).
pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn set(&self, account: &str, value: &str) -> Result<()>;
    /// Xoá; không có tài khoản đó thì vẫn `Ok`.
    fn delete(&self, account: &str) -> Result<()>;
}

/// Kho bí mật trong bộ nhớ (mất khi tắt chương trình).
#[derive(Default)]
pub struct MemorySecretStore {
    /// Khoá đã chuẩn hoá (chữ thường nếu `fold`) -> (tên tài khoản gốc, giá trị).
    map: Mutex<HashMap<String, (String, String)>>,
    /// Mô phỏng Windows Credential Manager: tên tài khoản không phân biệt hoa thường.
    fold: bool,
}

impl MemorySecretStore {
    /// Kho mà tên tài khoản không phân biệt hoa thường (như Credential Manager), để test các đường đổi tên chỉ khác hoa thường.
    pub fn case_insensitive() -> Self {
        MemorySecretStore { map: Mutex::default(), fold: true }
    }

    fn norm(&self, account: &str) -> String {
        if self.fold { account.to_lowercase() } else { account.to_string() }
    }

    /// Tên mọi tài khoản đang có (đã sắp xếp), để test kiểm không sót bí mật.
    pub fn accounts(&self) -> Vec<String> {
        let mut v: Vec<String> = self.map.lock().unwrap().values().map(|(a, _)| a.clone()).collect();
        v.sort();
        v
    }
}

impl std::fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemorySecretStore").field("accounts", &self.accounts()).finish()
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, account: &str) -> Result<Option<String>> {
        Ok(self.map.lock().unwrap().get(&self.norm(account)).map(|(_, v)| v.clone()))
    }

    fn set(&self, account: &str, value: &str) -> Result<()> {
        self.map.lock().unwrap().insert(self.norm(account), (account.to_string(), value.to_string()));
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        self.map.lock().unwrap().remove(&self.norm(account));
        Ok(())
    }
}

/// Giao dịch bí mật cho một lần lưu: ghi giá trị mới trước (nhớ giá trị cũ để hoàn lại), việc xoá bí mật cũ hoãn tới khi file
/// cấu hình đã ghi xong. File lỗi thì `rollback` trả mọi thứ về như cũ; file xong thì `commit` mới xoá.
struct SecretTxn {
    store: Arc<dyn SecretStore>,
    /// (tài khoản, giá trị trước đó) theo thứ tự ghi.
    undo: Vec<(String, Option<String>)>,
    deferred_delete: Vec<String>,
}

impl SecretTxn {
    fn new(store: Arc<dyn SecretStore>) -> Self {
        SecretTxn { store, undo: Vec::new(), deferred_delete: Vec::new() }
    }

    fn set(&mut self, account: &str, value: &str) -> Result<()> {
        // Chỉ giá trị chắc chắn không cứu được (mất một đoạn của bí mật dài) mới coi như không có: không được chặn việc ghi đè,
        // nếu không người dùng chỉ còn cách xoá cả server; hoàn lại sẽ để tài khoản đó trống. Mọi lỗi đọc khác (ví dụ keyring
        // lỗi tạm thời trên giá trị còn tốt) làm thao tác thất bại trước khi ghi gì, để không mất bí mật đang dùng được.
        let prev = match self.store.get(account) {
            Ok(v) => v,
            Err(e) if e.downcast_ref::<crate::chunked::MissingChunk>().is_some() => {
                tracing::warn!("giá trị cũ của bí mật MCP '{account}' đã mất đoạn, sẽ ghi đè: {e:#}");
                None
            }
            Err(e) => return Err(e),
        };
        // Ghi nhớ để hoàn lại TRƯỚC khi ghi: ghi dở (kho lỗi giữa chừng) vẫn được rollback về giá trị cũ.
        self.undo.push((account.to_string(), prev));
        self.store.set(account, value)
    }

    fn defer_delete(&mut self, account: String) {
        self.deferred_delete.push(account);
    }

    /// Hoàn lại các lần ghi (cố hết sức, lỗi chỉ ghi log).
    fn rollback(self) {
        for (account, prev) in self.undo.into_iter().rev() {
            let r = match prev {
                Some(v) => self.store.set(&account, &v),
                None => self.store.delete(&account),
            };
            if let Err(e) = r {
                tracing::warn!("không hoàn lại được bí mật MCP '{account}' sau khi ghi cấu hình lỗi: {e:#}");
            }
        }
    }

    /// Xoá các bí mật cũ. Bỏ qua tài khoản trùng (không phân biệt hoa thường) với tài khoản vừa ghi: trên Windows chúng là
    /// cùng một credential nên xoá sẽ mất giá trị mới.
    fn commit(self) {
        for a in &self.deferred_delete {
            if self.undo.iter().any(|(w, _)| w.to_lowercase() == a.to_lowercase()) {
                continue;
            }
            if let Err(e) = self.store.delete(a) {
                tracing::warn!("không xoá được bí mật MCP cũ '{a}': {e:#}");
            }
        }
    }
}

/// Tra biến môi trường tiến trình (đổi được để test).
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Trạng thái MCP của engine: kho bí mật, đường dẫn cấu hình Claude Code CLI, tra biến môi trường, khoá sửa file.
pub(crate) struct McpState {
    secrets: RwLock<Arc<dyn SecretStore>>,
    claude_config: RwLock<PathBuf>,
    env: RwLock<EnvLookup>,
    edit: Mutex<()>,
}

impl McpState {
    pub(crate) fn new() -> Self {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        McpState {
            secrets: RwLock::new(Arc::new(MemorySecretStore::default())),
            claude_config: RwLock::new(home.join(".claude.json")),
            env: RwLock::new(Arc::new(|name| std::env::var(name).ok())),
            edit: Mutex::new(()),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Kiểu dữ liệu cho giao diện

/// Tầng của một server: dùng chung hoặc theo một project (mã project).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpScope {
    Shared,
    Project(String),
}

/// Sửa một giá trị bí mật: để trống giữ nguyên, hoặc đặt giá trị mới.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretEdit {
    #[default]
    Keep,
    Set(String),
}

impl std::fmt::Debug for SecretEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SecretEdit::Keep => f.write_str("Keep"),
            SecretEdit::Set(_) => f.write_str("Set(***)"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SecretField {
    pub key: String,
    #[serde(default)]
    pub edit: SecretEdit,
}

/// Form thêm/sửa một server. `original_name` khác `name` nghĩa là đổi tên.
#[derive(Debug, Clone, Deserialize)]
pub struct McpServerInput {
    pub name: String,
    #[serde(default)]
    pub original_name: Option<String>,
    /// `http` | `sse` | `stdio`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub headers: Vec<SecretField>,
    #[serde(default)]
    pub env: Vec<SecretField>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub always_load: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTier {
    Shared,
    Project,
}

/// Một dòng trong danh sách (không bao giờ có giá trị bí mật).
#[derive(Debug, Clone, Serialize)]
pub struct McpServerItem {
    pub def: McpServerDef,
    pub tier: McpTier,
    /// Server dùng chung bị project tắt (`mcp_off`) thì `false`; mọi trường hợp khác `true`.
    pub enabled: bool,
    /// Hai nghĩa tuỳ tầng (chỉ có khi liệt kê trong phạm vi một project, ở phạm vi dùng chung luôn `false`):
    /// - dòng dùng chung (`tier = shared`): bị một server của project cùng tên đè lên (nên không còn hiệu lực trong project);
    /// - dòng của project (`tier = project`): đang đè lên một server dùng chung cùng tên.
    pub overridden: bool,
    /// Khoá header/env chưa có giá trị trong kho bí mật.
    pub missing_secrets: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SaveMcpResult {
    pub item: McpServerItem,
    pub warnings: Vec<String>,
}

/// Một server tìm thấy ở nguồn nhập. Không mang giá trị bí mật (chúng không đi qua giao diện).
#[derive(Debug, Clone, Serialize)]
pub struct ImportCandidate {
    pub name: String,
    pub source: McpSource,
    /// Khai báo (chỉ tên khoá header/env); `None` khi mục hỏng.
    pub def: Option<McpServerDef>,
    /// Đã có server cùng tên trong tầng đang xét.
    pub exists: bool,
    /// Chỉ có nghĩa ở phạm vi project: có server dùng chung cùng tên (không phân biệt hoa thường) sẽ bị server này đè lên.
    pub overrides_shared: bool,
    pub warnings: Vec<String>,
    /// Lý do mục này không nhập được (ví dụ tên `studio`, loại không hỗ trợ).
    pub error: Option<String>,
}

/// Các server của một nguồn nhập; `error` khi không đọc được nguồn đó (các nguồn khác vẫn dùng được).
#[derive(Debug, Clone, Serialize)]
pub struct ImportGroup {
    pub source: McpSource,
    pub label: String,
    pub candidates: Vec<ImportCandidate>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportOutcome {
    Imported,
    Updated,
    Skipped,
    /// Chỉ khi nhập lại: server không còn trong nguồn (vẫn giữ nguyên).
    Missing,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    pub name: String,
    pub outcome: ImportOutcome,
    pub reason: Option<String>,
}

fn result(name: &str, outcome: ImportOutcome, reason: Option<String>) -> ImportResult {
    ImportResult { name: name.to_string(), outcome, reason }
}

/// Kết quả phần đồng bộ của việc kiểm kết nối.
enum ProbePrep {
    /// Không cần (hoặc chưa thể) chạy thăm dò: đã có kết quả.
    Skipped(McpServerState),
    Ready { name: String, ext: ExternalMcp, cwd: Option<PathBuf> },
}

/// Server đã sẵn sàng cho một lượt chạy, kèm những server bị bỏ qua (kèm lý do).
pub(crate) struct McpResolved {
    pub servers: BTreeMap<String, ExternalMcp>,
    pub skipped: Vec<McpServerState>,
}

// ---------------------------------------------------------------------------------------------------------------------
// Hàm phụ

fn scope_key(scope: &McpScope) -> String {
    match scope {
        McpScope::Shared => "global".into(),
        McpScope::Project(slug) => format!("project:{slug}"),
    }
}

fn account(scope_key: &str, server: &str, kind: &str, key: &str) -> String {
    format!("mcp/{scope_key}/{server}/{kind}/{key}")
}

/// Mọi tài khoản bí mật của một server.
fn accounts_of(scope_key: &str, def: &McpServerDef) -> Vec<String> {
    let headers = def.header_keys.iter().map(|k| account(scope_key, &def.name, "header", k));
    let env = def.env_keys.iter().map(|k| account(scope_key, &def.name, "env", k));
    headers.chain(env).collect()
}

fn source_label(source: McpSource) -> &'static str {
    match source {
        McpSource::ClaudeUser => "Claude Code CLI (người dùng)",
        McpSource::ClaudeLocal => "Claude Code CLI (project này)",
        McpSource::McpJson => ".mcp.json của repo",
        McpSource::Manual => "nhập tay",
    }
}

fn norm_path(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// Tên các server trong `<repo>/.mcp.json` (rỗng nếu không có hoặc không đọc được).
pub(crate) fn mcp_json_names(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join(".mcp.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
    v.get("mcpServers").and_then(|s| s.as_object()).map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

fn paste_entries(text: &str, name: Option<&str>) -> Result<Vec<(String, std::result::Result<McpCandidate, String>)>> {
    let t = text.trim();
    if t.is_empty() {
        bail!("chưa dán nội dung");
    }
    if matches!(t.split_whitespace().next(), Some("claude" | "mcp")) {
        let mut c = parse_claude_mcp_command(t)?;
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
            validate_name(n)?;
            c.def.name = n.to_string();
        }
        return Ok(vec![(c.def.name.clone(), Ok(c))]);
    }
    parse_mcp_json(t, name.map(str::trim).filter(|n| !n.is_empty()))
}

fn transport_from_input(input: &McpServerInput) -> Result<McpTransport> {
    let text = |v: &Option<String>| v.as_deref().map(str::trim).unwrap_or_default().to_string();
    Ok(match input.kind.trim().to_ascii_lowercase().as_str() {
        "http" => McpTransport::Http { url: text(&input.url) },
        "sse" => McpTransport::Sse { url: text(&input.url) },
        "stdio" => McpTransport::Stdio { command: text(&input.command), args: input.args.clone() },
        other => bail!("loại MCP server không hỗ trợ: {other:?} (chọn http, sse hoặc stdio)"),
    })
}

/// Tên đã có trong tầng chỉ khác `name` ở hoa thường (cùng một credential trên Windows nên không được cùng tồn tại).
fn case_clash<'a>(tier: &'a BTreeMap<String, McpServerDef>, name: &str) -> Option<&'a String> {
    tier.keys().find(|k| k.as_str() != name && k.eq_ignore_ascii_case(name))
}

fn case_clash_reason(tier: &BTreeMap<String, McpServerDef>, name: &str) -> String {
    let other = case_clash(tier, name).map(String::as_str).unwrap_or_default();
    format!("đã có MCP server tên '{other}' (tên không phân biệt hoa thường, '{name}' bị trùng)")
}

/// Tầng có server tên `name` không phân biệt hoa thường không (quy tắc đè giữa hai tầng).
fn has_name_ci(tier: &BTreeMap<String, McpServerDef>, name: &str) -> bool {
    tier.keys().any(|k| k.eq_ignore_ascii_case(name))
}

fn unique_keys(fields: &[SecretField], what: &str) -> Result<Vec<String>> {
    let mut keys: Vec<String> = Vec::new();
    for f in fields {
        let k = f.key.trim().to_string();
        if k.is_empty() {
            bail!("tên {what} không được rỗng");
        }
        if k.contains('#') {
            bail!("tên {what} '{k}' không được chứa ký tự '#' (dùng để đặt tên đoạn bí mật)");
        }
        // Không phân biệt hoa thường: tên tài khoản bí mật cũng không phân biệt (Windows Credential Manager).
        if keys.iter().any(|e| e.to_lowercase() == k.to_lowercase()) {
            bail!("{what} '{k}' bị trùng (không phân biệt hoa thường)");
        }
        keys.push(k);
    }
    Ok(keys)
}

// ---------------------------------------------------------------------------------------------------------------------

impl Engine {
    /// Cắm kho bí mật (app/CLI cắm bản keyring). Mặc định là kho trong bộ nhớ.
    pub fn set_secret_store(&self, store: Arc<dyn SecretStore>) {
        *self.mcp_state.secrets.write().unwrap() = store;
    }

    /// Đổi đường dẫn `~/.claude.json` (mặc định `<home>/.claude.json`); test dùng file tạm.
    pub fn set_claude_config_path(&self, path: PathBuf) {
        *self.mcp_state.claude_config.write().unwrap() = path;
    }

    /// Đổi cách tra biến môi trường khi khai triển `${VAR}` (mặc định: môi trường tiến trình); test dùng.
    pub fn set_env_lookup(&self, lookup: EnvLookup) {
        *self.mcp_state.env.write().unwrap() = lookup;
    }

    /// File `mcp.toml` dùng chung: cạnh thư mục agent của người dùng (dev `.studio/mcp.toml`).
    pub fn shared_mcp_path(&self) -> PathBuf {
        shared_path(&self.cfg)
    }

    fn secrets(&self) -> Arc<dyn SecretStore> {
        self.mcp_state.secrets.read().unwrap().clone()
    }

    /// Khoá sửa file cấu hình MCP (`mcp.toml` và phần mcp của file project). Ai ghi file project cũng phải giữ khoá này.
    pub(crate) fn edit_lock(&self) -> MutexGuard<'_, ()> {
        self.mcp_state.edit.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn read_shared(&self) -> Result<BTreeMap<String, McpServerDef>> {
        let path = self.shared_mcp_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => parse_shared(&text).with_context(|| format!("đọc {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(anyhow!("không đọc được {}: {e}", path.display())),
        }
    }

    fn project_def(&self, slug: &str) -> Result<ProjectDef> {
        self.load_projects()?.into_iter().find(|p| p.slug == slug).with_context(|| format!("không có project '{slug}'"))
    }

    fn load_tier(&self, scope: &McpScope) -> Result<BTreeMap<String, McpServerDef>> {
        match scope {
            McpScope::Shared => self.read_shared(),
            McpScope::Project(slug) => Ok(self.project_def(slug)?.mcp),
        }
    }

    /// Ghi lại một tầng. Tầng project chỉ đụng khoá `mcp` và `mcp_off`, giữ nguyên chú thích và khoá khác.
    fn write_tier(&self, scope: &McpScope, servers: &BTreeMap<String, McpServerDef>) -> Result<()> {
        match scope {
            McpScope::Shared => {
                let text = serialize_shared(servers)?;
                let path = self.shared_mcp_path();
                let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
                crate::catalog::write_atomic(dir, "mcp.toml", &text)
            }
            McpScope::Project(slug) => {
                let off = self.project_def(slug)?.mcp_off;
                self.write_project_mcp(slug, servers, &off)
            }
        }
    }

    fn write_project_mcp(&self, slug: &str, servers: &BTreeMap<String, McpServerDef>, off: &[String]) -> Result<()> {
        let file = self.project_file(slug);
        let text = std::fs::read_to_string(&file).with_context(|| format!("đọc {}", file.display()))?;
        let mut doc: DocumentMut = text.parse().with_context(|| format!("{} không phải TOML hợp lệ", file.display()))?;
        let frag: DocumentMut = serialize_project_fragment(servers, off)?.parse().context("phần mcp của project hỏng")?;
        for key in ["mcp_off", "mcp"] {
            doc.remove(key);
            if let Some(item) = frag.get(key) {
                doc.insert(key, item.clone());
            }
        }
        self.write_project(slug, &doc.to_string())?;
        Ok(())
    }

    fn missing_secrets(&self, key: &str, def: &McpServerDef) -> Vec<String> {
        let store = self.secrets();
        let check = |kind: &str, k: &String| !matches!(store.get(&account(key, &def.name, kind, k)), Ok(Some(_)));
        def.header_keys.iter().filter(|k| check("header", k)).chain(def.env_keys.iter().filter(|k| check("env", k))).cloned().collect()
    }

    fn item(&self, key: &str, def: McpServerDef, tier: McpTier, enabled: bool, overridden: bool) -> McpServerItem {
        let missing_secrets = self.missing_secrets(key, &def);
        McpServerItem { def, tier, enabled, overridden, missing_secrets }
    }

    // ----- CRUD ------------------------------------------------------------------------------------------------------

    /// Danh sách server của một tầng. Tầng project có thêm server dùng chung (kèm cờ bật/tắt và cờ bị đè).
    pub fn list_mcp_servers(&self, scope: &McpScope) -> Result<Vec<McpServerItem>> {
        let _g = self.edit_lock();
        let mut out = Vec::new();
        match scope {
            McpScope::Shared => {
                for (_, def) in self.read_shared()? {
                    out.push(self.item("global", def, McpTier::Shared, true, false));
                }
            }
            McpScope::Project(slug) => {
                let project = self.project_def(slug)?;
                let shared = self.read_shared()?;
                for (name, def) in &shared {
                    let enabled = !project.mcp_off.contains(name);
                    let overridden = has_name_ci(&project.mcp, name);
                    out.push(self.item("global", def.clone(), McpTier::Shared, enabled, overridden));
                }
                let key = scope_key(scope);
                for (name, def) in project.mcp {
                    let overridden = has_name_ci(&shared, &name);
                    out.push(self.item(&key, def, McpTier::Project, true, overridden));
                }
            }
        }
        Ok(out)
    }

    /// Thêm hoặc sửa một server cùng việc sửa bí mật. Đổi tên = thêm tên mới rồi xoá tên cũ (kể cả bí mật cũ).
    pub fn save_mcp_server(&self, scope: &McpScope, input: McpServerInput) -> Result<SaveMcpResult> {
        let _g = self.edit_lock();
        let key = scope_key(scope);
        let store = self.secrets();
        let name = input.name.trim().to_string();
        let mut tier = self.load_tier(scope)?;

        let original = input.original_name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(String::from);
        let renamed_from = original.clone().filter(|o| *o != name);
        let old: Option<McpServerDef> = match &original {
            Some(o) => Some(tier.get(o).cloned().with_context(|| format!("không có MCP server '{o}' để sửa"))?),
            None => None,
        };
        // Tên mới không được trùng (không phân biệt hoa thường) với server khác; riêng tên gốc thì được (đổi hoa thường).
        let existing_names: Vec<String> = tier.keys().filter(|k| Some(*k) != original.as_ref()).cloned().collect();
        if renamed_from.is_some() || old.is_none() {
            check_unique(&name, &existing_names)?;
        }

        let header_keys = unique_keys(&input.headers, "header")?;
        let env_keys = unique_keys(&input.env, "biến môi trường")?;
        let def = McpServerDef {
            name: name.clone(),
            transport: transport_from_input(&input)?,
            header_keys,
            env_keys,
            read_only: input.read_only,
            always_load: input.always_load,
            source: old.as_ref().map_or(McpSource::Manual, |o| o.source),
        };
        let mut warnings = def.validate()?;
        for f in input.headers.iter().chain(&input.env) {
            if matches!(&f.edit, SecretEdit::Set(v) if v.is_empty()) {
                bail!("giá trị của '{}' đang rỗng; để trống ô để giữ nguyên giá trị cũ", f.key);
            }
        }

        // Thứ tự an toàn: (1) ghi bí mật mới/đã sửa, (2) ghi file TOML, (3) CHỈ SAU KHI file ghi xong mới xoá bí mật của
        // khoá bị bỏ / tên cũ. File lỗi thì hoàn lại (1) và bí mật cũ còn nguyên.
        let mut txn = SecretTxn::new(store);
        let src_name = renamed_from.as_deref().unwrap_or(&name);
        let kinds: [(&str, &Vec<SecretField>, &Vec<String>); 2] =
            [("header", &input.headers, &def.header_keys), ("env", &input.env, &def.env_keys)];
        let staged = (|| -> Result<()> {
            for (kind, fields, keys) in kinds {
                for (field, k) in fields.iter().zip(keys) {
                    let target = account(&key, &name, kind, k);
                    match &field.edit {
                        SecretEdit::Set(v) => txn.set(&target, v)?,
                        SecretEdit::Keep => {
                            let Some(old) = &old else { continue };
                            // Khoá cũ khớp chính xác, hoặc chỉ khác hoa thường (cùng một credential trên Windows).
                            let old_keys = if kind == "header" { &old.header_keys } else { &old.env_keys };
                            let Some(src_key) = old_keys.iter().find(|o| *o == k).or_else(|| old_keys.iter().find(|o| o.to_lowercase() == k.to_lowercase()))
                            else {
                                continue;
                            };
                            let from = account(&key, src_name, kind, src_key);
                            if from == target {
                                continue;
                            }
                            if let Some(v) = txn.store.get(&from)? {
                                txn.set(&target, &v)?;
                            }
                        }
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = staged {
            txn.rollback();
            return Err(e);
        }
        if let Some(old) = &old {
            if renamed_from.is_none() {
                // Khoá bị bỏ khỏi form: xoá bí mật của nó (cùng tên server).
                for k in old.header_keys.iter().filter(|k| !def.header_keys.contains(k)) {
                    txn.defer_delete(account(&key, &name, "header", k));
                }
                for k in old.env_keys.iter().filter(|k| !def.env_keys.contains(k)) {
                    txn.defer_delete(account(&key, &name, "env", k));
                }
            } else {
                // Đổi tên: mọi bí mật của tên cũ (commit bỏ qua tài khoản trùng tên mới không phân biệt hoa thường).
                for a in accounts_of(&key, old) {
                    txn.defer_delete(a);
                }
            }
        }

        if let Some(from) = &renamed_from {
            tier.remove(from);
        }
        tier.insert(name.clone(), def.clone());
        if let Err(e) = self.write_tier(scope, &tier) {
            txn.rollback();
            return Err(e);
        }
        txn.commit();
        if let (McpScope::Shared, Some(from)) = (scope, &renamed_from) {
            warnings.extend(self.rename_in_mcp_off(from, Some(&name)));
        }

        let missing = self.missing_secrets(&key, &def);
        if !missing.is_empty() {
            warnings.push(format!("chưa có giá trị cho: {}; server sẽ bị bỏ qua khi chạy cho tới khi nhập đủ", missing.join(", ")));
        }
        let (tier_kind, overridden) = match scope {
            McpScope::Shared => (McpTier::Shared, false),
            McpScope::Project(_) => {
                let shared = self.read_shared().unwrap_or_default();
                let over = shared.values().find(|d| d.name.eq_ignore_ascii_case(&name));
                if let Some(sd) = over.filter(|sd| sd.read_only && !def.read_only) {
                    warnings.push(format!(
                        "đè server dùng chung '{}' đang chỉ đọc nhưng bản của project không chỉ đọc: vai không có Write/Edit sẽ mất server này",
                        sd.name
                    ));
                }
                (McpTier::Project, over.is_some())
            }
        };
        Ok(SaveMcpResult { item: McpServerItem { def, tier: tier_kind, enabled: true, overridden, missing_secrets: missing }, warnings })
    }

    /// Xoá một server và mọi bí mật của nó. Xoá server dùng chung cũng gỡ tên đó khỏi `mcp_off` của mọi project.
    /// Trả về cảnh báo (không chặn): việc cập nhật `mcp_off` của project nào đó thất bại.
    pub fn delete_mcp_server(&self, scope: &McpScope, name: &str) -> Result<Vec<String>> {
        let _g = self.edit_lock();
        let mut tier = self.load_tier(scope)?;
        let def = tier.remove(name).with_context(|| format!("không có MCP server '{name}'"))?;
        self.write_tier(scope, &tier)?;
        let mut txn = SecretTxn::new(self.secrets());
        for a in accounts_of(&scope_key(scope), &def) {
            txn.defer_delete(a);
        }
        txn.commit();
        let warnings = if matches!(scope, McpScope::Shared) { self.rename_in_mcp_off(name, None) } else { Vec::new() };
        Ok(warnings)
    }

    /// Sau khi server dùng chung đổi tên (`to = Some`) hoặc bị xoá (`to = None`): sửa `mcp_off` của mọi project (giữ chú thích
    /// nhờ toml_edit). Phải gọi khi đang giữ `edit_lock`. Lỗi không chặn (server dùng chung đã đổi xong) mà trả về dạng cảnh báo
    /// để người dùng biết project nào còn tên cũ trong `mcp_off`.
    fn rename_in_mcp_off(&self, from: &str, to: Option<&str>) -> Vec<String> {
        let mut warnings = Vec::new();
        let projects = match self.load_projects() {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!("không đọc được danh sách project để cập nhật mcp_off cho '{from}': {e:#}");
                warnings.push(format!("không đọc được danh sách project để cập nhật mcp_off cho '{from}': {e:#}"));
                return warnings;
            }
        };
        for p in projects.iter().filter(|p| p.mcp_off.iter().any(|n| n == from)) {
            if let Err(e) = self.edit_mcp_off(&p.slug, from, to) {
                tracing::warn!(project = %p.slug, "không cập nhật được mcp_off cho '{from}': {e:#}");
                warnings.push(format!("project '{}': không cập nhật được mcp_off cho '{from}': {e:#}", p.slug));
            }
        }
        warnings
    }

    fn edit_mcp_off(&self, slug: &str, from: &str, to: Option<&str>) -> Result<()> {
        let file = self.project_file(slug);
        let text = std::fs::read_to_string(&file).with_context(|| format!("đọc {}", file.display()))?;
        let mut doc: DocumentMut = text.parse().with_context(|| format!("{} không phải TOML hợp lệ", file.display()))?;
        let Some(arr) = doc.get_mut("mcp_off").and_then(|i| i.as_array_mut()) else { return Ok(()) };
        let already = to.is_some_and(|t| arr.iter().any(|v| v.as_str() == Some(t)));
        let Some(pos) = arr.iter().position(|v| v.as_str() == Some(from)) else { return Ok(()) };
        match to {
            Some(t) if !already => {
                arr.replace(pos, t);
            }
            _ => {
                arr.remove(pos);
            }
        }
        if arr.is_empty() {
            doc.remove("mcp_off");
        }
        self.write_project(slug, &doc.to_string())?;
        Ok(())
    }

    /// Đặt danh sách server dùng chung mà project tắt. Chỉ nhận tên server dùng chung đang có.
    pub fn set_mcp_off(&self, project: &str, names: &[String]) -> Result<Vec<String>> {
        let _g = self.edit_lock();
        let current = self.project_def(project)?;
        let shared = self.read_shared()?;
        let mut off: Vec<String> = Vec::new();
        for n in names {
            if !shared.contains_key(n) {
                bail!("không có MCP server dùng chung '{n}' để tắt");
            }
            if !off.contains(n) {
                off.push(n.clone());
            }
        }
        self.write_project_mcp(project, &current.mcp, &off)?;
        Ok(off)
    }

    /// Xoá bí mật của mọi server project (khi gỡ project). Lỗi chỉ ghi log: file project đã gỡ rồi.
    pub(crate) fn delete_project_secrets(&self, project: &ProjectDef) {
        let store = self.secrets();
        let key = format!("project:{}", project.slug);
        for def in project.mcp.values() {
            for a in accounts_of(&key, def) {
                if let Err(e) = store.delete(&a) {
                    tracing::warn!(project = %project.slug, "không xoá được bí mật MCP của project: {e:#}");
                }
            }
        }
    }

    // ----- Nhập --------------------------------------------------------------------------------------------------------

    fn read_claude_config(&self) -> Result<serde_json::Value> {
        let path = self.mcp_state.claude_config.read().unwrap().clone();
        let text = std::fs::read_to_string(&path)
            .map_err(|e| anyhow!("Không đọc được cấu hình Claude Code CLI: {}: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| anyhow!("Không đọc được cấu hình Claude Code CLI: {} không phải JSON hợp lệ: {e}", path.display()))
    }

    fn scope_repo(&self, scope: &McpScope) -> Result<Option<PathBuf>> {
        match scope {
            McpScope::Shared => Ok(None),
            McpScope::Project(slug) => Ok(self.project_def(slug)?.repo),
        }
    }

    /// Đọc các server của một nguồn. `Err` khi không đọc được nguồn; từng mục hỏng nằm trong `Err` của mục đó.
    fn read_source(&self, scope: &McpScope, source: McpSource) -> Result<Vec<(String, std::result::Result<McpCandidate, String>)>> {
        let mut entries = match source {
            McpSource::ClaudeUser => {
                let v = self.read_claude_config()?;
                let servers = v.get("mcpServers").cloned().unwrap_or_else(|| json!({}));
                parse_mcp_json(&json!({ "mcpServers": servers }).to_string(), None)?
            }
            McpSource::ClaudeLocal => {
                let Some(repo) = self.scope_repo(scope)? else { bail!("chỉ project có repo mới có cấu hình Claude Code riêng") };
                let v = self.read_claude_config()?;
                let want = norm_path(&repo.to_string_lossy());
                let servers = v
                    .get("projects")
                    .and_then(|p| p.as_object())
                    .and_then(|o| o.iter().find(|(k, _)| norm_path(k) == want).map(|(_, e)| e))
                    .and_then(|e| e.get("mcpServers").cloned())
                    .unwrap_or_else(|| json!({}));
                parse_mcp_json(&json!({ "mcpServers": servers }).to_string(), None)?
            }
            McpSource::McpJson => {
                let Some(repo) = self.scope_repo(scope)? else { bail!("chỉ project có repo mới có .mcp.json") };
                let path = repo.join(".mcp.json");
                let text = match std::fs::read_to_string(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("Repo không có .mcp.json"),
                    other => other.map_err(|e| anyhow!("không đọc được {}: {e}", path.display()))?,
                };
                parse_mcp_json(&text, None).with_context(|| format!("{}", path.display()))?
            }
            McpSource::Manual => bail!("server nhập tay không có nguồn để nhập"),
        };
        for (_, c) in &mut entries {
            if let Ok(c) = c {
                c.def.source = source;
            }
        }
        Ok(entries)
    }

    fn to_candidate(
        name: String,
        source: McpSource,
        entry: std::result::Result<McpCandidate, String>,
        tier: &BTreeMap<String, McpServerDef>,
        shared: &BTreeMap<String, McpServerDef>,
    ) -> ImportCandidate {
        let exists = tier.contains_key(&name);
        let overrides_shared = has_name_ci(shared, &name);
        // Chỉ khác hoa thường với server đã có: không nhập được (xem `case_clash`).
        let entry = match entry {
            Ok(_) if case_clash(tier, &name).is_some() => Err(case_clash_reason(tier, &name)),
            other => other,
        };
        match entry {
            Ok(c) => ImportCandidate { name, source, def: Some(c.def), exists, overrides_shared, warnings: c.warnings, error: None },
            Err(e) => ImportCandidate { name, source, def: None, exists, overrides_shared, warnings: Vec::new(), error: Some(e) },
        }
    }

    /// Server dùng chung để so khi nhập vào một project (rỗng ở phạm vi dùng chung hoặc khi không đọc được).
    fn shared_for(&self, scope: &McpScope) -> BTreeMap<String, McpServerDef> {
        match scope {
            McpScope::Shared => BTreeMap::new(),
            McpScope::Project(_) => self.read_shared().unwrap_or_default(),
        }
    }

    /// Các nguồn có thể nhập cho một tầng: `~/.claude.json` (người dùng), với project có repo còn thêm cấu hình riêng của
    /// repo trong `~/.claude.json` và `<repo>/.mcp.json` (nhóm riêng, luôn có; không có file thì `error` = "Repo không có .mcp.json").
    pub fn import_candidates(&self, scope: &McpScope) -> Result<Vec<ImportGroup>> {
        let tier = self.load_tier(scope)?;
        let shared = self.shared_for(scope);
        let repo = self.scope_repo(scope)?;
        let mut sources = vec![McpSource::ClaudeUser];
        if repo.is_some() {
            // Luôn có nhóm `.mcp.json` khi project có repo; repo không có file thì nhóm có `error` "Repo không có .mcp.json".
            sources.push(McpSource::ClaudeLocal);
            sources.push(McpSource::McpJson);
        }
        Ok(sources
            .into_iter()
            .map(|source| {
                let label = source_label(source).to_string();
                match self.read_source(scope, source) {
                    Ok(entries) => ImportGroup {
                        source,
                        label,
                        candidates: entries.into_iter().map(|(n, e)| Self::to_candidate(n, source, e, &tier, &shared)).collect(),
                        error: None,
                    },
                    Err(e) => ImportGroup { source, label, candidates: Vec::new(), error: Some(format!("{e:#}")) },
                }
            })
            .collect())
    }

    /// Thêm hoặc cập nhật một server từ nguồn nhập: giữ `read_only`/`always_load` đã đặt; khoá bị bỏ thì xoá bí mật của nó.
    /// Bí mật mới ghi vào `txn` ngay; việc xoá bí mật của khoá bị bỏ được hoãn tới `txn.commit()` (sau khi file đã ghi).
    fn upsert(
        &self,
        key: &str,
        tier: &mut BTreeMap<String, McpServerDef>,
        cand: &McpCandidate,
        source: McpSource,
        txn: &mut SecretTxn,
        shared: &BTreeMap<String, McpServerDef>,
    ) -> Result<(ImportOutcome, Option<String>)> {
        let name = cand.def.name.clone();
        let mut def = cand.def.clone();
        def.source = source;
        let existing = tier.get(&name).cloned();
        let mut note = None;
        if existing.is_none() {
            // Server MỚI của project đè lên server dùng chung cùng tên: lấy cờ của bản dùng chung, nếu không vai chỉ đọc
            // (lead, reviewer) sẽ mất server này một cách âm thầm.
            if let Some(sd) = shared.values().find(|d| d.name.eq_ignore_ascii_case(&name)) {
                def.read_only = sd.read_only;
                def.always_load = sd.always_load;
                note = Some(format!("đè server dùng chung '{}', lấy cờ chỉ đọc/nạp sẵn của nó", sd.name));
            }
        }
        if let Some(old) = &existing {
            def.read_only = old.read_only;
            def.always_load = old.always_load;
            for k in old.header_keys.iter().filter(|k| !def.header_keys.contains(k)) {
                txn.defer_delete(account(key, &name, "header", k));
            }
            for k in old.env_keys.iter().filter(|k| !def.env_keys.contains(k)) {
                txn.defer_delete(account(key, &name, "env", k));
            }
        }
        for (k, v) in &cand.secrets.headers {
            txn.set(&account(key, &name, "header", k), v)?;
        }
        for (k, v) in &cand.secrets.env {
            txn.set(&account(key, &name, "env", k), v)?;
        }
        tier.insert(name, def);
        Ok((if existing.is_some() { ImportOutcome::Updated } else { ImportOutcome::Imported }, note))
    }

    /// Ghi tầng rồi mới chốt giao dịch bí mật; ghi lỗi thì hoàn lại bí mật đã ghi.
    fn commit_tier(&self, scope: &McpScope, tier: &BTreeMap<String, McpServerDef>, txn: SecretTxn) -> Result<()> {
        match self.write_tier(scope, tier) {
            Ok(()) => {
                txn.commit();
                Ok(())
            }
            Err(e) => {
                txn.rollback();
                Err(e)
            }
        }
    }

    /// Nhập các server `names` từ một nguồn (giữ tên gốc, kèm giá trị header/env vào kho bí mật). Trùng tên thì cập nhật.
    pub fn import_mcp(&self, scope: &McpScope, source: McpSource, names: &[String]) -> Result<Vec<ImportResult>> {
        let _g = self.edit_lock();
        let entries = self.read_source(scope, source)?;
        let key = scope_key(scope);
        let mut tier = self.load_tier(scope)?;
        let mut txn = SecretTxn::new(self.secrets());
        let shared = self.shared_for(scope);
        let mut out = Vec::new();
        let mut seen: Vec<&String> = Vec::new();
        for name in names {
            if seen.contains(&name) {
                continue;
            }
            seen.push(name);
            match entries.iter().find(|(n, _)| n == name) {
                None => out.push(result(name, ImportOutcome::Skipped, Some(format!("không có trong {}", source_label(source))))),
                Some((_, Err(e))) => out.push(result(name, ImportOutcome::Skipped, Some(e.clone()))),
                Some(_) if case_clash(&tier, name).is_some() => {
                    out.push(result(name, ImportOutcome::Skipped, Some(case_clash_reason(&tier, name))))
                }
                Some((_, Ok(c))) => match self.upsert(&key, &mut tier, c, source, &mut txn, &shared) {
                    Ok((outcome, note)) => out.push(result(name, outcome, note)),
                    Err(e) => {
                        txn.rollback();
                        return Err(e);
                    }
                },
            }
        }
        if out.iter().any(|r| matches!(r.outcome, ImportOutcome::Imported | ImportOutcome::Updated)) {
            self.commit_tier(scope, &tier, txn)?;
        } else {
            txn.rollback();
        }
        Ok(out)
    }

    /// Đọc lại nguồn của mọi server không nhập tay và cập nhật url/lệnh/header/env (kèm giá trị bí mật), giữ cờ của app.
    /// Server không còn trong nguồn được giữ nguyên và báo `Missing`.
    pub fn reimport_mcp(&self, scope: &McpScope) -> Result<Vec<ImportResult>> {
        let _g = self.edit_lock();
        let key = scope_key(scope);
        let mut tier = self.load_tier(scope)?;
        let mut txn = SecretTxn::new(self.secrets());
        let mut out = Vec::new();
        let mut changed = false;
        for source in [McpSource::ClaudeUser, McpSource::ClaudeLocal, McpSource::McpJson] {
            let names: Vec<String> = tier.values().filter(|d| d.source == source).map(|d| d.name.clone()).collect();
            if names.is_empty() {
                continue;
            }
            let entries = match self.read_source(scope, source) {
                Ok(e) => e,
                Err(e) => {
                    let reason = format!("{e:#}");
                    out.extend(names.iter().map(|n| result(n, ImportOutcome::Skipped, Some(reason.clone()))));
                    continue;
                }
            };
            for name in names {
                match entries.iter().find(|(n, _)| *n == name) {
                    None => out.push(result(&name, ImportOutcome::Missing, Some(format!("không còn trong {}", source_label(source))))),
                    Some((_, Err(e))) => out.push(result(&name, ImportOutcome::Skipped, Some(e.clone()))),
                    Some((_, Ok(c))) => {
                        if let Err(e) = self.upsert(&key, &mut tier, c, source, &mut txn, &BTreeMap::new()) {
                            txn.rollback();
                            return Err(e);
                        }
                        changed = true;
                        out.push(result(&name, ImportOutcome::Updated, None));
                    }
                }
            }
        }
        if changed {
            self.commit_tier(scope, &tier, txn)?;
        } else {
            txn.rollback();
        }
        Ok(out)
    }

    /// Đọc nội dung dán (lệnh `claude mcp add ...` nếu bắt đầu bằng `claude`/`mcp`, ngược lại là JSON) thành danh sách ứng viên.
    /// Giá trị bí mật không trả về giao diện; `add_from_paste` đọc lại nội dung dán để lưu chúng.
    pub fn parse_paste(&self, scope: &McpScope, text: &str, name: Option<&str>) -> Result<Vec<ImportCandidate>> {
        let tier = self.load_tier(scope)?;
        let shared = self.shared_for(scope);
        Ok(paste_entries(text, name)?.into_iter().map(|(n, e)| Self::to_candidate(n, McpSource::Manual, e, &tier, &shared)).collect())
    }

    /// Thêm các server `names` từ nội dung dán (nguồn: nhập tay). Tên đã có thì bỏ qua, không đè.
    pub fn add_from_paste(&self, scope: &McpScope, text: &str, name: Option<&str>, names: &[String]) -> Result<Vec<ImportResult>> {
        let _g = self.edit_lock();
        let entries = paste_entries(text, name)?;
        let key = scope_key(scope);
        let mut tier = self.load_tier(scope)?;
        let mut txn = SecretTxn::new(self.secrets());
        let shared = self.shared_for(scope);
        let mut out = Vec::new();
        for n in names {
            match entries.iter().find(|(en, _)| en == n) {
                None => out.push(result(n, ImportOutcome::Skipped, Some("không có trong nội dung dán".into()))),
                Some((_, Err(e))) => out.push(result(n, ImportOutcome::Skipped, Some(e.clone()))),
                // Trùng tên kể cả khác hoa thường (cùng một credential trên Windows).
                Some((_, Ok(_))) if tier.contains_key(n) => {
                    out.push(result(n, ImportOutcome::Skipped, Some(format!("đã có MCP server tên '{n}'"))))
                }
                Some((_, Ok(_))) if case_clash(&tier, n).is_some() => {
                    out.push(result(n, ImportOutcome::Skipped, Some(case_clash_reason(&tier, n))))
                }
                Some((_, Ok(c))) => match self.upsert(&key, &mut tier, c, McpSource::Manual, &mut txn, &shared) {
                    Ok((outcome, note)) => out.push(result(n, outcome, note)),
                    Err(e) => {
                        txn.rollback();
                        return Err(e);
                    }
                },
            }
        }
        if out.iter().any(|r| r.outcome == ImportOutcome::Imported) {
            self.commit_tier(scope, &tier, txn)?;
        } else {
            txn.rollback();
        }
        Ok(out)
    }

    // ----- Kiểm kết nối ------------------------------------------------------------------------------------------------

    /// Kiểm kết nối một server theo nội dung form (chưa cần lưu): giải bí mật như lúc chạy (`Keep` đọc từ kho theo tên gốc,
    /// `Set` dùng giá trị vừa nhập), khai triển `${VAR}`. Thiếu bí mật/biến môi trường thì trả `skipped` kèm lý do, không chạy gì.
    ///
    /// `scope` là TẦNG CỦA CHÍNH SERVER ĐANG KIỂM, không phải nơi đang mở form: dòng dùng chung phải kiểm với
    /// `McpScope::Shared` (đọc bí mật `mcp/global/...`, không có thư mục repo) kể cả khi đang xem trong một project; dòng của
    /// project kiểm với `McpScope::Project(slug)` (đọc `mcp/project:<slug>/...`, chạy trong repo của project).
    pub async fn probe_mcp_server(self: &Arc<Self>, scope: &McpScope, input: McpServerInput) -> Result<McpServerState> {
        // Mọi việc chặn (đọc bí mật từ keyring, đọc file project) chạy trên luồng chặn; chỉ lần thăm dò runtime là async.
        let engine = self.clone();
        let scope = scope.clone();
        let prep = tokio::task::spawn_blocking(move || engine.prepare_probe(&scope, input)).await.context("luồng chuẩn bị kiểm MCP bị lỗi")??;
        let (name, ext, cwd) = match prep {
            ProbePrep::Skipped(state) => return Ok(state),
            ProbePrep::Ready { name, ext, cwd } => (name, ext, cwd),
        };
        let runtime = self
            .runtimes
            .read()
            .unwrap()
            .get(&RuntimeKind::ClaudeSdk)
            .cloned()
            .context("runtime claude-sdk chưa sẵn sàng để kiểm MCP")?;
        let states = runtime.probe_mcp(BTreeMap::from([(name.clone(), ext)]), cwd).await?;
        Ok(states.into_iter().find(|s| s.name == name).unwrap_or(McpServerState {
            name,
            status: "pending".into(),
            error: Some("không có trong kết quả".into()),
            tools: None,
            tools_read_only: None,
        }))
    }

    /// Phần đồng bộ của `probe_mcp_server`: kiểm form, giải bí mật, đọc thư mục repo của tầng.
    fn prepare_probe(&self, scope: &McpScope, input: McpServerInput) -> Result<ProbePrep> {
        let name = input.name.trim().to_string();
        let header_keys = unique_keys(&input.headers, "header")?;
        let env_keys = unique_keys(&input.env, "biến môi trường")?;
        let def = McpServerDef {
            name: name.clone(),
            transport: transport_from_input(&input)?,
            header_keys,
            env_keys,
            read_only: input.read_only,
            always_load: input.always_load,
            source: McpSource::Manual,
        };
        def.validate()?;
        let key = scope_key(scope);
        let original = input.original_name.as_deref().map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&name).to_string();
        let store = self.secrets();
        let edits: BTreeMap<(&str, &str), &SecretEdit> = input
            .headers
            .iter()
            .map(|f| (("header", f.key.trim()), &f.edit))
            .chain(input.env.iter().map(|f| (("env", f.key.trim()), &f.edit)))
            .collect();
        let built = {
            // Giữ khoá sửa MCP khi đọc bí mật: không đọc giữa lúc một lần lưu đang ghi lại giá trị dài.
            let _g = self.edit_lock();
            self.build_external_with(&def, |kind, k| match edits.get(&(kind, k)) {
                Some(SecretEdit::Set(v)) if !v.is_empty() => Ok(v.clone()),
                Some(SecretEdit::Set(_)) => Err(format!("giá trị của {k} đang rỗng")),
                _ => store
                    .get(&account(&key, &original, kind, k))
                    .map_err(|e| format!("không đọc được bí mật {k}: {e:#}"))?
                    .ok_or_else(|| format!("thiếu bí mật {k}, nhập giá trị rồi kiểm lại")),
            })
        };
        let ext = match built {
            Ok(e) => e,
            Err(reason) => {
                return Ok(ProbePrep::Skipped(McpServerState { name, status: "skipped".into(), error: Some(reason), tools: None, tools_read_only: None }));
            }
        };
        let cwd = self.scope_repo(scope)?;
        Ok(ProbePrep::Ready { name, ext, cwd })
    }

    // ----- Lúc chạy ----------------------------------------------------------------------------------------------------

    /// Server dùng cho một lượt chạy: dùng chung trừ `mcp_off`, cộng server của project (project thắng khi trùng tên).
    /// Vai không sửa được file chỉ nhận server `read_only`. Server thiếu biến môi trường hoặc bí mật bị bỏ qua kèm lý do;
    /// runtime managed-agents không hỗ trợ MCP ngoài nên bỏ qua tất cả.
    pub(crate) fn resolve_mcp(&self, project: &ProjectDef, agent: &AgentDef) -> McpResolved {
        // Giữ khoá sửa MCP suốt lúc đọc tầng và bí mật: lượt chạy bắt đầu giữa lúc một lần lưu đang ghi lại/dọn bí mật dài
        // không bao giờ đọc phải giá trị đang dở. Đọc lại project dưới khoá để khớp với những gì vừa lưu.
        let _g = self.edit_lock();
        let fresh = self.project_def(&project.slug).ok();
        let project = fresh.as_ref().unwrap_or(project);
        let mut skipped = Vec::new();
        let state = |name: &str, reason: String| McpServerState {
            name: name.to_string(),
            status: "skipped".into(),
            error: Some(reason),
            tools: None,
            tools_read_only: None,
        };
        let shared = match self.read_shared() {
            Ok(s) => s,
            Err(e) => {
                skipped.push(state("mcp.toml", format!("không đọc được MCP dùng chung: {e:#}")));
                BTreeMap::new()
            }
        };
        let mut all: BTreeMap<String, (McpServerDef, String)> = BTreeMap::new();
        for (n, d) in shared.into_iter().filter(|(n, _)| !project.mcp_off.contains(n)) {
            all.insert(n, (d, "global".into()));
        }
        for (n, d) in &project.mcp {
            // Project đè server dùng chung cùng tên không phân biệt hoa thường (`Api` dùng chung bị `api` của project thay thế).
            all.retain(|k, _| !k.eq_ignore_ascii_case(n));
            all.insert(n.clone(), (d.clone(), format!("project:{}", project.slug)));
        }
        if !agent.can_write_files() {
            all.retain(|_, (d, _)| d.read_only);
        }
        let mut servers = BTreeMap::new();
        if agent.runtime == RuntimeKind::ManagedAgents {
            skipped.extend(all.keys().map(|n| state(n, "runtime managed-agents chưa hỗ trợ MCP ngoài".into())));
        } else {
            for (name, (def, key)) in all {
                match self.build_external(&def, &key) {
                    Ok(ext) => {
                        servers.insert(name, ext);
                    }
                    Err(reason) => skipped.push(state(&name, reason)),
                }
            }
        }
        McpResolved { servers, skipped }
    }

    /// Ghép bí mật và khai triển `${VAR}` (url, args, giá trị header, giá trị env). `Err` là lý do bỏ qua server.
    fn build_external(&self, def: &McpServerDef, key: &str) -> std::result::Result<ExternalMcp, String> {
        let store = self.secrets();
        // Chỉ dẫn nhập lại đúng nơi: server dùng chung ở Cài đặt, server của project ở Sửa project.
        let where_to_fix = if key == "global" { "mở Cài đặt › MCP nhập lại" } else { "mở Sửa project › MCP nhập lại" };
        self.build_external_with(def, |kind, k| {
            store
                .get(&account(key, &def.name, kind, k))
                .map_err(|e| format!("không đọc được bí mật {k}: {e:#}"))?
                .ok_or_else(|| format!("thiếu bí mật {k}, {where_to_fix}"))
        })
    }

    /// Như `build_external` nhưng nguồn giá trị bí mật do người gọi quyết định (`get(kind, key)`, `kind` = header|env).
    fn build_external_with(
        &self,
        def: &McpServerDef,
        get: impl Fn(&str, &str) -> std::result::Result<String, String>,
    ) -> std::result::Result<ExternalMcp, String> {
        let lookup = self.mcp_state.env.read().unwrap().clone();
        let expand = |s: &str| expand_vars(s, |n| lookup(n)).map_err(|var| format!("thiếu biến môi trường {var}"));
        let secret = |kind: &str, k: &str| -> std::result::Result<String, String> { expand(&get(kind, k)?) };
        let mut headers = BTreeMap::new();
        for k in &def.header_keys {
            headers.insert(k.clone(), secret("header", k)?);
        }
        let mut env = BTreeMap::new();
        for k in &def.env_keys {
            env.insert(k.clone(), secret("env", k)?);
        }
        let mut expanded = def.clone();
        match &mut expanded.transport {
            McpTransport::Http { url } | McpTransport::Sse { url } => *url = expand(url)?,
            McpTransport::Stdio { args, .. } => {
                for a in args.iter_mut() {
                    *a = expand(a)?;
                }
            }
        }
        Ok(expanded.to_external(headers, env))
    }
}

fn shared_path(cfg: &EngineConfig) -> PathBuf {
    cfg.user_agents_dir.parent().unwrap_or(&cfg.user_agents_dir).join("mcp.toml")
}
