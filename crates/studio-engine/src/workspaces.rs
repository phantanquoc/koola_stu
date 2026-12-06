//! Việc (workspace): một nhánh `studio/<tên>` và worktree riêng trong repo làm việc của project.
//!
//! Team code làm trên repo của project; team báo cáo làm trong thư mục `work/<project>` do app quản lý.
//! Agent tạo việc, sửa trong worktree, rồi `request_merge`. Chỉ người dùng (qua app) mới
//! merge vào nhánh gốc hoặc huỷ việc. Studio không bao giờ push.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use sqlx::types::Json;
use studio_core::{AgentDef, ProjectDef, TeamKind, TeamTemplate};
use studio_workspace::TeamRepo;

use crate::{Engine, StudioEvent};

/// Trần thời gian cho `setup_command` (cài thư viện lần đầu có thể lâu).
const SETUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Kết quả chuẩn bị worktree của một việc mới.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WorktreePrep {
    pub copied_files: Vec<String>,
    /// Có trong `copy_files` nhưng không thấy trong repo chính.
    pub missing_files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_error: Option<String>,
    pub setup: Option<studio_workspace::SetupOutcome>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WorkspaceRow {
    pub id: String,
    /// Mã project.
    pub team: String,
    /// Mã team mẫu tạo việc; NULL ở dữ liệu cũ chưa được điền lại.
    pub team_template: Option<String>,
    pub name: String,
    pub branch: String,
    pub path: String,
    pub base_branch: String,
    pub base_commit: String,
    /// open | ready | merged | discarded
    pub status: String,
    pub summary: Option<String>,
    pub created_by_run: Option<String>,
    pub merge_commit: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// worktree | direct
    pub mode: String,
    /// Các file đang xung đột sau khi cập nhật từ nhánh gốc; NULL khi không có xung đột.
    pub conflict_files: Option<Json<Vec<String>>>,
    /// Việc đã merge hoặc huỷ nhưng worktree/nhánh chưa dọn xong.
    pub cleanup_pending: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceDiff {
    pub stat: String,
    pub patch: String,
    pub truncated: bool,
}

const COLUMNS: &str = "id, team, team_template, name, branch, path, base_branch, base_commit, status, summary, \
     created_by_run, merge_commit, created_at, updated_at, mode, conflict_files, cleanup_pending";

/// Khối bối cảnh đặt trước việc được giao, để agent biết mình đang ở đâu và chạy test thế nào.
pub(crate) fn context_block(
    project: &ProjectDef,
    team: &TeamTemplate,
    agent: &str,
    cwd: &Path,
    ws: Option<&WorkspaceRow>,
    agents: &[AgentDef],
    // Tên các MCP server ngoài sẽ được gắn vào lượt chạy này.
    mcp_servers: &[String],
) -> String {
    let code = team.kind == TeamKind::Code;
    let mut s = String::from("Bối cảnh do KOOLA_Studio cung cấp:\n");
    s.push_str(&format!("- Project: {} ({})\n", project.name, project.slug));
    s.push_str(&format!("- Team: {} ({})\n", team.name, team.slug));
    // Lead cần biết tên và khả năng thật của từng vai, vì team có thể do người dùng tự đặt.
    if team.lead == agent {
        let mut any = false;
        for def in team.members.iter().filter_map(|m| agents.iter().find(|a| &a.name == m)) {
            let description = def.description.trim().replace('\n', " ");
            s.push_str(&format!("- Thành viên: {} — {} ({})\n", def.name, description, def.capability()));
            any = true;
        }
        if any {
            s.push_str("- Chỉ giao việc cho các thành viên trên; tên vai lấy đúng như danh sách.\n");
        }
    }
    if code {
        if let Some(repo) = &project.repo {
            s.push_str(&format!("- Repo: {} (nhánh gốc: {})\n", repo.display(), project.base_branch));
        }
        s.push_str(&format!("- Thư mục làm việc của bạn: {}\n", cwd.display()));
    } else {
        s.push_str(&format!("- Thư mục làm việc của bạn, ghi báo cáo và file kết quả vào đây: {}\n", cwd.display()));
        if let Some(repo) = &project.repo {
            s.push_str(&format!("- Repo code của project (chỉ đọc): {}\n", repo.display()));
        }
    }
    match ws {
        Some(w) => {
            if w.mode == "direct" {
                s.push_str(&format!(
                    "- Việc '{}' SỬA TRỰC TIẾP trong repo của người dùng (nhánh {}, commit gốc {}): không có nhánh hay worktree riêng, \
                     file bạn sửa là file thật của họ. Chỉ sửa file thuộc phạm vi kế hoạch, không đụng file khác. \
                     KHÔNG chạy lệnh git ghi (add, commit, checkout, stash, reset...): người dùng sẽ xem rồi Commit trong app.\n",
                    w.name,
                    w.base_branch,
                    &w.base_commit[..w.base_commit.len().min(10)]
                ));
            } else {
                s.push_str(&format!(
                    "- Việc '{}' trên nhánh {}, tách từ {} tại commit {}. Mọi thay đổi chỉ nằm trong thư mục làm việc này.\n",
                    w.name,
                    w.branch,
                    w.base_branch,
                    &w.base_commit[..w.base_commit.len().min(10)]
                ));
            }
            if let Some(summary) = w.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                s.push_str(&format!("- Tóm tắt lần trước của việc này: {}\n", summary.trim().replace('\n', " ")));
            }
            if team.lead == agent {
                s.push_str(&format!(
                    "- Đây là yêu cầu làm tiếp trên việc có sẵn: dùng workspace '{}' cho mọi lần giao, KHÔNG tạo việc mới. \
                     Xem `workspace_diff` để biết hiện trạng trước khi giao.\n",
                    w.name
                ));
            }
        }
        None if code && project.repo.is_some() => {
            s.push_str("- Bạn đang đọc repo chính: chỉ đọc, không sửa. Sửa code phải làm trong một việc (workspace).\n")
        }
        None => {}
    }
    if code {
        if let Some(cmd) = &project.test_command {
            s.push_str(&format!("- Lệnh chạy test: `{cmd}` (chạy trong thư mục làm việc)\n"));
        }
        if let Some(cmd) = &project.setup_command
            && !ws.is_some_and(|w| w.mode == "direct")
        {
            s.push_str(&format!(
                "- Worktree của mỗi việc đã chạy sẵn `{cmd}` khi tạo; chỉ chạy lại khi bạn đổi danh sách thư viện.\n"
            ));
        }
        if !project.copy_files.is_empty() {
            s.push_str(&format!(
                "- File chỉ để trên máy, chép từ repo chính và không bao giờ được commit: {}. Đừng đưa nội dung của chúng vào code hay câu trả lời.\n",
                project.copy_files.join(", ")
            ));
        }
    }
    if !mcp_servers.is_empty() {
        s.push_str(&format!(
            "- Server MCP ngoài dùng được: {} (tool có tên mcp__<server>__<tool>; tìm bằng ToolSearch nếu chưa thấy)\n",
            mcp_servers.join(", ")
        ));
        // Tool MCP gắn với repo (như codebase-retrieval) chỉ thấy repo chính, không thấy worktree của việc.
        if let Some(repo) = project.repo.as_ref().filter(|r| code && !crate::projects::same_dir(r, cwd)) {
            s.push_str(&format!(
                "- Tool MCP gắn với repo (như codebase-retrieval) thấy repo chính {repo}, KHÔNG thấy thay đổi của bạn trong {cwd}: \
                 đường dẫn chúng trả về thuộc repo chính, hãy đổi tiền tố sang {cwd} rồi Read lại trước khi sửa; \
                 tool nào hỏi đường dẫn workspace thì đưa {repo}.\n",
                repo = repo.display(),
                cwd = cwd.display()
            ));
        }
    }
    s.push_str(&format!("- Số vòng sửa tối đa cho một việc: {}\n", team.max_review_rounds));
    if ws.is_some_and(|w| w.mode == "direct") {
        s.push_str("- Không push, không merge, không đổi nhánh, không commit: người dùng sẽ xem thay đổi rồi Commit hoặc Bỏ trong app.");
    } else {
        s.push_str("- Không push, không merge, không đổi nhánh: người dùng sẽ duyệt và merge trong app.");
    }
    s
}

/// Mở việc cho một lượt chạy mới. Việc phải còn mở. Mỗi lúc chỉ MỘT agent có quyền sửa
/// (sửa file hoặc chạy lệnh) làm trong một việc; agent chỉ đọc (như reviewer) chạy song song được.
///
/// Trả kèm khoá `direct_lock` đang giữ. Người gọi PHẢI giữ nó tới khi dòng `runs` của lượt mới đã được ghi, để Commit/Bỏ thay đổi
/// của việc sửa trực tiếp và Merge của việc worktree (cũng lấy khoá này) không chen vào giữa lúc kiểm và lúc lượt chạy bắt đầu;
/// lượt đang chạy thì không bao giờ giữ khoá.
pub(crate) async fn open_for_run<'a>(
    engine: &'a Engine,
    team: &str,
    name: &str,
    agent: &AgentDef,
) -> Result<(WorkspaceRow, Option<tokio::sync::MutexGuard<'a, ()>>)> {
    let ws = engine.workspace_by_name(team, name).await?.with_context(|| {
        format!("team '{team}' không có việc '{name}'; tạo bằng create_workspace trước")
    })?;
    // Chờ khoá rồi đọc lại: trong lúc chờ, Commit/Bỏ thay đổi có thể đã chốt việc.
    // Mọi chế độ đều lấy khoá: Merge (việc worktree) kiểm "không còn lượt chạy" rồi ghi `merged` dưới cùng khoá này, nên không lượt
    // nào chen vào giữa; việc đã merge thì lượt đến sau bị từ chối ngay dưới đây.
    let guard = engine.direct_lock.lock().await;
    let ws = engine.workspace(&ws.id).await?.with_context(|| format!("việc '{name}' không còn"))?;
    let guard = Some(guard);
    if ws.status == "merged" || ws.status == "discarded" {
        bail!("việc '{name}' đã {}; tạo việc mới", if ws.status == "merged" { "được merge" } else { "bị huỷ" });
    }
    if agent.can_modify() {
        let running: Vec<String> =
            sqlx::query_scalar("SELECT agent FROM runs WHERE workspace_id = ? AND status = 'running'")
                .bind(&ws.id)
                .fetch_all(engine.pool())
                .await?;
        let defs = engine.agents()?;
        let writer = running.iter().find(|r| defs.iter().any(|d| &d.name == *r && d.can_modify()));
        if let Some(other) = writer {
            bail!(
                "việc '{name}' đang có {other} sửa; mỗi lúc chỉ một agent có quyền sửa trong một việc, \
                 hãy chờ (wait_task). Agent chỉ đọc như reviewer thì giao song song được"
            );
        }
    }
    if !Path::new(&ws.path).exists() {
        bail!("{} của việc '{name}' không còn ở {}", if ws.mode == "direct" { "repo" } else { "worktree" }, ws.path);
    }
    if ws.mode == "direct" {
        engine.ensure_direct_on_base(&ws).await?;
    }
    if ws.status == "ready" {
        // Có người sửa tiếp sau khi đã xin merge: quay về trạng thái đang làm.
        engine.set_status(&ws.id, "open", None).await?;
    }
    Ok((ws, guard))
}

impl Engine {
    /// Các team mẫu dựng sẵn chồng với team của người dùng, đọc lại mỗi lần để sửa file là thấy ngay.
    pub fn team_templates(&self) -> Result<Vec<TeamTemplate>> {
        Ok(self.teams_with_source()?.into_iter().map(|(t, _)| t).collect())
    }

    pub fn team_template(&self, slug: &str) -> Result<Option<TeamTemplate>> {
        Ok(self.team_templates()?.into_iter().find(|t| t.slug == slug))
    }

    /// Đọc `projects/` nhưng chưa kiểm team gắn vào (dùng khi chỉ cần danh sách project).
    pub(crate) fn load_projects(&self) -> Result<Vec<ProjectDef>> {
        ProjectDef::load_dir(&self.cfg.projects_dir)
    }

    /// Các project, đã kiểm mọi team gắn vào có file mẫu và hợp với repo. Lỗi nêu rõ project hỏng.
    pub fn projects(&self) -> Result<Vec<ProjectDef>> {
        let projects = self.load_projects()?;
        let templates = self.team_templates()?;
        for p in &projects {
            p.check_teams(&templates).with_context(|| format!("project '{}' không hợp lệ", p.slug))?;
        }
        Ok(projects)
    }

    pub fn project(&self, slug: &str) -> Result<Option<ProjectDef>> {
        Ok(self.projects()?.into_iter().find(|p| p.slug == slug))
    }

    /// Thư mục báo cáo do app quản lý của project: `work/<project>`.
    pub fn report_dir(&self, project: &str) -> PathBuf {
        self.cfg.work_dir.join(project)
    }

    /// Team mẫu phải được gắn vào project, trả về bản đọc từ `teams/`.
    pub(crate) fn attached_template(&self, project: &ProjectDef, slug: &str) -> Result<TeamTemplate> {
        if !project.teams.iter().any(|t| t == slug) {
            bail!("team '{slug}' chưa gắn vào project '{}'", project.slug);
        }
        self.team_template(slug)?.with_context(|| format!("không có teams/{slug}.toml"))
    }

    /// Repo làm việc theo loại team: code → repo có sẵn của project; báo cáo → `work/<project>`.
    pub(crate) async fn repo_for(&self, project: &ProjectDef, kind: TeamKind) -> Result<TeamRepo> {
        match kind {
            TeamKind::Code => {
                let path = project
                    .repo
                    .as_ref()
                    .with_context(|| format!("project '{}' không có repo nên không chạy được team code", project.slug))?;
                TeamRepo::open_existing(path).await
            }
            TeamKind::Report => TeamRepo::ensure(self.report_dir(&project.slug)).await,
        }
    }

    /// Project và team mẫu của một việc (NULL → team mặc định của project).
    pub(crate) async fn workspace_context(&self, ws: &WorkspaceRow) -> Result<(ProjectDef, TeamTemplate)> {
        let project = self.project(&ws.team)?.with_context(|| format!("không có project '{}'", ws.team))?;
        let slug = ws.team_template.clone().unwrap_or_else(|| project.default_team().to_string());
        let template = self.team_template(&slug)?.with_context(|| format!("không có teams/{slug}.toml"))?;
        Ok((project, template))
    }

    /// Điền team mặc định của project cho hội thoại và việc cũ chưa có team mẫu.
    pub(crate) async fn backfill_team_templates(&self) -> Result<()> {
        for p in self.projects()? {
            for table in ["conversations", "workspaces"] {
                sqlx::query(&format!("UPDATE {table} SET team_template = ? WHERE team = ? AND team_template IS NULL"))
                    .bind(p.default_team())
                    .bind(&p.slug)
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    fn tasks_dir(&self, project: &str) -> PathBuf {
        self.cfg.work_dir.join(".tasks").join(project)
    }

    pub(crate) async fn set_status(&self, id: &str, status: &str, summary: Option<&str>) -> Result<()> {
        sqlx::query(
            "UPDATE workspaces SET status = ?, summary = COALESCE(?, summary), \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(status)
        .bind(summary)
        .bind(id)
        .execute(&self.pool)
        .await?;
        if let Some(ws) = self.workspace(id).await? {
            (self.sink)(StudioEvent::Workspace(ws));
        }
        Ok(())
    }

    /// Tạo việc rồi chuẩn bị worktree: chép file cục bộ (`copy_files`) và chạy `setup_command`.
    /// Setup lỗi thì việc vẫn được giữ; kết quả trả về để lead quyết định giao sửa hay dừng.
    pub(crate) async fn create_workspace(
        &self,
        project: &str,
        name: &str,
        base_branch: Option<&str>,
        created_by_run: Option<&str>,
        team_template: Option<&str>,
    ) -> Result<(WorkspaceRow, WorktreePrep)> {
        if self.workspace_by_name(project, name).await?.is_some() {
            bail!("project '{project}' đã có việc '{name}'; đặt tên khác");
        }
        let def = self.project(project)?.with_context(|| format!("không có project '{project}'"))?;
        let template = self.attached_template(&def, team_template.unwrap_or_else(|| def.default_team()))?;
        let repo = self.repo_for(&def, template.kind).await?;
        // Team báo cáo làm trong repo do app tạo: nhánh gốc luôn là `main`.
        let default_base = if template.kind == TeamKind::Code { def.base_branch.as_str() } else { "main" };
        let base = base_branch.unwrap_or(default_base);
        let task = repo.create_task(name, base, &self.tasks_dir(project)).await?;
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO workspaces (id, team, team_template, name, branch, path, base_branch, base_commit, created_by_run) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(project)
        .bind(&template.slug)
        .bind(name)
        .bind(&task.branch)
        .bind(task.path.to_string_lossy().to_string())
        .bind(base)
        .bind(&task.base_commit)
        .bind(created_by_run)
        .execute(&self.pool)
        .await?;
        let ws = self.workspace(&id).await?.context("vừa tạo việc mà không đọc lại được")?;
        (self.sink)(StudioEvent::Workspace(ws.clone()));

        // Từ đây việc đã có: lỗi chuẩn bị chỉ là cảnh báo, để lead không bị kẹt với một tên việc đã dùng.
        let mut prep = WorktreePrep::default();
        if template.kind == TeamKind::Code {
            if !def.copy_files.is_empty() {
                match studio_workspace::copy_local_files(&repo.root, &task.path, &def.copy_files).await {
                    Ok((copied, missing)) => (prep.copied_files, prep.missing_files) = (copied, missing),
                    Err(e) => prep.copy_error = Some(format!("{e:#}")),
                }
            }
            if let Some(command) = &def.setup_command {
                tracing::info!(workspace = %name, "chạy setup: {command}");
                let outcome = studio_workspace::run_setup(&task.path, command, SETUP_TIMEOUT).await;
                prep.setup = Some(outcome.unwrap_or_else(|e| studio_workspace::SetupOutcome {
                    command: command.clone(),
                    ok: false,
                    exit_code: None,
                    timed_out: false,
                    seconds: 0,
                    output_tail: Some(format!("{e:#}")),
                }));
            }
        }
        Ok((ws, prep))
    }

    pub async fn workspace(&self, id: &str) -> Result<Option<WorkspaceRow>> {
        Ok(sqlx::query_as::<_, WorkspaceRow>(&format!("SELECT {COLUMNS} FROM workspaces WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub(crate) async fn workspace_by_name(&self, team: &str, name: &str) -> Result<Option<WorkspaceRow>> {
        Ok(sqlx::query_as::<_, WorkspaceRow>(&format!("SELECT {COLUMNS} FROM workspaces WHERE team = ? AND name = ?"))
            .bind(team)
            .bind(name)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn list_workspaces(&self, team: Option<&str>) -> Result<Vec<WorkspaceRow>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM workspaces WHERE (?1 IS NULL OR team = ?1) ORDER BY created_at DESC LIMIT 100"
        );
        Ok(sqlx::query_as::<_, WorkspaceRow>(&sql).bind(team).fetch_all(&self.pool).await?)
    }

    pub async fn workspace_diff(&self, id: &str) -> Result<WorkspaceDiff> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        if !Path::new(&ws.path).exists() {
            bail!("worktree của việc '{}' không còn (việc đã {})", ws.name, ws.status);
        }
        let (stat, patch) = if ws.mode == "direct" {
            // Phần của việc trong repo của người dùng: file đã theo dõi khác điểm bắt đầu cộng file mới (trừ file có sẵn của họ).
            let scope = self.direct_scope(&ws, self.workspace_keep_out(&ws).await?).await?;
            studio_workspace::direct_diff(Path::new(&ws.path), &ws.base_commit, &scope).await?
        } else {
            studio_workspace::diff_since(Path::new(&ws.path), &ws.base_commit).await?
        };
        let (patch, truncated) = studio_workspace::files::truncate_patch(patch);
        Ok(WorkspaceDiff { stat, patch, truncated })
    }

    /// Tool `request_merge`: chỉ nhận khi cổng (gate) qua, tức test và review áp dụng đúng bản code hiện tại.
    /// `caller_run` là lượt của lead đang gọi: không tính nó là lượt đang chạy.
    pub(crate) async fn mark_ready(&self, team: &str, name: &str, summary: &str, caller_run: &str) -> Result<WorkspaceRow> {
        let ws = self.workspace_by_name(team, name).await?.with_context(|| format!("không có việc '{name}'"))?;
        if ws.status != "open" && ws.status != "ready" {
            bail!("việc '{name}' đã {}", ws.status);
        }
        let gate = self.gate(&ws, Some(caller_run)).await?;
        if !gate.ok {
            bail!(
                "chưa xin merge được việc '{name}', còn thiếu:\n- {}\nLàm đủ các mục trên rồi gọi lại request_merge.",
                gate.missing.join("\n- ")
            );
        }
        self.set_status(&ws.id, "ready", Some(summary)).await?;
        Ok(self.workspace(&ws.id).await?.unwrap_or(ws))
    }
}
