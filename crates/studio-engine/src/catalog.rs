//! Tạo, sửa, xoá và khôi phục agent (vai) và team do người dùng quản lý trong app.
//!
//! Bản dựng sẵn (`agents/`, `teams/`) không bao giờ bị ghi; mọi thay đổi nằm ở thư mục của người dùng và
//! đè lên bản dựng sẵn cùng tên. Tên vai và mã team không đổi được sau khi tạo vì DB và project tham chiếu tới chúng.
//! Lỗi chặn lưu; cảnh báo trả về cùng kết quả. Thay đổi có hiệu lực từ lượt chạy kế tiếp (file đọc lại mỗi lượt).

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use studio_core::{
    AgentDef, AgentView, ProjectDef, RuntimeKind, STUDIO_TOOL_PREFIX, Source, TeamKind, TeamTemplate, TeamView, check_agent_name,
    check_new_team_slug, check_team_rules, composition_warnings, merge_agents, merge_teams,
};

use crate::{Engine, tools};

/// Tool có sẵn của runtime mà người dùng được cấp cho một vai.
const BUILTIN_TOOLS: &[&str] = &["Read", "Write", "Edit", "Glob", "Grep", "Bash", "WebSearch", "WebFetch"];
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const MAX_DESCRIPTION_CHARS: usize = 300;
const MAX_TEAM_NAME_CHARS: usize = 60;

/// Nội dung form tạo hoặc sửa một vai. `runtime` không sửa trong app: vai mới dùng `claude-sdk`, vai có sẵn giữ nguyên.
#[derive(Debug, Clone, Deserialize)]
pub struct AgentInput {
    pub name: String,
    pub description: String,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default, rename = "maxTurns")]
    pub max_turns: Option<u32>,
    pub prompt: String,
}

/// Nội dung form tạo hoặc sửa một team. `kind` là "code" hoặc "report".
#[derive(Debug, Clone, Deserialize)]
pub struct TeamInput {
    pub slug: String,
    pub name: String,
    pub lead: String,
    #[serde(default)]
    pub members: Vec<String>,
    pub kind: String,
    pub max_review_rounds: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SaveAgentResult {
    pub item: AgentView,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SaveTeamResult {
    pub item: TeamView,
    pub warnings: Vec<String>,
}

/// Ghi qua file tạm rồi đổi tên, để không bao giờ để lại file dở.
pub(crate) fn write_atomic(dir: &Path, file: &str, text: &str) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("tạo {}", dir.display()))?;
    let tmp = dir.join(format!(".{file}.tmp"));
    std::fs::write(&tmp, text).with_context(|| format!("ghi {}", tmp.display()))?;
    std::fs::rename(&tmp, dir.join(file)).with_context(|| format!("ghi {}", dir.join(file).display()))
}

fn remove_user_file(dir: &Path, file: &str) -> Result<()> {
    let path = dir.join(file);
    std::fs::remove_file(&path).with_context(|| format!("xoá {}", path.display()))
}

fn joined(items: &[String]) -> String {
    items.join(", ")
}

fn check_tool(tool: &str, studio: &[String]) -> Result<()> {
    if BUILTIN_TOOLS.contains(&tool) {
        return Ok(());
    }
    if let Some(name) = tool.strip_prefix(STUDIO_TOOL_PREFIX) {
        if studio.iter().any(|t| t == name) {
            return Ok(());
        }
        bail!("tool studio '{tool}' không có; chọn trong: {}", studio.iter().map(|t| format!("{STUDIO_TOOL_PREFIX}{t}")).collect::<Vec<_>>().join(", "));
    }
    bail!("tool '{tool}' không hợp lệ; chọn trong: {}, hoặc tool studio ({STUDIO_TOOL_PREFIX}<tên>)", BUILTIN_TOOLS.join(", "))
}

/// Kiểm các trường của form và dựng định nghĩa vai với `runtime` cho trước.
fn build_agent(input: &AgentInput, runtime: RuntimeKind) -> Result<AgentDef> {
    let description = input.description.trim();
    if description.is_empty() {
        bail!("mô tả không được rỗng");
    }
    if description.contains(['\n', '\r']) {
        bail!("mô tả chỉ được một dòng");
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        bail!("mô tả tối đa {MAX_DESCRIPTION_CHARS} ký tự");
    }
    let model = input.model.trim();
    // ^claude-[a-z0-9][a-z0-9.-]*$
    let valid_model = model.strip_prefix("claude-").is_some_and(|rest| {
        rest.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && rest.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
    });
    if !valid_model {
        bail!("model phải bắt đầu bằng 'claude-' kèm tên model (chữ thường, số, '.' và '-'): {model:?}");
    }
    let effort = input.effort.as_deref().map(str::trim).filter(|e| !e.is_empty());
    if let Some(e) = effort
        && !EFFORTS.contains(&e)
    {
        bail!("effort chỉ nhận {} (hoặc để trống): {e:?}", EFFORTS.join(", "));
    }
    if let Some(n) = input.max_turns
        && !(1..=200).contains(&n)
    {
        bail!("số lượt tối đa (maxTurns) phải từ 1 đến 200: {n}");
    }
    let prompt = input.prompt.trim();
    if prompt.is_empty() {
        bail!("prompt của vai không được rỗng");
    }
    let studio = tools::assignable_tool_names();
    for (i, t) in input.tools.iter().enumerate() {
        check_tool(t, &studio)?;
        if input.tools[..i].contains(t) {
            bail!("tool bị trùng: '{t}'");
        }
    }
    Ok(AgentDef {
        name: input.name.clone(),
        description: description.to_string(),
        model: model.to_string(),
        effort: effort.map(String::from),
        runtime,
        tools: input.tools.clone(),
        max_turns: input.max_turns,
        prompt: prompt.to_string(),
    })
}

/// Danh sách agent sau khi thay (hoặc thêm) `def`.
fn with_agent(agents: &[AgentDef], def: &AgentDef) -> Vec<AgentDef> {
    let mut out: Vec<AgentDef> = agents.iter().filter(|a| a.name != def.name).cloned().collect();
    out.push(def.clone());
    out
}

/// Danh sách team sau khi thay (hoặc thêm) `team`.
fn with_team(teams: &[TeamTemplate], team: &TeamTemplate) -> Vec<TeamTemplate> {
    let mut out: Vec<TeamTemplate> = teams.iter().filter(|t| t.slug != team.slug).cloned().collect();
    out.push(team.clone());
    out
}

impl Engine {
    /// Agent đã gộp kèm nguồn, sắp theo tên.
    pub(crate) fn agents_with_source(&self) -> Result<Vec<(AgentDef, Source)>> {
        merge_agents(&self.cfg.agents_dir, &self.cfg.user_agents_dir)
    }

    /// Team đã gộp kèm nguồn, sắp theo slug.
    pub(crate) fn teams_with_source(&self) -> Result<Vec<(TeamTemplate, Source)>> {
        merge_teams(&self.cfg.teams_dir, &self.cfg.user_teams_dir)
    }

    /// Tool gán được cho một vai, theo thứ tự hiển thị: tool có sẵn của runtime rồi `studio.<tên>`.
    /// Cùng nguồn với việc kiểm tool khi lưu vai.
    pub fn assignable_tools(&self) -> Vec<String> {
        BUILTIN_TOOLS
            .iter()
            .map(|t| t.to_string())
            .chain(tools::assignable_tool_names().into_iter().map(|n| format!("{STUDIO_TOOL_PREFIX}{n}")))
            .collect()
    }

    /// Project đọc nghiêm ngặt cho mọi quyết định xoá/khôi phục/kiểm hợp lệ: file hỏng là lỗi nêu tên file,
    /// vì bỏ qua nó có thể làm một team đang được dùng trông như không ai dùng.
    fn projects_strict(&self, action: &str) -> Result<Vec<ProjectDef>> {
        let fail = |file: &str, why: String| anyhow::anyhow!("Không đọc được projects/{file}: {why}; sửa file này trước khi {action}");
        let dir = &self.cfg.projects_dir;
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(Vec::new());
        };
        let base = dir.parent().unwrap_or(dir);
        let mut out = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "toml") {
                let file = path.file_name().and_then(|f| f.to_str()).unwrap_or_default();
                let slug = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
                let text = std::fs::read_to_string(&path).map_err(|e| fail(file, e.to_string()))?;
                out.push(ProjectDef::parse(slug, &text, base).map_err(|e| fail(file, format!("{e:#}")))?);
            }
        }
        out.sort_by(|a, b| a.slug.cmp(&b.slug));
        Ok(out)
    }

    /// Tên các việc của team đang `open` hoặc `ready` (chưa merge/huỷ).
    async fn unfinished_workspaces(&self, slug: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar("SELECT name FROM workspaces WHERE team_template = ? AND status IN ('open', 'ready') ORDER BY name")
            .bind(slug)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Chặn khi team còn việc chưa merge/huỷ: merge và huỷ tra loại team hiện tại nên không được đổi nó từ dưới chân.
    async fn ensure_no_unfinished(&self, slug: &str, action: &str) -> Result<()> {
        let names = self.unfinished_workspaces(slug).await?;
        if !names.is_empty() {
            bail!("Team '{slug}' đang có việc chưa merge/huỷ: {}. Merge hoặc huỷ các việc đó trước khi {action}.", joined(&names));
        }
        Ok(())
    }

    /// Project để tính `used_by` khi chỉ liệt kê (hiển thị): project hỏng không làm hỏng danh sách vai và team.
    /// Không dùng cho quyết định xoá/khôi phục; những nơi đó dùng `projects_strict`.
    fn projects_lenient(&self) -> Vec<ProjectDef> {
        self.load_projects().unwrap_or_else(|e| {
            tracing::warn!("không đọc được project để tính nơi dùng team: {e:#}");
            Vec::new()
        })
    }

    pub fn agent_views(&self) -> Result<Vec<AgentView>> {
        let teams = self.team_templates()?;
        Ok(self
            .agents_with_source()?
            .into_iter()
            .map(|(agent, source)| {
                let mut used_by: Vec<String> = teams.iter().filter(|t| t.has(&agent.name)).map(|t| t.slug.clone()).collect();
                used_by.sort();
                let capability = agent.capability().to_string();
                AgentView { agent, source, used_by, capability }
            })
            .collect())
    }

    pub fn team_views(&self) -> Result<Vec<TeamView>> {
        let projects = self.projects_lenient();
        Ok(self
            .teams_with_source()?
            .into_iter()
            .map(|(team, source)| {
                let mut used_by: Vec<String> = projects.iter().filter(|p| p.teams.contains(&team.slug)).map(|p| p.slug.clone()).collect();
                used_by.sort();
                TeamView { team, source, used_by }
            })
            .collect())
    }

    fn agent_view(&self, name: &str) -> Result<AgentView> {
        self.agent_views()?.into_iter().find(|a| a.agent.name == name).with_context(|| format!("không có vai '{name}'"))
    }

    fn team_view(&self, slug: &str) -> Result<TeamView> {
        self.team_views()?.into_iter().find(|t| t.team.slug == slug).with_context(|| format!("không có team '{slug}'"))
    }

    /// Mọi team dùng `agents` phải còn hợp lệ.
    fn check_teams_with_agents(teams: &[TeamTemplate], agents: &[AgentDef], name: &str) -> Result<()> {
        for t in teams.iter().filter(|t| t.has(name)) {
            check_team_rules(t, agents)?;
        }
        Ok(())
    }

    /// Mọi project gắn các team trong `slugs` phải còn hợp lệ với bộ team mới `teams`.
    fn check_projects_with_teams(&self, teams: &[TeamTemplate], slugs: &[&str], action: &str) -> Result<()> {
        for p in self.projects_strict(action)?.iter().filter(|p| p.teams.iter().any(|t| slugs.contains(&t.as_str()))) {
            p.check_teams(teams).with_context(|| format!("project '{}'", p.slug))?;
        }
        Ok(())
    }

    /// Tạo (`create`) hoặc sửa một vai. Sửa vai dựng sẵn tạo bản của người dùng đè lên (nguồn `modified`).
    pub async fn save_agent(&self, input: AgentInput, create: bool) -> Result<SaveAgentResult> {
        let name = input.name.as_str();
        let agents: Vec<AgentDef> = self.agents()?;
        let existing = agents.iter().find(|a| a.name == name);
        let runtime = match (create, existing) {
            (true, Some(_)) => bail!("đã có vai '{name}'; tên vai không đổi được sau khi tạo, hãy đặt tên khác"),
            (true, None) => {
                check_agent_name(name)?;
                RuntimeKind::ClaudeSdk
            }
            (false, None) => bail!("không có vai '{name}' để sửa"),
            (false, Some(e)) => e.runtime,
        };
        let def = build_agent(&input, runtime)?;
        let text = def.render()?;

        let teams = self.team_templates()?;
        let new_agents = with_agent(&agents, &def);
        Self::check_teams_with_agents(&teams, &new_agents, name)?;
        // Chỉ báo cảnh báo mới do lần sửa này gây ra, không nhắc lại cảnh báo cũ của team.
        let mut warnings = Vec::new();
        for t in teams.iter().filter(|t| t.has(name)) {
            let before = composition_warnings(t, &agents);
            for w in composition_warnings(t, &new_agents).into_iter().filter(|w| !before.contains(w)) {
                warnings.push(format!("{w} (team '{}')", t.slug));
            }
        }

        write_atomic(&self.cfg.user_agents_dir, &format!("{name}.md"), &text)?;
        Ok(SaveAgentResult { item: self.agent_view(name)?, warnings })
    }

    /// Xoá một vai tự tạo, nếu không team nào dùng.
    pub async fn delete_agent(&self, name: &str) -> Result<()> {
        let view = self.agent_view(name)?;
        match view.source {
            Source::Builtin => bail!("vai '{name}' là vai dựng sẵn, không xoá được"),
            Source::Modified => bail!("vai '{name}' là vai dựng sẵn đã sửa; dùng khôi phục bản gốc thay vì xoá"),
            Source::Custom => {}
        }
        if !view.used_by.is_empty() {
            bail!("vai '{name}' đang được dùng trong team: {}; gỡ khỏi team trước khi xoá", joined(&view.used_by));
        }
        remove_user_file(&self.cfg.user_agents_dir, &format!("{name}.md"))
    }

    /// Bỏ bản sửa của người dùng, trả về bản dựng sẵn.
    pub async fn reset_agent(&self, name: &str) -> Result<AgentView> {
        let view = self.agent_view(name)?;
        match view.source {
            Source::Modified => {}
            Source::Custom => bail!("Vai '{name}' do bạn tạo, không có bản mặc định để khôi phục; dùng Xoá."),
            Source::Builtin => bail!("vai '{name}' chưa sửa so với bản dựng sẵn nên không có gì để khôi phục"),
        }
        let original = AgentDef::load_dir(&self.cfg.agents_dir)?
            .into_iter()
            .find(|a| a.name == name)
            .with_context(|| format!("không thấy bản dựng sẵn của vai '{name}'"))?;
        let agents = self.agents()?;
        let teams = self.team_templates()?;
        Self::check_teams_with_agents(&teams, &with_agent(&agents, &original), name)
            .with_context(|| format!("không khôi phục được vai '{name}' vì bản gốc làm team hỏng"))?;
        remove_user_file(&self.cfg.user_agents_dir, &format!("{name}.md"))?;
        self.agent_view(name)
    }

    /// Kiểm form team và dựng team.
    fn build_team(&self, input: &TeamInput, agents: &[AgentDef]) -> Result<TeamTemplate> {
        let name = input.name.trim();
        if name.is_empty() {
            bail!("tên team không được rỗng");
        }
        if name.chars().count() > MAX_TEAM_NAME_CHARS {
            bail!("tên team tối đa {MAX_TEAM_NAME_CHARS} ký tự");
        }
        let kind = match input.kind.as_str() {
            "code" => TeamKind::Code,
            "report" => TeamKind::Report,
            other => bail!("loại team chỉ nhận \"code\" hoặc \"report\": {other:?}"),
        };
        if !(1..=10).contains(&input.max_review_rounds) {
            bail!("số vòng sửa tối đa phải từ 1 đến 10: {}", input.max_review_rounds);
        }
        let known = |n: &str| agents.iter().any(|a| a.name == n);
        if !known(&input.lead) {
            bail!("lead '{}' không có trong danh sách vai", input.lead);
        }
        for (i, m) in input.members.iter().enumerate() {
            if !known(m) {
                bail!("thành viên '{m}' không có trong danh sách vai");
            }
            if *m == input.lead {
                bail!("thành viên không được trùng lead '{m}'");
            }
            if input.members[..i].contains(m) {
                bail!("thành viên bị trùng: '{m}'");
            }
        }
        Ok(TeamTemplate {
            slug: input.slug.clone(),
            name: name.to_string(),
            lead: input.lead.clone(),
            members: input.members.clone(),
            kind,
            max_review_rounds: input.max_review_rounds,
        })
    }

    /// Tạo (`create`) hoặc sửa một team. Sửa team dựng sẵn tạo bản của người dùng đè lên.
    pub async fn save_team(&self, input: TeamInput, create: bool) -> Result<SaveTeamResult> {
        let slug = input.slug.as_str();
        let teams = self.team_templates()?;
        let existing = teams.iter().find(|t| t.slug == slug);
        match (create, existing) {
            (true, Some(_)) => bail!("đã có team '{slug}'; mã team không đổi được sau khi tạo, hãy đặt mã khác"),
            (true, None) => check_new_team_slug(slug)?,
            (false, None) => bail!("không có team '{slug}' để sửa"),
            (false, Some(_)) => {}
        }
        let agents = self.agents()?;
        let team = self.build_team(&input, &agents)?;
        check_team_rules(&team, &agents)?;
        let text = team.render()?;
        self.check_projects_with_teams(&with_team(&teams, &team), &[slug], "lưu team")?;

        let mut warnings = composition_warnings(&team, &agents);
        if let Some(old) = existing {
            if old.kind != team.kind {
                self.ensure_no_unfinished(slug, "đổi loại team").await?;
            }
            let removed: Vec<String> = old.agents().into_iter().filter(|a| !team.has(a)).map(String::from).collect();
            if !removed.is_empty() {
                let open: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM workspaces WHERE team_template = ? AND status IN ('open', 'ready')",
                )
                .bind(slug)
                .fetch_one(&self.pool)
                .await?;
                if open > 0 {
                    warnings.push(format!("Việc đang mở của team này có thể cần vai đã gỡ: {}.", joined(&removed)));
                }
            }
        }

        write_atomic(&self.cfg.user_teams_dir, &format!("{slug}.toml"), &text)?;
        Ok(SaveTeamResult { item: self.team_view(slug)?, warnings })
    }

    /// Xoá một team tự tạo, nếu không project nào gắn.
    pub async fn delete_team(&self, slug: &str) -> Result<()> {
        let view = self.team_view(slug)?;
        match view.source {
            Source::Builtin => bail!("team '{slug}' là team dựng sẵn, không xoá được"),
            Source::Modified => bail!("team '{slug}' là team dựng sẵn đã sửa; dùng khôi phục bản gốc thay vì xoá"),
            Source::Custom => {}
        }
        // `view.used_by` đọc project kiểu lenient (chỉ để hiển thị); quyết định xoá phải đọc nghiêm ngặt.
        let mut used_by: Vec<String> =
            self.projects_strict("xoá team")?.into_iter().filter(|p| p.teams.iter().any(|t| t == slug)).map(|p| p.slug).collect();
        used_by.sort();
        if !used_by.is_empty() {
            bail!("team '{slug}' đang được gắn vào project: {}; gỡ khỏi project trước khi xoá", joined(&used_by));
        }
        self.ensure_no_unfinished(slug, "xoá team").await?;
        remove_user_file(&self.cfg.user_teams_dir, &format!("{slug}.toml"))
    }

    /// Bỏ bản sửa của người dùng, trả về bản dựng sẵn.
    pub async fn reset_team(&self, slug: &str) -> Result<TeamView> {
        let view = self.team_view(slug)?;
        match view.source {
            Source::Modified => {}
            Source::Custom => bail!("Team '{slug}' do bạn tạo, không có bản mặc định để khôi phục; dùng Xoá."),
            Source::Builtin => bail!("team '{slug}' chưa sửa so với bản dựng sẵn nên không có gì để khôi phục"),
        }
        let original = TeamTemplate::load_dir(&self.cfg.teams_dir)?
            .into_iter()
            .find(|t| t.slug == slug)
            .with_context(|| format!("không thấy bản dựng sẵn của team '{slug}'"))?;
        let why = || format!("không khôi phục được team '{slug}' vì bản gốc làm project hoặc vai hỏng");
        check_team_rules(&original, &self.agents()?).with_context(why)?;
        self.check_projects_with_teams(&with_team(&self.team_templates()?, &original), &[slug], "khôi phục team").with_context(why)?;
        if original.kind != view.team.kind {
            self.ensure_no_unfinished(slug, "khôi phục team (bản gốc khác loại)").await?;
        }
        remove_user_file(&self.cfg.user_teams_dir, &format!("{slug}.toml"))?;
        self.team_view(slug)
    }
}
