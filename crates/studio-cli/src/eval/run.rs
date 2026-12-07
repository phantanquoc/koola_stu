//! `studio eval run`: điều phối các lượt thử, mỗi lượt là một tiến trình con riêng.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::arms::{self, Arm};
use super::report;
use super::result::AttemptResult;
use super::task::{self, Task};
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

fn append_result(path: &Path, r: &AttemptResult) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", serde_json::to_string(r)?)?;
    Ok(())
}

/// Dòng JSON cuối cùng của stdout tiến trình con.
pub fn last_json_line(stdout: &str) -> Option<AttemptResult> {
    stdout.lines().rev().map(str::trim).find(|l| l.starts_with('{') && l.ends_with('}')).and_then(|l| serde_json::from_str(l).ok())
}

pub async fn run(cli: &Cli, a: &RunArgs) -> Result<()> {
    if a.max_usd <= 0.0 {
        bail!("--max-usd phải lớn hơn 0");
    }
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

    let mut ctx = Ctx { cli, a, round: &round, round_dir: &round_dir, results_path: &results_path, tasks: &tasks, arms: &selected_arms, root };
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
        let spent = total_cost(&read_results(&results_path));
        eprintln!("[eval] dừng sớm: đã tiêu ${spent:.2} chạm trần ${:.2}; bỏ qua {} lượt:", a.max_usd, skipped.len());
        for j in &skipped {
            eprintln!("  - {}/{} lần {}", j.task, j.arm, j.attempt);
        }
    }

    let results = read_results(&results_path);
    let labels = super::label::read_labels(&round_dir.join("labels.jsonl"));
    let md = report::render(&round, &results, &labels);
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
    tasks: &'a [Task],
    arms: &'a [Arm],
    root: &'a Path,
}

impl Ctx<'_> {
    /// Chạy lần lượt; trả các lượt bị bỏ qua vì chạm trần chi phí.
    async fn run_jobs(&mut self, jobs: Vec<Job>) -> Result<Vec<Job>> {
        let mut skipped = Vec::new();
        let total = jobs.len();
        for (i, job) in jobs.into_iter().enumerate() {
            let spent = total_cost(&read_results(self.results_path));
            if !skipped.is_empty() || spent >= self.a.max_usd {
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
        let dir = self.round_dir.join(&job.task).join(format!("{}-{}", job.arm, job.attempt));
        // Thư mục dở của lần chạy trước (chưa có kết quả) thì làm lại từ đầu.
        if let Err(e) = force_remove_dir(&dir) {
            eprintln!("[eval] cảnh báo: {e:#}");
        }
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
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(log).kill_on_drop(true);

        let started = Instant::now();
        let child = cmd.spawn().context("không chạy được tiến trình con")?;
        // Quá hạn của lượt thử cộng thêm 10 phút cho việc dọn dẹp và chấm điểm.
        let hard = Duration::from_secs((self.a.timeout_min + 10) * 60);
        // Quá hạn thì kill cả cây (gốc còn sống lúc kill) để cháu như claude.exe không mồ côi và tiếp tục tốn tiền.
        let waited = util::wait_kill_tree(child, hard).await;
        let mut result = match waited {
            Ok(out) if out.timed_out => {
                AttemptResult::errored(self.round, &job.task, &job.arm, job.attempt, &dir.to_string_lossy(), format!("bị kill sau {} phút", self.a.timeout_min + 10))
            }
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
                match last_json_line(&stdout) {
                    Some(r) => r,
                    None => {
                        let tail = tail_chars(&std::fs::read_to_string(&log_path).unwrap_or_default(), 600);
                        AttemptResult::errored(self.round, &job.task, &job.arm, job.attempt, &dir.to_string_lossy(), format!("tiến trình con thoát mã {:?} mà không có kết quả: {tail}", out.status.and_then(|s| s.code())))
                    }
                }
            }
            Err(e) => AttemptResult::errored(self.round, &job.task, &job.arm, job.attempt, &dir.to_string_lossy(), format!("chờ tiến trình con lỗi: {e}")),
        };
        // Tiến trình con ghi đúng số lượt/ vòng/ arm; ép lại định danh phòng khi nó lệch.
        result.round = self.round.into();
        result.task = job.task.clone();
        result.arm = job.arm.clone();
        result.attempt = job.attempt;
        if result.duration_s == 0.0 {
            result.duration_s = started.elapsed().as_secs_f64();
        }
        Ok(result)
    }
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
}
