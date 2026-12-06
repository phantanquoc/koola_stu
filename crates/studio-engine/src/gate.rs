//! Kết luận có cấu trúc của tester/reviewer và cổng (gate) trước khi xin merge.
//!
//! Mỗi kết luận gắn với dấu vân tay của mã (xem `studio_workspace::fingerprint`) lúc báo. Cổng chỉ qua khi
//! test và review gần nhất đều tốt VÀ áp dụng đúng bản code hiện tại: sửa code sau đó là kết luận cũ hết hiệu lực.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use studio_core::{TeamKind, TeamTemplate};
use studio_workspace as sw;

use crate::{Caller, Engine, StudioEvent, WorkspaceRow};

#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub passed: bool,
    pub summary: String,
    pub agent: String,
    pub command: Option<String>,
    pub at: String,
    /// Kết luận áp dụng đúng bản code hiện tại (dấu vân tay khớp).
    pub current: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Gate {
    pub ok: bool,
    /// Lý do chưa qua cổng, bằng tiếng Việt.
    pub missing: Vec<String>,
    pub test: Option<Verdict>,
    pub review: Option<Verdict>,
    /// Project có lệnh test (và team là team code) nên cần kết quả test.
    pub test_required: bool,
}

#[derive(sqlx::FromRow)]
struct VerdictRow {
    passed: bool,
    summary: String,
    agent: String,
    command: Option<String>,
    tree: String,
    created_at: String,
}

impl VerdictRow {
    fn view(self, fingerprint: Option<&str>) -> Verdict {
        Verdict {
            passed: self.passed,
            current: fingerprint == Some(self.tree.as_str()),
            summary: self.summary,
            agent: self.agent,
            command: self.command,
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

    /// File chỉ để trên máy của project (không bao giờ vào commit), chỉ áp dụng cho team code.
    pub(crate) async fn workspace_keep_out(&self, ws: &WorkspaceRow) -> Result<Vec<String>> {
        let (project, template) = self.workspace_context(ws).await?;
        Ok(if template.kind == TeamKind::Code { project.copy_files.clone() } else { Vec::new() })
    }

    async fn latest_verdict(&self, workspace_id: &str, kind: &str) -> Result<Option<VerdictRow>> {
        Ok(sqlx::query_as(
            "SELECT passed, summary, agent, command, tree, created_at FROM verdicts \
             WHERE workspace_id = ? AND kind = ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(workspace_id)
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Cổng trước khi xin merge, và là thứ giao diện hiển thị cạnh mỗi việc.
    /// `except_run`: lượt của lead đang gọi `request_merge` (không tính là "còn lượt đang chạy").
    pub(crate) async fn gate(&self, ws: &WorkspaceRow, except_run: Option<&str>) -> Result<Gate> {
        let (project, template) = self.workspace_context(ws).await?;
        let test_required = template.kind == TeamKind::Code && project.test_command.is_some();
        let (test, review) = (self.latest_verdict(&ws.id, "test").await?, self.latest_verdict(&ws.id, "review").await?);
        let worktree = Path::new(&ws.path);

        if ws.status == "merged" || ws.status == "discarded" || !worktree.exists() {
            let missing = if ws.status == "merged" || ws.status == "discarded" {
                Vec::new()
            } else {
                vec![format!("worktree của việc không còn ở {}", ws.path)]
            };
            return Ok(Gate { ok: false, missing, test: test.map(|v| v.view(None)), review: review.map(|v| v.view(None)), test_required });
        }

        let mut missing = Vec::new();
        if self.workspace_running(&ws.id, except_run).await? > 0 {
            missing.push("còn lượt đang chạy".to_string());
        }
        let keep_out = if template.kind == TeamKind::Code { project.copy_files.clone() } else { Vec::new() };
        let fingerprint;
        if ws.mode == "direct" {
            // Sửa trực tiếp: thay đổi chưa commit là điều bình thường (người dùng Commit sau). Cổng cần tập thay đổi không rỗng
            // và repo chưa bị đổi nhánh hay thêm commit ngoài việc.
            match self.direct_moved_reason(ws).await {
                Ok(Some(reason)) => missing.push(reason),
                Ok(None) => {}
                Err(e) => missing.push(format!("không đọc được trạng thái repo: {e:#}")),
            }
            let scope = self.direct_scope(ws, keep_out).await?;
            fingerprint = match sw::direct_fingerprint(worktree, &scope).await {
                Ok(fp) => Some(fp),
                Err(e) => {
                    missing.push(format!("không tính được dấu vân tay của mã: {e:#}"));
                    None
                }
            };
            match sw::direct_changes(worktree, &ws.base_commit, &scope).await {
                Ok(changes) if changes.is_empty() => missing.push("diff trống".to_string()),
                Ok(_) => {}
                Err(e) => missing.push(format!("không đọc được diff: {e:#}")),
            }
        } else {
            let conflicting = ws.conflict_files.is_some() || sw::merge_in_progress(worktree).await.unwrap_or(false);
            if conflicting {
                missing.push("đang có xung đột chưa gỡ".to_string());
            }
            fingerprint = match sw::fingerprint(worktree, &keep_out).await {
                Ok(fp) => Some(fp),
                Err(e) => {
                    missing.push(format!("không tính được dấu vân tay của mã: {e:#}"));
                    None
                }
            };
            if let (Some(fp), false) = (&fingerprint, conflicting) {
                match sw::head_tree(worktree).await {
                    Ok(head) if &head != fp => missing.push("còn thay đổi chưa commit".to_string()),
                    Ok(_) => {}
                    Err(e) => missing.push(format!("không đọc được commit hiện tại: {e:#}")),
                }
            }
            match sw::committed_changes(worktree, &ws.base_commit).await {
                Ok(files) if files.is_empty() => missing.push("diff trống".to_string()),
                Ok(_) => {}
                Err(e) => missing.push(format!("không đọc được diff: {e:#}")),
            }
        }

        let fp = fingerprint.as_deref();
        let test = test.map(|v| v.view(fp));
        let review = review.map(|v| v.view(fp));
        if test_required {
            match &test {
                Some(t) if t.current && t.passed => {}
                Some(t) if t.current => missing.push("test gần nhất HỎNG".to_string()),
                _ => missing.push("chưa có kết quả test cho bản code hiện tại".to_string()),
            }
        }
        match &review {
            Some(r) if r.current && r.passed => {}
            Some(r) if r.current => missing.push("reviewer yêu cầu sửa".to_string()),
            _ => missing.push("chưa có review duyệt bản code hiện tại".to_string()),
        }
        Ok(Gate { ok: missing.is_empty(), missing, test, review, test_required })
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

    /// Vai kiểm thử của team: chạy được lệnh nhưng không sửa file (lead không tính). Có vai như vậy thì chỉ vai đó
    /// báo kết quả test; không có thì vai viết code báo như trước.
    pub(crate) fn test_reporters(&self, template: &TeamTemplate) -> Result<Vec<String>> {
        let defs = self.agents()?;
        Ok(template
            .members
            .iter()
            .filter(|m| **m != template.lead)
            .filter(|m| defs.iter().any(|d| &d.name == *m && d.can_modify() && !d.can_write_files()))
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

    /// Tool `report_test_result` (kind = "test") và `report_review` (kind = "review").
    /// Trả về lời xác nhận cho agent.
    pub(crate) async fn record_verdict(self: &Arc<Self>, caller: &Caller, kind: &str, args: &Value) -> Result<String> {
        let name = text_arg(args, "workspace")?;
        let passed = bool_arg(args, if kind == "test" { "passed" } else { "approved" })?;
        let summary = text_arg(args, "summary")?;
        let command = if kind == "test" { Some(text_arg(args, "command")?.to_string()) } else { None };

        let ws = self.workspace_by_name(&caller.team, name).await?.with_context(|| format!("không có việc '{name}'"))?;
        if ws.status != "open" && ws.status != "ready" {
            bail!("việc '{name}' đã {}; không ghi kết luận nữa", ws.status);
        }
        let (_, template) = self.workspace_context(&ws).await?;
        if template.slug != caller.team_template {
            bail!("việc '{name}' thuộc team '{}', không phải team của bạn", template.slug);
        }
        let run_ws: Option<String> =
            sqlx::query_scalar("SELECT workspace_id FROM runs WHERE id = ?").bind(&caller.run_id).fetch_optional(&self.pool).await?.flatten();
        if run_ws.as_deref().is_some_and(|id| id != ws.id) {
            bail!("lượt chạy của bạn thuộc việc khác, không báo kết luận cho '{name}' được");
        }
        let defs = self.agents()?;
        let me = defs.iter().find(|d| d.name == caller.agent).with_context(|| format!("không có agent '{}'", caller.agent))?;
        if kind == "test" {
            if !me.can_modify() {
                bail!("vai '{}' không chạy được lệnh nên không báo kết quả test; việc này của vai kiểm thử hoặc vai viết code", me.name);
            }
            let testers = self.test_reporters(&template)?;
            if !testers.is_empty() && me.can_write_files() {
                bail!("team có vai kiểm thử ({}): chỉ vai đó báo kết quả test; vai viết code không tự báo", testers.join(", "));
            }
        } else {
            let reviewers = self.review_reporters(&template)?;
            if template.lead == me.name {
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
        }

        let keep_out = self.workspace_keep_out(&ws).await?;
        let tree = if ws.mode == "direct" {
            let scope = self.direct_scope(&ws, keep_out).await?;
            sw::direct_fingerprint(Path::new(&ws.path), &scope).await.context("không tính được dấu vân tay của mã trong repo")?
        } else {
            sw::fingerprint(Path::new(&ws.path), &keep_out).await.context("không tính được dấu vân tay của mã trong worktree")?
        };
        sqlx::query(
            "INSERT INTO verdicts (id, workspace_id, kind, passed, summary, command, agent, run_id, tree) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&ws.id)
        .bind(kind)
        .bind(passed)
        .bind(summary)
        .bind(&command)
        .bind(&caller.agent)
        .bind(&caller.run_id)
        .bind(&tree)
        .execute(&self.pool)
        .await?;
        // Bài học reviewer đề xuất (không chặn merge): vào mục "Chờ duyệt" của project, chờ người dùng duyệt. Lỗi ở đây không làm mất kết luận.
        let lessons: Vec<String> = match args.get("lessons") {
            Some(Value::Array(a)) if kind == "review" => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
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
        let what = if kind == "test" { "kết quả test" } else { "kết luận review" };
        let verdict = match (kind, passed) {
            ("test", true) => "QUA",
            ("test", false) => "HỎNG",
            (_, true) => "DUYỆT",
            (_, false) => "CẦN SỬA",
        };
        Ok(format!(
            "đã ghi {what} của việc '{name}': {verdict}, áp dụng cho bản code {}. Sửa code sau đó thì kết luận này hết hiệu lực.",
            &tree[..tree.len().min(10)]
        ))
    }
}
