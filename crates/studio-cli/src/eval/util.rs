//! Tiện ích dùng chung của bộ đánh giá: chạy lệnh (có hạn giờ), git, chép/xoá thư mục.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

/// Kết quả một lệnh shell có hạn giờ.
#[derive(Debug, Clone)]
pub struct ShellOutput {
    /// `None` khi bị kill do quá hạn hoặc không lấy được mã thoát.
    pub code: Option<i32>,
    /// stdout rồi stderr.
    pub output: String,
    pub timed_out: bool,
}

impl ShellOutput {
    pub fn success(&self) -> bool {
        !self.timed_out && self.code == Some(0)
    }
}

/// Dựng lệnh chạy qua shell (`cmd /C` trên Windows, `sh -c` nơi khác).
fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    let std_cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("cmd");
        // `/S` bỏ đúng cặp nháy ngoài cùng, nên lệnh có nháy bên trong vẫn nguyên vẹn.
        c.arg("/S").arg("/C").raw_arg(format!("\"{command}\""));
        c
    };
    #[cfg(not(windows))]
    let std_cmd = {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    Command::from(std_cmd)
}

/// Chạy một lệnh shell trong `cwd`, tối đa `timeout`. Quá hạn thì kill cả cây tiến trình.
pub async fn run_shell(command: &str, cwd: &Path, timeout: Duration) -> Result<ShellOutput> {
    let mut cmd = shell_command(command);
    cmd.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn().with_context(|| format!("không chạy được lệnh: {command}"))?;
    let pid = child.id();
    let out = Collector::start(child.stdout.take().context("không mở được stdout")?);
    let err = Collector::start(child.stderr.take().context("không mở được stderr")?);
    let waited = tokio::time::timeout(timeout, child.wait()).await;
    let (code, timed_out) = match waited {
        Ok(status) => (status?.code(), false),
        Err(_) => {
            if let Some(pid) = pid {
                kill_tree(pid).await;
            }
            let _ = child.kill().await;
            (None, true)
        }
    };
    // Cháu còn giữ ống thì không chờ mãi, nhưng giữ phần đã đọc được.
    let stdout = out.finish(PIPE_GRACE).await;
    let stderr = err.finish(PIPE_GRACE).await;
    let mut output = String::from_utf8_lossy(&stdout).into_owned();
    output.push_str(&String::from_utf8_lossy(&stderr));
    Ok(ShellOutput { code, output, timed_out })
}

/// Kết quả chờ một tiến trình con có hạn giờ.
#[derive(Debug)]
pub struct ChildOutput {
    /// `None` khi quá hạn.
    pub status: Option<std::process::ExitStatus>,
    /// Toàn bộ stdout (rỗng nếu không dùng ống).
    pub stdout: Vec<u8>,
    pub timed_out: bool,
}

/// Thời gian chờ thêm cho đầu đọc ống sau khi tiến trình gốc đã thoát.
const PIPE_GRACE: Duration = Duration::from_secs(5);

/// Đọc một ống trong nền vào bộ đệm dùng chung: hết hạn chờ thì vẫn lấy được phần đã đọc, không vứt cả đầu ra.
struct Collector {
    buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Collector {
    fn start<R: tokio::io::AsyncRead + Unpin + Send + 'static>(mut reader: R) -> Self {
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = buf.clone();
        let task = tokio::spawn(async move {
            let mut chunk = [0u8; 8192];
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut b) = shared.lock() {
                            b.extend_from_slice(&chunk[..n]);
                        }
                    }
                }
            }
        });
        Collector { buf, task }
    }

    /// Chờ đầu đọc kết thúc tối đa `grace`, rồi lấy mọi byte đã đọc (kể cả khi ống còn bị tiến trình khác giữ mở).
    async fn finish(mut self, grace: Duration) -> Vec<u8> {
        if tokio::time::timeout(grace, &mut self.task).await.is_err() {
            self.task.abort();
        }
        self.buf.lock().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default()
    }
}

/// Chờ `child` tối đa `timeout`, đọc stdout song song. Quá hạn thì kill cả cây tiến trình
/// KHI tiến trình gốc còn sống (nếu gốc chết trước, `taskkill /T` không còn tìm được các cháu), rồi mới thu gốc.
/// Có `job` thì terminate cả job trước (diệt cả cháu mồ côi). Stdout đọc được tới lúc hết hạn chờ ống luôn được giữ lại.
pub async fn wait_kill_tree(child: Child, timeout: Duration, job: Option<&ProcessJob>) -> std::io::Result<ChildOutput> {
    wait_kill_tree_grace(child, timeout, job, PIPE_GRACE).await
}

async fn wait_kill_tree_grace(mut child: Child, timeout: Duration, job: Option<&ProcessJob>, grace: Duration) -> std::io::Result<ChildOutput> {
    let pid = child.id();
    let out = child.stdout.take().map(Collector::start);
    let (status, timed_out) = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => (Some(status), false),
        Ok(Err(e)) => {
            kill_everything(&mut child, pid, job).await;
            return Err(e);
        }
        Err(_) => {
            kill_everything(&mut child, pid, job).await;
            (None, true)
        }
    };
    let stdout = match out {
        Some(c) => c.finish(grace).await,
        None => Vec::new(),
    };
    Ok(ChildOutput { status, stdout, timed_out })
}

async fn kill_everything(child: &mut Child, pid: Option<u32>, job: Option<&ProcessJob>) {
    if let Some(job) = job {
        job.terminate();
    }
    if let Some(pid) = pid {
        kill_tree(pid).await;
    }
    let _ = child.kill().await;
}

/// Job Object của Windows với `KILL_ON_JOB_CLOSE`: mọi tiến trình trong job (kể cả cháu mồ côi) chết khi job bị
/// terminate hoặc khi handle cuối đóng, kể cả lúc tiến trình giữ handle bị kill. Nơi khác là khung rỗng.
#[cfg(windows)]
pub struct ProcessJob(windows_sys::Win32::Foundation::HANDLE);

// HANDLE của job chỉ là số định danh nhân hệ điều hành, dùng được từ mọi luồng.
#[cfg(windows)]
unsafe impl Send for ProcessJob {}
#[cfg(windows)]
unsafe impl Sync for ProcessJob {}

#[cfg(windows)]
impl ProcessJob {
    pub fn new() -> std::io::Result<Self> {
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        // SAFETY: gọi Win32 với con trỏ hợp lệ trong phạm vi hàm; handle được đóng nếu cấu hình thất bại.
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(h, JobObjectExtendedLimitInformation, (&raw const info).cast(), size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
            if ok == 0 {
                let e = std::io::Error::last_os_error();
                CloseHandle(h);
                return Err(e);
            }
            Ok(ProcessJob(h))
        }
    }

    /// Đưa tiến trình con (còn sống) vào job.
    pub fn assign(&self, child: &Child) -> std::io::Result<()> {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        let h = child.raw_handle().ok_or_else(|| std::io::Error::other("tiến trình con đã thoát"))?;
        // SAFETY: cả hai handle còn sống trong lúc gọi.
        if unsafe { AssignProcessToJobObject(self.0, h.cast()) } == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Giết mọi tiến trình trong job ngay.
    pub fn terminate(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: handle job còn sống tới khi `drop`.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessJob {
    fn drop(&mut self) {
        // SAFETY: đóng đúng một lần; KILL_ON_JOB_CLOSE diệt các tiến trình còn lại.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
pub struct ProcessJob;

#[cfg(not(windows))]
impl ProcessJob {
    pub fn new() -> std::io::Result<Self> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "chỉ có trên Windows"))
    }
    pub fn assign(&self, _child: &Child) -> std::io::Result<()> {
        Ok(())
    }
    pub fn terminate(&self) {}
}

/// Tạo job và đưa `child` vào ngay sau khi spawn. Thất bại (ví dụ job lồng không được phép) thì cảnh báo và trả `None`:
/// khi đó chỉ còn `kill_tree`, như trước.
pub fn guard_child(child: &Child) -> Option<ProcessJob> {
    if !cfg!(windows) {
        return None;
    }
    match ProcessJob::new().and_then(|j| j.assign(child).map(|()| j)) {
        Ok(j) => Some(j),
        Err(e) => {
            eprintln!("[eval] cảnh báo: không đưa tiến trình con vào Job Object ({e}); chỉ dùng taskkill khi quá hạn");
            None
        }
    }
}

/// Kill cả cây tiến trình: `taskkill /T /F` trên Windows, `kill -9` nơi khác (chỉ tiến trình gốc).
pub async fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let status = Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status().await;
    #[cfg(not(windows))]
    let status = Command::new("kill").args(["-9", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status().await;
    let _ = status;
}

/// Chạy `git <args>` trong `dir`, trả stdout. Lỗi kèm stderr.
pub async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("không chạy được git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!("git {} thất bại: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Đổi `rev` (commit-ish) trong repo nguồn thành SHA đầy đủ của commit. Chỉ đọc repo nguồn.
pub async fn resolve_commit(src: &Path, rev: &str) -> Result<String> {
    let spec = format!("{rev}^{{commit}}");
    let sha = git(src, &["rev-parse", "--verify", "--quiet", &spec]).await.with_context(|| format!("không thấy commit '{rev}' trong {}", src.display()))?;
    Ok(sha.trim().to_string())
}

/// Lấy riêng commit `sha` (và tổ tiên) từ `src` vào repo `dest`, qua `git fetch` nên đối tượng được SAO CHÉP (không hardlink)
/// và repo nguồn không bị ghi gì. Lấy theo SHA cần upload-pack cho phép: ta bật ở phía mình bằng `-c`
/// (biến môi trường `GIT_CONFIG_PARAMETERS` đi theo tiến trình upload-pack con), không đụng cấu hình của repo nguồn.
async fn fetch_commit(dest: &Path, src: &Path, sha: &str) -> Result<()> {
    let src_s = src.to_string_lossy().into_owned();
    git(dest, &["-c", "uploadpack.allowAnySHA1InWant=true", "fetch", "--quiet", "--no-tags", "--no-write-fetch-head", &src_s, sha])
        .await
        .with_context(|| format!("lấy commit {sha} từ {}", src.display()))?;
    Ok(())
}

/// Dựng bản clone cho lượt thử: repo mới chỉ chứa `commit` và tổ tiên của nó (không có tag, nhánh, reflog hay commit tương lai,
/// nên agent không thể `git log --all` ra lời giải), nhánh `base_branch` tại `commit`, không có remote, danh tính git cục bộ.
pub async fn prepare_clone(src: &Path, dest: &Path, base_branch: &str, commit: &str) -> Result<()> {
    let sha = resolve_commit(src, commit).await?;
    std::fs::create_dir_all(dest).with_context(|| format!("tạo {}", dest.display()))?;
    git(dest, &["init", "--quiet"]).await.context("git init")?;
    // Không đổi xuống dòng theo cấu hình của máy: mọi lượt thử và bản vá tham chiếu thấy cùng một nội dung (LF như trong git).
    git(dest, &["config", "core.autocrlf", "false"]).await?;
    git(dest, &["config", "gc.auto", "0"]).await?;
    // Lưới an toàn cho Windows: cấu hình cục bộ của clone (worktree dùng chung) cho git tạo đường dẫn dài hơn MAX_PATH.
    // Không đụng cấu hình toàn cục/hệ thống. Việc kiểm độ dài trước khi chạy (`paths.rs`) vẫn áp giới hạn cổ điển.
    git(dest, &["config", "core.longpaths", "true"]).await?;
    fetch_commit(dest, src, &sha).await.context("lấy lịch sử tới commit gốc")?;
    git(dest, &["checkout", "-q", "-B", base_branch, &sha]).await.with_context(|| format!("checkout commit {commit}"))?;
    git(dest, &["config", "user.name", "KOOLA_Studio eval"]).await?;
    git(dest, &["config", "user.email", "eval@localhost"]).await?;
    Ok(())
}

/// Chỉ cho `eval check`: đưa thêm commit lời giải vào bản clone (không agent nào chạy trong bản này). Trả SHA đầy đủ.
pub async fn add_solution_commit(src: &Path, dest: &Path, rev: &str) -> Result<String> {
    let sha = resolve_commit(src, rev).await?;
    fetch_commit(dest, src, &sha).await?;
    Ok(sha)
}

/// Các file đã đổi so với `base`: `git diff --name-only <base>` hợp `git ls-files --others --exclude-standard`.
/// Dùng `-z` để tên không-ASCII (hoặc có ký tự lạ) trả về nguyên vẹn thay vì bị git bọc nháy và escape,
/// nếu không glob `forbid` sẽ bị lách. `--no-renames` để đổi tên hiện cả đường dẫn cũ lẫn mới (không thì `--name-only`
/// chỉ liệt kê đường dẫn mới và một file cấm bị đổi tên đi chỗ khác sẽ không bị phát hiện).
pub async fn changed_files(dir: &Path, base: &str) -> Result<Vec<String>> {
    let tracked = git(dir, &["-c", "core.quotePath=false", "diff", "--name-only", "--no-renames", "-z", base]).await?;
    let untracked = git(dir, &["-c", "core.quotePath=false", "ls-files", "--others", "--exclude-standard", "-z"]).await?;
    let set: BTreeSet<String> = tracked.split('\0').chain(untracked.split('\0')).filter(|l| !l.is_empty()).map(String::from).collect();
    Ok(set.into_iter().collect())
}

/// Gốc chung của mọi thư mục làm việc của agent: `<thư mục tạm>/ke`. Tên cố ý rất ngắn: trên Windows đường dẫn
/// worktree (`<gốc>\work\.tasks\<project>\<tên việc ≤ 60>\<file trong repo>`) phải nằm trong giới hạn 259/247 ký tự.
pub fn work_base() -> PathBuf {
    std::env::temp_dir().join("ke")
}

/// Mã ngắn (8 ký tự hex) xác định của một lượt thử, suy ra từ (vòng, bài, arm, lần): FNV-1a 64 bit gập về 32 bit.
/// Không dùng `DefaultHasher` vì nó có thể khác nhau giữa các tiến trình; ở đây cùng khoá luôn ra cùng mã
/// (để làm tiếp/dọn tìm lại được đúng thư mục) và mã cố định 8 ký tự nên độ dài đường dẫn không phụ thuộc khoá.
pub fn attempt_id(round: &str, task: &str, arm: &str, attempt: u32) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes.iter().copied().chain(std::iter::once(0u8)) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(round.as_bytes());
    feed(task.as_bytes());
    feed(arm.as_bytes());
    feed(attempt.to_string().as_bytes());
    format!("{:08x}", (h >> 32) as u32 ^ h as u32)
}

/// Thư mục làm việc của agent (clone và worktree): `<thư mục tạm>/ke/<mã ngắn>`, dưới thư mục tạm của hệ điều hành,
/// NGOÀI cây KOOLA_Studio, để agent đi lên thư mục cha cũng không thấy repo studio, test ẩn hay kết quả.
/// Cùng khoá (vòng, bài, arm, lần) luôn ra cùng thư mục; thư mục đã có khi lượt bắt đầu là của chính khoá đó và bị xoá trước.
pub fn work_root(round: &str, task: &str, arm: &str, attempt: u32) -> PathBuf {
    work_base().join(attempt_id(round, task, arm, attempt))
}

/// Báo lỗi nếu `path` nằm trong `root` (so sánh không phân biệt hoa thường theo thành phần đường dẫn).
pub fn ensure_outside(path: &Path, root: &Path) -> Result<()> {
    let norm = |p: &Path| -> Vec<String> {
        let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
    };
    let (p, r) = (norm(path), norm(root));
    if !r.is_empty() && p.starts_with(&r) {
        bail!("thư mục làm việc của agent {} nằm trong cây {}; đặt biến TEMP/TMP ra ngoài", path.display(), root.display());
    }
    Ok(())
}

/// Chép đệ quy nội dung `src` vào `dst` (tạo thư mục thiếu, đè file trùng).
pub fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src).with_context(|| format!("đọc {}", src.display()))? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to).with_context(|| format!("chép {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Chép `*.md`/file lẻ (không đệ quy) từ `src` sang `dst`; `src` không tồn tại thì bỏ qua.
pub fn copy_files_flat(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Liệt kê file (đường dẫn tương đối, dùng '/') dưới `root`, đã sắp.
pub fn list_files(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, root, out);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// Xoá thư mục, kể cả file chỉ-đọc (object của git trên Windows). Trả `Err` kèm lý do khi vẫn không xoá được.
pub fn force_remove_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    if std::fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    clear_readonly(path);
    std::fs::remove_dir_all(path).with_context(|| format!("không xoá được {}", path.display()))
}

fn clear_readonly(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            let mut perm = meta.permissions();
            if perm.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                let _ = std::fs::set_permissions(&p, perm);
            }
            if meta.is_dir() {
                clear_readonly(&p);
            }
        }
    }
}

/// Giữ tối đa `n` ký tự cuối.
pub fn tail_chars(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n { s.to_string() } else { s.chars().skip(count - n).collect() }
}

/// Giữ tối đa `n` ký tự đầu, thêm "…" nếu cắt.
pub fn head_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

/// Mã commit của KOOLA_Studio đang chạy (`+dirty` nếu cây làm việc có thay đổi); lỗi thì "unknown".
pub async fn studio_commit() -> String {
    let cwd = PathBuf::from(".");
    let Ok(sha) = git(&cwd, &["rev-parse", "--short", "HEAD"]).await else { return "unknown".into() };
    let dirty = git(&cwd, &["status", "--porcelain", "--untracked-files=no"]).await.map(|s| !s.trim().is_empty()).unwrap_or(false);
    format!("{}{}", sha.trim(), if dirty { "+dirty" } else { "" })
}

/// Thư mục gốc kết quả: `.studio/evals`.
pub const EVALS_RESULTS: &str = ".studio/evals";

/// Thư mục của một vòng: `.studio/evals/<round>`; nếu `round` là đường dẫn thư mục có sẵn thì dùng luôn.
pub fn round_dir(round: &str) -> PathBuf {
    let under = Path::new(EVALS_RESULTS).join(round);
    if under.is_dir() {
        return under;
    }
    let direct = PathBuf::from(round);
    if direct.is_dir() { direct } else { under }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::Instant;

    #[test]
    fn tail_and_head() {
        assert_eq!(tail_chars("abcdef", 3), "def");
        assert_eq!(tail_chars("ab", 3), "ab");
        assert_eq!(head_chars("abcdef", 3), "abc…");
        assert_eq!(tail_chars("đây là", 2), "là");
    }

    #[tokio::test]
    async fn shell_captures_output_and_code() {
        let cwd = std::env::temp_dir();
        let ok = run_shell("echo xin-chao", &cwd, Duration::from_secs(20)).await.unwrap();
        assert!(ok.success());
        assert!(ok.output.contains("xin-chao"));
        let bad = run_shell("exit 3", &cwd, Duration::from_secs(20)).await.unwrap();
        assert_eq!(bad.code, Some(3));
        assert!(!bad.success());
    }

    /// Số tiến trình `ping.exe` có dòng lệnh chứa `marker` (qua PowerShell/CIM).
    #[cfg(windows)]
    fn count_ping(marker: &str) -> usize {
        let script = format!("(Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\" | Where-Object {{ $_.CommandLine -like '*{marker}*' }} | Measure-Object).Count");
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output().expect("chạy powershell");
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or_else(|_| panic!("không đọc được số tiến trình: {out:?}"))
    }

    #[cfg(windows)]
    fn kill_ping(marker: &str) {
        let script = format!("Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\" | Where-Object {{ $_.CommandLine -like '*{marker}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force }}");
        let _ = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output();
    }

    /// Dọn cháu mồ côi kể cả khi assert thất bại.
    #[cfg(windows)]
    struct PingGuard(&'static str);
    #[cfg(windows)]
    impl Drop for PingGuard {
        fn drop(&mut self) {
            kill_ping(self.0);
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn timeout_kills_grandchildren() {
        // Dấu hiệu riêng: số lần ping lạ để không trùng tiến trình khác.
        const MARKER: &str = "-n 4173 127.0.0.1";
        let _guard = PingGuard(MARKER);
        let mut cmd = shell_command(&format!("ping {MARKER} > nul"));
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let child = cmd.spawn().unwrap();
        let out = wait_kill_tree(child, Duration::from_secs(3), None).await.unwrap();
        assert!(out.timed_out);
        assert!(out.status.is_none());
        // Cho Windows thời gian dọn xong rồi mới đếm.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(count_ping(MARKER), 0, "cháu ping.exe vẫn còn sống sau khi quá hạn");
    }

    #[tokio::test]
    async fn wait_kill_tree_collects_stdout() {
        let mut cmd = shell_command("echo xin-chao");
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).kill_on_drop(true);
        let out = wait_kill_tree(cmd.spawn().unwrap(), Duration::from_secs(20), None).await.unwrap();
        assert!(!out.timed_out);
        assert_eq!(out.status.and_then(|s| s.code()), Some(0));
        assert!(String::from_utf8_lossy(&out.stdout).contains("xin-chao"));
    }

    /// Đầu ra còn giữ ống mở bởi một cháu: gốc đã thoát và đã in kết quả thì kết quả vẫn phải lấy được.
    #[cfg(windows)]
    #[tokio::test]
    async fn partial_stdout_survives_pipe_held_by_grandchild() {
        const MARKER: &str = "-n 4175 127.0.0.1";
        let _guard = PingGuard(MARKER);
        // ping chạy nền thừa kế stdout nên giữ ống mở dài sau khi cmd thoát.
        let mut cmd = shell_command(&format!("echo ket-qua-cuoi& start /B ping {MARKER}"));
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let started = Instant::now();
        let out = wait_kill_tree_grace(cmd.spawn().unwrap(), Duration::from_secs(30), None, Duration::from_millis(800)).await.unwrap();
        assert!(!out.timed_out);
        assert!(started.elapsed() < Duration::from_secs(20), "không được chờ hết đời ống");
        assert!(String::from_utf8_lossy(&out.stdout).contains("ket-qua-cuoi"), "đã mất đầu ra: {:?}", String::from_utf8_lossy(&out.stdout));
    }

    /// Đợi tới khi có đúng `n` ping mang dấu hiệu (tối đa ~15 giây).
    #[cfg(windows)]
    async fn wait_ping_count(marker: &str, n: usize) -> bool {
        for _ in 0..15 {
            if count_ping(marker) == n {
                return true;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        false
    }

    /// Cháu mồ côi (cha đã thoát) vẫn chết khi job bị terminate.
    #[cfg(windows)]
    #[tokio::test]
    async fn job_terminate_kills_orphaned_grandchild() {
        const MARKER: &str = "-n 4174 127.0.0.1";
        let _guard = PingGuard(MARKER);
        // ping đầu chờ ~1 giây để kịp đưa vào job trước khi cha sinh cháu; rồi cha thoát, ping dài thành mồ côi.
        let mut cmd = shell_command(&format!("ping -n 2 127.0.0.1 > nul & start /B ping {MARKER} > nul"));
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let child = cmd.spawn().unwrap();
        let job = guard_child(&child).expect("đưa vào job");
        let out = wait_kill_tree(child, Duration::from_secs(30), None).await.unwrap();
        assert!(!out.timed_out);
        assert!(wait_ping_count(MARKER, 1).await, "cháu mồ côi phải còn sống trước khi terminate");
        job.terminate();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(count_ping(MARKER), 0, "cháu mồ côi vẫn sống sau khi terminate job");
    }

    /// Đóng handle job (như khi `eval run` bị kill) cũng diệt cháu mồ côi.
    #[cfg(windows)]
    #[tokio::test]
    async fn job_close_kills_orphaned_grandchild() {
        const MARKER: &str = "-n 4176 127.0.0.1";
        let _guard = PingGuard(MARKER);
        let mut cmd = shell_command(&format!("ping -n 2 127.0.0.1 > nul & start /B ping {MARKER} > nul"));
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let child = cmd.spawn().unwrap();
        let job = guard_child(&child).expect("đưa vào job");
        wait_kill_tree(child, Duration::from_secs(30), None).await.unwrap();
        assert!(wait_ping_count(MARKER, 1).await, "cháu mồ côi phải còn sống trước khi đóng job");
        drop(job);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(count_ping(MARKER), 0, "cháu mồ côi vẫn sống sau khi đóng job");
    }

    /// Ảnh chụp mọi file dưới `dir`: đường dẫn, kích thước, thời điểm sửa.
    fn snapshot(dir: &Path) -> BTreeMap<String, (u64, std::time::SystemTime)> {
        fn walk(d: &Path, root: &Path, out: &mut BTreeMap<String, (u64, std::time::SystemTime)>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                let meta = e.metadata().unwrap();
                if meta.is_dir() {
                    walk(&p, root, out);
                } else {
                    out.insert(p.strip_prefix(root).unwrap().to_string_lossy().into_owned(), (meta.len(), meta.modified().unwrap()));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(dir, dir, &mut out);
        out
    }

    async fn commit_file(repo: &Path, name: &str, body: &str) -> String {
        std::fs::write(repo.join(name), body).unwrap();
        git(repo, &["add", "."]).await.unwrap();
        git(repo, &["commit", "-q", "-m", name]).await.unwrap();
        git(repo, &["rev-parse", "HEAD"]).await.unwrap().trim().to_string()
    }

    /// Bản clone không có lịch sử tương lai và repo nguồn không bị ghi gì.
    #[tokio::test]
    async fn clone_has_no_future_history_and_source_is_untouched() {
        let base = std::env::temp_dir().join(format!("eval-clone-{}", uuid::Uuid::new_v4()));
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        for args in [vec!["init", "-q", "-b", "main"], vec!["config", "user.name", "t"], vec!["config", "user.email", "t@t"]] {
            git(&src, &args).await.unwrap();
        }
        let c1 = commit_file(&src, "a.txt", "một\n").await;
        let c2 = commit_file(&src, "b.txt", "hai\n").await;
        git(&src, &["branch", "old-side", &c1]).await.unwrap();
        let c3 = commit_file(&src, "loi-giai.txt", "lời giải duy nhất\n").await;
        git(&src, &["tag", "v-future"]).await.unwrap();
        git(&src, &["branch", "extra"]).await.unwrap();
        // Kho nguồn có cả gói đã nén lẫn reflog/stash.
        git(&src, &["gc", "-q"]).await.unwrap();
        std::fs::write(src.join("a.txt"), "đổi\n").unwrap();
        git(&src, &["stash", "-q"]).await.unwrap();
        let blob3 = git(&src, &["rev-parse", &format!("{c3}:loi-giai.txt")]).await.unwrap().trim().to_string();

        let before_git = snapshot(&src.join(".git"));
        let before_config = std::fs::read_to_string(src.join(".git/config")).unwrap();
        let before_refs = git(&src, &["for-each-ref"]).await.unwrap();

        let dest = base.join("clone");
        prepare_clone(&src, &dest, "eval-base", &c2).await.unwrap();

        let all = git(&dest, &["rev-list", "--all", "--reflog"]).await.unwrap();
        let reach: BTreeSet<&str> = all.lines().collect();
        assert_eq!(reach, BTreeSet::from([c1.as_str(), c2.as_str()]), "chỉ được thấy commit gốc và tổ tiên");
        assert!(git(&dest, &["cat-file", "-e", &c3]).await.is_err(), "commit tương lai không được có trong clone");
        let objects = git(&dest, &["cat-file", "--batch-all-objects", "--batch-check"]).await.unwrap();
        assert!(!objects.contains(&blob3), "blob của lời giải lọt vào clone");
        assert_eq!(git(&dest, &["rev-parse", "eval-base"]).await.unwrap().trim(), c2);
        assert_eq!(git(&dest, &["branch", "--show-current"]).await.unwrap().trim(), "eval-base");
        assert!(git(&dest, &["remote"]).await.unwrap().trim().is_empty(), "không còn remote");
        assert!(git(&dest, &["tag"]).await.unwrap().trim().is_empty());
        assert!(git(&dest, &["stash", "list"]).await.unwrap().trim().is_empty());
        assert_eq!(git(&dest, &["config", "core.autocrlf"]).await.unwrap().trim(), "false");
        assert_eq!(git(&dest, &["config", "--local", "core.longpaths"]).await.unwrap().trim(), "true");
        assert_eq!(git(&dest, &["config", "user.email"]).await.unwrap().trim(), "eval@localhost");
        assert!(dest.join("b.txt").is_file() && !dest.join("loi-giai.txt").exists());
        // Object được sao chép, không chia sẻ với nguồn.
        assert!(!dest.join(".git/objects/info/alternates").exists());

        // Nguồn y nguyên từng byte metadata: refs, cấu hình, kích thước và thời điểm sửa của mọi file trong .git.
        assert_eq!(git(&src, &["for-each-ref"]).await.unwrap(), before_refs);
        assert_eq!(std::fs::read_to_string(src.join(".git/config")).unwrap(), before_config);
        assert_eq!(snapshot(&src.join(".git")), before_git, "repo nguồn bị ghi");

        // Chỉ `eval check` mới thêm lời giải vào clone của nó.
        let sha = add_solution_commit(&src, &dest, &c3).await.unwrap();
        assert_eq!(sha, c3);
        assert!(git(&dest, &["cat-file", "-e", &c3]).await.is_ok());
        assert_eq!(snapshot(&src.join(".git")), before_git, "repo nguồn bị ghi khi lấy lời giải");
        force_remove_dir(&base).unwrap();
    }

    /// Tên không-ASCII phải ra đúng tên thật (không bị bọc nháy + escape) để glob `forbid` khớp.
    #[tokio::test]
    async fn changed_files_returns_real_non_ascii_names() {
        let base = std::env::temp_dir().join(format!("eval-nonascii-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("bí mật")).unwrap();
        for args in [vec!["init", "-q", "-b", "main"], vec!["config", "user.name", "t"], vec!["config", "user.email", "t@t"]] {
            git(&base, &args).await.unwrap();
        }
        std::fs::write(base.join("bí mật/khoá.txt"), "x\n").unwrap();
        let sha = commit_file(&base, "a.txt", "một\n").await;
        std::fs::write(base.join("bí mật/khoá.txt"), "y\n").unwrap();
        std::fs::write(base.join("tệp-mới-đặc-biệt.txt"), "z\n").unwrap();
        let files = changed_files(&base, &sha).await.unwrap();
        assert_eq!(files, vec!["bí mật/khoá.txt".to_string(), "tệp-mới-đặc-biệt.txt".to_string()]);
        assert!(super::super::glob::any_match(&["bí mật/**".to_string()], &files[0]));
        force_remove_dir(&base).unwrap();
    }

    /// Đổi tên file cấm sang chỗ khác không được lách `forbid`: đường dẫn cũ vẫn phải hiện trong danh sách.
    #[tokio::test]
    async fn changed_files_lists_both_sides_of_a_rename() {
        let base = std::env::temp_dir().join(format!("eval-rename-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        for args in [vec!["init", "-q", "-b", "main"], vec!["config", "user.name", "t"], vec!["config", "user.email", "t@t"], vec!["config", "core.autocrlf", "false"]] {
            git(&base, &args).await.unwrap();
        }
        let content = "một nội dung đủ dài để git nhận ra đây là đổi tên chứ không phải xoá rồi tạo\n".repeat(5);
        let sha = commit_file(&base, "package.json", &content).await;
        git(&base, &["mv", "package.json", "ban-sao.json"]).await.unwrap();
        git(&base, &["commit", "-q", "-m", "đổi tên"]).await.unwrap();
        let files = changed_files(&base, &sha).await.unwrap();
        assert_eq!(files, vec!["ban-sao.json".to_string(), "package.json".to_string()]);
        assert!(super::super::glob::any_match(&["package.json".to_string()], "package.json"));
        force_remove_dir(&base).unwrap();
    }

    #[test]
    fn work_root_is_short_deterministic_and_distinct() {
        let a = work_root("pilot-20261207", "erp-eb02-timesheet-summary", "guidance", 1);
        assert_eq!(a, work_root("pilot-20261207", "erp-eb02-timesheet-summary", "guidance", 1));
        let mut ids = BTreeSet::new();
        for round in ["r1", "r2"] {
            for task in ["a", "b", "ab", "erp-eb02-timesheet-summary"] {
                for arm in ["baseline", "guidance"] {
                    for n in 1..=3 {
                        assert!(ids.insert(attempt_id(round, task, arm, n)), "trùng mã: {round}/{task}/{arm}/{n}");
                    }
                }
            }
        }
        // Ranh giới trường được tính: ("a","bc") khác ("ab","c").
        assert_ne!(attempt_id("r", "a", "bc", 1), attempt_id("r", "ab", "c", 1));
        // Thư mục tạm của máy này + `ke\<8>` đủ ngắn: in ra để thấy trong output test.
        let len = a.to_string_lossy().chars().count();
        println!("work_root mẫu: {} ({len} ký tự)", a.display());
        assert!(len <= std::env::temp_dir().to_string_lossy().chars().count() + 1 + 2 + 1 + 8);
    }

    #[test]
    fn work_root_is_outside_the_studio_tree() {
        let p = work_root("vòng 1/x", "todo-reopen", "base:line", 2);
        assert!(p.starts_with(std::env::temp_dir().join("ke")));
        let id = attempt_id("vòng 1/x", "todo-reopen", "base:line", 2);
        assert_eq!(id.len(), 8);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(p, std::env::temp_dir().join("ke").join(&id));
        assert!(ensure_outside(&p, Path::new("D:/Desktop/KOOLA_STU")).is_ok());
        assert!(ensure_outside(&Path::new("D:/Desktop/KOOLA_STU").join(".studio/evals/x"), Path::new("D:/Desktop/KOOLA_STU")).is_err());
    }

    #[test]
    fn copy_and_list_files() {
        let base = std::env::temp_dir().join(format!("eval-util-{}", uuid::Uuid::new_v4()));
        let src = base.join("src");
        std::fs::create_dir_all(src.join("a/b")).unwrap();
        std::fs::write(src.join("a/b/x.txt"), "x").unwrap();
        std::fs::write(src.join("y.txt"), "y").unwrap();
        copy_dir_all(&src, &base.join("dst")).unwrap();
        assert_eq!(list_files(&base.join("dst")), vec!["a/b/x.txt", "y.txt"]);
        force_remove_dir(&base).unwrap();
        assert!(!base.exists());
    }
}
