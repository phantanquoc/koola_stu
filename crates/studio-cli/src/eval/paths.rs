//! Kiểm độ dài đường dẫn của worktree agent TRƯỚC khi tốn tiền (chỉ áp dụng trên Windows).
//!
//! Engine tạo worktree ở `<work_dir>/.tasks/<project>/<tên việc>` (`studio-engine/src/workspaces.rs` `tasks_dir`, gọi
//! `studio_workspace::TeamRepo::create_task` ở `studio-workspace/src/lib.rs`), với `work_dir = <gốc làm việc>\<WORK_DIR_NAME>`
//! (`attempt.rs::setup_layout`) và project là `PROJECT_SLUG`. Tên việc do lead đặt, tối đa 60 ký tự
//! (`studio_workspace::valid_task_name`), nên ta tính theo trường hợp xấu nhất. Kiểm này bắt lỗi `Filename too long` mà
//! pilot gặp (checkout worktree thất bại giữa lúc tự duyệt kế hoạch) ở mức $0, thay vì sau khi lead đã tiêu tiền.
//!
//! Giới hạn cổ điển của Windows: file ≤ 259 ký tự, thư mục sâu nhất ≤ 247. Ta vẫn áp dù clone bật `core.longpaths`,
//! vì công cụ khác (Git Bash, npm, script node) có thể không hỗ trợ đường dẫn dài.

use std::path::Path;

use anyhow::{Context, Result};

use super::task::Task;
use super::util;

/// Phần đường dẫn engine thêm giữa gốc làm việc và tên việc, kèm `\` cuối: `\<WORK_DIR_NAME>\.tasks\<project>\`.
/// Phản chiếu `attempt.rs` (`WORK_DIR_NAME`, `PROJECT_SLUG`) và `workspaces.rs::tasks_dir` (`.tasks/<project>`).
pub fn engine_layout_len(project_slug: &str) -> usize {
    // `\` + WORK_DIR_NAME + `\.tasks\` + project + `\`
    1 + super::attempt::WORK_DIR_NAME.chars().count() + "\\.tasks\\".chars().count() + project_slug.chars().count() + 1
}

/// Độ dài tối đa của tên việc: `studio_workspace::valid_task_name` (`studio-workspace/src/lib.rs`) chặn ở 60.
pub const MAX_TASK_SLUG: usize = 60;
/// Giới hạn cổ điển của Windows (MAX_PATH 260 gồm ký tự NUL): đường dẫn file; `CreateDirectory` chỉ nhận 248 gồm NUL.
pub const MAX_FILE_PATH: usize = 259;
pub const MAX_DIR_PATH: usize = 247;

/// Độ dài (ký tự) của thư mục worktree dài nhất có thể, kèm dấu `\` cuối: `<gốc>\w\.tasks\<project>\<60 ký tự>\`.
pub fn worktree_prefix_len(work_root: &Path, project_slug: &str) -> usize {
    utf16_len(&work_root.to_string_lossy()) + engine_layout_len(project_slug) + MAX_TASK_SLUG + 1
}

/// Windows tính theo đơn vị UTF-16.
fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Kết quả kiểm một bài.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathReport {
    /// Đường dẫn file dài nhất (tương đối repo, dấu `/`) và độ dài của nó.
    pub longest_file: String,
    pub longest_file_len: usize,
    /// Thư mục sâu nhất (tương đối repo).
    pub deepest_dir: String,
    pub deepest_dir_len: usize,
    pub prefix_len: usize,
}

impl PathReport {
    /// Độ dài đầy đủ của file dài nhất trong worktree.
    pub fn total_file(&self) -> usize {
        self.prefix_len + self.longest_file_len
    }

    /// Độ dài đầy đủ của thư mục sâu nhất trong worktree (không có `\` cuối).
    pub fn total_dir(&self) -> usize {
        self.prefix_len + self.deepest_dir_len
    }

    pub fn ok(&self) -> bool {
        self.total_file() <= MAX_FILE_PATH && self.total_dir() <= MAX_DIR_PATH
    }

    /// Thông báo lỗi cho một bài không đạt.
    pub fn failure(&self, task: &str) -> String {
        let mut parts = Vec::new();
        if self.total_file() > MAX_FILE_PATH {
            parts.push(format!(
                "file dài nhất `{}` ({} ký tự) + tiền tố worktree {} = {} > giới hạn {MAX_FILE_PATH}",
                self.longest_file,
                self.longest_file_len,
                self.prefix_len,
                self.total_file()
            ));
        }
        if self.total_dir() > MAX_DIR_PATH {
            parts.push(format!(
                "thư mục sâu nhất `{}` ({} ký tự) + tiền tố worktree {} = {} > giới hạn {MAX_DIR_PATH}",
                self.deepest_dir,
                self.deepest_dir_len,
                self.prefix_len,
                self.total_dir()
            ));
        }
        format!("bài '{task}': đường dẫn quá dài cho Windows, git worktree sẽ lỗi `Filename too long`: {}", parts.join("; "))
    }
}

/// Tính từ danh sách đường dẫn tương đối (dấu `/`) trong cây của commit và test ẩn.
pub fn evaluate<'a>(paths: impl IntoIterator<Item = &'a str>, prefix_len: usize) -> PathReport {
    let mut r = PathReport { longest_file: String::new(), longest_file_len: 0, deepest_dir: String::new(), deepest_dir_len: 0, prefix_len };
    for p in paths {
        let len = utf16_len(p);
        if len > r.longest_file_len {
            r.longest_file_len = len;
            r.longest_file = p.to_string();
        }
        if let Some((dir, _)) = p.rsplit_once('/') {
            let dl = utf16_len(dir);
            if dl > r.deepest_dir_len {
                r.deepest_dir_len = dl;
                r.deepest_dir = dir.to_string();
            }
        }
    }
    r
}

/// Mọi đường dẫn của bài: cây của `commit` trong repo nguồn (chỉ đọc, `git ls-tree`) cộng file test ẩn (chép đè vào gốc repo).
async fn task_paths(task: &Task) -> Result<Vec<String>> {
    let src = task.repo_abs()?;
    let sha = util::resolve_commit(&src, &task.commit).await?;
    let out = util::git(&src, &["ls-tree", "-r", "--name-only", "-z", &sha]).await.with_context(|| format!("liệt kê cây của {sha}"))?;
    let mut paths: Vec<String> = out.split('\0').filter(|l| !l.is_empty()).map(String::from).collect();
    paths.extend(task.hidden_files());
    Ok(paths)
}

/// Kiểm một bài với gốc làm việc `work_root`. `Ok(None)` ngoài Windows (không áp giới hạn).
pub async fn check_task(task: &Task, work_root: &Path, project_slug: &str) -> Result<Option<PathReport>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    let paths = task_paths(task).await?;
    Ok(Some(evaluate(paths.iter().map(String::as_str), worktree_prefix_len(work_root, project_slug))))
}

/// Kiểm trước khi chạy cho mọi (bài, arm, lần 1) được chọn; thất bại thì báo từng bài rồi dừng, chưa tốn đồng nào.
/// Độ dài gốc làm việc không phụ thuộc khoá (mã luôn 8 ký tự) nên lượt chạy lại (lần ≥ 2) cũng cùng độ dài.
pub async fn preflight(tasks: &[Task], round: &str, arms: &[String]) -> Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    let mut failures = Vec::new();
    for task in tasks {
        // Cùng một cây repo cho mọi arm; tính theo gốc dài nhất trong các khoá (thực tế bằng nhau).
        let mut worst: Option<PathReport> = None;
        for arm in arms {
            let root = util::work_root(round, &task.id, arm, 1);
            if let Some(r) = check_task(task, &root, super::attempt::PROJECT_SLUG).await?
                && worst.as_ref().is_none_or(|w| r.total_file() > w.total_file())
            {
                worst = Some(r);
            }
        }
        if let Some(r) = worst.filter(|r| !r.ok()) {
            failures.push(r.failure(&task.id));
        }
    }
    if !failures.is_empty() {
        anyhow::bail!("{}\nKhông lượt nào được chạy (chưa tốn tiền). Rút ngắn TEMP/TMP hoặc chọn bài khác.", failures.join("\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_engine() {
        // `\w\.tasks\e\` = 12 ký tự.
        assert_eq!(engine_layout_len("e"), r"\w\.tasks\e\".len());
        assert_eq!(super::super::attempt::WORK_DIR_NAME, "w");
        assert_eq!(MAX_TASK_SLUG, 60);
        let n = "x".repeat(60);
        assert!(studio_workspace::valid_task_name(&n) && !studio_workspace::valid_task_name(&format!("{n}x")));
    }

    #[test]
    fn evaluate_finds_longest_and_judges() {
        let r = evaluate(["a.txt", "src/b/c.txt", "src/b/cc/d.txt"], 100);
        assert_eq!((r.longest_file.as_str(), r.longest_file_len), ("src/b/cc/d.txt", 14));
        assert_eq!((r.deepest_dir.as_str(), r.deepest_dir_len), ("src/b/cc", 8));
        assert_eq!(r.total_file(), 114);
        assert!(r.ok());
        // Đúng giới hạn thì đạt, hơn 1 thì hỏng.
        let edge = evaluate(["x".repeat(MAX_FILE_PATH - 100).as_str()], 100);
        assert!(edge.ok());
        assert!(!evaluate(["x".repeat(MAX_FILE_PATH - 100 + 1).as_str()], 100).ok());
        // Thư mục chặt hơn file.
        let dir = format!("{}/f", "d".repeat(MAX_DIR_PATH - 100 + 1));
        let r = evaluate([dir.as_str()], 100);
        assert!(r.total_file() <= MAX_FILE_PATH && !r.ok());
        let msg = r.failure("bai-x");
        assert!(msg.contains("bài 'bai-x'") && msg.contains("thư mục sâu nhất") && msg.contains("> giới hạn 247"), "{msg}");
    }

    async fn make_repo(rel: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("eval-paths-{}", uuid::Uuid::new_v4()));
        let repo = base.join("r");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [vec!["init", "-q", "-b", "main"], vec!["config", "user.name", "t"], vec!["config", "user.email", "t@t"], vec!["config", "core.longpaths", "true"]] {
            util::git(&repo, &args).await.unwrap();
        }
        // Dựng file bằng `git update-index --cacheinfo` để không phụ thuộc giới hạn đường dẫn của hệ tệp.
        let blob = {
            let f = base.join("blob.txt");
            std::fs::write(&f, "x").unwrap();
            util::git(&repo, &["hash-object", "-w", &f.to_string_lossy()]).await.unwrap().trim().to_string()
        };
        util::git(&repo, &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},{rel}")]).await.unwrap();
        util::git(&repo, &["commit", "-q", "-m", "x"]).await.unwrap();
        (base, repo)
    }

    fn task_for(base: &Path, repo: &Path) -> Task {
        let hidden = base.join("t").join("hidden");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::write(hidden.join("h.test.js"), "x").unwrap();
        let toml = format!(
            "title='t'\nrepo='{}'\ncommit='HEAD'\nprompt='p'\ntest_command='t'\ngrade_command='g'\n",
            repo.to_string_lossy().replace('\\', "/")
        );
        Task::parse("bai-x", &base.join("t"), &toml).unwrap()
    }

    #[tokio::test]
    async fn preflight_rejects_long_repo_and_accepts_short_one() {
        let root = util::work_root("r", "bai-x", "a", 1);
        let long = format!("{}/f.txt", ["thu-muc-rat-dai-de-vuot-gioi-han"; 7].join("/"));
        let (base, repo) = make_repo(&long).await;
        let task = task_for(&base, &repo);
        let report = if cfg!(windows) { check_task(&task, &root, super::super::attempt::PROJECT_SLUG).await.unwrap().unwrap() } else { assert!(check_task(&task, &root, super::super::attempt::PROJECT_SLUG).await.unwrap().is_none()); return };
        assert!(!report.ok(), "{report:?}");
        assert_eq!(report.longest_file, long);
        let msg = report.failure(&task.id);
        assert!(msg.contains("Filename too long") && msg.contains(&long) && msg.contains(&report.prefix_len.to_string()), "{msg}");
        util::force_remove_dir(&base).unwrap();

        let (base, repo) = make_repo("src/ngan.txt").await;
        let task = task_for(&base, &repo);
        let report = check_task(&task, &root, super::super::attempt::PROJECT_SLUG).await.unwrap().unwrap();
        assert!(report.ok(), "{report:?}");
        assert_eq!(report.longest_file, "src/ngan.txt");
        assert_eq!(report.prefix_len, worktree_prefix_len(&root, super::super::attempt::PROJECT_SLUG));
        util::force_remove_dir(&base).unwrap();
    }

    #[test]
    fn realistic_prefix_is_bounded() {
        let root = util::work_root("pilot-20261207", "erp-eb02-timesheet-summary", "guidance", 1);
        let n = worktree_prefix_len(&root, super::super::attempt::PROJECT_SLUG);
        println!("tiền tố worktree dự đoán: {n} ký tự ({})", root.display());
        // TEMP thường < 60 ký tự: tiền tố phải chừa ít nhất 130 ký tự cho đường dẫn trong repo.
        if utf16_len(&std::env::temp_dir().to_string_lossy()) <= 60 {
            assert!(MAX_FILE_PATH - n >= 130, "{n}");
        }
    }
}
