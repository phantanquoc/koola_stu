//! `studio eval run`: điều phối các lượt thử, mỗi lượt là một tiến trình con riêng.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::arms::{self, Arm};
use super::paths;
use super::report;
use super::result::{Aborted, AttemptResult, read_aborted, spent_for_cap};use super::task::{self, Task};
use super::util::{self, force_remove_dir, tail_chars};
use crate::Cli;

pub struct RunArgs {
    pub tasks: Vec<String>,
    pub arms: Vec<String>,
    pub max_usd: f64,
    pub attempt_max_usd: f64,
    pub rerun_disagreements: u32,
    pub round: Option<String>,
    pub timeout_min: u64,
    pub keep: bool,
    pub runner_entry: PathBuf,
}

/// Một lượt thử cần chạy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub task: String,
    pub arm: String,
    pub attempt: u32,
}

pub type Key = (String, String, u32);

/// Đọc `results.jsonl`; dòng hỏng bị bỏ qua. File chưa có thì rỗng.
pub fn read_results(path: &Path) -> Vec<AttemptResult> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines().filter_map(|l| serde_json::from_str::<AttemptResult>(l.trim()).ok()).collect()
}

/// Các lượt đã có kết quả: (bài, arm, lượt).
pub fn done_keys(results: &[AttemptResult]) -> HashSet<Key> {
    results.iter().map(|r| (r.task.clone(), r.arm.clone(), r.attempt)).collect()
}

/// Tổng chi phí đã ghi nhận.
pub fn total_cost(results: &[AttemptResult]) -> f64 {
    results.iter().map(|r| r.cost_usd).sum()
}

/// Lượt thứ `attempt` của mọi cặp (bài, arm), bài trước, arm xen kẽ (t1/a, t1/b, t2/a, ...), bỏ lượt đã xong (resume).
pub fn plan_jobs(tasks: &[String], arms: &[String], attempts: std::ops::RangeInclusive<u32>, done: &HashSet<Key>) -> Vec<Job> {
    let mut jobs = Vec::new();
    for t in tasks {
        for n in attempts.clone() {
            for a in arms {
                if !done.contains(&(t.clone(), a.clone(), n)) {
                    jobs.push(Job { task: t.clone(), arm: a.clone(), attempt: n });
                }
            }
        }
    }
    jobs
}

/// Bài mà các arm bất đồng về kết quả. Chỉ tính lượt `only_attempt` nếu có; không thì so tỉ lệ pass của từng arm.
/// Cần ít nhất hai arm có dữ liệu.
pub fn disagreements(results: &[AttemptResult], only_attempt: Option<u32>) -> Vec<String> {
    // (bài) -> (arm) -> (pass, tổng)
    let mut by: BTreeMap<&str, BTreeMap<&str, (u32, u32)>> = BTreeMap::new();
    for r in results.iter().filter(|r| only_attempt.is_none_or(|n| r.attempt == n)) {
        let e = by.entry(&r.task).or_default().entry(&r.arm).or_default();
        e.1 += 1;
        e.0 += u32::from(r.passed);
    }
    by.into_iter()
        .filter(|(_, arms)| {
            let rates: Vec<(u32, u32)> = arms.values().copied().collect();
            rates.len() >= 2 && rates.iter().any(|&(p, n)| p * rates[0].1 != rates[0].0 * n)
        })
        .map(|(t, _)| t.to_string())
        .collect()
}

fn append_jsonl<T: serde::Serialize>(path: &Path, v: &T) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", serde_json::to_string(v)?)?;
    Ok(())
}

fn append_result(path: &Path, r: &AttemptResult) -> Result<()> {
    append_jsonl(path, r)
}

/// Dòng JSON cuối cùng của stdout tiến trình con.
pub fn last_json_line(stdout: &str) -> Option<AttemptResult> {
    stdout.lines().rev().map(str::trim).find(|l| l.starts_with('{') && l.ends_with('}')).and_then(|l| serde_json::from_str(l).ok())
}

/// `<dir>/result.json` nếu có và đọc được (nguồn kết quả chính: ghi nguyên tử trước khi tiến trình con thoát).
pub fn read_result_file(dir: &Path) -> Option<AttemptResult> {
    let text = std::fs::read_to_string(dir.join("result.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Kết quả của một lượt: `result.json` là chính, dòng JSON cuối của stdout là phương án dự phòng.
pub fn pick_result(dir: &Path, stdout: &str) -> Option<AttemptResult> {
    read_result_file(dir).or_else(|| last_json_line(stdout))
}

/// Hạn cứng của một lượt thử: hạn `--timeout-min` + 90 giây chờ dừng (`wait_idle`) + 60 giây chốt cuối + hạn chấm + 300 giây đệm.
pub fn hard_limit_secs(timeout_min: u64, grade_timeout_secs: u64) -> u64 {
    timeout_min * 60 + 90 + 60 + grade_timeout_secs + 300
}

/// Có được bắt đầu một lượt mới không: phần đã tiêu (tính cả cận trên của lượt chưa đủ chi phí) cộng trần của lượt mới không vượt trần vòng.
pub fn can_start(spent_for_cap: f64, attempt_max_usd: f64, max_usd: f64) -> bool {
    spent_for_cap + attempt_max_usd <= max_usd + 1e-9
}

/// Chi phí đọc từ `<dir>/studio.db` của một lượt thử đã chết hoặc bị bỏ.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DbSpend {
    /// Tổng `runs.cost_usd` đã ghi.
    pub recorded: f64,
    /// Số lượt chạy chưa ghi chi phí và tổng ngân sách tối đa của chúng (`result::unrecorded_runs`).
    pub unrecorded_runs: u32,
    pub unrecorded_budget: f64,
    /// DB có nhưng không đọc được: không biết gì về chi phí.
    pub unreadable: bool,
    pub note: Option<String>,
}

impl DbSpend {
    /// Số tiền tính vào trần: đã ghi cộng ngân sách tối đa của các lượt chạy chưa ghi. DB không đọc được thì không biết
    /// lượt đó tiêu bao nhiêu nên lấy không thấp hơn trần của một lượt thử.
    pub fn for_cap(&self, attempt_max_usd: f64) -> f64 {
        let known = round6(self.recorded + self.unrecorded_budget);
        if self.unreadable { known.max(attempt_max_usd) } else { known }
    }
}

fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// Đọc chi phí từ `<dir>/studio.db`. Engine mở DB ở chế độ WAL nên sau khi tiến trình bị kill, các dòng mới nhất có thể chỉ
/// còn trong file `-wal`: mở chỉ đọc/`immutable` sẽ bỏ sót hoặc không đọc được chúng. DB này thuộc về chính lượt thử đã chết
/// (không còn ai ghi), nên mở bình thường (đọc-ghi) để SQLite phục hồi từ `-wal` là an toàn và cho số liệu đúng.
/// DB không có thì chi phí 0 (lượt thử chưa kịp mở engine); có mà không mở được thì `unreadable`.
pub async fn db_spend(dir: &Path) -> DbSpend {
    use sqlx::Connection;
    let db = dir.join("studio.db");
    if !db.is_file() {
        return DbSpend { note: Some("không có studio.db nên chi phí tính là 0".into()), ..Default::default() };
    }
    let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(&db).create_if_missing(false).busy_timeout(Duration::from_secs(5));
    let queried = async {
        let mut conn = sqlx::sqlite::SqliteConnection::connect_with(&opts).await?;
        let recorded: f64 = sqlx::query_scalar("SELECT CAST(COALESCE(SUM(cost_usd), 0.0) AS REAL) FROM runs").fetch_one(&mut conn).await?;
        let (n, budget) = super::result::unrecorded_runs(&mut conn).await?;
        let _ = conn.close().await;
        Ok::<_, sqlx::Error>((recorded, n, budget))
    }
    .await;
    match queried {
        Ok((recorded, unrecorded_runs, budget)) => DbSpend { recorded: round6(recorded), unrecorded_runs, unrecorded_budget: budget, ..Default::default() },
        Err(e) => DbSpend { unreadable: true, note: Some(format!("không đọc được chi phí từ studio.db ({e}) nên tính ít nhất bằng trần một lượt")), ..Default::default() },
    }
}

pub async fn run(cli: &Cli, a: &RunArgs) -> Result<()> {
    if !a.max_usd.is_finite() || a.max_usd <= 0.0 {
        bail!("--max-usd phải là số hữu hạn lớn hơn 0");
    }
    if !a.attempt_max_usd.is_finite() || a.attempt_max_usd <= 0.0 {
        bail!("--attempt-max-usd phải là số hữu hạn lớn hơn 0");
    }
    if a.attempt_max_usd > a.max_usd {
        bail!("--attempt-max-usd (${:.2}) lớn hơn --max-usd (${:.2}): không lượt nào được bắt đầu", a.attempt_max_usd, a.max_usd);
    }
    // Thư mục làm việc của agent phải nằm ngoài cây KOOLA_Studio (agent đi lên thư mục cha không được thấy lời giải): kiểm một lần
    // trước mọi lượt, để TEMP/TMP đặt sai thì dừng ngay thay vì để từng lượt thử lỗi sau khi đã tốn tiền chạy lead.
    util::ensure_outside(&util::work_base(), &std::env::current_dir().context("không biết thư mục hiện tại")?)?;
    let root = Path::new("evals");
    let arms_file = root.join("arms.toml");
    let all_arms = arms::load(&arms_file)?;
    let selected_arms = arms::select(all_arms, &a.arms)?;
    for arm in &selected_arms {
        arms::check_paths(arm)?;
    }
    let all_tasks = task::load_all(&root.join("tasks"))?;
    let missing = task::unmatched_filters(&all_tasks, &a.tasks);
    if !missing.is_empty() {
        bail!("không có bài hoặc thẻ nào tên: {}", missing.join(", "));
    }
    let mut tasks: Vec<Task> = Vec::new();
    for (id, t) in task::select(all_tasks, &a.tasks) {
        tasks.push(t.with_context(|| format!("bài '{id}' không hợp lệ"))?);
    }
    if tasks.is_empty() {
        bail!("không có bài nào để chạy");
    }
    if !a.runner_entry.exists() {
        bail!("chưa build runner: {} (chạy `npm run build` trong runner-claude/)", a.runner_entry.display());
    }

    let round = a.round.clone().unwrap_or_else(|| chrono::Local::now().format("%Y%m%d-%H%M").to_string());
    // Đường dẫn quá dài cho Windows làm git worktree lỗi sau khi lead đã tiêu tiền: kiểm ($0) trước khi chạy lượt nào.
    let arm_names_all: Vec<String> = selected_arms.iter().map(|x| x.name.clone()).collect();
    paths::preflight(&tasks, &round, &arm_names_all).await?;
    let round_dir = std::path::absolute(Path::new(util::EVALS_RESULTS).join(&round))?;
    std::fs::create_dir_all(&round_dir)?;
    let results_path = round_dir.join("results.jsonl");
    let arm_names: Vec<String> = selected_arms.iter().map(|x| x.name.clone()).collect();
    let task_ids: Vec<String> = tasks.iter().map(|t| t.id.clone()).collect();
    eprintln!("[eval] vòng {round}: {} bài × {} arm, trần ${:.2}", tasks.len(), arm_names.len(), a.max_usd);
    for t in &tasks {
        eprintln!("  bài {} ({}): {}", t.id, t.difficulty.as_deref().unwrap_or("?"), t.title);
        for w in t.warnings() {
            eprintln!("    cảnh báo: {w}");
        }
    }
    for arm in &selected_arms {
        eprintln!("  arm {}: {}", arm.name, arm.description);
    }

    let aborted_path = round_dir.join("aborted.jsonl");
    let mut ctx = Ctx { cli, a, round: &round, round_dir: &round_dir, results_path: &results_path, aborted_path: &aborted_path, tasks: &tasks, arms: &selected_arms, root };
    let mut skipped = Vec::new();

    // Lượt đầu.
    let results = read_results(&results_path);
    let jobs = plan_jobs(&task_ids, &arm_names, 1..=1, &done_keys(&results));
    if !jobs.is_empty() {
        skipped.extend(ctx.run_jobs(jobs).await?);
    }

    // Chạy lại những bài các arm bất đồng, vẫn dưới trần.
    if a.rerun_disagreements > 0 && skipped.is_empty() {
        let results = read_results(&results_path);
        let touched: Vec<String> = disagreements(&results, Some(1)).into_iter().filter(|t| task_ids.contains(t)).collect();
        if !touched.is_empty() {
            eprintln!("[eval] arm bất đồng ở: {}; chạy thêm tối đa {} lượt mỗi arm", touched.join(", "), a.rerun_disagreements);
        }
        let jobs = plan_jobs(&touched, &arm_names, 2..=1 + a.rerun_disagreements, &done_keys(&results));
        if !jobs.is_empty() {
            skipped.extend(ctx.run_jobs(jobs).await?);
        }
    }

    if !skipped.is_empty() {
        let spent = spent_for_cap(&read_results(&results_path), &read_aborted(&aborted_path), a.attempt_max_usd);
        eprintln!(
            "[eval] dừng sớm: đã tính ${spent:.2} + trần một lượt ${:.2} vượt trần vòng ${:.2}; bỏ qua {} lượt:",
            a.attempt_max_usd,
            a.max_usd,
            skipped.len()
        );
        for j in &skipped {
            eprintln!("  - {}/{} lần {}", j.task, j.arm, j.attempt);
        }
    }

    let results = read_results(&results_path);
    let labels = super::label::read_labels(&round_dir.join("labels.jsonl"));
    let md = report::render(&round, &results, &labels, &read_aborted(&aborted_path));
    std::fs::write(round_dir.join("report.md"), &md)?;
    println!("{md}");
    Ok(())
}

struct Ctx<'a> {
    cli: &'a Cli,
    a: &'a RunArgs,
    round: &'a str,
    round_dir: &'a Path,
    results_path: &'a Path,
    aborted_path: &'a Path,
    tasks: &'a [Task],
    arms: &'a [Arm],
    root: &'a Path,
}

impl Ctx<'_> {
    /// Chạy lần lượt; trả các lượt bị bỏ qua vì chạm trần chi phí.
    async fn run_jobs(&mut self, jobs: Vec<Job>) -> Result<Vec<Job>> {
        // Dọn mọi thư mục dở TRƯỚC khi quyết định lượt nào được bắt đầu: chi phí của chúng phải nằm trong tổng đã tiêu,
        // và được ghi lại dù lượt đó sau đó bị bỏ qua vì trần.
        let jobs = settle_leftovers(self.round, self.round_dir, self.results_path, self.aborted_path, self.a.attempt_max_usd, jobs).await?;
        let mut skipped = Vec::new();
        let total = jobs.len();
        for (i, job) in jobs.into_iter().enumerate() {
            let spent = spent_for_cap(&read_results(self.results_path), &read_aborted(self.aborted_path), self.a.attempt_max_usd);
            if !skipped.is_empty() || !can_start(spent, self.a.attempt_max_usd, self.a.max_usd) {
                skipped.push(job);
                continue;
            }
            eprintln!("[eval] ({}/{total}) {}/{} lần {} ...", i + 1, job.task, job.arm, job.attempt);
            let r = self.run_attempt(&job).await?;
            append_result(self.results_path, &r)?;
            eprintln!("{}", progress_line(&job, &r));
        }
        Ok(skipped)
    }

    async fn run_attempt(&self, job: &Job) -> Result<AttemptResult> {
        let task = self.tasks.iter().find(|t| t.id == job.task).context("bài biến mất")?;
        debug_assert!(self.arms.iter().any(|x| x.name == job.arm));
        let dir = attempt_dir(self.round_dir, job);
        let work = util::work_root(self.round, &job.task, &job.arm, job.attempt);
        let identify = |mut r: AttemptResult, started: Instant| {
            r = identify_result(r, self.round, job);
            if r.duration_s == 0.0 {
                r.duration_s = started.elapsed().as_secs_f64();
            }
            r
        };
        let started = Instant::now();
        // Thư mục dở của lần chạy trước đã được `settle_leftovers` dọn trước khi vào đây.
        std::fs::create_dir_all(&dir)?;
        let log_path = dir.join("attempt.log");
        let log = std::fs::File::create(&log_path)?;

        let exe = std::env::current_exe().context("không biết đường dẫn của chính studio")?;
        let abs = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let mut cmd = tokio::process::Command::new(exe);
        cmd.arg("--agents-dir").arg(abs(&self.cli.agents_dir));
        cmd.arg("--user-agents-dir").arg(abs(&self.cli.user_agents_dir));
        cmd.arg("--teams-dir").arg(abs(&self.cli.teams_dir));
        cmd.arg("--user-teams-dir").arg(abs(&self.cli.user_teams_dir));
        cmd.args(["eval", "attempt", "--task-dir"]).arg(abs(&task.dir));
        cmd.arg("--arm").arg(&job.arm);
        cmd.arg("--arms-file").arg(abs(&self.root.join("arms.toml")));
        cmd.arg("--out-dir").arg(&dir);
        cmd.arg("--round").arg(self.round);
        cmd.arg("--attempt").arg(job.attempt.to_string());
        cmd.arg("--timeout-min").arg(self.a.timeout_min.to_string());
        cmd.arg("--attempt-max-usd").arg(self.a.attempt_max_usd.to_string());
        cmd.arg("--runner-entry").arg(abs(&self.a.runner_entry));
        if self.a.keep {
            cmd.arg("--keep");
        }
        // Agent thừa kế môi trường của tiến trình con: bỏ các biến của cargo (CARGO_MANIFEST_DIR... trỏ vào cây KOOLA_Studio khi
        // chạy bằng `cargo run`) để khỏi lộ đường dẫn repo studio cho agent.
        for k in cargo_env_vars(std::env::vars_os().map(|(k, _)| k)) {
            cmd.env_remove(k);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(log).kill_on_drop(true);

        let child = cmd.spawn().context("không chạy được tiến trình con")?;
        // Job Object (KILL_ON_JOB_CLOSE) do hàm này giữ suốt lượt: `eval run` chết thì HĐH đóng handle và cả cây chết theo.
        let job_guard = util::guard_child(&child);
        // Hạn cứng = hạn lượt thử + thời gian dừng, chốt, chấm và đệm (cũ: cố định 10 phút, ngắn hơn hạn chấm cho phép).
        let hard_secs = hard_limit_secs(self.a.timeout_min, task.grade_timeout_secs);
        // Quá hạn thì terminate job rồi kill cả cây (gốc còn sống lúc kill) để cháu như claude.exe không mồ côi và tiếp tục tốn tiền.
        let waited = util::wait_kill_tree(child, Duration::from_secs(hard_secs), job_guard.as_ref()).await;
        // Lượt đã xong hoặc đã chết: diệt cả những tiến trình mồ côi còn sót trong job trước khi đọc kết quả/chi phí.
        if let Some(j) = &job_guard {
            j.terminate();
        }
        let dir_s = dir.to_string_lossy().into_owned();
        // `result.json` là nguồn chính; dòng JSON cuối của stdout là dự phòng (phần stdout đọc được được giữ kể cả khi ống bị giữ mở).
        let (stdout, status, timed_out, wait_err) = match &waited {
            Ok(o) => (String::from_utf8_lossy(&o.stdout).into_owned(), o.status, o.timed_out, None),
            Err(e) => (String::new(), None, false, Some(e.to_string())),
        };
        let mut result = match pick_result(&dir, &stdout) {
            Some(r) => r,
            None => {
                let msg = if timed_out {
                    format!("bị kill sau {} phút", hard_secs.div_ceil(60))
                } else if let Some(e) = wait_err {
                    format!("chờ tiến trình con lỗi: {e}")
                } else {
                    let tail = tail_chars(&std::fs::read_to_string(&log_path).unwrap_or_default(), 600);
                    format!("tiến trình con thoát mã {:?} mà không có kết quả: {tail}", status.and_then(|s| s.code()))
                };
                // Không có kết quả: `cost_usd` là tổng đã ghi trong DB của lượt (cận dưới, vì lượt đang chạy lúc bị kill chưa báo
                // chi phí); phần tính vào trần cộng thêm ngân sách tối đa của từng lượt chạy chưa ghi.
                let spend = db_spend(&dir).await;
                let mut r = AttemptResult::errored(self.round, &job.task, &job.arm, job.attempt, &dir_s, msg);
                r.cost_usd = spend.recorded;
                r.runs_without_cost = spend.unrecorded_runs;
                r.cost_for_cap = spend.for_cap(self.a.attempt_max_usd);
                r.cost_incomplete = true;
                if let Some(n) = spend.note {
                    r.error = r.error.map(|e| format!("{e} [{n}]"));
                }
                r
            }
        };
        // Lượt đã chết hoặc bị kill thì không ai dọn clone/worktree dưới thư mục tạm.
        if !self.a.keep && work.exists() {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if let Err(e) = force_remove_dir(&work) {
                eprintln!("[eval] cảnh báo: {e:#}");
            }
        }
        if self.a.keep && work.exists() && result.work_root.is_none() {
            result.work_root = Some(work.to_string_lossy().into_owned());
        }
        Ok(identify(result, started))
    }
}

/// Thư mục của một lượt thử: `<vòng>/<bài>/<arm>-<lần>`.
fn attempt_dir(round_dir: &Path, job: &Job) -> PathBuf {
    round_dir.join(&job.task).join(format!("{}-{}", job.arm, job.attempt))
}

/// Tiến trình con ghi đúng số lượt/vòng/arm; ép lại định danh phòng khi nó lệch.
fn identify_result(mut r: AttemptResult, round: &str, job: &Job) -> AttemptResult {
    r.round = round.into();
    r.task = job.task.clone();
    r.arm = job.arm.clone();
    r.attempt = job.attempt;
    r
}

/// Tên các biến môi trường của cargo cần bỏ khỏi môi trường của lượt thử (`CARGO_MANIFEST_DIR`... trỏ vào cây KOOLA_Studio khi
/// chạy bằng `cargo run`). Giữ `CARGO_HOME`: chỉ là nơi đặt cache công cụ, không phải đường dẫn của repo này.
fn cargo_env_vars(vars: impl Iterator<Item = std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    vars.filter(|k| {
        let k = k.to_string_lossy().to_ascii_uppercase();
        k.starts_with("CARGO") && k != "CARGO_HOME"
    })
    .collect()
}

/// Dọn thư mục dở của lần chạy trước (có thư mục nhưng chưa có dòng trong `results.jsonl`). Có `result.json` đọc được thì
/// lấy làm kết quả (không chạy lại, không tốn thêm); không thì ghi chi phí đã tiêu (kèm ngân sách tối đa của các lượt chạy
/// chưa ghi) vào `aborted.jsonl` rồi xoá để làm lại.
async fn recover_leftover(job: &Job, dir: &Path, work: &Path, aborted_path: &Path, attempt_max_usd: f64) -> Result<Option<AttemptResult>> {
    if !dir.exists() {
        return Ok(None);
    }
    if let Some(r) = read_result_file(dir) {
        eprintln!("[eval] {}/{} lần {}: thư mục dở đã có result.json, dùng lại thay vì chạy lại", job.task, job.arm, job.attempt);
        if r.work_root.is_none() {
            let _ = force_remove_dir(work);
        }
        return Ok(Some(r));
    }
    if dir.join("studio.db").is_file() {
        let spend = db_spend(dir).await;
        let cap = spend.for_cap(attempt_max_usd);
        let reason = format!(
            "lượt thử bị gián đoạn trước khi có kết quả, thư mục bị bỏ để chạy lại{}",
            spend.note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()
        );
        eprintln!(
            "[eval] {}/{} lần {}: {reason}; đã ghi ${:.4}, {} lượt chạy chưa ghi chi phí, tính ${cap:.4} vào trần vòng",
            job.task, job.arm, job.attempt, spend.recorded, spend.unrecorded_runs
        );
        let rec = Aborted {
            task: job.task.clone(),
            arm: job.arm.clone(),
            attempt: job.attempt,
            cost_usd: spend.recorded,
            cost_for_cap: cap,
            unrecorded_runs: spend.unrecorded_runs,
            reason,
            at: chrono::Utc::now().to_rfc3339(),
        };
        append_jsonl(aborted_path, &rec)?;
    }
    for p in [dir, work] {
        if let Err(e) = force_remove_dir(p) {
            eprintln!("[eval] cảnh báo: {e:#}");
        }
    }
    Ok(None)
}

/// Xử lý thư mục dở của MỌI lượt đã lên kế hoạch trước khi lượt nào được bắt đầu: kết quả đọc lại được ghi vào `results.jsonl`,
/// chi phí của lượt bị bỏ ghi vào `aborted.jsonl`. Trả các lượt còn phải chạy. Nhờ vậy việc kiểm trần thấy đủ chi phí cũ,
/// và chi phí cũ luôn được ghi dù lượt đó sau đó bị bỏ qua vì chạm trần.
async fn settle_leftovers(round: &str, round_dir: &Path, results_path: &Path, aborted_path: &Path, attempt_max_usd: f64, jobs: Vec<Job>) -> Result<Vec<Job>> {
    let mut remaining = Vec::new();
    for job in jobs {
        let dir = attempt_dir(round_dir, &job);
        let work = util::work_root(round, &job.task, &job.arm, job.attempt);
        match recover_leftover(&job, &dir, &work, aborted_path, attempt_max_usd).await? {
            Some(r) => {
                let r = identify_result(r, round, &job);
                append_result(results_path, &r)?;
                eprintln!("{}", progress_line(&job, &r));
            }
            None => remaining.push(job),
        }
    }
    Ok(remaining)
}

/// Một dòng tiến độ cho mỗi lượt thử.
fn progress_line(job: &Job, r: &AttemptResult) -> String {
    format!("[eval] {}/{} lần {} -> {} ${:.2} {:.1} phút", job.task, job.arm, job.attempt, r.outcome, r.cost_usd, r.duration_s / 60.0)
}


#[cfg(test)]
mod tests {
    use super::*;

    fn res(task: &str, arm: &str, attempt: u32, passed: bool, cost: f64) -> AttemptResult {
        AttemptResult { task: task.into(), arm: arm.into(), attempt, passed, cost_usd: cost, ..Default::default() }
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn jobs_are_task_major_and_interleaved() {
        let jobs = plan_jobs(&names(&["t1", "t2"]), &names(&["a", "b"]), 1..=1, &HashSet::new());
        let order: Vec<String> = jobs.iter().map(|j| format!("{}/{}", j.task, j.arm)).collect();
        assert_eq!(order, ["t1/a", "t1/b", "t2/a", "t2/b"]);
    }

    #[test]
    fn resume_skips_done_attempts() {
        let results = vec![res("t1", "a", 1, true, 1.0), res("t1", "b", 1, false, 1.0)];
        let jobs = plan_jobs(&names(&["t1", "t2"]), &names(&["a", "b"]), 1..=1, &done_keys(&results));
        assert_eq!(jobs.iter().map(|j| (j.task.as_str(), j.arm.as_str())).collect::<Vec<_>>(), [("t2", "a"), ("t2", "b")]);
        // Lượt 2 của t1 vẫn chạy được dù lượt 1 đã xong.
        let again = plan_jobs(&names(&["t1"]), &names(&["a"]), 1..=2, &done_keys(&results));
        assert_eq!(again, vec![Job { task: "t1".into(), arm: "a".into(), attempt: 2 }]);
    }

    #[test]
    fn disagreement_on_first_attempt() {
        let results = vec![
            res("t1", "a", 1, true, 0.0),
            res("t1", "b", 1, false, 0.0),
            res("t2", "a", 1, true, 0.0),
            res("t2", "b", 1, true, 0.0),
            res("t3", "a", 1, false, 0.0),
        ];
        assert_eq!(disagreements(&results, Some(1)), vec!["t1".to_string()]);
    }

    #[test]
    fn disagreement_compares_pass_rates() {
        let results = vec![
            res("t1", "a", 1, true, 0.0),
            res("t1", "a", 2, false, 0.0),
            res("t1", "b", 1, true, 0.0),
            res("t1", "b", 2, false, 0.0),
            res("t2", "a", 1, true, 0.0),
            res("t2", "a", 2, true, 0.0),
            res("t2", "b", 1, true, 0.0),
            res("t2", "b", 2, false, 0.0),
        ];
        assert_eq!(disagreements(&results, None), vec!["t2".to_string()]);
        // Chỉ tính lượt 1 thì t2 không bất đồng.
        assert!(disagreements(&results, Some(1)).is_empty());
    }

    #[test]
    fn cost_total_and_last_json_line() {
        let results = vec![res("t", "a", 1, true, 1.25), res("t", "b", 1, false, 0.75)];
        assert!((total_cost(&results) - 2.0).abs() < 1e-9);
        let r = res("t", "a", 1, true, 1.0);
        let stdout = format!("rác\n{}\n", serde_json::to_string(&r).unwrap());
        assert_eq!(last_json_line(&stdout).unwrap().task, "t");
        assert!(last_json_line("không có json").is_none());
    }

    #[test]
    fn read_results_skips_bad_lines() {
        let dir = std::env::temp_dir().join(format!("eval-run-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("results.jsonl");
        append_result(&p, &res("t", "a", 1, true, 1.0)).unwrap();
        std::fs::write(&p, format!("{}hỏng\n\n", std::fs::read_to_string(&p).unwrap())).unwrap();
        append_result(&p, &res("t", "b", 1, false, 2.0)).unwrap();
        assert_eq!(read_results(&p).len(), 2);
        assert!(read_results(&dir.join("none.jsonl")).is_empty());
        force_remove_dir(&dir).unwrap();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("eval-run-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn result_file_is_authoritative_and_stdout_is_fallback() {
        let dir = temp_dir("pick");
        let from_file = res("t", "a", 1, true, 1.5);
        let from_stdout = res("t", "a", 1, false, 9.0);
        let stdout = format!("rác\n{}\n", serde_json::to_string(&from_stdout).unwrap());
        // Không có result.json: dùng stdout.
        assert!((pick_result(&dir, &stdout).unwrap().cost_usd - 9.0).abs() < 1e-9);
        // Có result.json: nó thắng, kể cả khi stdout trống.
        std::fs::write(dir.join("result.json"), serde_json::to_string_pretty(&from_file).unwrap()).unwrap();
        assert!((pick_result(&dir, &stdout).unwrap().cost_usd - 1.5).abs() < 1e-9);
        assert!((pick_result(&dir, "").unwrap().cost_usd - 1.5).abs() < 1e-9);
        // result.json ghi dở (bị kill giữa chừng) thì quay về stdout.
        std::fs::write(dir.join("result.json"), "{\"task\":\"t\",\"co").unwrap();
        assert!((pick_result(&dir, &stdout).unwrap().cost_usd - 9.0).abs() < 1e-9);
        assert!(pick_result(&dir, "").is_none());
        force_remove_dir(&dir).unwrap();
    }

    /// Lượt thử đã ghi result.json rồi thoát, nhưng một cháu còn giữ ống stdout: vẫn phải lấy được kết quả, không thành `error`/$0.
    #[cfg(windows)]
    #[tokio::test]
    async fn finished_attempt_is_recovered_when_a_grandchild_keeps_stdout_open() {
        let dir = temp_dir("held");
        std::fs::write(dir.join("result.json"), serde_json::to_string_pretty(&res("t", "a", 1, true, 2.5)).unwrap()).unwrap();
        let mut cmd = tokio::process::Command::new("cmd");
        // ping chạy nền thừa kế stdout nên giữ ống mở lâu sau khi cmd thoát.
        cmd.args(["/C", "echo xong& start /B ping -n 4177 127.0.0.1"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let child = cmd.spawn().unwrap();
        let job = util::guard_child(&child);
        let started = Instant::now();
        let out = util::wait_kill_tree(child, Duration::from_secs(60), job.as_ref()).await.unwrap();
        if let Some(j) = &job {
            j.terminate();
        }
        assert!(!out.timed_out);
        assert!(started.elapsed() < Duration::from_secs(30));
        let r = pick_result(&dir, &String::from_utf8_lossy(&out.stdout)).expect("phải lấy được kết quả");
        assert!(r.passed && (r.cost_usd - 2.5).abs() < 1e-9 && r.outcome != "error");
        drop(job);
        force_remove_dir(&dir).unwrap();
    }

    #[test]
    fn hard_limit_covers_settle_grade_and_buffer() {
        assert_eq!(hard_limit_secs(40, 600), 40 * 60 + 90 + 60 + 600 + 300);
        assert!(hard_limit_secs(1, 0) > 60 + 90 + 60);
    }

    #[test]
    fn round_cap_counts_unrecorded_runs_at_their_engine_budget() {
        // Lượt thử bị kill khi lượt thực hiện ($5) và một lượt con ($2) chưa ghi chi phí; đã ghi 1.0.
        let killed = AttemptResult { cost_usd: 1.0, cost_for_cap: 8.0, cost_incomplete: true, runs_without_cost: 2, ..Default::default() };
        let full = res("t", "b", 1, true, 1.0);
        // Lượt bị gián đoạn: đã ghi 0.5 + một lượt chat chưa ghi ($3).
        let aborted = vec![Aborted { cost_usd: 0.5, cost_for_cap: 3.5, unrecorded_runs: 1, ..Default::default() }];
        let spent = spent_for_cap(&[killed, full], &aborted, 4.0);
        assert!((spent - 12.5).abs() < 1e-9, "{spent}");
        assert!(!can_start(spent, 4.0, 16.0));
        assert!(can_start(spent, 4.0, 16.5));
    }

    #[test]
    fn round_cap_counts_incomplete_and_aborted_costs() {
        let mut incomplete = res("t", "a", 1, false, 0.5);
        incomplete.cost_incomplete = true;
        let full = res("t", "b", 1, true, 1.0);
        let aborted = vec![Aborted { cost_usd: 0.75, ..Default::default() }];
        // 4.0 (cận trên của lượt chưa đủ) + 1.0 + 0.75
        assert!((spent_for_cap(&[incomplete.clone(), full.clone()], &aborted, 4.0) - 5.75).abs() < 1e-9);
        // Chi phí đã lớn hơn trần mỗi lượt thì dùng chi phí thật.
        incomplete.cost_usd = 6.0;
        assert!((spent_for_cap(&[incomplete, full], &[], 4.0) - 7.0).abs() < 1e-9);
        // Bắt đầu lượt mới chỉ khi cộng cả trần của nó vẫn trong trần vòng.
        assert!(can_start(6.0, 4.0, 10.0));
        assert!(!can_start(6.01, 4.0, 10.0));
        assert!(!can_start(10.0, 4.0, 10.0));
    }

    #[test]
    fn old_result_lines_without_new_fields_still_parse() {
        let r: AttemptResult = serde_json::from_str(r#"{"task":"t","arm":"a","attempt":1,"cost_usd":1.0}"#).unwrap();
        assert!(!r.cost_incomplete && r.work_root.is_none());
    }

    const RUNS_SCHEMA: &str = "CREATE TABLE runs (id TEXT, parent_run_id TEXT, turn TEXT, status TEXT, cost_usd REAL)";

    async fn wal_conn(db: &Path) -> sqlx::sqlite::SqliteConnection {
        use sqlx::Connection;
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(db).create_if_missing(true).journal_mode(sqlx::sqlite::SqliteJournalMode::Wal);
        sqlx::sqlite::SqliteConnection::connect_with(&opts).await.unwrap()
    }

    #[tokio::test]
    async fn db_spend_sums_recorded_and_budgets_unrecorded() {
        use sqlx::Connection;
        let dir = temp_dir("dbspend");
        let none = db_spend(&dir).await;
        assert_eq!((none.recorded, none.unrecorded_runs), (0.0, 0));
        assert!(none.note.is_some() && !none.unreadable);
        let mut conn = wal_conn(&dir.join("studio.db")).await;
        sqlx::query(RUNS_SCHEMA).execute(&mut conn).await.unwrap();
        // chat đã xong 1.5; lượt thực hiện còn running (chưa ghi); lượt con đã bị hủy (chưa ghi); lượt đã ghi 0.25.
        sqlx::query("INSERT INTO runs VALUES ('a', NULL, 'chat', 'done', 1.5), ('b', NULL, 'execute', 'running', NULL), ('c', 'b', NULL, 'cancelled', NULL), ('d', 'b', NULL, 'done', 0.25)")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
        let s = db_spend(&dir).await;
        assert!((s.recorded - 1.75).abs() < 1e-9, "{s:?}");
        assert_eq!(s.unrecorded_runs, 2);
        assert!((s.unrecorded_budget - 7.0).abs() < 1e-9, "{s:?}");
        assert!(s.note.is_none() && !s.unreadable);
        // Phần tính vào trần = đã ghi + 5 (thực hiện) + 2 (con).
        assert!((s.for_cap(4.0) - 8.75).abs() < 1e-9);
        // DB hỏng: không biết gì nên không thấp hơn trần một lượt.
        std::fs::write(dir.join("studio.db"), "không phải sqlite").unwrap();
        let bad = db_spend(&dir).await;
        assert!(bad.unreadable && bad.note.is_some());
        assert!((bad.for_cap(4.0) - 4.0).abs() < 1e-9);
        force_remove_dir(&dir).unwrap();
    }

    /// Tiến trình ghi bị kill giữa chừng: các dòng chỉ còn trong `-wal`, chưa được checkpoint vào file DB.
    /// Bản chép của db + wal (không kèm -shm) phải đọc ra đủ.
    #[tokio::test]
    async fn db_spend_reads_rows_still_only_in_the_wal() {
        let src = temp_dir("walsrc");
        let dead = temp_dir("waldead");
        let mut writer = wal_conn(&src.join("studio.db")).await;
        // Không cho tự checkpoint: mọi dòng ở lại trong -wal như khi bị kill.
        sqlx::query("PRAGMA wal_autocheckpoint = 0").execute(&mut writer).await.unwrap();
        sqlx::query(RUNS_SCHEMA).execute(&mut writer).await.unwrap();
        sqlx::query("INSERT INTO runs VALUES ('a', NULL, 'chat', 'done', 1.5), ('b', NULL, 'execute', 'running', NULL), ('c', NULL, 'chat', 'done', 0.5)")
            .execute(&mut writer)
            .await
            .unwrap();
        let wal = src.join("studio.db-wal");
        assert!(std::fs::metadata(&wal).map(|m| m.len() > 0).unwrap_or(false), "dòng phải còn trong -wal");
        // File DB chính chưa chứa bảng `runs`: chỉ đọc file chính (như `immutable=1`) sẽ không thấy gì.
        std::fs::copy(src.join("studio.db"), dead.join("studio.db")).unwrap();
        std::fs::copy(&wal, dead.join("studio.db-wal")).unwrap();
        let s = db_spend(&dead).await;
        assert!(!s.unreadable, "{s:?}");
        assert!((s.recorded - 2.0).abs() < 1e-9, "{s:?}");
        assert_eq!(s.unrecorded_runs, 1);
        assert!((s.unrecorded_budget - 5.0).abs() < 1e-9);
        use sqlx::Connection;
        writer.close().await.unwrap();
        force_remove_dir(&src).unwrap();
        force_remove_dir(&dead).unwrap();
    }

    /// Resume: thư mục dở có `result.json` thì dùng lại và không chạy lại; không có thì ghi chi phí (kể cả lượt chạy chưa ghi
    /// chi phí ở ngân sách tối đa) và, nếu chi phí đó làm vòng chạm trần, lượt không được bắt đầu.
    #[tokio::test]
    async fn resume_accounts_for_leftovers_before_deciding_to_start() {
        use sqlx::Connection;
        let base = temp_dir("resume");
        let round = format!("test-resume-{}", uuid::Uuid::new_v4());
        let round_dir = base.join("round");
        let (results_path, aborted_path) = (round_dir.join("results.jsonl"), round_dir.join("aborted.jsonl"));
        let job = |arm: &str| Job { task: "t".into(), arm: arm.into(), attempt: 1 };

        // a-1: đã có result.json (xong rồi mới bị ngắt) => dùng lại.
        let a_dir = attempt_dir(&round_dir, &job("a"));
        std::fs::create_dir_all(&a_dir).unwrap();
        let finished = AttemptResult { arm: "a".into(), task: "t".into(), attempt: 1, passed: true, outcome: "passed".into(), cost_usd: 1.0, ..Default::default() };
        std::fs::write(a_dir.join("result.json"), serde_json::to_string_pretty(&finished).unwrap()).unwrap();
        // b-1: bị kill khi lượt chat đang chạy: đã ghi 0.5, một lượt chat chưa ghi chi phí.
        let b_dir = attempt_dir(&round_dir, &job("b"));
        std::fs::create_dir_all(&b_dir).unwrap();
        let mut conn = wal_conn(&b_dir.join("studio.db")).await;
        sqlx::query(RUNS_SCHEMA).execute(&mut conn).await.unwrap();
        sqlx::query("INSERT INTO runs VALUES ('x', NULL, 'chat', 'done', 0.5), ('y', NULL, 'chat', 'running', NULL)").execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        // c-1: chưa có thư mục.

        let remaining = settle_leftovers(&round, &round_dir, &results_path, &aborted_path, 2.0, vec![job("a"), job("b"), job("c")]).await.unwrap();
        assert_eq!(remaining, vec![job("b"), job("c")], "a-1 đã có kết quả nên không chạy lại");
        let results = read_results(&results_path);
        assert_eq!(results.len(), 1);
        assert!(results[0].passed && results[0].arm == "a" && (results[0].cost_usd - 1.0).abs() < 1e-9);
        let aborted = read_aborted(&aborted_path);
        assert_eq!(aborted.len(), 1);
        assert_eq!((aborted[0].arm.as_str(), aborted[0].unrecorded_runs), ("b", 1));
        assert!((aborted[0].cost_usd - 0.5).abs() < 1e-9 && (aborted[0].cost_for_cap - 3.5).abs() < 1e-9, "{:?}", aborted[0]);
        assert!(!b_dir.exists(), "thư mục dở bị xoá để chạy lại");

        // Đã tính 1.0 + 3.5 = 4.5. Trần vòng 5, một lượt tối đa 2 => lượt b và c đều không được bắt đầu.
        let spent = spent_for_cap(&results, &aborted, 2.0);
        assert!((spent - 4.5).abs() < 1e-9);
        assert!(!can_start(spent, 2.0, 5.0));
        // Trần rộng hơn thì vẫn bắt đầu được: chi phí cũ không chặn oan.
        assert!(can_start(spent, 2.0, 6.5));
        // Chạy lại lần nữa không ghi trùng.
        let again = settle_leftovers(&round, &round_dir, &results_path, &aborted_path, 2.0, remaining).await.unwrap();
        assert_eq!(again.len(), 2);
        assert_eq!(read_aborted(&aborted_path).len(), 1);
        force_remove_dir(&base).unwrap();
    }

    #[test]
    fn cargo_vars_are_stripped_except_cargo_home() {
        let vars = ["CARGO_MANIFEST_DIR", "CARGO", "cargo_pkg_name", "CARGO_HOME", "PATH", "RUSTUP_HOME"].map(std::ffi::OsString::from);
        let got: Vec<String> = cargo_env_vars(vars.into_iter()).into_iter().map(|k| k.to_string_lossy().into_owned()).collect();
        assert_eq!(got, ["CARGO_MANIFEST_DIR", "CARGO", "cargo_pkg_name"]);
    }
}
