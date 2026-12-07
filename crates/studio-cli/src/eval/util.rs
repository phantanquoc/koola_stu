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
    let mut out = child.stdout.take().context("không mở được stdout")?;
    let mut err = child.stderr.take().context("không mở được stderr")?;
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf).await;
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = err.read_to_end(&mut buf).await;
        buf
    });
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
    // Cháu còn giữ ống thì không chờ mãi.
    let grace = Duration::from_secs(5);
    let stdout = tokio::time::timeout(grace, out_task).await.ok().and_then(|r| r.ok()).unwrap_or_default();
    let stderr = tokio::time::timeout(grace, err_task).await.ok().and_then(|r| r.ok()).unwrap_or_default();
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

/// Chờ `child` tối đa `timeout`, đọc stdout song song. Quá hạn thì kill cả cây tiến trình
/// KHI tiến trình gốc còn sống (nếu gốc chết trước, `taskkill /T` không còn tìm được các cháu), rồi mới thu gốc.
pub async fn wait_kill_tree(mut child: Child, timeout: Duration) -> std::io::Result<ChildOutput> {
    let pid = child.id();
    let out = child.stdout.take();
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut o) = out {
            let _ = o.read_to_end(&mut buf).await;
        }
        buf
    });
    let (status, timed_out) = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => (Some(status), false),
        Ok(Err(e)) => {
            if let Some(pid) = pid {
                kill_tree(pid).await;
            }
            let _ = child.kill().await;
            return Err(e);
        }
        Err(_) => {
            if let Some(pid) = pid {
                kill_tree(pid).await;
            }
            let _ = child.kill().await;
            (None, true)
        }
    };
    // Cháu còn giữ ống thì không chờ mãi.
    let stdout = tokio::time::timeout(Duration::from_secs(5), out_task).await.ok().and_then(|r| r.ok()).unwrap_or_default();
    Ok(ChildOutput { status, stdout, timed_out })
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

/// Clone `src` vào `dest`, tạo nhánh `base_branch` tại `commit`, bỏ remote, đặt danh tính git cục bộ.
pub async fn prepare_clone(src: &Path, dest: &Path, base_branch: &str, commit: &str) -> Result<()> {
    let parent = dest.parent().context("đích clone không có thư mục cha")?;
    std::fs::create_dir_all(parent)?;
    let dest_s = dest.to_string_lossy().into_owned();
    let src_s = src.to_string_lossy().into_owned();
    git(parent, &["clone", "--no-checkout", "--quiet", &src_s, &dest_s]).await.context("clone repo nguồn")?;
    // Không đổi xuống dòng theo cấu hình của máy: mọi lượt thử và bản vá tham chiếu thấy cùng một nội dung (LF như trong git).
    git(dest, &["config", "core.autocrlf", "false"]).await?;
    git(dest, &["checkout", "-q", "-B", base_branch, commit]).await.with_context(|| format!("checkout commit {commit}"))?;
    git(dest, &["remote", "remove", "origin"]).await?;
    git(dest, &["config", "user.name", "KOOLA_Studio eval"]).await?;
    git(dest, &["config", "user.email", "eval@localhost"]).await?;
    Ok(())
}

/// Các file đã đổi so với `base`: `git diff --name-only <base>` hợp `git ls-files --others --exclude-standard`.
pub async fn changed_files(dir: &Path, base: &str) -> Result<Vec<String>> {
    let tracked = git(dir, &["diff", "--name-only", base]).await?;
    let untracked = git(dir, &["ls-files", "--others", "--exclude-standard"]).await?;
    let set: BTreeSet<String> = tracked.lines().chain(untracked.lines()).map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
    Ok(set.into_iter().collect())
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
        let out = wait_kill_tree(child, Duration::from_secs(3)).await.unwrap();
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
        let out = wait_kill_tree(cmd.spawn().unwrap(), Duration::from_secs(20)).await.unwrap();
        assert!(!out.timed_out);
        assert_eq!(out.status.and_then(|s| s.code()), Some(0));
        assert!(String::from_utf8_lossy(&out.stdout).contains("xin-chao"));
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
