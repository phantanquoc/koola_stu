//! Việc (workspace): một nhánh `studio/<tên>` và worktree riêng trong repo làm việc của project.
//!
//! Team code làm trên repo của project; team báo cáo làm trong thư mục `work/<project>` do app quản lý.
//! Agent tạo việc, sửa trong worktree, rồi `request_merge`. Chỉ người dùng (qua app) mới
//! merge vào nhánh gốc hoặc huỷ việc. Studio không bao giờ push.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;
use studio_core::{AgentDef, ProjectDef, TeamKind, TeamTemplate};
use studio_workspace::TeamRepo;

use crate::gate::Declared;
use crate::testrun::{HeadWait, list_ids};
use crate::{Engine, StudioEvent};

/// Trần thời gian cho `setup_command` (cài thư viện lần đầu có thể lâu).
pub(crate) const SETUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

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

impl WorktreePrep {
    /// Lý do chuẩn bị chưa xong (chép file cục bộ lỗi hoặc lệnh setup lỗi); `None` khi worktree đã sẵn sàng.
    /// File không thấy trong repo chính chỉ là cảnh báo, không tính là lỗi.
    pub fn failure(&self) -> Option<String> {
        if let Some(e) = &self.copy_error {
            return Some(format!("chép file cục bộ lỗi: {e}"));
        }
        let setup = self.setup.as_ref().filter(|s| !s.ok)?;
        let how = if setup.timed_out { " (quá giờ)".to_string() } else { setup.exit_code.map(|c| format!(" (mã {c})")).unwrap_or_default() };
        let tail = setup.output_tail.as_deref().map(str::trim).filter(|t| !t.is_empty());
        Some(match tail {
            Some(t) => format!("lệnh setup `{}` lỗi{how}. Phần cuối log:\n{t}", setup.command),
            None => format!("lệnh setup `{}` lỗi{how}", setup.command),
        })
    }
}

pub(crate) const MAX_COMMIT_TITLE: usize = 100;

/// `commit_title` của `request_merge`: một dòng, đã cắt khoảng trắng đầu cuối, tối đa 100 ký tự. Rỗng thì coi như không đặt.
pub(crate) fn validate_commit_title(raw: &str) -> Result<Option<String>> {
    let title = raw.trim();
    if title.is_empty() {
        return Ok(None);
    }
    if title.contains(['\n', '\r']) {
        bail!("'commit_title' phải là một dòng; phần mô tả dài hơn đưa vào 'summary'");
    }
    let n = title.chars().count();
    if n > MAX_COMMIT_TITLE {
        bail!("'commit_title' tối đa {MAX_COMMIT_TITLE} ký tự (hiện {n}); viết ngắn lại");
    }
    Ok(Some(title.to_string()))
}

pub(crate) const MAX_REMOVED_REASON: usize = 200;

/// Một test mà lead khai báo là việc đã XOÁ hoặc ĐỔI TÊN có chủ đích (xem `request_merge.removed_tests`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedTest {
    /// Mã thô đúng như engine liệt kê ở danh sách test bị mất (tên thô của baseline).
    pub test: String,
    /// Một dòng, tối đa `MAX_REMOVED_REASON` ký tự.
    pub reason: String,
}

/// Đọc `workspaces.removed_tests_json`: NULL hoặc JSON hỏng coi như không có khai báo.
pub(crate) fn parse_removed_tests(json: Option<&str>) -> Vec<RemovedTest> {
    json.and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
}

fn ser_removed_tests<S: serde::Serializer>(json: &Option<String>, s: S) -> std::result::Result<S::Ok, S::Error> {
    match json {
        None => s.serialize_none(),
        Some(j) => s.serialize_some(&parse_removed_tests(Some(j))),
    }
}

/// `removed_tests` của `request_merge`: mảng đối tượng `{test, reason}` đúng hai khoá; `test` không rỗng và không trùng; `reason` đã cắt
/// khoảng trắng đầu cuối, không rỗng, một dòng, tối đa 200 ký tự. Thiếu hoặc `null` coi như không khai báo. Lỗi nêu đúng mục sai.
pub(crate) fn validate_removed_tests(raw: Option<&Value>) -> Result<Vec<RemovedTest>> {
    let items = match raw {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => bail!("'removed_tests' phải là mảng các đối tượng {{\"test\", \"reason\"}}"),
    };
    let mut out: Vec<RemovedTest> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let n = i + 1;
        let Some(obj) = item.as_object() else { bail!("'removed_tests' mục {n}: phải là đối tượng {{\"test\", \"reason\"}}") };
        if let Some(k) = obj.keys().find(|k| *k != "test" && *k != "reason") {
            bail!("'removed_tests' mục {n}: không có khoá '{k}' (chỉ nhận 'test' và 'reason')");
        }
        let test = match obj.get("test") {
            Some(Value::String(t)) if !t.is_empty() => t.clone(),
            _ => bail!("'removed_tests' mục {n}: thiếu 'test' (mã test thô, đúng như danh sách test biến mất của engine)"),
        };
        let reason = match obj.get("reason") {
            Some(Value::String(r)) => r.trim(),
            _ => bail!("'removed_tests' mục {n} (test \"{test}\"): thiếu 'reason'"),
        };
        if reason.is_empty() {
            bail!("'removed_tests' mục {n} (test \"{test}\"): 'reason' không được rỗng; nêu vì sao test bị xoá hoặc đổi tên");
        }
        if reason.contains(['\n', '\r']) {
            bail!("'removed_tests' mục {n} (test \"{test}\"): 'reason' phải là một dòng");
        }
        let len = reason.chars().count();
        if len > MAX_REMOVED_REASON {
            bail!("'removed_tests' mục {n} (test \"{test}\"): 'reason' tối đa {MAX_REMOVED_REASON} ký tự (hiện {len}); viết ngắn lại");
        }
        if out.iter().any(|d| d.test == test) {
            bail!("'removed_tests' mục {n}: test \"{test}\" bị khai báo hai lần");
        }
        out.push(RemovedTest { test, reason: reason.to_string() });
    }
    Ok(out)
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
    /// worktree; `direct` chỉ còn ở việc cũ (lịch sử, không thao tác được)
    pub mode: String,
    /// Các file đang xung đột sau khi cập nhật từ nhánh gốc; NULL khi không có xung đột.
    pub conflict_files: Option<Json<Vec<String>>>,
    /// Việc đã merge hoặc huỷ nhưng worktree/nhánh chưa dọn xong.
    pub cleanup_pending: bool,
    /// Lúc copy_files và setup_command chạy xong êm; NULL = chưa chuẩn bị xong (duyệt lại sẽ chuẩn bị lại).
    pub prepared_at: Option<String>,
    /// Tiêu đề commit gộp do lead đặt lúc request_merge; NULL thì dùng tiêu đề kế hoạch.
    pub commit_title: Option<String>,
    /// Test bị xoá/đổi tên có chủ đích do lead khai báo lúc `request_merge` (JSON thô; ra giao diện thành mảng `removed_tests`).
    /// Chỉ có hiệu lực khi `removed_tests_commit` đúng bằng HEAD hiện tại (xem `declared_at`).
    #[serde(rename = "removed_tests", serialize_with = "ser_removed_tests")]
    pub removed_tests_json: Option<String>,
    /// HEAD lúc khai báo.
    pub removed_tests_commit: Option<String>,
}

impl WorkspaceRow {
    /// Khai báo đã lưu, chỉ khi chúng được đưa ra đúng ở `head` (HEAD hiện tại); khác commit thì bỏ qua.
    pub(crate) fn declared_at(&self, head: Option<&str>) -> Vec<RemovedTest> {
        match (head, self.removed_tests_commit.as_deref()) {
            (Some(h), Some(c)) if h == c => parse_removed_tests(self.removed_tests_json.as_deref()),
            _ => Vec::new(),
        }
    }

    /// Có khai báo đã lưu (bất kể commit nào).
    pub(crate) fn has_stored_declarations(&self) -> bool {
        !parse_removed_tests(self.removed_tests_json.as_deref()).is_empty()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceDiff {
    pub stat: String,
    pub patch: String,
    pub truncated: bool,
}

const COLUMNS: &str = "id, team, team_template, name, branch, path, base_branch, base_commit, status, summary, \
     created_by_run, merge_commit, created_at, updated_at, mode, conflict_files, cleanup_pending, \
     prepared_at, commit_title, removed_tests_json, removed_tests_commit";

/// Việc cũ chế độ sửa trực tiếp (`mode = 'direct'`) chỉ còn là lịch sử: `path` của nó là repo của người dùng nên KHÔNG thao tác
/// nào được phép chạy git hay xoá gì ở đó. Gọi ở đầu mọi hàm vòng đời nhận mã việc.
pub(crate) fn ensure_not_legacy_direct(ws: &WorkspaceRow) -> Result<()> {
    if ws.mode == "direct" {
        bail!("việc '{}' là việc sửa trực tiếp cũ, chỉ còn là lịch sử; không thao tác được nữa", ws.name);
    }
    Ok(())
}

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
            s.push_str(&format!(
                "- Việc '{}' trên nhánh {}, tách từ {} tại commit {}. Mọi thay đổi chỉ nằm trong thư mục làm việc này.\n",
                w.name,
                w.branch,
                w.base_branch,
                &w.base_commit[..w.base_commit.len().min(10)]
            ));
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
        if let Some(cmd) = &project.setup_command {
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
    s.push_str("- Không push, không merge, không đổi nhánh: người dùng sẽ duyệt và merge trong app.");
    s
}

/// Mở việc cho một lượt chạy mới. Việc phải còn mở. Mỗi lúc chỉ MỘT agent có quyền sửa
/// (sửa file hoặc chạy lệnh) làm trong một việc; agent chỉ đọc (như reviewer) chạy song song được.
///
/// Trả kèm khoá của project đang giữ. Người gọi PHẢI giữ nó tới khi dòng `runs` của lượt mới đã được ghi, để Merge, Huỷ và Cập nhật
/// (cũng lấy khoá này) không chen vào giữa lúc kiểm và lúc lượt chạy bắt đầu; lượt đang chạy thì không bao giờ giữ khoá.
/// Việc cũ chế độ sửa trực tiếp (chỉ còn là lịch sử) bị từ chối.
pub(crate) async fn open_for_run(
    engine: &Engine,
    team: &str,
    name: &str,
    agent: &AgentDef,
) -> Result<(WorkspaceRow, tokio::sync::OwnedMutexGuard<()>)> {
    let ws = engine.workspace_by_name(team, name).await?.with_context(|| {
        format!("team '{team}' không có việc '{name}'; tạo bằng create_workspace trước")
    })?;
    // Chờ khoá rồi đọc lại: trong lúc chờ, Merge hoặc Huỷ có thể đã chốt việc.
    // Merge kiểm "không còn lượt chạy" rồi ghi `merged` dưới cùng khoá này, nên không lượt nào chen vào giữa;
    // việc đã merge thì lượt đến sau bị từ chối ngay dưới đây.
    // Agent có quyền sửa sắp đổi worktree: lấy khoá và tắt việc nền chạy test (xem `lock_and_quiesce`) TRƯỚC khi ghi dòng lượt chạy. Agent
    // chỉ đọc chỉ cần khoá.
    let guard = if agent.can_modify() { engine.lock_and_quiesce(team, &ws.id).await? } else { engine.project_lock(team).await };
    // Việc đang được chuẩn bị (chép file, setup, baseline) thì worktree chưa sẵn sàng và đang có bên khác giữ: từ chối cả agent chỉ đọc.
    engine.ensure_not_preparing(&ws.id).await?;
    let ws = engine.workspace(&ws.id).await?.with_context(|| format!("việc '{name}' không còn"))?;
    ensure_not_legacy_direct(&ws)?;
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
        bail!("worktree của việc '{name}' không còn ở {}", ws.path);
    }
    // Chỉ agent có quyền sửa mới đưa việc từ chờ merge về đang làm; agent chỉ đọc (reviewer) đọc mà không đổi trạng thái.
    if ws.status == "ready" && agent.can_modify() {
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
        let (ws, prep, _preparing) = self.create_workspace_preparing(project, name, base_branch, created_by_run, team_template).await?;
        Ok((ws, prep))
    }

    /// Như `create_workspace` nhưng trả cả dấu "đang chuẩn bị" (xem `mark_preparing`), được đặt ngay khi việc có trong DB và còn nguyên
    /// qua bước chép file và setup: người gọi giữ nó tiếp qua baseline để không thao tác nào khác đụng worktree tới khi chuẩn bị xong.
    pub(crate) async fn create_workspace_preparing(
        &self,
        project: &str,
        name: &str,
        base_branch: Option<&str>,
        created_by_run: Option<&str>,
        team_template: Option<&str>,
    ) -> Result<(WorkspaceRow, WorktreePrep, crate::testrun::PreparingGuard)> {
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
        let preparing = self.mark_preparing(&id);
        let ws = self.workspace(&id).await?.context("vừa tạo việc mà không đọc lại được")?;
        (self.sink)(StudioEvent::Workspace(ws.clone()));

        // Từ đây việc đã có: lỗi chuẩn bị không làm mất việc (để lead không bị kẹt với một tên việc đã dùng); `prepared_at` còn NULL
        // nên duyệt lại sẽ chuẩn bị lại.
        let prep = self.prepare_workspace(&ws).await?;
        let ws = self.workspace(&id).await?.unwrap_or(ws);
        Ok((ws, prep, preparing))
    }

    /// Chuẩn bị worktree của việc: chép file cục bộ (`copy_files`) rồi chạy `setup_command` (team code). Đặt `prepared_at` CHỈ khi cả hai
    /// xong êm; lỗi thì để NULL và trả về trong `WorktreePrep` (xem `WorktreePrep::failure`) để người gọi quyết định. Chạy lại được:
    /// duyệt một việc có sẵn mà `prepared_at` còn NULL sẽ gọi lại hàm này.
    pub(crate) async fn prepare_workspace(&self, ws: &WorkspaceRow) -> Result<WorktreePrep> {
        ensure_not_legacy_direct(ws)?;
        let def = self.project(&ws.team)?.with_context(|| format!("không có project '{}'", ws.team))?;
        let slug = ws.team_template.clone().unwrap_or_else(|| def.default_team().to_string());
        let template = self.attached_template(&def, &slug)?;
        let worktree = Path::new(&ws.path);
        let mut prep = WorktreePrep::default();
        if template.kind == TeamKind::Code {
            let repo = self.repo_for(&def, template.kind).await?;
            if !def.copy_files.is_empty() {
                match studio_workspace::copy_local_files(&repo.root, worktree, &def.copy_files).await {
                    Ok((copied, missing)) => (prep.copied_files, prep.missing_files) = (copied, missing),
                    Err(e) => prep.copy_error = Some(format!("{e:#}")),
                }
            }
            if let Some(command) = &def.setup_command {
                tracing::info!(workspace = %ws.name, "chạy setup: {command}");
                let outcome = studio_workspace::run_setup(worktree, command, SETUP_TIMEOUT).await;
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
        if prep.failure().is_none() {
            sqlx::query(
                "UPDATE workspaces SET prepared_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
            )
            .bind(&ws.id)
            .execute(&self.pool)
            .await?;
            self.emit_workspace(&ws.id).await;
        }
        Ok(prep)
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
        ensure_not_legacy_direct(&ws)?;
        if !Path::new(&ws.path).exists() {
            bail!("worktree của việc '{}' không còn (việc đã {})", ws.name, ws.status);
        }
        let (stat, patch) = studio_workspace::diff_since(Path::new(&ws.path), &ws.base_commit).await?;
        let (patch, truncated) = studio_workspace::files::truncate_patch(patch);
        Ok(WorkspaceDiff { stat, patch, truncated })
    }

    /// Tool `request_merge`: chỉ nhận khi cổng (gate) qua, tức review áp dụng đúng bản code hiện tại và engine đã chạy test cho đúng
    /// bản code đó mà không có test nào hỏng thêm so với nhánh gốc. Đảm bảo có lần chạy test cho HEAD (chờ lần đang chạy hoặc tự
    /// bắt đầu, tối đa `MAX_WAIT`). `caller_run` là lượt của lead đang gọi: không tính nó là lượt đang chạy.
    ///
    /// `removed_tests`: test qua ở nhánh gốc mà việc cố ý xoá/đổi tên (xem `validate_removed_tests`). Chỉ miễn được test BỊ MẤT, và chỉ ở
    /// đúng HEAD hiện tại; mục khai báo không nằm trong danh sách test bị mất của lần chạy HEAD thì bị từ chối. Thứ tự: kiểm cú pháp →
    /// đảm bảo lần chạy HEAD → xét cổng với khai báo ứng viên → kiểm khai báo thừa → rồi MỚI ghi tiêu đề, khai báo và trạng thái. Lỗi ở
    /// bất kỳ bước nào thì việc giữ nguyên, không ghi gì.
    pub(crate) async fn mark_ready(
        self: &Arc<Self>,
        team: &str,
        name: &str,
        summary: &str,
        commit_title: Option<&str>,
        removed_tests: Option<&Value>,
        caller_run: &str,
    ) -> Result<WorkspaceRow> {
        // Kiểm cú pháp TRƯỚC mọi thứ khác: sai thì việc giữ nguyên trạng thái, lead sửa rồi gọi lại.
        let commit_title = commit_title.map(validate_commit_title).transpose()?.flatten();
        let declared = validate_removed_tests(removed_tests)?;
        let ws = self.workspace_by_name(team, name).await?.with_context(|| format!("không có việc '{name}'"))?;
        ensure_not_legacy_direct(&ws)?;
        if ws.status != "open" && ws.status != "ready" {
            bail!("việc '{name}' đã {}", ws.status);
        }
        if let HeadWait::StillRunning = self.ensure_head_run(&ws.id).await? {
            bail!(
                "test của việc '{name}' đang chạy chưa xong; gọi lại request_merge sau (tối đa {} giây mỗi lần chờ).",
                self.test_wait().as_secs()
            );
        }
        let gate = self.gate_with(&ws, Some(caller_run), Declared::Candidate(&declared)).await?;
        // Khai báo phải khớp một test đang bị mất ở lần chạy HEAD. Chưa biết danh sách đó (chưa có kết quả xong cho HEAD) thì cổng đã chặn.
        let missing_now: Option<&[String]> = match &gate.test_run {
            Some(t) if t.current && (t.status == "passed" || t.status == "failed") => Some(&t.missing),
            None if !gate.test_required => Some(&[]),
            _ => None,
        };
        let unknown: Vec<&str> = missing_now
            .map(|m| declared.iter().filter(|d| !m.contains(&d.test)).map(|d| d.test.as_str()).collect())
            .unwrap_or_default();
        if !gate.ok || !unknown.is_empty() {
            let mut message = if gate.ok {
                format!("chưa xin merge được việc '{name}':")
            } else {
                format!(
                    "chưa xin merge được việc '{name}', còn thiếu:\n- {}\nLàm đủ các mục trên rồi gọi lại request_merge.",
                    gate.missing.join("\n- ")
                )
            };
            if !unknown.is_empty() {
                message.push_str(&format!(
                    "\n\n'removed_tests' có {} mục không phải test đang biến mất ở lần chạy test của bản code này (gõ sai mã, hoặc test không biến mất; test mới hỏng thì không khai báo được):",
                    unknown.len()
                ));
                for t in &unknown {
                    message.push_str(&format!("\n  - {t}"));
                }
                message.push_str("\nChỉ khai báo các mã chép đúng từng ký tự từ danh sách test biến mất; bỏ các mục trên rồi gọi lại request_merge.");
            }
            if let Some(run) = gate.test_run.as_ref().filter(|r| r.blocking()) {
                message.push_str(&blocking_detail(run, &declared));
            }
            bail!("{message}");
        }
        // Ghi một lần, chỉ khi mọi bước trên đã qua. Lần xin sau không nêu tiêu đề thì giữ tiêu đề đã đặt trước đó; khai báo thì LUÔN thay
        // thế (không khai báo = NULL), gắn với HEAD đã được cổng xét.
        let (json, commit) = if declared.is_empty() {
            (None, None)
        } else {
            (Some(serde_json::to_string(&declared).context("không mã hoá được removed_tests")?), gate.head.clone())
        };
        // MỘT câu UPDATE duy nhất cho tiêu đề, khai báo, trạng thái và tóm tắt (cùng cột với `set_status`): hoặc ghi hết hoặc không ghi gì.
        // Chỉ ghi khi việc vẫn còn mở: việc bị huỷ/merge trong lúc xét cổng thì không được lật lại thành `ready`.
        let written = sqlx::query(
            "UPDATE workspaces SET commit_title = COALESCE(?, commit_title), removed_tests_json = ?, removed_tests_commit = ?, \
             status = 'ready', summary = COALESCE(?, summary), updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE id = ? AND status IN ('open', 'ready')",
        )
        .bind(&commit_title)
        .bind(&json)
        .bind(&commit)
        .bind(Some(summary))
        .bind(&ws.id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if written == 0 {
            let now = self.workspace(&ws.id).await?.map_or_else(|| "không còn".to_string(), |w| format!("đã {}", w.status));
            bail!("việc '{}' {now} trong lúc xét cổng, không xin merge được nữa", ws.name);
        }
        let updated = self.workspace(&ws.id).await?;
        if let Some(w) = &updated {
            (self.sink)(StudioEvent::Workspace(w.clone()));
        }
        Ok(updated.unwrap_or(ws))
    }
}

/// Chi tiết lần chạy test đang chặn: tối đa `MAX_LISTED` mã test hỏng mới và test bị mất CHƯA khai báo (`declared` là các khai báo đang xét),
/// kèm 2000 ký tự cuối của đầu ra.
fn blocking_detail(run: &crate::TestRunView, declared: &[RemovedTest]) -> String {
    let mut s = String::new();
    let undeclared: Vec<String> = run.missing.iter().filter(|m| !declared.iter().any(|d| d.test == **m)).cloned().collect();
    let (absent, skipped) = crate::gate::split_skipped(run, &undeclared);
    for part in [
        list_ids("Test mới hỏng", &run.new_failures),
        list_ids("Test từng qua ở nhánh gốc nay biến mất mà chưa khai báo", &absent),
        list_ids("Test từng qua ở nhánh gốc nay bị bỏ qua ở HEAD mà chưa khai báo", &skipped),
    ]
    .into_iter()
    .flatten()
    {
        s.push_str("\n\n");
        s.push_str(&part);
    }
    if let Some(tail) = run.output_tail.as_deref().filter(|t| !t.trim().is_empty()) {
        s.push_str("\n\nĐầu ra test (phần cuối):\n");
        s.push_str(tail);
    }
    s
}
