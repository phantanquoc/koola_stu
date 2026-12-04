//! Workspace git: mỗi team một repo, mỗi agent một worktree trên nhánh riêng.
//!
//! Gọi `git` CLI thay vì libgit2 vì `worktree` qua CLI ổn định và dễ đọc log.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use tokio::process::Command;

async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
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
            git(&root, &["-c", "user.name=agent-studio", "-c", "user.email=agent-studio@localhost", "commit", "--allow-empty", "-m", "init"]).await?;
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
        let mut args: Vec<&str> = Vec::new();
        if !has_identity {
            args.extend(["-c", "user.name=agent-studio", "-c", "user.email=agent-studio@localhost"]);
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

    /// Xoá worktree của việc; tuỳ chọn xoá luôn nhánh.
    pub async fn remove_task(&self, path: &Path, branch: &str, delete_branch: bool) -> Result<()> {
        if path.exists() {
            git(&self.root, &["worktree", "remove", "--force", &path.to_string_lossy()]).await?;
        } else {
            let _ = git(&self.root, &["worktree", "prune"]).await;
        }
        if delete_branch {
            git(&self.root, &["branch", "-D", branch]).await?;
        }
        Ok(())
    }
}

/// Diff của worktree so với `base_commit` (gồm cả thay đổi chưa commit của file đã theo dõi):
/// trả về (thống kê, bản vá).
pub async fn diff_since(worktree: &Path, base_commit: &str) -> Result<(String, String)> {
    let stat = git(worktree, &["diff", "--stat", base_commit]).await?;
    let patch = git(worktree, &["diff", base_commit]).await?;
    Ok((stat, patch))
}

/// Commit mọi thay đổi trong worktree. Trả về `None` nếu không có gì đổi.
pub async fn commit_all(worktree: &Path, message: &str) -> Result<Option<String>> {
    git(worktree, &["add", "-A"]).await?;
    if git(worktree, &["status", "--porcelain"]).await?.is_empty() {
        return Ok(None);
    }
    git(worktree, &["-c", "user.name=agent-studio", "-c", "user.email=agent-studio@localhost", "commit", "-m", message]).await?;
    Ok(Some(git(worktree, &["rev-parse", "--short", "HEAD"]).await?))
}

/// Dạng "1 file changed, 17 insertions(+), 2 deletions(-)" của commit cuối.
pub async fn last_commit_stat(worktree: &Path) -> Result<String> {
    git(worktree, &["show", "--shortstat", "--format=", "HEAD"]).await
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
        assert!(commit_all(&wt, "rỗng").await.unwrap().is_none());
        std::fs::write(wt.join("report.md"), "# AI trending\n").unwrap();
        let sha = commit_all(&wt, "thêm báo cáo").await.unwrap();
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
        commit_all(&task.path, "thêm b").await.unwrap();
        let (stat, patch) = diff_since(&task.path, &task.base_commit).await.unwrap();
        assert!(stat.contains("b.txt") && patch.contains("+hai"));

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
        commit_all(&task.path, "agent sửa a").await.unwrap();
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
}
