//! Team mẫu đọc từ `teams/<slug>.toml`: đội agent dùng chung, gắn vào nhiều project.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::common::{default_rounds, valid_slug};

/// Loại team: `code` làm việc trên repo của project; `report` ghi vào thư mục riêng do app quản lý.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamKind {
    Code,
    Report,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamTemplate {
    /// Lấy từ tên file, không đọc trong TOML.
    #[serde(skip_deserializing, default)]
    pub slug: String,
    pub name: String,
    /// Agent nhận yêu cầu của người dùng và điều phối các agent khác.
    pub lead: String,
    #[serde(default)]
    pub members: Vec<String>,
    pub kind: TeamKind,
    #[serde(default = "default_rounds")]
    pub max_review_rounds: u32,
}

/// Bản đọc thô: `kind` để Option/String để báo lỗi rõ hơn lỗi mặc định của serde.
#[derive(Deserialize)]
struct Raw {
    name: String,
    lead: String,
    #[serde(default)]
    members: Vec<String>,
    kind: Option<String>,
    #[serde(default = "default_rounds")]
    max_review_rounds: u32,
}

impl TeamTemplate {
    pub fn parse(slug: &str, source: &str) -> Result<Self> {
        if !valid_slug(slug) {
            bail!("tên file team chỉ gồm chữ, số, '-' và '_': {slug:?}");
        }
        let raw: Raw = toml::from_str(source).context("TOML không hợp lệ")?;
        let kind = match raw.kind.as_deref() {
            None => bail!("teams/{slug}.toml thiếu kind = \"code\" hoặc \"report\""),
            Some("code") => TeamKind::Code,
            Some("report") => TeamKind::Report,
            Some(other) => bail!("kind chỉ nhận \"code\" hoặc \"report\", không nhận {other:?}"),
        };
        if raw.name.trim().is_empty() {
            bail!("name của team không được rỗng");
        }
        if raw.lead.trim().is_empty() {
            bail!("lead của team không được rỗng");
        }
        if raw.members.iter().any(|m| m == &raw.lead) {
            bail!("members không được chứa lead '{}'", raw.lead);
        }
        for (i, m) in raw.members.iter().enumerate() {
            if raw.members[..i].contains(m) {
                bail!("members có agent trùng: '{m}'");
            }
        }
        if raw.max_review_rounds < 1 {
            bail!("max_review_rounds phải từ 1 trở lên");
        }
        Ok(Self {
            slug: slug.to_string(),
            name: raw.name,
            lead: raw.lead,
            members: raw.members,
            kind,
            max_review_rounds: raw.max_review_rounds,
        })
    }

    /// Nội dung file `teams/<slug>.toml` do crate `toml` sinh, kèm dòng chú thích đầu file.
    /// Đọc lại bằng `parse` và so sánh để chắc file ghi ra đúng như đã nhập.
    pub fn render(&self) -> Result<String> {
        #[derive(Serialize)]
        struct Out<'a> {
            name: &'a str,
            lead: &'a str,
            members: &'a [String],
            kind: TeamKind,
            max_review_rounds: u32,
        }
        let body = toml::to_string(&Out {
            name: &self.name,
            lead: &self.lead,
            members: &self.members,
            kind: self.kind,
            max_review_rounds: self.max_review_rounds,
        })
        .context("không tạo được TOML của team")?;
        let text = format!("# Team do KOOLA_Studio tạo hoặc sửa trong app (tab Team). Có thể sửa tay file này.\n{body}");
        let back = Self::parse(&self.slug, &text).context("file team vừa tạo không đọc lại được")?;
        let same = back.name == self.name
            && back.lead == self.lead
            && back.members == self.members
            && back.kind == self.kind
            && back.max_review_rounds == self.max_review_rounds;
        if !same {
            bail!("file team '{}' đọc lại không khớp nội dung đã nhập", self.slug);
        }
        Ok(text)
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
        let mut out = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "toml") {
                let slug = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
                let text = std::fs::read_to_string(&path).with_context(|| format!("đọc {}", path.display()))?;
                out.push(Self::parse(&slug, &text).with_context(|| format!("phân tích {}", path.display()))?);
            }
        }
        out.sort_by(|a, b| a.slug.cmp(&b.slug));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "name = \"Coding\"\nlead = \"tech-lead\"\nmembers = [\"coder\", \"tester\"]\nkind = \"code\"\n";

    #[test]
    fn parses_template() {
        let t = TeamTemplate::parse("coding", OK).unwrap();
        assert_eq!(t.slug, "coding");
        assert_eq!(t.kind, TeamKind::Code);
        assert_eq!(t.max_review_rounds, 3);
        assert_eq!(t.agents(), vec!["tech-lead", "coder", "tester"]);
        assert!(t.has("tester") && !t.has("reviewer"));
        let r = TeamTemplate::parse("rp", "name = \"R\"\nlead = \"a\"\nkind = \"report\"").unwrap();
        assert_eq!(r.kind, TeamKind::Report);
        assert!(r.members.is_empty());
    }

    #[test]
    fn render_round_trips() {
        let t = TeamTemplate::parse("coding", OK).unwrap();
        let text = t.render().unwrap();
        assert!(text.starts_with("# Team do KOOLA_Studio"), "{text}");
        let back = TeamTemplate::parse("coding", &text).unwrap();
        assert_eq!((back.name.as_str(), back.lead.as_str(), back.kind, back.max_review_rounds), ("Coding", "tech-lead", TeamKind::Code, 3));
        assert_eq!(back.members, vec!["coder", "tester"]);
        let tricky = TeamTemplate { name: "Tên \"lạ\" # 1\nhai".into(), members: vec![], ..t };
        let back = TeamTemplate::parse("coding", &tricky.render().unwrap()).unwrap();
        assert_eq!(back.name, tricky.name);
    }

    #[test]
    fn rejects_bad_templates() {
        let err = TeamTemplate::parse("x", "name = \"R\"\nlead = \"a\"").unwrap_err();
        assert!(format!("{err:#}").contains("teams/x.toml thiếu kind"), "{err:#}");
        let bad = |extra: &str| TeamTemplate::parse("x", &format!("name = \"R\"\nlead = \"a\"\n{extra}"));
        assert!(bad("kind = \"coding\"").is_err());
        assert!(TeamTemplate::parse("x", "name = \"R\"\nlead = \"  \"\nkind = \"code\"").is_err());
        assert!(TeamTemplate::parse("x", "name = \"\"\nlead = \"a\"\nkind = \"code\"").is_err());
        assert!(bad("kind = \"code\"\nmembers = [\"b\", \"b\"]").is_err());
        assert!(bad("kind = \"code\"\nmembers = [\"a\"]").is_err());
        assert!(bad("kind = \"code\"\nmax_review_rounds = 0").is_err());
        assert!(TeamTemplate::parse("bad slug", OK).is_err());
        assert!(TeamTemplate::parse("", OK).is_err());
    }

    #[test]
    fn load_dir_sorted_and_missing_ok() {
        let dir = std::env::temp_dir().join(format!("studio-tpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(TeamTemplate::load_dir(&dir).unwrap().is_empty());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.toml"), OK).unwrap();
        std::fs::write(dir.join("a.toml"), OK).unwrap();
        std::fs::write(dir.join("ghi-chu.txt"), "bỏ qua").unwrap();
        let slugs: Vec<_> = TeamTemplate::load_dir(&dir).unwrap().into_iter().map(|t| t.slug).collect();
        assert_eq!(slugs, vec!["a", "b"]);
        std::fs::write(dir.join("c.toml"), "name = \"x\"").unwrap();
        let err = format!("{:#}", TeamTemplate::load_dir(&dir).unwrap_err());
        assert!(err.contains("c.toml"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
