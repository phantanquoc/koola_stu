//! Cây tệp chỉ đọc: liệt kê thư mục, trạng thái thay đổi so với mốc git, đọc tệp, bản vá.
//!
//! Mọi đường dẫn từ giao diện là đường dẫn TƯƠNG ĐỐI so với một gốc (`rel`, dấu `/`), và phải qua
//! [`resolve_inside`]: không thoát khỏi gốc (kể cả qua symlink, junction), không chạm `.git`.
//! Các lệnh git chỉ đọc luôn chạy với `GIT_OPTIONAL_LOCKS=0` để không ghi lại `.git/index`.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tokio::process::Command;

use crate::hide_console;

/// Cây rỗng của git: mốc so sánh cho repo chưa có commit nào.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Số mục tối đa trả về cho một thư mục.
pub const MAX_ENTRIES: usize = 2000;
/// Đọc hoặc đếm dòng tối đa chừng này byte của một tệp.
pub const MAX_FILE_BYTES: u64 = 1_048_576;
/// Số byte đầu được quét tìm NUL để nhận biết tệp nhị phân.
const BINARY_SCAN: usize = 8000;
/// Bản vá dài hơn mức này bị cắt khi trả cho giao diện.
pub const PATCH_LIMIT: usize = 80_000;
/// Số mục tối đa của bộ nhớ đệm đếm dòng.
const CACHE_LIMIT: usize = 20_000;
/// Mục không được dùng quá lâu thì bị loại khi bộ nhớ đệm đầy.
const CACHE_MAX_IDLE: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Serialize)]
pub struct DirEntry {
    pub name: String,
    pub rel: String,
    /// dir | file | link
    pub kind: &'static str,
    pub size: Option<u64>,
    pub mtime_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DirListing {
    pub entries: Vec<DirEntry>,
    pub total: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileChange {
    pub path: String,
    /// added | modified | deleted
    pub status: &'static str,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    /// Mục là một thư mục (repo lồng nhau, worktree): git coi cả thư mục là một mục chưa theo dõi.
    pub dir: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct TreeStatus {
    pub base: Option<String>,
    pub changes: Vec<FileChange>,
    pub ignored: Vec<String>,
    pub git_error: Option<String>,
}

/// Trạng thái của đúng một đường dẫn: cùng kết quả với mục tương ứng trong [`TreeStatus`].
#[derive(Debug, Clone, Serialize, Default)]
pub struct FileStatus {
    pub change: Option<FileChange>,
    pub ignored: bool,
    pub git_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileStat {
    pub path: String,
    pub exists: bool,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mtime_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileContent {
    pub path: String,
    pub size: u64,
    pub mtime_ms: i64,
    /// text | binary
    pub kind: &'static str,
    pub text: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileDiff {
    pub patch: String,
    pub truncated: bool,
}

/// Bộ nhớ đệm số dòng của tệp chưa theo dõi, khoá theo (đường dẫn, kích thước, mtime): giao diện
/// hỏi lại mỗi vài giây nên tệp không đổi không bị đọc lại.
/// Mỗi mục nhớ lần dùng gần nhất để loại dần mục lâu không dùng khi đầy.
type CacheKey = (PathBuf, u64, i64);
type CacheMap = Mutex<HashMap<CacheKey, (Option<u64>, Instant)>>;

#[derive(Debug, Default, Clone)]
pub struct LineCache {
    map: Arc<CacheMap>,
}

impl LineCache {
    fn get(&self, key: &CacheKey) -> Option<Option<u64>> {
        self.get_at(key, Instant::now())
    }

    fn put(&self, key: CacheKey, lines: Option<u64>) {
        self.put_at(key, lines, Instant::now());
    }

    fn get_at(&self, key: &CacheKey, now: Instant) -> Option<Option<u64>> {
        let mut map = self.map.lock().unwrap();
        let entry = map.get_mut(key)?;
        entry.1 = now;
        Some(entry.0)
    }

    /// Thêm một mục. Khi vượt `CACHE_LIMIT`: bỏ mục không dùng quá `CACHE_MAX_IDLE`; nếu vẫn đầy thì
    /// bỏ các mục dùng lâu nhất cho đến 90% sức chứa, nên mục đang được hỏi lại không bao giờ bị xoá sạch.
    fn put_at(&self, key: CacheKey, lines: Option<u64>, now: Instant) {
        let mut map = self.map.lock().unwrap();
        map.insert(key, (lines, now));
        if map.len() <= CACHE_LIMIT {
            return;
        }
        map.retain(|_, (_, used)| now.saturating_duration_since(*used) <= CACHE_MAX_IDLE);
        let target = CACHE_LIMIT - CACHE_LIMIT / 10;
        if map.len() > CACHE_LIMIT {
            let mut times: Vec<Instant> = map.values().map(|(_, used)| *used).collect();
            times.sort_unstable();
            let cutoff = times[map.len() - target - 1];
            map.retain(|_, (_, used)| *used > cutoff);
        }
    }

    pub fn len(&self) -> usize {
        self.map.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------------------------------------
// Đường dẫn

fn is_reserved_device(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|p| stem.strip_prefix(p).is_some_and(|d| matches!(d, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")))
}

/// Kiểm `rel` về mặt cú pháp và tách thành các đoạn. `""` là chính gốc (không có đoạn nào).
pub fn validate_rel(rel: &str) -> Result<Vec<&str>> {
    if rel.is_empty() {
        return Ok(Vec::new());
    }
    if rel.contains('\0') {
        bail!("đường dẫn không hợp lệ: có ký tự NUL");
    }
    if rel.starts_with('/') || rel.starts_with('\\') {
        bail!("đường dẫn phải tương đối so với gốc: {rel:?}");
    }
    if rel.contains(':') {
        bail!("đường dẫn không được có dấu ':': {rel:?}");
    }
    if rel.contains('\\') {
        bail!("đường dẫn phải dùng dấu '/': {rel:?}");
    }
    let segments: Vec<&str> = rel.split('/').collect();
    for seg in &segments {
        if seg.is_empty() {
            bail!("đường dẫn có đoạn rỗng: {rel:?}");
        }
        if *seg == "." || *seg == ".." {
            bail!("đường dẫn không được có '.' hoặc '..': {rel:?}");
        }
        if seg.eq_ignore_ascii_case(".git") {
            bail!("không được truy cập thư mục .git: {rel:?}");
        }
        // Windows bỏ dấu chấm/khoảng trắng cuối đoạn (".git." thành ".git"): chặn từ đầu.
        if seg.ends_with('.') || seg.ends_with(' ') {
            bail!("đoạn đường dẫn không được kết thúc bằng '.' hoặc khoảng trắng: {rel:?}");
        }
        if is_reserved_device(seg) {
            bail!("đường dẫn dùng tên thiết bị dành riêng của Windows: {rel:?}");
        }
        if seg.chars().any(|c| c.is_control()) {
            bail!("đường dẫn có ký tự điều khiển: {rel:?}");
        }
    }
    Ok(segments)
}

/// Ghép `rel` vào `root` và bảo đảm kết quả nằm trong `root` thật (đã giải symlink/junction).
/// Trả về đường dẫn ghép từ `root` (không có tiền tố `\\?\`), đối tượng không nhất thiết đã tồn tại.
pub fn resolve_inside(root: &Path, rel: &str) -> Result<PathBuf> {
    let segments = validate_rel(rel)?;
    let canon_root = std::fs::canonicalize(root).with_context(|| format!("không mở được thư mục gốc {}", root.display()))?;
    if !canon_root.is_dir() {
        bail!("{} không phải thư mục", root.display());
    }
    let mut target = root.to_path_buf();
    for seg in &segments {
        target.push(seg);
    }
    // Đối tượng chưa có: giải đường dẫn thật của tổ tiên gần nhất còn tồn tại.
    let mut probe = target.as_path();
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    let canon_probe = loop {
        match std::fs::canonicalize(probe) {
            Ok(p) => break p,
            Err(_) => {
                let (Some(name), Some(parent)) = (probe.file_name(), probe.parent()) else {
                    bail!("không xác định được đường dẫn: {rel:?}");
                };
                missing.push(name);
                probe = parent;
            }
        }
    };
    let mut canon_target = canon_probe;
    for name in missing.iter().rev() {
        canon_target.push(name);
    }
    let Ok(below) = canon_target.strip_prefix(&canon_root) else {
        bail!("đường dẫn thoát khỏi thư mục gốc: {rel:?}");
    };
    // Tên rút gọn 8.3 (GIT~1) hay liên kết có thể trỏ vào `.git` mà không lộ ra ở `rel`.
    if below.components().any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case(".git")) {
        bail!("không được truy cập thư mục .git: {rel:?}");
    }
    Ok(target)
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn mtime_ms(meta: &std::fs::Metadata) -> Option<i64> {
    let t = meta.modified().ok()?;
    Some(match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    })
}

fn display_path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn join_rel(rel: &str, name: &str) -> String {
    if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") }
}

// ---------------------------------------------------------------------------------------------
// Thư mục, tệp

/// Liệt kê một thư mục: thư mục trước, rồi tệp và liên kết; `.git` luôn bị ẩn; liên kết
/// (symlink, junction) không bao giờ được theo.
pub fn list_dir(root: &Path, rel: &str) -> Result<DirListing> {
    let mut dir = resolve_inside(root, rel)?;
    if rel.is_empty() {
        // Gốc đã được giải và kiểm tra ở `resolve_inside`; gốc có thể chính là symlink/junction
        // nên liệt kê qua đường dẫn thật. Việc từ chối liên kết chỉ áp dụng cho mục bên dưới gốc.
        dir = std::fs::canonicalize(&dir).with_context(|| format!("Không đọc được thư mục {rel:?}"))?;
    }
    let meta = std::fs::symlink_metadata(&dir).with_context(|| format!("Không đọc được thư mục {rel:?}"))?;
    if !rel.is_empty() && is_link(&meta) {
        bail!("{rel:?} là liên kết, không mở rộng");
    }
    if !meta.is_dir() {
        bail!("{rel:?} không phải thư mục");
    }
    let read = std::fs::read_dir(&dir).map_err(|e| anyhow::anyhow!("Không đọc được thư mục {rel:?}: {e}"))?;
    let mut entries = Vec::new();
    for item in read {
        let item = item.map_err(|e| anyhow::anyhow!("Không đọc được thư mục {rel:?}: {e}"))?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let Ok(file_type) = item.file_type() else { continue };
        let meta = item.metadata().ok();
        let (kind, size, mtime) = if file_type.is_symlink() {
            ("link", None, None)
        } else if file_type.is_dir() {
            ("dir", None, None)
        } else {
            ("file", meta.as_ref().map(|m| m.len()), meta.as_ref().and_then(mtime_ms))
        };
        entries.push(DirEntry { rel: join_rel(rel, &name), name, kind, size, mtime_ms: mtime });
    }
    entries.sort_by(|a, b| {
        let group = |e: &DirEntry| u8::from(e.kind != "dir");
        group(a)
            .cmp(&group(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    let total = entries.len();
    entries.truncate(MAX_ENTRIES);
    Ok(DirListing { entries, total, truncated: total > MAX_ENTRIES })
}

pub fn stat_file(root: &Path, rel: &str) -> Result<FileStat> {
    let path = resolve_inside(root, rel)?;
    Ok(match std::fs::metadata(&path) {
        Ok(m) => FileStat {
            path: display_path(&path),
            exists: true,
            is_dir: m.is_dir(),
            size: m.is_file().then_some(m.len()),
            mtime_ms: mtime_ms(&m),
        },
        Err(_) => FileStat { path: display_path(&path), exists: false, is_dir: false, size: None, mtime_ms: None },
    })
}

fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(BINARY_SCAN).any(|b| *b == 0)
}

pub fn read_file(root: &Path, rel: &str) -> Result<FileContent> {
    let path = resolve_inside(root, rel)?;
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(_) => bail!("Tệp không còn: {rel}"),
    };
    if meta.is_dir() {
        bail!("{rel:?} là thư mục, không phải tệp");
    }
    let file = std::fs::File::open(&path).map_err(|e| anyhow::anyhow!("Không mở được tệp {rel:?}: {e}"))?;
    let mut buf = Vec::new();
    file.take(MAX_FILE_BYTES).read_to_end(&mut buf).map_err(|e| anyhow::anyhow!("Không đọc được tệp {rel:?}: {e}"))?;
    let size = meta.len();
    let base = FileContent { path: display_path(&path), size, mtime_ms: mtime_ms(&meta).unwrap_or(0), kind: "binary", text: None, truncated: false };
    if looks_binary(&buf) {
        return Ok(base);
    }
    Ok(FileContent { kind: "text", text: Some(String::from_utf8_lossy(&buf).into_owned()), truncated: size > MAX_FILE_BYTES, ..base })
}

/// Cắt bản vá ở `PATCH_LIMIT` byte, trên ranh giới ký tự. Trả về (bản vá, có bị cắt không).
pub fn truncate_patch(mut patch: String) -> (String, bool) {
    let truncated = patch.len() > PATCH_LIMIT;
    if truncated {
        let mut cut = PATCH_LIMIT;
        while !patch.is_char_boundary(cut) {
            cut -= 1;
        }
        patch.truncate(cut);
    }
    (patch, truncated)
}

// ---------------------------------------------------------------------------------------------
// Git (chỉ đọc)

/// Chạy git, giữ nguyên từng byte đầu ra (không cắt khoảng trắng: dòng porcelain có thể bắt đầu
/// bằng dấu cách). `GIT_OPTIONAL_LOCKS=0` để git không ghi lại index hay lấy khoá.
async fn git_read_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    git_output(dir, args, true).await
}

/// `literal_pathspecs = false` cho lệnh nhận đường dẫn chứ không phải pathspec (`check-ignore` từ chối
/// `--literal-pathspecs`); đường dẫn của nó vốn đã được hiểu theo nghĩa đen.
async fn git_output(dir: &Path, args: &[&str], literal_pathspecs: bool) -> Result<std::process::Output> {
    let mut cmd = Command::new("git");
    hide_console(&mut cmd).arg("-C").arg(dir);
    if literal_pathspecs {
        cmd.arg("--literal-pathspecs");
    }
    cmd.args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.output().await.context("không chạy được git")
}

async fn git_read(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git_read_output(dir, args).await?;
    if !out.status.success() {
        bail!("git {} thất bại: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// Mốc so sánh của repo: HEAD nếu có, không thì cây rỗng (repo chưa có commit).
pub async fn resolve_base(root: &Path) -> Result<String> {
    let out = git_read_output(root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    if out.status.code() == Some(1) {
        return Ok(EMPTY_TREE.to_string());
    }
    bail!("{}", String::from_utf8_lossy(&out.stderr).trim())
}

fn split_nul(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split(|b| *b == 0).filter(|s| !s.is_empty())
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `git diff --numstat -z --no-renames`: "added\tremoved\tpath\0".
fn parse_numstat(bytes: &[u8]) -> HashMap<String, (Option<u64>, Option<u64>)> {
    let mut map = HashMap::new();
    for rec in split_nul(bytes) {
        let mut parts = rec.splitn(3, |b| *b == b'\t');
        let (Some(a), Some(r), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let num = |s: &[u8]| std::str::from_utf8(s).ok().and_then(|s| s.parse::<u64>().ok());
        map.insert(lossy(path), (num(a), num(r)));
    }
    map
}

/// `git diff --name-status -z --no-renames`: "M\0path\0".
fn parse_name_status(bytes: &[u8]) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    let mut it = split_nul(bytes);
    while let (Some(code), Some(path)) = (it.next(), it.next()) {
        let status = match code.first() {
            Some(b'A') => "added",
            Some(b'D') => "deleted",
            _ => "modified",
        };
        out.push((lossy(path), status));
    }
    out
}

/// `git status --porcelain -z --ignored`: các mục "!! path", bỏ dấu '/' cuối của thư mục gộp.
fn parse_ignored(bytes: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = split_nul(bytes)
        .filter_map(|rec| rec.strip_prefix(b"!! "))
        .map(|p| lossy(p).trim_end_matches('/').to_string())
        .filter(|p| !p.is_empty())
        .collect();
    out.sort();
    out
}

/// Số dòng như `git diff --numstat`: số '\n', cộng 1 nếu tệp không rỗng và không kết thúc bằng '\n'.
fn count_lines(bytes: &[u8]) -> u64 {
    let newlines = bytes.iter().filter(|b| **b == b'\n').count() as u64;
    newlines + u64::from(bytes.last().is_some_and(|b| *b != b'\n'))
}

/// Số dòng của tệp chưa theo dõi; `None` nếu nhị phân, quá lớn hoặc không đọc được.
fn untracked_lines(cache: &LineCache, path: &Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let key = (path.to_path_buf(), meta.len(), mtime_ms(&meta).unwrap_or(0));
    if let Some(hit) = cache.get(&key) {
        return hit;
    }
    let lines = if meta.len() > MAX_FILE_BYTES {
        None
    } else {
        std::fs::read(path).ok().filter(|b| !looks_binary(b)).map(|b| count_lines(&b))
    };
    cache.put(key, lines);
    lines
}

/// Trạng thái cây so với `base` (`None`: HEAD, hoặc cây rỗng khi chưa có commit): tệp đổi, tệp
/// chưa theo dõi, và các mục bị gitignore. Lỗi git trả về trong `git_error`, không phải `Err`,
/// để giao diện vẫn hiện được cây. Chỉ `Err` khi thư mục gốc không còn.
pub async fn tree_status(root: &Path, base: Option<&str>, cache: &LineCache) -> Result<TreeStatus> {
    if !root.is_dir() {
        bail!("Thư mục gốc không còn: {}", root.display());
    }
    let base = match base {
        Some(b) => b.to_string(),
        None => match resolve_base(root).await {
            Ok(b) => b,
            Err(e) => return Ok(TreeStatus { git_error: Some(format!("{e:#}")), ..Default::default() }),
        },
    };
    let result = collect_status(root, &base, cache).await;
    Ok(match result {
        Ok((changes, ignored)) => TreeStatus { base: Some(base), changes, ignored, git_error: None },
        Err(e) => TreeStatus { base: Some(base), git_error: Some(format!("{e:#}")), ..Default::default() },
    })
}

/// Trạng thái của MỘT đường dẫn (`rel` khác rỗng) so với `base`, chỉ chạy git trên đúng đường dẫn đó
/// nên rẻ hơn [`tree_status`] nhiều. Kết quả giống hệt mục tương ứng của `tree_status`. Lỗi git trả về
/// trong `git_error`; `Err` khi `rel` không hợp lệ hoặc thư mục gốc không còn.
pub async fn file_status(root: &Path, rel: &str, base: Option<&str>, cache: &LineCache) -> Result<FileStatus> {
    resolve_inside(root, rel)?;
    if rel.is_empty() {
        bail!("cần chọn một tệp");
    }
    if !root.is_dir() {
        bail!("Thư mục gốc không còn: {}", root.display());
    }
    let base = match base {
        Some(b) => b.to_string(),
        None => match resolve_base(root).await {
            Ok(b) => b,
            Err(e) => return Ok(FileStatus { git_error: Some(format!("{e:#}")), ..Default::default() }),
        },
    };
    Ok(match collect_file_status(root, rel, &base, cache).await {
        Ok((change, ignored)) => FileStatus { change, ignored, git_error: None },
        Err(e) => FileStatus { git_error: Some(format!("{e:#}")), ..Default::default() },
    })
}

/// `git check-ignore -q`: 0 là bị bỏ qua, 1 là không. Mục đã theo dõi không bao giờ bị coi là bị bỏ qua.
async fn is_ignored(root: &Path, rel: &str) -> Result<bool> {
    let out = git_output(root, &["check-ignore", "-q", "--", rel], false).await?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("git check-ignore thất bại: {}", String::from_utf8_lossy(&out.stderr).trim()),
    }
}

async fn collect_file_status(root: &Path, rel: &str, base: &str, cache: &LineCache) -> Result<(Option<FileChange>, bool)> {
    let (numstat_args, names_args) = (diff_args("--numstat", base, Some(rel)), diff_args("--name-status", base, Some(rel)));
    let others_args = ["ls-files", "--others", "--exclude-standard", "-z", "--", rel];
    let (numstat, names, others, ignored) = tokio::join!(
        git_read(root, &numstat_args),
        git_read(root, &names_args),
        git_read(root, &others_args),
        is_ignored(root, rel),
    );
    let changes = build_changes(root, cache, &numstat?, &names?, &others?).await?;
    Ok((changes.into_iter().find(|c| c.path == rel), ignored?))
}

/// Tham số `git diff` cho trạng thái: không màu, không công cụ diff ngoài, không textconv để cấu hình
/// của người dùng không làm đổi đầu ra.
fn diff_args<'a>(format: &'a str, base: &'a str, rel: Option<&'a str>) -> Vec<&'a str> {
    let mut args = vec!["diff", format, "-z", "--no-renames", "--no-color", "--no-ext-diff", "--no-textconv", base, "--"];
    args.extend(rel);
    args
}

async fn collect_status(root: &Path, base: &str, cache: &LineCache) -> Result<(Vec<FileChange>, Vec<String>)> {
    let status_args = ["status", "--porcelain", "-z", "--ignored", "--untracked-files=normal", "--no-renames"];
    let (numstat_args, names_args) = (diff_args("--numstat", base, None), diff_args("--name-status", base, None));
    let others_args = ["ls-files", "--others", "--exclude-standard", "-z"];
    let (numstat, names, others, status) = tokio::join!(
        git_read(root, &numstat_args),
        git_read(root, &names_args),
        git_read(root, &others_args),
        git_read(root, &status_args),
    );
    let changes = build_changes(root, cache, &numstat?, &names?, &others?).await?;
    Ok((changes, parse_ignored(&status?)))
}

/// Ghép đầu ra numstat, name-status và ls-files --others thành danh sách thay đổi, đã sắp xếp.
/// Mục chưa theo dõi có dấu '/' cuối (repo lồng nhau, worktree) là thư mục: bỏ dấu '/', `dir = true`.
async fn build_changes(root: &Path, cache: &LineCache, numstat: &[u8], names: &[u8], others: &[u8]) -> Result<Vec<FileChange>> {
    let counts = parse_numstat(numstat);
    let mut changes: Vec<FileChange> = parse_name_status(names)
        .into_iter()
        .map(|(path, status)| {
            let (added, removed) = counts.get(&path).copied().unwrap_or((None, None));
            FileChange { path, status, added, removed, dir: false }
        })
        .collect();

    // (đường dẫn, là thư mục)
    let paths: Vec<(String, bool)> = split_nul(others)
        .map(lossy)
        .map(|p| match p.strip_suffix('/') {
            Some(dir) => (dir.to_string(), true),
            None => (p, false),
        })
        .collect();
    // Đọc tệp là việc chặn: đưa sang luồng riêng khỏi runtime async.
    let (root_owned, cache_owned) = (root.to_path_buf(), cache.clone());
    let untracked: Vec<(String, bool, Option<u64>)> = tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|(p, dir)| {
                let lines = if dir { None } else { untracked_lines(&cache_owned, &root_owned.join(&p)) };
                (p, dir, lines)
            })
            .collect()
    })
    .await?;
    let seen: HashSet<String> = changes.iter().map(|c| c.path.clone()).collect();
    for (path, dir, lines) in untracked {
        if seen.contains(&path) {
            continue;
        }
        changes.push(FileChange { path, status: "added", added: lines, removed: lines.map(|_| 0), dir });
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

/// Bản vá của một tệp so với `base`; tệp chưa theo dõi được dựng thành bản vá "thêm mới".
pub async fn file_diff(root: &Path, rel: &str, base: Option<&str>) -> Result<FileDiff> {
    let path = resolve_inside(root, rel)?;
    if rel.is_empty() {
        bail!("cần chọn một tệp");
    }
    let base = match base {
        Some(b) => b.to_string(),
        None => resolve_base(root).await?,
    };
    let patch = git_read(root, &["-c", "core.quotepath=off", "diff", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", &base, "--", rel]).await?;
    if !patch.is_empty() {
        let (patch, truncated) = truncate_patch(lossy(&patch));
        return Ok(FileDiff { patch, truncated });
    }
    let others = git_read(root, &["ls-files", "--others", "--exclude-standard", "-z", "--", rel]).await?;
    let is_untracked = split_nul(&others).any(|p| p == rel.as_bytes());
    if !is_untracked || !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return Ok(FileDiff { patch: String::new(), truncated: false });
    }
    let rel_owned = rel.to_string();
    let (patch, truncated) = tokio::task::spawn_blocking(move || synth_new_file_patch(&path, &rel_owned)).await??;
    Ok(FileDiff { patch, truncated })
}

fn synth_new_file_patch(path: &Path, rel: &str) -> Result<(String, bool)> {
    let file = std::fs::File::open(path).map_err(|e| anyhow::anyhow!("Không mở được tệp {rel:?}: {e}"))?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::new();
    file.take(MAX_FILE_BYTES).read_to_end(&mut buf).map_err(|e| anyhow::anyhow!("Không đọc được tệp {rel:?}: {e}"))?;
    if looks_binary(&buf) {
        return Ok(("Tệp nhị phân mới, không hiển thị bản vá".to_string(), false));
    }
    let text = String::from_utf8_lossy(&buf);
    let lines = count_lines(&buf);
    let mut patch = format!("--- /dev/null\n+++ b/{rel}\n");
    if lines > 0 {
        patch.push_str(&format!("@@ -0,0 +1,{lines} @@\n"));
        for line in text.split_inclusive('\n') {
            patch.push('+');
            patch.push_str(line);
            if !line.ends_with('\n') {
                patch.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    let (patch, cut) = truncate_patch(patch);
    Ok((patch, cut || size > MAX_FILE_BYTES))
}

// ---------------------------------------------------------------------------------------------
// Hiện trong trình quản lý tệp

/// Việc duy nhất `reveal` được phép làm: chọn một mục đã có (không bao giờ mở nó), hoặc mở một
/// THƯ MỤC thật. Đường dẫn không phải thư mục không bao giờ được đưa cho trình quản lý tệp để "mở".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealAction {
    Select(PathBuf),
    OpenDir(PathBuf),
}

/// Quyết định cách hiện `path`: tồn tại thì chọn nó; không thì leo lên tổ tiên gần nhất còn tồn tại
/// (liên kết tính là tồn tại, không được theo): thư mục thật thì mở nó, còn lại (tệp, liên kết) thì chọn nó.
pub fn plan_reveal(path: &Path) -> Result<RevealAction> {
    if std::fs::symlink_metadata(path).is_ok() {
        return Ok(RevealAction::Select(path.to_path_buf()));
    }
    for ancestor in path.ancestors().skip(1) {
        if let Ok(meta) = std::fs::symlink_metadata(ancestor) {
            return Ok(if meta.is_dir() { RevealAction::OpenDir(ancestor.to_path_buf()) } else { RevealAction::Select(ancestor.to_path_buf()) });
        }
    }
    bail!("Không tìm thấy thư mục để mở: {}", path.display())
}

/// Mở trình quản lý tệp của hệ điều hành tại `path` (chọn sẵn mục nếu được). Không bao giờ mở
/// tệp bằng ứng dụng mặc định. Mục không còn thì mở thư mục cha gần nhất còn tồn tại.
pub fn reveal(path: &Path) -> Result<()> {
    let action = plan_reveal(path)?;
    let mut cmd;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let (RevealAction::Select(target) | RevealAction::OpenDir(target)) = &action;
        let native = target.to_string_lossy().replace('/', "\\");
        if native.contains('"') {
            bail!("đường dẫn có ký tự không hợp lệ");
        }
        cmd = std::process::Command::new("explorer");
        match &action {
            RevealAction::Select(_) => cmd.raw_arg(format!("/select,\"{native}\"")),
            RevealAction::OpenDir(_) => cmd.raw_arg(format!("\"{native}\"")),
        };
    }
    #[cfg(target_os = "macos")]
    {
        cmd = std::process::Command::new("open");
        match &action {
            RevealAction::Select(target) => cmd.arg("-R").arg(target),
            // `open -R <thư mục>` chỉ hiển thị thư mục (được chọn) trong thư mục cha ở Finder, không bao giờ
            // khởi chạy gì; `open <thư mục>` hay `open -a Finder <thư mục>` có thể chạy gói .app/.pkg/.workflow.
            RevealAction::OpenDir(dir) => cmd.arg("-R").arg(dir),
        };
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        cmd = std::process::Command::new("xdg-open");
        let dir = match &action {
            RevealAction::OpenDir(dir) => dir.clone(),
            RevealAction::Select(target) => target.parent().map(Path::to_path_buf).context("Không tìm thấy thư mục để mở")?,
        };
        cmd.arg(dir);
    }
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().context("không mở được trình quản lý tệp")?;
    // Mã thoát của explorer không có nghĩa; chỉ thu dọn tiến trình.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git;

    fn temp(tag: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("studio-files-{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn repo(tag: &str) -> PathBuf {
        let dir = temp(tag);
        git(&dir, &["init", "-b", "main"]).await.unwrap();
        git(&dir, &["config", "user.email", "dev@example.com"]).await.unwrap();
        git(&dir, &["config", "user.name", "Dev"]).await.unwrap();
        dir
    }

    async fn commit_all(dir: &Path) {
        git(dir, &["add", "-A"]).await.unwrap();
        git(dir, &["commit", "-m", "c"]).await.unwrap();
    }

    fn change<'a>(s: &'a TreeStatus, path: &str) -> &'a FileChange {
        s.changes.iter().find(|c| c.path == path).unwrap_or_else(|| panic!("không có {path} trong {:?}", s.changes))
    }

    #[tokio::test]
    async fn counts_modified_added_deleted_and_staged() {
        let dir = repo("counts").await;
        std::fs::write(dir.join("m.txt"), "a\nb\nc\n").unwrap();
        std::fs::write(dir.join("d.txt"), "x\ny\n").unwrap();
        commit_all(&dir).await;
        std::fs::write(dir.join("m.txt"), "a\nB\nc\nd\n").unwrap();
        std::fs::remove_file(dir.join("d.txt")).unwrap();
        std::fs::write(dir.join("u.txt"), "một\nhai\nba").unwrap(); // không '\n' cuối: vẫn 3 dòng
        std::fs::write(dir.join("staged.txt"), "s1\ns2\n").unwrap();
        git(&dir, &["add", "staged.txt"]).await.unwrap();

        let cache = LineCache::default();
        let st = tree_status(&dir, None, &cache).await.unwrap();
        assert!(st.git_error.is_none(), "{:?}", st.git_error);
        assert_eq!(st.base.as_deref().map(str::len), Some(40));
        let m = change(&st, "m.txt");
        assert_eq!((m.status, m.added, m.removed), ("modified", Some(2), Some(1)));
        let d = change(&st, "d.txt");
        assert_eq!((d.status, d.added, d.removed), ("deleted", Some(0), Some(2)));
        let u = change(&st, "u.txt");
        assert_eq!((u.status, u.added, u.removed), ("added", Some(3), Some(0)));
        let s = change(&st, "staged.txt");
        assert_eq!((s.status, s.added, s.removed), ("added", Some(2), Some(0)));
        assert_eq!(st.changes.len(), 4);
        assert_eq!(cache.len(), 1, "chỉ tệp chưa theo dõi được đệm");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn binary_and_large_untracked_have_no_counts() {
        let dir = repo("binary").await;
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        commit_all(&dir).await;
        std::fs::write(dir.join("bin.dat"), [1u8, 0, 2, 3]).unwrap();
        std::fs::write(dir.join("big.txt"), "x\n".repeat(600_000)).unwrap(); // 1,2 MiB
        std::fs::write(dir.join("a.txt"), [0u8, 1, 2]).unwrap(); // tệp đã theo dõi thành nhị phân
        let st = tree_status(&dir, None, &LineCache::default()).await.unwrap();
        for p in ["bin.dat", "big.txt"] {
            let c = change(&st, p);
            assert_eq!((c.status, c.added, c.removed), ("added", None, None), "{p}");
        }
        let a = change(&st, "a.txt");
        assert_eq!((a.status, a.added, a.removed), ("modified", None, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn vietnamese_names_round_trip() {
        let dir = repo("viet").await;
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        std::fs::create_dir_all(dir.join("thư mục")).unwrap();
        std::fs::write(dir.join("thư mục/Tệp đã có.md"), "cũ\n").unwrap();
        commit_all(&dir).await;
        std::fs::write(dir.join("Mô hình đội.md"), "# Mô hình\n").unwrap();
        std::fs::write(dir.join("thư mục/Tệp đã có.md"), "mới\nthêm\n").unwrap();
        let st = tree_status(&dir, None, &LineCache::default()).await.unwrap();
        assert_eq!(change(&st, "Mô hình đội.md").status, "added");
        assert_eq!(change(&st, "thư mục/Tệp đã có.md").status, "modified");

        let top = list_dir(&dir, "").unwrap();
        assert!(top.entries.iter().any(|e| e.name == "Mô hình đội.md" && e.rel == "Mô hình đội.md" && e.kind == "file"));
        let sub = list_dir(&dir, "thư mục").unwrap();
        assert_eq!(sub.entries[0].rel, "thư mục/Tệp đã có.md");
        let read = read_file(&dir, "Mô hình đội.md").unwrap();
        assert_eq!(read.text.as_deref(), Some("# Mô hình\n"));
        // Bản vá của tệp chưa theo dõi và đã theo dõi, tên tiếng Việt không bị trích dẫn.
        let d = file_diff(&dir, "Mô hình đội.md", None).await.unwrap();
        assert_eq!(d.patch, "--- /dev/null\n+++ b/Mô hình đội.md\n@@ -0,0 +1,1 @@\n+# Mô hình\n");
        let d = file_diff(&dir, "thư mục/Tệp đã có.md", None).await.unwrap();
        assert!(d.patch.contains("-cũ") && d.patch.contains("+mới") && d.patch.contains("b/thư mục/Tệp đã có.md"), "{}", d.patch);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn repo_without_commits_uses_empty_tree() {
        let dir = repo("nocommit").await;
        std::fs::write(dir.join("idx.txt"), "1\n2\n").unwrap();
        git(&dir, &["add", "idx.txt"]).await.unwrap();
        std::fs::write(dir.join("new.txt"), "n\n").unwrap();
        let st = tree_status(&dir, None, &LineCache::default()).await.unwrap();
        assert!(st.git_error.is_none(), "{:?}", st.git_error);
        assert_eq!(st.base.as_deref(), Some(EMPTY_TREE));
        let i = change(&st, "idx.txt");
        assert_eq!((i.status, i.added, i.removed), ("added", Some(2), Some(0)));
        let n = change(&st, "new.txt");
        assert_eq!((n.status, n.added, n.removed), ("added", Some(1), Some(0)));
        let d = file_diff(&dir, "idx.txt", None).await.unwrap();
        assert!(d.patch.contains("+1") && d.patch.contains("+2"), "{}", d.patch);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ignored_entries_are_collapsed() {
        let dir = repo("ignored").await;
        std::fs::write(dir.join(".gitignore"), "node_modules/\ntarget/\n.claude/*\n*.log\n").unwrap();
        std::fs::create_dir_all(dir.join("app/node_modules/x")).unwrap();
        std::fs::write(dir.join("app/node_modules/x/i.js"), "1").unwrap();
        std::fs::write(dir.join("app/main.js"), "1").unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::write(dir.join("target/debug/o"), "1").unwrap();
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::write(dir.join(".claude/settings.local.json"), "{}").unwrap();
        std::fs::write(dir.join("run.log"), "x").unwrap();
        commit_all(&dir).await;
        let st = tree_status(&dir, None, &LineCache::default()).await.unwrap();
        assert!(st.git_error.is_none(), "{:?}", st.git_error);
        for want in ["app/node_modules", "target", "run.log"] {
            assert!(st.ignored.iter().any(|p| p == want), "thiếu {want} trong {:?}", st.ignored);
        }
        assert!(
            st.ignored.iter().any(|p| p == ".claude" || p == ".claude/settings.local.json"),
            "{:?}",
            st.ignored
        );
        assert!(st.ignored.iter().all(|p| !p.ends_with('/')));
        assert!(st.changes.is_empty(), "{:?}", st.changes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn git_failures_are_reported_not_raised() {
        let dir = temp("notrepo");
        let st = tree_status(&dir, None, &LineCache::default()).await.unwrap();
        assert!(st.git_error.is_some() && st.changes.is_empty());
        let st = tree_status(&dir, Some("deadbeef"), &LineCache::default()).await.unwrap();
        assert!(st.git_error.is_some());
        assert!(tree_status(&dir.join("khong-co"), None, &LineCache::default()).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_is_hidden_dir_and_worktree_file() {
        let dir = temp("hidegit");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/config"), "[x]").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/.git"), "gitdir: ../elsewhere").unwrap(); // worktree: .git là tệp
        std::fs::write(dir.join("sub/ok.txt"), "1").unwrap();
        let top = list_dir(&dir, "").unwrap();
        assert!(top.entries.iter().all(|e| e.name != ".git"), "{:?}", top.entries);
        let sub = list_dir(&dir, "sub").unwrap();
        assert_eq!(sub.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["ok.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sort_order_and_truncation() {
        let dir = temp("sort");
        for d in ["zeta", "Alpha", "beta"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        for f in ["b.txt", "A.txt", "c.txt"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let l = list_dir(&dir, "").unwrap();
        let names: Vec<_> = l.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "beta", "zeta", "A.txt", "b.txt", "c.txt"]);
        assert_eq!((l.total, l.truncated), (6, false));
        assert_eq!(l.entries[3].size, Some(1));
        assert!(l.entries[3].mtime_ms.is_some() && l.entries[0].size.is_none());

        let big = temp("big");
        for i in 0..2105 {
            std::fs::write(big.join(format!("f{i:04}.txt")), "").unwrap();
        }
        let l = list_dir(&big, "").unwrap();
        assert_eq!((l.entries.len(), l.total, l.truncated), (2000, 2105, true));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&big);
    }

    #[test]
    fn rel_rejections() {
        let dir = temp("rel");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/config"), "secret").unwrap();
        for bad in [
            "..", "../x", "a/../b", "a/..", "/x", "\\x", "C:/x", "C:", "a\\b", "a//b", "a/", "./a", "a/./b", ".git", ".git/config",
            ".GIT/config", "a/.Git/x", "x:stream", "a\0b", "CON", "a/nul.txt", ".git.", ".git ", "a.", "a/b ",
        ] {
            assert!(resolve_inside(&dir, bad).is_err(), "phải từ chối {bad:?}");
            assert!(read_file(&dir, bad).is_err(), "phải từ chối đọc {bad:?}");
        }
        assert_eq!(resolve_inside(&dir, "").unwrap(), dir);
        assert_eq!(resolve_inside(&dir, "a").unwrap(), dir.join("a"));
        // Đích chưa tồn tại vẫn hợp lệ nếu nằm trong gốc.
        assert_eq!(resolve_inside(&dir, "a/chua-co/x.txt").unwrap(), dir.join("a").join("chua-co").join("x.txt"));
        assert!(resolve_inside(&dir.join("khong-co"), "").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_cases() {
        let dir = temp("read");
        std::fs::write(dir.join("t.txt"), "xin chào\n").unwrap();
        std::fs::write(dir.join("empty.txt"), "").unwrap();
        std::fs::write(dir.join("b.bin"), [b'a', 0, b'b']).unwrap();
        std::fs::write(dir.join("big.txt"), "ê".repeat(600_000)).unwrap(); // 1,2 MB
        std::fs::create_dir_all(dir.join("d")).unwrap();

        let t = read_file(&dir, "t.txt").unwrap();
        assert_eq!((t.kind, t.text.as_deref(), t.truncated, t.size), ("text", Some("xin chào\n"), false, 10));
        assert!(t.mtime_ms > 0);
        let e = read_file(&dir, "empty.txt").unwrap();
        assert_eq!((e.kind, e.text.as_deref(), e.size), ("text", Some(""), 0));
        let b = read_file(&dir, "b.bin").unwrap();
        assert_eq!((b.kind, b.text.is_none(), b.size), ("binary", true, 3));
        let big = read_file(&dir, "big.txt").unwrap();
        assert!(big.truncated && big.size == 1_200_000 && big.text.unwrap().len() >= 1_000_000);
        let missing = read_file(&dir, "khong-co.txt").unwrap_err().to_string();
        assert_eq!(missing, "Tệp không còn: khong-co.txt");
        assert!(read_file(&dir, "d").is_err());

        let s = stat_file(&dir, "t.txt").unwrap();
        assert!(s.exists && !s.is_dir && s.size == Some(10));
        let s = stat_file(&dir, "d").unwrap();
        assert!(s.exists && s.is_dir);
        let s = stat_file(&dir, "chua/co.txt").unwrap();
        assert!(!s.exists && s.path.ends_with("co.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn file_diff_cases() {
        let dir = repo("fdiff").await;
        std::fs::write(dir.join("a.txt"), "1\n").unwrap();
        commit_all(&dir).await;
        // Không đổi: bản vá rỗng.
        let d = file_diff(&dir, "a.txt", None).await.unwrap();
        assert!(d.patch.is_empty() && !d.truncated);
        // Tệp chưa theo dõi: không có '\n' cuối, nhị phân, lớn, rỗng.
        std::fs::write(dir.join("n.txt"), "x\ny").unwrap();
        let d = file_diff(&dir, "n.txt", None).await.unwrap();
        assert_eq!(d.patch, "--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+x\n+y\n\\ No newline at end of file\n");
        std::fs::write(dir.join("b.bin"), [0u8, 1]).unwrap();
        assert_eq!(file_diff(&dir, "b.bin", None).await.unwrap().patch, "Tệp nhị phân mới, không hiển thị bản vá");
        std::fs::write(dir.join("big.txt"), "dòng dài\n".repeat(200_000)).unwrap();
        let d = file_diff(&dir, "big.txt", None).await.unwrap();
        assert!(d.truncated && d.patch.len() <= PATCH_LIMIT && d.patch.starts_with("--- /dev/null"));
        std::fs::write(dir.join("empty.txt"), "").unwrap();
        assert_eq!(file_diff(&dir, "empty.txt", None).await.unwrap().patch, "--- /dev/null\n+++ b/empty.txt\n");
        // Tệp tracked bị sửa lớn: cắt tại ranh giới ký tự.
        std::fs::write(dir.join("a.txt"), "ệ\n".repeat(100_000)).unwrap();
        let d = file_diff(&dir, "a.txt", None).await.unwrap();
        assert!(d.truncated && d.patch.len() <= PATCH_LIMIT);
        assert!(file_diff(&dir, ".git/config", None).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GIT_OPTIONAL_LOCKS=0: đọc trạng thái không ghi lại `.git/index` dù mtime tệp đã đổi.
    #[tokio::test]
    async fn tree_status_does_not_touch_git_index() {
        let dir = repo("index").await;
        std::fs::write(dir.join("a.txt"), "một\n").unwrap();
        std::fs::write(dir.join("b.txt"), "hai\n").unwrap();
        commit_all(&dir).await;
        // Đổi nội dung (và mtime) của tệp đã theo dõi: `git status` thường sẽ làm mới và ghi lại index.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(dir.join("a.txt"), "một\nthêm\n").unwrap();
        let index = dir.join(".git/index");
        let before = (std::fs::read(&index).unwrap(), std::fs::metadata(&index).unwrap().modified().unwrap());
        for _ in 0..3 {
            let st = tree_status(&dir, None, &LineCache::default()).await.unwrap();
            assert_eq!(change(&st, "a.txt").status, "modified");
            file_diff(&dir, "a.txt", None).await.unwrap();
        }
        let after = (std::fs::read(&index).unwrap(), std::fs::metadata(&index).unwrap().modified().unwrap());
        assert!(before == after, ".git/index bị ghi lại");
        assert!(!dir.join(".git/index.lock").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn line_cache_is_reused_and_bounded() {
        let dir = temp("cache");
        let f = dir.join("x.txt");
        std::fs::write(&f, "a\nb\n").unwrap();
        let cache = LineCache::default();
        assert_eq!(untracked_lines(&cache, &f), Some(2));
        assert_eq!(untracked_lines(&cache, &f), Some(2));
        assert_eq!(cache.len(), 1);
        // Đổi kích thước thì khoá khác, tính lại.
        std::fs::write(&f, "a\nb\nc\n").unwrap();
        assert_eq!(untracked_lines(&cache, &f), Some(3));
        for i in 0..CACHE_LIMIT + 5 {
            cache.put((PathBuf::from(format!("p{i}")), 1, 1), Some(1));
        }
        assert!(cache.len() <= CACHE_LIMIT);
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"a"), 1);
        assert_eq!(count_lines(b"a\n"), 1);
        assert_eq!(count_lines(b"\n\n"), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn line_cache_evicts_least_recently_used_not_everything() {
        let cache = LineCache::default();
        let t0 = Instant::now();
        let key = |i: usize| (PathBuf::from(format!("p{i}")), 1, 1);
        for i in 0..CACHE_LIMIT {
            cache.put_at(key(i), Some(i as u64), t0 + Duration::from_millis(i as u64));
        }
        assert_eq!(cache.len(), CACHE_LIMIT);
        // Hỏi lại mục cũ nhất: nó thành mục mới dùng nhất.
        assert_eq!(cache.get_at(&key(0), t0 + Duration::from_millis(CACHE_LIMIT as u64)), Some(Some(0)));
        for i in CACHE_LIMIT..CACHE_LIMIT + 10 {
            cache.put_at(key(i), Some(i as u64), t0 + Duration::from_millis(i as u64 + 1));
        }
        assert!(cache.len() <= CACHE_LIMIT && cache.len() >= CACHE_LIMIT / 2, "không xoá sạch: {}", cache.len());
        let now = t0 + Duration::from_millis(CACHE_LIMIT as u64 + 20);
        assert_eq!(cache.get_at(&key(0), now), Some(Some(0)), "mục vừa dùng được giữ");
        assert_eq!(cache.get_at(&key(CACHE_LIMIT + 9), now), Some(Some((CACHE_LIMIT + 9) as u64)), "mục mới nhất được giữ");
        assert_eq!(cache.get_at(&key(1), now), None, "mục dùng lâu nhất bị loại");
    }

    #[test]
    fn line_cache_drops_idle_entries_but_keeps_hot_ones() {
        let cache = LineCache::default();
        let t0 = Instant::now();
        let key = |i: usize| (PathBuf::from(format!("q{i}")), 1, 1);
        for i in 0..CACHE_LIMIT {
            cache.put_at(key(i), Some(1), t0);
        }
        let later = t0 + CACHE_MAX_IDLE + Duration::from_secs(60);
        assert!(cache.get_at(&key(7), later).is_some());
        cache.put_at(key(CACHE_LIMIT), Some(2), later);
        assert_eq!(cache.len(), 2, "mục quá 5 phút không dùng bị loại, mục nóng ở lại");
        assert!(cache.get_at(&key(7), later).is_some() && cache.get_at(&key(CACHE_LIMIT), later).is_some());
    }

    #[test]
    fn plan_reveal_never_opens_a_file() {
        let dir = temp("reveal");
        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/a.txt"), "x").unwrap();
        std::fs::write(dir.join("tool.cmd"), "echo pwned").unwrap();
        assert_eq!(plan_reveal(&dir.join("d/a.txt")).unwrap(), RevealAction::Select(dir.join("d/a.txt")));
        assert_eq!(plan_reveal(&dir.join("d")).unwrap(), RevealAction::Select(dir.join("d")));
        assert_eq!(plan_reveal(&dir.join("d/missing.txt")).unwrap(), RevealAction::OpenDir(dir.join("d")));
        assert_eq!(plan_reveal(&dir.join("d/x/y/z.txt")).unwrap(), RevealAction::OpenDir(dir.join("d")));
        // Dưới một TỆP đang có: chọn tệp, không bao giờ mở nó.
        assert_eq!(plan_reveal(&dir.join("tool.cmd/x")).unwrap(), RevealAction::Select(dir.join("tool.cmd")));
        assert_eq!(plan_reveal(&dir.join("d/a.txt/b/c")).unwrap(), RevealAction::Select(dir.join("d/a.txt")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn nested_repo_and_worktree_are_dir_entries() {
        let dir = repo("nested").await;
        std::fs::write(dir.join("a.txt"), "1\n").unwrap();
        commit_all(&dir).await;
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        git(&dir.join("nested"), &["init", "-b", "main"]).await.unwrap();
        std::fs::write(dir.join("nested/inner.txt"), "x\n").unwrap();
        git(&dir, &["worktree", "add", "-b", "wtb", "wt"]).await.unwrap();
        std::fs::write(dir.join("new.txt"), "1\n2\n").unwrap();

        let cache = LineCache::default();
        let st = tree_status(&dir, None, &cache).await.unwrap();
        assert!(st.git_error.is_none(), "{:?}", st.git_error);
        for name in ["nested", "wt"] {
            let c = change(&st, name);
            assert_eq!((c.status, c.added, c.removed, c.dir), ("added", None, None, true), "{name}");
        }
        assert!(st.changes.iter().all(|c| !c.path.is_empty() && !c.path.ends_with('/')), "{:?}", st.changes);
        let n = change(&st, "new.txt");
        assert_eq!((n.dir, n.added), (false, Some(2)));
        let fs = file_status(&dir, "nested", None, &cache).await.unwrap();
        assert_eq!(fs.change.as_ref().map(|c| (c.dir, c.status)), Some((true, "added")));
        let _ = git(&dir, &["worktree", "remove", "--force", "wt"]).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn file_status_matches_tree_status() {
        let dir = repo("fstatus").await;
        std::fs::write(dir.join(".gitignore"), "*.log\nbuild/\n").unwrap();
        std::fs::write(dir.join("m.txt"), "a\nb\n").unwrap();
        std::fs::write(dir.join("d.txt"), "x\ny\nz\n").unwrap();
        std::fs::write(dir.join("same.txt"), "s\n").unwrap();
        commit_all(&dir).await;
        std::fs::write(dir.join("m.txt"), "a\nB\nc\n").unwrap();
        std::fs::remove_file(dir.join("d.txt")).unwrap();
        std::fs::write(dir.join("u.txt"), "1\n2\n3").unwrap();
        std::fs::write(dir.join("bin.dat"), [0u8, 1]).unwrap();
        std::fs::write(dir.join("x.log"), "log\n").unwrap();
        std::fs::create_dir_all(dir.join("build/sub")).unwrap();
        std::fs::write(dir.join("build/sub/o.txt"), "o\n").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/n.txt"), "n\n").unwrap();

        let cache = LineCache::default();
        let st = tree_status(&dir, None, &cache).await.unwrap();
        assert!(st.git_error.is_none(), "{:?}", st.git_error);
        for p in ["m.txt", "d.txt", "u.txt", "bin.dat", "sub/n.txt"] {
            let fs = file_status(&dir, p, None, &cache).await.unwrap();
            assert!(fs.git_error.is_none() && !fs.ignored, "{p}: {fs:?}");
            let (got, want) = (fs.change.unwrap(), change(&st, p));
            assert_eq!((&got.path, got.status, got.added, got.removed, got.dir), (&want.path, want.status, want.added, want.removed, want.dir), "{p}");
        }
        assert_eq!(file_status(&dir, "m.txt", None, &cache).await.unwrap().change.unwrap().added, Some(2));
        // Không đổi: không có thay đổi, không bị bỏ qua. Thư mục cha không phải một mục thay đổi.
        for p in ["same.txt", "sub", ".gitignore"] {
            let fs = file_status(&dir, p, None, &cache).await.unwrap();
            assert!(fs.change.is_none() && !fs.ignored && fs.git_error.is_none(), "{p}: {fs:?}");
        }
        // Bị bỏ qua: tệp, và tệp nằm trong thư mục bị bỏ qua.
        for p in ["x.log", "build", "build/sub/o.txt"] {
            let fs = file_status(&dir, p, None, &cache).await.unwrap();
            assert!(fs.ignored && fs.change.is_none() && fs.git_error.is_none(), "{p}: {fs:?}");
        }
        // Tệp đã theo dõi nhưng khớp mẫu gitignore: không bị bỏ qua (giống tree_status).
        std::fs::write(dir.join("t.log"), "t\n").unwrap();
        git(&dir, &["add", "-f", "t.log"]).await.unwrap();
        let fs = file_status(&dir, "t.log", None, &cache).await.unwrap();
        assert!(!fs.ignored, "{fs:?}");
        // Mốc tường minh giống nhau.
        let base = resolve_base(&dir).await.unwrap();
        let fs = file_status(&dir, "m.txt", Some(&base), &cache).await.unwrap();
        assert_eq!(fs.change.unwrap().status, "modified");
        // rel không hợp lệ: Err; lỗi git: git_error.
        for bad in ["", "../x", ".git/config", "a//b"] {
            assert!(file_status(&dir, bad, None, &cache).await.is_err(), "{bad:?}");
        }
        let fs = file_status(&dir, "m.txt", Some("deadbeef"), &cache).await.unwrap();
        assert!(fs.git_error.is_some() && fs.change.is_none());
        let notrepo = temp("fs-notrepo");
        std::fs::write(notrepo.join("a.txt"), "1").unwrap();
        assert!(file_status(&notrepo, "a.txt", None, &cache).await.unwrap().git_error.is_some());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&notrepo);
    }

    /// Cấu hình người dùng (color.diff=always, công cụ diff ngoài, textconv) không được làm đổi đầu ra.
    #[tokio::test]
    async fn diff_output_ignores_user_diff_config() {
        let dir = repo("diffcfg").await;
        git(&dir, &["config", "color.diff", "always"]).await.unwrap();
        git(&dir, &["config", "color.ui", "always"]).await.unwrap();
        git(&dir, &["config", "diff.external", "false"]).await.unwrap();
        git(&dir, &["config", "diff.up.textconv", "false"]).await.unwrap();
        std::fs::write(dir.join(".gitattributes"), "*.up diff=up\n").unwrap();
        std::fs::write(dir.join("a.txt"), "1\n2\n").unwrap();
        std::fs::write(dir.join("t.up"), "x\n").unwrap();
        commit_all(&dir).await;
        std::fs::write(dir.join("a.txt"), "1\nB\n3\n").unwrap();
        std::fs::write(dir.join("t.up"), "x\ny\n").unwrap();
        let cache = LineCache::default();
        let st = tree_status(&dir, None, &cache).await.unwrap();
        assert!(st.git_error.is_none(), "{:?}", st.git_error);
        let a = change(&st, "a.txt");
        assert_eq!((a.status, a.added, a.removed), ("modified", Some(2), Some(1)));
        let t = change(&st, "t.up");
        assert_eq!((t.status, t.added, t.removed), ("modified", Some(1), Some(0)));
        for p in ["a.txt", "t.up"] {
            let d = file_diff(&dir, p, None).await.unwrap();
            assert!(!d.patch.contains('\u{1b}'), "{p}: {:?}", d.patch);
            assert!(d.patch.starts_with("diff --git "), "{p}: {:?}", d.patch);
        }
        let fs = file_status(&dir, "a.txt", None, &cache).await.unwrap();
        assert_eq!(fs.change.map(|c| (c.added, c.removed)), Some((Some(2), Some(1))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    fn mklink_junction(link: &Path, target: &Path) {
        let out = std::process::Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(link).arg(target).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    }

    #[cfg(windows)]
    #[test]
    fn junction_is_link_and_cannot_escape() {
        let base = temp("junction");
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "bí mật").unwrap();
        mklink_junction(&root.join("lnk"), &outside);

        let l = list_dir(&root, "").unwrap();
        let e = l.entries.iter().find(|e| e.name == "lnk").unwrap();
        assert_eq!(e.kind, "link");
        assert!(list_dir(&root, "lnk").is_err(), "không mở rộng liên kết");
        assert!(read_file(&root, "lnk/secret.txt").is_err());
        assert!(stat_file(&root, "lnk/secret.txt").is_err());
        assert!(resolve_inside(&root, "lnk/moi/x.txt").is_err(), "đích chưa có dưới junction cũng thoát gốc");
        let _ = std::fs::remove_dir(root.join("lnk")); // gỡ junction, không xoá đích
        assert!(outside.join("secret.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn root_that_is_a_junction_is_listed_but_child_junctions_stay_refused() {
        let real = repo("junction-root-real").await;
        std::fs::write(real.join("a.txt"), "một\n").unwrap();
        std::fs::create_dir_all(real.join("sub")).unwrap();
        std::fs::write(real.join("sub/b.txt"), "hai\n").unwrap();
        commit_all(&real).await;
        let outside = temp("junction-root-outside");
        std::fs::write(outside.join("secret.txt"), "bí mật").unwrap();
        mklink_junction(&real.join("out"), &outside);

        let base = temp("junction-root-link");
        let root = base.join("root");
        mklink_junction(&root, &real);

        let l = list_dir(&root, "").unwrap();
        let names: Vec<_> = l.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"a.txt") && names.contains(&"sub"), "{names:?}");
        assert_eq!(l.entries.iter().find(|e| e.name == "out").unwrap().kind, "link");
        assert_eq!(list_dir(&root, "sub").unwrap().entries[0].name, "b.txt");
        assert!(list_dir(&root, "out").is_err(), "junction con trỏ ra ngoài vẫn bị từ chối");
        assert!(read_file(&root, "out/secret.txt").is_err());

        let cache = LineCache::default();
        let st = tree_status(&root, None, &cache).await.unwrap();
        assert!(st.git_error.is_none(), "{:?}", st.git_error);

        let _ = std::fs::remove_dir(&root); // gỡ junction, không xoá đích
        let _ = std::fs::remove_dir(real.join("out"));
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&real);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(windows)]
    #[test]
    fn dot_git_via_short_name_or_stream_is_rejected() {
        let dir = temp("shortname");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/config"), "secret").unwrap();
        for bad in ["GIT~1/config", ".git::$INDEX_ALLOCATION/config", "GIT~1"] {
            assert!(read_file(&dir, bad).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
