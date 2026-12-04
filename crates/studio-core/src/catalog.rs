//! Danh mục agent và team: bản dựng sẵn (chỉ đọc khi đã cài) chồng với bản của người dùng.
//!
//! Mỗi loại có hai thư mục: dựng sẵn (`agents/`, `teams/`) và của người dùng (tạo mới hoặc sửa từ
//! app). File của người dùng cùng tên đè lên bản dựng sẵn; thư mục của người dùng không có thì coi là rỗng.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::agent::AgentDef;
use crate::common::valid_slug;
use crate::template::{TeamKind, TeamTemplate};

/// Một mục lấy từ đâu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Chỉ có file dựng sẵn.
    Builtin,
    /// File của người dùng đè lên bản dựng sẵn.
    Modified,
    /// Chỉ có file của người dùng.
    Custom,
}

/// Agent kèm nguồn và các team đang dùng nó (mã team, đã sắp).
#[derive(Debug, Clone, Serialize)]
pub struct AgentView {
    #[serde(flatten)]
    pub agent: AgentDef,
    pub source: Source,
    pub used_by: Vec<String>,
    /// Khả năng của vai (`AgentDef::capability`): "viết code", "chạy lệnh, không sửa file" hoặc "chỉ đọc".
    pub capability: String,
}

/// Team kèm nguồn và các project đang gắn nó (mã project, đã sắp).
#[derive(Debug, Clone, Serialize)]
pub struct TeamView {
    #[serde(flatten)]
    pub team: TeamTemplate,
    pub source: Source,
    pub used_by: Vec<String>,
}

fn source_of(in_builtin: bool, in_user: bool) -> Source {
    match (in_builtin, in_user) {
        (true, true) => Source::Modified,
        (false, true) => Source::Custom,
        _ => Source::Builtin,
    }
}

/// Gộp agent dựng sẵn và của người dùng, sắp theo tên. File của người dùng phải đặt tên file = tên agent.
pub fn merge_agents(builtin_dir: &Path, user_dir: &Path) -> Result<Vec<(AgentDef, Source)>> {
    let builtin = AgentDef::load_dir(builtin_dir)?;
    let user = if user_dir.is_dir() { AgentDef::load_dir(user_dir)? } else { Vec::new() };
    for a in &user {
        let file = user_dir.join(format!("{}.md", a.name));
        if !file.is_file() {
            bail!("agent '{}' trong {} phải nằm ở file {}.md", a.name, user_dir.display(), a.name);
        }
    }
    let mut out: Vec<(AgentDef, Source)> = Vec::new();
    for u in user {
        let src = source_of(builtin.iter().any(|b| b.name == u.name), true);
        out.push((u, src));
    }
    for b in builtin {
        if !out.iter().any(|(a, _)| a.name == b.name) {
            out.push((b, Source::Builtin));
        }
    }
    out.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    Ok(out)
}

/// Gộp team dựng sẵn và của người dùng, sắp theo slug.
pub fn merge_teams(builtin_dir: &Path, user_dir: &Path) -> Result<Vec<(TeamTemplate, Source)>> {
    let builtin = TeamTemplate::load_dir(builtin_dir)?;
    let user = TeamTemplate::load_dir(user_dir)?;
    let mut out: Vec<(TeamTemplate, Source)> = Vec::new();
    for b in builtin.iter().filter(|b| !user.iter().any(|u| u.slug == b.slug)) {
        out.push((b.clone(), Source::Builtin));
    }
    for u in user {
        let src = source_of(builtin.iter().any(|b| b.slug == u.slug), true);
        out.push((u, src));
    }
    out.sort_by(|a, b| a.0.slug.cmp(&b.0.slug));
    Ok(out)
}

/// Slug của team mới: như slug project hiện có nhưng bắt buộc chữ thường, tối đa 40 ký tự.
pub fn check_new_team_slug(slug: &str) -> Result<()> {
    if !valid_slug(slug) || slug.chars().any(|c| c.is_ascii_uppercase()) || slug.len() > 40 {
        bail!("mã team chỉ gồm chữ thường a-z, số, '-' và '_', tối đa 40 ký tự: {slug:?}");
    }
    Ok(())
}

/// Luật bắt buộc của team với bộ agent `agents`: mọi vai có định nghĩa; team code có lead không viết code
/// và ít nhất một vai viết code. Lỗi nêu mã team.
pub fn check_team_rules(team: &TeamTemplate, agents: &[AgentDef]) -> Result<()> {
    let find = |name: &str| agents.iter().find(|a| a.name == name);
    let slug = &team.slug;
    let lead = find(&team.lead).with_context(|| format!("team '{slug}': không có vai '{}' (lead)", team.lead))?;
    let mut members = Vec::new();
    for m in &team.members {
        members.push(find(m).with_context(|| format!("team '{slug}': không có vai '{m}' (thành viên)"))?);
    }
    if team.kind == TeamKind::Code {
        if lead.can_modify() {
            bail!("team '{slug}': lead '{}' có tool sửa file hoặc chạy lệnh (Write/Edit/Bash); lead không viết code", lead.name);
        }
        if !members.iter().any(|m| m.can_write_files()) {
            bail!("team '{slug}': team code cần ít nhất một vai viết code (có tool Write hoặc Edit)");
        }
    }
    Ok(())
}

/// Cảnh báo về thành phần team code (không chặn lưu). Team báo cáo không có cảnh báo.
pub fn composition_warnings(team: &TeamTemplate, agents: &[AgentDef]) -> Vec<String> {
    let mut out = Vec::new();
    if team.kind != TeamKind::Code {
        return out;
    }
    let members: Vec<&AgentDef> = team.members.iter().filter_map(|m| agents.iter().find(|a| &a.name == m)).collect();
    if !members.iter().any(|m| !m.can_modify()) {
        out.push("Team chưa có vai chỉ đọc để review.".to_string());
    }
    if !members.iter().any(|m| m.tools.iter().any(|t| t == "Bash") && !m.can_write_files()) {
        out.push("Team chưa có vai kiểm thử riêng; vai viết code sẽ tự chạy test.".to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, tools: &[&str]) -> AgentDef {
        AgentDef {
            name: name.into(),
            description: format!("vai {name}"),
            model: "claude-haiku-5-5".into(),
            effort: None,
            runtime: Default::default(),
            tools: tools.iter().map(|t| t.to_string()).collect(),
            max_turns: None,
            prompt: "p".into(),
        }
    }

    fn team(kind: &str, lead: &str, members: &[&str]) -> TeamTemplate {
        let m = members.iter().map(|m| format!("{m:?}")).collect::<Vec<_>>().join(",");
        TeamTemplate::parse("t", &format!("name=\"T\"\nlead=\"{lead}\"\nmembers=[{m}]\nkind=\"{kind}\"")).unwrap()
    }

    #[test]
    fn team_rules_and_warnings() {
        let agents = vec![
            agent("lead", &["Read"]),
            agent("fixer", &["Read", "Write"]),
            agent("tester", &["Read", "Bash"]),
            agent("viewer", &["Read", "Grep"]),
            agent("boss", &["Read", "Write"]),
        ];
        check_team_rules(&team("code", "lead", &["fixer", "tester", "viewer"]), &agents).unwrap();
        let err = check_team_rules(&team("code", "boss", &["fixer"]), &agents).unwrap_err().to_string();
        assert!(err.contains("team 't'") && err.contains("lead không viết code"), "{err}");
        let err = check_team_rules(&team("code", "lead", &["tester", "viewer"]), &agents).unwrap_err().to_string();
        assert!(err.contains("cần ít nhất một vai viết code"), "{err}");
        let err = check_team_rules(&team("code", "lead", &["ghost"]), &agents).unwrap_err().to_string();
        assert!(err.contains("không có vai 'ghost'"), "{err}");
        // Team báo cáo: lead được viết file, không cần vai viết code.
        check_team_rules(&team("report", "boss", &["viewer"]), &agents).unwrap();
        assert!(composition_warnings(&team("report", "boss", &[]), &agents).is_empty());

        assert!(composition_warnings(&team("code", "lead", &["fixer", "tester", "viewer"]), &agents).is_empty());
        let w = composition_warnings(&team("code", "lead", &["fixer"]), &agents);
        assert_eq!(w, vec!["Team chưa có vai chỉ đọc để review.", "Team chưa có vai kiểm thử riêng; vai viết code sẽ tự chạy test."]);
        let w = composition_warnings(&team("code", "lead", &["fixer", "viewer"]), &agents);
        assert_eq!(w, vec!["Team chưa có vai kiểm thử riêng; vai viết code sẽ tự chạy test."]);
    }

    #[test]
    fn new_team_slug_rules() {
        for ok in ["bao-cao", "team_2", "a"] {
            check_new_team_slug(ok).unwrap();
        }
        for bad in ["", "Coding", "a b", "../x", "tên", &"a".repeat(41)] {
            assert!(check_new_team_slug(bad).is_err(), "phải từ chối {bad:?}");
        }
    }

    #[test]
    fn merges_overlay_with_sources() {
        let root = std::env::temp_dir().join(format!("studio-catalog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (ba, ua, bt, ut) = (root.join("agents"), root.join("u-agents"), root.join("teams"), root.join("u-teams"));
        for d in [&ba, &ua, &bt, &ut] {
            std::fs::create_dir_all(d).unwrap();
        }
        let md = |name: &str, desc: &str| format!("---\nname: {name}\ndescription: {desc}\nmodel: claude-haiku-5-5\n---\nx");
        std::fs::write(ba.join("a.md"), md("a", "gốc")).unwrap();
        std::fs::write(ba.join("b.md"), md("b", "gốc")).unwrap();
        std::fs::write(ua.join("b.md"), md("b", "đã sửa")).unwrap();
        std::fs::write(ua.join("c.md"), md("c", "mới")).unwrap();
        let merged = merge_agents(&ba, &ua).unwrap();
        let view: Vec<(&str, &str, Source)> = merged.iter().map(|(a, s)| (a.name.as_str(), a.description.as_str(), *s)).collect();
        assert_eq!(view, vec![("a", "gốc", Source::Builtin), ("b", "đã sửa", Source::Modified), ("c", "mới", Source::Custom)]);
        // Thư mục người dùng chưa có thì coi là rỗng.
        assert_eq!(merge_agents(&ba, &root.join("khong-co")).unwrap().len(), 2);
        // Hai file trong cùng thư mục khai báo cùng tên: lỗi nêu cả hai file (thư mục người dùng và dựng sẵn).
        for dir in [&ua, &ba] {
            std::fs::write(dir.join("copy.md"), md("a-copy", "x")).unwrap();
            std::fs::write(dir.join("copy2.md"), md("a-copy", "y")).unwrap();
            let msg = merge_agents(&ba, &ua).unwrap_err().to_string();
            assert!(msg.contains("'a-copy'") && msg.contains("copy.md") && msg.contains("copy2.md"), "{msg}");
            std::fs::remove_file(dir.join("copy.md")).unwrap();
            std::fs::remove_file(dir.join("copy2.md")).unwrap();
        }
        // File người dùng sai tên file.
        std::fs::write(ua.join("d.md"), md("khac", "x")).unwrap();
        assert!(merge_agents(&ba, &ua).unwrap_err().to_string().contains("khac.md"));

        let tt = |name: &str| format!("name = \"{name}\"\nlead = \"a\"\nkind = \"report\"\n");
        std::fs::write(bt.join("x.toml"), tt("gốc")).unwrap();
        std::fs::write(bt.join("y.toml"), tt("gốc")).unwrap();
        std::fs::write(ut.join("y.toml"), tt("sửa")).unwrap();
        std::fs::write(ut.join("z.toml"), tt("mới")).unwrap();
        let merged = merge_teams(&bt, &ut).unwrap();
        let view: Vec<(&str, &str, Source)> = merged.iter().map(|(t, s)| (t.slug.as_str(), t.name.as_str(), *s)).collect();
        assert_eq!(view, vec![("x", "gốc", Source::Builtin), ("y", "sửa", Source::Modified), ("z", "mới", Source::Custom)]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
