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
    // Diff và chấm điểm.
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
    pub grade_exit_code: Option<i32>,
    pub error: Option<String>,
    pub dir: String,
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

/// Các điều kiện quyết định `outcome`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OutcomeInputs {
    pub error: bool,
    pub timeout: bool,
    pub over_budget: bool,
    pub no_plan: bool,
    pub has_workspace: bool,
    pub forbidden: bool,
    pub hidden_pass: bool,
    pub ready: bool,
}

/// Thứ tự ưu tiên: error > timeout > over_budget > no_plan > no_workspace > forbidden > failed_tests > not_ready > passed.
pub fn decide_outcome(i: OutcomeInputs) -> &'static str {
    if i.error {
        "error"
    } else if i.timeout {
        "timeout"
    } else if i.over_budget {
        "over_budget"
    } else if i.no_plan {
        "no_plan"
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
