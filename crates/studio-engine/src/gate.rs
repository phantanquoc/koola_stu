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

use crate::testrun::{TestRunView, missing_phrase, waive_missing};
use crate::workspaces::{RemovedTest, ensure_not_legacy_direct};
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
    /// Khai báo test bị xoá/đổi tên đang có hiệu lực ở HEAD hiện tại (đúng commit); giao diện hiển thị cho người duyệt.
    pub removed_tests: Vec<RemovedTest>,
    /// HEAD lúc xét cổng (để `mark_ready` lưu khai báo đúng commit đã được xét).
    #[serde(skip)]
    pub head: Option<String>,
}

/// Khai báo test bị xoá/đổi tên mà cổng dùng.
pub(crate) enum Declared<'a> {
    /// Khai báo đã lưu trên việc, chỉ tính khi đúng HEAD hiện tại (cổng của giao diện và của lần merge).
    Stored,
    /// Khai báo ứng viên của lần `request_merge` đang xét, coi như đưa ra ở HEAD hiện tại (chưa lưu).
    Candidate(&'a [RemovedTest]),
}

/// Hướng dẫn cố định khi có test biến mất mà chưa khai báo: đúng hai lựa chọn. Luật không đặt lại tên cũ nằm ở `OLD_TITLE_RULE`, `blocked_line` nối một lần.
pub(crate) const UNDECLARED_HELP: &str = "Chỉ có hai cách: (1) khôi phục test đó; hoặc (2) nếu việc cố ý xoá hay đổi tên nó, khai báo trong \
     `removed_tests` của request_merge kèm lý do (chép mã test đúng từng ký tự từ danh sách).";

/// Luật luôn đi kèm hướng dẫn test bị mất (biến mất hay bị bỏ qua), chỉ nêu một lần dù có cả hai loại.
pub(crate) const OLD_TITLE_RULE: &str = "Không bao giờ đặt lại tên cũ cho một test đã đổi ý nghĩa.";

/// Hướng dẫn cho test đang qua ở nhánh gốc mà ở HEAD vẫn còn nhưng bị BỎ QUA. Khác test biến mất: "bỏ dấu skip" không phải lúc nào cũng đúng,
/// vì test có thể bị bỏ qua do điều kiện lúc chạy (môi trường), không phải do code của việc.
pub(crate) const SKIPPED_HELP: &str = "Với test bị bỏ qua: (1) nếu việc thêm skip/xit/todo cho nó để né lỗi hay không cố ý, khôi phục bằng cách bỏ dấu \
     skip và sửa cho test qua; (2) nếu việc CỐ Ý bỏ qua nó vì đổi hành vi, khai báo trong `removed_tests` của request_merge kèm lý do (chép mã test \
     đúng từng ký tự từ danh sách); (3) nếu nó bị bỏ qua do điều kiện lúc chạy (môi trường, ví dụ DB không kết nối được làm `skipIf` bỏ qua) thì \
     đó KHÔNG phải thay đổi của việc: đừng khai báo và đừng sửa code test, dừng và báo người dùng sửa môi trường (`.env`, `copy_files`, \
     `setup_command` của team) rồi chạy lại test.";

/// Tách test bị mất chưa khai báo thành (biến mất hẳn, còn nhưng bị bỏ qua ở HEAD), giữ thứ tự.
pub(crate) fn split_skipped(t: &TestRunView, undeclared: &[String]) -> (Vec<String>, Vec<String>) {
    undeclared.iter().cloned().partition(|m| !t.skipped_at_head.contains(m))
}

/// Dòng cổng khi lần chạy test HEAD bị chặn và khai báo không miễn được hết. Nói đúng loại: test biến mất hẳn thì khôi phục hoặc khai báo; test
/// vẫn còn mà bị bỏ qua thì khai báo nếu cố ý, còn nếu do môi trường thì sửa môi trường (xem `SKIPPED_HELP`).
fn blocked_line(t: &TestRunView, undeclared: &[String], stale_declarations: bool) -> String {
    let only_missing = t.new_failures.is_empty() && t.block_reason.is_none() && !t.missing.is_empty();
    if !only_missing {
        // Test mới hỏng hoặc lý do chỉ-vì-mã-thoát: khai báo không bao giờ miễn được, giữ câu gốc.
        return t.block_text.clone().unwrap_or_else(|| "test HỎNG".to_string());
    }
    let why = if stale_declarations {
        "chưa khai báo cho bản code hiện tại (khai báo cũ ở commit khác không còn hiệu lực)"
    } else {
        "mà chưa khai báo"
    };
    let (absent, skipped) = split_skipped(t, undeclared);
    let mut helps = Vec::new();
    if !absent.is_empty() {
        helps.push(UNDECLARED_HELP);
    }
    if !skipped.is_empty() {
        helps.push(SKIPPED_HELP);
    }
    helps.push(OLD_TITLE_RULE);
    format!("test HỎNG: {} {why}. {}", missing_phrase(undeclared.len(), skipped.len()), helps.join(" "))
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
        self.gate_with(ws, except_run, Declared::Stored).await
    }

    /// Như `gate`, với tập khai báo test bị xoá/đổi tên chọn rõ (xem `Declared`): chỉ MỘT đường tính cổng cho `request_merge`,
    /// lần merge của người dùng và giao diện.
    pub(crate) async fn gate_with(&self, ws: &WorkspaceRow, except_run: Option<&str>, declared: Declared<'_>) -> Result<Gate> {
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
            return Ok(Gate { ok: false, missing, test_run, review: review.map(|v| v.view(None)), test_required, removed_tests: Vec::new(), head: None });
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

        let head_owned = head.clone();
        let head = head.as_deref();
        let review = review.map(|v| v.view(head));
        let test_run = if test_required { self.latest_test_run(&ws.id, head).await? } else { None };
        // Khai báo chỉ có hiệu lực ở đúng commit đã khai báo: khai báo đã lưu ở commit khác bị bỏ qua.
        let (removed_tests, stale_declarations) = match declared {
            Declared::Stored => {
                let stored = ws.declared_at(head);
                let stale = stored.is_empty() && head.is_some() && ws.has_stored_declarations();
                (stored, stale)
            }
            Declared::Candidate(c) => (c.to_vec(), false),
        };
        if test_required {
            match &test_run {
                Some(t) if t.current && t.status == "passed" => {}
                Some(t) if t.current && t.status == "running" => missing.push("test đang chạy".to_string()),
                // Một nguồn câu chữ duy nhất (`TestRunView::block_text`, dựng từ `block_message`): nêu đúng lý do bị chặn và việc cần làm.
                // Khai báo chỉ miễn được test BỊ MẤT; test mới hỏng và mọi lý do mã thoát vẫn chặn.
                Some(t) if t.current && t.status == "failed" => {
                    let waiver = waive_missing(t, &removed_tests);
                    if !waiver.waived {
                        missing.push(blocked_line(t, &waiver.undeclared, stale_declarations));
                    }
                }
                // Chỉ có kết quả theo cách đặt mã cũ cho HEAD này: không dùng được để qua cổng. Chỉ nói "đang chạy lại" khi thật sự có lần
                // chạy cho việc này đang chạy/đã đặt lịch; nếu không thì nói đúng là cần chạy lại (`request_merge` hay lượt làm tiếp sẽ chạy).
                Some(t) if t.stale_scheme && t.rerunning => missing.push("kết quả theo cách đặt mã cũ, đang chạy lại".to_string()),
                Some(t) if t.stale_scheme => {
                    missing.push("kết quả theo cách đặt mã cũ, cần chạy lại test (gọi request_merge hoặc làm tiếp việc)".to_string())
                }
                Some(t) if t.current && t.status == "error" => missing.push("không chạy được test (xem đầu ra test)".to_string()),
                _ => missing.push("chưa có kết quả test cho bản code hiện tại".to_string()),
            }
        }
        match &review {
            Some(r) if r.current && r.passed => {}
            Some(r) if r.current => missing.push("reviewer yêu cầu sửa".to_string()),
            _ => missing.push("chưa có review duyệt bản code hiện tại".to_string()),
        }
        // Giao diện chỉ hiện khai báo khi chúng đang là thứ cổng dùng (đúng HEAD).
        Ok(Gate { ok: missing.is_empty(), missing, test_run, review, test_required, removed_tests, head: head_owned })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn run(missing: &[&str], skipped_at_head: &[&str]) -> TestRunView {
        TestRunView {
            id: "r".into(),
            status: "failed".into(),
            commit_sha: "h".into(),
            current: true,
            new_failures: Vec::new(),
            missing: missing.iter().map(|s| s.to_string()).collect(),
            skipped_at_head: skipped_at_head.iter().map(|s| s.to_string()).collect(),
            report_format: None,
            block_reason: None,
            block_text: None,
            output_tail: None,
            started_at: String::new(),
            finished_at: None,
            stale_scheme: false,
            rerunning: false,
        }
    }

    fn undeclared(t: &TestRunView) -> Vec<String> {
        t.missing.clone()
    }

    /// Câu cổng nói đúng loại test bị mất: biến mất hẳn thì hai lựa chọn (khôi phục / khai báo); bị bỏ qua thì ba trường hợp (bỏ dấu skip /
    /// khai báo / môi trường); lẫn cả hai thì cả hai hướng dẫn. Luật "không đặt lại tên cũ" luôn có.
    #[test]
    fn blocked_line_names_absent_and_skipped_tests_with_their_own_help() {
        let absent = run(&["a"], &[]);
        let line = blocked_line(&absent, &undeclared(&absent), false);
        assert!(line.contains("1 test đang qua ở nhánh gốc nay biến mất mà chưa khai báo"), "{line}");
        assert!(line.contains(UNDECLARED_HELP) && !line.contains(SKIPPED_HELP), "{line}");

        let skipped = run(&["s"], &["s"]);
        let line = blocked_line(&skipped, &undeclared(&skipped), false);
        assert!(line.contains("1 test đang qua ở nhánh gốc nay bị bỏ qua (skip/xit/todo) ở HEAD mà chưa khai báo"), "{line}");
        assert!(line.contains(SKIPPED_HELP) && !line.contains(UNDECLARED_HELP), "{line}");
        assert!(line.contains("bỏ dấu skip") && line.contains("báo người dùng sửa môi trường"), "{line}");

        let mixed = run(&["a", "s"], &["s"]);
        let line = blocked_line(&mixed, &undeclared(&mixed), true);
        assert!(line.contains("2 test đang qua ở nhánh gốc nay biến mất hoặc bị bỏ qua (1 test bị bỏ qua ở HEAD)"), "{line}");
        assert!(line.contains(UNDECLARED_HELP) && line.contains(SKIPPED_HELP), "{line}");
        assert!(line.contains("khai báo cũ ở commit khác không còn hiệu lực"), "{line}");

        for l in [&absent, &skipped, &mixed].map(|t| blocked_line(t, &undeclared(t), false)) {
            assert_eq!(l.matches(OLD_TITLE_RULE).count(), 1, "nêu đúng một lần: {l}");
        }
    }

    /// Đếm theo test CHƯA khai báo: test bị bỏ qua đã khai báo không làm câu chữ nói "bị bỏ qua".
    #[test]
    fn blocked_line_counts_only_undeclared_tests() {
        let t = run(&["a", "s"], &["s"]);
        let line = blocked_line(&t, &["a".to_string()], false);
        assert!(line.contains("1 test đang qua ở nhánh gốc nay biến mất mà chưa khai báo") && !line.contains(SKIPPED_HELP), "{line}");
    }

    /// Có test mới hỏng hay lý do mã thoát: giữ nguyên câu gốc của lần chạy (khai báo không giúp được gì).
    #[test]
    fn blocked_line_keeps_the_run_text_when_declarations_cannot_help() {
        let mut t = run(&["s"], &["s"]);
        t.new_failures = vec!["f".into()];
        t.block_text = Some("câu gốc".into());
        assert_eq!(blocked_line(&t, &undeclared(&t), false), "câu gốc");
    }
}
