//! Kết quả một lượt thử (`result.json`, một dòng trong `results.jsonl`) và cách chọn `outcome`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AttemptResult {
    // Định danh và thời gian.
    pub round: String,
    pub task: String,
    pub arm: String,
    pub attempt: u32,
    pub started_at: String,
    pub duration_s: f64,
    pub studio_commit: String,
    pub outcome: String,
    pub passed: bool,
    // Kết quả của team.
    pub ready: bool,
    pub hidden_pass: bool,
    pub forbidden_touched: Vec<String>,
    /// File đổi khớp glob `out_of_scope` của bài: chỉ để báo cáo, không đổi `outcome`.
    pub out_of_scope_files: Vec<String>,
    pub nudged: bool,
    pub plan_title: Option<String>,
    // Chi phí và số vòng.
    pub cost_usd: f64,
    pub cost_by_agent: BTreeMap<String, f64>,
    pub runs_by_agent: BTreeMap<String, u32>,
    pub runs_without_cost: u32,
    pub coder_rounds: u32,
    pub review_rejections: u32,
    pub test_failures: u32,
    /// Số test bị xoá/đổi tên mà lead khai báo (`removed_tests` của request_merge), lưu ở HEAD cuối của việc; 0 ở kết quả/DB cũ.
    pub removed_tests: u32,
    // Diff và chấm điểm.
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
    pub grade_exit_code: Option<i32>,
    pub error: Option<String>,
    pub dir: String,
    /// Chi phí chỉ là cận dưới: có lượt chạy chưa báo chi phí (bị hủy/kill) hoặc lượt thử bị kill nên chỉ có số trong DB.
    pub cost_incomplete: bool,
    /// Thư mục clone/worktree dưới thư mục tạm; chỉ có khi giữ lại bằng `--keep`.
    pub work_root: Option<String>,
    /// Số tiền tính vào trần vòng: `cost_usd` (đã ghi) cộng ngân sách tối đa của từng lượt chạy chưa ghi chi phí.
    /// 0 ở kết quả cũ (chưa có trường này); khi đó xem `spent_for_cap`.
    pub cost_for_cap: f64,
    /// Dấu hiệu lượt thử đã tìm tới lời giải/dữ liệu ẩn (đường dẫn repo nguồn, cây KOOLA_Studio, `evals/tasks`) trong
    /// lệnh tool của agent. Chỉ là phát hiện, không đổi `outcome`; nên loại các lượt có cờ này khỏi kết luận.
    pub leak_suspects: Vec<String>,
}

impl AttemptResult {
    /// Kết quả `error` cho lượt thử mà tiến trình con sập hoặc bị kill, không để lại `result.json`.
    pub fn errored(round: &str, task: &str, arm: &str, attempt: u32, dir: &str, error: String) -> Self {
        AttemptResult {
            round: round.into(),
            task: task.into(),
            arm: arm.into(),
            attempt,
            started_at: chrono::Utc::now().to_rfc3339(),
            outcome: "error".into(),
            error: Some(error),
            dir: dir.into(),
            ..Default::default()
        }
    }
}

/// Một lượt thử bị gián đoạn (còn thư mục dở, chưa có kết quả) bị bỏ đi để chạy lại: chi phí đã tiêu vẫn phải được tính.
/// Ghi trong `<vòng>/aborted.jsonl`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Aborted {
    pub task: String,
    pub arm: String,
    pub attempt: u32,
    /// Tổng `runs.cost_usd` trong DB của lượt bị bỏ (cận dưới: lượt đang chạy khi bị kill chưa báo chi phí).
    pub cost_usd: f64,
    /// Số tiền tính vào trần: `cost_usd` cộng ngân sách tối đa của các lượt chạy chưa ghi chi phí. 0 ở dòng cũ.
    pub cost_for_cap: f64,
    /// Số lượt chạy chưa ghi chi phí trong DB của lượt bị bỏ.
    pub unrecorded_runs: u32,
    pub reason: String,
    pub at: String,
}

/// Ngân sách tối đa của một lượt chạy của engine, phản chiếu hằng số bên engine (không sửa engine):
/// `CHAT_BUDGET_USD` ($3, lượt chat của lead) và `EXECUTE_BUDGET_USD` ($5, lượt thực hiện của lead) trong
/// `studio-engine/src/conversations.rs`, `CHILD_BUDGET_USD` ($2, lượt con) trong `studio-engine/src/tools.rs`.
pub const CHAT_RUN_BUDGET_USD: f64 = 3.0;
pub const EXECUTE_RUN_BUDGET_USD: f64 = 5.0;
pub const CHILD_RUN_BUDGET_USD: f64 = 2.0;

/// Ngân sách của một lượt chạy theo loại: có `parent_run_id` là lượt con; không thì xem `turn` (`chat`/`execute`);
/// không xác định được (ví dụ chạy trực tiếp không qua hội thoại) thì lấy mức lớn nhất.
pub fn run_budget_usd(has_parent: bool, turn: Option<&str>) -> f64 {
    if has_parent {
        CHILD_RUN_BUDGET_USD
    } else {
        match turn {
            Some("chat") => CHAT_RUN_BUDGET_USD,
            _ => EXECUTE_RUN_BUDGET_USD,
        }
    }
}

/// Số lượt chạy chưa ghi chi phí (`cost_usd IS NULL`: bị hủy cứng, kill giữa chừng, còn `running` trong DB của lượt đã chết)
/// và tổng ngân sách tối đa của chúng.
pub async fn unrecorded_runs<'e, E>(ex: E) -> Result<(u32, f64), sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    let rows: Vec<(bool, Option<String>)> = sqlx::query_as("SELECT parent_run_id IS NOT NULL, turn FROM runs WHERE cost_usd IS NULL").fetch_all(ex).await?;
    let budget = rows.iter().map(|(p, t)| run_budget_usd(*p, t.as_deref())).sum();
    Ok((rows.len() as u32, budget))
}

/// Đọc `aborted.jsonl`; dòng hỏng bị bỏ qua. File chưa có thì rỗng.
pub fn read_aborted(path: &std::path::Path) -> Vec<Aborted> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines().filter_map(|l| serde_json::from_str::<Aborted>(l.trim()).ok()).collect()
}

/// Số tiền một kết quả được tính vào trần vòng. Đủ chi phí thì là `cost_usd`. Chưa đủ thì là `cost_for_cap`
/// (đã ghi + ngân sách tối đa của từng lượt chạy chưa ghi), không bao giờ thấp hơn `cost_usd`.
/// Kết quả cũ chưa có `cost_for_cap` (0) thì lấy `max(cost_usd, trần mỗi lượt)` như trước vì không biết gì hơn.
pub fn result_cap_cost(r: &AttemptResult, attempt_max_usd: f64) -> f64 {
    if !r.cost_incomplete {
        r.cost_usd
    } else if r.cost_for_cap > 0.0 {
        r.cost_for_cap.max(r.cost_usd)
    } else {
        r.cost_usd.max(attempt_max_usd)
    }
}

/// Như `result_cap_cost` cho một lượt bị gián đoạn (dòng cũ chỉ có `cost_usd`).
pub fn aborted_cap_cost(a: &Aborted) -> f64 {
    a.cost_for_cap.max(a.cost_usd)
}

/// Số tiền tính vào trần cả vòng: mọi lượt chạy chưa ghi chi phí được tính ở ngân sách tối đa của loại lượt đó
/// (chat $3, thực hiện $5, con $2) cộng phần đã ghi; cộng cả các lượt bị gián đoạn.
pub fn spent_for_cap(results: &[AttemptResult], aborted: &[Aborted], attempt_max_usd: f64) -> f64 {
    results.iter().map(|r| result_cap_cost(r, attempt_max_usd)).sum::<f64>() + aborted.iter().map(aborted_cap_cost).sum::<f64>()
}

/// Các điều kiện quyết định `outcome`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OutcomeInputs {
    pub error: bool,
    pub timeout: bool,
    pub over_budget: bool,
    pub no_plan: bool,
    /// Kế hoạch đã đề xuất nhưng engine không khởi chạy được lượt thực hiện (không có `execution_run` sau khi chờ):
    /// lỗi của engine/harness, tính là `error` chứ không phải lỗi của agent.
    pub plan_not_started: bool,
    pub has_workspace: bool,
    pub forbidden: bool,
    pub hidden_pass: bool,
    pub ready: bool,
}

/// Thứ tự ưu tiên: error (kể cả kế hoạch không khởi chạy được) > timeout > over_budget > no_plan > no_workspace
/// (lượt thực hiện đã chạy nhưng không có việc) > forbidden > failed_tests > not_ready > passed.
pub fn decide_outcome(i: OutcomeInputs) -> &'static str {
    if i.error {
        "error"
    } else if i.timeout {
        "timeout"
    } else if i.over_budget {
        "over_budget"
    } else if i.no_plan {
        "no_plan"
    } else if i.plan_not_started {
        "error"
    } else if !i.has_workspace {
        "no_workspace"
    } else if i.forbidden {
        "forbidden"
    } else if !i.hidden_pass {
        "failed_tests"
    } else if !i.ready {
        "not_ready"
    } else {
        "passed"
    }
}

/// Đọc `git diff --shortstat`: " 2 files changed, 10 insertions(+), 3 deletions(-)". Thiếu phần nào thì 0.
pub fn parse_shortstat(s: &str) -> (u32, u32, u32) {
    let (mut files, mut ins, mut del) = (0, 0, 0);
    for part in s.split(',') {
        let part = part.trim();
        let Some(n) = part.split_whitespace().next().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if part.contains("file") {
            files = n;
        } else if part.contains("insertion") {
            ins = n;
        } else if part.contains("deletion") {
            del = n;
        }
    }
    (files, ins, del)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> OutcomeInputs {
        OutcomeInputs { has_workspace: true, hidden_pass: true, ready: true, ..Default::default() }
    }

    #[test]
    fn outcome_precedence() {
        assert_eq!(decide_outcome(base()), "passed");
        assert_eq!(decide_outcome(OutcomeInputs { ready: false, ..base() }), "not_ready");
        assert_eq!(decide_outcome(OutcomeInputs { hidden_pass: false, ready: false, ..base() }), "failed_tests");
        assert_eq!(decide_outcome(OutcomeInputs { forbidden: true, hidden_pass: false, ..base() }), "forbidden");
        assert_eq!(decide_outcome(OutcomeInputs { has_workspace: false, forbidden: true, ..base() }), "no_workspace");
        assert_eq!(decide_outcome(OutcomeInputs { no_plan: true, has_workspace: false, ..base() }), "no_plan");
        assert_eq!(decide_outcome(OutcomeInputs { over_budget: true, no_plan: true, ..base() }), "over_budget");
        assert_eq!(decide_outcome(OutcomeInputs { timeout: true, over_budget: true, ..base() }), "timeout");
        assert_eq!(decide_outcome(OutcomeInputs { error: true, timeout: true, ..base() }), "error");
    }

    #[test]
    fn unstarted_plan_is_an_engine_error_not_no_workspace() {
        // Kế hoạch đã đề xuất, lượt thực hiện không bao giờ chạy (nên cũng không có việc): `error`.
        let unstarted = OutcomeInputs { plan_not_started: true, has_workspace: false, ..Default::default() };
        assert_eq!(decide_outcome(unstarted), "error");
        // Lượt thực hiện đã chạy nhưng không có thư mục việc: vẫn là `no_workspace`.
        assert_eq!(decide_outcome(OutcomeInputs { has_workspace: false, ..Default::default() }), "no_workspace");
        // Quá hạn/vượt trần/không kế hoạch thắng lý do kế hoạch không khởi chạy.
        assert_eq!(decide_outcome(OutcomeInputs { timeout: true, ..unstarted }), "timeout");
        assert_eq!(decide_outcome(OutcomeInputs { over_budget: true, ..unstarted }), "over_budget");
        assert_eq!(decide_outcome(OutcomeInputs { no_plan: true, ..unstarted }), "no_plan");
        assert!(super::super::attempt::unstarted_reason("x: Filename too long").starts_with("kế hoạch không khởi chạy được (engine): x: Filename too long"));
    }

    #[test]
    fn run_budget_by_kind() {
        assert_eq!(run_budget_usd(false, Some("chat")), 3.0);
        assert_eq!(run_budget_usd(false, Some("execute")), 5.0);
        assert_eq!(run_budget_usd(true, Some("execute")), 2.0);
        assert_eq!(run_budget_usd(true, None), 2.0);
        // Không xác định được loại: mức lớn nhất.
        assert_eq!(run_budget_usd(false, None), 5.0);
        assert_eq!(run_budget_usd(false, Some("khác")), 5.0);
    }

    #[tokio::test]
    async fn unrecorded_runs_are_budgeted_by_kind() {
        use sqlx::Connection;
        let mut conn = sqlx::sqlite::SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE runs (id TEXT, parent_run_id TEXT, turn TEXT, status TEXT, cost_usd REAL)").execute(&mut conn).await.unwrap();
        sqlx::query(
            "INSERT INTO runs VALUES \
             ('c1', NULL, 'chat', 'cancelled', NULL), ('e1', NULL, 'execute', 'running', NULL), ('k1', 'e1', NULL, 'running', NULL), \
             ('k2', 'e1', NULL, 'error', NULL), ('d1', NULL, NULL, 'running', NULL), ('ok', NULL, 'chat', 'done', 1.5)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        // chat 3 + execute 5 + 2 con (2 + 2) + không rõ loại 5; lượt đã ghi chi phí không tính.
        let (n, budget) = unrecorded_runs(&mut conn).await.unwrap();
        assert_eq!(n, 5);
        assert!((budget - 17.0).abs() < 1e-9, "{budget}");
    }

    #[test]
    fn cap_cost_counts_unrecorded_runs_at_worst_case() {
        let incomplete = AttemptResult { cost_usd: 1.0, cost_for_cap: 8.0, cost_incomplete: true, runs_without_cost: 1, ..Default::default() };
        assert!((result_cap_cost(&incomplete, 4.0) - 8.0).abs() < 1e-9);
        // Không bao giờ thấp hơn phần đã ghi.
        let odd = AttemptResult { cost_usd: 9.0, cost_for_cap: 3.0, cost_incomplete: true, ..Default::default() };
        assert!((result_cap_cost(&odd, 4.0) - 9.0).abs() < 1e-9);
        // Kết quả đủ chi phí: chỉ phần đã ghi.
        let full = AttemptResult { cost_usd: 1.0, cost_for_cap: 8.0, ..Default::default() };
        assert!((result_cap_cost(&full, 4.0) - 1.0).abs() < 1e-9);
        // Kết quả cũ thiếu trường: quay về max(chi phí, trần mỗi lượt).
        let legacy = AttemptResult { cost_usd: 1.0, cost_incomplete: true, ..Default::default() };
        assert!((result_cap_cost(&legacy, 4.0) - 4.0).abs() < 1e-9);
        // Lượt bị gián đoạn kèm một lượt chạy chưa ghi.
        let a = Aborted { cost_usd: 0.5, cost_for_cap: 5.5, unrecorded_runs: 1, ..Default::default() };
        assert!((spent_for_cap(&[incomplete], &[a], 4.0) - 13.5).abs() < 1e-9);
        assert!((aborted_cap_cost(&Aborted { cost_usd: 0.75, ..Default::default() }) - 0.75).abs() < 1e-9);
    }

    #[test]
    fn shortstat_parsing() {
        assert_eq!(parse_shortstat(" 2 files changed, 10 insertions(+), 3 deletions(-)\n"), (2, 10, 3));
        assert_eq!(parse_shortstat(" 1 file changed, 1 insertion(+)"), (1, 1, 0));
        assert_eq!(parse_shortstat(" 1 file changed, 4 deletions(-)"), (1, 0, 4));
        assert_eq!(parse_shortstat(""), (0, 0, 0));
    }

    #[test]
    fn result_roundtrip_is_lenient() {
        let r = AttemptResult::errored("r", "t", "a", 2, "d", "hỏng".into());
        let json = serde_json::to_string(&r).unwrap();
        let back: AttemptResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.outcome, "error");
        assert!(!back.passed);
        // Dòng cũ thiếu trường vẫn đọc được.
        let sparse: AttemptResult = serde_json::from_str(r#"{"task":"t","arm":"a","attempt":1,"passed":true}"#).unwrap();
        assert!(sparse.passed && sparse.cost_usd == 0.0);
    }
}
