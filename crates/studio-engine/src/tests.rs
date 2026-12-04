//! Test engine bằng runner giả (script Node): kiểm cả chuỗi engine → runtime → SQLite → sink,
//! và chuỗi giao việc qua MCP thật trên localhost, mà không gọi model.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::*;

/// Runner giả. Không có MCP: chào rồi xong. Có MCP: đóng vai Orchestrator, gọi tool studio qua HTTP.
const FAKE_RUNNER: &str = r##"
let s = ""; process.stdin.on("data", d => s += d); process.stdin.on("end", async () => {
  const r = JSON.parse(s);
  const out = e => process.stdout.write(JSON.stringify(e) + "\n");
  const usage = { input_tokens: 10, output_tokens: 4, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 };
  if (r.agent.name === "slow") {
    // Giống runner thật: một tiến trình cháu (như claude.exe) sống lâu hơn runner nếu không bị tắt cả cây.
    const g = require("child_process").spawn(process.execPath, ["-e", "setTimeout(() => {}, 120000)"], { stdio: "ignore" });
    require("fs").writeFileSync(require("path").join(r.cwd, "grandchild.pid"), String(g.pid));
    out({ type: "text", text: "đang chạy lâu" });
    setTimeout(() => out({ type: "done", result: "xong muộn", num_turns: 1, cost_usd: 0, usage, duration_ms: 5 }), 120000);
    return;
  }
  if (r.agent.name === "coder") {
    require("fs").writeFileSync(require("path").join(r.cwd, "b.txt"), "hai\n");
    out({ type: "done", result: "đã thêm b.txt", num_turns: 1, cost_usd: 0.001, usage, duration_ms: 5 });
    return;
  }
  if (!r.mcp) {
    out({ type: "text", text: "chào " + r.agent.name });
    out({ type: "tool_use", id: "t1", name: "Read", input: { file_path: "a" } });
    out({ type: "done", result: "xong: " + r.prompt, num_turns: 1, cost_usd: 0.0012, usage, duration_ms: 5 });
    return;
  }
  let n = 0;
  const post = (body) => fetch(r.mcp.url, { method: "POST",
    headers: { "content-type": "application/json", accept: "application/json, text/event-stream", authorization: "Bearer " + r.mcp.token },
    body: JSON.stringify(body) });
  const rpc = async (method, params) => (await (await post({ jsonrpc: "2.0", id: ++n, method, params })).json());
  const init = await rpc("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "fake", version: "0" } });
  const note = await post({ jsonrpc: "2.0", method: "notifications/initialized" });
  const list = (await rpc("tools/list", {})).result.tools.map(t => t.name);
  const call = async (name, args) => (await rpc("tools/call", { name, arguments: args })).result;
  if (r.agent.name === "waiter") {
    const a = JSON.parse((await call("assign_task", { agent: "slow", task: "chạy lâu" })).content[0].text);
    await call("wait_task", { run_ids: [a.run_id], timeout_seconds: 120 });
    out({ type: "done", result: "không được tới đây", num_turns: 1, cost_usd: 0, usage, duration_ms: 5 });
    return;
  }
  if (r.agent.name === "lead") {
    const noWs = await call("assign_task", { agent: "coder", task: "sửa code" });
    const ws = JSON.parse((await call("create_workspace", { name: "them-b" })).content[0].text);
    const a = JSON.parse((await call("assign_task", { agent: "coder", task: "thêm b.txt", workspace: "them-b" })).content[0].text);
    const w = JSON.parse((await call("wait_task", { run_ids: [a.run_id], timeout_seconds: 30 })).content[0].text);
    const diff = (await call("workspace_diff", { workspace: "them-b" })).content[0].text;
    const ready = (await call("request_merge", { workspace: "them-b", summary: "thêm b.txt, test qua" })).content[0].text;
    out({ type: "done", num_turns: 1, cost_usd: 0.002, usage, duration_ms: 5, result: JSON.stringify({
      noWsError: noWs.isError, noWsText: noWs.content[0].text, branch: ws.branch, coder: w[0].status, diff, ready, cwd: r.cwd }) });
    return;
  }
  const assigned = JSON.parse((await call("assign_task", { agent: "echo", task: "tìm repo" })).content[0].text);
  const waited = JSON.parse((await call("wait_task", { run_ids: [assigned.run_id], timeout_seconds: 30 })).content[0].text);
  const selfAssign = await call("assign_task", { agent: "boss", task: "x" });
  const notAllowed = await call("list_team", {});
  await call("send_message", { to: "echo", body: "cảm ơn" });
  out({ type: "done", num_turns: 1, cost_usd: 0.002, usage, duration_ms: 5, result: JSON.stringify({
    version: init.result.protocolVersion, noteStatus: note.status, list, waited,
    selfAssignError: selfAssign.isError, notAllowedError: notAllowed.isError }) });
});
"##;

struct Fixture {
    root: PathBuf,
    engine: Arc<Engine>,
    events: Arc<Mutex<Vec<StudioEvent>>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn write_agent(dir: &Path, name: &str, tools: &str) {
    std::fs::write(
        dir.join(format!("{name}.md")),
        format!("---\nname: {name}\ndescription: vai {name}\nmodel: claude-haiku-5-5\ntools: [{tools}]\n---\nVai thử."),
    )
    .unwrap();
}

async fn fixture(tag: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("studio-engine-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let agents = root.join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    write_agent(&agents, "echo", "Read");
    write_agent(&agents, "boss", "Read, studio.assign_task, studio.wait_task, studio.send_message");
    let runner = root.join("fake-runner.cjs");
    std::fs::write(&runner, FAKE_RUNNER).unwrap();

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = events.clone();
    let engine = Engine::open(
        EngineConfig {
            db_path: root.join("studio.db"),
            agents_dir: agents,
            teams_dir: root.join("teams"),
            work_dir: root.join("work"),
            runner_entry: runner,
            claude_exe: None,
            anthropic_api_key: None,
            anthropic_base_url: String::new(),
            managed_environment_id: None,
            managed_lock_path: root.join("lock.json"),
        },
        Arc::new(move |e| sink_events.lock().unwrap().push(e)),
    )
    .await
    .unwrap();
    Fixture { root, engine, events }
}

async fn run_to_end(f: &Fixture, agent: &str, prompt: &str) -> RunOutcome {
    run_in_team(f, "t", agent, prompt).await
}

async fn run_in_team(f: &Fixture, team: &str, agent: &str, prompt: &str) -> RunOutcome {
    let started = f
        .engine
        .start_run(StartRun { agent: agent.into(), prompt: prompt.into(), team: Some(team.into()), runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().expect("lượt chạy không xong trong 60 giây")
}

#[tokio::test]
async fn run_is_stored_and_streamed() {
    let f = fixture("basic").await;
    let outcome = run_to_end(&f, "echo", "hi").await;
    assert_eq!(outcome.status, "done");
    assert_eq!(outcome.result.as_deref(), Some("xong: hi"));

    let detail = f.engine.get_run(&outcome.run_id).await.unwrap().unwrap();
    assert_eq!(detail.run.input_tokens, 10);
    assert_eq!(detail.run.cost_usd, Some(0.0012));
    assert_eq!(detail.run.depth, 0);
    assert_eq!(detail.events.len(), 3);

    let events = f.events.lock().unwrap();
    let seqs: Vec<i64> = events.iter().filter_map(|e| if let StudioEvent::Run(u) = e { Some(u.seq) } else { None }).collect();
    assert_eq!(seqs, vec![1, 2, 3]);
    let statuses: Vec<&str> =
        events.iter().filter_map(|e| if let StudioEvent::Status(s) = e { Some(s.status.as_str()) } else { None }).collect();
    assert_eq!(statuses, vec!["running", "done"]);
}

#[tokio::test]
async fn orchestrator_delegates_through_mcp() {
    let f = fixture("delegate").await;
    let boss = run_to_end(&f, "boss", "làm báo cáo").await;
    assert_eq!(boss.status, "done", "{:?}", boss.error);
    let r: Value = serde_json::from_str(boss.result.as_deref().unwrap()).unwrap();

    assert_eq!(r["version"], "2025-11-25", "server phải dùng bản giao thức client yêu cầu");
    assert_eq!(r["noteStatus"], 202);
    assert_eq!(r["list"], json!(["assign_task", "wait_task", "send_message"]), "chỉ liệt kê tool vai được dùng");
    assert_eq!(r["waited"][0]["status"], "done");
    assert_eq!(r["waited"][0]["result"], "xong: tìm repo");
    assert_eq!(r["selfAssignError"], true);
    assert_eq!(r["notAllowedError"], true);

    // Lượt con được ghi lại với cha và độ sâu.
    let child_id = r["waited"][0]["run_id"].as_str().unwrap();
    let child = f.engine.get_run(child_id).await.unwrap().unwrap().run;
    assert_eq!(child.parent_run_id.as_deref(), Some(boss.run_id.as_str()));
    assert_eq!(child.depth, 1);

    // Tin nhắn được giao kèm lượt chạy kế tiếp của agent nhận.
    let next = run_to_end(&f, "echo", "việc mới").await;
    assert!(next.result.unwrap().contains("từ boss: cảm ơn"));
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE delivered_at IS NULL")
        .fetch_one(f.engine.pool())
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn child_cannot_delegate_and_bad_token_is_rejected() {
    let f = fixture("guards").await;
    let child = Caller {
        run_id: "r".into(),
        team: "t".into(),
        agent: "boss".into(),
        depth: 1,
        allowed: vec!["assign_task".into()],
    };
    let err = tools::call(&f.engine, &child, "assign_task", &json!({ "agent": "echo", "task": "x" })).await.unwrap_err();
    assert!(err.contains("lượt chạy gốc"), "{err}");

    let resp = reqwest::Client::new()
        .post(f.engine.mcp_url())
        .header("authorization", "Bearer sai")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
}

async fn git(dir: &Path, args: &[&str]) -> String {
    let out = tokio::process::Command::new("git").arg("-C").arg(dir).args(args).output().await.unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Trọn vòng team coding: lead tạo việc → coder sửa trong worktree → diff → xin merge → người dùng merge.
#[tokio::test]
async fn coding_team_workspace_flow() {
    let f = fixture("coding").await;
    let repo = f.root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]).await;
    git(&repo, &["config", "user.email", "dev@example.com"]).await;
    git(&repo, &["config", "user.name", "Dev"]).await;
    std::fs::write(repo.join("a.txt"), "một\n").unwrap();
    git(&repo, &["add", "-A"]).await;
    git(&repo, &["commit", "-m", "init"]).await;

    std::fs::create_dir_all(f.root.join("teams")).unwrap();
    std::fs::write(
        f.root.join("teams/coding.toml"),
        "name = \"Coding\"\nlead = \"lead\"\nmembers = [\"coder\"]\nrepo = \"repo\"\ntest_command = \"node --test\"\n",
    )
    .unwrap();
    let agents = f.root.join("agents");
    write_agent(&agents, "lead", "Read, studio.create_workspace, studio.assign_task, studio.wait_task, studio.workspace_diff, studio.request_merge");
    write_agent(&agents, "coder", "Read, Write, Edit, Bash");

    // Vai có quyền sửa không được chạy thẳng trong repo của người dùng.
    let err = f
        .engine
        .start_run(StartRun { agent: "coder".into(), prompt: "x".into(), team: Some("coding".into()), runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("phải làm trong một việc"), "{err:#}");
    // Agent ngoài team bị từ chối.
    let err = f
        .engine
        .start_run(StartRun { agent: "echo".into(), prompt: "x".into(), team: Some("coding".into()), runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("không thuộc team"), "{err:#}");

    let lead = run_in_team(&f, "coding", "lead", "thêm b.txt").await;
    assert_eq!(lead.status, "done", "{:?}", lead.error);
    let r: Value = serde_json::from_str(lead.result.as_deref().unwrap()).unwrap();
    assert_eq!(r["noWsError"], true, "giao coder mà không có workspace phải bị từ chối");
    assert_eq!(r["branch"], "studio/them-b");
    assert_eq!(r["coder"], "done");
    assert!(r["diff"].as_str().unwrap().contains("+hai"), "{}", r["diff"]);
    assert!(r["ready"].as_str().unwrap().contains("chờ người dùng duyệt"));
    // Lead đọc repo chính và không commit gì vào đó.
    assert_eq!(PathBuf::from(r["cwd"].as_str().unwrap()), std::path::absolute(&repo).unwrap());
    assert_eq!(git(&repo, &["rev-list", "--count", "main"]).await, "1");

    let ws = f.engine.list_workspaces(Some("coding")).await.unwrap().remove(0);
    assert_eq!(ws.status, "ready");
    assert_eq!(ws.summary.as_deref(), Some("thêm b.txt, test qua"));

    // Người dùng duyệt: merge vào main, worktree và nhánh việc được dọn.
    let merged = f.engine.merge_workspace(&ws.id).await.unwrap();
    assert_eq!(merged.status, "merged");
    assert!(repo.join("b.txt").exists());
    assert!(!Path::new(&ws.path).exists());
    assert!(git(&repo, &["branch", "--list", "studio/them-b"]).await.is_empty());
    assert!(f.engine.merge_workspace(&ws.id).await.is_err(), "không merge lại việc đã merge");
    assert!(
        f.events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Workspace(w) if w.status == "merged")),
        "giao diện phải nhận được sự kiện merge"
    );
}

/// Trong một việc: tối đa một agent có quyền sửa; agent chỉ đọc chạy song song được.
#[tokio::test]
async fn one_writer_per_workspace_readers_in_parallel() {
    let f = fixture("writers").await;
    let agents = f.root.join("agents");
    write_agent(&agents, "coder", "Read, Write, Edit, Bash");
    write_agent(&agents, "tester", "Read, Bash");
    write_agent(&agents, "reviewer", "Read, Grep, studio.workspace_diff");
    let ws = f.engine.create_workspace("t", "song-song", None, None).await.unwrap();

    // Giả lập coder đang chạy trong việc này.
    sqlx::query(
        "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, workspace_id, status) \
         VALUES ('r1', 't', 'coder', 'claude-sdk', 'm', 'p', ?, ?, 'running')",
    )
    .bind(&ws.path)
    .bind(&ws.id)
    .execute(f.engine.pool())
    .await
    .unwrap();

    let defs = f.engine.agents().unwrap();
    let get = |n: &str| defs.iter().find(|a| a.name == n).unwrap().clone();
    let err = workspaces::open_for_run(&f.engine, "t", "song-song", &get("tester")).await.unwrap_err();
    assert!(format!("{err:#}").contains("đang có coder sửa"), "{err:#}");
    assert!(workspaces::open_for_run(&f.engine, "t", "song-song", &get("reviewer")).await.is_ok());
}

fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().map(|s| s.success()).unwrap_or(false)
    }
}

async fn wait_until(mut cond: impl FnMut() -> bool, what: &str) {
    for _ in 0..200 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("hết giờ chờ: {what}");
}

/// Dừng lượt cha thì lượt con cũng dừng, và tiến trình cháu (như claude.exe) bị tắt theo.
#[tokio::test]
async fn cancel_stops_children_and_process_tree() {
    let f = fixture("cancel").await;
    let agents = f.root.join("agents");
    write_agent(&agents, "slow", "Read");
    write_agent(&agents, "waiter", "Read, studio.assign_task, studio.wait_task");

    let started = f
        .engine
        .start_run(StartRun { agent: "waiter".into(), prompt: "x".into(), team: Some("t".into()), runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap();
    let pid_file = f.root.join("work/t/.worktrees/slow/grandchild.pid");
    wait_until(|| pid_file.exists(), "lượt con slow khởi động").await;
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(process_alive(pid));

    assert_eq!(f.engine.cancel_run(&started.id).await.unwrap(), 2, "dừng cả cha và con");
    let parent = f.engine.wait_for(&started.id, Duration::from_secs(20)).await.unwrap().expect("lượt cha phải dừng");
    assert_eq!(parent.status, "cancelled");
    let child_id = f.engine.list_runs().await.unwrap().into_iter().find(|r| r.agent == "slow").unwrap().id;
    let child = f.engine.wait_for(&child_id, Duration::from_secs(20)).await.unwrap().expect("lượt con phải dừng");
    assert_eq!(child.status, "cancelled");
    assert!(child.error.unwrap().contains("dừng"));

    wait_until(|| !process_alive(pid), "tiến trình cháu bị tắt").await;
    assert!(f.engine.cancel_run(&started.id).await.is_err(), "dừng lại lượt đã dừng phải báo lỗi");
}
