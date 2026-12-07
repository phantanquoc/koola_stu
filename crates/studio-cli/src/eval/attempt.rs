//! Một lượt thử: chạy team thật trên một bài trong clone riêng, rồi chấm bằng test ẩn.
//!
//! Chạy như tiến trình con của `eval run` (để lượt treo thì kill được). Kết quả, log, DB, thư mục project/agent/team riêng
//! nằm trong `--out-dir`; chỉ clone và worktree của agent nằm dưới thư mục tạm (ngoài cây KOOLA_Studio). Nên không đụng
//! `.studio/cli.db`, `projects/` hay repo nguồn.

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
use super::leak;
use super::result::{AttemptResult, OutcomeInputs, decide_outcome, parse_shortstat, unrecorded_runs};
use super::task::Task;
use super::util::{self, changed_files, copy_dir_all, copy_files_flat, force_remove_dir, git, run_shell, tail_chars};
use crate::Cli;

/// Câu thúc lead lập kế hoạch khi lượt chat đầu chưa có kế hoạch.
pub const NUDGE: &str = "Cứ làm theo cách bạn thấy hợp lý nhất, không cần hỏi thêm; đề xuất kế hoạch luôn.";
/// Trần thời gian engine dành cho `setup_command` khi tạo việc. Phản chiếu `SETUP_TIMEOUT` ở
/// `crates/studio-engine/src/workspaces.rs:18` (15 phút); đổi bên đó thì đổi cả ở đây.
const ENGINE_SETUP_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Đệm thêm cho phần còn lại của giai đoạn tự duyệt (tạo worktree, chép file, ghi DB) ngoài `setup_command`.
const SETUP_MARGIN: Duration = Duration::from_secs(2 * 60);
/// Sau khi lượt chat đề xuất kế hoạch xong, chờ bấy lâu cho engine bắt đầu tự duyệt (tạo việc) trước khi coi là không khởi chạy.
const AUTO_APPROVE_GRACE: Duration = Duration::from_secs(60);
/// Mã project trong thư mục project riêng của lượt thử.
pub const PROJECT_SLUG: &str = "e";
/// Thư mục của engine (`work_dir`) trong gốc làm việc. Tên của hai hằng này cố ý một ký tự: mỗi ký tự là một ký tự đường dẫn
/// dành cho repo (xem `paths.rs`).
pub const WORK_DIR_NAME: &str = "w";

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
    /// Tổng ngân sách tối đa của các lượt chạy chưa ghi chi phí (xem `result::unrecorded_runs`).
    pub unrecorded_budget_usd: f64,
    /// Lượt chạy còn `running` hoặc đã bị `cancelled` (chi phí có thể chưa được chốt đủ).
    pub unfinished_runs: u32,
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
    /// Clone và worktree của agent, dưới thư mục tạm (ngoài cây KOOLA_Studio).
    work_root: PathBuf,
    nudged: bool,
    plan_title: Option<String>,
    no_plan: bool,
    timeout: bool,
    over_budget: bool,
    ready: bool,
    has_workspace: bool,
    /// Đường dẫn cần canh trong lệnh tool của agent (repo nguồn, cây KOOLA_Studio, `evals/tasks`).
    leak_needles: Vec<String>,
    grade: Option<Grade>,
    metrics: Metrics,
    error: Option<String>,
    /// Kế hoạch đã đề xuất nhưng engine không khởi chạy được lượt thực hiện (lỗi engine/harness, không phải của agent).
    start_failure: Option<String>,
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

    let mut task_id = a.task_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let work_root = util::work_root(&a.round, &task_id, &a.arm, a.attempt);
    let mut st = State { work_root: work_root.clone(), ..State::default() };
    let mut engine: Option<Arc<Engine>> = None;
    if let Err(e) = execute(cli, a, &out, started, &mut st, &mut engine, &mut task_id).await {
        eprintln!("[eval] lỗi: {e:#}");
        st.error = Some(format!("{e:#}"));
    }
    // Dù lỗi hay xong, không để lượt chạy nào còn chạy sau khi tiến trình con thoát.
    if let Some(engine) = &engine {
        cancel_all(engine).await;
        settle(engine, Duration::from_secs(60)).await;
        // Đo lại sau khi dừng hẳn: lượt vừa bị hủy có thể đã chốt thêm chi phí sau lần đo trong `execute`.
        match collect_metrics(engine, &out, cli).await {
            Ok(m) => st.metrics = m,
            Err(e) => eprintln!("[eval] cảnh báo: không đo lại được số liệu cuối: {e:#}"),
        }
    }
    // Lượt đã kết thúc vẫn có thể làm tổng vượt trần (chi phí chỉ biết khi lượt xong): chấm là over_budget.
    if st.metrics.cost_usd > a.attempt_max_usd {
        st.over_budget = true;
    }

    let outcome = decide_outcome(OutcomeInputs {
        error: st.error.is_some(),
        plan_not_started: st.start_failure.is_some(),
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
    let leak_suspects = leak::scan_events(&out.join("events.jsonl"), &st.leak_needles);
    if !leak_suspects.is_empty() {
        eprintln!("[eval] cảnh báo: {} dấu hiệu agent đã nhìn vào repo nguồn/dữ liệu ẩn (xem leak_suspects trong result.json)", leak_suspects.len());
    }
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
        error: st.error.or(st.start_failure),
        dir: out.to_string_lossy().into_owned(),
        cost_incomplete: m.runs_without_cost > 0 || (matches!(outcome, "timeout" | "over_budget" | "error") && m.unfinished_runs > 0),
        work_root: a.keep.then(|| work_root.to_string_lossy().into_owned()),
        cost_for_cap: ((m.cost_usd + m.unrecorded_budget_usd) * 1e6).round() / 1e6,
        leak_suspects,
    };
    // Ghi nguyên tử: `eval run` đọc file này làm nguồn kết quả chính, không bao giờ được thấy bản ghi dở.
    let tmp = out.join("result.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&result)?)?;
    std::fs::rename(&tmp, out.join("result.json"))?;

    if a.keep {
        eprintln!("[eval] giữ lại clone và worktree tại {}", work_root.display());
    } else if let Err(e) = force_remove_dir(&work_root) {
        eprintln!("[eval] cảnh báo: {e:#}");
    }
    // Dòng cuối của stdout là JSON kết quả để `eval run` đọc (dự phòng cho result.json).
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
    // Đường dẫn mà agent không có lý do gì phải đụng tới: repo nguồn của bài, cây KOOLA_Studio (chứa evals/tasks) và evals/tasks.
    st.leak_needles = vec!["evals/tasks".to_string()];
    if let Ok(src) = task.repo_abs() {
        st.leak_needles.push(src.to_string_lossy().into_owned());
    }
    if let Ok(cwd) = std::env::current_dir() {
        st.leak_needles.push(cwd.to_string_lossy().into_owned());
    }
    let arm = arms::load(&a.arms_file)?.into_iter().find(|x| x.name == a.arm).with_context(|| format!("không có arm '{}'", a.arm))?;
    arms::check_paths(&arm)?;
    let deadline = started + Duration::from_secs(a.timeout_min * 60);

    let cfg = setup_layout(cli, a, &task, &arm, out, &st.work_root).await?;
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

    // 1) Chat và kế hoạch. Chi phí chỉ biết khi một lượt chạy kết thúc, nên kiểm trần sau MỖI lượt chat xong.
    let conv = engine.create_conversation(PROJECT_SLUG, None).await?;
    eprintln!("[eval] gửi yêu cầu cho lead (hội thoại {})", conv.id);
    let first = engine.send_chat(&conv.id, &task.prompt).await?;
    let mut plan = None;
    // Lúc lượt chat cuối (lượt đã đề xuất kế hoạch) kết thúc.
    let mut chat_done_at = Instant::now();
    if let Some(done) = wait_run(&engine, &first.id, deadline).await? {
        chat_done_at = Instant::now();
        if done.status == "error" {
            bail!("lượt chat của lead lỗi: {}", done.error.unwrap_or_default());
        }
        if enforce_cap(&engine, a.attempt_max_usd, st, "sau lượt chat đầu").await? {
            // Vượt trần: không nhắc, không chờ kế hoạch.
        } else {
            plan = find_plan(&engine, &conv.id).await?;
            if plan.is_none() {
                st.nudged = true;
                eprintln!("[eval] lead chưa đề xuất kế hoạch, nhắc một lần");
                let second = engine.send_chat(&conv.id, NUDGE).await?;
                match wait_run(&engine, &second.id, deadline).await? {
                    Some(done) if done.status == "error" => bail!("lượt chat thứ hai của lead lỗi: {}", done.error.unwrap_or_default()),
                    Some(_) => {
                        chat_done_at = Instant::now();
                        if !enforce_cap(&engine, a.attempt_max_usd, st, "sau lượt nhắc").await? {
                            plan = find_plan(&engine, &conv.id).await?;
                        }
                    }
                    None => st.timeout = true,
                }
            }
        }
    } else {
        st.timeout = true;
    }
    if st.timeout {
        cancel_all(&engine).await;
    } else if plan.is_none() && !st.over_budget {
        st.no_plan = true;
    }

    // 2) Chờ kế hoạch được duyệt (nấc 2 tự duyệt khi lượt chat kết thúc) và team làm xong.
    if let Some(p) = plan.as_ref().filter(|_| !st.over_budget && !st.timeout) {
        st.plan_title = Some(p.body.title.clone());
        // Kế hoạch được duyệt ngay khi lượt chat xong nên lượt thực hiện có thể đã chạy: kiểm trần trước khi chờ.
        if !enforce_cap(&engine, a.attempt_max_usd, st, "trước khi chờ thực hiện").await? {
            // Không bao giờ tự duyệt hay khởi chạy gì ở đây: chỉ quan sát, y như app ở nấc 2 (engine tự duyệt khi lượt chat xong).
            loop {
                let latest = find_plan(&engine, &conv.id).await?;
                let obs = match &latest {
                    Some(lp) => PlanObservation {
                        chat_done: true,
                        since_chat_done: chat_done_at.elapsed(),
                        status: lp.status.clone(),
                        has_execution_run: lp.execution_run.is_some(),
                        workspace_exists: plan_workspace_exists(&engine, lp).await?,
                        past_deadline: Instant::now() >= deadline,
                    },
                    None => PlanObservation { chat_done: true, since_chat_done: chat_done_at.elapsed(), status: "proposed".into(), has_execution_run: false, workspace_exists: true, past_deadline: Instant::now() >= deadline },
                };
                match decide_plan_wait(&obs) {
                    PlanWait::Wait => tokio::time::sleep(Duration::from_secs(2)).await,
                    PlanWait::Started => break,
                    PlanWait::Timeout => {
                        st.timeout = true;
                        break;
                    }
                    PlanWait::NeverStarted => {
                        st.start_failure = Some(unstarted_reason(&engine_warn_detail(&out.join("attempt.log"))));
                        break;
                    }
                }
            }
            if st.start_failure.is_none() && !st.timeout {
                match wait_idle(&engine, deadline, a.attempt_max_usd).await? {
                    WaitEnd::Quiet => {}
                    WaitEnd::OverBudget => st.over_budget = true,
                    WaitEnd::Timeout => st.timeout = true,
                }
            }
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

/// Dựng thư mục của lượt thử và cấu hình engine trỏ vào đó. Clone và worktree của agent nằm ở `work_root`
/// (thư mục tạm, ngoài cây KOOLA_Studio); kết quả, log, DB, projects/ và user/ nằm ở `out`.
async fn setup_layout(cli: &Cli, a: &AttemptArgs, task: &Task, arm: &Arm, out: &Path, work_root: &Path) -> Result<studio_engine::EngineConfig> {
    if let Ok(cwd) = std::env::current_dir() {
        util::ensure_outside(work_root, &cwd)?;
    }
    let repo = work_root.join("repo");
    let work = work_root.join(WORK_DIR_NAME);
    force_remove_dir(work_root)?;
    std::fs::create_dir_all(work_root)?;
    util::prepare_clone(&task.repo_abs()?, &repo, &task.base_branch, &task.commit).await?;
    eprintln!("[eval] clone và worktree của agent nằm ở {}", work_root.display());


    let projects = out.join("projects");
    let user = out.join("user");
    let (user_agents, user_teams) = (user.join("agents"), user.join("teams"));
    std::fs::create_dir_all(&projects)?;
    std::fs::create_dir_all(&user_agents)?;
    std::fs::create_dir_all(&user_teams)?;
    std::fs::create_dir_all(&work)?;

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
    cfg.work_dir = work;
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

/// Nội dung `projects/<PROJECT_SLUG>.toml`:nấc tự động 2 để kế hoạch tự duyệt như luồng thật.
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

/// Những gì quan sát được về kế hoạch đang chờ khởi chạy.
struct PlanObservation {
    /// Lượt chat đã đề xuất kế hoạch đã kết thúc.
    chat_done: bool,
    /// Đã bao lâu kể từ lúc lượt chat đó kết thúc.
    since_chat_done: Duration,
    /// `plans.status` của kế hoạch mới nhất.
    status: String,
    has_execution_run: bool,
    /// Đã có dòng `workspaces` cho tên việc của kế hoạch (tạo việc/setup đang chạy hoặc đã xong).
    workspace_exists: bool,
    /// Đã tới hạn chót của lượt thử.
    past_deadline: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum PlanWait {
    Wait,
    Started,
    /// Quá hạn chót khi còn đang chờ (kể cả đang setup): `timeout`, không phải `error`.
    Timeout,
    /// Engine không bao giờ khởi chạy kế hoạch: lỗi của engine/harness (`error`).
    NeverStarted,
}

/// Quyết định chờ tiếp hay kết luận, chỉ từ quan sát (không can thiệp). Engine duyệt kế hoạch trong task nền sau khi lượt chat
/// xong: tạo việc (worktree + `setup_command`, có thể vài phút) rồi MỚI đánh dấu `approved` và ghi `execution_run`
/// (`studio-engine/src/conversations.rs` `approve_plan`). Nên có dòng `workspaces` nghĩa là đang/đã setup, phải chờ.
/// "Không khởi chạy" chỉ khi: chat đã xong, kế hoạch vẫn `proposed`, không có việc nào, và đã quá thời gian ân hạn;
/// hoặc có việc nhưng setup đã quá trần của engine (+ đệm) mà kế hoạch vẫn `proposed`.
fn decide_plan_wait(o: &PlanObservation) -> PlanWait {
    if o.has_execution_run {
        return PlanWait::Started;
    }
    if o.past_deadline {
        return PlanWait::Timeout;
    }
    if !o.chat_done || o.status == "approved" {
        return PlanWait::Wait;
    }
    if o.status != "proposed" {
        return PlanWait::Wait;
    }
    let limit = if o.workspace_exists { ENGINE_SETUP_TIMEOUT + SETUP_MARGIN } else { AUTO_APPROVE_GRACE };
    if o.since_chat_done >= limit { PlanWait::NeverStarted } else { PlanWait::Wait }
}

/// Đã có dòng việc cho tên việc của kế hoạch chưa (engine nối kế hoạch với việc theo `(team, name)`: `workspace_by_name`).
async fn plan_workspace_exists(engine: &Engine, plan: &PlanRow) -> Result<bool> {
    if plan.workspace_id.is_some() {
        return Ok(true);
    }
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workspaces WHERE team = ? AND name = ?")
        .bind(PROJECT_SLUG)
        .bind(&plan.body.workspace)
        .fetch_one(engine.pool())
        .await?;
    Ok(n > 0)
}

/// Bỏ chuỗi thoát ANSI (CSI `ESC [ ... <chữ cái>`).
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Chi tiết lỗi tự duyệt của engine: dòng CUỐI chứa "không tự duyệt được kế hoạch" trong log, bỏ ANSI, giữ tối đa 400 ký tự cuối.
/// Engine chỉ ghi lỗi này vào log (`tracing::warn`, conversations.rs: `không tự duyệt được kế hoạch`), không lưu DB.
fn warn_detail_from_log(log: &str) -> String {
    match log.lines().rev().find(|l| l.contains("không tự duyệt được kế hoạch")) {
        Some(line) => tail_chars(strip_ansi(line).trim(), 400),
        None => "xem attempt.log".to_string(),
    }
}

fn engine_warn_detail(log_path: &Path) -> String {
    match std::fs::read(log_path) {
        Ok(bytes) => warn_detail_from_log(&String::from_utf8_lossy(&bytes)),
        Err(_) => "xem attempt.log".to_string(),
    }
}

/// Lý do ghi vào `error` của kết quả khi kế hoạch không khởi chạy được.
pub(super) fn unstarted_reason(detail: &str) -> String {
    format!("kế hoạch không khởi chạy được (engine): {detail}")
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

/// Kiểm trần chi phí của lượt thử ngay sau khi một lượt chạy xong. Vượt trần thì dừng mọi lượt đang chạy
/// (kể cả lượt thực hiện vừa được tự duyệt), đặt `over_budget` và trả `true`.
async fn enforce_cap(engine: &Arc<Engine>, max_usd: f64, st: &mut State, when: &str) -> Result<bool> {
    let (_, cost) = running_and_cost(engine).await?;
    if cost <= max_usd {
        return Ok(false);
    }
    eprintln!("[eval] vượt trần ${max_usd:.2} của lượt thử {when} (đã ${cost:.2}), dừng");
    st.over_budget = true;
    cancel_all(engine).await;
    settle(engine, Duration::from_secs(90)).await;
    // Lượt thực hiện có thể vừa bắt đầu trong lúc dừng: dừng thêm một vòng cho chắc.
    cancel_all(engine).await;
    settle(engine, Duration::from_secs(30)).await;
    Ok(true)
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
    m.unrecorded_budget_usd = unrecorded_runs(pool).await?.1;
    let unfinished: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE status IN ('running', 'cancelled')").fetch_one(pool).await?;
    m.unfinished_runs = unfinished as u32;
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

/// Team của project eval, đọc lại từ `projects/<PROJECT_SLUG>.toml` đã ghi.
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
    let untracked = git(wp, &["-c", "core.quotePath=false", "ls-files", "--others", "--exclude-standard"]).await?;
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

    fn obs(chat_done: bool, since_s: u64, status: &str, exec: bool, ws: bool, past_deadline: bool) -> PlanObservation {
        PlanObservation { chat_done, since_chat_done: Duration::from_secs(since_s), status: status.into(), has_execution_run: exec, workspace_exists: ws, past_deadline }
    }

    #[test]
    fn plan_wait_keeps_waiting_while_chat_runs() {
        assert_eq!(decide_plan_wait(&obs(false, 600, "proposed", false, false, false)), PlanWait::Wait);
    }

    #[test]
    fn plan_wait_does_not_fail_during_setup() {
        // Việc đã có (setup `npm ci` đang chạy), 5 phút sau lượt chat: vẫn chờ.
        assert_eq!(decide_plan_wait(&obs(true, 300, "proposed", false, true, false)), PlanWait::Wait);
        // Quá trần setup của engine + đệm mà vẫn `proposed`: engine bỏ cuộc.
        assert_eq!(decide_plan_wait(&obs(true, 17 * 60 + 1, "proposed", false, true, false)), PlanWait::NeverStarted);
    }

    #[test]
    fn plan_wait_approved_without_execution_run_waits() {
        assert_eq!(decide_plan_wait(&obs(true, 900, "approved", false, true, false)), PlanWait::Wait);
        assert_eq!(decide_plan_wait(&obs(true, 900, "approved", true, true, false)), PlanWait::Started);
    }

    #[test]
    fn plan_wait_grace_without_workspace() {
        assert_eq!(decide_plan_wait(&obs(true, 59, "proposed", false, false, false)), PlanWait::Wait);
        assert_eq!(decide_plan_wait(&obs(true, 60, "proposed", false, false, false)), PlanWait::NeverStarted);
    }

    #[test]
    fn plan_wait_deadline_during_setup_is_timeout() {
        assert_eq!(decide_plan_wait(&obs(true, 300, "proposed", false, true, true)), PlanWait::Timeout);
        assert_eq!(decide_plan_wait(&obs(true, 900, "proposed", false, false, true)), PlanWait::Timeout);
    }

    const WARN_LINE: &str = "\u{1b}[2m2026-12-07T08:52:10.471378Z\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m \u{1b}[2mstudio_engine::conversations\u{1b}[0m\u{1b}[2m:\u{1b}[0m không tự duyệt được kế hoạch: git worktree add -b studio/sua-timesheet-summary-excel C:\\Users\\kieth\\AppData\\Local\\Temp\\koola-eval\\pilot-20261207\\erp-eb02-timesheet-summary\\guidance-1\\work\\.tasks\\eval\\sua-timesheet-summary-excel 79bb2f89edb8e7cd587276c4b79ce38fd31c9e19 thất bại: Preparing worktree (new branch 'studio/sua-timesheet-summary-excel')";

    #[test]
    fn warn_detail_strips_ansi_and_takes_last_line() {
        let log = format!("[eval] bắt đầu\n{WARN_LINE}\nnhiễu\n\u{1b}[33m WARN\u{1b}[0m không tự duyệt được kế hoạch: lỗi sau cùng\n[eval] xong\n");
        assert_eq!(warn_detail_from_log(&log), "WARN không tự duyệt được kế hoạch: lỗi sau cùng");
        let d = warn_detail_from_log(WARN_LINE);
        assert!(!d.contains('\u{1b}') && !d.contains("[2m"), "{d}");
        assert!(d.contains("không tự duyệt được kế hoạch: git worktree add"), "{d}");
        assert!(d.chars().count() <= 400);
    }

    #[test]
    fn warn_detail_truncates_on_char_boundary_and_handles_missing() {
        let long = format!("không tự duyệt được kế hoạch: {}", "ệ".repeat(1000));
        let d = warn_detail_from_log(&long);
        assert_eq!(d.chars().count(), 400);
        assert!(d.ends_with('ệ'));
        assert_eq!(warn_detail_from_log("không có gì\n"), "xem attempt.log");
        assert_eq!(engine_warn_detail(Path::new("Z:/không/tồn/tại/attempt.log")), "xem attempt.log");
        assert!(unstarted_reason("x").starts_with("kế hoạch không khởi chạy được (engine): x"));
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
