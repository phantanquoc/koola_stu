//! Project đọc từ `projects/<slug>.toml`: repo (có thể không có), cấu hình chạy và các team mẫu được gắn.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::common::{default_autonomy, default_base_branch, is_inside_relative, valid_slug};
use crate::mcp::McpServerDef;
use crate::template::{TeamKind, TeamTemplate};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDef {
    /// Lấy từ tên file, không đọc trong TOML.
    #[serde(skip_deserializing, default)]
    pub slug: String,
    pub name: String,
    /// Repo git có sẵn. Tương đối thì tính từ thư mục cha của `projects/`. Bỏ trống: project không có repo.
    #[serde(default)]
    pub repo: Option<PathBuf>,
    #[serde(default = "default_base_branch")]
    pub base_branch: String,
    /// Lệnh chạy test, đưa vào bối cảnh của mọi agent.
    #[serde(default)]
    pub test_command: Option<String>,
    /// Lệnh chạy một lần trong worktree mới của mỗi việc, ví dụ `npm ci`.
    #[serde(default)]
    pub setup_command: Option<String>,
    /// File hoặc thư mục không nằm trong git (ví dụ `.env`) chép từ repo chính sang worktree. Đường dẫn tương đối từ gốc repo.
    #[serde(default)]
    pub copy_files: Vec<String>,
    /// Nấc tự động: 1 hoặc 2 (nấc 3 chưa bật).
    #[serde(default = "default_autonomy")]
    pub autonomy: u8,
    /// Slug các team mẫu được gắn; phần tử đầu là team mặc định.
    #[serde(default)]
    pub teams: Vec<String>,
    /// Cho phép nạp `CLAUDE.md`/`AGENTS.md` ở gốc repo vào prompt của agent. Thiếu khoá = bật (mọi project cũ do người dùng tự thêm).
    #[serde(default = "default_true")]
    pub trust_repo_guidance: bool,
    /// Tên các server dùng chung (`mcp.toml`) mà project này tắt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_off: Vec<String>,
    /// MCP server ngoài của project, từ `[mcp.<tên>]` (chỉ lưu tên khoá header/env, giá trị nằm trong keyring).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, McpServerDef>,
}

impl ProjectDef {
    pub fn parse(slug: &str, source: &str, base_dir: &Path) -> Result<Self> {
        let mut def: ProjectDef = toml::from_str(source).context("TOML không hợp lệ")?;
        if !valid_slug(slug) {
            bail!("tên file project chỉ gồm chữ, số, '-' và '_': {slug:?}");
        }
        def.slug = slug.to_string();
        if def.name.trim().is_empty() {
            bail!("name của project không được rỗng");
        }
        if let Some(repo) = &def.repo {
            if repo.as_os_str().is_empty() {
                def.repo = None;
            } else if repo.is_relative() {
                def.repo = Some(base_dir.join(repo));
            }
        }
        match def.autonomy {
            1 | 2 => {}
            3 => bail!("autonomy = 3 (tự merge việc rủi ro thấp) chỉ bật được sau khi app qua bộ đánh giá; hiện dùng 1 hoặc 2"),
            n => bail!("autonomy chỉ nhận 1 hoặc 2, không nhận {n}"),
        }
        for command in [&mut def.setup_command, &mut def.test_command] {
            if command.as_deref().is_some_and(|c| c.trim().is_empty()) {
                *command = None;
            }
        }
        for f in &mut def.copy_files {
            let trimmed = f.trim().trim_end_matches(['/', '\\']).to_string();
            if !is_inside_relative(&trimmed) {
                bail!("copy_files chỉ nhận đường dẫn tương đối nằm trong repo, không có '..': {f:?}");
            }
            *f = trimmed;
        }
        for (name, server) in &mut def.mcp {
            server.name = name.clone();
            server.validate().with_context(|| format!("MCP server [mcp.{name}]"))?;
        }
        if def.teams.is_empty() {
            bail!("project phải gắn ít nhất một team");
        }
        for (i, t) in def.teams.iter().enumerate() {
            if !valid_slug(t) {
                bail!("tên team chỉ gồm chữ, số, '-' và '_': {t:?}");
            }
            if def.teams[..i].contains(t) {
                bail!("teams có team trùng: '{t}'");
            }
        }
        Ok(def)
    }

    /// Team mặc định: team đầu tiên trong danh sách.
    pub fn default_team(&self) -> &str {
        &self.teams[0]
    }

    /// Mọi team được gắn phải có file mẫu; team code cần project có repo.
    pub fn check_teams(&self, templates: &[TeamTemplate]) -> Result<()> {
        for t in &self.teams {
            let Some(tpl) = templates.iter().find(|x| &x.slug == t) else {
                bail!("project '{}' dùng team '{t}' nhưng không có teams/{t}.toml", self.slug);
            };
            if tpl.kind == TeamKind::Code && self.repo.is_none() {
                bail!("team code '{t}' cần project có repo; project không có repo chỉ gắn được team báo cáo");
            }
        }
        Ok(())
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

    fn tpl(slug: &str, kind: &str) -> TeamTemplate {
        TeamTemplate::parse(slug, &format!("name = \"T\"\nlead = \"a\"\nkind = \"{kind}\"")).unwrap()
    }

    #[test]
    fn parses_project_and_resolves_relative_repo() {
        let src = "name = \"Todo\"\nrepo = \"samples/todo\"\ntest_command = \"npm test\"\nteams = [\"coding\", \"report\"]\n";
        let p = ProjectDef::parse("todo", src, Path::new("/root")).unwrap();
        assert_eq!(p.repo.as_deref(), Some(Path::new("/root/samples/todo")));
        assert_eq!((p.base_branch.as_str(), p.autonomy), ("main", 1));
        assert_eq!(p.default_team(), "coding");
        let p = ProjectDef::parse("n", "name = \"N\"\nteams = [\"report\"]\nrepo = \"\"", Path::new(".")).unwrap();
        assert!(p.repo.is_none());
        let p = ProjectDef::parse("n", "name = \"N\"\nteams = [\"report\"]", Path::new(".")).unwrap();
        assert!(p.repo.is_none());
    }

    #[test]
    fn mcp_fields_default_empty_and_parse() {
        let old = ProjectDef::parse("n", "name = \"N\"\nteams = [\"a\"]", Path::new(".")).unwrap();
        assert!(old.mcp.is_empty() && old.mcp_off.is_empty());
        let src = "name = \"N\"\nteams = [\"a\"]\nmcp_off = [\"figma\"]\n[mcp.docs]\ntype = \"http\"\nurl = \"https://x.dev/mcp\"\nheaders = [\"Authorization\"]\nread_only = true\n";
        let p = ProjectDef::parse("n", src, Path::new(".")).unwrap();
        assert_eq!(p.mcp_off, vec!["figma"]);
        let d = &p.mcp["docs"];
        assert_eq!(d.name, "docs");
        assert_eq!(d.header_keys, vec!["Authorization"]);
        assert!(d.read_only);
    }

    #[test]
    fn trust_repo_guidance_defaults_true() {
        let p = ProjectDef::parse("n", "name = \"N\"\nteams = [\"a\"]", Path::new(".")).unwrap();
        assert!(p.trust_repo_guidance);
        let p = ProjectDef::parse("n", "name = \"N\"\nteams = [\"a\"]\ntrust_repo_guidance = false", Path::new(".")).unwrap();
        assert!(!p.trust_repo_guidance);
    }

    #[test]
    fn normalizes_commands_and_copy_files() {
        let src = "name = \"N\"\nteams = [\"a\"]\nsetup_command = \"  \"\ncopy_files = [\".env\", \"config/local/\"]\nautonomy = 2";
        let p = ProjectDef::parse("n", src, Path::new(".")).unwrap();
        assert!(p.setup_command.is_none());
        assert_eq!(p.copy_files, vec![".env", "config/local"]);
        assert_eq!(p.autonomy, 2);
    }

    #[test]
    fn rejects_bad_projects() {
        let base = "name = \"N\"\n";
        let parse = |s: String| ProjectDef::parse("n", &s, Path::new("."));
        let err = parse(format!("{base}teams = []")).unwrap_err();
        assert!(format!("{err:#}").contains("ít nhất một team"));
        assert!(parse(base.to_string()).is_err());
        assert!(parse(format!("{base}teams = [\"a\", \"a\"]")).is_err());
        assert!(parse(format!("{base}teams = [\"a b\"]")).is_err());
        let err = parse(format!("{base}teams = [\"a\"]\nautonomy = 3")).unwrap_err();
        assert!(format!("{err:#}").contains("bộ đánh giá"));
        assert!(parse(format!("{base}teams = [\"a\"]\nautonomy = 0")).is_err());
        for bad in ["../.env", "/etc/passwd", "C:/x", ""] {
            assert!(parse(format!("{base}teams = [\"a\"]\ncopy_files = [{bad:?}]")).is_err(), "phải từ chối {bad:?}");
        }
        assert!(parse("name = \" \"\nteams = [\"a\"]".into()).is_err());
        assert!(ProjectDef::parse("bad slug", "name = \"N\"\nteams = [\"a\"]", Path::new(".")).is_err());
    }

    #[test]
    fn check_teams_rules() {
        let templates = vec![tpl("coding", "code"), tpl("report", "report")];
        let with_repo = ProjectDef::parse("p", "name = \"P\"\nrepo = \"r\"\nteams = [\"coding\", \"report\"]", Path::new(".")).unwrap();
        with_repo.check_teams(&templates).unwrap();

        let unknown = ProjectDef::parse("p", "name = \"P\"\nrepo = \"r\"\nteams = [\"ghost\"]", Path::new(".")).unwrap();
        let err = unknown.check_teams(&templates).unwrap_err().to_string();
        assert!(err.contains("project 'p' dùng team 'ghost' nhưng không có teams/ghost.toml"), "{err}");

        let no_repo_code = ProjectDef::parse("p", "name = \"P\"\nteams = [\"coding\"]", Path::new(".")).unwrap();
        let err = no_repo_code.check_teams(&templates).unwrap_err().to_string();
        assert!(err.contains("team code 'coding' cần project có repo"), "{err}");

        let no_repo_report = ProjectDef::parse("p", "name = \"P\"\nteams = [\"report\"]", Path::new(".")).unwrap();
        no_repo_report.check_teams(&templates).unwrap();
    }

    #[test]
    fn load_dir_resolves_repo_from_parent() {
        let root = std::env::temp_dir().join(format!("studio-proj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("projects");
        assert!(ProjectDef::load_dir(&dir).unwrap().is_empty());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.toml"), "name = \"B\"\nrepo = \"r\"\nteams = [\"x\"]").unwrap();
        std::fs::write(dir.join("a.toml"), "name = \"A\"\nteams = [\"x\"]").unwrap();
        let list = ProjectDef::load_dir(&dir).unwrap();
        assert_eq!(list.iter().map(|p| p.slug.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(list[1].repo.as_deref(), Some(root.join("r").as_path()));
        std::fs::write(dir.join("c.toml"), "name = \"C\"").unwrap();
        assert!(format!("{:#}", ProjectDef::load_dir(&dir).unwrap_err()).contains("c.toml"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
