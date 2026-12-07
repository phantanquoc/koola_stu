//! Các "nhánh thử nghiệm" (arm) của bộ đánh giá: `evals/arms.toml`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::task::valid_id;

fn yes() -> bool {
    true
}

fn coding() -> String {
    "coding".into()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArm {
    #[serde(default)]
    description: String,
    /// Nạp CLAUDE.md/AGENTS.md của repo vào prompt agent.
    #[serde(default = "yes")]
    trust_repo_guidance: bool,
    /// Nạp `evals/lessons/<repo_key>.lessons.md` làm bài học đã duyệt của project.
    #[serde(default = "yes")]
    lessons: bool,
    #[serde(default = "coding")]
    team: String,
    agents_overlay: Option<PathBuf>,
    mcp_toml: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    arms: BTreeMap<String, RawArm>,
}

#[derive(Debug, Clone)]
pub struct Arm {
    pub name: String,
    pub description: String,
    pub trust_repo_guidance: bool,
    pub lessons: bool,
    pub team: String,
    /// Thư mục file agent `.md` chép đè lên thư mục agent của người dùng (đã đổi thành tuyệt đối theo thư mục của arms.toml).
    pub agents_overlay: Option<PathBuf>,
    /// File `mcp.toml` dùng chung cho lượt thử; không khai thì không có MCP dùng chung.
    pub mcp_toml: Option<PathBuf>,
}

/// Phân tích nội dung `arms.toml`; đường dẫn tương đối tính từ `base_dir` (thư mục chứa arms.toml).
pub fn parse(source: &str, base_dir: &Path) -> Result<Vec<Arm>> {
    let raw: RawFile = toml::from_str(source).context("arms.toml không hợp lệ")?;
    if raw.arms.is_empty() {
        bail!("arms.toml chưa khai [arms.<tên>] nào");
    }
    let abs = |p: PathBuf| if p.is_absolute() { p } else { base_dir.join(p) };
    raw.arms
        .into_iter()
        .map(|(name, a)| {
            if !valid_id(&name) {
                bail!("tên arm '{name}' không hợp lệ: chỉ gồm chữ thường, số và '-'");
            }
            if a.team.trim().is_empty() {
                bail!("arm '{name}': team không được rỗng");
            }
            Ok(Arm {
                name,
                description: a.description,
                trust_repo_guidance: a.trust_repo_guidance,
                lessons: a.lessons,
                team: a.team,
                agents_overlay: a.agents_overlay.map(abs),
                mcp_toml: a.mcp_toml.map(abs),
            })
        })
        .collect()
}

pub fn load(file: &Path) -> Result<Vec<Arm>> {
    let source = std::fs::read_to_string(file).with_context(|| format!("đọc {}", file.display()))?;
    let base = file.parent().map(Path::to_path_buf).unwrap_or_default();
    parse(&source, &base).with_context(|| format!("phân tích {}", file.display()))
}

/// Kiểm các đường dẫn arm trỏ tới có thật.
pub fn check_paths(arm: &Arm) -> Result<()> {
    if let Some(d) = &arm.agents_overlay
        && !d.is_dir()
    {
        bail!("arm '{}': agents_overlay không phải thư mục: {}", arm.name, d.display());
    }
    if let Some(f) = &arm.mcp_toml
        && !f.is_file()
    {
        bail!("arm '{}': mcp_toml không tồn tại: {}", arm.name, f.display());
    }
    Ok(())
}

/// Chọn arm theo `--arm` (rỗng = tất cả); tên lạ là lỗi.
pub fn select(all: Vec<Arm>, names: &[String]) -> Result<Vec<Arm>> {
    if names.is_empty() {
        return Ok(all);
    }
    for n in names {
        if !all.iter().any(|a| &a.name == n) {
            bail!("không có arm '{n}' (có: {})", all.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "));
        }
    }
    Ok(all.into_iter().filter(|a| names.contains(&a.name)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
[arms.baseline]
description = "trần"
trust_repo_guidance = false
lessons = false
[arms.guidance]
trust_repo_guidance = true
lessons = true
team = "coding"
agents_overlay = "overlays/sonnet"
mcp_toml = "mcp.toml"
"#;

    #[test]
    fn parses_arms_and_resolves_paths() {
        let arms = parse(SRC, Path::new("evals")).unwrap();
        assert_eq!(arms.len(), 2);
        let b = arms.iter().find(|a| a.name == "baseline").unwrap();
        assert!(!b.trust_repo_guidance && !b.lessons);
        assert_eq!(b.team, "coding");
        assert!(b.agents_overlay.is_none() && b.mcp_toml.is_none());
        let g = arms.iter().find(|a| a.name == "guidance").unwrap();
        assert_eq!(g.agents_overlay.as_deref(), Some(Path::new("evals").join("overlays/sonnet").as_path()));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse("", Path::new(".")).is_err(), "không có arm");
        assert!(parse("[arms.Bad_Name]\n", Path::new(".")).is_err());
        assert!(parse("[arms.a]\nunknown = 1\n", Path::new(".")).is_err());
        assert!(parse("[arms.a]\nteam = \" \"\n", Path::new(".")).is_err());
    }

    #[test]
    fn defaults_follow_the_app() {
        let arms = parse("[arms.a]\n", Path::new(".")).unwrap();
        assert!(arms[0].trust_repo_guidance && arms[0].lessons);
    }

    #[test]
    fn select_by_name() {
        let arms = parse(SRC, Path::new(".")).unwrap();
        assert_eq!(select(arms.clone(), &["guidance".into()]).unwrap().len(), 1);
        assert_eq!(select(arms.clone(), &[]).unwrap().len(), 2);
        assert!(select(arms, &["zzz".into()]).is_err());
    }
}
