//! Kết luận review có cấu trúc và cổng (gate) trước khi xin merge.
//!
//! Kết luận review gắn với MÃ COMMIT (`HEAD` của worktree) lúc nó áp dụng. Test do engine tự chạy (xem `testrun.rs`), cũng gắn với
//! mã commit. Cổng chỉ qua khi mọi thứ đã commit và test, review gần nhất đều tốt VÀ gắn đúng `HEAD` hiện tại: có commit mới sau đó
//! là kết quả cũ hết hiệu lực.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use studio_core::{TeamKind, TeamTemplate};
use studio_workspace as sw;

use crate::testrun::TestRunView;
use crate::workspaces::ensure_not_legacy_direct;
use crate::{Caller, Engine, StudioEvent, WorkspaceRow};

#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub passed: bool,
    pub summary: String,
    pub agent: String,
    pub at: String,
    /// Kết luận áp dụng đúng bản code hiện tại (mã commit khớp `HEAD`).
    pub current: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Gate {
    pub ok: bool,
    /// Lý do chưa qua cổng, bằng tiếng Việt.
    pub missing: Vec<String>,
    /// Lần chạy test gần nhất của engine (`kind = 'head'`); `None` khi chưa có hoặc project không cần test.
    pub test_run: Option<TestRunView>,
    pub review: Option<Verdict>,
    /// Project có lệnh test (và team là team code) nên cần kết quả test.
    pub test_required: bool,
}

#[derive(sqlx::FromRow)]
struct VerdictRow {
    passed: bool,
    summary: String,
    agent: String,
    /// Mã commit kết luận áp dụng; NULL ở kết luận ghi trước khi có cột này (không bao giờ tính là còn hiệu lực).
    commit_sha: Option<String>,
    created_at: String,
}

impl VerdictRow {
    fn view(self, head: Option<&str>) -> Verdict {
        Verdict {
            passed: self.passed,
            current: head.is_some() && head == self.commit_sha.as_deref(),
            summary: self.summary,
            agent: self.agent,
            at: self.created_at,
        }
    }
}

fn bool_arg(args: &Value, key: &str) -> Result<bool> {
    args.get(key).and_then(Value::as_bool).with_context(|| format!("thiếu tham số '{key}' (true hoặc false)"))
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).with_context(|| format!("thiếu tham số '{key}'"))
}

impl Engine {
    /// Số lượt đang chạy gắn với việc: lượt con (`workspace_id`) và lượt lead mở riêng cho việc (`lead_workspace_id`).
    /// `except_run` là lượt của chính người gọi, không tính.
    pub(crate) async fn workspace_running(&self, workspace_id: &str, except_run: Option<&str>) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT COUNT(*) FROM runs WHERE status = 'running' AND (workspace_id = ?1 OR lead_workspace_id = ?1) \
             AND (?2 IS NULL OR id <> ?2)",
        )
        .bind(workspace_id)
        .bind(except_run)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn latest_review(&self, workspace_id: &str) -> Result<Option<VerdictRow>> {
        Ok(sqlx::query_as(
            "SELECT passed, summary, agent, commit_sha, created_at FROM verdicts \
             WHERE workspace_id = ? AND kind = 'review' ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Cổng trước khi xin merge, và là thứ giao diện hiển thị cạnh mỗi việc.
    /// `except_run`: lượt của lead đang gọi `request_merge` (không tính là "còn lượt đang chạy").
    pub(crate) async fn gate(&self, ws: &WorkspaceRow, except_run: Option<&str>) -> Result<Gate> {
        ensure_not_legacy_direct(ws)?;
        let (project, template) = self.workspace_context(ws).await?;
        let test_required = template.kind == TeamKind::Code && project.test_command.is_some();
        let review = self.latest_review(&ws.id).await?;
        let worktree = Path::new(&ws.path);

        if ws.status == "merged" || ws.status == "discarded" || !worktree.exists() {
            let missing = if ws.status == "merged" || ws.status == "discarded" {
                Vec::new()
            } else {
                vec![format!("worktree của việc không còn ở {}", ws.path)]
            };
            let test_run = if test_required { self.latest_test_run(&ws.id, None).await? } else { None };
            return Ok(Gate { ok: false, missing, test_run, review: review.map(|v| v.view(None)), test_required });
        }

        let mut missing = Vec::new();
        if self.workspace_running(&ws.id, except_run).await? > 0 {
            missing.push("còn lượt đang chạy".to_string());
        }
        let keep_out = if template.kind == TeamKind::Code { project.copy_files.clone() } else { Vec::new() };
        let conflicting = ws.conflict_files.is_some() || sw::merge_in_progress(worktree).await.unwrap_or(false);
        if conflicting {
            missing.push("đang có xung đột chưa gỡ".to_string());
        }
        // Danh tính của mã là commit: kết luận chỉ còn hiệu lực khi đúng HEAD hiện tại.
        let head = match sw::head_sha(worktree).await {
            Ok(h) => Some(h),
            Err(e) => {
                missing.push(format!("không đọc được commit hiện tại: {e:#}"));
                None
            }
        };
        if !conflicting {
            match sw::uncommitted_files(worktree, &keep_out).await {
                Ok(files) if files.is_empty() => {}
                Ok(_) => missing.push("còn thay đổi chưa commit".to_string()),
                Err(e) => missing.push(format!("không đọc được trạng thái worktree: {e:#}")),
            }
        }
        match sw::committed_changes(worktree, &ws.base_commit).await {
            Ok(files) if files.is_empty() => missing.push("diff trống".to_string()),
            Ok(_) => {}
            Err(e) => missing.push(format!("không đọc được diff: {e:#}")),
        }

        let head = head.as_deref();
        let review = review.map(|v| v.view(head));
        let test_run = if test_required { self.latest_test_run(&ws.id, head).await? } else { None };
        if test_required {
            match &test_run {
                Some(t) if t.current && t.status == "passed" => {}
                Some(t) if t.current && t.status == "running" => missing.push("test đang chạy".to_string()),
                // Một nguồn câu chữ duy nhất (`TestRunView::block_text`, dựng từ `block_message`): nêu đúng lý do bị chặn và việc cần làm.
                Some(t) if t.current && t.status == "failed" => missing.push(
                    t.block_text.clone().unwrap_or_else(|| "test HỎNG".to_string()),
                ),
                Some(t) if t.current && t.status == "error" => missing.push("không chạy được test (xem đầu ra test)".to_string()),
                _ => missing.push("chưa có kết quả test cho bản code hiện tại".to_string()),
            }
        }
        match &review {
            Some(r) if r.current && r.passed => {}
            Some(r) if r.current => missing.push("reviewer yêu cầu sửa".to_string()),
            _ => missing.push("chưa có review duyệt bản code hiện tại".to_string()),
        }
        Ok(Gate { ok: missing.is_empty(), missing, test_run, review, test_required })
    }

    /// Ai được báo review: vai chỉ đọc trong team; lead chỉ khi team không có vai chỉ đọc nào khác.
    pub(crate) fn review_reporters(&self, template: &TeamTemplate) -> Result<Vec<String>> {
        let defs = self.agents()?;
        Ok(template
            .members
            .iter()
            .filter(|m| **m != template.lead)
            .filter(|m| defs.iter().any(|d| &d.name == *m && !d.can_modify()))
            .cloned()
            .collect())
    }

    /// Giới hạn số vòng sửa: trong một lượt của lead, mỗi việc chỉ được giao cho vai viết code tối đa
    /// 1 (lần làm đầu) + `max_review_rounds` (các vòng sửa theo phản hồi).
    pub(crate) async fn check_review_rounds(&self, caller: &Caller, agent: &str, workspace: &str) -> Result<()> {
        let defs = self.agents()?;
        let is_writer = |name: &str| defs.iter().any(|d| d.name == name && d.can_write_files());
        if !is_writer(agent) {
            return Ok(());
        }
        let Some(ws) = self.workspace_by_name(&caller.team, workspace).await? else {
            return Ok(()); // việc không có: spawn_run báo lỗi rõ hơn
        };
        let template = self
            .team_template(&caller.team_template)?
            .with_context(|| format!("không có teams/{}.toml", caller.team_template))?;
        let assigned: Vec<String> = sqlx::query_scalar("SELECT agent FROM runs WHERE parent_run_id = ? AND workspace_id = ?")
            .bind(&caller.run_id)
            .bind(&ws.id)
            .fetch_all(&self.pool)
            .await?;
        let used = assigned.iter().filter(|a| is_writer(a)).count();
        if used > template.max_review_rounds as usize {
            bail!("đã hết số vòng sửa ({}); dừng và báo người dùng còn vướng gì", template.max_review_rounds);
        }
        Ok(())
    }

    /// Tool `report_review`: ghi kết luận review. Kết luận gắn với mã commit (xem `Verdict.current`).
    /// Kết quả test không do agent báo: engine tự chạy (xem `testrun.rs`). Trả về lời xác nhận cho agent.
    pub(crate) async fn record_review(self: &Arc<Self>, caller: &Caller, args: &Value) -> Result<String> {
        let name = text_arg(args, "workspace")?;
        let passed = bool_arg(args, "approved")?;
        let summary = text_arg(args, "summary")?;

        let ws = self.workspace_by_name(&caller.team, name).await?.with_context(|| format!("không có việc '{name}'"))?;
        ensure_not_legacy_direct(&ws)?;
        if ws.status != "open" && ws.status != "ready" {
            bail!("việc '{name}' đã {}; không ghi kết luận nữa", ws.status);
        }
        let (_, template) = self.workspace_context(&ws).await?;
        if template.slug != caller.team_template {
            bail!("việc '{name}' thuộc team '{}', không phải team của bạn", template.slug);
        }
        let run_row: Option<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT workspace_id, head_at_start FROM runs WHERE id = ?").bind(&caller.run_id).fetch_optional(&self.pool).await?;
        let (run_ws, head_at_start) = run_row.unwrap_or_default();
        if run_ws.as_deref().is_some_and(|id| id != ws.id) {
            bail!(
                "lượt chạy của bạn thuộc việc khác, không báo kết luận cho '{name}' được; lead hãy giao lại vai review này kèm đúng workspace '{name}'"
            );
        }
        let defs = self.agents()?;
        let me = defs.iter().find(|d| d.name == caller.agent).with_context(|| format!("không có agent '{}'", caller.agent))?;
        let worktree = Path::new(&ws.path);
        // Mã commit kết luận áp dụng.
        let commit_sha = {
            let reviewers = self.review_reporters(&template)?;
            let is_lead = template.lead == me.name;
            if is_lead {
                if !reviewers.is_empty() {
                    bail!("team có vai review ({}): chỉ vai đó báo review, lead không tự duyệt thay", reviewers.join(", "));
                }
            } else if me.can_modify() {
                bail!("vai '{}' có quyền sửa hoặc chạy lệnh nên không tự báo review; review do vai chỉ đọc làm", me.name);
            }
            // Review áp dụng cho đúng bản code lúc báo: đang có vai VIẾT CODE (Write/Edit) thì bản code sắp đổi, kết luận sẽ hết hiệu lực
            // ngay. Tester (chỉ chạy lệnh) chạy song song với reviewer là luồng bình thường nên không cản.
            let running: Vec<String> =
                sqlx::query_scalar("SELECT agent FROM runs WHERE status = 'running' AND workspace_id = ? AND id <> ?")
                    .bind(&ws.id)
                    .bind(&caller.run_id)
                    .fetch_all(&self.pool)
                    .await?;
            if let Some(writer) = running.iter().find(|a| defs.iter().any(|d| &d.name == *a && d.can_write_files())) {
                bail!("đang có {writer} sửa việc '{name}'; review lại sau khi lượt đó xong");
            }
            let head = sw::head_sha(worktree).await.context("không đọc được commit hiện tại của việc")?;
            if is_lead {
                // Lead tự duyệt (team không có vai chỉ đọc): áp dụng cho bản code ngay lúc báo.
                head
            } else {
                // Lượt con phải được giao TRONG việc này: nó chỉ đọc đúng worktree này, từ commit `head_at_start`.
                if run_ws.is_none() {
                    bail!("lượt review của bạn không gắn với việc '{name}'; lead phải giao review kèm tham số workspace '{name}'");
                }
                let Some(started) = head_at_start else {
                    bail!("không biết lượt review của bạn bắt đầu ở commit nào; lead giao review lại kèm workspace '{name}'");
                };
                if started != head {
                    bail!("code của việc '{name}' đã đổi từ lúc lượt review của bạn bắt đầu (có commit mới); review lại bản code hiện tại");
                }
                started
            }
        };

        sqlx::query(
            "INSERT INTO verdicts (id, workspace_id, kind, passed, summary, agent, run_id, tree, commit_sha) \
             VALUES (?, ?, 'review', ?, ?, ?, ?, ?, ?)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&ws.id)
        .bind(passed)
        .bind(summary)
        .bind(&caller.agent)
        .bind(&caller.run_id)
        // Cột `tree` cũ (NOT NULL) giữ cùng giá trị với `commit_sha`.
        .bind(&commit_sha)
        .bind(&commit_sha)
        .execute(&self.pool)
        .await?;
        // Bài học reviewer đề xuất (không chặn merge): vào mục "Chờ duyệt" của project, chờ người dùng duyệt. Lỗi ở đây không làm mất kết luận.
        let lessons: Vec<String> = match args.get("lessons") {
            Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
            _ => Vec::new(),
        };
        if !lessons.is_empty() {
            let today: String = sqlx::query_scalar("SELECT date('now', 'localtime')").fetch_one(&self.pool).await.unwrap_or_default();
            let (engine, team, source) = (self.clone(), caller.team.clone(), format!("{name}, {today}"));
            match tokio::task::spawn_blocking(move || engine.lessons_propose(&team, &lessons, &source)).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => tracing::warn!("không ghi được bài học đề xuất: {e:#}"),
                Err(e) => tracing::warn!("luồng ghi bài học bị lỗi: {e}"),
            }
        }
        // Giao diện hiển thị cổng cạnh việc: báo để nó tải lại.
        sqlx::query("UPDATE workspaces SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
            .bind(&ws.id)
            .execute(&self.pool)
            .await?;
        if let Some(row) = self.workspace(&ws.id).await? {
            (self.sink)(StudioEvent::Workspace(row));
        }
        let verdict = if passed { "DUYỆT" } else { "CẦN SỬA" };
        Ok(format!(
            "đã ghi kết luận review của việc '{name}': {verdict}, áp dụng cho bản code {}. Sửa code sau đó thì kết luận này hết hiệu lực.",
            &commit_sha[..commit_sha.len().min(10)]
        ))
    }
}
