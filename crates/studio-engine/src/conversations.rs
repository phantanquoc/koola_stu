//! Chat với leader bot: hội thoại, kế hoạch và bước duyệt kế hoạch.
//!
//! Một hội thoại là một phiên Agent SDK của lead, nối tiếp qua nhiều lượt. Lượt `chat` chỉ được
//! đọc code, trò chuyện và gọi `propose_plan`: engine cắt hẳn tool giao việc khỏi quyền MCP của
//! lượt đó, không chỉ dặn trong prompt. Khi người dùng duyệt kế hoạch (hoặc team ở nấc tự động 2
//! tự duyệt), engine tạo việc theo kế hoạch rồi mở lượt `execute` nối tiếp đúng phiên, lúc này lead
//! mới có tool giao việc.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;
use studio_core::{AgentDef, ProjectDef, STUDIO_TOOL_PREFIX, SessionSpec, TeamKind, TeamTemplate, is_modifying_tool};

use crate::workspaces::WorktreePrep;
use crate::{Caller, Engine, RunExtras, StartRun, StartedRun, StudioEvent, WorkspaceRow};

const DEFAULT_TITLE: &str = "Hội thoại mới";

/// Tool studio của lượt chat: chỉ đọc và đề xuất kế hoạch.
const CHAT_TOOLS: &[&str] = &["list_team", "list_workspaces", "workspace_diff", "propose_plan"];
/// Tool studio của lượt thực hiện. Không có `create_workspace`: engine đã tạo việc theo kế hoạch.
const EXECUTE_TOOLS: &[&str] = &["list_team", "list_workspaces", "assign_task", "wait_task", "workspace_diff", "request_merge"];

/// Trần chi phí của một lượt chat: lead chỉ đọc code và trò chuyện.
const CHAT_BUDGET_USD: f64 = 3.0;
/// Trần chi phí riêng của lead trong lượt thực hiện; mỗi lượt con còn có trần riêng.
const EXECUTE_BUDGET_USD: f64 = 5.0;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ConversationRow {
    pub id: String,
    /// Mã project.
    pub team: String,
    /// Mã team mẫu của hội thoại; NULL ở dữ liệu cũ chưa được điền lại (hiểu là team mặc định của project).
    pub team_template: Option<String>,
    pub title: String,
    pub session_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Nội dung kế hoạch, đúng theo input của tool `propose_plan`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanBody {
    pub title: String,
    pub goal: String,
    /// Tên việc (nhánh `studio/<tên>`). Trùng một việc đang mở thì team làm tiếp trên việc đó.
    pub workspace: String,
    pub steps: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub risks: Vec<String>,
    /// low | medium | high
    pub risk_level: String,
}

impl PlanBody {
    fn validate(&self) -> Result<()> {
        let filled = |v: &[String]| v.iter().any(|s| !s.trim().is_empty());
        if self.title.trim().is_empty() || self.goal.trim().is_empty() {
            bail!("kế hoạch cần 'title' và 'goal'");
        }
        if !studio_workspace::valid_task_name(&self.workspace) {
            bail!("'workspace' chỉ gồm chữ thường, số và '-', tối đa 60 ký tự: {:?}", self.workspace);
        }
        if !filled(&self.steps) || !filled(&self.acceptance_criteria) {
            bail!("kế hoạch cần ít nhất một bước ('steps') và một tiêu chí nghiệm thu ('acceptance_criteria')");
        }
        if !matches!(self.risk_level.as_str(), "low" | "medium" | "high") {
            bail!("'risk_level' chỉ nhận low, medium hoặc high");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct PlanRow {
    pub id: String,
    pub conversation_id: String,
    pub version: i64,
    /// proposed | approved | superseded
    pub status: String,
    pub body: Json<PlanBody>,
    pub created_by_run: Option<String>,
    pub approved_at: Option<String>,
    /// user | auto
    pub approved_by: Option<String>,
    pub execution_run: Option<String>,
    pub workspace_id: Option<String>,
    pub created_at: String,
}

/// Một lượt của lead trong hội thoại (bản rút gọn của `RunRow`).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TurnRow {
    pub id: String,
    /// chat | execute
    pub turn: String,
    pub user_message: Option<String>,
    pub status: String,
    pub result: Option<String>,
    pub error: Option<String>,
    pub cost_usd: Option<f64>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConversationDetail {
    pub conversation: ConversationRow,
    pub turns: Vec<TurnRow>,
    pub plans: Vec<PlanRow>,
}

const CONVERSATION_COLUMNS: &str = "id, team, team_template, title, session_id, created_at, updated_at";

const PLAN_COLUMNS: &str = "id, conversation_id, version, status, body, created_by_run, approved_at, approved_by, \
     execution_run, workspace_id, created_at";

/// Tool cho một lượt của lead: tool có sẵn nhưng bỏ mọi tool sửa file/chạy lệnh, cộng đúng bộ tool studio của lượt.
fn turn_tools(lead: &AgentDef, studio: &[&str]) -> Vec<String> {
    lead.tools
        .iter()
        .filter(|t| !t.starts_with(STUDIO_TOOL_PREFIX) && !is_modifying_tool(t))
        .cloned()
        .chain(studio.iter().map(|t| format!("{STUDIO_TOOL_PREFIX}{t}")))
        .collect()
}

fn title_from(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(DEFAULT_TITLE);
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    title
}

fn prep_note(prep: &WorktreePrep) -> String {
    let mut s = String::new();
    if let Some(setup) = &prep.setup {
        if setup.ok {
            s.push_str(&format!("- Worktree đã chạy xong `{}` ({} giây).\n", setup.command, setup.seconds));
        } else {
            s.push_str(&format!(
                "- Lệnh setup `{}` LỖI{}. Phần cuối log:\n{}\n  Lỗi do code hay thư viện của repo thì giao coder sửa trước; \
                 lỗi do môi trường (thiếu công cụ, mạng) thì dừng và báo người dùng.\n",
                setup.command,
                if setup.timed_out { " (quá giờ)".to_string() } else { setup.exit_code.map(|c| format!(" (mã {c})")).unwrap_or_default() },
                setup.output_tail.as_deref().unwrap_or("")
            ));
        }
    }
    if !prep.missing_files.is_empty() {
        s.push_str(&format!("- Không thấy các file cục bộ sau trong repo chính: {}.\n", prep.missing_files.join(", ")));
    }
    if let Some(e) = &prep.copy_error {
        s.push_str(&format!("- Chép file cục bộ lỗi: {e}\n"));
    }
    s
}

impl Engine {
    /// Project và team mẫu của hội thoại. Team bị gỡ khỏi project thì hội thoại cũ không dùng tiếp được.
    fn conversation_context(&self, conv: &ConversationRow) -> Result<(ProjectDef, TeamTemplate)> {
        let project = self
            .project(&conv.team)?
            .with_context(|| format!("không có project '{}'; thêm lại project hoặc mở hội thoại ở project khác", conv.team))?;
        let slug = conv.team_template.clone().unwrap_or_else(|| project.default_team().to_string());
        if !project.teams.contains(&slug) {
            bail!("Team '{slug}' đã gỡ khỏi project; mở hội thoại mới");
        }
        let template = self.attached_template(&project, &slug)?;
        Ok((project, template))
    }

    fn lead_of(&self, team: &TeamTemplate) -> Result<AgentDef> {
        self.agents()?
            .into_iter()
            .find(|a| a.name == team.lead)
            .with_context(|| format!("không có agents/{}.md (lead của team {})", team.lead, team.slug))
    }

    /// Tạo hội thoại với lead của một team mẫu trong project; bỏ trống thì dùng team mặc định (team đầu).
    pub async fn create_conversation(&self, project: &str, team_template: Option<&str>) -> Result<ConversationRow> {
        let def = self.project(project)?.with_context(|| format!("không có project '{project}'"))?;
        let template = self.attached_template(&def, team_template.unwrap_or_else(|| def.default_team()))?;
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO conversations (id, team, team_template, title) VALUES (?, ?, ?, ?)")
            .bind(&id)
            .bind(project)
            .bind(&template.slug)
            .bind(DEFAULT_TITLE)
            .execute(&self.pool)
            .await?;
        let row = self.conversation_row(&id).await?.context("vừa tạo hội thoại mà không đọc lại được")?;
        (self.sink)(StudioEvent::Conversation(row.clone()));
        Ok(row)
    }

    async fn conversation_row(&self, id: &str) -> Result<Option<ConversationRow>> {
        Ok(sqlx::query_as::<_, ConversationRow>(&format!("SELECT {CONVERSATION_COLUMNS} FROM conversations WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn list_conversations(&self, project: &str) -> Result<Vec<ConversationRow>> {
        Ok(sqlx::query_as::<_, ConversationRow>(&format!(
            "SELECT {CONVERSATION_COLUMNS} FROM conversations WHERE team = ? ORDER BY updated_at DESC LIMIT 100"
        ))
        .bind(project)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn conversation(&self, id: &str) -> Result<Option<ConversationDetail>> {
        let Some(conversation) = self.conversation_row(id).await? else {
            return Ok(None);
        };
        let turns = sqlx::query_as::<_, TurnRow>(
            "SELECT id, turn, user_message, status, result, error, cost_usd, started_at, finished_at \
             FROM runs WHERE conversation_id = ? ORDER BY started_at, rowid",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let plans = sqlx::query_as::<_, PlanRow>(&format!(
            "SELECT {PLAN_COLUMNS} FROM plans WHERE conversation_id = ? ORDER BY version"
        ))
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        Ok(Some(ConversationDetail { conversation, turns, plans }))
    }

    pub(crate) async fn plan(&self, id: &str) -> Result<Option<PlanRow>> {
        Ok(sqlx::query_as::<_, PlanRow>(&format!("SELECT {PLAN_COLUMNS} FROM plans WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    async fn latest_plan(&self, conversation_id: &str) -> Result<Option<PlanRow>> {
        Ok(sqlx::query_as::<_, PlanRow>(&format!(
            "SELECT {PLAN_COLUMNS} FROM plans WHERE conversation_id = ? ORDER BY version DESC LIMIT 1"
        ))
        .bind(conversation_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn ensure_turn_idle(&self, conversation_id: &str) -> Result<()> {
        let running: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE conversation_id = ? AND status = 'running'")
                .bind(conversation_id)
                .fetch_one(&self.pool)
                .await?;
        if running > 0 {
            bail!("lead đang làm trong hội thoại này; chờ xong hoặc bấm Dừng");
        }
        Ok(())
    }

    async fn touch(&self, conversation_id: &str) -> Result<()> {
        sqlx::query("UPDATE conversations SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
            .bind(conversation_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Phiên SDK cho lượt kế: nối tiếp nếu đã có lượt chạy xong (phiên chắc chắn đã được lưu),
    /// không thì mở phiên mới.
    async fn next_session(&self, conv: &ConversationRow) -> Result<SessionSpec> {
        if let Some(id) = &conv.session_id {
            let done: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE conversation_id = ? AND status = 'done'")
                .bind(&conv.id)
                .fetch_one(&self.pool)
                .await?;
            if done > 0 {
                return Ok(SessionSpec { id: id.clone(), resume: true });
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query("UPDATE conversations SET session_id = ? WHERE id = ?").bind(&id).bind(&conv.id).execute(&self.pool).await?;
        Ok(SessionSpec { id, resume: false })
    }

    /// Người dùng gửi một tin trong hội thoại: lead trả lời ở chế độ trao đổi và lập kế hoạch.
    pub async fn send_chat(self: &Arc<Self>, conversation_id: &str, text: &str) -> Result<StartedRun> {
        let text = text.trim();
        if text.is_empty() {
            bail!("tin nhắn trống");
        }
        let mut conv = self.conversation_row(conversation_id).await?.context("không có hội thoại này")?;
        let (project, team) = self.conversation_context(&conv)?;
        let lead = self.lead_of(&team)?;
        self.ensure_turn_idle(&conv.id).await?;

        if conv.title == DEFAULT_TITLE {
            conv.title = title_from(text);
            sqlx::query("UPDATE conversations SET title = ? WHERE id = ?").bind(&conv.title).bind(&conv.id).execute(&self.pool).await?;
        }
        self.touch(&conv.id).await?;
        if let Some(row) = self.conversation_row(&conv.id).await? {
            (self.sink)(StudioEvent::Conversation(row));
        }

        let mut preamble = String::from(
            "Chế độ: TRAO ĐỔI VÀ LẬP KẾ HOẠCH (lượt chat với người dùng trong app).\n\
             - Trả lời ngắn gọn bằng tiếng Việt. Đọc code (Read, Glob, Grep) khi cần để trả lời đúng.\n\
             - Yêu cầu chưa rõ thì hỏi lại, tối đa 3 câu hỏi cụ thể, rồi kết thúc lượt để người dùng trả lời.\n\
             - Đủ rõ để làm thì gọi `propose_plan` với kế hoạch đầy đủ, rồi kết thúc lượt bằng 1–2 câu tóm tắt. \
             Team chỉ bắt đầu sau khi kế hoạch được duyệt.\n\
             - Người dùng góp ý kế hoạch thì gọi `propose_plan` lại: bản mới thay bản cũ chưa duyệt.\n\
             - Trong chế độ này bạn không giao việc và không sửa code.\n",
        );
        if let Some(plan) = self.latest_plan(&conv.id).await? {
            let status = match plan.status.as_str() {
                "approved" => "đã duyệt",
                "superseded" => "đã bị thay",
                _ => "đang chờ duyệt",
            };
            preamble.push_str(&format!(
                "- Kế hoạch gần nhất trong hội thoại: v{} \"{}\" (việc '{}'), {status}.\n",
                plan.version, plan.body.title, plan.body.workspace
            ));
        }
        if project.autonomy >= 2 {
            preamble.push_str("- Team đang ở nấc tự động 2: kế hoạch bạn đề xuất sẽ tự được duyệt và team bắt đầu ngay khi lượt này kết thúc.\n");
        }

        let session = self.next_session(&conv).await?;
        self.spawn_run_with(
            StartRun {
                agent: team.lead.clone(),
                prompt: text.into(),
                team: Some(conv.team.clone()),
                team_template: None,
                runtime: None,
                max_budget_usd: Some(CHAT_BUDGET_USD),
                workspace: None,
            },
            None,
            RunExtras {
                tools: Some(turn_tools(&lead, CHAT_TOOLS)),
                session: Some(session),
                conversation_id: Some(conv.id.clone()),
                turn: Some("chat"),
                user_message: Some(text.into()),
                preamble: Some(preamble.trim_end().to_string()),
                team_template: Some(team.slug.clone()),
            },
        )
        .await
    }

    /// Tool `propose_plan`: lưu kế hoạch mới của hội thoại, bản chờ duyệt trước đó bị thay.
    /// Trả về kế hoạch và việc team có tự duyệt (nấc 2) hay không.
    pub(crate) async fn record_plan(self: &Arc<Self>, caller: &Caller, args: &Value) -> Result<(PlanRow, bool)> {
        let conv_id: Option<String> = sqlx::query_scalar("SELECT conversation_id FROM runs WHERE id = ?")
            .bind(&caller.run_id)
            .fetch_optional(&self.pool)
            .await?
            .flatten();
        let conv_id = conv_id.context("propose_plan chỉ dùng được trong hội thoại với người dùng")?;
        let body: PlanBody = serde_json::from_value(args.clone()).map_err(|e| anyhow!("kế hoạch sai dạng: {e}"))?;
        body.validate()?;

        let id = uuid::Uuid::new_v4().to_string();
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE plans SET status = 'superseded' WHERE conversation_id = ? AND status = 'proposed'")
            .bind(&conv_id)
            .execute(&mut *tx)
            .await?;
        let version: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) + 1 FROM plans WHERE conversation_id = ?")
            .bind(&conv_id)
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO plans (id, conversation_id, version, body, created_by_run) VALUES (?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&conv_id)
            .bind(version)
            .bind(Json(&body))
            .bind(&caller.run_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.touch(&conv_id).await?;
        let plan = self.plan(&id).await?.context("vừa lưu kế hoạch mà không đọc lại được")?;
        (self.sink)(StudioEvent::Plan(plan.clone()));

        // Nấc 2: duyệt thay người dùng khi lượt chat kết thúc êm (lead có thể còn sửa kế hoạch trong lượt).
        let auto = self.project(&caller.team)?.is_some_and(|p| p.autonomy >= 2);
        if auto {
            let engine = self.clone();
            let run_id = caller.run_id.clone();
            let plan_id = id.clone();
            tokio::spawn(async move {
                if let Ok(Some(outcome)) = engine.wait_for(&run_id, Duration::from_secs(3600)).await {
                    if outcome.status == "done" {
                        match engine.plan(&plan_id).await {
                            Ok(Some(p)) if p.status == "proposed" => {
                                if let Err(e) = engine.approve_plan(&plan_id, "auto").await {
                                    tracing::warn!(plan = %plan_id, "không tự duyệt được kế hoạch: {e:#}");
                                }
                            }
                            _ => {}
                        }
                    }
                }
            });
        }
        Ok((plan, auto))
    }

    /// Duyệt kế hoạch (người dùng bấm, hoặc `by = "auto"` ở nấc 2): tạo hoặc mở lại việc theo
    /// kế hoạch, rồi giao lead thực hiện trong cùng phiên hội thoại.
    pub async fn approve_plan(self: &Arc<Self>, plan_id: &str, by: &str) -> Result<StartedRun> {
        let plan = self.plan(plan_id).await?.context("không có kế hoạch này")?;
        if plan.status != "proposed" {
            bail!(
                "kế hoạch v{} {}",
                plan.version,
                if plan.status == "approved" { "đã được duyệt rồi" } else { "đã bị thay bằng bản mới hơn" }
            );
        }
        let conv = self.conversation_row(&plan.conversation_id).await?.context("không có hội thoại của kế hoạch")?;
        let (project, team) = self.conversation_context(&conv)?;
        let lead = self.lead_of(&team)?;
        self.ensure_turn_idle(&conv.id).await?;
        let body = &plan.body.0;

        // Tên việc trùng một việc đang mở: làm tiếp trên việc đó (sửa thêm). Không thì tạo việc mới
        // (team báo cáo: việc nằm trong thư mục work/<project>).
        let (ws, note): (WorkspaceRow, String) = match self.workspace_by_name(&conv.team, &body.workspace).await? {
            Some(ws) if ws.status == "open" || ws.status == "ready" => {
                let ws_team = ws.team_template.clone().unwrap_or_else(|| project.default_team().to_string());
                if ws_team != team.slug {
                    bail!("việc '{}' thuộc team '{ws_team}'; cần kế hoạch với tên việc khác", ws.name);
                }
                (ws, "- Đây là việc có sẵn: làm tiếp trên nhánh này.\n".into())
            }
            Some(ws) => bail!("việc '{}' đã {}; cần kế hoạch với tên việc khác", ws.name, ws.status),
            None => {
                let (ws, prep) = self
                    .create_workspace(&conv.team, &body.workspace, None, plan.created_by_run.as_deref(), Some(&team.slug))
                    .await?;
                (ws, prep_note(&prep))
            }
        };

        let marked = sqlx::query(
            "UPDATE plans SET status = 'approved', approved_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), \
             approved_by = ?, workspace_id = ? WHERE id = ? AND status = 'proposed'",
        )
        .bind(by)
        .bind(&ws.id)
        .bind(plan_id)
        .execute(&self.pool)
        .await?;
        if marked.rows_affected() != 1 {
            bail!("kế hoạch v{} vừa đổi trạng thái; tải lại hội thoại", plan.version);
        }

        let who = if by == "auto" { "tự duyệt ở nấc tự động 2" } else { "người dùng đã duyệt" };
        let plan_json = serde_json::to_string_pretty(body).unwrap_or_default();
        let (assign, summary) = match team.kind {
            TeamKind::Code => (
                "Giao coder kèm đủ bước, file và tiêu chí nghiệm thu; chờ xong; giao tester và reviewer song song",
                "thay đổi gì, kết quả test, kết luận review",
            ),
            TeamKind::Report => (
                "Giao các thành viên (xem list_team) kèm đủ bước, nguồn cần tra và tiêu chí nghiệm thu; chờ xong; \
                 giao người rà soát nếu team có",
                "kết quả gồm những file nào, nguồn đã dùng, kết luận rà soát",
            ),
        };
        let preamble = format!(
            "Chế độ: THỰC HIỆN KẾ HOẠCH v{v} ({who}).\n\
             - Việc '{name}' trên nhánh {branch} đã được tạo sẵn; KHÔNG tạo việc mới. Giao mọi việc kèm workspace '{name}'.\n\
             {note}\
             - {assign}; \
             sửa tối đa {rounds} vòng.\n\
             - Đạt mọi tiêu chí nghiệm thu thì gọi request_merge, tóm tắt gồm: {summary}, \
             và đối chiếu từng tiêu chí nghiệm thu.\n\
             - Phải đổi phạm vi đáng kể so với kế hoạch thì dừng, không request_merge, và giải thích để người dùng quyết.\n\
             Kế hoạch đã duyệt:\n{plan_json}",
            v = plan.version,
            name = ws.name,
            branch = ws.branch,
            rounds = team.max_review_rounds,
        );
        let label = if by == "auto" {
            format!("Tự duyệt kế hoạch v{} (nấc 2)", plan.version)
        } else {
            format!("Đã duyệt kế hoạch v{}", plan.version)
        };

        let session = self.next_session(&conv).await?;
        let started = self
            .spawn_run_with(
                StartRun {
                    agent: team.lead.clone(),
                    prompt: "Bắt đầu thực hiện kế hoạch đã duyệt.".into(),
                    team: Some(conv.team.clone()),
                    team_template: None,
                    runtime: None,
                    max_budget_usd: Some(EXECUTE_BUDGET_USD),
                    workspace: None,
                },
                None,
                RunExtras {
                    tools: Some(turn_tools(&lead, EXECUTE_TOOLS)),
                    session: Some(session),
                    conversation_id: Some(conv.id.clone()),
                    turn: Some("execute"),
                    user_message: Some(label),
                    preamble: Some(preamble),
                    team_template: Some(team.slug.clone()),
                },
            )
            .await;
        let started = match started {
            Ok(s) => s,
            Err(e) => {
                // Không chạy được: trả kế hoạch về trạng thái chờ để người dùng thử lại.
                sqlx::query("UPDATE plans SET status = 'proposed', approved_at = NULL, approved_by = NULL WHERE id = ?")
                    .bind(plan_id)
                    .execute(&self.pool)
                    .await?;
                return Err(e);
            }
        };
        sqlx::query("UPDATE plans SET execution_run = ? WHERE id = ?").bind(&started.id).bind(plan_id).execute(&self.pool).await?;
        self.touch(&conv.id).await?;
        if let Some(p) = self.plan(plan_id).await? {
            (self.sink)(StudioEvent::Plan(p));
        }
        Ok(started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_body_validation() {
        let ok = serde_json::json!({
            "title": "Thêm b", "goal": "cần b", "workspace": "them-b",
            "steps": ["tạo b.txt"], "acceptance_criteria": ["b.txt có chữ hai"], "risk_level": "low"
        });
        let body: PlanBody = serde_json::from_value(ok.clone()).unwrap();
        body.validate().unwrap();

        let mut bad = ok.clone();
        bad["workspace"] = "Sai Ten".into();
        assert!(serde_json::from_value::<PlanBody>(bad).unwrap().validate().is_err());
        let mut bad = ok.clone();
        bad["acceptance_criteria"] = serde_json::json!(["  "]);
        assert!(serde_json::from_value::<PlanBody>(bad).unwrap().validate().is_err());
        let mut bad = ok.clone();
        bad["risk_level"] = "thấp".into();
        assert!(serde_json::from_value::<PlanBody>(bad).unwrap().validate().is_err());
        let mut bad = ok;
        bad["la"] = "trường lạ".into();
        assert!(serde_json::from_value::<PlanBody>(bad).is_err(), "trường lạ phải bị từ chối");
    }

    #[test]
    fn title_is_first_line_capped() {
        assert_eq!(title_from("\n  thêm hàm rename\nchi tiết"), "thêm hàm rename");
        let long = "a".repeat(80);
        assert_eq!(title_from(&long).chars().count(), 61);
    }
}
