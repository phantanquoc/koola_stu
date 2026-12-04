//! Định nghĩa team đọc từ `teams/<slug>.toml`.
//!
//! Team coding trỏ tới một repo git có sẵn của người dùng: mỗi việc làm trên một nhánh và
//! worktree riêng tách từ `base_branch`, và chỉ người dùng mới merge về nhánh gốc.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamDef {
    /// Lấy từ tên file, không đọc trong TOML.
    #[serde(skip_deserializing, default)]
    pub slug: String,
    pub name: String,
    /// Agent nhận yêu cầu của người dùng và điều phối các agent khác.
    pub lead: String,
    #[serde(default)]
    pub members: Vec<String>,
    /// Repo git có sẵn. Tương đối thì tính từ thư mục cha của `teams/`.
    /// Bỏ trống: studio tự tạo repo trong thư mục work.
    #[serde(default)]
    pub repo: Option<PathBuf>,
    #[serde(default = "default_base_branch")]
    pub base_branch: String,
    /// Lệnh chạy test, đưa vào bối cảnh của mọi agent trong team.
    #[serde(default)]
    pub test_command: Option<String>,
    #[serde(default = "default_rounds")]
    pub max_review_rounds: u32,
    /// Lệnh chạy một lần trong worktree mới của mỗi việc, trước khi agent làm, ví dụ `npm ci`.
    /// Worktree mới chỉ có file trong git, nên thiếu thư viện đã cài.
    #[serde(default)]
    pub setup_command: Option<String>,
    /// File hoặc thư mục không nằm trong git (ví dụ `.env`) chép từ repo chính sang worktree của
    /// mỗi việc. Đường dẫn tương đối từ gốc repo. Không bao giờ được commit lên nhánh việc.
    #[serde(default)]
    pub copy_files: Vec<String>,
}

fn default_base_branch() -> String {
    "main".into()
}

fn default_rounds() -> u32 {
    3
}

/// Đường dẫn tương đối, không rỗng, chỉ gồm tên thường (không `..`, không gốc ổ đĩa).
/// Từ chối cả `:` để `C:x` hay luồng phụ NTFS không lọt qua khi chạy trên Unix.
fn is_inside_relative(p: &str) -> bool {
    use std::path::Component;
    let path = Path::new(p);
    !p.is_empty()
        && !p.starts_with(['/', '\\'])
        && !p.contains(':')
        && path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        && path.components().any(|c| matches!(c, Component::Normal(_)))
}

impl TeamDef {
    pub fn parse(slug: &str, source: &str, base_dir: &Path) -> Result<Self> {
        let mut def: TeamDef = toml::from_str(source).context("TOML không hợp lệ")?;
        if slug.is_empty() || !slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!("tên file team chỉ gồm chữ, số, '-' và '_': {slug:?}");
        }
        def.slug = slug.to_string();
        if let Some(repo) = &def.repo {
            if repo.as_os_str().is_empty() {
                def.repo = None;
            } else if repo.is_relative() {
                def.repo = Some(base_dir.join(repo));
            }
        }
        if def.setup_command.as_deref().is_some_and(|c| c.trim().is_empty()) {
            def.setup_command = None;
        }
        for f in &mut def.copy_files {
            let trimmed = f.trim().trim_end_matches(['/', '\\']).to_string();
            if !is_inside_relative(&trimmed) {
                bail!("copy_files chỉ nhận đường dẫn tương đối nằm trong repo, không có '..': {f:?}");
            }
            *f = trimmed;
        }
        Ok(def)
    }

    /// Mọi agent của team, lead đứng đầu.
    pub fn agents(&self) -> Vec<&str> {
        let mut out = vec![self.lead.as_str()];
        out.extend(self.members.iter().map(String::as_str).filter(|m| *m != self.lead));
        out
    }

    pub fn has(&self, agent: &str) -> bool {
        self.agents().contains(&agent)
    }

    /// Đọc mọi `*.toml` trong thư mục, sắp theo slug. Thư mục không tồn tại thì trả rỗng.
    pub fn load_dir(dir: &Path) -> Result<Vec<Self>> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(Vec::new());
        };
        let base = dir.parent().unwrap_or(dir);
        let mut out = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "toml") {
                let slug = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
                let text = std::fs::read_to_string(&path).with_context(|| format!("đọc {}", path.display()))?;
                out.push(Self::parse(&slug, &text, base).with_context(|| format!("phân tích {}", path.display()))?);
            }
        }
        out.sort_by(|a, b| a.slug.cmp(&b.slug));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_team_and_resolves_relative_repo() {
        let src = r#"
            name = "Coding"
            lead = "tech-lead"
            members = ["coder", "tester", "tech-lead"]
            repo = "samples/todo"
            test_command = "npm test"
        "#;
        let t = TeamDef::parse("coding", src, Path::new("/root")).unwrap();
        assert_eq!(t.repo.as_deref(), Some(Path::new("/root/samples/todo")));
        assert_eq!(t.base_branch, "main");
        assert_eq!(t.max_review_rounds, 3);
        assert_eq!(t.agents(), vec!["tech-lead", "coder", "tester"]);
        assert!(t.has("tester") && !t.has("reviewer"));
    }

    #[test]
    fn setup_and_copy_files() {
        let base = "name = \"C\"\nlead = \"a\"\n";
        let t = TeamDef::parse("c", &format!("{base}setup_command = \"npm ci\"\ncopy_files = [\".env\", \"config/local/\"]"), Path::new("."))
            .unwrap();
        assert_eq!(t.setup_command.as_deref(), Some("npm ci"));
        assert_eq!(t.copy_files, vec![".env", "config/local"]);
        let t = TeamDef::parse("c", &format!("{base}setup_command = \"  \""), Path::new(".")).unwrap();
        assert!(t.setup_command.is_none() && t.copy_files.is_empty());
        for bad in ["../.env", "a/../../b", "/etc/passwd", "C:/x", "\\\\server\\x", ""] {
            let src = format!("{base}copy_files = [{bad:?}]");
            assert!(TeamDef::parse("c", &src, Path::new(".")).is_err(), "phải từ chối {bad:?}");
        }
    }

    #[test]
    fn empty_repo_means_studio_managed() {
        let t = TeamDef::parse("demo", "name = \"Demo\"\nlead = \"a\"\nrepo = \"\"", Path::new(".")).unwrap();
        assert!(t.repo.is_none());
    }
}
