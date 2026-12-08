//! `studio eval label <round>`: gán nhãn nguyên nhân thất bại (phân loại MAST, Cemri và cộng sự 2025) cho các lượt không đạt,
//! bằng một agent không có tool đọc bản tóm tắt của lượt thử.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use studio_core::{AgentDef, RunEvent, RunRequest};
use studio_runtime::{AgentRuntime, ClaudeSdkRuntime};
use tokio::sync::mpsc;

use super::result::AttemptResult;
use super::run::read_results;
use super::util::{head_chars, round_dir, tail_chars};

/// Tối đa số ký tự của bản tóm tắt đưa cho agent gán nhãn.
pub const DIGEST_CAP: usize = 12_000;
/// Trần chi phí cho một lần gán nhãn, USD.
const LABEL_BUDGET_USD: f64 = 0.2;
const LABELER_FILE: &str = "evals/agents/eval-labeler.md";

/// Các mode lỗi của MAST, cộng ENV (môi trường/harness) và OTHER.
pub const MODES: &[&str] = &[
    "FM-1.1", "FM-1.2", "FM-1.3", "FM-1.4", "FM-1.5", "FM-2.1", "FM-2.2", "FM-2.3", "FM-2.4", "FM-2.5", "FM-2.6", "FM-3.1", "FM-3.2",
    "FM-3.3", "ENV", "OTHER",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Label {
    pub round: String,
    pub task: String,
    pub arm: String,
    pub attempt: u32,
    pub mode: String,
    pub category: String,
    pub reason: String,
    pub cost_usd: f64,
}

pub fn read_labels(path: &Path) -> Vec<Label> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines().filter_map(|l| serde_json::from_str(l.trim()).ok()).collect()
}

#[derive(Debug, PartialEq)]
pub struct Parsed {
    pub mode: String,
    pub category: String,
    pub reason: String,
}

/// Đưa mode về dạng chuẩn ("fm 1.1", "1.1", "fm-1.1" -> "FM-1.1"); không nhận ra thì "OTHER".
pub fn normalize_mode(raw: &str) -> String {
    let up = raw.trim().to_uppercase();
    if up == "ENV" || up == "OTHER" {
        return up;
    }
    let digits = up.trim_start_matches("FM").trim_start_matches(['-', ' ', '_']);
    let candidate = format!("FM-{digits}");
    if MODES.contains(&candidate.as_str()) { candidate } else { "OTHER".into() }
}

/// Tìm đối tượng JSON `{...}` đầu tiên có khoá `mode` trong văn bản (chịu được rào ```json, lời dẫn, ngoặc trong chuỗi).
pub fn parse_label(text: &str) -> Option<Parsed> {
    let bytes: Vec<char> = text.chars().collect();
    for start in 0..bytes.len() {
        if bytes[start] != '{' {
            continue;
        }
        let Some(end) = balanced_end(&bytes, start) else { continue };
        let slice: String = bytes[start..=end].iter().collect();
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&slice)
            && let Some(mode) = obj.get("mode").and_then(Value::as_str)
        {
            let get = |k: &str| obj.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
            return Some(Parsed { mode: normalize_mode(mode), category: get("category"), reason: get("reason") });
        }
    }
    None
}

/// Chỉ số ký tự `}` đóng khớp với `{` ở `start`, bỏ qua ngoặc nằm trong chuỗi.
fn balanced_end(chars: &[char], start: usize) -> Option<usize> {
    let (mut depth, mut in_str, mut esc) = (0usize, false, false);
    for (i, &c) in chars.iter().enumerate().skip(start) {
        if in_str {
            match (esc, c) {
                (true, _) => esc = false,
                (false, '\\') => esc = true,
                (false, '"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Ghép các mục thành bản tóm tắt: mỗi mục bị cắt theo trần riêng, cả bản không quá `cap` ký tự.
pub fn assemble_digest(sections: &[(&str, String, usize)], cap: usize) -> String {
    let mut out = String::new();
    for (title, body, limit) in sections {
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        out.push_str(&format!("## {title}\n{}\n\n", head_chars(body, *limit)));
    }
    head_chars(out.trim_end(), cap)
}

/// Số phần tử của một mảng JSON lưu trong cột `*_json` (NULL hoặc hỏng thì 0).
fn json_array_len(json: Option<&str>) -> usize {
    json.and_then(|j| serde_json::from_str::<Vec<Value>>(j).ok()).map_or(0, |v| v.len())
}

/// Phần của dòng `test_runs` chỉ DB mới có (cột `block_reason`, `exit_code`), để dựng đúng câu của cổng.
#[derive(Clone, Copy)]
struct HeadBlock<'a> {
    reason: Option<&'a str>,
    exit_code: Option<i64>,
    /// `tests_json` của lần chạy: cho biết test bị mất nào vẫn còn mà bị bỏ qua ở HEAD (`studio_engine::skipped_in_missing`).
    tests_json: Option<&'a str>,
}

/// Một dòng cho lần engine chạy test trên HEAD: trạng thái, commit ngắn, số test mới hỏng và số test biến mất so với baseline.
/// Lần `failed` của DB mới (có `block_reason`) dùng đúng câu của cổng (`studio_engine::block_message`): chặn chỉ vì mã thoát thì nêu lý do
/// thật, không còn "0 test mới hỏng, 0 test mất", và test bị bỏ qua ở HEAD được gọi đúng là "bị bỏ qua". `block` chỉ có khi DB có cột
/// `block_reason`; DB của các vòng cũ (không có cột) và lần `passed` giữ dòng đếm số test.
fn format_head_run(status: &str, commit_sha: &str, new_failures_json: Option<&str>, missing_json: Option<&str>, block: Option<HeadBlock>) -> String {
    let short: String = commit_sha.chars().take(8).collect();
    let (new_failures, missing) = (json_array_len(new_failures_json), json_array_len(missing_json));
    match block {
        Some(b) if status == "failed" => {
            let missing_ids: Vec<String> = missing_json.and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default();
            let skipped = studio_engine::skipped_in_missing(b.tests_json, &missing_ids).len();
            format!("- {status} @ {short}: {}", studio_engine::block_message(b.reason, b.exit_code, new_failures, missing, skipped))
        }
        _ => format!("- {status} @ {short}: {new_failures} test mới hỏng, {missing} test mất"),
    }
}

/// Các lần engine chạy test trên HEAD của việc (`test_runs`, `kind = 'head'`) theo thứ tự thời gian. DB của vòng cũ không có cột
/// `block_reason` (và có thể không có `exit_code`): phát hiện bằng `pragma_table_info` rồi rơi về dòng đếm số test, không bỏ dòng nào.
async fn head_test_runs_text(pool: &sqlx::SqlitePool) -> String {
    let has_reason: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('test_runs') WHERE name IN ('block_reason', 'exit_code')")
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    if has_reason == 2 {
        // `tests_json` chỉ dùng để gọi đúng "bị bỏ qua"; thiếu cột thì đọc NULL (coi như biến mất), không bỏ dòng nào.
        let has_tests: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('test_runs') WHERE name = 'tests_json'")
            .fetch_one(pool)
            .await
            .unwrap_or(0);
        let tests_col = if has_tests == 1 { "tests_json" } else { "NULL" };
        type Row = (String, String, Option<String>, Option<String>, Option<String>, Option<i64>, Option<String>);
        let runs: Vec<Row> = sqlx::query_as(&format!(
            "SELECT status, commit_sha, new_failures_json, missing_json, block_reason, exit_code, {tests_col} FROM test_runs WHERE kind = 'head' \
             ORDER BY started_at, rowid"
        ))
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        return runs
            .iter()
            .map(|(s, c, n, m, r, e, t)| {
                let block = HeadBlock { reason: r.as_deref(), exit_code: *e, tests_json: t.as_deref() };
                format_head_run(s, c, n.as_deref(), m.as_deref(), Some(block)) + "\n"
            })
            .collect();
    }
    let runs: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT status, commit_sha, new_failures_json, missing_json FROM test_runs WHERE kind = 'head' ORDER BY started_at, rowid",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    runs.iter().map(|(s, c, n, m)| format_head_run(s, c, n.as_deref(), m.as_deref(), None) + "\n").collect()
}

/// Test bị xoá/đổi tên mà lead khai báo lúc request_merge (cột `workspaces.removed_tests_*` của việc mới nhất). DB của vòng cũ không có hai
/// cột này (phát hiện bằng `pragma_table_info`): trả chuỗi rỗng nên mục bị bỏ khỏi bản tóm tắt. Mỗi dòng ghi commit ngắn lúc khai báo.
async fn removed_tests_text(pool: &sqlx::SqlitePool) -> String {
    let has: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('workspaces') WHERE name IN ('removed_tests_json', 'removed_tests_commit')")
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    if has != 2 {
        return String::new();
    }
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT removed_tests_json, removed_tests_commit FROM workspaces ORDER BY created_at DESC, rowid DESC LIMIT 1")
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
    let Some((Some(json), commit)) = row else { return String::new() };
    let items: Vec<Value> = serde_json::from_str(&json).unwrap_or_default();
    let short: String = commit.as_deref().unwrap_or("?").chars().take(8).collect();
    items
        .iter()
        .filter_map(|v| Some(format!("- @ {short}: {} — {}\n", v.get("test")?.as_str()?, head_chars(v.get("reason")?.as_str()?, 200))))
        .collect()
}

/// Phán quyết review của lead (`verdicts`, `kind = 'review'`).
async fn review_verdicts_text(pool: &sqlx::SqlitePool) -> String {
    let vs: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT passed, agent, summary FROM verdicts WHERE kind = 'review' ORDER BY created_at, rowid").fetch_all(pool).await.unwrap_or_default();
    vs.iter()
        .map(|(passed, agent, summary)| format!("- review {} ({agent}): {}\n", if *passed != 0 { "đạt" } else { "KHÔNG đạt" }, head_chars(summary, 400)))
        .collect()
}

/// Đọc DB và file của một lượt thử, dựng bản tóm tắt ≤ `DIGEST_CAP` ký tự.
async fn build_digest(r: &AttemptResult, dir: &Path) -> Result<String> {
    let result_json = serde_json::to_string(&json!({
        "task": r.task, "arm": r.arm, "attempt": r.attempt, "outcome": r.outcome, "ready": r.ready, "hidden_pass": r.hidden_pass,
        "forbidden_touched": r.forbidden_touched, "out_of_scope_files": r.out_of_scope_files, "nudged": r.nudged, "cost_usd": r.cost_usd, "runs_by_agent": r.runs_by_agent,
        "coder_rounds": r.coder_rounds, "review_rejections": r.review_rejections, "test_failures": r.test_failures, "removed_tests": r.removed_tests,
        "grade_exit_code": r.grade_exit_code, "error": r.error, "duration_s": r.duration_s,
    }))?;
    let (mut plan, mut turns, mut verdicts, mut test_runs, mut removed) = (String::new(), String::new(), String::new(), String::new(), String::new());
    let db = dir.join("studio.db");
    if db.is_file() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&db).create_if_missing(false))
            .await
            .context("mở studio.db của lượt thử")?;
        if let Ok(Some(body)) = sqlx::query_scalar::<_, String>("SELECT body FROM plans ORDER BY version DESC LIMIT 1").fetch_optional(&pool).await {
            plan = body;
        }
        let runs: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT COALESCE(turn, agent), status, result, error FROM runs WHERE conversation_id IS NOT NULL ORDER BY started_at, rowid",
        )
        .fetch_all(&pool)
        .await
        .unwrap_or_default();
        for (turn, status, result, error) in runs {
            turns.push_str(&format!("[{turn} · {status}] {}\n", head_chars(result.as_deref().unwrap_or(""), 1200)));
            if let Some(e) = error {
                turns.push_str(&format!("  lỗi: {}\n", head_chars(&e, 300)));
            }
        }
        verdicts = review_verdicts_text(&pool).await;
        test_runs = head_test_runs_text(&pool).await;
        removed = removed_tests_text(&pool).await;
        pool.close().await;
    }
    let grade = std::fs::read_to_string(dir.join("grade.log")).map(|s| tail_chars(&s, 2500)).unwrap_or_default();
    let diffstat = format!("{} file, +{} -{}", r.files_changed, r.insertions, r.deletions);
    let forbidden = r.forbidden_touched.join(", ");
    let out_of_scope = r.out_of_scope_files.join(", ");
    Ok(assemble_digest(
        &[
            ("Kết quả", result_json, 2500),
            ("Kế hoạch của lead", plan, 1800),
            ("Các lượt của lead (câu trả lời cuối)", turns, 3600),
            ("Engine chạy test trên HEAD", test_runs, 800),
            ("Test khai báo xoá/đổi tên", removed, 800),
            ("Phán quyết review", verdicts, 1500),
            ("Đuôi grade.log", grade, 2500),
            ("File bị cấm đã đụng", forbidden, 300),
            ("File ngoài phạm vi đã đụng (chỉ ghi nhận, không đổi kết quả)", out_of_scope, 300),
            ("Diffstat", diffstat, 100),
        ],
        DIGEST_CAP,
    ))
}

pub async fn run(round: &str, max_usd: f64, runner_entry: PathBuf) -> Result<()> {
    if !max_usd.is_finite() || max_usd <= 0.0 {
        bail!("--max-usd phải là số hữu hạn lớn hơn 0");
    }
    let dir = round_dir(round);
    let results = read_results(&dir.join("results.jsonl"));
    if results.is_empty() {
        bail!("không có kết quả trong {}", dir.join("results.jsonl").display());
    }
    let labels_path = dir.join("labels.jsonl");
    let labeled: HashSet<(String, String, u32)> = read_labels(&labels_path).into_iter().map(|l| (l.task, l.arm, l.attempt)).collect();
    let todo: Vec<&AttemptResult> = results.iter().filter(|r| !r.passed && !labeled.contains(&(r.task.clone(), r.arm.clone(), r.attempt))).collect();
    if todo.is_empty() {
        eprintln!("[eval] không còn lượt thất bại nào chưa gán nhãn");
        return Ok(());
    }

    let mut def = AgentDef::load(Path::new(LABELER_FILE))?;
    def.tools.clear();
    if !runner_entry.exists() {
        bail!("chưa build runner: {} (chạy `npm run build` trong runner-claude/)", runner_entry.display());
    }
    let rt: Arc<dyn AgentRuntime> =
        Arc::new(ClaudeSdkRuntime::new(std::path::absolute(&runner_entry)?).with_claude_exe(std::env::var_os("STUDIO_CLAUDE_EXE").map(PathBuf::from)));
    eprintln!("[eval] gán nhãn {} lượt bằng {} (trần ${max_usd:.2})", todo.len(), def.model);

    let mut spent = 0.0;
    for r in todo {
        if spent >= max_usd {
            eprintln!("[eval] chạm trần chi phí gán nhãn ${max_usd:.2}, dừng");
            break;
        }
        let attempt_dir = PathBuf::from(&r.dir);
        let cwd = if attempt_dir.is_dir() { attempt_dir.clone() } else { dir.clone() };
        let digest = build_digest(r, &attempt_dir).await?;
        let (asked, cost) = ask(rt.clone(), def.clone(), digest, std::path::absolute(&cwd)?).await;
        // Tiền đã tiêu thì tính vào trần kể cả khi lượt gán nhãn kết thúc bằng lỗi.
        spent += cost;
        let text = match asked {
            Ok(t) => t,
            Err(e) => {
                eprintln!("[eval] {}/{} lần {}: gán nhãn lỗi (đã tiêu ${cost:.4}): {e:#}", r.task, r.arm, r.attempt);
                continue;
            }
        };
        let parsed = parse_label(&text).unwrap_or_else(|| Parsed { mode: "OTHER".into(), category: "không phân tích được".into(), reason: head_chars(&text, 300) });
        eprintln!("[eval] {}/{} lần {} -> {} ({})", r.task, r.arm, r.attempt, parsed.mode, parsed.category);
        let label = Label {
            round: r.round.clone(),
            task: r.task.clone(),
            arm: r.arm.clone(),
            attempt: r.attempt,
            mode: parsed.mode,
            category: parsed.category,
            reason: parsed.reason,
            cost_usd: cost,
        };
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&labels_path)?;
        writeln!(f, "{}", serde_json::to_string(&label)?)?;
    }
    eprintln!("[eval] chi phí gán nhãn ${spent:.4}");
    Ok(())
}

/// Chạy agent gán nhãn một lượt, trả (kết quả văn bản hoặc lỗi, chi phí). Chi phí được trả cả khi lượt kết thúc bằng lỗi: tiền đã tiêu thì vẫn tính vào trần.
async fn ask(rt: Arc<dyn AgentRuntime>, def: AgentDef, prompt: String, cwd: PathBuf) -> (Result<String>, f64) {
    let req = RunRequest {
        run_id: uuid::Uuid::new_v4(),
        agent: def,
        prompt,
        cwd,
        max_budget_usd: Some(LABEL_BUDGET_USD),
        mcp: None,
        session: None,
        read_dirs: Vec::new(),
        mcp_servers: Default::default(),
    };
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move { rt.run(req, tx).await });
    let mut texts = String::new();
    let mut done: Option<(String, f64)> = None;
    let mut error = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            RunEvent::Text { text } => texts.push_str(&text),
            RunEvent::Done { result, cost_usd, .. } => done = Some((result, cost_usd.unwrap_or(0.0))),
            RunEvent::Error { message, cost_usd, .. } => error = Some((message, cost_usd.unwrap_or(0.0))),
            _ => {}
        }
    }
    let joined = match task.await {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(format!("{e:#}")),
        Err(e) => Some(format!("{e}")),
    };
    let (res, cost) = label_outcome(done, error, texts);
    match (res, joined) {
        (Ok(_), Some(e)) => (Err(anyhow::anyhow!(e)), cost),
        (res, _) => (res, cost),
    }
}

/// Gộp các sự kiện cuối thành (kết quả, chi phí); lượt kết thúc bằng lỗi vẫn mang chi phí đã báo.
fn label_outcome(done: Option<(String, f64)>, error: Option<(String, f64)>, texts: String) -> (Result<String>, f64) {
    match (done, error) {
        (Some((result, cost)), _) => (Ok(if result.trim().is_empty() { texts } else { result }), cost),
        (None, Some((m, cost))) => (Err(anyhow::anyhow!("{m}")), cost),
        _ => (Err(anyhow::anyhow!("không có sự kiện kết thúc")), 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_json() {
        let p = parse_label(r#"{"mode":"FM-3.2","category":"Verification","reason":"không chạy test"}"#).unwrap();
        assert_eq!(p, Parsed { mode: "FM-3.2".into(), category: "Verification".into(), reason: "không chạy test".into() });
    }

    #[test]
    fn parses_fenced_and_chatty_json_with_braces_in_strings() {
        let text = "Đây là nhãn:\n```json\n{\"mode\": \"fm-2.3\", \"category\": \"x {y}\", \"reason\": \"lệch \\\"đề\\\" {bài}\"}\n```\nxong";
        let p = parse_label(text).unwrap();
        assert_eq!(p.mode, "FM-2.3");
        assert_eq!(p.category, "x {y}");
        assert!(p.reason.contains("{bài}"));
    }

    #[test]
    fn skips_objects_without_mode_and_unknown_modes_become_other() {
        let p = parse_label(r#"{"a":1} rồi {"mode":"FM-9.9","reason":"?"}"#).unwrap();
        assert_eq!(p.mode, "OTHER");
        assert_eq!(parse_label(r#"{"mode":"env"}"#).unwrap().mode, "ENV");
        assert_eq!(normalize_mode("1.1"), "FM-1.1");
        assert_eq!(normalize_mode("FM 3.3"), "FM-3.3");
    }

    #[test]
    fn rejects_text_without_json() {
        assert!(parse_label("không có gì").is_none());
        assert!(parse_label("{chưa đóng").is_none());
        assert!(parse_label(r#"{"category":"x"}"#).is_none());
    }

    #[test]
    fn digest_is_capped_and_skips_empty() {
        let big = "x".repeat(50_000);
        let d = assemble_digest(&[("A", big.clone(), 8000), ("B", "".into(), 10), ("C", big, 8000)], DIGEST_CAP);
        assert!(d.chars().count() <= DIGEST_CAP + 1);
        assert!(d.contains("## A") && !d.contains("## B"));
    }

    #[test]
    fn head_run_line_counts_new_failures_and_missing() {
        assert_eq!(
            format_head_run("failed", "0123456789abcdef", Some(r#"["a.test.js::x","b.test.js::y"]"#), Some(r#"["c.test.js::z"]"#), None),
            "- failed @ 01234567: 2 test mới hỏng, 1 test mất"
        );
        assert_eq!(format_head_run("passed", "abc", None, Some("không phải json"), None), "- passed @ abc: 0 test mới hỏng, 0 test mất");
    }

    #[test]
    fn head_run_line_uses_the_gate_text_for_exit_code_only_blocks() {
        for (reason, needle) in [
            ("unrecognized_baseline_failing", "`test_command`"),
            ("unrecognized_baseline_clean", "nhánh gốc chạy sạch"),
            ("head_report_lost", "thay đổi của việc"),
            ("no_baseline", "không có kết quả baseline"),
            ("outside_tests", "ngoài từng test"),
        ] {
            let line = format_head_run("failed", "0123456789abcdef", Some("[]"), Some("[]"), Some(block(Some(reason), Some(3), None)));
            assert!(line.starts_with("- failed @ 01234567: test HỎNG: ") && line.contains(needle) && line.contains("mã thoát 3"), "{line}");
            assert!(!line.contains("0 test mới hỏng"), "{line}");
        }
        // Có test mới hỏng: câu của cổng nêu số; lần qua: vẫn là dòng đếm.
        assert_eq!(
            format_head_run("failed", "0123456789abcdef", Some(r#"["a"]"#), Some("[]"), Some(block(None, Some(1), None))),
            "- failed @ 01234567: test HỎNG: 1 test mới hỏng, 0 test đang qua ở nhánh gốc nay biến mất"
        );
        assert_eq!(format_head_run("passed", "abc", Some("[]"), Some("[]"), Some(block(None, Some(0), None))), "- passed @ abc: 0 test mới hỏng, 0 test mất");
    }

    fn block<'a>(reason: Option<&'a str>, exit_code: Option<i64>, tests_json: Option<&'a str>) -> HeadBlock<'a> {
        HeadBlock { reason, exit_code, tests_json }
    }

    /// Test bị mất mà vẫn còn ở HEAD ở trạng thái bị bỏ qua (`skipped_base` trong `tests_json`) được gọi đúng là "bị bỏ qua", như câu của cổng.
    #[test]
    fn head_run_line_names_tests_skipped_at_head() {
        let tests = r#"{"t.test.js::b":{"status":"skipped","norm":"t.test.js::b","seq":1,"skipped_base":"t.test.js::b"}}"#;
        let only_skipped = format_head_run("failed", "0123456789abcdef", Some("[]"), Some(r#"["t.test.js::b"]"#), Some(block(None, Some(0), Some(tests))));
        assert!(only_skipped.contains("1 test đang qua ở nhánh gốc nay bị bỏ qua (skip/xit/todo) ở HEAD"), "{only_skipped}");
        let mixed =
            format_head_run("failed", "0123456789abcdef", Some("[]"), Some(r#"["t.test.js::a","t.test.js::b"]"#), Some(block(None, Some(0), Some(tests))));
        assert!(mixed.contains("2 test đang qua ở nhánh gốc nay biến mất hoặc bị bỏ qua (1 test bị bỏ qua ở HEAD)"), "{mixed}");
        // `tests_json` NULL (hay dòng cũ không có `skipped_base`): coi như biến mất.
        let unknown = format_head_run("failed", "0123456789abcdef", Some("[]"), Some(r#"["t.test.js::b"]"#), Some(block(None, Some(0), None)));
        assert!(unknown.contains("1 test đang qua ở nhánh gốc nay biến mất"), "{unknown}");
    }

    #[tokio::test]
    async fn digest_reads_block_reason_when_the_column_exists() {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::query(
            "CREATE TABLE test_runs (kind TEXT, status TEXT, commit_sha TEXT, new_failures_json TEXT, missing_json TEXT, started_at TEXT, \
             exit_code INTEGER, block_reason TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO test_runs VALUES ('head', 'failed', 'aaaaaaaaaaaa', '[]', '[]', '1', 2, 'outside_tests'), \
             ('head', 'failed', 'bbbbbbbbbbbb', '[\"t\"]', '[]', '2', 1, NULL), ('head', 'passed', 'cccccccccccc', '[]', '[]', '3', 0, NULL), \
             ('baseline', 'failed', 'dddddddddddd', NULL, NULL, '0', 1, NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let text = head_test_runs_text(&pool).await;
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].starts_with("- failed @ aaaaaaaa: test HỎNG: ") && lines[0].contains("ngoài từng test") && !lines[0].contains("0 test mới hỏng"), "{text}");
        assert_eq!(lines[1], "- failed @ bbbbbbbb: test HỎNG: 1 test mới hỏng, 0 test đang qua ở nhánh gốc nay biến mất");
        assert_eq!(lines[2], "- passed @ cccccccc: 0 test mới hỏng, 0 test mất");
    }

    #[tokio::test]
    async fn digest_sections_come_from_test_runs_and_review_verdicts() {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE test_runs (kind TEXT, status TEXT, commit_sha TEXT, new_failures_json TEXT, missing_json TEXT, started_at TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE verdicts (kind TEXT, passed INTEGER, agent TEXT, summary TEXT, created_at TEXT)").execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO test_runs VALUES ('baseline', 'failed', 'b0b0b0b0b0', NULL, NULL, '1'), \
             ('head', 'failed', 'aaaaaaaaaaaa', '[\"t::1\"]', '[]', '2'), ('head', 'passed', 'bbbbbbbbbbbb', '[]', '[]', '3')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO verdicts VALUES ('test', 0, 'tester', 'cũ', '1'), ('review', 0, 'tech-lead', 'thiếu test', '2')")
            .execute(&pool)
            .await
            .unwrap();
        let runs = head_test_runs_text(&pool).await;
        assert_eq!(runs, "- failed @ aaaaaaaa: 1 test mới hỏng, 0 test mất\n- passed @ bbbbbbbb: 0 test mới hỏng, 0 test mất\n");
        let verdicts = review_verdicts_text(&pool).await;
        assert_eq!(verdicts, "- review KHÔNG đạt (tech-lead): thiếu test\n");
    }

    #[tokio::test]
    async fn digest_lists_declared_removed_tests_and_skips_old_schema() {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        // DB cũ: không có hai cột => không có mục.
        sqlx::query("CREATE TABLE workspaces (id TEXT, created_at TEXT)").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO workspaces VALUES ('w', '1')").execute(&pool).await.unwrap();
        assert_eq!(removed_tests_text(&pool).await, "");
        assert!(!assemble_digest(&[("Test khai báo xoá/đổi tên", removed_tests_text(&pool).await, 800)], 1000).contains("Test khai báo"));
        // DB mới: liệt kê từng khai báo kèm lý do; NULL thì không có mục.
        sqlx::query("ALTER TABLE workspaces ADD COLUMN removed_tests_json TEXT").execute(&pool).await.unwrap();
        sqlx::query("ALTER TABLE workspaces ADD COLUMN removed_tests_commit TEXT").execute(&pool).await.unwrap();
        assert_eq!(removed_tests_text(&pool).await, "");
        sqlx::query("UPDATE workspaces SET removed_tests_json = ?, removed_tests_commit = 'abcdef0123456789'")
            .bind(r#"[{"test":"a.test.js::cũ","reason":"luật đổi"}]"#)
            .execute(&pool)
            .await
            .unwrap();
        let text = removed_tests_text(&pool).await;
        assert_eq!(text, "- @ abcdef01: a.test.js::cũ — luật đổi\n");
        let digest = assemble_digest(&[("Test khai báo xoá/đổi tên", text, 800)], 1000);
        assert!(digest.starts_with("## Test khai báo xoá/đổi tên\n- @ abcdef01"), "{digest}");
    }

    #[test]
    fn failed_label_run_still_reports_its_cost() {
        let (res, cost) = label_outcome(None, Some(("hỏng".into(), 0.07)), String::new());
        assert!(res.is_err());
        assert!((cost - 0.07).abs() < 1e-9);
        let (res, cost) = label_outcome(Some(("{}".into(), 0.02)), None, String::new());
        assert_eq!(res.unwrap(), "{}");
        assert!((cost - 0.02).abs() < 1e-9);
        assert_eq!(label_outcome(None, None, String::new()).1, 0.0);
    }
}
