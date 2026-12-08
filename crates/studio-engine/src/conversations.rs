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

use crate::workspaces::{WorktreePrep, ensure_not_legacy_direct};
use crate::{Caller, Engine, RunExtras, StartRun, StartedRun, StudioEvent, WorkspaceRow};

const DEFAULT_TITLE: &str = "Hội thoại mới";

/// Số tiêu đề commit gần nhất của nhánh gốc đưa vào lời dặn đầu lượt thực hiện.
const RECENT_SUBJECTS: usize = 8;

/// Lỗi khi hội thoại đã có một lượt lead đang chạy.
pub(crate) const BUSY_MESSAGE: &str = "lead đang làm trong hội thoại này; chờ xong hoặc bấm Dừng";

/// Tool studio của lượt chat: chỉ đọc và đề xuất kế hoạch.
const CHAT_TOOLS: &[&str] = &["list_team", "list_workspaces", "workspace_diff", "propose_plan"];
/// Tool studio của lượt thực hiện. Không có `create_workspace`: engine đã tạo việc theo kế hoạch.
/// Team không có vai review thì lead tự báo review: xem `execute_tools`.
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
    /// Chỉ còn để đọc được kế hoạch cũ (có thể ghi `direct`); bị bỏ qua: mọi việc đều làm trong nhánh + worktree riêng.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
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
    /// proposed | approving | approved | superseded
    pub status: String,
    pub body: Json<PlanBody>,
    pub created_by_run: Option<String>,
    pub approved_at: Option<String>,
    /// user | auto
    pub approved_by: Option<String>,
    pub execution_run: Option<String>,
    pub workspace_id: Option<String>,
    pub created_at: String,
    /// Lý do lần duyệt gần nhất thất bại (kế hoạch quay về `proposed`); NULL khi chưa có lỗi hoặc đã duyệt xong.
    pub approve_error: Option<String>,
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
    /// Chi phí riêng của lượt lead (bằng `lead_cost_usd`); NULL khi không rõ.
    pub cost_usd: Option<f64>,
    pub started_at: String,
    pub finished_at: Option<String>,
    /// Chi phí riêng của lượt lead (không phải tổng tích luỹ của phiên SDK); NULL khi không rõ.
    #[sqlx(skip)]
    pub lead_cost_usd: Option<f64>,
    /// Tổng chi phí của mọi lượt chạy con cháu của lượt lead (qua `parent_run_id`), bỏ qua lượt không rõ chi phí.
    #[sqlx(skip)]
    pub members_cost_usd: f64,
    /// `lead_cost_usd` + `members_cost_usd`: chi phí của cả team cho lượt này.
    #[sqlx(skip)]
    pub team_cost_usd: f64,
    /// Số lượt đã kết thúc (kể cả lead) trong cây mà chi phí NULL: tổng trên là cận dưới khi số này > 0.
    #[sqlx(skip)]
    pub unknown_cost_runs: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConversationDetail {
    pub conversation: ConversationRow,
    pub turns: Vec<TurnRow>,
    pub plans: Vec<PlanRow>,
}

const CONVERSATION_COLUMNS: &str = "id, team, team_template, title, session_id, created_at, updated_at";

const PLAN_COLUMNS: &str = "id, conversation_id, version, status, body, created_by_run, approved_at, approved_by, \
     execution_run, workspace_id, created_at, approve_error";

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
    // Chuẩn bị lỗi (chép file, setup) làm hỏng việc duyệt ngay từ `approve_steps`: đến đây worktree đã sẵn sàng, chỉ còn cảnh báo.
    if let Some(setup) = prep.setup.as_ref().filter(|s| s.ok) {
        s.push_str(&format!("- Worktree đã chạy xong `{}` ({} giây).\n", setup.command, setup.seconds));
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

    pub(crate) async fn conversation_row(&self, id: &str) -> Result<Option<ConversationRow>> {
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
        let mut turns = sqlx::query_as::<_, TurnRow>(
            "SELECT id, turn, user_message, status, result, error, cost_usd, started_at, finished_at \
             FROM runs WHERE conversation_id = ? ORDER BY started_at, rowid",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        for t in &mut turns {
            // Cả cây của lượt lead: chính nó và mọi lượt con cháu (lượt con không có conversation_id nên đi theo parent_run_id).
            let (members, unknown): (f64, i64) = sqlx::query_as(
                "WITH RECURSIVE tree(id) AS (SELECT ?1 UNION ALL SELECT r.id FROM runs r JOIN tree t ON r.parent_run_id = t.id) \
                 SELECT COALESCE(SUM(CASE WHEN r.id <> ?1 THEN r.cost_usd END), 0.0), \
                        COALESCE(SUM(CASE WHEN r.status <> 'running' AND r.cost_usd IS NULL THEN 1 ELSE 0 END), 0) \
                 FROM runs r WHERE r.id IN (SELECT id FROM tree)",
            )
            .bind(&t.id)
            .fetch_one(&self.pool)
            .await?;
            t.lead_cost_usd = t.cost_usd;
            t.members_cost_usd = members;
            t.team_cost_usd = t.cost_usd.unwrap_or(0.0) + members;
            t.unknown_cost_runs = unknown;
        }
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
            bail!("{BUSY_MESSAGE}");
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

    /// Mở một lượt của lead trong hội thoại một cách NGUYÊN TỬ: kiểm hội thoại đang rảnh, chọn phiên SDK và ghi dòng lượt chạy
    /// trong cùng một khoá, để hai lượt cùng hội thoại không chồng nhau (chồng thì chi phí theo hiệu giữa các lượt của phiên sai).
    /// Chỉ mục duy nhất `runs_one_running_turn` là chốt chặn cuối (xem `spawn_run_with`).
    pub(crate) async fn spawn_turn(self: &Arc<Self>, conv: &ConversationRow, req: StartRun, mut extras: RunExtras) -> Result<StartedRun> {
        let _guard = self.turn_lock.lock().await;
        self.ensure_turn_idle(&conv.id).await?;
        // Đọc lại hội thoại TRONG khoá: người gọi đã đọc `conv` từ trước (duyệt kế hoạch còn có thể mất hàng phút tạo worktree và
        // chạy setup_command), trong lúc đó một lượt khác có thể đã đổi hoặc tạo phiên SDK; chọn phiên theo `conv` cũ là nối nhầm phiên.
        let fresh = self.conversation_row(&conv.id).await?.context("không có hội thoại này")?;
        extras.session = Some(self.next_session(&fresh).await?);
        self.spawn_run_with(req, None, extras).await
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
                "approving" => "đang được duyệt",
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

        self.spawn_turn(
            &conv,
            StartRun {
                agent: team.lead.clone(),
                prompt: text.into(),
                team: Some(conv.team.clone()),
                team_template: None,
                runtime: None,
                max_budget_usd: Some(CHAT_BUDGET_USD),
                workspace: None,
            },
            RunExtras {
                tools: Some(turn_tools(&lead, CHAT_TOOLS)),
                conversation_id: Some(conv.id.clone()),
                turn: Some("chat"),
                user_message: Some(text.into()),
                preamble: Some(preamble.trim_end().to_string()),
                team_template: Some(team.slug.clone()),
                lead_workspace: None,
                ..Default::default()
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
        // Tên việc đã merge hoặc huỷ không dùng lại được (nhánh và lịch sử của nó vẫn còn); việc đang mở thì được làm tiếp.
        if let Some(used) = self.workspace_by_name(&caller.team, &body.workspace).await? {
            if used.status == "merged" || used.status == "discarded" {
                bail!(
                    "tên việc '{}' đã dùng cho một việc {} trước đây; đặt tên việc khác cho kế hoạch này",
                    used.name,
                    if used.status == "merged" { "đã merge" } else { "đã huỷ" }
                );
            }
        }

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

    /// Duyệt kế hoạch (người dùng bấm, hoặc `by = "auto"` ở nấc 2): tạo hoặc mở lại việc theo kế hoạch, rồi giao lead thực hiện trong
    /// cùng phiên hội thoại. NGUYÊN TỬ và quan sát được:
    /// 1. `proposed → approving` bằng MỘT lệnh có điều kiện: hai lần duyệt đồng thời thì chỉ một lần đi tiếp, lần kia bị từ chối.
    /// 2. Mọi bước sau (tạo/chuẩn bị worktree, baseline test, mở lượt lead) chạy trong `approve_steps`, một đường lỗi duy nhất.
    /// 3. Xong: `approved` kèm `workspace_id`, `execution_run`, xoá `approve_error`. Lỗi: quay về `proposed`, ghi lý do vào `approve_error`.
    /// Cả ba bước đều phát sự kiện Plan. Nấc tự động 2 gọi đúng hàm này nên lỗi của nó cũng nằm ở `approve_error`.
    pub async fn approve_plan(self: &Arc<Self>, plan_id: &str, by: &str) -> Result<StartedRun> {
        let claimed = sqlx::query("UPDATE plans SET status = 'approving', approve_error = NULL WHERE id = ? AND status = 'proposed'")
            .bind(plan_id)
            .execute(&self.pool)
            .await?;
        if claimed.rows_affected() != 1 {
            let plan = self.plan(plan_id).await?.context("không có kế hoạch này")?;
            bail!(
                "kế hoạch v{} {}",
                plan.version,
                match plan.status.as_str() {
                    "approved" => "đã được duyệt rồi",
                    "approving" => "đang được duyệt (đã có một lần duyệt đang chạy); chờ nó xong",
                    _ => "đã bị thay bằng bản mới hơn",
                }
            );
        }
        self.emit_plan(plan_id).await;

        let finished = match self.approve_steps(plan_id, by).await {
            Ok((started, workspace_id)) => sqlx::query(
                "UPDATE plans SET status = 'approved', approved_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), approved_by = ?, \
                 workspace_id = ?, execution_run = ?, approve_error = NULL WHERE id = ? AND status = 'approving'",
            )
            .bind(by)
            .bind(&workspace_id)
            .bind(&started.id)
            .bind(plan_id)
            .execute(&self.pool)
            .await
            .map_err(anyhow::Error::from)
            .and_then(|r| {
                if r.rows_affected() == 1 { Ok(started) } else { Err(anyhow!("kế hoạch vừa đổi trạng thái trong lúc duyệt; tải lại hội thoại")) }
            }),
            Err(e) => Err(e),
        };
        match finished {
            Ok(started) => {
                self.emit_plan(plan_id).await;
                Ok(started)
            }
            Err(e) => {
                let reason = format!("{e:#}");
                // Chỉ kế hoạch còn `approving` mới được trả về `proposed`: kế hoạch đã đổi (bị thay, app mở lại) thì không đụng.
                sqlx::query("UPDATE plans SET status = 'proposed', approve_error = ? WHERE id = ? AND status = 'approving'")
                    .bind(&reason)
                    .bind(plan_id)
                    .execute(&self.pool)
                    .await?;
                self.emit_plan(plan_id).await;
                Err(e)
            }
        }
    }

    async fn emit_plan(&self, plan_id: &str) {
        if let Ok(Some(p)) = self.plan(plan_id).await {
            (self.sink)(StudioEvent::Plan(p));
        }
    }

    /// Thân của `approve_plan` (bước 2): trả về lượt lead đã mở và mã việc. Không ghi trạng thái kế hoạch; lỗi ở bất kỳ đâu đều trả `Err`.
    async fn approve_steps(self: &Arc<Self>, plan_id: &str, by: &str) -> Result<(StartedRun, String)> {
        let plan = self.plan(plan_id).await?.context("không có kế hoạch này")?;
        let conv = self.conversation_row(&plan.conversation_id).await?.context("không có hội thoại của kế hoạch")?;
        let (project, team) = self.conversation_context(&conv)?;
        let lead = self.lead_of(&team)?;
        self.ensure_turn_idle(&conv.id).await?;
        let body = &plan.body.0;

        // Tên việc trùng một việc đang mở: làm tiếp trên việc đó (sửa thêm). Không thì tạo việc mới
        // (team báo cáo: việc nằm trong thư mục work/<project>).
        // Cả hai nhánh trả kèm khoá của project, giữ từ lúc kiểm tới khi lượt lead đã được tạo, để Merge/Huỷ không chen vào giữa
        // (lượt lead không tự lấy khoá này nên không khoá chết). Phần chuẩn bị lâu (setup, baseline) chạy KHÔNG giữ khoá, được che bằng
        // dấu "đang chuẩn bị" (xem `mark_preparing`).
        let (ws, note, project_guard) = match self.workspace_by_name(&conv.team, &body.workspace).await? {
            Some(ws) if ws.status == "open" || ws.status == "ready" => self.approve_reuse(&conv.team, &ws, &project, &team).await?,
            Some(ws) => bail!("việc '{}' đã {}; cần kế hoạch với tên việc khác", ws.name, ws.status),
            None => self.approve_new(&conv.team, &body.workspace, plan.created_by_run.as_deref(), &team).await?,
        };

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
        let commit_style = self.commit_style_note(&ws).await;
        let preamble = execute_preamble(&ExecutePreamble {
            version: plan.version,
            who,
            ws: &ws,
            note: &note,
            assign,
            summary,
            commit_style: &commit_style,
            rounds: team.max_review_rounds,
            plan_json: &plan_json,
        });
        let label = if by == "auto" {
            format!("Tự duyệt kế hoạch v{} (nấc 2)", plan.version)
        } else {
            format!("Đã duyệt kế hoạch v{}", plan.version)
        };

        let started = self
            .spawn_turn(
                &conv,
                StartRun {
                    agent: team.lead.clone(),
                    prompt: "Bắt đầu thực hiện kế hoạch đã duyệt.".into(),
                    team: Some(conv.team.clone()),
                    team_template: None,
                    runtime: None,
                    max_budget_usd: Some(EXECUTE_BUDGET_USD),
                    workspace: None,
                },
                RunExtras {
                    tools: Some(turn_tools(&lead, &self.execute_tools(&team)?)),
                    conversation_id: Some(conv.id.clone()),
                    turn: Some("execute"),
                    user_message: Some(label),
                    preamble: Some(preamble),
                    team_template: Some(team.slug.clone()),
                    lead_workspace: Some(ws.id.clone()),
                    ..Default::default()
                },
            )
            .await;
        drop(project_guard);
        let started = started?;
        // Lượt lead đã chạy: lỗi ghi phụ (cập nhật giờ hội thoại) không được biến thành lỗi duyệt rồi đưa kế hoạch về `proposed`.
        if let Err(e) = self.touch(&conv.id).await {
            tracing::warn!(conversation = %conv.id, "không cập nhật được giờ hội thoại: {e:#}");
        }
        Ok((started, ws.id))
    }

    /// Duyệt kế hoạch cho một việc có sẵn (làm tiếp). Trả về việc, ghi chú cho preamble và khoá project đang giữ (người gọi giữ tới khi
    /// lượt lead được tạo).
    ///
    /// Việc đã chuẩn bị xong (`prepared_at` có giá trị): chỉ cần khoá, KHÔNG tắt test đang chạy (lượt lead không sửa gì; lượt sửa sau đó tự
    /// tắt qua `open_for_run`). Việc chuẩn bị dở (`prepared_at` NULL): chép file, chạy setup lại và baseline rồi mới lượt lead bắt đầu.
    /// Bước này đụng worktree và lâu (setup tới 15 phút, baseline cả lần chạy test), nên: dưới khoá, kiểm điều kiện, tắt test đang chạy và
    /// đặt dấu "đang chuẩn bị"; RỒI nhả khoá chuẩn bị. Dấu chặn mọi thao tác khác đụng việc này (`lock_and_quiesce`, `open_for_run`,
    /// đăng ký chạy test: xem `mark_preparing`), còn các việc khác của project không phải chờ. Chuẩn bị xong thì lấy lại khoá, bỏ dấu
    /// (theo thứ tự này để không có khe hở) và kiểm lại việc còn mở.
    async fn approve_reuse(
        self: &Arc<Self>,
        project_slug: &str,
        hint: &WorkspaceRow,
        project: &ProjectDef,
        team: &TeamTemplate,
    ) -> Result<(WorkspaceRow, String, tokio::sync::OwnedMutexGuard<()>)> {
        const REUSE: &str = "- Đây là việc có sẵn: làm tiếp trên nhánh này.\n";
        let guard = self.project_lock(project_slug).await;
        let ws = self.workspace(&hint.id).await?.with_context(|| format!("việc '{}' không còn", hint.name))?;
        ensure_not_legacy_direct(&ws)?;
        if ws.status != "open" && ws.status != "ready" {
            bail!("việc '{}' đã {}; cần kế hoạch với tên việc khác", ws.name, ws.status);
        }
        let ws_team = ws.team_template.clone().unwrap_or_else(|| project.default_team().to_string());
        if ws_team != team.slug {
            bail!("việc '{}' thuộc team '{ws_team}'; cần kế hoạch với tên việc khác", ws.name);
        }
        self.ensure_not_preparing(&ws.id).await?;
        if ws.prepared_at.is_some() {
            return Ok((ws, REUSE.into(), guard));
        }
        self.cancel_tests(&ws.id).await;
        let preparing = self.mark_preparing(&ws.id);
        drop(guard);

        let prepared = async {
            let prep = self.prepare_workspace(&ws).await?;
            if let Some(why) = prep.failure() {
                bail!("chuẩn bị lại việc '{}' lỗi: {why}", ws.name);
            }
            let fresh = self.workspace(&ws.id).await?.unwrap_or_else(|| ws.clone());
            self.baseline_for_new_task(&fresh, true).await;
            Ok::<_, anyhow::Error>(prep)
        }
        .await;
        let guard = self.project_lock(project_slug).await;
        drop(preparing);
        match prepared {
            Ok(prep) => {
                let ws = self.workspace(&ws.id).await?.with_context(|| format!("việc '{}' không còn", ws.name))?;
                if ws.status != "open" && ws.status != "ready" {
                    bail!("việc '{}' đã {} trong lúc duyệt; cần kế hoạch với tên việc khác", ws.name, ws.status);
                }
                Ok((ws, format!("{REUSE}{}", prep_note(&prep)), guard))
            }
            Err(e) => {
                // Đã tắt lần chạy test đang dở mà rồi không làm tiếp được: chạy lại cho HEAD (bỏ qua nếu việc đã đóng).
                drop(guard);
                self.spawn_head_trigger(&ws.id);
                Err(e)
            }
        }
    }

    /// Duyệt kế hoạch cho một việc MỚI: tạo việc, chuẩn bị (chép file, setup), baseline của test, tất cả dưới dấu "đang chuẩn bị" mà
    /// KHÔNG giữ khoá project. Xong thì lấy khoá, bỏ dấu và đọc lại việc: nếu việc đã bị huỷ hay merge trong lúc đó thì duyệt lỗi
    /// (`approve_error`), không mở lượt lead trên một việc đã chết.
    async fn approve_new(
        self: &Arc<Self>,
        project_slug: &str,
        name: &str,
        created_by_run: Option<&str>,
        team: &TeamTemplate,
    ) -> Result<(WorkspaceRow, String, tokio::sync::OwnedMutexGuard<()>)> {
        let (ws, prep, preparing) = self.create_workspace_preparing(project_slug, name, None, created_by_run, Some(&team.slug)).await?;
        // Chuẩn bị worktree lỗi (chép file, setup) là lỗi duyệt: việc vẫn còn (`prepared_at` NULL) để lần duyệt sau chuẩn bị lại.
        if let Some(why) = prep.failure() {
            bail!("chuẩn bị worktree của việc '{}' lỗi: {why}", ws.name);
        }
        // Việc mới còn nguyên ở commit gốc: chạy baseline của test ngay tại đây (dùng lại nếu đã có cho commit này) TRƯỚC khi lead
        // bắt đầu. Baseline lỗi không làm hỏng việc duyệt (so sánh rơi về "HEAD phải thoát 0").
        self.baseline_for_new_task(&ws, true).await;
        let guard = self.project_lock(project_slug).await;
        drop(preparing);
        let ws = self.workspace(&ws.id).await?.with_context(|| format!("việc '{}' không còn", ws.name))?;
        if ws.status != "open" && ws.status != "ready" {
            bail!("việc '{}' đã {} trong lúc duyệt; không mở lượt lead trên việc đã đóng", ws.name, ws.status);
        }
        let note = prep_note(&prep);
        Ok((ws, note, guard))
    }

    /// Dòng lời dặn về phong cách tiêu đề commit: tối đa `RECENT_SUBJECTS` tiêu đề commit gần nhất của nhánh gốc. Rỗng khi không đọc được
    /// (repo mới chưa có commit, project bị gỡ...): chỉ là gợi ý, không bao giờ làm hỏng việc mở lượt.
    pub(crate) async fn commit_style_note(&self, ws: &WorkspaceRow) -> String {
        let subjects = async {
            let (project, template) = self.workspace_context(ws).await?;
            let repo = self.repo_for(&project, template.kind).await?;
            repo.recent_subjects(&ws.base_branch, RECENT_SUBJECTS).await
        }
        .await
        .unwrap_or_default();
        let list = if subjects.is_empty() {
            String::new()
        } else {
            format!(
                " Các commit gần đây của {} (theo phong cách này):\n{}",
                ws.base_branch,
                subjects.iter().map(|s| format!("    {s}")).collect::<Vec<_>>().join("\n")
            )
        };
        format!(
            "- Khi người dùng merge, việc được gộp thành MỘT commit trên {}. Truyền `commit_title` cho request_merge: một dòng, tối đa 100 ký tự, \
             mô tả thay đổi theo kiểu các commit gần đây của repo; bỏ trống thì dùng tên kế hoạch.{list}\n",
            ws.base_branch
        )
    }

    /// Kế hoạch đã duyệt gần nhất của việc.
    pub(crate) async fn approved_plan_of(&self, workspace_id: &str) -> Result<Option<PlanRow>> {
        Ok(sqlx::query_as::<_, PlanRow>(&format!(
            "SELECT {PLAN_COLUMNS} FROM plans WHERE workspace_id = ? AND status = 'approved' ORDER BY approved_at DESC, version DESC LIMIT 1"
        ))
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await?)
    }
}

/// Lời dặn về test khi việc cố ý đổi hành vi (đầu lượt thực hiện của lead): sửa/đổi tên/xoá test cho trung thực, khai báo trong
/// `removed_tests` của request_merge, và không bao giờ đặt lại tên cũ lên test đã đổi ý nghĩa.
pub(crate) const REMOVED_TESTS_NOTE: &str = "- Việc cố ý đổi hành vi thì test phải được sửa, đổi tên hoặc xoá cho trung thực; dặn coder báo lại test nào bị xoá hay đổi tên và \
     vì sao. Test từng qua ở nhánh gốc mà việc cố ý xoá, đổi tên hoặc bỏ qua (skip, xit, todo) thì khai báo trong `removed_tests` của request_merge (mỗi mục {test, reason}: `test` \
     chép đúng từng ký tự từ danh sách test biến mất mà request_merge liệt kê, `reason` một dòng). Khai báo chỉ có hiệu lực ở đúng bản code hiện \
     tại và không miễn được test mới hỏng. KHÔNG BAO GIỜ bảo coder đặt lại tên cũ lên test đã đổi ý nghĩa.\n";

/// Dữ liệu dựng lời dặn đầu lượt THỰC HIỆN KẾ HOẠCH (xem `execute_preamble`).
pub(crate) struct ExecutePreamble<'a> {
    pub version: i64,
    pub who: &'a str,
    pub ws: &'a WorkspaceRow,
    pub note: &'a str,
    pub assign: &'a str,
    pub summary: &'a str,
    pub commit_style: &'a str,
    pub rounds: u32,
    pub plan_json: &'a str,
}

/// Lời dặn đầu lượt THỰC HIỆN KẾ HOẠCH của lead (một chỗ dựng duy nhất, test kiểm đúng chuỗi này).
pub(crate) fn execute_preamble(p: &ExecutePreamble<'_>) -> String {
    format!(
        "Chế độ: THỰC HIỆN KẾ HOẠCH v{v} ({who}).\n\
         - Việc '{name}' trên nhánh {branch} đã được tạo sẵn; KHÔNG tạo việc mới. Giao mọi việc kèm workspace '{name}'.\n\
         {note}\
         - {assign}; \
         sửa tối đa {rounds} vòng.\n\
         - Test do KOOLA_Studio tự chạy sau mỗi lượt sửa (không agent nào báo kết quả test). request_merge chỉ được nhận khi review \
         (vai review báo bằng report_review) áp dụng đúng bản code hiện tại và test của bản code đó không có test nào hỏng thêm so với \
         nhánh gốc; test hỏng sẵn từ trước không chặn. Bị từ chối vì test thì request_merge liệt kê test hỏng mới: giao vai viết code sửa. \
         Sửa code sau đó thì phải review lại.\n\
         - Đạt mọi tiêu chí nghiệm thu thì gọi request_merge, tóm tắt gồm: {summary}, \
         và đối chiếu từng tiêu chí nghiệm thu.\n\
         {removed_note}{commit_style}\
         - Phải đổi phạm vi đáng kể so với kế hoạch thì dừng, không request_merge, và giải thích để người dùng quyết.\n\
         Kế hoạch đã duyệt:\n{plan_json}",
        commit_style = p.commit_style,
        removed_note = REMOVED_TESTS_NOTE,
        v = p.version,
        who = p.who,
        name = p.ws.name,
        branch = p.ws.branch,
        note = p.note,
        assign = p.assign,
        summary = p.summary,
        rounds = p.rounds,
        plan_json = p.plan_json,
    )
}

/// Lượt lead mở riêng cho một việc, đã kiểm xong các điều kiện để mở (lead có, hội thoại rảnh).
pub(crate) struct LeadTurn {
    team: TeamTemplate,
    lead: AgentDef,
    /// Hội thoại đã duyệt kế hoạch của việc; `None` với việc tạo ngoài hội thoại (dòng lệnh).
    conv: Option<ConversationRow>,
    /// Kế hoạch đã duyệt gần nhất của việc.
    pub plan: Option<PlanRow>,
}

impl Engine {
    /// Tool studio của lượt thực hiện. Team không có vai chỉ đọc nào khác lead thì lead tự báo review.
    pub(crate) fn execute_tools(&self, team: &TeamTemplate) -> Result<Vec<&'static str>> {
        let mut tools = EXECUTE_TOOLS.to_vec();
        if self.review_reporters(team)?.is_empty() {
            tools.push("report_review");
        }
        Ok(tools)
    }

    /// Kiểm trước khi mở lượt lead cho việc: lead còn trong team, hội thoại của việc không có lượt nào đang chạy.
    pub(crate) async fn prepare_lead_turn(&self, ws: &WorkspaceRow) -> Result<LeadTurn> {
        let (_, team) = self.workspace_context(ws).await?;
        let lead = self.lead_of(&team)?;
        let plan = self.approved_plan_of(&ws.id).await?;
        let conv = match &plan {
            Some(p) => self.conversation_row(&p.conversation_id).await?,
            None => None,
        };
        if let Some(conv) = &conv {
            self.ensure_turn_idle(&conv.id).await?;
        }
        Ok(LeadTurn { team, lead, conv, plan })
    }

    /// Mở một lượt lead (chế độ `mode`) cho việc, dùng lại bộ máy của lượt thực hiện: cùng tool, cùng trần chi phí,
    /// nối tiếp phiên SDK của hội thoại khi có thể. `detail` là phần hướng dẫn riêng của chế độ.
    pub(crate) async fn start_lead_turn(
        self: &Arc<Self>,
        ws: &WorkspaceRow,
        turn: LeadTurn,
        mode: &str,
        label: &str,
        detail: &str,
    ) -> Result<StartedRun> {
        let LeadTurn { team, lead, conv, plan } = turn;
        let mut preamble = format!(
            "Chế độ: {mode}.\n\
             - Việc '{name}' trên nhánh {branch} (gốc {base}) đã có sẵn; KHÔNG tạo việc mới. Giao mọi việc kèm workspace '{name}'.\n\
             {detail}\n\
             - Test do KOOLA_Studio tự chạy sau mỗi lượt sửa (không agent nào báo kết quả test). request_merge chỉ được nhận khi review \
             (vai review báo bằng report_review) áp dụng đúng bản code hiện tại và test của bản code đó không có test nào hỏng thêm so với \
             nhánh gốc; test hỏng sẵn từ trước không chặn. Bị từ chối vì test thì request_merge liệt kê test hỏng mới: giao vai viết code sửa. \
             Sửa code sau đó thì phải review lại.\n\
             - Sửa tối đa {rounds} vòng trong lượt này; hết vòng mà chưa đạt thì dừng và báo người dùng còn vướng gì.\n\
             {removed_note}{commit_style}\
             - Phải đổi phạm vi đáng kể so với kế hoạch thì dừng, không request_merge, và giải thích để người dùng quyết.",
            removed_note = REMOVED_TESTS_NOTE,
            commit_style = self.commit_style_note(ws).await,
            name = ws.name,
            branch = ws.branch,
            base = ws.base_branch,
            rounds = team.max_review_rounds,
        );
        if let Some(plan) = &plan {
            preamble.push_str(&format!(
                "\nKế hoạch đã duyệt (v{}):\n{}",
                plan.version,
                serde_json::to_string_pretty(&plan.body.0).unwrap_or_default()
            ));
        }
        let request = StartRun {
            agent: team.lead.clone(),
            prompt: format!("Bắt đầu chế độ {mode}."),
            team: Some(ws.team.clone()),
            team_template: None,
            runtime: None,
            max_budget_usd: Some(EXECUTE_BUDGET_USD),
            workspace: None,
        };
        let extras = RunExtras {
            tools: Some(turn_tools(&lead, &self.execute_tools(&team)?)),
            session: None,
            conversation_id: conv.as_ref().map(|c| c.id.clone()),
            turn: conv.as_ref().map(|_| "execute"),
            user_message: conv.as_ref().map(|_| label.to_string()),
            preamble: Some(preamble),
            team_template: Some(team.slug.clone()),
            lead_workspace: Some(ws.id.clone()),
        };
        let started = match &conv {
            Some(c) => self.spawn_turn(c, request, extras).await?,
            None => self.spawn_run_with(request, None, extras).await?,
        };
        if let Some(c) = &conv {
            self.touch(&c.id).await?;
            if let Some(row) = self.conversation_row(&c.id).await? {
                (self.sink)(StudioEvent::Conversation(row));
            }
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
        // Kế hoạch cũ còn trường `mode`: vẫn đọc được và trường đó bị bỏ qua.
        for good in ["worktree", "direct"] {
            let mut with_mode = ok.clone();
            with_mode["mode"] = good.into();
            serde_json::from_value::<PlanBody>(with_mode).unwrap().validate().unwrap();
        }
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
