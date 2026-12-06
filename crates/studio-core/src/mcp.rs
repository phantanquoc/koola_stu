//! MCP server ngoài mà người dùng khai báo cho agent: dạng lưu (chỉ có TÊN khoá header/env, không có giá trị), kiểm tra,
//! parser cho lệnh `claude mcp add` / JSON dán vào, và khai triển `${VAR}`.
//!
//! Giá trị bí mật (header, env) không bao giờ vào TOML: chúng nằm trong keyring của hệ điều hành và chỉ được ghép lại
//! thành `protocol::ExternalMcp` lúc chạy.

use std::collections::{BTreeMap, VecDeque};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::protocol::ExternalMcp;

/// Nguồn gốc của một khai báo (để UI hiển thị và để nhập lại không nhân đôi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum McpSource {
    ClaudeUser,
    ClaudeLocal,
    McpJson,
    #[default]
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    Http { url: String },
    Sse { url: String },
    Stdio { command: String, args: Vec<String> },
}

/// Khai báo MCP server ở dạng lưu. `name` là khoá của bảng TOML (`[servers.<name>]` / `[mcp.<name>]`), không phải trường TOML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawDef", into = "RawDef")]
pub struct McpServerDef {
    pub name: String,
    pub transport: McpTransport,
    /// Chỉ TÊN header cần gửi; giá trị lấy từ keyring.
    pub header_keys: Vec<String>,
    /// Chỉ TÊN biến môi trường cần đặt; giá trị lấy từ keyring.
    pub env_keys: Vec<String>,
    /// Server chỉ đọc: vai không có quyền Write/Edit cũng được dùng.
    pub read_only: bool,
    /// Nạp đủ tool ngay từ đầu thay vì để SDK tải theo nhu cầu.
    pub always_load: bool,
    pub source: McpSource,
}

/// Dạng phẳng trong TOML/JSON của `McpServerDef`.
#[derive(Serialize, Deserialize)]
struct RawDef {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    headers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    env: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    read_only: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    always_load: bool,
    #[serde(default)]
    source: McpSource,
}

impl TryFrom<RawDef> for McpServerDef {
    type Error = String;

    fn try_from(r: RawDef) -> std::result::Result<Self, String> {
        let transport = match r.kind.as_str() {
            "http" => McpTransport::Http { url: r.url.ok_or("thiếu `url` cho server loại http")? },
            "sse" => McpTransport::Sse { url: r.url.ok_or("thiếu `url` cho server loại sse")? },
            "stdio" => McpTransport::Stdio { command: r.command.ok_or("thiếu `command` cho server loại stdio")?, args: r.args },
            other => return Err(format!("loại không hỗ trợ: {other:?} (chỉ nhận http, sse, stdio)")),
        };
        Ok(McpServerDef {
            name: r.name,
            transport,
            header_keys: r.headers,
            env_keys: r.env,
            read_only: r.read_only,
            always_load: r.always_load,
            source: r.source,
        })
    }
}

impl From<McpServerDef> for RawDef {
    fn from(d: McpServerDef) -> Self {
        let (kind, url, command, args) = match d.transport {
            McpTransport::Http { url } => ("http", Some(url), None, Vec::new()),
            McpTransport::Sse { url } => ("sse", Some(url), None, Vec::new()),
            McpTransport::Stdio { command, args } => ("stdio", None, Some(command), args),
        };
        RawDef {
            name: d.name,
            kind: kind.into(),
            url,
            command,
            args,
            headers: d.header_keys,
            env: d.env_keys,
            read_only: d.read_only,
            always_load: d.always_load,
            source: d.source,
        }
    }
}

/// Tên server: 1-64 ký tự `[A-Za-z0-9_-]`, không được là `studio` (trùng MCP của studio).
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name.chars().count() > 64 {
        bail!("tên MCP server phải dài 1-64 ký tự, hiện có {}", name.chars().count());
    }
    if let Some(c) = name.chars().find(|c| !(c.is_ascii_alphanumeric() || *c == '_' || *c == '-')) {
        bail!("tên MCP server chỉ gồm chữ, số, '-' và '_': {name:?} có ký tự {c:?}");
    }
    if name.eq_ignore_ascii_case("studio") {
        bail!("tên 'studio' dành riêng cho MCP của studio, hãy đặt tên khác");
    }
    Ok(())
}

/// Tên chưa dùng trong tầng (shared hoặc project) đang xét, KHÔNG phân biệt hoa thường: Windows Credential Manager coi
/// `Api` và `api` là cùng một credential nên hai server chỉ khác nhau ở hoa thường sẽ giẫm lên bí mật của nhau.
pub fn check_unique(name: &str, existing: &[String]) -> Result<()> {
    if let Some(e) = existing.iter().find(|e| e.eq_ignore_ascii_case(name)) {
        if e == name {
            bail!("đã có MCP server tên '{name}'");
        }
        bail!("đã có MCP server tên '{e}' (tên không phân biệt hoa thường, '{name}' bị trùng)");
    }
    Ok(())
}

/// Tên file thực thi (bỏ thư mục, bỏ `.cmd`/`.exe`, chữ thường).
fn command_basename(command: &str) -> String {
    let base = command.trim().rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    for ext in [".cmd", ".exe"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    base
}

impl McpServerDef {
    /// Kiểm tra hợp lệ. `Ok` kèm danh sách cảnh báo (không chặn lưu).
    pub fn validate(&self) -> Result<Vec<String>> {
        validate_name(&self.name)?;
        let mut warnings = Vec::new();
        match &self.transport {
            McpTransport::Http { url } | McpTransport::Sse { url } => {
                let lower = url.trim().to_ascii_lowercase();
                let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
                if rest.is_none_or(|r| r.is_empty()) {
                    bail!("url của '{}' phải bắt đầu bằng http:// hoặc https://: {url:?}", self.name);
                }
            }
            McpTransport::Stdio { command, args } => {
                if command.trim().is_empty() {
                    bail!("lệnh (command) của '{}' không được rỗng", self.name);
                }
                if matches!(command_basename(command).as_str(), "npx" | "npm" | "bun" | "bunx" | "pnpm" | "yarn") {
                    let rest = args.join(" ");
                    warnings.push(format!(
                        "'{}': trên Windows `{command}` là file .cmd nên cần chạy qua `cmd /c`; đặt command = \"cmd\", args = [\"/c\", \"{command}\"{}]",
                        self.name,
                        if rest.is_empty() { String::new() } else { format!(", ... {rest}") }
                    ));
                }
            }
        }
        let mut seen = Vec::new();
        for k in &self.header_keys {
            if k.trim().is_empty() {
                bail!("tên header của '{}' không được rỗng", self.name);
            }
            if k.contains('#') {
                bail!("tên header '{k}' của '{}' không được chứa ký tự '#' (dùng để đặt tên đoạn bí mật)", self.name);
            }
            let lower = k.trim().to_lowercase();
            if seen.contains(&lower) {
                bail!("header '{k}' của '{}' bị trùng (không phân biệt hoa thường)", self.name);
            }
            seen.push(lower);
        }
        for (i, k) in self.env_keys.iter().enumerate() {
            if k.trim().is_empty() {
                bail!("tên biến môi trường của '{}' không được rỗng", self.name);
            }
            if k.contains('#') {
                bail!("tên biến môi trường '{k}' của '{}' không được chứa ký tự '#' (dùng để đặt tên đoạn bí mật)", self.name);
            }
            if self.env_keys[..i].iter().any(|p| p.to_lowercase() == k.to_lowercase()) {
                bail!("biến môi trường '{k}' của '{}' bị trùng (không phân biệt hoa thường)", self.name);
            }
        }
        Ok(warnings)
    }

    /// Ghép giá trị bí mật (và `${VAR}` đã khai triển) thành dạng gửi runner.
    pub fn to_external(&self, headers: BTreeMap<String, String>, env: BTreeMap<String, String>) -> ExternalMcp {
        match &self.transport {
            McpTransport::Http { url } => ExternalMcp::Http { url: url.clone(), headers, always_load: self.always_load },
            McpTransport::Sse { url } => ExternalMcp::Sse { url: url.clone(), headers, always_load: self.always_load },
            McpTransport::Stdio { command, args } => {
                ExternalMcp::Stdio { command: command.clone(), args: args.clone(), env, always_load: self.always_load }
            }
        }
    }

    /// Bảng TOML của server (không có `name`, không có giá trị bí mật).
    pub fn to_toml_value(&self) -> Result<toml::Value> {
        let mut raw = self.clone();
        raw.name.clear();
        toml::Value::try_from(raw).context("ghi MCP server ra TOML")
    }

    /// Đọc một bảng TOML; `name` là khoá của bảng.
    pub fn from_toml_value(name: &str, value: toml::Value) -> Result<Self> {
        let mut def: McpServerDef = value.try_into().with_context(|| format!("MCP server '{name}' không hợp lệ"))?;
        def.name = name.to_string();
        Ok(def)
    }
}

#[derive(Serialize, Deserialize, Default)]
struct SharedFile {
    #[serde(default)]
    servers: BTreeMap<String, toml::Value>,
}

/// Đọc file dùng chung `mcp.toml` (`[servers.<name>]`). Mỗi server được kiểm tra hợp lệ.
pub fn parse_shared(source: &str) -> Result<BTreeMap<String, McpServerDef>> {
    let file: SharedFile = toml::from_str(source).context("mcp.toml không hợp lệ")?;
    let mut out = BTreeMap::new();
    for (name, v) in file.servers {
        let def = McpServerDef::from_toml_value(&name, v)?;
        def.validate()?;
        out.insert(name, def);
    }
    Ok(out)
}

/// Ghi file dùng chung `mcp.toml`.
pub fn serialize_shared(servers: &BTreeMap<String, McpServerDef>) -> Result<String> {
    let mut file = SharedFile::default();
    for (name, def) in servers {
        file.servers.insert(name.clone(), def.to_toml_value()?);
    }
    toml::to_string(&file).context("ghi mcp.toml")
}

/// Phần MCP của file project: `mcp_off = [...]` và các bảng `[mcp.<name>]`.
pub fn serialize_project_fragment(mcp: &BTreeMap<String, McpServerDef>, mcp_off: &[String]) -> Result<String> {
    let mut root = toml::Table::new();
    if !mcp_off.is_empty() {
        root.insert("mcp_off".into(), toml::Value::try_from(mcp_off)?);
    }
    if !mcp.is_empty() {
        let mut t = toml::Table::new();
        for (name, def) in mcp {
            t.insert(name.clone(), def.to_toml_value()?);
        }
        root.insert("mcp".into(), toml::Value::Table(t));
    }
    toml::to_string(&root).context("ghi phần mcp của project")
}

// ---------------------------------------------------------------------------------------------------------------------
// Parser cho nội dung dán vào

/// Giá trị bí mật tách ra từ nội dung dán, để lưu vào keyring. `Debug` chỉ in tên khoá.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct McpSecrets {
    pub headers: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
}

impl std::fmt::Debug for McpSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpSecrets")
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Một server rút ra từ nội dung dán: khai báo (không bí mật), giá trị bí mật và cảnh báo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCandidate {
    pub def: McpServerDef,
    pub secrets: McpSecrets,
    pub warnings: Vec<String>,
}

fn finish(def: McpServerDef, secrets: McpSecrets) -> Result<McpCandidate> {
    let warnings = def.validate()?;
    Ok(McpCandidate { def, secrets, warnings })
}

/// Tách chuỗi như shell: nháy đơn nguyên văn, nháy kép cho phép `\"` và `\\`, ngoài nháy `\` thoát khoảng trắng/nháy/`\`
/// (còn lại giữ nguyên để đường dẫn Windows như `C:\x` không bị hỏng), `\` cuối dòng nối dòng.
fn shell_split(input: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => bail!("thiếu dấu nháy đơn đóng ' trong lệnh"),
                    }
                }
            }
            '"' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.peek() {
                            Some('"') | Some('\\') => cur.push(chars.next().unwrap()),
                            _ => cur.push('\\'),
                        },
                        Some(ch) => cur.push(ch),
                        None => bail!("thiếu dấu nháy kép đóng \" trong lệnh"),
                    }
                }
            }
            '\\' => match chars.peek() {
                Some('\n') => {
                    chars.next();
                }
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                Some(&n) if n.is_whitespace() || n == '"' || n == '\'' || n == '\\' => {
                    in_token = true;
                    cur.push(n);
                    chars.next();
                }
                _ => {
                    in_token = true;
                    cur.push('\\');
                }
            },
            c if c.is_whitespace() => {
                if in_token {
                    out.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            c => {
                in_token = true;
                cur.push(c);
            }
        }
    }
    if in_token {
        out.push(cur);
    }
    Ok(out)
}

fn looks_like_url(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

fn looks_like_env_pair(s: &str) -> bool {
    s.split_once('=').is_some_and(|(k, _)| {
        !k.is_empty() && !k.starts_with(|c: char| c.is_ascii_digit()) && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn looks_like_header(s: &str) -> bool {
    s.split_once(':').is_some_and(|(k, v)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && v.starts_with(char::is_whitespace))
}

fn parse_header(s: &str) -> Result<(String, String)> {
    let (k, v) = s.split_once(':').ok_or_else(|| anyhow!("header phải có dạng \"Tên: giá trị\", nhận {s:?}"))?;
    let k = k.trim();
    if k.is_empty() {
        bail!("header thiếu tên: {s:?}");
    }
    Ok((k.to_string(), v.trim().to_string()))
}

fn parse_env_pair(s: &str) -> Result<(String, String)> {
    let (k, v) = s.split_once('=').ok_or_else(|| anyhow!("biến môi trường phải có dạng KEY=giá_trị, nhận {s:?}"))?;
    if k.trim().is_empty() {
        bail!("biến môi trường thiếu tên: {s:?}");
    }
    Ok((k.trim().to_string(), v.to_string()))
}

/// Đọc lệnh `claude mcp add ...` hoặc `claude mcp add-json <name> '<json>'` (có thể bỏ chữ `claude` đầu).
pub fn parse_claude_mcp_command(input: &str) -> Result<McpCandidate> {
    let mut toks: VecDeque<String> = shell_split(input)?.into();
    if toks.front().is_some_and(|t| t == "claude") {
        toks.pop_front();
    }
    if toks.pop_front().as_deref() != Some("mcp") {
        bail!("lệnh phải bắt đầu bằng `claude mcp add` hoặc `claude mcp add-json`");
    }
    let json_mode = match toks.pop_front().as_deref() {
        Some("add") => false,
        Some("add-json") => true,
        Some(other) => bail!("chỉ hỗ trợ `claude mcp add` và `claude mcp add-json`, không phải `mcp {other}`"),
        None => bail!("thiếu lệnh con sau `claude mcp` (cần `add` hoặc `add-json`)"),
    };

    let mut transport: Option<String> = None;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut env: Vec<(String, String)> = Vec::new();
    let mut positional: Vec<String> = Vec::new();
    let mut after_dash: Option<Vec<String>> = None;

    while let Some(tok) = toks.pop_front() {
        if tok == "--" {
            after_dash = Some(toks.drain(..).collect());
            break;
        }
        if !(tok.starts_with('-') && tok.len() > 1) {
            positional.push(tok);
            continue;
        }
        let (flag, inline) = match tok.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (tok.clone(), None),
        };
        let value = |toks: &mut VecDeque<String>| -> Result<String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => toks.pop_front().ok_or_else(|| anyhow!("thiếu giá trị cho {flag}")),
            }
        };
        match flag.as_str() {
            "-t" | "--transport" => transport = Some(value(&mut toks)?.to_ascii_lowercase()),
            "-s" | "--scope" => {
                value(&mut toks)?;
            }
            "-H" | "--header" => {
                headers.push(parse_header(&value(&mut toks)?)?);
                // `claude` cho nhiều giá trị sau một cờ: `-H "A: 1" "B: 2"`.
                while inline.is_none() && toks.front().is_some_and(|t| looks_like_header(t)) {
                    headers.push(parse_header(&toks.pop_front().unwrap())?);
                }
            }
            "-e" | "--env" => {
                env.push(parse_env_pair(&value(&mut toks)?)?);
                while inline.is_none() && toks.front().is_some_and(|t| looks_like_env_pair(t)) {
                    env.push(parse_env_pair(&toks.pop_front().unwrap())?);
                }
            }
            _ => bail!("cờ không hỗ trợ: {flag}"),
        }
    }

    if json_mode {
        if after_dash.is_some() || transport.is_some() || !headers.is_empty() || !env.is_empty() {
            bail!("`add-json` chỉ nhận <tên> và <json> (cờ -s được bỏ qua)");
        }
        let [name, json] = <[String; 2]>::try_from(positional)
            .map_err(|p| anyhow!("`add-json` cần đúng hai tham số <tên> '<json>', nhận {}", p.len()))?;
        let mut parsed = parse_mcp_json(&json, Some(&name))?;
        return match parsed.pop() {
            Some((_, r)) if parsed.is_empty() => r.map_err(|e| anyhow!(e)),
            _ => bail!("JSON của `add-json` phải là một server"),
        };
    }

    let mut pos = positional.into_iter();
    let name = pos.next().ok_or_else(|| anyhow!("thiếu tên server sau `claude mcp add`"))?;
    let rest: Vec<String> = pos.collect();

    let kind = match transport.as_deref() {
        Some(t @ ("http" | "sse" | "stdio")) => t.to_string(),
        Some(other) => bail!("loại transport không hỗ trợ: {other:?} (chỉ nhận http, sse, stdio)"),
        None if after_dash.is_some() => "stdio".into(),
        None if rest.first().is_some_and(|u| looks_like_url(u)) => "http".into(),
        None => bail!("không xác định được loại server: thêm `--transport http|sse|stdio`, url (http://...) hoặc `-- <lệnh>`"),
    };

    let mut secrets = McpSecrets::default();
    let (transport, header_keys, env_keys) = if kind == "stdio" {
        if let Some((flag, _)) = headers.first().map(|h| ("-H/--header", h)) {
            bail!("{flag} không dùng được với server stdio (dùng -e/--env)");
        }
        let mut parts: Vec<String> = after_dash.unwrap_or_default();
        if parts.is_empty() {
            parts = rest;
        } else if !rest.is_empty() {
            bail!("tham số thừa trước `--`: {:?}", rest);
        }
        if parts.is_empty() {
            bail!("thiếu lệnh của server stdio (viết sau `--`)");
        }
        let command = parts.remove(0);
        for (k, v) in &env {
            secrets.env.insert(k.clone(), v.clone());
        }
        (McpTransport::Stdio { command, args: parts }, Vec::new(), env.iter().map(|(k, _)| k.clone()).collect())
    } else {
        if !env.is_empty() {
            bail!("-e/--env không dùng được với server {kind} (dùng -H/--header)");
        }
        if after_dash.is_some() {
            bail!("server {kind} không nhận lệnh sau `--`");
        }
        let [url] = <[String; 1]>::try_from(rest).map_err(|r| anyhow!("server {kind} cần đúng một url sau tên, nhận {} tham số", r.len()))?;
        for (k, v) in &headers {
            secrets.headers.insert(k.clone(), v.clone());
        }
        let t = if kind == "sse" { McpTransport::Sse { url } } else { McpTransport::Http { url } };
        (t, headers.iter().map(|(k, _)| k.clone()).collect(), Vec::new())
    };

    finish(
        McpServerDef { name, transport, header_keys, env_keys, read_only: false, always_load: false, source: McpSource::Manual },
        secrets,
    )
}

fn string_map(v: Option<&Value>, what: &str) -> std::result::Result<Vec<(String, String)>, String> {
    let Some(v) = v else { return Ok(Vec::new()) };
    let obj = v.as_object().ok_or_else(|| format!("`{what}` phải là object {{khoá: giá trị}}"))?;
    obj.iter()
        .map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())).ok_or_else(|| format!("giá trị của `{what}.{k}` phải là chuỗi")))
        .collect()
}

fn candidate_from_entry(name: &str, v: &Value) -> std::result::Result<McpCandidate, String> {
    let obj = v.as_object().ok_or("mục server phải là object")?;
    let text = |key: &str| -> std::result::Result<Option<String>, String> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(format!("`{key}` phải là chuỗi")),
        }
    };
    let kind = match text("type")? {
        Some(t) => t.to_ascii_lowercase(),
        None if obj.contains_key("command") => "stdio".into(),
        None if obj.contains_key("url") => "http".into(),
        None => return Err("thiếu `type`, và không có `command` hoặc `url` để suy ra".into()),
    };
    let mut secrets = McpSecrets::default();
    let (transport, header_keys, env_keys) = match kind.as_str() {
        "http" | "sse" => {
            let url = text("url")?.ok_or("thiếu `url`")?;
            let headers = string_map(obj.get("headers"), "headers")?;
            for (k, val) in &headers {
                secrets.headers.insert(k.clone(), val.clone());
            }
            let t = if kind == "sse" { McpTransport::Sse { url } } else { McpTransport::Http { url } };
            (t, headers.into_iter().map(|(k, _)| k).collect(), Vec::new())
        }
        "stdio" => {
            let command = text("command")?.ok_or("thiếu `command`")?;
            let args = match obj.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|x| x.as_str().map(str::to_string).ok_or("mỗi phần tử của `args` phải là chuỗi"))
                    .collect::<std::result::Result<_, _>>()?,
                Some(_) => return Err("`args` phải là mảng chuỗi".into()),
            };
            let env = string_map(obj.get("env"), "env")?;
            for (k, val) in &env {
                secrets.env.insert(k.clone(), val.clone());
            }
            (McpTransport::Stdio { command, args }, Vec::new(), env.into_iter().map(|(k, _)| k).collect())
        }
        other => return Err(format!("loại không hỗ trợ: {other:?} (chỉ nhận http, sse, stdio)")),
    };
    finish(
        McpServerDef { name: name.to_string(), transport, header_keys, env_keys, read_only: false, always_load: false, source: McpSource::Manual },
        secrets,
    )
    .map_err(|e| format!("{e:#}"))
}

/// Đọc JSON dán vào: `{"mcpServers": {tên: mục, ...}}` (nhiều server) hoặc một mục đơn (cần `name`).
/// Trả kết quả TỪNG mục để một mục hỏng không làm mất các mục khác; `Err` ngoài cùng chỉ khi JSON không dùng được.
pub fn parse_mcp_json(text: &str, name: Option<&str>) -> Result<Vec<(String, std::result::Result<McpCandidate, String>)>> {
    let v: Value = serde_json::from_str(text.trim()).context("JSON không hợp lệ")?;
    let obj = v.as_object().ok_or_else(|| anyhow!("JSON phải là object"))?;
    if let Some(servers) = obj.get("mcpServers") {
        let servers = servers.as_object().ok_or_else(|| anyhow!("`mcpServers` phải là object {{tên: mục}}"))?;
        return Ok(servers.iter().map(|(n, e)| (n.clone(), candidate_from_entry(n, e))).collect());
    }
    let Some(name) = name else {
        bail!("JSON là một mục server đơn nên cần tên server (hoặc bọc trong {{\"mcpServers\": {{...}}}})");
    };
    Ok(vec![(name.to_string(), candidate_from_entry(name, &v))])
}

// ---------------------------------------------------------------------------------------------------------------------

/// Khai triển `${VAR}` và `${VAR:-mặc_định}` (mặc định dùng khi biến KHÔNG tồn tại). Biến thiếu và không có mặc định:
/// `Err(tên biến)`. `$` không đi kèm `{` (kể cả `$$`) giữ nguyên; `${` không đóng cũng giữ nguyên.
pub fn expand_vars(s: &str, lookup: impl Fn(&str) -> Option<String>) -> std::result::Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find("${") {
        let Some(end) = rest[p + 2..].find('}') else { break };
        out.push_str(&rest[..p]);
        let inner = &rest[p + 2..p + 2 + end];
        let (name, default) = match inner.split_once(":-") {
            Some((n, d)) => (n, Some(d)),
            None => (inner, None),
        };
        match (lookup(name), default) {
            (Some(v), _) => out.push_str(&v),
            (None, Some(d)) => out.push_str(d),
            (None, None) => return Err(name.to_string()),
        }
        rest = &rest[p + 2 + end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http(name: &str, url: &str) -> McpServerDef {
        McpServerDef {
            name: name.into(),
            transport: McpTransport::Http { url: url.into() },
            header_keys: vec![],
            env_keys: vec![],
            read_only: false,
            always_load: false,
            source: McpSource::Manual,
        }
    }

    fn stdio(name: &str, command: &str, args: &[&str]) -> McpServerDef {
        McpServerDef { transport: McpTransport::Stdio { command: command.into(), args: args.iter().map(|s| s.to_string()).collect() }, ..http(name, "") }
    }

    #[test]
    fn validates_names() {
        assert!(http("ok_1-x", "https://a").validate().is_ok());
        for bad in ["studio", "Studio", "STUDIO", "", &"a".repeat(65), "a b", "tên", "a.b"] {
            assert!(http(bad, "https://a").validate().is_err(), "phải từ chối {bad:?}");
        }
        assert!(http(&"a".repeat(64), "https://a").validate().is_ok());
    }

    #[test]
    fn validates_fields() {
        for bad in ["ftp://x", "x.dev/mcp", "", "http://"] {
            assert!(http("a", bad).validate().is_err(), "phải từ chối url {bad:?}");
        }
        assert!(stdio("a", "  ", &[]).validate().is_err());
        let mut d = http("a", "https://x");
        d.header_keys = vec!["Authorization".into(), "authorization".into()];
        assert!(d.validate().is_err());
        d.header_keys = vec![" ".into()];
        assert!(d.validate().is_err());
        let mut s = stdio("a", "node", &[]);
        s.env_keys = vec!["K".into(), "K".into()];
        assert!(s.validate().is_err());
        s.env_keys = vec!["K".into(), "k".into()];
        assert!(s.validate().unwrap_err().to_string().contains("không phân biệt hoa thường"));
        s.env_keys = vec!["K".into(), "L".into()];
        assert!(s.validate().unwrap().is_empty());
        let mut h = http("a", "https://x");
        h.header_keys = vec!["X#1".into()];
        assert!(h.validate().unwrap_err().to_string().contains("'#'"));
        h.header_keys = vec!["Ünï".into(), "ÜNÏ".into()];
        assert!(h.validate().unwrap_err().to_string().contains("không phân biệt hoa thường"));
        let mut e = stdio("a", "node", &[]);
        e.env_keys = vec!["ключ".into(), "КЛЮЧ".into()];
        assert!(e.validate().unwrap_err().to_string().contains("không phân biệt hoa thường"));
        e.env_keys = vec!["K#a1".into()];
        assert!(e.validate().unwrap_err().to_string().contains("'#'"));
        assert!(check_unique("a", &["b".into()]).is_ok());
        assert!(check_unique("a", &["a".into()]).is_err());
        assert!(check_unique("A", &["a".into()]).unwrap_err().to_string().contains("hoa thường"));
    }

    #[test]
    fn warns_on_bare_npx_but_not_cmd_wrapper() {
        for c in ["npx", "NPX.cmd", "C:\\x\\npm.exe", "/usr/bin/pnpm", "bunx", "yarn", "bun"] {
            let w = stdio("a", c, &["-y", "pkg"]).validate().unwrap();
            assert_eq!(w.len(), 1, "{c}");
            assert!(w[0].contains("cmd /c"), "{}", w[0]);
        }
        assert!(stdio("a", "cmd", &["/c", "npx", "-y", "pkg"]).validate().unwrap().is_empty());
        assert!(stdio("a", "node", &["x.js"]).validate().unwrap().is_empty());
    }

    #[test]
    fn shared_toml_round_trips_without_values() {
        let mut a = http("figma", "https://mcp.figma.com/mcp");
        a.header_keys = vec!["Authorization".into()];
        a.read_only = true;
        a.source = McpSource::ClaudeUser;
        let mut b = stdio("local", "cmd", &["/c", "npx", "-y", "pkg"]);
        b.env_keys = vec!["API_KEY".into()];
        b.always_load = true;
        let map = BTreeMap::from([("figma".to_string(), a), ("local".to_string(), b)]);
        let text = serialize_shared(&map).unwrap();
        assert!(text.contains("[servers.figma]") && text.contains("source = \"claude-user\""), "{text}");
        assert!(!text.contains("name ="), "{text}");
        assert_eq!(parse_shared(&text).unwrap(), map);

        let frag = serialize_project_fragment(&map, &["x".into()]).unwrap();
        assert!(frag.contains("mcp_off = [\"x\"]") && frag.contains("[mcp.figma]"), "{frag}");
        let src = format!("name = \"P\"\nteams = [\"a\"]\n{frag}");
        let p = crate::project::ProjectDef::parse("p", &src, std::path::Path::new(".")).unwrap();
        assert_eq!(p.mcp, map);
        assert_eq!(p.mcp_off, vec!["x"]);
    }

    #[test]
    fn candidate_never_serializes_values() {
        let c = parse_claude_mcp_command("claude mcp add --transport http x https://a.dev -H 'Authorization: Bearer SECRET'").unwrap();
        let text = serialize_shared(&BTreeMap::from([("x".to_string(), c.def.clone())])).unwrap();
        assert!(!text.contains("SECRET") && text.contains("Authorization"), "{text}");
        assert!(!format!("{c:?}").contains("SECRET"));
    }

    #[test]
    fn paste_http_with_two_headers() {
        let c = parse_claude_mcp_command(
            "claude mcp add --transport http docs https://x.dev/mcp -H \"Authorization: Bearer abc\" --header 'X-Api: k:1' -s user",
        )
        .unwrap();
        assert_eq!(c.def.name, "docs");
        assert_eq!(c.def.transport, McpTransport::Http { url: "https://x.dev/mcp".into() });
        assert_eq!(c.def.header_keys, vec!["Authorization", "X-Api"]);
        assert_eq!(c.secrets.headers["Authorization"], "Bearer abc");
        assert_eq!(c.secrets.headers["X-Api"], "k:1");
        // Không có -t: suy ra http từ url; bỏ chữ `claude`; sse theo cờ.
        let c = parse_claude_mcp_command("mcp add s https://x.dev/sse -t sse").unwrap();
        assert_eq!(c.def.transport, McpTransport::Sse { url: "https://x.dev/sse".into() });
        let c = parse_claude_mcp_command("mcp add s https://x.dev/mcp").unwrap();
        assert!(matches!(c.def.transport, McpTransport::Http { .. }));
        // Nhiều header sau một cờ -H.
        let c = parse_claude_mcp_command("mcp add s https://x.dev -H \"A: 1\" \"B: 2\"").unwrap();
        assert_eq!(c.def.header_keys, vec!["A", "B"]);
    }

    #[test]
    fn paste_stdio_forms() {
        let c = parse_claude_mcp_command("claude mcp add fs -s local -e API_KEY=xyz -e A=b=c -- npx -y \"@x/server\" \"/my dir\" 'it''s'").unwrap();
        assert_eq!(
            c.def.transport,
            McpTransport::Stdio { command: "npx".into(), args: vec!["-y".into(), "@x/server".into(), "/my dir".into(), "its".into()] }
        );
        assert_eq!(c.def.env_keys, vec!["API_KEY", "A"]);
        assert_eq!(c.secrets.env["A"], "b=c");
        assert_eq!(c.warnings.len(), 1, "npx trần phải có cảnh báo");
        let c = parse_claude_mcp_command("claude mcp add --transport stdio py python server.py").unwrap();
        assert_eq!(c.def.transport, McpTransport::Stdio { command: "python".into(), args: vec!["server.py".into()] });
        let c = parse_claude_mcp_command("mcp add w -- C:\\tools\\srv.exe --flag").unwrap();
        assert_eq!(c.def.transport, McpTransport::Stdio { command: "C:\\tools\\srv.exe".into(), args: vec!["--flag".into()] });
        let c = parse_claude_mcp_command("claude mcp add fs \\\n  -- node a.js").unwrap();
        assert!(matches!(c.def.transport, McpTransport::Stdio { .. }));
    }

    #[test]
    fn paste_command_errors() {
        let err = parse_claude_mcp_command("claude mcp add a https://x --bogus 1").unwrap_err().to_string();
        assert!(err.contains("--bogus"), "{err}");
        for bad in [
            "claude mcp list",
            "claude mcp add",
            "claude mcp add a",
            "claude mcp add a b",
            "claude mcp add a https://x -t ws",
            "claude mcp add studio https://x",
            "claude mcp add a https://x -e K=v",
            "claude mcp add a -t stdio -H 'A: b' -- x",
            "claude mcp add a -- 'unterminated",
            "claude mcp add a https://x -H",
            "claude mcp add a ftp://x -t http",
        ] {
            assert!(parse_claude_mcp_command(bad).is_err(), "phải lỗi: {bad}");
        }
    }

    #[test]
    fn paste_add_json() {
        let c = parse_claude_mcp_command(
            r#"claude mcp add-json -s user weather '{"type":"http","url":"https://w.dev/mcp","headers":{"Authorization":"Bearer t"}}'"#,
        )
        .unwrap();
        assert_eq!(c.def.name, "weather");
        assert_eq!(c.secrets.headers["Authorization"], "Bearer t");
        assert!(parse_claude_mcp_command("claude mcp add-json only").is_err());
    }

    #[test]
    fn json_shapes_and_inference() {
        let many = r#"{"mcpServers":{
            "a":{"command":"node","args":["s.js"],"env":{"K":"v"}},
            "b":{"url":"https://b.dev/mcp"},
            "c":{"type":"sse","url":"https://c.dev/sse","headers":{"X":"1"}},
            "d":{"type":"sdk","name":"x"},
            "studio":{"url":"https://s.dev"},
            "e":{"type":"stdio"}
        }}"#;
        let r = parse_mcp_json(many, None).unwrap();
        let by: BTreeMap<_, _> = r.into_iter().collect();
        let a = by["a"].as_ref().unwrap();
        assert!(matches!(a.def.transport, McpTransport::Stdio { .. }));
        assert_eq!(a.secrets.env["K"], "v");
        assert!(matches!(by["b"].as_ref().unwrap().def.transport, McpTransport::Http { .. }));
        assert!(matches!(by["c"].as_ref().unwrap().def.transport, McpTransport::Sse { .. }));
        assert!(by["d"].as_ref().unwrap_err().contains("loại không hỗ trợ"));
        assert!(by["studio"].is_err());
        assert!(by["e"].is_err());
        assert_eq!(by.len(), 6);

        let one = parse_mcp_json(r#"{"url":"https://z.dev"}"#, Some("z")).unwrap();
        assert_eq!(one[0].0, "z");
        assert!(one[0].1.is_ok());
        assert!(parse_mcp_json(r#"{"url":"https://z.dev"}"#, None).is_err());
        assert!(parse_mcp_json("[1]", Some("z")).is_err());
        assert!(parse_mcp_json("{", Some("z")).is_err());
        assert!(parse_mcp_json(r#"{"x":1}"#, Some("z")).unwrap()[0].1.is_err());
    }

    #[test]
    fn expands_vars() {
        let env = |k: &str| (k == "HOME").then(|| "/h".to_string());
        assert_eq!(expand_vars("${HOME}/x", env).unwrap(), "/h/x");
        assert_eq!(expand_vars("${NOPE:-dflt}/x", env).unwrap(), "dflt/x");
        assert_eq!(expand_vars("${HOME:-d}", env).unwrap(), "/h");
        assert_eq!(expand_vars("${NOPE:-}", env).unwrap(), "");
        assert_eq!(expand_vars("a ${NOPE}", env).unwrap_err(), "NOPE");
        assert_eq!(expand_vars("cost $5 $$ $x ${open", env).unwrap(), "cost $5 $$ $x ${open");
        assert_eq!(expand_vars("${HOME}${HOME}", env).unwrap(), "/h/h");
        assert_eq!(expand_vars("tiếng Việt ${HOME}", env).unwrap(), "tiếng Việt /h");
    }
}
