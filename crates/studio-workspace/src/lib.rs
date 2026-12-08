//! Workspace git: mỗi team một repo, mỗi agent một worktree trên nhánh riêng.
//!
//! Gọi `git` CLI thay vì libgit2 vì `worktree` qua CLI ổn định và dễ đọc log.

pub mod files;
pub mod task;

pub use task::{
    CommitOutcome, MergeCheck, MergeConclusion, MergeState, SyncOutcome, abort_merge, check_merge, commit_checkpoint,
    commit_checkpoint_concluding, committed_changes, conflict_marker_files, dirty_paths, head_sha, is_ancestor, is_junk_path, merge_base,
    merge_in_progress, restore_after_run, sync_from_base, uncommitted_files, unmerged_files,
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

/// Khoá của dòng cuối lời nhắn commit gộp: `KOOLA-Task: <mã việc>`.
pub const TASK_TRAILER: &str = "KOOLA-Task";

/// Đầu ra của git (stderr rồi stdout): hook in ra cả hai luồng.
fn combined_output(out: &task::GitOut) -> String {
    format!("{}\n{}", out.stderr.trim(), out.stdout.trim()).trim().to_string()
}

/// Tệp tạm chứa lời nhắn commit; tự xoá khi bỏ.
struct SquashMessage {
    path: PathBuf,
}

impl SquashMessage {
    fn write(dir: &Path, text: &str) -> Result<Self> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let path = dir.join(format!("koola-squash-{}-{nanos}-{n}.txt", std::process::id()));
        std::fs::write(&path, text).context("không ghi được lời nhắn commit ra tệp tạm")?;
        Ok(Self { path })
    }
}

impl Drop for SquashMessage {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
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

    /// Tạo worktree TẠM ở `path`, tách (detached, không nhánh) tại `commit`: để chạy lệnh trên một commit mà không đụng nhánh nào.
    /// Gỡ bằng `remove_task(path, "", false)`.
    pub async fn create_detached(&self, commit: &str, path: &Path) -> Result<()> {
        if commit.starts_with('-') {
            bail!("mã commit không hợp lệ: {commit:?}");
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        git(&self.root, &["worktree", "add", "--detach", &path.to_string_lossy(), commit]).await?;
        Ok(())
    }

    /// Đường dẫn các worktree git đang đăng ký của repo (gồm cả repo chính), đúng như `git worktree list` in ra.
    pub async fn worktree_paths(&self) -> Result<Vec<PathBuf>> {
        let list = git(&self.root, &["worktree", "list", "--porcelain"]).await?;
        Ok(list.lines().filter_map(|l| l.strip_prefix("worktree ")).map(PathBuf::from).collect())
    }

    /// `git worktree prune`: bỏ đăng ký các worktree mà thư mục đã mất.
    pub async fn prune_worktrees(&self) -> Result<()> {
        git(&self.root, &["worktree", "prune"]).await.map(|_| ())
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

    /// Gộp nhánh việc vào nhánh gốc thành MỘT commit (`git merge --squash` rồi `git commit`), ngay trong thư mục đang checkout nhánh
    /// gốc. Commit chạy hook của repo (không `--no-verify`): hook là luật của repo. Lời nhắn là `subject`, dòng trống, `body`, ghi qua
    /// tệp tạm (`-F`) để không phụ thuộc cách shell xử lý ký tự đặc biệt. Từ chối nếu nơi đó có thay đổi chưa commit.
    /// Gộp xung đột, hook từ chối hay không có gì để commit thì `git reset --merge` trả checkout về như cũ rồi báo lỗi kèm đầu ra
    /// của git/hook. Trả về mã đầy đủ của commit mới. Không bao giờ push.
    pub async fn squash_task(&self, branch: &str, base_branch: &str, subject: &str, body: &str) -> Result<String> {
        self.squash_task_with(branch, base_branch, subject, body, &std::env::temp_dir()).await
    }

    /// `squash_task` với thư mục ghi tệp lời nhắn tạm chọn được (để kiểm đường lỗi khi không ghi được tệp).
    async fn squash_task_with(&self, branch: &str, base_branch: &str, subject: &str, body: &str, tmp_dir: &Path) -> Result<String> {
        if branch.starts_with('-') {
            bail!("tên nhánh không hợp lệ: {branch:?}");
        }
        let dir = self
            .checkout_of(base_branch)
            .await?
            .with_context(|| format!("nhánh gốc '{base_branch}' chưa được checkout ở đâu; hãy checkout nó trong repo rồi merge lại"))?;
        let dirty = git(&dir, &["status", "--porcelain", "--untracked-files=no"]).await?;
        if !dirty.is_empty() {
            bail!("{} có thay đổi chưa commit; commit hoặc stash trước khi merge:\n{dirty}", dir.display());
        }
        let squash = task::git_raw(&dir, &["merge", "--squash", branch], None).await?;
        if !squash.ok() {
            let conflicts = git(&dir, &["diff", "--name-only", "--diff-filter=U"]).await.unwrap_or_default();
            let detail = combined_output(&squash);
            let _ = git(&dir, &["reset", "--merge"]).await;
            if conflicts.is_empty() {
                bail!("git merge --squash {branch} thất bại, đã khôi phục checkout: {detail}");
            }
            bail!("merge xung đột, đã khôi phục checkout. File xung đột:\n{conflicts}");
        }
        // Từ đây `merge --squash` đã đụng index và cây làm việc của nhánh gốc: MỌI đường lỗi (kể cả không ghi được lời nhắn, không chạy được
        // git) đều phải `git reset --merge` để trả checkout về như cũ, nên các bước sau gom vào một khối và reset ở một chỗ.
        if let Err(e) = Self::commit_squashed(&dir, branch, base_branch, subject, body, tmp_dir).await {
            let _ = git(&dir, &["reset", "--merge"]).await;
            return Err(e);
        }
        git(&dir, &["rev-parse", "HEAD"]).await
    }

    /// Bước sau `merge --squash`: kiểm có gì để commit rồi `git commit -F`. Không tự khôi phục checkout: người gọi (`squash_task`) làm
    /// việc đó cho mọi lỗi trả về từ đây.
    async fn commit_squashed(dir: &Path, branch: &str, base_branch: &str, subject: &str, body: &str, tmp_dir: &Path) -> Result<()> {
        // Không có gì được đưa vào index: nhánh việc không thêm gì so với nhánh gốc. Không tạo commit rỗng.
        if task::git_raw(dir, &["diff", "--cached", "--quiet"], None).await?.ok() {
            bail!("nhánh {branch} không có thay đổi nào so với {base_branch}: không có gì để commit");
        }
        let message_file = SquashMessage::write(tmp_dir, &format!("{}

{}
", subject.trim_end(), body.trim_end()))?;
        let has_identity = git(dir, &["config", "user.email"]).await.map(|s| !s.is_empty()).unwrap_or(false);
        let identity = fallback_identity_args();
        let mut args: Vec<&str> = Vec::new();
        if !has_identity {
            args.extend(identity.iter().map(String::as_str));
        }
        let file = message_file.path.to_string_lossy().to_string();
        args.extend(["commit", "-F", &file]);
        let commit = task::git_raw(dir, &args, None).await?;
        drop(message_file);
        if !commit.ok() {
            bail!("git commit bị từ chối (hook hoặc lỗi git), đã khôi phục checkout:
{}", combined_output(&commit));
        }
        Ok(())
    }

    /// Commit trên `base_branch` mang dòng `KOOLA-Task: <task_id>` (do `squash_task` tạo): dấu vết một lần merge đã xong dù trạng thái
    /// trong cơ sở dữ liệu chưa kịp ghi.
    pub async fn find_task_commit(&self, base_branch: &str, task_id: &str) -> Result<Option<String>> {
        if base_branch.starts_with('-') {
            bail!("tên nhánh không hợp lệ: {base_branch:?}");
        }
        let grep = format!("--grep={TASK_TRAILER}: {task_id}");
        let out = git(&self.root, &["log", base_branch, "--fixed-strings", &grep, "--format=%H", "-1", "--"]).await?;
        Ok(Some(out).filter(|s| !s.is_empty()))
    }

    /// Tối đa `n` tiêu đề commit gần nhất của nhánh (mới nhất trước), để người viết tiêu đề theo đúng phong cách của repo.
    pub async fn recent_subjects(&self, branch: &str, n: usize) -> Result<Vec<String>> {
        if branch.starts_with('-') {
            bail!("tên nhánh không hợp lệ: {branch:?}");
        }
        let count = format!("-{n}");
        let out = git(&self.root, &["log", branch, &count, "--format=%s", "--"]).await?;
        Ok(out.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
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

/// Kết quả thô của `run_shell`.
#[derive(Debug, Clone)]
pub struct ShellOutcome {
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// Bị huỷ qua kênh `cancel` (cả cây tiến trình đã bị tắt).
    pub cancelled: bool,
    pub seconds: u64,
    /// Phần cuối stdout + stderr (tối đa `SETUP_OUTPUT_TAIL` ký tự); người gọi cắt ngắn thêm nếu cần.
    pub output_tail: String,
}

/// Chạy `command` trong `dir` bằng shell của hệ điều hành (`cmd /D /S /C` trên Windows, `sh -c` nơi khác), stdin đóng,
/// thêm `env` vào môi trường. Hết `timeout` hoặc `cancel` chuyển sang `true` thì tắt cả cây tiến trình. Lệnh chạy lỗi vẫn
/// trả `Ok` kèm `ok = false`; chỉ trả `Err` khi không khởi động được shell.
pub async fn run_shell(
    dir: &Path,
    command: &str,
    timeout: Duration,
    env: &[(&str, &str)],
    mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<ShellOutcome> {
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
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let started = Instant::now();
    // `child` sống tới cuối hàm (kill_on_drop), nên khi hết giờ cây tiến trình còn nguyên để tắt.
    let mut child = cmd.spawn().with_context(|| format!("không chạy được lệnh `{command}`"))?;
    let pid = child.id();
    let mut out_pipe = child.stdout.take().context("thiếu stdout của lệnh")?;
    let mut err_pipe = child.stderr.take().context("thiếu stderr của lệnh")?;
    let collect = async {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let (_, _, status) = tokio::join!(out_pipe.read_to_end(&mut out), err_pipe.read_to_end(&mut err), child.wait());
        let mut text = String::from_utf8_lossy(&out).into_owned();
        text.push_str(&String::from_utf8_lossy(&err));
        status.map(|s| (s, text))
    };
    let cancelled = async {
        match cancel.as_mut() {
            Some(rx) => loop {
                if *rx.borrow_and_update() {
                    return;
                }
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await; // người huỷ đã bỏ đi mà chưa huỷ: chạy tiếp
                }
            },
            None => std::future::pending::<()>().await,
        }
    };
    let (ok, exit_code, timed_out, was_cancelled, output) = tokio::select! {
        res = tokio::time::timeout(timeout, collect) => match res {
            Ok(res) => {
                let (status, text) = res?;
                (status.success(), status.code(), false, false, text)
            }
            Err(_) => {
                if let Some(pid) = pid {
                    kill_tree(pid);
                }
                (false, None, true, false, format!("quá {} giây, đã dừng lệnh", timeout.as_secs()))
            }
        },
        () = cancelled => {
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            (false, None, false, true, "đã huỷ, dừng lệnh".to_string())
        }
    };
    Ok(ShellOutcome {
        ok,
        exit_code,
        timed_out,
        cancelled: was_cancelled,
        seconds: started.elapsed().as_secs(),
        // Điểm DUY NHẤT dựng đầu ra của lệnh shell (setup và test đều đi qua đây): bỏ mã màu ANSI trước khi cắt đuôi.
        output_tail: shell_tail(&output),
    })
}

/// Phần cuối của đầu ra shell sạch mã ANSI, tối đa `SETUP_OUTPUT_TAIL`. Việc nặng bị chặn theo kích thước phần giữ lại: cắt về
/// `SETUP_OUTPUT_TAIL + ANSI_MARGIN` ký tự cuối (đúng ranh giới ký tự) TRƯỚC, rồi mới bỏ mã ANSI, rồi cắt về đuôi. Đầu ra hàng chục MB
/// vì thế không bị xử lý từng ký tự.
fn shell_tail(output: &str) -> String {
    let keep = SETUP_OUTPUT_TAIL + ANSI_MARGIN;
    // Vị trí byte của ký tự thứ `keep` tính từ cuối; ít ký tự hơn thế thì giữ nguyên.
    let start = output.char_indices().rev().nth(keep - 1).map_or(0, |(i, _)| i);
    tail(&strip_ansi(&output[start..]), SETUP_OUTPUT_TAIL)
}

/// Dư ra trên đuôi trước khi bỏ mã ANSI, để mã bị bỏ đi không làm hụt đuôi cần giữ.
const ANSI_MARGIN: usize = 4096;

/// Số ký tự tối đa của một chuỗi escape; dài hơn thì coi là hỏng và không nuốt phần văn bản phía sau.
const MAX_ESCAPE: usize = 4096;

/// Bỏ chuỗi escape ANSI khỏi đầu ra:
/// - CSI `ESC [ <tham số 0x30-0x3F>* <trung gian 0x20-0x2F>* <ký tự cuối 0x40-0x7E>` (màu, di chuyển con trỏ);
/// - OSC `ESC ] ... (BEL | ESC \)`, và DCS/SOS/PM/APC (`ESC P`, `ESC X`, `ESC ^`, `ESC _`) tới `ESC \` (ST);
/// - `ESC <trung gian 0x20-0x2F>* <ký tự cuối 0x30-0x7E>` (kể cả `ESC x` hai ký tự, `ESC ( B` chọn bảng ký tự).
/// Chuỗi hỏng (có ký tự lạ xen vào, sai thứ tự, hay không thấy ký tự kết thúc trong `MAX_ESCAPE` ký tự) chỉ bị bỏ phần mở đầu,
/// văn bản phía sau được giữ. OSC/DCS/SOS/PM/APC không có kết thúc thì dừng ở dòng mới đầu tiên (dòng mới và phần sau được giữ).
/// Chuỗi bị cắt dở ngay cuối đầu ra thì bị bỏ hết.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('\u{1b}') {
        out.push_str(&rest[..p]);
        let at = &rest[p..];
        // Quét lười từ ESC tới ký tự kết thúc (tối đa `MAX_ESCAPE` ký tự): không dựng bản sao từng ký tự nào, mỗi ESC chỉ tốn đúng phần chuỗi nó nuốt.
        let used = skip_escape(at).clamp(1, at.len());
        rest = &at[used..];
    }
    out.push_str(rest);
    out
}

/// Ký tự đứng ở byte `off` của `at` (`None` khi đã hết đầu ra).
fn char_at(at: &str, off: usize) -> Option<char> {
    at[off..].chars().next()
}

/// Xử lý một chuỗi bắt đầu bằng ESC ở đầu `at`; trả về số BYTE cần bỏ (phần còn lại được giữ). `None` của `char_at` nghĩa là đã tới cuối
/// đầu ra: chuỗi bị cắt dở ngay cuối thì bị bỏ hết. `j` đếm theo ký tự để áp `MAX_ESCAPE`, `off` đếm theo byte để cắt.
fn skip_escape(at: &str) -> usize {
    let Some(kind) = char_at(at, 1) else { return at.len() }; // ESC lẻ ở cuối (ESC luôn dài 1 byte)
    match kind {
        '[' => {
            let (mut j, mut off) = (2, 2);
            // Tham số, rồi trung gian, rồi ký tự cuối; sai thứ tự hoặc ký tự lạ là hỏng.
            while let Some(ch) = char_at(at, off).filter(|c| j < MAX_ESCAPE && ('\u{30}'..='\u{3f}').contains(c)) {
                j += 1;
                off += ch.len_utf8();
            }
            while let Some(ch) = char_at(at, off).filter(|c| j < MAX_ESCAPE && ('\u{20}'..='\u{2f}').contains(c)) {
                j += 1;
                off += ch.len_utf8();
            }
            match char_at(at, off) {
                Some(f) if j < MAX_ESCAPE && ('\u{40}'..='\u{7e}').contains(&f) => off + f.len_utf8(),
                None => at.len(), // bị cắt dở ở cuối đầu ra
                _ => 2,           // hỏng: bỏ `ESC [`, giữ phần sau
            }
        }
        ']' | 'P' | 'X' | '^' | '_' => {
            let bel_ends = kind == ']';
            let (mut j, mut off) = (2, 2);
            while j < MAX_ESCAPE {
                let Some(ch) = char_at(at, off) else { return at.len() }; // hết đầu ra mà chưa đóng: bỏ hết
                if bel_ends && ch == '\u{7}' {
                    return off + 1;
                }
                if ch == '\u{1b}' {
                    // ST = `ESC \`; một ESC khác thì chuỗi này kết thúc ở đó (phần mở đầu bị bỏ, ESC mới được xử lý tiếp).
                    return if char_at(at, off + 1) == Some('\\') { off + 2 } else { off };
                }
                if ch == '\n' {
                    // Không có kết thúc mà gặp xuống dòng: chuỗi kết thúc ở đó; bỏ phần dữ liệu tới dòng mới, GIỮ dòng mới và phần sau
                    // (OSC/DCS không đóng không được nuốt cả phần tóm tắt test phía sau).
                    return off;
                }
                j += 1;
                off += ch.len_utf8();
            }
            // Hết giới hạn mà chưa thấy kết thúc: đúng cuối đầu ra thì bỏ hết, còn không thì giữ văn bản.
            if char_at(at, off).is_none() { at.len() } else { 2 }
        }
        _ => {
            // `ESC <trung gian>* <ký tự cuối>`.
            let (mut j, mut off) = (1, 1);
            while let Some(ch) = char_at(at, off).filter(|c| j < MAX_ESCAPE && ('\u{20}'..='\u{2f}').contains(c)) {
                j += 1;
                off += ch.len_utf8();
            }
            match char_at(at, off) {
                Some(f) if j < MAX_ESCAPE && ('\u{30}'..='\u{7e}').contains(&f) => off + f.len_utf8(),
                None => at.len(),
                _ => off, // hỏng: bỏ ESC và các ký tự trung gian, giữ phần sau
            }
        }
    }
}

/// Chạy lệnh setup trong `dir` (xem `run_shell`). Lệnh chạy lỗi vẫn trả `Ok` kèm `ok = false`;
/// chỉ trả `Err` khi không khởi động được shell.
pub async fn run_setup(dir: &Path, command: &str, timeout: Duration) -> Result<SetupOutcome> {
    let out = run_shell(dir, command, timeout, &[], None).await.map_err(|e| e.context("lệnh setup"))?;
    Ok(SetupOutcome {
        command: command.to_string(),
        ok: out.ok,
        exit_code: out.exit_code,
        timed_out: out.timed_out,
        seconds: out.seconds,
        output_tail: (!out.ok).then_some(out.output_tail),
    })
}

/// Giữ `max` byte cuối của `s` (cắt ở ranh giới ký tự), thêm `…` đầu nếu bị cắt.
pub fn tail(s: &str, max: usize) -> String {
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
        assert!(repo.squash_task(&task.branch, "main", "gộp", "nội dung").await.unwrap_err().to_string().contains("chưa commit"));
        git(&repo.root, &["checkout", "--", "a.txt"]).await.unwrap();

        // Thêm một commit nữa vào việc: gộp xong nhánh gốc chỉ tăng ĐÚNG MỘT commit, cha là HEAD cũ, lời nhắn kết thúc bằng trailer.
        std::fs::write(task.path.join("c.txt"), "ba\n").unwrap();
        commit_all(&task.path, "thêm c", &[]).await.unwrap();
        let before = git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap();
        let sha = repo.squash_task(&task.branch, "main", "Thêm b và c", "Tóm tắt.\n\nKOOLA-Task: abc-123").await.unwrap();
        assert_eq!(sha, git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap());
        assert_eq!(git(&repo.root, &["rev-list", "--count", &format!("{before}..HEAD")]).await.unwrap(), "1");
        assert_eq!(git(&repo.root, &["rev-parse", "HEAD^"]).await.unwrap(), before, "không phải commit merge: chỉ một cha");
        let message = git(&repo.root, &["log", "-1", "--format=%B"]).await.unwrap();
        assert!(message.starts_with("Thêm b và c\n\nTóm tắt."), "{message}");
        assert!(message.ends_with("KOOLA-Task: abc-123"), "{message}");
        assert_eq!(repo.find_task_commit("main", "abc-123").await.unwrap(), Some(sha));
        assert_eq!(repo.find_task_commit("main", "khac").await.unwrap(), None);
        assert_eq!(repo.recent_subjects("main", 2).await.unwrap(), vec!["Thêm b và c", "init"]);
        assert!(repo.root.join("b.txt").exists() && repo.root.join("c.txt").exists());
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

        let head = git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap();
        let err = repo.squash_task(&task.branch, "main", "gộp", "nội dung").await.unwrap_err().to_string();
        assert!(err.contains("xung đột") && err.contains("a.txt"), "{err}");
        assert!(git(&repo.root, &["status", "--porcelain"]).await.unwrap().is_empty(), "merge phải được huỷ sạch");
        assert_eq!(git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap(), head);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Không ghi được tệp lời nhắn (lỗi SAU khi `merge --squash` đã stage thay đổi): checkout vẫn phải được khôi phục.
    #[tokio::test]
    async fn squash_failure_after_staging_still_resets_the_checkout() {
        let base = std::env::temp_dir().join(format!("studio-squash-msgfail-{}", std::process::id()));
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("them-b", "main", &base.join("wt")).await.unwrap();
        std::fs::write(task.path.join("b.txt"), "hai\n").unwrap();
        commit_all(&task.path, "thêm b", &[]).await.unwrap();
        let head = git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap();
        let missing_dir = base.join("khong-co-thu-muc");
        let err = repo.squash_task_with(&task.branch, "main", "gộp", "nội dung", &missing_dir).await.unwrap_err();
        assert!(format!("{err:#}").contains("không ghi được lời nhắn"), "{err:#}");
        assert_eq!(git(&repo.root, &["status", "--porcelain"]).await.unwrap(), "", "index và cây làm việc phải sạch lại");
        assert!(!repo.root.join("b.txt").exists());
        assert_eq!(git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap(), head);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Hook pre-commit từ chối: checkout được khôi phục (không còn thay đổi đã stage), lỗi mang đầu ra của hook, không có commit mới.
    /// Hook `#!/bin/sh` chạy được cả trên Windows (Git for Windows có sh).
    #[tokio::test]
    async fn squash_hook_failure_restores_checkout() {
        let base = std::env::temp_dir().join(format!("studio-squash-hook-{}", std::process::id()));
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("viec", "main", &base.join("wt")).await.unwrap();
        std::fs::write(task.path.join("b.txt"), "hai\n").unwrap();
        commit_all(&task.path, "thêm b", &[]).await.unwrap();
        std::fs::write(repo.root.join(".git/hooks/pre-commit"), "#!/bin/sh\necho 'hook chặn commit' >&2\nexit 1\n").unwrap();
        let head = git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap();

        let err = repo.squash_task(&task.branch, "main", "gộp", "nội dung").await.unwrap_err().to_string();
        assert!(err.contains("hook chặn commit"), "{err}");
        assert_eq!(git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap(), head, "không có commit mới");
        assert!(git(&repo.root, &["status", "--porcelain"]).await.unwrap().is_empty(), "không còn thay đổi đã stage");
        assert!(!repo.root.join("b.txt").exists());

        // Hết chặn thì gộp lại được ngay trên cùng nhánh.
        std::fs::remove_file(repo.root.join(".git/hooks/pre-commit")).unwrap();
        repo.squash_task(&task.branch, "main", "gộp", "nội dung").await.unwrap();
        assert!(repo.root.join("b.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn squash_of_branch_without_changes_is_an_error() {
        let base = std::env::temp_dir().join(format!("studio-squash-empty-{}", std::process::id()));
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("viec", "main", &base.join("wt")).await.unwrap();
        let head = git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap();
        let err = repo.squash_task(&task.branch, "main", "gộp", "nội dung").await.unwrap_err().to_string();
        assert!(err.contains("không có gì để commit"), "{err}");
        assert_eq!(git(&repo.root, &["rev-parse", "HEAD"]).await.unwrap(), head);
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

    #[test]
    fn strip_ansi_removes_csi_osc_and_two_char_escapes() {
        // CSI: màu, nhiều tham số, di chuyển con trỏ, xoá dòng.
        assert_eq!(strip_ansi("\u{1b}[36mxanh\u{1b}[0m \u{1b}[1;31;40mđỏ\u{1b}[m \u{1b}[2K\u{1b}[1Gxong"), "xanh đỏ xong");
        // OSC kết thúc bằng BEL hoặc ST (`ESC \`).
        assert_eq!(strip_ansi("a\u{1b}]0;tiêu đề\u{7}b\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\c"), "ablinkc");
        // Chuỗi 2 ký tự `ESC x`, và escape bị cắt dở ở cuối.
        assert_eq!(strip_ansi("a\u{1b}=b\u{1b}7c\u{1b}"), "abc");
        assert_eq!(strip_ansi("treo\u{1b}[31"), "treo");
        // ESC + trung gian + ký tự cuối: chọn bảng ký tự không để lại chữ `B` lẻ.
        assert_eq!(strip_ansi("a\u{1b}(Bb\u{1b}%Gc\u{1b}#8d"), "abcd");
        // DCS/APC/PM/SOS: bỏ cả phần dữ liệu tới ST.
        assert_eq!(strip_ansi("a\u{1b}Pq#0;2;0\u{1b}\\b\u{1b}_app data\u{1b}\\c\u{1b}^pm\u{1b}\\d\u{1b}Xsos\u{1b}\\e"), "abcde");
        // CSI hỏng không nuốt văn bản: ký tự lạ xen vào, sai thứ tự (trung gian rồi tham số), hay xuống dòng.
        assert_eq!(strip_ansi("a\u{1b}[1;2é còn lại"), "a1;2é còn lại");
        assert_eq!(strip_ansi("a\u{1b}[ 1m còn"), "a 1m còn"); // trung gian (SP) rồi tham số (`1`) là sai thứ tự: chỉ bỏ `ESC [`
        assert_eq!(strip_ansi("x\u{1b}[31\nhết dòng"), "x31\nhết dòng");
        // Không thấy ký tự cuối trong giới hạn: giữ văn bản, không nuốt tới hết đầu ra.
        let long = format!("\u{1b}]0;{}\nvăn bản sau", "t".repeat(MAX_ESCAPE + 10));
        assert!(strip_ansi(&long).ends_with("văn bản sau") && strip_ansi(&long).contains("ttt"));
        // Hai chuỗi liền nhau, ESC lạ trong OSC không nuốt chuỗi sau.
        assert_eq!(strip_ansi("\u{1b}]0;x\u{1b}[31mđỏ"), "đỏ");
        // Văn bản thường (kể cả Unicode, `[` đứng một mình) giữ nguyên.
        assert_eq!(strip_ansi("ok [36m ✓ đã qua\n"), "ok [36m ✓ đã qua\n");
    }

    /// Quét lười: rất nhiều ESC (mỗi cái chỉ nuốt phần của nó) không dựng cửa sổ 4098 ký tự cho từng ESC mà vẫn cho kết quả đúng.
    #[test]
    fn strip_ansi_scans_lazily_and_handles_many_escapes() {
        let input = "\u{1b}]0;x\ny".repeat(20_000);
        assert_eq!(strip_ansi(&input), "\ny".repeat(20_000));
        let csi = "\u{1b}[1;32mok\u{1b}[0m ".repeat(20_000);
        assert_eq!(strip_ansi(&csi), "ok ".repeat(20_000));
        // Ký tự nhiều byte ngay sau ESC hay trong tham số không làm lệch ranh giới cắt.
        assert_eq!(strip_ansi("a\u{1b}éb"), "aéb");
        assert_eq!(strip_ansi("a\u{1b}[3éb"), "a3éb");
    }

    #[test]
    fn strip_ansi_unterminated_osc_stops_at_the_newline_and_keeps_the_summary() {
        // OSC không đóng, theo sau là dòng mới và phần tóm tắt: chỉ bỏ phần dữ liệu tới dòng mới.
        assert_eq!(strip_ansi("a\u{1b}]0;tiêu đề không đóng\nTests: 3 passed"), "a\nTests: 3 passed");
        // Cùng quy tắc cho DCS/SOS/PM/APC.
        assert_eq!(strip_ansi("a\u{1b}Pdữ liệu\nb\u{1b}_app\nc\u{1b}^pm\nd\u{1b}Xsos\ne"), "a\nb\nc\nd\ne");
        // Bị cắt dở ở cuối đầu ra (không có dòng mới) thì bỏ hết.
        assert_eq!(strip_ansi("xong\u{1b}]0;dang do"), "xong");
        // Có kết thúc đúng thì dòng mới nằm trong dữ liệu không còn quan trọng.
        assert_eq!(strip_ansi("a\u{1b}]0;t\u{7}b\nc"), "ab\nc");
    }

    #[test]
    fn shell_tail_only_processes_the_end_of_huge_output() {
        // 50.000 dòng đầu chứa mã màu; chỉ phần đuôi (cộng dư) được xử lý, kết quả không vượt trần đuôi và giữ phần tóm tắt cuối.
        let mut big = String::new();
        for i in 0..50_000 {
            big.push_str(&format!("\u{1b}[36mdòng {i}\u{1b}[0m\n"));
        }
        big.push_str("Tests: 7 passed\n");
        let t = shell_tail(&big);
        assert!(t.ends_with("Tests: 7 passed"), "{t}");
        assert!(t.len() <= SETUP_OUTPUT_TAIL + "…".len(), "đuôi {} byte", t.len());
        assert!(!t.contains('\u{1b}'));
        // Đầu ra ngắn giữ nguyên (đã bỏ mã màu, bỏ khoảng trắng cuối).
        assert_eq!(shell_tail("\u{1b}[31mđỏ\u{1b}[0m\n"), "đỏ");
        // Cắt đúng ranh giới ký tự đa byte, không panic.
        let wide = "ứ".repeat(SETUP_OUTPUT_TAIL + ANSI_MARGIN + 10);
        assert!(shell_tail(&wide).starts_with('…'));
    }

    #[tokio::test]
    async fn run_shell_output_tail_has_no_ansi_codes() {
        let dir = std::env::temp_dir().join(format!("studio-ansi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = run_shell(&dir, "node -e \"console.log('\\x1b[36mxanh\\x1b[0m'); console.error('\\x1b[31mdo\\x1b[0m')\"", Duration::from_secs(60), &[], None)
            .await
            .unwrap();
        assert!(out.output_tail.contains("xanh") && out.output_tail.contains("do") && !out.output_tail.contains('\u{1b}'), "{out:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_shell_passes_env_and_can_be_cancelled() {
        let dir = std::env::temp_dir().join(format!("studio-shell-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let long = Duration::from_secs(60);

        // Biến môi trường được truyền; đầu ra luôn có phần cuối, kể cả khi lệnh qua.
        let out = run_shell(&dir, "node -e \"console.log('CI=' + process.env.CI)\"", long, &[("CI", "1")], None).await.unwrap();
        assert!(out.ok && out.output_tail.contains("CI=1"), "{out:?}");

        // Huỷ: tắt cả cây tiến trình, đánh dấu cancelled (không phải timeout).
        let (tx, rx) = tokio::sync::watch::channel(false);
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _ = tx.send(true);
        });
        let slow = run_shell(&dir, "node -e \"setTimeout(() => {}, 60000)\"", long, &[], Some(rx)).await.unwrap();
        canceller.await.unwrap();
        assert!(!slow.ok && slow.cancelled && !slow.timed_out, "{slow:?}");
        assert!(slow.seconds < 30);

        // Đã huỷ từ trước khi chạy: dừng ngay.
        let (_tx, rx) = tokio::sync::watch::channel(true);
        let early = run_shell(&dir, "node -e \"setTimeout(() => {}, 60000)\"", long, &[], Some(rx)).await.unwrap();
        assert!(early.cancelled, "{early:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn restore_after_run_cleans_only_what_the_run_left() {
        let base = std::env::temp_dir().join(format!("studio-restore-{}", std::process::id()));
        let repo = user_repo(&base).await;
        std::fs::write(base.join(".gitignore"), "ignored/\n").unwrap();
        std::fs::write(base.join("snap.txt"), "gốc\n").unwrap();
        git(&base, &["add", "-A"]).await.unwrap();
        git(&base, &["commit", "-m", "snap"]).await.unwrap();
        // Có sẵn trước khi chạy: file chỉ để trên máy và một thay đổi dở của người khác.
        std::fs::write(base.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(base.join("dang-lam.txt"), "dở\n").unwrap();
        let before = dirty_paths(&base).await.unwrap();
        assert!(before.contains(&".env".to_string()) && before.contains(&"dang-lam.txt".to_string()), "{before:?}");

        // "Lệnh test": tạo coverage/ (không ignore), sửa snapshot, xoá a.txt, tạo file bị ignore, và sửa .env.
        std::fs::create_dir_all(base.join("coverage/sub")).unwrap();
        std::fs::write(base.join("coverage/sub/x.json"), "{}").unwrap();
        std::fs::write(base.join("snap.txt"), "đổi\n").unwrap();
        std::fs::remove_file(base.join("a.txt")).unwrap();
        std::fs::create_dir_all(base.join("ignored")).unwrap();
        std::fs::write(base.join("ignored/cache"), "c").unwrap();
        std::fs::write(base.join(".env"), "SECRET=2\n").unwrap();

        let failed = restore_after_run(&base, &before, &[".env".to_string()]).await.unwrap();
        assert!(failed.is_empty(), "{failed:?}");
        assert!(!base.join("coverage").exists(), "file mới và thư mục rỗng phải bị xoá");
        assert_eq!(std::fs::read_to_string(base.join("snap.txt")).unwrap().trim(), "gốc");
        assert_eq!(std::fs::read_to_string(base.join("a.txt")).unwrap().trim(), "một");
        assert!(base.join("ignored/cache").exists(), "không bao giờ xoá file bị ignore");
        assert_eq!(std::fs::read_to_string(base.join(".env")).unwrap(), "SECRET=2\n", "keep_out không bị đụng");
        assert_eq!(std::fs::read_to_string(base.join("dang-lam.txt")).unwrap(), "dở\n", "thay đổi có từ trước không bị đụng");
        drop(repo);
        let _ = std::fs::remove_dir_all(&base);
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
