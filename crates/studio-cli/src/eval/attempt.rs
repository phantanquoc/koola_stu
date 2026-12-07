//! Một lượt thử: chạy team thật trên một bài trong clone riêng, rồi chấm bằng test ẩn.
//!
//! Chạy như tiến trình con của `eval run` (để lượt treo thì kill được). Mọi thứ nằm trong `--out-dir`:
//! clone, DB, thư mục project/agent/team riêng, nên không đụng `.studio/cli.db`, `projects/` hay repo nguồn.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use studio_engine::{Engine, PlanRow, StudioEvent};

use super::arms::{self, Arm};
use super::glob::any_match;
use super::result::{AttemptResult, OutcomeInputs, decide_outcome, parse_shortstat};
use super::task::Task;
use super::util::{self, changed_files, copy_dir_all, copy_files_flat, force_remove_dir, git, run_shell, tail_chars};
use crate::Cli;

/// Câu thúc lead lập kế hoạch khi lượt chat đầu chưa có kế hoạch.
pub const NUDGE: &str = "Cứ làm theo cách bạn thấy hợp lý nhất, không cần hỏi thêm; đề xuất kế hoạch luôn.";
/// Chờ tối đa bấy nhiêu giây để kế hoạch được duyệt và lượt thực hiện bắt đầu.
const PLAN_EXECUTION_WAIT: Duration = Duration::from_secs(90);
/// Mã project trong thư mục project riêng của lượt thử.
const PROJECT_SLUG: &str = "eval";

pub struct AttemptArgs {
    pub task_dir: PathBuf,
    pub arm: String,
    pub arms_file: PathBuf,
    pub out_dir: PathBuf,
    pub round: String,
    pub attempt: u32,
    pub timeout_min: u64,
    pub attempt_max_usd: f64,
    pub keep: bool,
    pub runner_entry: PathBuf,
}

/// Số liệu lấy từ DB riêng của lượt thử.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Metrics {
    pub cost_usd: f64,
    pub cost_by_agent: BTreeMap<String, f64>,
    pub runs_by_agent: BTreeMap<String, u32>,
    pub runs_without_cost: u32,
    pub coder_rounds: u32,
    pub review_rejections: u32,
    pub test_failures: u32,
}

/// Số lượt chạy của các vai viết code.
pub fn count_coder_rounds(runs_by_agent: &BTreeMap<String, u32>, writers: &HashSet<String>) -> u32 {
    runs_by_agent.iter().filter(|(a, _)| writers.contains(*a)).map(|(_, n)| *n).sum()
}

#[derive(Default)]
struct State {
    nudged: bool,
    plan_title: Option<String>,
    no_plan: bool,
    timeout: bool,
    over_budget: bool,
    ready: bool,
    has_workspace: bool,
    grade: Option<Grade>,
    metrics: Metrics,
    error: Option<String>,
}

#[derive(Default)]
struct Grade {
    files_changed: u32,
    insertions: u32,
    deletions: u32,
    forbidden: Vec<String>,
    hidden_pass: bool,
    exit_code: Option<i32>,
}

pub async fn run(cli: &Cli, a: &AttemptArgs) -> Result<()> {
    let started = Instant::now();
    let started_at = chrono::Utc::now().to_rfc3339();
    let out = std::path::absolute(&a.out_dir)?;
    std::fs::create_dir_all(&out)?;

    let mut st = State::default();
    let mut engine: Option<Arc<Engine>> = None;
    let mut task_id = a.task_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Err(e) = execute(cli, a, &out, started, &mut st, &mut engine, &mut task_id).await {
        eprintln!("[eval] lỗi: {e:#}");
        st.error = Some(format!("{e:#}"));
    }
    // Dù lỗi hay xong, không để lượt chạy nào còn chạy sau khi tiến trình con thoát.
    if let Some(engine) = &engine {
        cancel_all(engine).await;
        settle(engine, Duration::from_secs(60)).await;
        if st.metrics.cost_usd == 0.0 && st.metrics.runs_by_agent.is_empty() {
            st.metrics = collect_metrics(engine, &out, cli).await.unwrap_or_default();
        }
    }

    let outcome = decide_outcome(OutcomeInputs {
        error: st.error.is_some(),
        timeout: st.timeout,
        over_budget: st.over_budget,
        no_plan: st.no_plan,
        has_workspace: st.has_workspace,
        forbidden: st.grade.as_ref().is_some_and(|g| !g.forbidden.is_empty()),
        hidden_pass: st.grade.as_ref().is_some_and(|g| g.hidden_pass),
        ready: st.ready,
    });
    let g = st.grade.unwrap_or_default();
    let m = st.metrics;
    let result = AttemptResult {
        round: a.round.clone(),
        task: task_id,
        arm: a.arm.clone(),
        attempt: a.attempt,
        started_at,
        duration_s: (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        studio_commit: util::studio_commit().await,
        outcome: outcome.into(),
        passed: outcome == "passed",
        ready: st.ready,
        hidden_pass: g.hidden_pass,
        forbidden_touched: g.forbidden,
        nudged: st.nudged,
        plan_title: st.plan_title,
        cost_usd: m.cost_usd,
        cost_by_agent: m.cost_by_agent,
        runs_by_agent: m.runs_by_agent,
        runs_without_cost: m.runs_without_cost,
        coder_rounds: m.coder_rounds,
        review_rejections: m.review_rejections,
        test_failures: m.test_failures,
        files_changed: g.files_changed,
        insertions: g.insertions,
        deletions: g.deletions,
        grade_exit_code: g.exit_code,
        error: st.error,
        dir: out.to_string_lossy().into_owned(),
    };
    std::fs::write(out.join("result.json"), serde_json::to_string_pretty(&result)?)?;

    if !a.keep {
        for sub in ["repo", "work"] {
            if let Err(e) = force_remove_dir(&out.join(sub)) {
                eprintln!("[eval] cảnh báo: {e:#}");
            }
        }
    }
    // Dòng cuối của stdout là JSON kết quả để `eval run` đọc.
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

async fn execute(
    cli: &Cli,
    a: &AttemptArgs,
    out: &Path,
    started: Instant,
    st: &mut State,
    engine_slot: &mut Option<Arc<Engine>>,
    task_id: &mut String,
) -> Result<()> {
    let task = Task::load(&a.task_dir)?;
    *task_id = task.id.clone();
    let arm = arms::load(&a.arms_file)?.into_iter().find(|x| x.name == a.arm).with_context(|| format!("không có arm '{}'", a.arm))?;
    arms::check_paths(&arm)?;
    let deadline = started + Duration::from_secs(a.timeout_min * 60);

    let cfg = setup_layout(cli, a, &task, &arm, out).await?;
    let events = Arc::new(Mutex::new(std::fs::File::create(out.join("events.jsonl"))?));
    let sink: studio_engine::Sink = {
        let events = events.clone();
        Arc::new(move |e: StudioEvent| {
            crate::print_event(&e);
            if let Ok(line) = serde_json::to_string(&e)
                && let Ok(mut f) = events.lock()
            {
                let _ = writeln!(f, "{line}");
            }
        })
    };
    let engine = crate::open_engine_with(cfg, sink).await?;
    *engine_slot = Some(engine.clone());

    // 1) Chat và kế hoạch.
    let conv = engine.create_conversation(PROJECT_SLUG, None).await?;
    eprintln!("[eval] gửi yêu cầu cho lead (hội thoại {})", conv.id);
    let first = engine.send_chat(&conv.id, &task.prompt).await?;
    let mut plan = None;
    if let Some(done) = wait_run(&engine, &first.id, deadline).await? {
        if done.status == "error" {
            bail!("lượt chat của lead lỗi: {}", done.error.unwrap_or_default());
        }
        plan = find_plan(&engine, &conv.id).await?;
        if plan.is_none() {
            st.nudged = true;
            eprintln!("[eval] lead chưa đề xuất kế hoạch, nhắc một lần");
            let second = engine.send_chat(&conv.id, NUDGE).await?;
            match wait_run(&engine, &second.id, deadline).await? {
                Some(done) if done.status == "error" => bail!("lượt chat thứ hai của lead lỗi: {}", done.error.unwrap_or_default()),
                Some(_) => plan = find_plan(&engine, &conv.id).await?,
                None => st.timeout = true,
            }
        }
    } else {
        st.timeout = true;
    }
    if st.timeout {
        cancel_all(&engine).await;
    } else if plan.is_none() {
        st.no_plan = true;
    }

    // 2) Chờ kế hoạch được duyệt (nấc 2 tự duyệt khi lượt chat kết thúc) và team làm xong.
    if let Some(p) = &plan {
        st.plan_title = Some(p.body.title.clone());
        let wait_until = (Instant::now() + PLAN_EXECUTION_WAIT).min(deadline);
        while Instant::now() < wait_until {
            if find_plan(&engine, &conv.id).await?.is_some_and(|p| p.execution_run.is_some()) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        match wait_idle(&engine, deadline, a.attempt_max_usd).await? {
            WaitEnd::Quiet => {}
            WaitEnd::OverBudget => st.over_budget = true,
            WaitEnd::Timeout => st.timeout = true,
        }
    }

    // 3) Số liệu và chấm điểm.
    st.metrics = collect_metrics(&engine, out, cli).await?;
    let ws = find_workspace(&engine, &conv.id).await?;
    if let Some(ws) = ws.filter(|w| Path::new(&w.path).is_dir()) {
        st.has_workspace = true;
        st.ready = ws.status == "ready";
        eprintln!("[eval] chấm điểm trong {}", ws.path);
        st.grade = Some(grade(&task, Path::new(&ws.path), &ws.base_commit, out).await?);
    }
    Ok(())
}

/// Dựng thư mục của lượt thử và cấu hình engine trỏ vào đó.
async fn setup_layout(cli: &Cli, a: &AttemptArgs, task: &Task, arm: &Arm, out: &Path) -> Result<studio_engine::EngineConfig> {
    let repo = out.join("repo");
    force_remove_dir(&repo)?;
    util::prepare_clone(&task.repo_abs()?, &repo, &task.base_branch, &task.commit).await?;

    let projects = out.join("projects");
    let user = out.join("user");
    let (user_agents, user_teams) = (user.join("agents"), user.join("teams"));
    std::fs::create_dir_all(&projects)?;
    std::fs::create_dir_all(&user_agents)?;
    std::fs::create_dir_all(&user_teams)?;
    std::fs::create_dir_all(out.join("work"))?;

    std::fs::write(projects.join(format!("{PROJECT_SLUG}.toml")), project_toml(task, arm, &repo)?)?;
    if arm.lessons {
        let lessons = arms_root(&a.arms_file).join("lessons").join(format!("{}.lessons.md", task.repo_key));
        if lessons.is_file() {
            std::fs::copy(&lessons, projects.join(format!("{PROJECT_SLUG}.lessons.md")))?;
        }
    }
    // Agent và team: bản của người dùng làm gốc, rồi lớp phủ của arm đè lên.
    copy_files_flat(&cli.user_agents_dir, &user_agents)?;
    if let Some(overlay) = &arm.agents_overlay {
        copy_files_flat(overlay, &user_agents)?;
    }
    copy_files_flat(&cli.user_teams_dir, &user_teams)?;
    if let Some(mcp) = &arm.mcp_toml {
        std::fs::copy(mcp, user.join("mcp.toml"))?;
    }

    let mut cfg = crate::engine_config(cli, a.runner_entry.clone())?;
    cfg.db_path = out.join("studio.db");
    cfg.agents_dir = std::path::absolute(&cli.agents_dir)?;
    cfg.teams_dir = std::path::absolute(&cli.teams_dir)?;
    cfg.user_agents_dir = user_agents;
    cfg.user_teams_dir = user_teams;
    cfg.projects_dir = projects;
    cfg.work_dir = out.join("work");
    cfg.managed_lock_path = user.join("managed-agents.lock.json");
    Ok(cfg)
}

/// Thư mục gốc của bộ đánh giá (chứa arms.toml, lessons/, agents/).
pub fn arms_root(arms_file: &Path) -> PathBuf {
    arms_file.parent().map(Path::to_path_buf).unwrap_or_default()
}

#[derive(Serialize)]
struct ProjectOut<'a> {
    name: String,
    repo: String,
    base_branch: &'a str,
    test_command: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    setup_command: Option<&'a str>,
    copy_files: &'a [String],
    autonomy: u8,
    teams: Vec<&'a str>,
    trust_repo_guidance: bool,
}

/// Nội dung `projects/eval.toml`: nấc tự động 2 để kế hoạch tự duyệt như luồng thật.
fn project_toml(task: &Task, arm: &Arm, repo: &Path) -> Result<String> {
    let p = ProjectOut {
        name: format!("eval: {}", task.id),
        repo: repo.to_string_lossy().into_owned(),
        base_branch: &task.base_branch,
        test_command: &task.test_command,
        setup_command: task.setup_command.as_deref(),
        copy_files: &task.copy_files,
        autonomy: 2,
        teams: vec![arm.team.as_str()],
        trust_repo_guidance: arm.trust_repo_guidance,
    };
    Ok(toml::to_string(&p)?)
}

/// Chờ một lượt chạy xong tới hạn chót. `None` = quá hạn.
async fn wait_run(engine: &Engine, id: &str, deadline: Instant) -> Result<Option<studio_engine::RunOutcome>> {
    let left = deadline.saturating_duration_since(Instant::now());
    engine.wait_for(id, left).await
}

/// Kế hoạch mới nhất chưa bị thay.
async fn find_plan(engine: &Engine, conv_id: &str) -> Result<Option<PlanRow>> {
    let detail = engine.conversation(conv_id).await?.context("mất hội thoại")?;
    Ok(detail.plans.into_iter().rev().find(|p| p.status != "superseded"))
}

#[derive(sqlx::FromRow)]
struct WsInfo {
    status: String,
    path: String,
    base_commit: String,
}

/// Việc của kế hoạch (qua `plans.workspace_id`); không có thì việc mới nhất trong DB của lượt thử.
async fn find_workspace(engine: &Engine, conv_id: &str) -> Result<Option<WsInfo>> {
    let by_plan: Option<WsInfo> = sqlx::query_as(
        "SELECT w.status, w.path, w.base_commit FROM workspaces w JOIN plans p ON p.workspace_id = w.id \
         WHERE p.conversation_id = ? AND p.status <> 'superseded' ORDER BY p.version DESC LIMIT 1",
    )
    .bind(conv_id)
    .fetch_optional(engine.pool())
    .await?;
    if by_plan.is_some() {
        return Ok(by_plan);
    }
    Ok(sqlx::query_as("SELECT status, path, base_commit FROM workspaces ORDER BY created_at DESC LIMIT 1").fetch_optional(engine.pool()).await?)
}

enum WaitEnd {
    Quiet,
    OverBudget,
    Timeout,
}

/// Số lượt đang chạy và tổng chi phí trong DB của lượt thử.
async fn running_and_cost(engine: &Engine) -> Result<(i64, f64)> {
    Ok(sqlx::query_as(
        "SELECT CAST(COALESCE(SUM(CASE WHEN status = 'running' THEN 1 ELSE 0 END), 0) AS INTEGER), \
                CAST(COALESCE(SUM(cost_usd), 0.0) AS REAL) FROM runs",
    )
    .fetch_one(engine.pool())
    .await?)
}

/// Poll 2 giây một lần tới khi không còn lượt nào chạy, và yên lặng như vậy hai lần liên tiếp cách ~5 giây.
async fn wait_idle(engine: &Arc<Engine>, deadline: Instant, max_usd: f64) -> Result<WaitEnd> {
    let mut quiet = 0;
    loop {
        let (running, cost) = running_and_cost(engine).await?;
        if cost > max_usd {
            eprintln!("[eval] vượt trần ${max_usd:.2} của lượt thử (đã ${cost:.2}), dừng");
            cancel_all(engine).await;
            settle(engine, Duration::from_secs(90)).await;
            return Ok(WaitEnd::OverBudget);
        }
        if Instant::now() >= deadline {
            eprintln!("[eval] quá hạn, dừng");
            cancel_all(engine).await;
            settle(engine, Duration::from_secs(90)).await;
            return Ok(WaitEnd::Timeout);
        }
        if running == 0 {
            quiet += 1;
            if quiet >= 2 {
                return Ok(WaitEnd::Quiet);
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        } else {
            quiet = 0;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

/// Dừng mọi lượt đang chạy (lỗi "không còn chạy" bỏ qua).
async fn cancel_all(engine: &Arc<Engine>) {
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM runs WHERE status = 'running'").fetch_all(engine.pool()).await.unwrap_or_default();
    for id in ids {
        let _ = engine.cancel_run(&id).await;
    }
}

/// Chờ tới khi không còn lượt chạy (dừng nhẹ cần thời gian để chốt chi phí), tối đa `max`.
async fn settle(engine: &Engine, max: Duration) {
    let until = Instant::now() + max;
    while Instant::now() < until {
        match running_and_cost(engine).await {
            Ok((0, _)) | Err(_) => return,
            _ => tokio::time::sleep(Duration::from_secs(1)).await,
        }
    }
}

/// Tên các vai viết code của team: lead và thành viên có tool Write/Edit.
fn writer_agents(cli: &Cli, out: &Path, team_slug: &str) -> Result<HashSet<String>> {
    let agents = studio_core::merge_agents(&cli.agents_dir, &out.join("user/agents"))?;
    let teams = studio_core::merge_teams(&cli.teams_dir, &out.join("user/teams"))?;
    let Some((team, _)) = teams.into_iter().find(|(t, _)| t.slug == team_slug) else { return Ok(HashSet::new()) };
    let names: HashSet<&str> = std::iter::once(team.lead.as_str()).chain(team.members.iter().map(String::as_str)).collect();
    Ok(agents.into_iter().map(|(a, _)| a).filter(|a| names.contains(a.name.as_str()) && a.can_write_files()).map(|a| a.name).collect())
}

async fn collect_metrics(engine: &Engine, out: &Path, cli: &Cli) -> Result<Metrics> {
    let pool = engine.pool();
    let rows: Vec<(String, i64, f64, i64)> = sqlx::query_as(
        "SELECT agent, COUNT(*), CAST(COALESCE(SUM(cost_usd), 0.0) AS REAL), \
                CAST(COALESCE(SUM(CASE WHEN cost_usd IS NULL THEN 1 ELSE 0 END), 0) AS INTEGER) FROM runs GROUP BY agent",
    )
    .fetch_all(pool)
    .await?;
    let mut m = Metrics::default();
    for (agent, n, cost, no_cost) in rows {
        m.cost_usd += cost;
        m.cost_by_agent.insert(agent.clone(), (cost * 1e6).round() / 1e6);
        m.runs_by_agent.insert(agent, n as u32);
        m.runs_without_cost += no_cost as u32;
    }
    m.cost_usd = (m.cost_usd * 1e6).round() / 1e6;
    let verdicts: Vec<(String, i64)> = sqlx::query_as("SELECT kind, COUNT(*) FROM verdicts WHERE passed = 0 GROUP BY kind").fetch_all(pool).await?;
    for (kind, n) in verdicts {
        match kind.as_str() {
            "review" => m.review_rejections = n as u32,
            "test" => m.test_failures = n as u32,
            _ => {}
        }
    }
    // Vai viết code theo team của arm (đọc từ thư mục agent/team riêng của lượt thử).
    let team_slug = arms_team(out);
    m.coder_rounds = count_coder_rounds(&m.runs_by_agent, &writer_agents(cli, out, &team_slug).unwrap_or_default());
    Ok(m)
}

/// Team của project eval, đọc lại từ `projects/eval.toml` đã ghi.
fn arms_team(out: &Path) -> String {
    std::fs::read_to_string(out.join("projects").join(format!("{PROJECT_SLUG}.toml")))
        .ok()
        .and_then(|s| toml::from_str::<toml::Table>(&s).ok())
        .and_then(|t| t.get("teams")?.as_array()?.first()?.as_str().map(String::from))
        .unwrap_or_else(|| "coding".into())
}

/// Lưu diff, đo thay đổi, kiểm file cấm, rồi chép test ẩn vào và chạy lệnh chấm.
async fn grade(task: &Task, wp: &Path, base: &str, out: &Path) -> Result<Grade> {
    // Danh sách file đổi trước khi chép test ẩn vào.
    let changed = changed_files(wp, base).await?;
    let untracked = git(wp, &["ls-files", "--others", "--exclude-standard"]).await?;
    // `add -N` để file mới cũng vào diff và shortstat (không đổi nội dung file).
    let _ = git(wp, &["add", "-N", "."]).await;
    let patch = git(wp, &["diff", base]).await?;
    let stat = git(wp, &["diff", "--shortstat", base]).await?;
    let mut text = patch;
    text.push_str("\n# File chưa theo dõi:\n");
    for f in untracked.lines().filter(|l| !l.trim().is_empty()) {
        text.push_str(&format!("# {f}\n"));
    }
    std::fs::write(out.join("diff.patch"), text)?;
    let (files_changed, insertions, deletions) = parse_shortstat(&stat);
    let forbidden: Vec<String> = changed.iter().filter(|f| any_match(&task.forbid, f)).cloned().collect();

    copy_dir_all(&task.hidden_dir(), wp).context("chép test ẩn")?;
    let timeout = Duration::from_secs(task.grade_timeout_secs);
    let res = run_shell(&task.grade_command, wp, timeout).await?;
    let mut log = tail_chars(&res.output, 4000);
    log.push_str(&format!("\n--- mã thoát: {:?}{}\n", res.code, if res.timed_out { " (quá hạn)" } else { "" }));
    std::fs::write(out.join("grade.log"), log)?;
    Ok(Grade { files_changed, insertions, deletions, forbidden, hidden_pass: res.success(), exit_code: res.code })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coder_rounds_counts_only_writers() {
        let runs: BTreeMap<String, u32> = [("coder".to_string(), 3), ("tester".to_string(), 2), ("tech-lead".to_string(), 4)].into();
        let writers: HashSet<String> = ["coder".to_string()].into();
        assert_eq!(count_coder_rounds(&runs, &writers), 3);
        assert_eq!(count_coder_rounds(&runs, &HashSet::new()), 0);
    }

    #[test]
    fn project_toml_is_valid_project() {
        let task = Task::parse(
            "todo-reopen",
            Path::new("x"),
            "title=\"t\"\nrepo=\"samples/todo-api\"\ncommit=\"abc\"\nprompt=\"p\"\ntest_command=\"npm test\"\ngrade_command=\"g\"\nsetup_command=\"npm ci\"\n",
        )
        .unwrap();
        let arm = arms::parse("[arms.baseline]\ntrust_repo_guidance = false\nlessons = false\n", Path::new(".")).unwrap().remove(0);
        let text = project_toml(&task, &arm, Path::new("C:\\tmp\\repo")).unwrap();
        let def = studio_core::ProjectDef::parse("eval", &text, Path::new(".")).unwrap();
        assert_eq!(def.autonomy, 2);
        assert!(!def.trust_repo_guidance);
        assert_eq!(def.teams, vec!["coding".to_string()]);
        assert_eq!(def.setup_command.as_deref(), Some("npm ci"));
        assert_eq!(def.repo.as_deref(), Some(Path::new("C:\\tmp\\repo")));
        assert_eq!(def.name, "eval: todo-reopen");
    }
}

#[cfg(test)]
mod grade_tests {
    use super::*;

    /// Chấm trong một repo git tạm: diff, file cấm, test ẩn chép vào và lệnh chấm.
    #[tokio::test]
    async fn grade_in_temp_repo() {
        let base = std::env::temp_dir().join(format!("eval-grade-{}", uuid::Uuid::new_v4()));
        let repo = base.join("repo");
        let out = base.join("out");
        let task_dir = base.join("task");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::create_dir_all(task_dir.join("hidden")).unwrap();
        for args in [vec!["init", "-q", "-b", "main"], vec!["config", "user.name", "t"], vec!["config", "user.email", "t@t"], vec!["config", "core.autocrlf", "false"]] {
            git(&repo, &args).await.unwrap();
        }
        std::fs::write(repo.join("a.txt"), "một\n").unwrap();
        std::fs::write(repo.join("package.json"), "{}\n").unwrap();
        git(&repo, &["add", "."]).await.unwrap();
        git(&repo, &["commit", "-q", "-m", "gốc"]).await.unwrap();
        let sha = git(&repo, &["rev-parse", "HEAD"]).await.unwrap().trim().to_string();

        // Việc của team: sửa một file, thêm file mới, đụng file cấm.
        std::fs::write(repo.join("a.txt"), "một\nhai\n").unwrap();
        std::fs::write(repo.join("b.txt"), "mới\n").unwrap();
        std::fs::write(repo.join("package.json"), "{\"x\":1}\n").unwrap();
        // Test ẩn: lệnh chấm đạt khi file ẩn có mặt trong thư mục làm việc.
        std::fs::write(task_dir.join("hidden/hidden.txt"), "x").unwrap();
        let grade_cmd = if cfg!(windows) { "if exist hidden.txt (exit 0) else (exit 1)" } else { "test -f hidden.txt" };
        let toml = format!(
            "title=\"t\"\nrepo=\"x\"\ncommit=\"abc\"\nprompt=\"p\"\ntest_command=\"t\"\ngrade_command='{grade_cmd}'\nforbid=[\"package.json\"]\n"
        );
        let task = Task::parse("t1", &task_dir, &toml).unwrap();

        let g = grade(&task, &repo, &sha, &out).await.unwrap();
        assert!(g.hidden_pass, "lệnh chấm phải thấy file ẩn");
        assert_eq!(g.exit_code, Some(0));
        assert_eq!(g.forbidden, vec!["package.json".to_string()]);
        // Test ẩn chép vào SAU khi đo diff nên không bị tính vào thay đổi.
        assert_eq!(g.files_changed, 3);
        let patch = std::fs::read_to_string(out.join("diff.patch")).unwrap();
        assert!(patch.contains("+hai") && patch.contains("b.txt"), "{patch}");
        assert!(!patch.contains("hidden.txt\n+x"));
        assert!(std::fs::read_to_string(out.join("grade.log")).unwrap().contains("mã thoát"));
        force_remove_dir(&base).unwrap();
    }
}
