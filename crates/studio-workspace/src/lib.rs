//! Workspace git: mỗi team một repo, mỗi agent một worktree trên nhánh riêng.
//!
//! Gọi `git` CLI thay vì libgit2 vì `worktree` qua CLI ổn định và dễ đọc log.

pub mod direct;
pub mod files;
pub mod task;

pub use direct::{
    DirectChanges, DirectScope, RevertOutcome, SnapshotSet, commit_changes as commit_direct_changes, current_branch, direct_changes, direct_diff,
    direct_fingerprint, head_commit, revert_changes as revert_direct_changes, tracked_changes, untracked_files,
};
pub use task::{
    CommitOutcome, MergeCheck, MergeConclusion, MergeState, SyncOutcome, abort_merge, check_merge, commit_checkpoint,
    commit_checkpoint_concluding, committed_changes, conflict_marker_files, fingerprint,
    fingerprint_excluding, head_tree, is_ancestor, is_junk_path, merge_base, merge_in_progress, sync_from_base, unmerged_files,
};

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Không bật cửa sổ console cho tiến trình con. Bản phát hành chạy ở subsystem "windows" (không
/// có console), nên mỗi lần gọi `git` hay `cmd` sẽ loé một cửa sổ đen nếu thiếu cờ này.
pub fn hide_console(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

/// Danh tính git dự phòng khi repo chưa cấu hình `user.email`.
pub const FALLBACK_GIT_NAME: &str = "KOOLA_Studio";
pub const FALLBACK_GIT_EMAIL: &str = "koola-studio@localhost";

/// Cặp đối số `-c user.name=... -c user.email=...` cho danh tính dự phòng.
fn fallback_identity_args() -> [String; 4] {
    ["-c".into(), format!("user.name={FALLBACK_GIT_NAME}"), "-c".into(), format!("user.email={FALLBACK_GIT_EMAIL}")]
}

async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = hide_console(&mut Command::new("git"))
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .await
        .context("không chạy được git")?;
    if !out.status.success() {
        bail!("git {} thất bại: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[derive(Debug, Clone)]
pub struct TeamRepo {
    pub root: PathBuf,
}

impl TeamRepo {
    /// Tạo repo nếu chưa có, kèm một commit rỗng đầu tiên để có nhánh `main`.
    pub async fn ensure(root: impl Into<PathBuf>) -> Result<Self> {
        // Luôn dùng đường dẫn tuyệt đối: `git -C <root> worktree add <path>` hiểu path
        // tương đối theo <root>, nên path tương đối sẽ bị lồng sai chỗ.
        let root = std::path::absolute(root.into())?;
        tokio::fs::create_dir_all(&root).await?;
        if !root.join(".git").exists() {
            git(&root, &["init", "-b", "main"]).await?;
            let [c1, n, c2, e] = fallback_identity_args();
            git(&root, &[&c1, &n, &c2, &e, "commit", "--allow-empty", "-m", "init"]).await?;
        }
        Ok(Self { root })
    }

    /// Worktree riêng cho agent ở `<root>/.worktrees/<agent>`, nhánh `agent/<agent>`.
    pub async fn worktree(&self, agent: &str) -> Result<PathBuf> {
        if agent.is_empty() || !agent.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!("tên agent không hợp lệ cho worktree: {agent:?}");
        }
        let path = self.root.join(".worktrees").join(agent);
        if path.exists() {
            return Ok(path);
        }
        let branch = format!("agent/{agent}");
        let exists = git(&self.root, &["branch", "--list", &branch]).await?;
        let path_str = path.to_string_lossy().to_string();
        if exists.is_empty() {
            git(&self.root, &["worktree", "add", "-b", &branch, &path_str, "main"]).await?;
        } else {
            git(&self.root, &["worktree", "add", &path_str, &branch]).await?;
        }
        Ok(path)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RepoInfo {
    pub root: PathBuf,
    /// Nhánh local, bỏ các nhánh studio tạo (`studio/*`, `agent/*`).
    pub branches: Vec<String>,
    pub current_branch: Option<String>,
    /// Nhánh mặc định của remote `origin`, nếu repo có.
    pub remote_default: Option<String>,
    pub has_commits: bool,
    /// File đã theo dõi đang có thay đổi chưa commit.
    pub dirty: bool,
}

/// Một việc coding: nhánh `studio/<tên>` và worktree riêng, tách từ nhánh gốc tại `base_commit`.
#[derive(Debug, Clone)]
pub struct TaskWorktree {
    pub branch: String,
    pub path: PathBuf,
    pub base_commit: String,
}

pub fn valid_task_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 60
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
}

impl TeamRepo {
    /// Mở repo git có sẵn của người dùng. Không tạo mới, không đổi gì trong repo.
    pub async fn open_existing(path: impl Into<PathBuf>) -> Result<Self> {
        let path = std::path::absolute(path.into())?;
        let top = git(&path, &["rev-parse", "--show-toplevel"])
            .await
            .with_context(|| format!("{} không phải repo git", path.display()))?;
        Ok(Self { root: PathBuf::from(top) })
    }

    /// Thông tin để thêm repo thành project: nhánh, nhánh đang checkout, thay đổi chưa commit.
    /// Chỉ đọc, không đổi gì trong repo.
    pub async fn info(&self) -> Result<RepoInfo> {
        let root = &self.root;
        let branches = git(root, &["for-each-ref", "--format=%(refname:short)", "refs/heads"])
            .await?
            .lines()
            .map(str::trim)
            .filter(|b| !b.is_empty() && !b.starts_with("studio/") && !b.starts_with("agent/"))
            .map(String::from)
            .collect();
        let current_branch = git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await.ok().filter(|b| !b.is_empty());
        let has_commits = git(root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await.is_ok();
        let remote_default = git(root, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"])
            .await
            .ok()
            .and_then(|r| r.strip_prefix("origin/").map(String::from));
        let dirty = has_commits && !git(root, &["status", "--porcelain", "--untracked-files=no"]).await?.is_empty();
        Ok(RepoInfo { root: root.clone(), branches, current_branch, remote_default, has_commits, dirty })
    }

    /// Những đường dẫn (tương đối từ gốc repo) trong `paths` đang được git theo dõi.
    pub async fn tracked(&self, paths: &[String]) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["ls-files", "--"];
        args.extend(paths.iter().map(String::as_str));
        Ok(git(&self.root, &args).await?.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
    }

    /// Nhánh có trong repo và trỏ tới một commit.
    pub async fn has_branch(&self, branch: &str) -> bool {
        !branch.is_empty()
            && !branch.starts_with('-')
            && git(&self.root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}^{{commit}}")]).await.is_ok()
    }

    /// Tạo nhánh `studio/<name>` và worktree ở `<worktrees_dir>/<name>`, tách từ `base_branch`.
    pub async fn create_task(&self, name: &str, base_branch: &str, worktrees_dir: &Path) -> Result<TaskWorktree> {
        if !valid_task_name(name) {
            bail!("tên việc chỉ gồm chữ thường, số và '-', tối đa 60 ký tự: {name:?}");
        }
        let branch = format!("studio/{name}");
        if !git(&self.root, &["branch", "--list", &branch]).await?.is_empty() {
            bail!("nhánh {branch} đã có; đặt tên việc khác");
        }
        let base_commit = git(&self.root, &["rev-parse", "--verify", &format!("{base_branch}^{{commit}}")])
            .await
            .with_context(|| format!("không thấy nhánh gốc '{base_branch}'"))?;
        tokio::fs::create_dir_all(worktrees_dir).await?;
        let path = std::path::absolute(worktrees_dir.join(name))?;
        let path_str = path.to_string_lossy().to_string();
        git(&self.root, &["worktree", "add", "-b", &branch, &path_str, &base_commit]).await?;
        Ok(TaskWorktree { branch, path, base_commit })
    }

    /// Thư mục đang checkout `branch`, nếu có (repo chính hoặc một worktree).
    async fn checkout_of(&self, branch: &str) -> Result<Option<PathBuf>> {
        let list = git(&self.root, &["worktree", "list", "--porcelain"]).await?;
        let want = format!("branch refs/heads/{branch}");
        let mut current: Option<&str> = None;
        for line in list.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                current = Some(p);
            } else if line == want {
                return Ok(current.map(PathBuf::from));
            }
        }
        Ok(None)
    }

    /// Merge nhánh việc vào nhánh gốc (`--no-ff`), ngay trong thư mục đang checkout nhánh gốc.
    /// Từ chối nếu nơi đó có thay đổi chưa commit; có xung đột thì huỷ merge và báo file xung đột.
    /// Không bao giờ push.
    pub async fn merge_task(&self, branch: &str, base_branch: &str, message: &str) -> Result<String> {
        let dir = self
            .checkout_of(base_branch)
            .await?
            .with_context(|| format!("nhánh gốc '{base_branch}' chưa được checkout ở đâu; hãy checkout nó trong repo rồi merge lại"))?;
        let dirty = git(&dir, &["status", "--porcelain", "--untracked-files=no"]).await?;
        if !dirty.is_empty() {
            bail!("{} có thay đổi chưa commit; commit hoặc stash trước khi merge:\n{dirty}", dir.display());
        }
        let has_identity = git(&dir, &["config", "user.email"]).await.map(|s| !s.is_empty()).unwrap_or(false);
        let identity = fallback_identity_args();
        let mut args: Vec<&str> = Vec::new();
        if !has_identity {
            args.extend(identity.iter().map(String::as_str));
        }
        args.extend(["merge", "--no-ff", "-m", message, branch]);
        if let Err(e) = git(&dir, &args).await {
            let conflicts = git(&dir, &["diff", "--name-only", "--diff-filter=U"]).await.unwrap_or_default();
            let _ = git(&dir, &["merge", "--abort"]).await;
            if conflicts.is_empty() {
                return Err(e);
            }
            bail!("merge xung đột, đã huỷ merge. File xung đột:\n{conflicts}");
        }
        git(&dir, &["rev-parse", "--short", "HEAD"]).await
    }

    /// Xoá worktree của việc; tuỳ chọn xoá luôn nhánh. Gọi lại được sau khi lỗi giữa chừng:
    /// worktree hay nhánh đã mất thì bỏ qua phần đó.
    pub async fn remove_task(&self, path: &Path, branch: &str, delete_branch: bool) -> Result<()> {
        if path.exists()
            && let Err(e) = git(&self.root, &["worktree", "remove", "--force", &path.to_string_lossy()]).await
        {
            // Lần gỡ trước có thể đã bỏ đăng ký worktree nhưng còn sót thư mục: dọn nốt phần đó.
            let _ = git(&self.root, &["worktree", "prune"]).await;
            if path.exists() {
                tokio::fs::remove_dir_all(path).await.map_err(|e2| anyhow::anyhow!("{e:#}; xoá thư mục cũng lỗi: {e2}"))?;
            }
        }
        let _ = git(&self.root, &["worktree", "prune"]).await;
        if delete_branch && self.has_branch(branch).await {
            git(&self.root, &["branch", "-D", branch]).await?;
        }
        Ok(())
    }
}

/// Diff của worktree so với `base_commit` (gồm cả thay đổi chưa commit của file đã theo dõi):
/// trả về (thống kê, bản vá).
pub async fn diff_since(worktree: &Path, base_commit: &str) -> Result<(String, String)> {
    // Đầu ra phải sạch dù cấu hình người dùng bật màu hay công cụ diff ngoài.
    let stat = git(worktree, &["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--stat", base_commit]).await?;
    let patch = git(worktree, &["diff", "--no-color", "--no-ext-diff", "--no-textconv", base_commit]).await?;
    Ok((stat, patch))
}

/// Commit mọi thay đổi trong worktree (xem `commit_checkpoint`), trừ các đường dẫn trong `keep_out`
/// (file chỉ để trên máy như `.env`): chúng được bỏ khỏi index dù agent có `git add`.
/// Trả về `None` nếu không có gì đổi.
pub async fn commit_all(worktree: &Path, message: &str, keep_out: &[String]) -> Result<Option<String>> {
    Ok(commit_checkpoint(worktree, message, keep_out).await?.sha)
}

/// Dạng "1 file changed, 17 insertions(+), 2 deletions(-)" của commit cuối.
pub async fn last_commit_stat(worktree: &Path) -> Result<String> {
    git(worktree, &["show", "--shortstat", "--format=", "HEAD"]).await
}

/// Chép file hoặc thư mục (đường dẫn tương đối, đã kiểm khi đọc team) từ repo chính sang worktree.
/// Trả về (đã chép, không có trong repo chính).
pub async fn copy_local_files(from: &Path, to: &Path, paths: &[String]) -> Result<(Vec<String>, Vec<String>)> {
    let (from, to, paths) = (from.to_path_buf(), to.to_path_buf(), paths.to_vec());
    tokio::task::spawn_blocking(move || {
        let (mut copied, mut missing) = (Vec::new(), Vec::new());
        for p in paths {
            let src = from.join(&p);
            if !src.exists() {
                missing.push(p);
                continue;
            }
            copy_recursive(&src, &to.join(&p)).with_context(|| format!("chép {p}"))?;
            copied.push(p);
        }
        Ok((copied, missing))
    })
    .await?
}

fn copy_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

/// Tên thư mục hợp lệ trên Windows (và mọi hệ khác): không ký tự cấm, không điều khiển,
/// không kết thúc bằng '.' hay khoảng trắng, không phải tên thiết bị dành riêng.
pub fn valid_folder_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        bail!("tên thư mục không được rỗng");
    }
    if let Some(c) = name.chars().find(|c| "<>:\"/\\|?*".contains(*c) || c.is_control()) {
        bail!("tên thư mục có ký tự không hợp lệ {c:?}: {name:?}");
    }
    if name.ends_with(['.', ' ']) {
        bail!("tên thư mục không được kết thúc bằng '.' hoặc khoảng trắng: {name:?}");
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|p| stem.strip_prefix(p).is_some_and(|d| matches!(d, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")));
    if reserved {
        bail!("tên thư mục là tên dành riêng của Windows: {name:?}");
    }
    Ok(())
}

/// Đích phải chưa có hoặc là thư mục rỗng. Trả về `true` nếu đích chưa có (do lời gọi này tạo).
fn dest_is_free(dest: &Path) -> Result<bool> {
    match std::fs::read_dir(dest) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                bail!("{} không rỗng", dest.display());
            }
            Ok(false)
        }
        Err(_) if !dest.exists() => Ok(true),
        Err(_) => bail!("{} đã có và không phải thư mục", dest.display()),
    }
}

/// Tạo repo mới ở `dest` (chưa có hoặc thư mục rỗng): nhánh `main` và một commit rỗng đầu tiên.
/// Trả về đường dẫn tuyệt đối.
pub async fn init_repo(dest: &Path) -> Result<PathBuf> {
    // Kiểm tên trên đường dẫn gốc: `absolute` trên Windows âm thầm bỏ dấu '.' ở cuối.
    let name = dest.file_name().and_then(|n| n.to_str()).context("đường dẫn repo không có tên thư mục")?;
    valid_folder_name(name)?;
    let dest = std::path::absolute(dest)?;
    let created = dest_is_free(&dest)?;
    tokio::fs::create_dir_all(&dest).await?;
    let result = async {
        git(&dest, &["init", "-b", "main"]).await?;
        let has_identity = git(&dest, &["config", "user.email"]).await.map(|s| !s.is_empty()).unwrap_or(false);
        let identity = fallback_identity_args();
        let mut args: Vec<&str> = Vec::new();
        if !has_identity {
            args.extend(identity.iter().map(String::as_str));
        }
        args.extend(["commit", "--allow-empty", "-m", "Khởi tạo repo"]);
        git(&dest, &args).await
    }
    .await;
    if let Err(e) = result {
        clean_dest(&dest, created);
        return Err(e);
    }
    Ok(dest)
}

/// Dọn đích sau khi lỗi: xoá cả thư mục nếu lời gọi đã tạo nó, nếu không thì chỉ xoá ruột.
fn clean_dest(dest: &Path, created: bool) {
    if created {
        let _ = std::fs::remove_dir_all(dest);
    } else if let Ok(entries) = std::fs::read_dir(dest) {
        for entry in entries.flatten() {
            let p = entry.path();
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }
}

/// Phần cuối stderr của git được giữ lại khi clone lỗi.
const CLONE_ERROR_TAIL: usize = 2_000;

/// `git clone -- <url> <dest>`. `dest` chưa có hoặc là thư mục rỗng. Lỗi hay hết giờ thì dọn đích
/// (xoá cả thư mục nếu do lời gọi này tạo). Không bao giờ hỏi mật khẩu. Trả về đường dẫn tuyệt đối.
pub async fn clone_repo(url: &str, dest: &Path, timeout: Duration) -> Result<PathBuf> {
    let url = url.trim();
    if url.is_empty() || url.starts_with('-') {
        bail!("địa chỉ repo không hợp lệ: {url:?}");
    }
    let dest = std::path::absolute(dest)?;
    let created = dest_is_free(&dest)?;
    let mut cmd = Command::new("git");
    hide_console(&mut cmd)
        .args(["clone", "--", url])
        .arg(&dest)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let outcome: Result<()> = async {
        let mut child = cmd.spawn().context("không chạy được git")?;
        let pid = child.id();
        let mut out_pipe = child.stdout.take().context("thiếu stdout của git")?;
        let mut err_pipe = child.stderr.take().context("thiếu stderr của git")?;
        let collect = async {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let (_, _, status) = tokio::join!(out_pipe.read_to_end(&mut out), err_pipe.read_to_end(&mut err), child.wait());
            status.map(|s| (s, String::from_utf8_lossy(&err).into_owned()))
        };
        match tokio::time::timeout(timeout, collect).await {
            Ok(res) => {
                let (status, err) = res?;
                if !status.success() {
                    bail!("git clone thất bại: {}", tail(&err, CLONE_ERROR_TAIL));
                }
                Ok(())
            }
            Err(_) => {
                if let Some(pid) = pid {
                    kill_tree(pid);
                }
                bail!("git clone quá {} giây, đã dừng", timeout.as_secs())
            }
        }
    }
    .await;
    if let Err(e) = outcome {
        // Chờ tiến trình git thoát hẳn (đã bị drop/kill) rồi mới xoá, tránh file còn bị giữ.
        tokio::time::sleep(Duration::from_millis(200)).await;
        clean_dest(&dest, created);
        return Err(e);
    }
    Ok(dest)
}

/// Phần cuối đầu ra được giữ lại khi lệnh setup lỗi.
const SETUP_OUTPUT_TAIL: usize = 4_000;

#[derive(Debug, Clone, Serialize)]
pub struct SetupOutcome {
    pub command: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub seconds: u64,
    /// Phần cuối stdout + stderr, chỉ giữ khi lỗi.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tail: Option<String>,
}

/// Chạy lệnh setup trong `dir` bằng shell của hệ điều hành (`cmd` trên Windows, `sh` nơi khác).
/// Hết `timeout` thì tắt cả cây tiến trình. Lệnh chạy lỗi vẫn trả `Ok` kèm `ok = false`;
/// chỉ trả `Err` khi không khởi động được shell.
pub async fn run_setup(dir: &Path, command: &str, timeout: Duration) -> Result<SetupOutcome> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        // /S: cmd bỏ đúng cặp ngoặc kép ngoài cùng, giữ nguyên ngoặc kép bên trong lệnh.
        c.raw_arg(format!("/D /S /C \"{command}\""));
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command).process_group(0);
        c
    };
    hide_console(&mut cmd)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let started = Instant::now();
    // `child` sống tới cuối hàm (kill_on_drop), nên khi hết giờ cây tiến trình còn nguyên để tắt.
    let mut child = cmd.spawn().with_context(|| format!("không chạy được lệnh setup `{command}`"))?;
    let pid = child.id();
    let mut out_pipe = child.stdout.take().context("thiếu stdout của lệnh setup")?;
    let mut err_pipe = child.stderr.take().context("thiếu stderr của lệnh setup")?;
    let collect = async {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let (_, _, status) = tokio::join!(out_pipe.read_to_end(&mut out), err_pipe.read_to_end(&mut err), child.wait());
        let mut text = String::from_utf8_lossy(&out).into_owned();
        text.push_str(&String::from_utf8_lossy(&err));
        status.map(|s| (s, text))
    };
    let (ok, exit_code, timed_out, output) = match tokio::time::timeout(timeout, collect).await {
        Ok(res) => {
            let (status, text) = res?;
            (status.success(), status.code(), false, text)
        }
        Err(_) => {
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            (false, None, true, format!("quá {} giây, đã dừng lệnh", timeout.as_secs()))
        }
    };
    Ok(SetupOutcome {
        command: command.to_string(),
        ok,
        exit_code,
        timed_out,
        seconds: started.elapsed().as_secs(),
        output_tail: (!ok).then(|| tail(&output, SETUP_OUTPUT_TAIL)),
    })
}

fn tail(s: &str, max: usize) -> String {
    let s = s.trim_end();
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = s.len() - max;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    format!("…{}", &s[cut..])
}

/// Tắt cả cây tiến trình: `npm` hay `cmd` tắt rồi thì tiến trình con của chúng vẫn có thể sống tiếp.
fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let mut c = {
        let mut c = std::process::Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid.to_string()]);
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = std::process::Command::new("kill");
        c.args(["-KILL", &format!("-{pid}")]);
        c
    };
    let _ = c.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn worktree_commit_roundtrip() {
        let dir = std::env::temp_dir().join(format!("studio-ws-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = TeamRepo::ensure(&dir).await.unwrap();
        let wt = repo.worktree("github-researcher").await.unwrap();
        assert!(commit_all(&wt, "rỗng", &[]).await.unwrap().is_none());
        std::fs::write(wt.join("report.md"), "# AI trending\n").unwrap();
        let sha = commit_all(&wt, "thêm báo cáo", &[]).await.unwrap();
        assert!(sha.is_some());
        assert!(last_commit_stat(&wt).await.unwrap().contains("1 file changed"));
        assert!(repo.worktree("../thoát").await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn user_repo(dir: &Path) -> TeamRepo {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-b", "main"]).await.unwrap();
        git(dir, &["config", "user.email", "dev@example.com"]).await.unwrap();
        git(dir, &["config", "user.name", "Dev"]).await.unwrap();
        std::fs::write(dir.join("a.txt"), "một\n").unwrap();
        git(dir, &["add", "-A"]).await.unwrap();
        git(dir, &["commit", "-m", "init"]).await.unwrap();
        TeamRepo::open_existing(dir).await.unwrap()
    }

    #[tokio::test]
    async fn task_branch_diff_and_merge() {
        let base = std::env::temp_dir().join(format!("studio-task-{}", std::process::id()));
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("them-b", "main", &base.join("wt")).await.unwrap();
        assert_eq!(task.branch, "studio/them-b");
        assert!(repo.create_task("them-b", "main", &base.join("wt")).await.is_err(), "trùng tên việc");
        assert!(repo.create_task("Sai Ten", "main", &base.join("wt")).await.is_err());

        std::fs::write(task.path.join("b.txt"), "hai\n").unwrap();
        commit_all(&task.path, "thêm b", &[]).await.unwrap();
        // Cấu hình người dùng ép màu: đầu ra vẫn phải sạch mã ANSI.
        git(&task.path, &["config", "color.diff", "always"]).await.unwrap();
        git(&task.path, &["config", "color.ui", "always"]).await.unwrap();
        let (stat, patch) = diff_since(&task.path, &task.base_commit).await.unwrap();
        assert!(stat.contains("b.txt") && patch.contains("+hai"));
        assert!(!stat.contains('\u{1b}') && !patch.contains('\u{1b}'), "{stat:?} {patch:?}");
        assert!(patch.starts_with("diff --git "), "{patch:?}");

        // Repo chính có thay đổi chưa commit: không merge.
        std::fs::write(repo.root.join("a.txt"), "đang sửa\n").unwrap();
        assert!(repo.merge_task(&task.branch, "main", "merge").await.unwrap_err().to_string().contains("chưa commit"));
        git(&repo.root, &["checkout", "--", "a.txt"]).await.unwrap();

        repo.merge_task(&task.branch, "main", "merge them-b").await.unwrap();
        assert!(repo.root.join("b.txt").exists());
        repo.remove_task(&task.path, &task.branch, true).await.unwrap();
        assert!(!task.path.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn merge_conflict_is_aborted() {
        let base = std::env::temp_dir().join(format!("studio-conflict-{}", std::process::id()));
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("sua-a", "main", &base.join("wt")).await.unwrap();
        std::fs::write(task.path.join("a.txt"), "của agent\n").unwrap();
        commit_all(&task.path, "agent sửa a", &[]).await.unwrap();
        std::fs::write(repo.root.join("a.txt"), "của người\n").unwrap();
        git(&repo.root, &["commit", "-am", "người sửa a"]).await.unwrap();

        let err = repo.merge_task(&task.branch, "main", "merge").await.unwrap_err().to_string();
        assert!(err.contains("xung đột") && err.contains("a.txt"), "{err}");
        assert!(git(&repo.root, &["status", "--porcelain"]).await.unwrap().is_empty(), "merge phải được huỷ sạch");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Hồi quy: thư mục tương đối từng làm worktree bị tạo ở `<root>/<root>/.worktrees`.
    #[tokio::test]
    async fn relative_root_puts_worktree_in_place() {
        let rel = PathBuf::from(format!("target/studio-ws-rel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rel);
        let repo = TeamRepo::ensure(&rel).await.unwrap();
        let wt = repo.worktree("a").await.unwrap();
        assert!(wt.exists(), "worktree phải nằm đúng ở {}", wt.display());
        assert_eq!(wt, std::path::absolute(&rel).unwrap().join(".worktrees").join("a"));
        let _ = std::fs::remove_dir_all(&rel);
    }

    /// File cục bộ (.env) được chép sang worktree nhưng không bao giờ lên commit, kể cả khi
    /// repo không gitignore nó và agent đã `git add`.
    #[tokio::test]
    async fn local_files_are_copied_but_never_committed() {
        let base = std::env::temp_dir().join(format!("studio-local-{}", std::process::id()));
        let repo = user_repo(&base.join("repo")).await;
        std::fs::write(repo.root.join(".env"), "SECRET=1\n").unwrap();
        std::fs::create_dir_all(repo.root.join("certs/dev")).unwrap();
        std::fs::write(repo.root.join("certs/dev/key.pem"), "khoá\n").unwrap();
        let task = repo.create_task("co-env", "main", &base.join("wt")).await.unwrap();

        let keep: Vec<String> = vec![".env".into(), "certs".into(), "khong-co.json".into()];
        let (copied, missing) = copy_local_files(&repo.root, &task.path, &keep).await.unwrap();
        assert_eq!(copied, vec![".env", "certs"]);
        assert_eq!(missing, vec!["khong-co.json"]);
        assert_eq!(std::fs::read_to_string(task.path.join("certs/dev/key.pem")).unwrap(), "khoá\n");

        assert!(commit_all(&task.path, "chỉ có file cục bộ", &keep).await.unwrap().is_none());
        std::fs::write(task.path.join(".env"), "SECRET=2\n").unwrap();
        std::fs::write(task.path.join("b.txt"), "hai\n").unwrap();
        git(&task.path, &["add", "-A"]).await.unwrap();
        assert!(commit_all(&task.path, "thêm b", &keep).await.unwrap().is_some());
        let files = git(&task.path, &["ls-tree", "-r", "--name-only", "HEAD"]).await.unwrap();
        assert_eq!(files.lines().collect::<Vec<_>>(), vec!["a.txt", "b.txt"]);
        assert!(task.path.join(".env").exists(), "file cục bộ vẫn nằm trong worktree");
        repo.remove_task(&task.path, &task.branch, true).await.unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn setup_command_reports_success_failure_and_timeout() {
        let dir = std::env::temp_dir().join(format!("studio-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let long = Duration::from_secs(60);

        let ok = run_setup(&dir, "node -e \"require('fs').writeFileSync('setup.txt', 'đã cài')\"", long).await.unwrap();
        assert!(ok.ok && ok.output_tail.is_none(), "{ok:?}");
        assert_eq!(std::fs::read_to_string(dir.join("setup.txt")).unwrap(), "đã cài");

        let bad = run_setup(&dir, "node -e \"console.error('thiếu gói abc'); process.exit(3)\"", long).await.unwrap();
        assert!(!bad.ok && !bad.timed_out);
        assert_eq!(bad.exit_code, Some(3));
        assert!(bad.output_tail.unwrap().contains("thiếu gói abc"));

        let slow = run_setup(&dir, "node -e \"setTimeout(() => {}, 60000)\"", Duration::from_secs(1)).await.unwrap();
        assert!(!slow.ok && slow.timed_out, "{slow:?}");
        assert!(slow.seconds < 30);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn init_repo_makes_main_with_one_commit() {
        let base = std::env::temp_dir().join(format!("studio-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dest = init_repo(&base.join("moi")).await.unwrap();
        assert!(dest.is_absolute());
        assert_eq!(git(&dest, &["symbolic-ref", "--short", "HEAD"]).await.unwrap(), "main");
        assert_eq!(git(&dest, &["rev-list", "--count", "HEAD"]).await.unwrap(), "1");
        assert!(git(&dest, &["status", "--porcelain"]).await.unwrap().is_empty());
        assert_eq!(git(&dest, &["log", "-1", "--format=%s"]).await.unwrap(), "Khởi tạo repo");

        // Thư mục rỗng có sẵn thì dùng được; thư mục có file thì không.
        std::fs::create_dir_all(base.join("rong")).unwrap();
        init_repo(&base.join("rong")).await.unwrap();
        std::fs::create_dir_all(base.join("co-file")).unwrap();
        std::fs::write(base.join("co-file/x.txt"), "x").unwrap();
        assert!(init_repo(&base.join("co-file")).await.is_err());
        assert!(base.join("co-file/x.txt").exists(), "không đụng vào thư mục không rỗng");

        for bad in ["CON", "con.txt", "a?b", "abc.", "abc ", "LPT1", "a<b"] {
            assert!(init_repo(&base.join(bad)).await.is_err(), "phải từ chối {bad:?}");
        }
        assert!(valid_folder_name("com10").is_ok() && valid_folder_name("my-repo.v2").is_ok());
        assert!(valid_folder_name("").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn clone_repo_local_source() {
        let base = std::env::temp_dir().join(format!("studio-clone-{}", std::process::id()));
        let src = user_repo(&base.join("src")).await;
        let long = Duration::from_secs(60);

        let dest = clone_repo(&src.root.to_string_lossy(), &base.join("copy"), long).await.unwrap();
        assert!(dest.join("a.txt").exists());
        assert_eq!(git(&dest, &["rev-parse", "HEAD"]).await.unwrap(), git(&src.root, &["rev-parse", "HEAD"]).await.unwrap());

        // Đích có file: từ chối, không đụng vào.
        assert!(clone_repo(&src.root.to_string_lossy(), &dest, long).await.is_err());
        assert!(dest.join("a.txt").exists());

        // Nguồn sai: lỗi kèm stderr của git, và đích do lời gọi tạo bị xoá.
        let bad = base.join("khong-co");
        let err = clone_repo(&bad.to_string_lossy(), &base.join("hong"), long).await.unwrap_err().to_string();
        assert!(err.contains("git clone thất bại"), "{err}");
        assert!(!base.join("hong").exists());

        // Đích là thư mục rỗng có sẵn: giữ thư mục, nhưng không để rác.
        std::fs::create_dir_all(base.join("rong")).unwrap();
        assert!(clone_repo(&bad.to_string_lossy(), &base.join("rong"), long).await.is_err());
        assert!(base.join("rong").is_dir());
        assert_eq!(std::fs::read_dir(base.join("rong")).unwrap().count(), 0);

        assert!(clone_repo("", &base.join("x"), long).await.is_err());
        assert!(clone_repo("--upload-pack=evil", &base.join("x"), long).await.is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn tail_keeps_end_on_char_boundary() {
        assert_eq!(tail("ngắn\n", 100), "ngắn");
        let t = tail("ứng dụng lỗi ở cuối", 6);
        assert!(t.starts_with('…') && "ứng dụng lỗi ở cuối".ends_with(t.trim_start_matches('…')));
    }
}
