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

/// Đọc DB và file của một lượt thử, dựng bản tóm tắt ≤ `DIGEST_CAP` ký tự.
async fn build_digest(r: &AttemptResult, dir: &Path) -> Result<String> {
    let result_json = serde_json::to_string(&json!({
        "task": r.task, "arm": r.arm, "attempt": r.attempt, "outcome": r.outcome, "ready": r.ready, "hidden_pass": r.hidden_pass,
        "forbidden_touched": r.forbidden_touched, "nudged": r.nudged, "cost_usd": r.cost_usd, "runs_by_agent": r.runs_by_agent,
        "coder_rounds": r.coder_rounds, "review_rejections": r.review_rejections, "test_failures": r.test_failures,
        "grade_exit_code": r.grade_exit_code, "error": r.error, "duration_s": r.duration_s,
    }))?;
    let (mut plan, mut turns, mut verdicts) = (String::new(), String::new(), String::new());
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
        let vs: Vec<(String, i64, String, String)> =
            sqlx::query_as("SELECT kind, passed, agent, summary FROM verdicts ORDER BY created_at").fetch_all(&pool).await.unwrap_or_default();
        for (kind, passed, agent, summary) in vs {
            verdicts.push_str(&format!("- {kind} {} ({agent}): {}\n", if passed != 0 { "đạt" } else { "KHÔNG đạt" }, head_chars(&summary, 400)));
        }
        pool.close().await;
    }
    let grade = std::fs::read_to_string(dir.join("grade.log")).map(|s| tail_chars(&s, 2500)).unwrap_or_default();
    let diffstat = format!("{} file, +{} -{}", r.files_changed, r.insertions, r.deletions);
    let forbidden = if r.forbidden_touched.is_empty() { String::new() } else { r.forbidden_touched.join(", ") };
    Ok(assemble_digest(
        &[
            ("Kết quả", result_json, 2500),
            ("Kế hoạch của lead", plan, 1800),
            ("Các lượt của lead (câu trả lời cuối)", turns, 3600),
            ("Phán quyết test/review", verdicts, 1500),
            ("Đuôi grade.log", grade, 2500),
            ("File bị cấm đã đụng", forbidden, 300),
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
        git_read_only: false,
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
