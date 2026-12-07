//! CLI cho Giai đoạn 0: chạy một agent trên một hoặc nhiều runtime, không cần DB.
//!
//! Ví dụ spike so sánh hai runtime trên cùng một use case:
//!   studio run --agent coder --runtime claude-sdk --runtime managed-agents \
//!       --budget 3 --prompt "Viết file hello.md giới thiệu ngắn về KOOLA_Studio"
//! Mỗi lượt ghi một dòng vào `work/spike-results.jsonl`.

mod eval;

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use studio_core::{AgentDef, RunEvent, RunRequest, RuntimeKind, Usage};
use studio_runtime::{AgentRuntime, ClaudeSdkRuntime, ManagedAgentsConfig, ManagedAgentsRuntime};
use tokio::sync::mpsc;

#[derive(Parser)]
#[command(name = "studio", about = "KOOLA_Studio CLI")]
struct Cli {
    #[arg(long, env = "STUDIO_AGENTS_DIR", default_value = "agents")]
    agents_dir: PathBuf,
    /// Agent của người dùng (tạo hoặc sửa từ app); file cùng tên đè lên agents/.
    #[arg(long, env = "STUDIO_USER_AGENTS_DIR", default_value = ".studio/agents")]
    user_agents_dir: PathBuf,
    #[arg(long, env = "STUDIO_WORK_DIR", default_value = "work")]
    work_dir: PathBuf,
    /// Team mẫu dùng chung (teams/*.toml).
    #[arg(long, env = "STUDIO_TEAMS_DIR", default_value = "teams")]
    teams_dir: PathBuf,
    /// Team của người dùng (tạo hoặc sửa từ app); file cùng mã đè lên teams/.
    #[arg(long, env = "STUDIO_USER_TEAMS_DIR", default_value = ".studio/teams")]
    user_teams_dir: PathBuf,
    /// Project (projects/*.toml): mỗi project gắn một danh sách team mẫu.
    #[arg(long, env = "STUDIO_PROJECTS_DIR", default_value = "projects")]
    projects_dir: PathBuf,
    #[arg(long, env = "STUDIO_DB", default_value = ".studio/cli.db")]
    db: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Rt {
    ClaudeSdk,
    ManagedAgents,
}

#[derive(Subcommand)]
enum Cmd {
    /// Liệt kê agent trong thư mục agents/.
    Agents,
    /// Chạy một agent và in sự kiện ra màn hình.
    Run {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        prompt: String,
        /// Lặp lại để chạy cùng prompt trên nhiều runtime. Mặc định theo file agent.
        #[arg(long, value_enum)]
        runtime: Vec<Rt>,
        #[arg(long, default_value = "spike")]
        team: String,
        /// Trần chi phí mỗi lượt, USD.
        #[arg(long)]
        budget: Option<f64>,
        #[arg(long, env = "STUDIO_RUNNER_ENTRY", default_value = "runner-claude/dist/main.js")]
        runner_entry: PathBuf,
    },
    /// Chạy một team qua engine đầy đủ (SQLite, MCP, giao việc), giống trong app.
    Team {
        /// Agent nhận yêu cầu; bỏ trống thì dùng lead của team.
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        prompt: String,
        /// Mã project (projects/<mã>.toml).
        #[arg(long, default_value = "coding")]
        team: String,
        /// Team mẫu của project; bỏ trống thì dùng team mặc định (team đầu của project).
        #[arg(long)]
        team_template: Option<String>,
        /// Trần chi phí của lượt gốc, USD. Mỗi lượt con có trần riêng do engine đặt.
        #[arg(long)]
        budget: Option<f64>,
        /// Làm tiếp trên một việc có sẵn (tên việc), thay vì để lead tạo việc mới.
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long, env = "STUDIO_RUNNER_ENTRY", default_value = "runner-claude/dist/main.js")]
        runner_entry: PathBuf,
    },
    /// Xem và duyệt việc coding (workspace): list, diff, merge, discard.
    Ws {
        #[command(subcommand)]
        action: WsCmd,
    },
    /// Bộ đánh giá: chạy team thật trên các bài có test ẩn để đo hướng dẫn repo, bài học, lựa chọn model.
    Eval {
        #[command(subcommand)]
        action: eval::EvalCmd,
    },
}

#[derive(Subcommand)]
enum WsCmd {
    /// Liệt kê việc của một team (hoặc mọi team).
    List {
        #[arg(long)]
        team: Option<String>,
    },
    /// In diff của việc so với điểm tách nhánh.
    Diff { id: String },
    /// Merge việc vào nhánh gốc (người dùng duyệt). Không push.
    Merge { id: String },
    /// Huỷ việc. Việc nhánh riêng: xoá worktree và nhánh việc. Việc sửa trực tiếp: dừng các lượt đang chạy rồi bỏ thay đổi của
    /// việc trong repo của bạn (khôi phục file đã sửa/xoá, xoá file việc đã tạo).
    Discard { id: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let agents: Vec<AgentDef> = studio_core::merge_agents(&cli.agents_dir, &cli.user_agents_dir)?.into_iter().map(|(a, _)| a).collect();

    match cli.cmd {
        Cmd::Agents => {
            for a in &agents {
                println!("{:<20} {:<20} {:<7} {:?} tools={:?}", a.name, a.model, a.effort.as_deref().unwrap_or("-"), a.runtime, a.tools);
            }
        }
        Cmd::Run { agent, prompt, runtime, team, budget, runner_entry } => {
            let def = agents.iter().find(|a| a.name == agent).cloned().with_context(|| format!("không có agent '{agent}'"))?;
            let kinds: Vec<RuntimeKind> = if runtime.is_empty() {
                vec![def.runtime]
            } else {
                runtime.iter().map(|r| match r {
                    Rt::ClaudeSdk => RuntimeKind::ClaudeSdk,
                    Rt::ManagedAgents => RuntimeKind::ManagedAgents,
                }).collect()
            };
            let repo = studio_workspace::TeamRepo::ensure(cli.work_dir.join(&team)).await?;
            for kind in kinds {
                let rt = build_runtime(kind, &runner_entry)?;
                let mut def = def.clone();
                def.runtime = kind;
                let worktree_name = format!("{}-{}", def.name, rt.name());
                let cwd = std::path::absolute(repo.worktree(&worktree_name).await?)?;
                run_one(rt, def, &prompt, cwd, budget, &cli.work_dir).await?;
            }
        }
        Cmd::Team { ref agent, ref prompt, ref team, ref team_template, budget, ref workspace, ref runner_entry } => {
            let engine = open_engine(&cli, runner_entry.clone()).await?;
            run_team(engine, agent.clone(), prompt.clone(), team.clone(), team_template.clone(), budget, workspace.clone()).await?;
        }
        Cmd::Eval { ref action } => eval::dispatch(&cli, action).await?,
        Cmd::Ws { ref action } => {
            let engine = open_engine(&cli, PathBuf::from("runner-claude/dist/main.js")).await?;
            match action {
                WsCmd::List { team } => {
                    for w in engine.list_workspaces(team.as_deref()).await? {
                        println!("{}  {:<10} {:<10} {:<24} {}", w.id, w.team, w.status, w.branch, w.summary.as_deref().map(|s| short(s, 80)).unwrap_or_default());
                    }
                }
                WsCmd::Diff { id } => {
                    let d = engine.workspace_diff(id).await?;
                    println!("{}\n\n{}", d.stat, d.patch);
                }
                WsCmd::Merge { id } => {
                    let w = engine.merge_workspace(id, false).await?;
                    println!("đã merge '{}' vào {} (commit {})", w.name, w.base_branch, w.merge_commit.unwrap_or_default());
                }
                WsCmd::Discard { id } => {
                    let w = engine.discard_workspace(id).await?;
                    println!("đã huỷ việc '{}'", w.name);
                }
            }
        }
    }
    Ok(())
}

async fn open_engine(cli: &Cli, runner_entry: PathBuf) -> Result<Arc<studio_engine::Engine>> {
    let sink = Arc::new(|e: studio_engine::StudioEvent| print_event(&e));
    open_engine_with(engine_config(cli, runner_entry)?, sink).await
}

/// Cấu hình engine từ tham số toàn cục (đường dẫn) và biến môi trường (runner, khoá, claude.exe).
fn engine_config(cli: &Cli, runner_entry: PathBuf) -> Result<studio_engine::EngineConfig> {
    Ok(studio_engine::EngineConfig {
        db_path: cli.db.clone(),
        agents_dir: cli.agents_dir.clone(),
        user_agents_dir: cli.user_agents_dir.clone(),
        teams_dir: cli.teams_dir.clone(),
        user_teams_dir: cli.user_teams_dir.clone(),
        projects_dir: cli.projects_dir.clone(),
        work_dir: cli.work_dir.clone(),
        runner_entry: std::path::absolute(runner_entry)?,
        claude_exe: std::env::var_os("STUDIO_CLAUDE_EXE").map(PathBuf::from),
        anthropic_api_key: std::env::var("ANTHROPIC_API_KEY").ok().filter(|k| !k.is_empty()),
        anthropic_base_url: std::env::var("ANTHROPIC_BASE_URL").unwrap_or_else(|_| "https://api.anthropic.com".into()),
        managed_environment_id: std::env::var("MANAGED_ENVIRONMENT_ID").ok(),
        managed_lock_path: PathBuf::from(".studio/managed-agents.lock.json"),
    })
}

async fn open_engine_with(cfg: studio_engine::EngineConfig, sink: studio_engine::Sink) -> Result<Arc<studio_engine::Engine>> {
    let engine = studio_engine::Engine::open(cfg, sink).await?;
    // Bí mật MCP nằm trong keyring của hệ điều hành, như app.
    engine.set_secret_store(Arc::new(studio_engine::KeyringSecretStore));
    Ok(engine)
}

/// In một dòng ngắn cho sự kiện của engine ra stderr.
fn print_event(e: &studio_engine::StudioEvent) {
    use studio_engine::StudioEvent;
    match e {
        StudioEvent::Workspace(w) => eprintln!("[việc {}] {}", w.name, w.status),
        StudioEvent::Plan(p) => eprintln!("[kế hoạch v{}] {} ({})", p.version, p.body.title, p.status),
        StudioEvent::Conversation(_) => {}
        StudioEvent::Status(s) => eprintln!("[{}] {}", s.agent, s.status),
        StudioEvent::Run(u) => {
            let line = match &u.event {
                RunEvent::Text { text } => format!("· {}", short(text, 160)),
                RunEvent::ToolUse { name, input, .. } => {
                    format!("→ {} {}", name.replace("mcp__studio__", "studio."), short(&input.to_string(), 140))
                }
                RunEvent::ToolResult { is_error: true, content, .. } => format!("✗ {}", short(content, 140)),
                RunEvent::Done { cost_usd, num_turns, .. } => {
                    format!("xong, {num_turns} lượt, {}", cost_usd.map(|c| format!("${c:.4}")).unwrap_or_default())
                }
                RunEvent::Error { message, .. } => format!("lỗi: {message}"),
                RunEvent::McpStatus { servers } => {
                    for s in servers {
                        eprintln!("[{}] {}", u.agent, mcp_line(s));
                    }
                    return;
                }
                RunEvent::Notice { message } => format!("lưu ý: {message}"),
                _ => return,
            };
            eprintln!("[{}] {line}", u.agent);
        }
    }
}

async fn run_team(
    engine: Arc<studio_engine::Engine>,
    agent: Option<String>,
    prompt: String,
    team: String,
    team_template: Option<String>,
    budget: Option<f64>,
    workspace: Option<String>,
) -> Result<()> {
    use studio_engine::StartRun;

    // `team` là mã project; lead lấy từ team mẫu được chọn (mặc định: team đầu của project).
    let agent = match agent {
        Some(a) => a,
        None => {
            let project = engine.project(&team)?.with_context(|| format!("không có projects/{team}.toml; chỉ rõ --agent"))?;
            let slug = team_template.clone().unwrap_or_else(|| project.default_team().to_string());
            engine.team_template(&slug)?.with_context(|| format!("không có teams/{slug}.toml"))?.lead
        }
    };
    let started = engine
        .start_run(StartRun { agent, prompt, team: Some(team), team_template, runtime: None, max_budget_usd: budget, workspace })
        .await?;
    let outcome = engine
        .wait_for(&started.id, std::time::Duration::from_secs(45 * 60))
        .await?
        .context("lượt gốc chưa xong sau 45 phút")?;
    // Chờ các lượt con chốt xong (lượt gốc có thể đi tiếp khi con còn chạy).
    let mut family = Vec::new();
    for _ in 0..600 {
        family = engine
            .list_runs()
            .await?
            .into_iter()
            .filter(|r| r.id == started.id || r.parent_run_id.as_deref() == Some(started.id.as_str()))
            .collect();
        if family.iter().all(|r| r.status != "running") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }

    eprintln!("\n=== Kết quả ({})", outcome.status);
    let mut total = 0.0;
    for r in family.iter().rev() {
        total += r.cost_usd.unwrap_or(0.0);
        eprintln!(
            "  {:<18} {:<6} {:>8} in / {:>6} out  {}",
            r.agent,
            r.status,
            r.input_tokens,
            r.output_tokens,
            r.cost_usd.map(|c| format!("${c:.4}")).unwrap_or_else(|| "–".into())
        );
    }
    eprintln!("  tổng chi phí ước tính: ${total:.4}");
    eprintln!("  worktree lượt gốc: {}", started.worktree.display());
    let touched: Vec<String> = family.iter().filter_map(|r| r.workspace_id.clone()).collect();
    for w in engine.list_workspaces(None).await?.into_iter().filter(|w| w.created_by_run.as_deref() == Some(started.id.as_str()) || touched.contains(&w.id)) {
        eprintln!("  việc '{}' [{}] nhánh {} ({})", w.name, w.status, w.branch, w.path);
        if w.status == "ready" {
            eprintln!("    xem diff: studio ws diff {}", w.id);
            eprintln!("    merge:    studio ws merge {}", w.id);
        }
    }
    if let Some(err) = outcome.error {
        eprintln!("  lỗi: {err}");
    }
    if let Some(result) = outcome.result {
        println!("{result}");
    }
    Ok(())
}

fn build_runtime(kind: RuntimeKind, runner_entry: &PathBuf) -> Result<Arc<dyn AgentRuntime>> {
    Ok(match kind {
        RuntimeKind::ClaudeSdk => {
            if !runner_entry.exists() {
                bail!("chưa build runner: {} (chạy `npm run build` trong runner-claude/)", runner_entry.display());
            }
            Arc::new(ClaudeSdkRuntime::new(std::path::absolute(runner_entry)?))
        }
        RuntimeKind::ManagedAgents => Arc::new(ManagedAgentsRuntime::new(ManagedAgentsConfig {
            api_key: std::env::var("ANTHROPIC_API_KEY").context("managed-agents cần ANTHROPIC_API_KEY")?,
            base_url: std::env::var("ANTHROPIC_BASE_URL").unwrap_or_else(|_| "https://api.anthropic.com".into()),
            environment_id: std::env::var("MANAGED_ENVIRONMENT_ID").ok(),
            lock_path: PathBuf::from(".studio/managed-agents.lock.json"),
        })?),
    })
}

fn short(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>()) } else { s }
}

async fn run_one(
    rt: Arc<dyn AgentRuntime>,
    def: AgentDef,
    prompt: &str,
    cwd: PathBuf,
    budget: Option<f64>,
    work_dir: &PathBuf,
) -> Result<()> {
    let run_id = uuid::Uuid::new_v4();
    eprintln!("\n=== {} · {} · {} · run {run_id}", def.name, rt.name(), def.model);
    let req = RunRequest { run_id, agent: def.clone(), prompt: prompt.to_string(), cwd: cwd.clone(), max_budget_usd: budget, mcp: None, session: None, read_dirs: Vec::new(), git_read_only: false, mcp_servers: Default::default() };
    let (tx, mut rx) = mpsc::channel(256);
    let rt2 = rt.clone();
    let task = tokio::spawn(async move { rt2.run(req, tx).await });

    let mut summed = Usage::default();
    let mut done = None;
    while let Some(ev) = rx.recv().await {
        match &ev {
            RunEvent::Text { text } => eprintln!("  · {}", short(text, 160)),
            RunEvent::ToolUse { name, input, .. } => eprintln!("  → {name} {}", short(&input.to_string(), 120)),
            RunEvent::ToolResult { is_error: true, content, .. } => eprintln!("  ✗ {}", short(content, 120)),
            RunEvent::ToolResult { .. } => {}
            RunEvent::Usage { usage } => summed.add(usage),
            RunEvent::McpStatus { servers } => servers.iter().for_each(|s| eprintln!("  {}", mcp_line(s))),
            RunEvent::Notice { message } => eprintln!("  lưu ý: {message}"),
            RunEvent::Done { .. } | RunEvent::Error { .. } => done = Some(ev.clone()),
        }
    }
    task.await??;

    let mut record = json!({
        "at": chrono::Utc::now().to_rfc3339(),
        "run_id": run_id,
        "agent": def.name,
        "model": def.model,
        "effort": def.effort,
        "runtime": rt.name(),
        "prompt": prompt,
    });
    match done {
        Some(RunEvent::Done { result, num_turns, cost_usd, usage, duration_ms }) => {
            let usage = if usage.input_tokens + usage.output_tokens > 0 { usage } else { summed };
            std::fs::write(cwd.join("report.md"), &result)?;
            let sha = studio_workspace::commit_all(&cwd, &format!("{} via {}", def.name, rt.name()), &[]).await?;
            eprintln!(
                "=== xong: {num_turns} lượt · {}s · in {} / out {} / cache-read {} token · {}",
                duration_ms / 1000,
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_input_tokens,
                cost_usd.map(|c| format!("${c:.4}")).unwrap_or_else(|| "chưa rõ chi phí".into()),
            );
            eprintln!("    báo cáo: {}", cwd.join("report.md").display());
            record["status"] = json!("done");
            record["num_turns"] = json!(num_turns);
            record["duration_ms"] = json!(duration_ms);
            record["usage"] = json!(usage);
            record["cost_usd"] = json!(cost_usd);
            record["commit"] = json!(sha);
            record["result_chars"] = json!(result.chars().count());
        }
        Some(RunEvent::Error { message, .. }) => {
            eprintln!("=== lỗi: {message}");
            record["status"] = json!("error");
            record["error"] = json!(message);
        }
        _ => {
            record["status"] = json!("error");
            record["error"] = json!("không có sự kiện kết thúc");
        }
    }
    std::fs::create_dir_all(work_dir)?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(work_dir.join("spike-results.jsonl"))?;
    writeln!(f, "{record}")?;
    Ok(())
}

/// Một dòng trạng thái MCP server: `MCP: <tên> <trạng thái>[ (<lỗi>)]`.
fn mcp_line(s: &studio_core::McpServerState) -> String {
    match &s.error {
        Some(e) => format!("MCP: {} {} ({e})", s.name, s.status),
        None => format!("MCP: {} {}", s.name, s.status),
    }
}
