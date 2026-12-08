//! Bài đánh giá: `evals/tasks/<id>/task.toml` kèm test ẩn trong `hidden/`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::util::list_files;

pub const DEFAULT_GRADE_TIMEOUT_SECS: u64 = 600;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    title: Option<String>,
    repo: Option<String>,
    repo_key: Option<String>,
    commit: Option<String>,
    base_branch: Option<String>,
    prompt: Option<String>,
    test_command: Option<String>,
    setup_command: Option<String>,
    #[serde(default)]
    copy_files: Vec<String>,
    grade_command: Option<String>,
    grade_timeout_secs: Option<u64>,
    #[serde(default)]
    forbid: Vec<String>,
    #[serde(default)]
    out_of_scope: Vec<String>,
    solution: Option<String>,
    solution_patch: Option<String>,
    difficulty: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Task {
    /// Tên thư mục của bài.
    pub id: String,
    pub dir: PathBuf,
    pub title: String,
    /// Đường dẫn repo nguồn như khai báo (tương đối thì tính từ thư mục chạy CLI).
    pub repo: PathBuf,
    pub repo_key: String,
    pub commit: String,
    pub base_branch: String,
    pub prompt: String,
    pub test_command: String,
    pub setup_command: Option<String>,
    pub copy_files: Vec<String>,
    pub grade_command: String,
    pub grade_timeout_secs: u64,
    pub forbid: Vec<String>,
    /// Glob (cùng cú pháp `forbid`) cho file ngoài phạm vi: chỉ ghi nhận vào kết quả/báo cáo, KHÔNG đổi `outcome`.
    pub out_of_scope: Vec<String>,
    pub solution: Option<String>,
    pub solution_patch: Option<String>,
    pub difficulty: Option<String>,
    pub tags: Vec<String>,
}

/// Mã bài chỉ gồm `[a-z0-9-]+`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn required(v: Option<String>, name: &str) -> Result<String> {
    match v {
        Some(s) if !s.trim().is_empty() => Ok(s),
        _ => bail!("thiếu hoặc rỗng trường `{name}`"),
    }
}

impl Task {
    /// Phân tích và kiểm `task.toml` (không đọc đĩa). `id` là tên thư mục của bài.
    pub fn parse(id: &str, dir: &Path, source: &str) -> Result<Self> {
        if !valid_id(id) {
            bail!("mã bài '{id}' không hợp lệ: chỉ gồm chữ thường, số và '-'");
        }
        let raw: Raw = toml::from_str(source).context("task.toml không hợp lệ")?;
        let repo = PathBuf::from(required(raw.repo, "repo")?);
        let repo_key = match raw.repo_key.filter(|k| !k.trim().is_empty()) {
            Some(k) => k,
            None => repo.file_name().map(|n| n.to_string_lossy().to_lowercase()).context("không suy ra được repo_key từ `repo`")?,
        };
        if !valid_id(&repo_key) {
            bail!("repo_key '{repo_key}' không hợp lệ: chỉ gồm chữ thường, số và '-'");
        }
        if raw.solution.is_some() && raw.solution_patch.is_some() {
            bail!("chỉ khai một trong `solution` hoặc `solution_patch`");
        }
        if let Some(d) = &raw.difficulty
            && !matches!(d.as_str(), "easy" | "medium" | "hard")
        {
            bail!("difficulty chỉ nhận easy, medium hoặc hard, không nhận '{d}'");
        }
        if raw.grade_timeout_secs == Some(0) {
            bail!("grade_timeout_secs phải lớn hơn 0");
        }
        Ok(Task {
            id: id.to_string(),
            dir: dir.to_path_buf(),
            title: required(raw.title, "title")?,
            repo,
            repo_key,
            commit: required(raw.commit, "commit")?,
            base_branch: raw.base_branch.filter(|b| !b.trim().is_empty()).unwrap_or_else(|| "main".into()),
            prompt: required(raw.prompt, "prompt")?,
            test_command: required(raw.test_command, "test_command")?,
            setup_command: raw.setup_command.filter(|c| !c.trim().is_empty()),
            copy_files: raw.copy_files,
            grade_command: required(raw.grade_command, "grade_command")?,
            grade_timeout_secs: raw.grade_timeout_secs.unwrap_or(DEFAULT_GRADE_TIMEOUT_SECS),
            forbid: raw.forbid,
            out_of_scope: raw.out_of_scope,
            solution: raw.solution.filter(|s| !s.trim().is_empty()),
            solution_patch: raw.solution_patch.filter(|s| !s.trim().is_empty()),
            difficulty: raw.difficulty,
            tags: raw.tags,
        })
    }

    /// Đọc `<dir>/task.toml` và kiểm thư mục `hidden/` không rỗng.
    pub fn load(dir: &Path) -> Result<Self> {
        let id = dir.file_name().map(|n| n.to_string_lossy().into_owned()).context("thư mục bài không có tên")?;
        let source = std::fs::read_to_string(dir.join("task.toml")).with_context(|| format!("đọc {}", dir.join("task.toml").display()))?;
        let task = Self::parse(&id, dir, &source).with_context(|| format!("bài '{id}'"))?;
        if task.hidden_files().is_empty() {
            bail!("bài '{id}': thư mục hidden/ trống hoặc không tồn tại");
        }
        Ok(task)
    }

    pub fn hidden_dir(&self) -> PathBuf {
        self.dir.join("hidden")
    }

    /// File test ẩn, đường dẫn tương đối trong `hidden/`.
    pub fn hidden_files(&self) -> Vec<String> {
        list_files(&self.hidden_dir())
    }

    /// Repo nguồn dạng tuyệt đối.
    pub fn repo_abs(&self) -> Result<PathBuf> {
        Ok(std::path::absolute(&self.repo)?)
    }

    /// Cảnh báo (không làm hỏng bài): prompt nhắc thẳng đường dẫn file test ẩn.
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        for f in self.hidden_files() {
            let name = f.rsplit('/').next().unwrap_or(&f);
            if self.prompt.contains(&f) || self.prompt.contains(name) {
                out.push(format!("prompt nhắc tới file test ẩn '{f}'"));
            }
        }
        out
    }

    /// Bài khớp bộ lọc `--task`: bằng mã hoặc có thẻ đó.
    pub fn matches(&self, filter: &str) -> bool {
        self.id == filter || self.tags.iter().any(|t| t == filter)
    }
}

/// Đọc mọi bài trong `tasks_dir`, sắp theo mã. Bài lỗi trả `Err` riêng để báo cáo từng bài.
pub fn load_all(tasks_dir: &Path) -> Result<Vec<(String, Result<Task>)>> {
    let entries = std::fs::read_dir(tasks_dir).with_context(|| format!("đọc {}", tasks_dir.display()))?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    Ok(dirs
        .into_iter()
        .map(|d| {
            let id = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let task = Task::load(&d);
            (id, task)
        })
        .collect())
}

/// Lọc theo `--task` (mã hoặc thẻ; rỗng = tất cả). Bộ lọc không khớp bài nào là lỗi.
pub fn select(all: Vec<(String, Result<Task>)>, filters: &[String]) -> Vec<(String, Result<Task>)> {
    if filters.is_empty() {
        return all;
    }
    all.into_iter()
        .filter(|(id, t)| match t {
            Ok(t) => filters.iter().any(|f| t.matches(f)),
            // Bài lỗi chỉ lọt khi gọi đúng mã.
            Err(_) => filters.iter().any(|f| f == id),
        })
        .collect()
}

/// Mọi bộ lọc phải khớp ít nhất một bài (hoặc một mã bài lỗi).
pub fn unmatched_filters(all: &[(String, Result<Task>)], filters: &[String]) -> Vec<String> {
    filters
        .iter()
        .filter(|f| !all.iter().any(|(id, t)| id == *f || t.as_ref().is_ok_and(|t| t.matches(f))))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
title = "Thêm reopen"
repo = "samples/todo-api"
commit = "7d971c1"
prompt = "làm đi"
test_command = "npm test"
grade_command = "node --test x.js"
forbid = ["package.json"]
out_of_scope = ["frontend/**"]
solution_patch = "solution.patch"
difficulty = "easy"
tags = ["smoke"]
"#;

    fn parse(src: &str) -> Result<Task> {
        Task::parse("todo-reopen", Path::new("evals/tasks/todo-reopen"), src)
    }

    #[test]
    fn parses_defaults() {
        let t = parse(GOOD).unwrap();
        assert_eq!(t.repo_key, "todo-api");
        assert_eq!(t.base_branch, "main");
        assert_eq!(t.grade_timeout_secs, 600);
        assert!(t.setup_command.is_none());
        assert_eq!(t.forbid, vec!["package.json".to_string()]);
        assert_eq!(t.out_of_scope, vec!["frontend/**".to_string()]);
        let bare = GOOD.replace("out_of_scope = [\"frontend/**\"]
", "");
        assert!(parse(&bare).unwrap().out_of_scope.is_empty(), "mặc định rỗng");
        assert!(t.matches("smoke") && t.matches("todo-reopen") && !t.matches("hard"));
    }

    #[test]
    fn rejects_missing_required() {
        for field in ["title", "repo", "commit", "prompt", "test_command", "grade_command"] {
            let src: String = GOOD.lines().filter(|l| !l.starts_with(field)).collect::<Vec<_>>().join("\n");
            let err = parse(&src).unwrap_err().to_string();
            assert!(err.contains(field) || err.contains("không hợp lệ"), "{field}: {err}");
        }
    }

    #[test]
    fn rejects_bad_id_and_fields() {
        assert!(Task::parse("Todo_X", Path::new("x"), GOOD).is_err());
        assert!(parse(&format!("{GOOD}\nsolution = \"abc\"")).is_err(), "solution và solution_patch cùng lúc");
        assert!(parse(&GOOD.replace("easy", "trivial")).is_err());
        assert!(parse(&format!("{GOOD}\nbogus = 1")).is_err(), "khoá lạ");
        assert!(parse(&format!("{GOOD}\ngrade_timeout_secs = 0")).is_err());
        assert!(parse(&format!("{GOOD}\nrepo_key = \"Bad Key\"")).is_err());
    }

    #[test]
    fn valid_ids() {
        assert!(valid_id("todo-reopen-2"));
        assert!(!valid_id(""));
        assert!(!valid_id("Todo"));
        assert!(!valid_id("a_b"));
    }

    #[test]
    fn hidden_dir_required_and_prompt_warning() {
        let base = std::env::temp_dir().join(format!("eval-task-{}", uuid::Uuid::new_v4()));
        let dir = base.join("todo-reopen");
        std::fs::create_dir_all(dir.join("hidden")).unwrap();
        std::fs::write(dir.join("task.toml"), GOOD).unwrap();
        assert!(Task::load(&dir).unwrap_err().to_string().contains("hidden"), "hidden rỗng phải lỗi");
        std::fs::create_dir_all(dir.join("hidden/test")).unwrap();
        std::fs::write(dir.join("hidden/test/eval-hidden.test.js"), "x").unwrap();
        let t = Task::load(&dir).unwrap();
        assert!(t.warnings().is_empty());
        std::fs::write(dir.join("task.toml"), GOOD.replace("làm đi", "xem test/eval-hidden.test.js")).unwrap();
        assert_eq!(Task::load(&dir).unwrap().warnings().len(), 1);
        super::super::util::force_remove_dir(&base).unwrap();
    }

    #[test]
    fn select_by_id_or_tag() {
        let t = parse(GOOD).unwrap();
        let all = vec![("todo-reopen".to_string(), Ok(t))];
        assert_eq!(select(all, &["smoke".into()]).len(), 1);
        let t2 = parse(GOOD).unwrap();
        let all = vec![("todo-reopen".to_string(), Ok(t2))];
        assert_eq!(unmatched_filters(&all, &["nope".into(), "smoke".into()]), vec!["nope".to_string()]);
        assert!(select(all, &["nope".into()]).is_empty());
    }
}
