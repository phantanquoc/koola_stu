//! Test engine bằng runner giả (script Node): kiểm cả chuỗi engine → runtime → SQLite → sink,
//! và chuỗi giao việc qua MCP thật trên localhost, mà không gọi model.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use studio_core::{ProjectDef, Source, TeamKind, TeamTemplate};

use super::*;

/// Runner giả. Không có MCP: chào rồi xong. Có MCP: đóng vai Orchestrator, gọi tool studio qua HTTP.
const FAKE_RUNNER: &str = r##"
// Giao thức mới: dòng đầu của stdin là RunRequest, stdin GIỮ MỞ; các dòng sau là lệnh điều khiển (`cancel`).
// Bắt tay: báo sẵn sàng ngay khi chạy (HELLO_MODE=none: không chào như runner cũ; =wrong: sai phiên bản giao thức).
if (process.env.HELLO_MODE !== "none") process.stdout.write(JSON.stringify({ type: "ready", protocol: process.env.HELLO_MODE === "wrong" ? 1 : 4 }) + "\n");
let buf = "", started = false, onCancel = null;
process.stdin.on("data", d => {
  buf += d;
  let i;
  while ((i = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, i); buf = buf.slice(i + 1);
    if (!line.trim()) continue;
    if (!started) { started = true; main(JSON.parse(line)); continue; }
    let m; try { m = JSON.parse(line); } catch { continue; }
    if (m.type === "cancel" && onCancel) onCancel();
  }
});
async function main(r) {
  const out = e => process.stdout.write(JSON.stringify(e) + "\n");
  const usage = { input_tokens: 10, output_tokens: 4, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 };
  // Gọi tool studio qua MCP (chỉ khi lượt chạy có MCP).
  const mcpCall = async (name, args) => (await (await fetch(r.mcp.url, { method: "POST",
    headers: { "content-type": "application/json", accept: "application/json, text/event-stream", authorization: "Bearer " + r.mcp.token },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }) })).json()).result;
  // Chi phí do prompt chỉ định: DONE_COST=<tổng> → done; ERR_COST=<tổng> → lỗi có chi phí (hết ngân sách).
  const doneCost = (r.prompt.match(/DONE_COST=([0-9.]+)/) || [])[1];
  if (doneCost !== undefined) { out({ type: "done", result: "xong", num_turns: 1, cost_usd: Number(doneCost), usage, duration_ms: 5 }); return; }
  const errCost = (r.prompt.match(/ERR_COST=([0-9.]+)/) || [])[1];
  if (errCost !== undefined) {
    out({ type: "error", message: "error_max_budget_usd (chi phí $" + errCost + ")", cost_usd: Number(errCost), usage, num_turns: 4, subtype: "error_max_budget_usd" });
    return;
  }
  if (r.prompt.includes("BEFORE_START")) {
    out({ type: "error", message: "đã dừng theo yêu cầu", usage: { input_tokens: 0, output_tokens: 0, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 }, num_turns: 0, subtype: "cancelled_before_start" });
    return;
  }
  if (r.agent.name === "graceful") {
    // Như runner thật: nhận lệnh cancel thì interrupt rồi trả lỗi có cấu trúc kèm chi phí đã tiêu.
    out({ type: "text", text: "đang chạy, chờ lệnh dừng" });
    onCancel = () => { out({ type: "error", message: "đã dừng theo yêu cầu", cost_usd: 0.42, usage, num_turns: 1, subtype: "error_during_execution" }); setTimeout(() => process.exit(0), 100); };
    return;
  }
  if (r.agent.name === "lateassign") {
    // Nhận lệnh dừng rồi cố giao thêm việc trong thời gian chờ dừng nhẹ: engine phải từ chối.
    out({ type: "text", text: "đang chạy, chờ lệnh dừng" });
    onCancel = async () => {
      const res = await mcpCall("assign_task", { agent: "echo", task: "giao muộn" });
      out({ type: "error", message: "assign: " + JSON.stringify(res), cost_usd: 0.1, usage, num_turns: 1, subtype: "error_during_execution" });
      setTimeout(() => process.exit(0), 100);
    };
    return;
  }
  if (r.agent.name === "scribe") {
    // Vai chỉ đọc nhưng làm rơi một file: lượt chỉ đọc không được commit nó.
    require("fs").writeFileSync(require("path").join(r.cwd, "zz.txt"), "rơi\n");
    out({ type: "done", result: "đã ghi zz.txt", num_turns: 1, cost_usd: 0, usage, duration_ms: 5 });
    return;
  }
  if (r.agent.name === "slow") {
    // Giống runner thật: một tiến trình cháu (như claude.exe) sống lâu hơn runner nếu không bị tắt cả cây.
    const g = require("child_process").spawn(process.execPath, ["-e", "setTimeout(() => {}, 120000)"], { stdio: "ignore" });
    require("fs").writeFileSync(require("path").join(r.cwd, "grandchild.pid"), String(g.pid));
    out({ type: "text", text: "đang chạy lâu" });
    setTimeout(() => out({ type: "done", result: "xong muộn", num_turns: 1, cost_usd: 0, usage, duration_ms: 5 }), 120000);
    return;
  }
  if (r.agent.name === "coder") {
    const fs = require("fs"), path = require("path");
    fs.writeFileSync(path.join(r.cwd, "b.txt"), "hai\n");
    // Agent sửa file cục bộ: thay đổi này phải ở lại trên máy, không lên commit.
    if (fs.existsSync(path.join(r.cwd, ".env"))) fs.appendFileSync(path.join(r.cwd, ".env"), "THEM=1\n");
    // File mới là rác (thư mục cài đặt không bị ignore): không được commit.
    if (r.prompt.includes("RAC")) {
      fs.mkdirSync(path.join(r.cwd, "node_modules/p"), { recursive: true });
      fs.writeFileSync(path.join(r.cwd, "node_modules/p/i.js"), "x");
    }
    // Ghi/xoá file theo cờ trong lời giao (SUA_A, XOA_A).
    if (r.prompt.includes("SUA_A")) fs.writeFileSync(path.join(r.cwd, "a.txt"), "đã sửa\n");
    if (r.prompt.includes("XOA_A")) fs.unlinkSync(path.join(r.cwd, "a.txt"));
    // Agent tự `git add` mọi thứ (kể cả file đang xung đột mà còn dấu): index không còn báo file đó chưa gộp.
    if (r.prompt.includes("GIT_ADD")) require("child_process").execSync("git add -A", { cwd: r.cwd });
    // Agent tự commit (kết thúc luôn lần merge đang dở, kể cả khi file còn dấu xung đột): checkpoint của app không còn gì để commit.
    if (r.prompt.includes("SELF_COMMIT")) require("child_process").execSync("git add -A && git -c user.name=T -c user.email=t@example.com commit -q -m tu-commit", { cwd: r.cwd });
    if (r.prompt.includes("TAO_THU_MUC")) {
      fs.mkdirSync(path.join(r.cwd, "moi/sau"), { recursive: true });
      fs.writeFileSync(path.join(r.cwd, "moi/sau/c.txt"), "c\n");
    }
    // Lời giao có TU_COMMIT thì lượt này tự commit code của nó (như agent thật tự commit), trừ file chỉ để trên máy.
    if (r.prompt.includes("TU_COMMIT") && !r.prompt.includes("KHONG_BAO")) {
      const sh = (c) => { try { require("child_process").execSync(c, { cwd: r.cwd, stdio: "ignore" }); } catch (e) {} };
      sh("git add -A");
      for (const keep of [".env", "khong-co.json", "node_modules", "deps"]) sh("git reset -q -- " + keep);
      sh("git -c user.name=T -c user.email=t@example.com commit -q -m tu-commit");
    }
    out({ type: "done", result: "đã thêm b.txt", num_turns: 1, cost_usd: 0.001, usage, duration_ms: 5 });
    return;
  }
  if (r.agent.name === "reporter") {
    // Lead của team báo cáo: trả lại những gì engine đưa cho runner (thư mục làm việc, thư mục chỉ đọc, prompt).
    out({ type: "done", num_turns: 1, cost_usd: 0.001, usage, duration_ms: 5, result: JSON.stringify({
      cwd: r.cwd, read_dirs: r.read_dirs, prompt: r.prompt, tools: r.agent.tools }) });
    return;
  }
  if (!r.mcp) {
    out({ type: "text", text: "chào " + r.agent.name });
    out({ type: "tool_use", id: "t1", name: "Read", input: { file_path: "a" } });
    // Chỉ trả lại phần việc được giao, bỏ khối bối cảnh engine thêm vào đầu prompt.
    out({ type: "done", result: "xong: " + r.prompt.split("Việc được giao:\n").pop(), num_turns: 1, cost_usd: 0.0012, usage, duration_ms: 5 });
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
  if (r.agent.name === "lead" && /Chế độ: (KIỂM LẠI SAU CẬP NHẬT|GỠ XUNG ĐỘT|LÀM TIẾP)/.test(r.prompt)) {
    out({ type: "done", num_turns: 1, cost_usd: 0.001, usage, duration_ms: 5, result: JSON.stringify({
      list, tools: r.agent.tools, session: r.session, prompt: r.prompt }) });
    return;
  }
  if (r.agent.name === "waiter") {
    const a = JSON.parse((await call("assign_task", { agent: "slow", task: "chạy lâu" })).content[0].text);
    await call("wait_task", { run_ids: [a.run_id], timeout_seconds: 120 });
    out({ type: "done", result: "không được tới đây", num_turns: 1, cost_usd: 0, usage, duration_ms: 5 });
    return;
  }
  if (r.agent.name === "lead" && r.agent.tools.includes("studio.propose_plan")) {
    // Lượt chat: thử giao việc (phải bị chặn) rồi đề xuất kế hoạch.
    const assign = await call("assign_task", { agent: "coder", task: "x", workspace: "them-b" });
    const ws = r.prompt.includes("TEN_KHAC") ? "them-c" : "them-b";
    const p = await call("propose_plan", { title: "Thêm b.txt", goal: "cần file b", workspace: ws,
      steps: ["tạo b.txt"], files: ["b.txt"], acceptance_criteria: ["b.txt chứa 'hai'"], risk_level: "low",
      mode: r.prompt.includes("MODE_DIRECT") ? "direct" : undefined });
    out({ type: "done", num_turns: 1, cost_usd: 0.001, usage, duration_ms: 5, result: JSON.stringify({
      list, tools: r.agent.tools, assignError: assign.isError, plan: p.content[0].text, planError: p.isError,
      session: r.session, prompt: r.prompt }) });
    return;
  }
  if (r.agent.name === "lead" && r.session) {
    // Lượt thực hiện kế hoạch đã duyệt: việc đã được engine tạo sẵn.
    const ws = (r.prompt.match(/Việc '([a-z0-9-]+)'/) || [])[1];
    const a = JSON.parse((await call("assign_task", { agent: "coder", task: "thêm b.txt TU_COMMIT WS=" + ws, workspace: ws })).content[0].text);
    const w = JSON.parse((await call("wait_task", { run_ids: [a.run_id], timeout_seconds: 30 })).content[0].text);
    await call("report_review", { workspace: ws, approved: true, summary: "đạt tiêu chí" });
    const ready = (await call("request_merge", { workspace: ws, summary: "xong theo kế hoạch" })).content[0].text;
    const other = await call("create_workspace", { name: "khac" });
    out({ type: "done", num_turns: 1, cost_usd: 0.002, usage, duration_ms: 5, result: JSON.stringify({
      list, ws, coder: w[0].status, ready, createError: other.isError, session: r.session }) });
    return;
  }
  if (r.agent.name === "lead") {
    const noWs = await call("assign_task", { agent: "coder", task: "sửa code" });
    const ws = JSON.parse((await call("create_workspace", { name: "them-b" })).content[0].text);
    if (r.prompt.includes("SETUP_LOI")) {
      out({ type: "done", num_turns: 1, cost_usd: 0, usage, duration_ms: 5, result: JSON.stringify({ ws }) });
      return;
    }
    const a = JSON.parse((await call("assign_task", { agent: "coder", task: "thêm b.txt TU_COMMIT", workspace: "them-b" })).content[0].text);
    const w = JSON.parse((await call("wait_task", { run_ids: [a.run_id], timeout_seconds: 30 })).content[0].text);
    const diff = (await call("workspace_diff", { workspace: "them-b" })).content[0].text;
    await call("report_review", { workspace: "them-b", approved: true, summary: "đạt" });
    const ready = (await call("request_merge", { workspace: "them-b", summary: "thêm b.txt, test qua" })).content[0].text;
    out({ type: "done", num_turns: 1, cost_usd: 0.002, usage, duration_ms: 5, result: JSON.stringify({
      noWsError: noWs.isError, noWsText: noWs.content[0].text, branch: ws.branch, ws, coder: w[0].status, diff, ready, cwd: r.cwd }) });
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
}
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

fn config(root: &Path) -> EngineConfig {
    EngineConfig {
        db_path: root.join("studio.db"),
        agents_dir: root.join("agents"),
        user_agents_dir: root.join("user-agents"),
        teams_dir: root.join("teams"),
        user_teams_dir: root.join("user-teams"),
        projects_dir: root.join("projects"),
        work_dir: root.join("work"),
        runner_entry: root.join("fake-runner.cjs"),
        claude_exe: None,
        anthropic_api_key: None,
        anthropic_base_url: String::new(),
        managed_environment_id: None,
        managed_lock_path: root.join("lock.json"),
    }
}

/// Team mẫu `slug` trong `teams/`.
fn write_template(root: &Path, slug: &str, lead: &str, members: &[&str], kind: &str) {
    std::fs::create_dir_all(root.join("teams")).unwrap();
    let members = members.iter().map(|m| format!("{m:?}")).collect::<Vec<_>>().join(", ");
    std::fs::write(
        root.join("teams").join(format!("{slug}.toml")),
        format!("name = \"{slug}\"\nlead = \"{lead}\"\nmembers = [{members}]\nkind = \"{kind}\"\n"),
    )
    .unwrap();
}

/// Project `slug` trong `projects/`; `body` là phần còn lại của file (repo, teams, ...).
fn write_project(root: &Path, slug: &str, body: &str) {
    std::fs::create_dir_all(root.join("projects")).unwrap();
    std::fs::write(root.join("projects").join(format!("{slug}.toml")), format!("name = \"{slug}\"\n{body}")).unwrap();
}

async fn fixture(tag: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("studio-engine-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let agents = root.join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    write_agent(&agents, "echo", "Read");
    write_agent(&agents, "boss", "Read, studio.assign_task, studio.wait_task, studio.send_message");
    std::fs::write(root.join("fake-runner.cjs"), FAKE_RUNNER).unwrap();
    // Project `t` không có repo, gắn một team báo cáo: nền cho các test không cần repo code.
    write_template(&root, "t", "boss", &["echo", "slow", "waiter", "coder", "tester", "reviewer"], "report");
    write_project(&root, "t", "teams = [\"t\"]\n");

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = events.clone();
    let engine = Engine::open(config(&root), Arc::new(move |e| sink_events.lock().unwrap().push(e))).await.unwrap();
    // Runner giả không chịu dừng nhẹ (slow) bị tắt cứng sau thời gian này: ngắn để test nhanh, đủ dài để runner giả kịp trả lời.
    engine.set_cancel_grace(Duration::from_secs(2));
    Fixture { root, engine, events }
}

async fn run_to_end(f: &Fixture, agent: &str, prompt: &str) -> RunOutcome {
    run_in_team(f, "t", agent, prompt).await
}

async fn run_in_team(f: &Fixture, team: &str, agent: &str, prompt: &str) -> RunOutcome {
    let started = f
        .engine
        .start_run(StartRun { agent: agent.into(), prompt: prompt.into(), team: Some(team.into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None })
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
        team_template: "t".into(),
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

/// Repo git của "người dùng" (có `.gitignore` cho thư mục `deps/`) ở `<root>/repo`.
async fn make_repo(f: &Fixture) -> PathBuf {
    let repo = f.root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]).await;
    git(&repo, &["config", "user.email", "dev@example.com"]).await;
    git(&repo, &["config", "user.name", "Dev"]).await;
    std::fs::write(repo.join("a.txt"), "một\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "deps/\n").unwrap();
    git(&repo, &["add", "-A"]).await;
    git(&repo, &["commit", "-m", "init"]).await;
    repo
}

/// Team mẫu `coding` (lead `lead`, thành viên `coder`) cùng agent của nó.
fn code_template(f: &Fixture) {
    write_template(&f.root, "coding", "lead", &["coder"], "code");
    let agents = f.root.join("agents");
    write_agent(
        &agents,
        "lead",
        "Read, studio.create_workspace, studio.assign_task, studio.wait_task, studio.workspace_diff, studio.request_merge, studio.report_review",
    );
    write_agent(&agents, "coder", "Read, Write, Edit, Bash");
}

/// Project `coding` trỏ tới repo của "người dùng", gắn team mẫu `coding`.
async fn coding_team(f: &Fixture, extra_toml: &str) -> PathBuf {
    let repo = make_repo(f).await;
    code_template(f);
    write_project(&f.root, "coding", &format!("repo = \"repo\"\ntest_command = \"node --test\"\nteams = [\"coding\"]\n{extra_toml}"));
    repo
}

/// Project `duo` có repo code và ba team: `coding` (code, mặc định), `rep` (báo cáo, lead `reporter`),
/// `bao-cao` (báo cáo, lead `lead` giao `coder`).
async fn duo_project(f: &Fixture) -> PathBuf {
    let repo = make_repo(f).await;
    code_template(f);
    write_template(&f.root, "rep", "reporter", &[], "report");
    write_template(&f.root, "bao-cao", "lead", &["coder"], "report");
    write_agent(&f.root.join("agents"), "reporter", "Read");
    write_project(&f.root, "duo", "repo = \"repo\"\ntest_command = \"node --test\"\nteams = [\"coding\", \"rep\", \"bao-cao\"]\n");
    repo
}

/// Trọn vòng team coding: lead tạo việc → worktree được chuẩn bị (file cục bộ, setup) → coder sửa
/// trong worktree → diff → xin merge → người dùng merge.
#[tokio::test]
async fn coding_team_workspace_flow() {
    let f = fixture("coding").await;
    let setup = r#"setup_command = "node -e \"require('fs').mkdirSync('deps'); require('fs').writeFileSync('deps/ok.txt', 'đã cài')\""
copy_files = [".env", "khong-co.json"]
"#;
    let repo = coding_team(&f, setup).await;
    // .env không nằm trong git và cũng không bị gitignore: vẫn không được lên nhánh việc.
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();

    // Vai có quyền sửa không được chạy thẳng trong repo của người dùng.
    let err = f
        .engine
        .start_run(StartRun { agent: "coder".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("phải làm trong một việc"), "{err:#}");
    // Agent ngoài team bị từ chối.
    let err = f
        .engine
        .start_run(StartRun { agent: "echo".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("không thuộc team"), "{err:#}");

    let lead = run_in_team(&f, "coding", "lead", "thêm b.txt").await;
    assert_eq!(lead.status, "done", "{:?}", lead.error);
    let r: Value = serde_json::from_str(lead.result.as_deref().unwrap()).unwrap();
    assert_eq!(r["noWsError"], true, "giao coder mà không có workspace phải bị từ chối");
    assert_eq!(r["branch"], "studio/them-b");
    assert_eq!(r["ws"]["local_files"]["copied"], json!([".env"]));
    assert_eq!(r["ws"]["local_files"]["missing"], json!(["khong-co.json"]));
    assert_eq!(r["ws"]["setup"]["ok"], true, "{}", r["ws"]);
    assert!(r["ws"].get("note").is_none());
    let wt = PathBuf::from(r["ws"]["path"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(wt.join("deps/ok.txt")).unwrap(), "đã cài");
    assert_eq!(r["coder"], "done");
    assert!(r["diff"].as_str().unwrap().contains("+hai"), "{}", r["diff"]);
    // Nhánh việc chỉ có code; .env (đã bị coder sửa) và deps/ ở lại trên máy.
    let files = git(&wt, &["ls-tree", "-r", "--name-only", "studio/them-b"]).await;
    assert_eq!(files.lines().collect::<Vec<_>>(), vec![".gitignore", "a.txt", "b.txt"]);
    assert_eq!(std::fs::read_to_string(wt.join(".env")).unwrap(), "SECRET=1\nTHEM=1\n");
    assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "SECRET=1\n", "không đụng .env của repo chính");
    let context: String = sqlx::query_scalar("SELECT prompt FROM runs WHERE agent = 'coder'").fetch_one(f.engine.pool()).await.unwrap();
    assert!(context.contains("không bao giờ được commit: .env, khong-co.json"), "{context}");
    assert!(context.contains("đã chạy sẵn `node -e"), "{context}");
    assert!(r["ready"].as_str().unwrap().contains("chờ người dùng duyệt"), "{}", r["ready"]);
    // Lead đọc repo chính và không commit gì vào đó.
    assert_eq!(PathBuf::from(r["cwd"].as_str().unwrap()), std::path::absolute(&repo).unwrap());
    assert_eq!(git(&repo, &["rev-list", "--count", "main"]).await, "1");

    let ws = f.engine.list_workspaces(Some("coding")).await.unwrap().remove(0);
    assert_eq!(ws.status, "ready");
    assert_eq!(ws.summary.as_deref(), Some("thêm b.txt, test qua"));

    // Người dùng duyệt: merge vào main, worktree và nhánh việc được dọn.
    let merged = f.engine.merge_workspace(&ws.id, false).await.unwrap();
    assert_eq!(merged.status, "merged");
    assert!(repo.join("b.txt").exists());
    assert!(!Path::new(&ws.path).exists());
    assert!(git(&repo, &["branch", "--list", "studio/them-b"]).await.is_empty());
    assert!(f.engine.merge_workspace(&ws.id, false).await.is_err(), "không merge lại việc đã merge");
    assert!(
        f.events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Workspace(w) if w.status == "merged")),
        "giao diện phải nhận được sự kiện merge"
    );
}

async fn chat(f: &Fixture, conversation: &str, text: &str) -> Value {
    let started = f.engine.send_chat(conversation, text).await.unwrap();
    let out = f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().expect("lượt chat không xong trong 60 giây");
    assert_eq!(out.status, "done", "{:?}", out.error);
    serde_json::from_str(out.result.as_deref().unwrap()).unwrap()
}

/// Chat với lead: lượt chat chỉ đọc và đề xuất kế hoạch; duyệt xong engine tạo việc theo kế hoạch
/// và lead giao việc trong cùng phiên SDK.
#[tokio::test]
async fn chat_plan_approve_execute() {
    let f = fixture("chat").await;
    let repo = coding_team(&f, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    assert!(f.engine.create_conversation("khong-co", None).await.is_err());

    let first = chat(&f, &conv.id, "thêm b.txt\nchi tiết").await;
    assert_eq!(first["list"], json!(["list_team", "list_workspaces", "workspace_diff", "propose_plan"]));
    assert_eq!(first["assignError"], true, "lượt chat không được giao việc");
    assert_eq!(first["planError"], false, "{}", first["plan"]);
    assert_eq!(first["tools"], json!(["Read", "studio.list_team", "studio.list_workspaces", "studio.workspace_diff", "studio.propose_plan"]));
    assert_eq!(first["session"]["resume"], false);
    assert!(first["prompt"].as_str().unwrap().contains("TRAO ĐỔI VÀ LẬP KẾ HOẠCH"));
    let session_id = first["session"]["id"].as_str().unwrap().to_string();

    let second = chat(&f, &conv.id, "đổi tên việc TEN_KHAC").await;
    assert_eq!(second["session"], json!({ "id": session_id, "resume": true }), "lượt sau nối tiếp phiên");
    assert!(second["prompt"].as_str().unwrap().contains("v1 \"Thêm b.txt\""), "lead biết kế hoạch gần nhất");

    let detail = f.engine.conversation(&conv.id).await.unwrap().unwrap();
    assert_eq!(detail.conversation.title, "thêm b.txt");
    assert_eq!(detail.turns.len(), 2);
    assert_eq!(detail.turns[0].user_message.as_deref(), Some("thêm b.txt\nchi tiết"));
    let plans: Vec<_> = detail.plans.iter().map(|p| (p.version, p.status.as_str(), p.body.workspace.as_str())).collect();
    assert_eq!(plans, vec![(1, "superseded", "them-b"), (2, "proposed", "them-c")]);
    assert!(f.engine.approve_plan(&detail.plans[0].id, "user").await.is_err(), "không duyệt bản đã bị thay");
    assert!(f.engine.list_workspaces(Some("coding")).await.unwrap().is_empty(), "chưa duyệt thì chưa có việc");

    let started = f.engine.approve_plan(&detail.plans[1].id, "user").await.unwrap();
    let out = f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    assert_eq!(out.status, "done", "{:?}", out.error);
    let r: Value = serde_json::from_str(out.result.as_deref().unwrap()).unwrap();
    assert_eq!(r["session"], json!({ "id": session_id, "resume": true }), "lượt thực hiện nối tiếp đúng phiên");
    assert_eq!(r["ws"], "them-c");
    assert_eq!(r["coder"], "done");
    assert_eq!(r["createError"], true, "lượt thực hiện không tự tạo việc ngoài kế hoạch");
    let ws = f.engine.list_workspaces(Some("coding")).await.unwrap().remove(0);
    assert_eq!((ws.name.as_str(), ws.status.as_str()), ("them-c", "ready"));
    // Duyệt việc mới: baseline của test chạy ngay trong worktree của việc, XONG trước khi lượt lead bắt đầu.
    let (baseline_status, baseline_ws, baseline_done): (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT status, workspace_id, finished_at FROM test_runs WHERE kind = 'baseline'").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!((baseline_status.as_str(), baseline_ws.as_deref()), ("passed", Some(ws.id.as_str())));
    let lead_started: String = sqlx::query_scalar("SELECT started_at FROM runs WHERE id = ?").bind(&started.id).fetch_one(f.engine.pool()).await.unwrap();
    assert!(baseline_done.unwrap() <= lead_started, "baseline phải xong trước lượt lead");

    let plan = f.engine.plan(&detail.plans[1].id).await.unwrap().unwrap();
    assert_eq!(plan.status, "approved");
    assert_eq!(plan.approved_by.as_deref(), Some("user"));
    assert_eq!(plan.workspace_id.as_deref(), Some(ws.id.as_str()));
    assert_eq!(plan.execution_run.as_deref(), Some(started.id.as_str()));
    assert!(f.engine.approve_plan(&plan.id, "user").await.is_err(), "không duyệt lại");
    let turns = f.engine.conversation(&conv.id).await.unwrap().unwrap().turns;
    assert_eq!(turns.last().unwrap().turn, "execute");
    assert_eq!(turns.last().unwrap().user_message.as_deref(), Some("Đã duyệt kế hoạch v2"));
    assert_eq!(git(&repo, &["rev-list", "--count", "main"]).await, "1", "không commit gì vào repo chính");
    assert!(
        f.events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Plan(p) if p.status == "approved")),
        "giao diện phải nhận được sự kiện duyệt kế hoạch"
    );
}

/// Nấc tự động 2: kế hoạch tự được duyệt khi lượt chat xong, team chạy luôn.
#[tokio::test]
async fn autonomy_two_auto_approves_plan() {
    let f = fixture("auto").await;
    coding_team(&f, "autonomy = 2\n").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    let first = chat(&f, &conv.id, "thêm b.txt").await;
    assert!(first["prompt"].as_str().unwrap().contains("nấc tự động 2"));
    assert!(first["plan"].as_str().unwrap().contains("tự được duyệt"), "{}", first["plan"]);

    let mut plan = None;
    for _ in 0..200 {
        let d = f.engine.conversation(&conv.id).await.unwrap().unwrap();
        if let Some(p) = d.plans.first().filter(|p| p.execution_run.is_some()) {
            plan = Some(p.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let plan = plan.expect("kế hoạch phải tự được duyệt");
    assert_eq!(plan.approved_by.as_deref(), Some("auto"));
    let out = f.engine.wait_for(plan.execution_run.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();
    assert_eq!(out.status, "done", "{:?}", out.error);
    assert_eq!(f.engine.list_workspaces(Some("coding")).await.unwrap()[0].status, "ready");
}

/// Setup lỗi: việc vẫn được tạo, lead nhận mã lỗi, phần cuối log và hướng xử lý.
#[tokio::test]
async fn failed_setup_keeps_workspace_and_tells_lead() {
    let f = fixture("setup-fail").await;
    coding_team(&f, "setup_command = \"node -e \\\"console.error('npm ERR! thiếu gói'); process.exit(4)\\\"\"\n").await;
    let lead = run_in_team(&f, "coding", "lead", "SETUP_LOI").await;
    assert_eq!(lead.status, "done", "{:?}", lead.error);
    let ws = &serde_json::from_str::<Value>(lead.result.as_deref().unwrap()).unwrap()["ws"];
    assert_eq!(ws["setup"]["ok"], false, "{ws}");
    assert_eq!(ws["setup"]["exit_code"], 4);
    assert!(ws["setup"]["output_tail"].as_str().unwrap().contains("npm ERR! thiếu gói"), "{ws}");
    assert!(ws["note"].as_str().unwrap().contains("giao coder sửa"));
    let list = f.engine.list_workspaces(Some("coding")).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, "open");
}

/// Trong một việc: tối đa một agent có quyền sửa; agent chỉ đọc chạy song song được.
#[tokio::test]
async fn one_writer_per_workspace_readers_in_parallel() {
    let f = fixture("writers").await;
    let agents = f.root.join("agents");
    write_agent(&agents, "coder", "Read, Write, Edit, Bash");
    write_agent(&agents, "tester", "Read, Bash");
    write_agent(&agents, "reviewer", "Read, Grep, studio.workspace_diff");
    let (ws, _) = f.engine.create_workspace("t", "song-song", None, None, None).await.unwrap();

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
        .start_run(StartRun { agent: "waiter".into(), prompt: "x".into(), team: Some("t".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None })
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

/// Thêm project từ một thư mục con của repo, chặn trùng repo và nhánh sai, sửa giữ chú thích,
/// và chỉ gỡ được khi không còn việc dở.
#[tokio::test]
async fn add_edit_remove_project() {
    let f = fixture("projects").await;
    let agents = f.root.join("agents");
    code_template(&f);
    let repo = f.root.join("Dự án KOOLA");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-b", "main"]).await;
    git(&repo, &["config", "user.email", "dev@example.com"]).await;
    git(&repo, &["config", "user.name", "Dev"]).await;
    std::fs::write(repo.join("package.json"), r#"{"scripts":{"test":"node --test"},"dependencies":{"x":"1"}}"#).unwrap();
    std::fs::write(repo.join("package-lock.json"), "{}").unwrap();
    std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(repo.join(".env"), "SECRET=1").unwrap();
    std::fs::write(repo.join(".env.production"), "SECRET=2").unwrap();
    std::fs::write(repo.join("src/a.js"), "1").unwrap();
    git(&repo, &["add", "-A"]).await;
    git(&repo, &["commit", "-m", "init"]).await;
    git(&repo, &["branch", "develop"]).await;

    let info = f.engine.inspect_repo(&repo.join("src").to_string_lossy()).await.unwrap();
    assert!(info.picked_subdir);
    assert_eq!(info.slug, "du-an-koola");
    assert_eq!(info.branches, vec!["develop", "main"]);
    assert_eq!(info.base_branch.as_deref(), Some("main"));
    assert_eq!(info.stack, vec!["Node (npm)"]);
    assert_eq!(info.setup_command.as_deref(), Some("npm ci"));
    assert_eq!(info.test_command.as_deref(), Some("npm test"));
    assert_eq!(info.local_files, vec![".env"], ".env.production đã được commit nên không cần chép");
    assert!(!info.dirty && info.used_by.is_none());

    let input = |slug: &str, repo: &Path, base: &str| ProjectInput {
        slug: slug.into(),
        name: "KOOLA".into(),
        repo: repo.to_string_lossy().into(),
        base_branch: base.into(),
        test_command: info.test_command.clone(),
        setup_command: info.setup_command.clone(),
        copy_files: info.local_files.clone(),
        trust_repo_guidance: true,
        autonomy: 1,
        teams: vec!["coding".into()],
    };
    let err = f.engine.create_project(input("koola", &repo, "khong-co")).await.unwrap_err();
    assert!(format!("{err:#}").contains("không có nhánh"), "{err:#}");
    let err = f.engine.create_project(input("koola", &agents, "main")).await.unwrap_err();
    assert!(format!("{err:#}").contains("không phải repo git"), "{err:#}");

    let def = f.engine.create_project(input("koola", &repo.join("src"), "main")).await.unwrap();
    assert_eq!(def.teams, vec!["coding"]);
    assert_eq!(def.copy_files, vec![".env"]);
    assert!(same_dir_for_test(def.repo.as_deref().unwrap(), &repo), "project dùng gốc repo: {:?}", def.repo);
    assert_eq!(f.engine.project("koola").unwrap().unwrap().setup_command.as_deref(), Some("npm ci"));

    let err = f.engine.create_project(input("koola-2", &repo, "main")).await.unwrap_err();
    assert!(format!("{err:#}").contains("đã thuộc project"), "{err:#}");
    assert!(f.engine.create_project(input("koola", &repo, "main")).await.is_err(), "không ghi đè project đã có");
    assert_eq!(f.engine.inspect_repo(&repo.to_string_lossy()).await.unwrap().used_by.as_deref(), Some("koola"));

    let mut edit = input("koola", Path::new(""), "develop");
    edit.setup_command = None;
    edit.autonomy = 2;
    let def = f.engine.update_project(edit).await.unwrap();
    assert_eq!((def.base_branch.as_str(), def.setup_command.as_deref(), def.autonomy), ("develop", None, 2));
    let text = std::fs::read_to_string(f.root.join("projects/koola.toml")).unwrap();
    assert!(text.contains("# Nấc tự động"), "sửa vẫn giữ chú thích:\n{text}");

    // Còn việc dở thì không gỡ được; việc đã merge hoặc huỷ thì gỡ được, repo vẫn còn nguyên.
    let (ws, _) = f.engine.create_workspace("koola", "viec-thu", None, None, None).await.unwrap();
    let err = f.engine.remove_project("koola").await.unwrap_err();
    assert!(format!("{err:#}").contains("chưa merge"), "{err:#}");
    sqlx::query("UPDATE workspaces SET status = 'discarded' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    f.engine.remove_project("koola").await.unwrap();
    assert!(f.engine.project("koola").unwrap().is_none());
    assert!(repo.join("package.json").exists());
}

fn same_dir_for_test(a: &Path, b: &Path) -> bool {
    std::fs::canonicalize(a).unwrap() == std::fs::canonicalize(b).unwrap()
}

/// Project có cả team code và team báo cáo: hội thoại ghi team được chọn và dùng lead của team đó;
/// team báo cáo được ĐỌC repo code của project; team bị gỡ khỏi project thì hội thoại cũ bị từ chối.
#[tokio::test]
async fn project_with_code_and_report_teams() {
    let f = fixture("duo").await;
    let repo = duo_project(&f).await;

    // Không chỉ định: team đầu của project. Team chưa gắn hoặc không có file thì từ chối.
    let default = f.engine.create_conversation("duo", None).await.unwrap();
    assert_eq!(default.team_template.as_deref(), Some("coding"));
    assert!(f.engine.create_conversation("duo", Some("t")).await.is_err(), "team có file nhưng chưa gắn vào project");
    assert!(f.engine.create_conversation("duo", Some("khong-co")).await.is_err());
    let first = chat(&f, &default.id, "thêm b.txt").await;
    assert_eq!(first["planError"], false, "{}", first["plan"]);
    let run = f.engine.list_runs().await.unwrap().into_iter().find(|r| r.conversation_id.as_deref() == Some(default.id.as_str())).unwrap();
    assert_eq!((run.agent.as_str(), run.team.as_str(), run.team_template.as_deref()), ("lead", "duo", Some("coding")));

    // Hội thoại với team báo cáo: lead của team đó, làm trong work/duo, đọc được repo code.
    let conv = f.engine.create_conversation("duo", Some("rep")).await.unwrap();
    assert_eq!(conv.team_template.as_deref(), Some("rep"));
    let r = chat(&f, &conv.id, "tóm tắt repo").await;
    assert!(PathBuf::from(r["cwd"].as_str().unwrap()).ends_with(Path::new("work/duo/.worktrees/reporter")), "{}", r["cwd"]);
    let dirs: Vec<PathBuf> = r["read_dirs"].as_array().unwrap().iter().map(|d| PathBuf::from(d.as_str().unwrap())).collect();
    assert_eq!(dirs, vec![repo.clone()], "team báo cáo chỉ được thêm repo code làm thư mục đọc");
    let prompt = r["prompt"].as_str().unwrap();
    assert!(prompt.contains("Repo code của project (chỉ đọc):"), "{prompt}");
    assert!(prompt.contains("Bối cảnh do KOOLA_Studio cung cấp:"), "{prompt}");
    assert!(!prompt.contains("Lệnh chạy test"), "team báo cáo không có dòng test/setup:\n{prompt}");
    let run = f.engine.list_runs().await.unwrap().into_iter().find(|r| r.conversation_id.as_deref() == Some(conv.id.as_str())).unwrap();
    assert_eq!((run.agent.as_str(), run.team_template.as_deref()), ("reporter", Some("rep")));
    assert_eq!(f.engine.conversation(&conv.id).await.unwrap().unwrap().conversation.team_template.as_deref(), Some("rep"));
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "", "repo code không bị đụng");

    // Lượt của team code không có thư mục đọc thêm: chạy ngay trong repo.
    let code = run_in_team(&f, "duo", "lead", "ghi chú").await;
    assert_eq!(code.status, "done");

    // Gỡ team khỏi project: hội thoại cũ của team đó không dùng tiếp được.
    write_project(&f.root, "duo", "repo = \"repo\"\nteams = [\"coding\", \"bao-cao\"]\n");
    let err = f.engine.send_chat(&conv.id, "tiếp tục").await.unwrap_err();
    assert!(format!("{err:#}").contains("Team 'rep' đã gỡ khỏi project; mở hội thoại mới"), "{err:#}");
    // Hội thoại của team còn gắn vẫn chạy được.
    chat(&f, &default.id, "thêm ý nữa").await;
}

/// Khởi động lại: hội thoại và việc cũ chưa có team mẫu được gán team mặc định của project.
#[tokio::test]
async fn startup_backfills_team_templates() {
    let f = fixture("backfill").await;
    duo_project(&f).await;
    for (id, team, template) in [("c1", "duo", None), ("c2", "t", None), ("c3", "mo-coi", None), ("c4", "duo", Some("rep"))] {
        sqlx::query("INSERT INTO conversations (id, team, team_template, title) VALUES (?, ?, ?, 'x')")
            .bind(id)
            .bind(team)
            .bind(template)
            .execute(f.engine.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO workspaces (id, team, name, branch, path, base_branch, base_commit) \
         VALUES ('w1', 'duo', 'x', 'studio/x', 'p', 'main', 'abc'), ('w2', 'mo-coi', 'y', 'studio/y', 'p', 'main', 'abc')",
    )
    .execute(f.engine.pool())
    .await
    .unwrap();

    let second = Engine::open(config(&f.root), Arc::new(|_| {})).await.unwrap();
    let convs: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT id, team_template FROM conversations ORDER BY id").fetch_all(second.pool()).await.unwrap();
    assert_eq!(
        convs,
        vec![
            ("c1".into(), Some("coding".into())),
            ("c2".into(), Some("t".into())),
            ("c3".into(), None),
            ("c4".into(), Some("rep".into())),
        ]
    );
    let ws: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT id, team_template FROM workspaces ORDER BY id").fetch_all(second.pool()).await.unwrap();
    assert_eq!(ws, vec![("w1".into(), Some("coding".into())), ("w2".into(), None)]);

    // Project hỏng thì mở app vẫn được, chỉ bỏ qua việc điền lại.
    write_project(&f.root, "hong", "teams = [\"khong-co\"]\n");
    sqlx::query("UPDATE conversations SET team_template = NULL WHERE id = 'c1'").execute(second.pool()).await.unwrap();
    let third = Engine::open(config(&f.root), Arc::new(|_| {})).await.unwrap();
    let c1: Option<String> = sqlx::query_scalar("SELECT team_template FROM conversations WHERE id = 'c1'").fetch_one(third.pool()).await.unwrap();
    assert_eq!(c1, None);
    let err = format!("{:#}", third.projects().unwrap_err());
    assert!(err.contains("project 'hong'") && err.contains("khong-co"), "{err}");
}

/// Team báo cáo: chat → kế hoạch → duyệt. Việc nằm trong work/.tasks/<project>/ và thuộc repo work/<project>;
/// repo code của project không đổi nhánh hay file nào.
#[tokio::test]
async fn report_team_plan_creates_task_in_report_repo() {
    let f = fixture("report-plan").await;
    let repo = duo_project(&f).await;
    let branches = git(&repo, &["branch", "--list"]).await;
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "");

    let conv = f.engine.create_conversation("duo", Some("bao-cao")).await.unwrap();
    let first = chat(&f, &conv.id, "thêm b.txt").await;
    assert_eq!(first["planError"], false, "{}", first["plan"]);
    let plan = f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.remove(0);
    let started = f.engine.approve_plan(&plan.id, "user").await.unwrap();
    let out = f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    assert_eq!(out.status, "done", "{:?}", out.error);
    let r: Value = serde_json::from_str(out.result.as_deref().unwrap()).unwrap();
    assert_eq!(r["coder"], "done");
    assert_eq!(r["createError"], true);

    let ws = f.engine.list_workspaces(Some("duo")).await.unwrap().remove(0);
    assert_eq!((ws.status.as_str(), ws.team_template.as_deref()), ("ready", Some("bao-cao")));
    assert!(Path::new(&ws.path).starts_with(f.root.join("work/.tasks/duo")), "{}", ws.path);
    let report_repo = f.root.join("work/duo");
    assert!(git(&report_repo, &["branch", "--list", "studio/them-b"]).await.contains("studio/them-b"));
    assert_eq!(git(&report_repo, &["rev-parse", "--show-toplevel"]).await.replace('\\', "/"), report_repo.to_string_lossy().replace('\\', "/"));
    assert_eq!(git(&repo, &["branch", "--list"]).await, branches, "repo code không thêm nhánh nào");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "");

    let (ctx, template): (String, Option<String>) =
        sqlx::query_as("SELECT prompt, team_template FROM runs WHERE agent = 'coder'").fetch_one(f.engine.pool()).await.unwrap();
    assert!(ctx.contains("Repo code của project (chỉ đọc):"), "{ctx}");
    assert!(!ctx.contains("Lệnh chạy test"), "{ctx}");
    assert_eq!(template.as_deref(), Some("bao-cao"), "lượt con kế thừa team của lượt cha");

    // Người dùng merge: vào repo báo cáo, không vào repo code.
    let merged = f.engine.merge_workspace(&ws.id, false).await.unwrap();
    assert_eq!(merged.status, "merged");
    assert!(report_repo.join("b.txt").exists());
    assert!(!repo.join("b.txt").exists());
    assert_eq!(git(&repo, &["branch", "--list"]).await, branches);
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "");
}

/// Tool chỉ thấy và giao việc trong team mẫu của lượt chạy.
#[tokio::test]
async fn tools_are_scoped_to_the_run_template() {
    let f = fixture("scoped").await;
    duo_project(&f).await;
    let caller = |template: &str| Caller {
        run_id: "r".into(),
        team: "duo".into(),
        team_template: template.into(),
        agent: "lead".into(),
        depth: 0,
        allowed: vec!["assign_task".into(), "list_team".into()],
    };
    let list = |c: Caller| {
        let engine = f.engine.clone();
        async move {
            let text = tools::call(&engine, &c, "list_team", &json!({})).await.unwrap();
            serde_json::from_str::<Vec<Value>>(&text).unwrap()
        }
    };
    let code = list(caller("coding")).await;
    assert_eq!(code.iter().map(|a| a["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["coder"], "không lẫn agent của team khác");
    assert_eq!(code[0]["needs_workspace"], true);
    let report = list(caller("bao-cao")).await;
    assert_eq!(report[0]["name"], "coder");
    assert_eq!(report[0]["needs_workspace"], false, "team báo cáo không bắt buộc việc có nhánh cho vai có quyền sửa");

    // Giao cho agent của team mẫu khác bị từ chối, và không có lượt chạy nào được tạo.
    let err = tools::call(&f.engine, &caller("coding"), "assign_task", &json!({ "agent": "reporter", "task": "x" })).await.unwrap_err();
    assert!(err.contains("không thuộc team 'coding'"), "{err}");
    assert!(f.engine.list_runs().await.unwrap().is_empty());
}

fn project_input(slug: &str, repo: &str, teams: &[&str]) -> ProjectInput {
    ProjectInput {
        slug: slug.into(),
        name: "Dự án thử".into(),
        repo: repo.into(),
        base_branch: "main".into(),
        test_command: None,
        setup_command: None,
        copy_files: Vec::new(),
        trust_repo_guidance: true,
        autonomy: 1,
        teams: teams.iter().map(|t| t.to_string()).collect(),
    }
}

/// Thêm project: phải có team, team phải có file, team code cần repo, mã không trùng thư mục work/ có sẵn.
#[tokio::test]
async fn create_project_rules_for_teams() {
    let f = fixture("create-rules").await;
    code_template(&f);
    write_template(&f.root, "bc", "boss", &["echo"], "report");
    let file = |slug: &str| f.root.join("projects").join(format!("{slug}.toml"));

    let err = f.engine.create_project(project_input("a", "", &[])).await.unwrap_err();
    assert!(format!("{err:#}").contains("ít nhất một team"), "{err:#}");
    let err = f.engine.create_project(project_input("b", "", &["ghost"])).await.unwrap_err();
    assert!(format!("{err:#}").contains("không có teams/ghost.toml"), "{err:#}");
    let err = f.engine.create_project(project_input("c", "", &["coding"])).await.unwrap_err();
    assert!(format!("{err:#}").contains("team code 'coding' cần project có repo"), "{err:#}");
    std::fs::create_dir_all(f.root.join("work/xung-dot")).unwrap();
    let err = f.engine.create_project(project_input("xung-dot", "", &["bc"])).await.unwrap_err();
    assert!(format!("{err:#}").contains("work/xung-dot đã có; đặt mã khác"), "{err:#}");
    let err = f.engine.create_project(project_input("t", "", &["bc"])).await.unwrap_err();
    assert!(format!("{err:#}").contains("đã có project mã 't'"), "{err:#}");
    for slug in ["a", "b", "c", "xung-dot"] {
        assert!(!file(slug).exists(), "{slug} bị từ chối thì không được để lại file");
    }

    // Project không có repo gắn team báo cáo: được. File không có khoá chỉ dành cho repo.
    let def = f.engine.create_project(project_input("khong-repo", "", &["bc"])).await.unwrap();
    assert!(def.repo.is_none());
    assert_eq!(def.teams, vec!["bc"]);
    let text = std::fs::read_to_string(file("khong-repo")).unwrap();
    assert!(!text.contains("base_branch") && !text.contains("repo ="), "{text}");
    let view = f.engine.project_views().unwrap().into_iter().find(|v| v.project.slug == "khong-repo").unwrap();
    assert!(PathBuf::from(&view.report_dir).ends_with(Path::new("work/khong-repo")), "{}", view.report_dir);
    let json = serde_json::to_value(&view).unwrap();
    assert_eq!((json["slug"].as_str(), json["repo"].is_null(), json["teams"].clone()), (Some("khong-repo"), true, json!(["bc"])));

    // Sửa project không repo: trường chỉ dành cho repo bị bỏ qua.
    let mut edit = project_input("khong-repo", "", &["bc"]);
    edit.base_branch = "nhanh-khong-ton-tai".into();
    edit.copy_files = vec![".env".into()];
    f.engine.update_project(edit).await.unwrap();
    assert!(!std::fs::read_to_string(file("khong-repo")).unwrap().contains("copy_files"));

    // Có repo: gắn được cả team code lẫn team báo cáo; team đầu là mặc định.
    let repo = make_repo(&f).await;
    let def = f.engine.create_project(project_input("co-repo", &repo.to_string_lossy(), &["bc", "coding"])).await.unwrap();
    assert_eq!(def.default_team(), "bc");
    assert!(def.repo.is_some());
}

/// Sửa danh sách team: đổi thứ tự được; gỡ team đang có lượt chạy thì bị từ chối.
#[tokio::test]
async fn update_project_teams() {
    let f = fixture("update-teams").await;
    duo_project(&f).await;
    sqlx::query(
        "INSERT INTO runs (id, team, team_template, agent, runtime, model, prompt, worktree, status) \
         VALUES ('r1', 'duo', 'rep', 'reporter', 'claude-sdk', 'm', 'p', 'w', 'running')",
    )
    .execute(f.engine.pool())
    .await
    .unwrap();

    let err = f.engine.update_project(project_input("duo", "", &["coding", "bao-cao"])).await.unwrap_err();
    assert!(format!("{err:#}").contains("team 'rep' đang có 1 lượt chạy"), "{err:#}");
    assert_eq!(f.engine.project("duo").unwrap().unwrap().teams, vec!["coding", "rep", "bao-cao"], "bị từ chối thì file không đổi");

    let def = f.engine.update_project(project_input("duo", "", &["rep", "coding", "bao-cao"])).await.unwrap();
    assert_eq!(def.default_team(), "rep", "đổi thứ tự là đổi team mặc định");
    let def = f.engine.update_project(project_input("duo", "", &["rep", "coding"])).await.unwrap();
    assert_eq!(def.teams, vec!["rep", "coding"], "gỡ team không có lượt chạy thì được");
    assert!(f.engine.update_project(project_input("duo", "", &["rep", "khong-co"])).await.is_err());
    assert!(f.engine.update_project(project_input("duo", "", &[])).await.is_err());
}

/// Tạo repo mới và clone repo từ ổ đĩa: tên thư mục kiểm chặt, trả về đường dẫn tuyệt đối.
#[tokio::test]
async fn create_and_clone_repo_wrappers() {
    let f = fixture("repos").await;
    let parent = f.root.join("repos");
    std::fs::create_dir_all(&parent).unwrap();
    let parent_text = parent.to_string_lossy().to_string();

    let created = f.engine.create_repo(&parent_text, "repo-moi").await.unwrap();
    assert!(Path::new(&created).is_absolute() && Path::new(&created).join(".git").exists(), "{created}");
    assert!(created.ends_with("repo-moi"));
    #[cfg(windows)]
    assert!(!created.contains('/'), "đường dẫn dùng dấu gạch ngược trên Windows: {created}");
    assert_eq!(git(Path::new(&created), &["rev-list", "--count", "main"]).await, "1");

    for bad in ["a:b", "CON", "", "ten.", "x/y"] {
        assert!(f.engine.create_repo(&parent_text, bad).await.is_err(), "phải từ chối tên {bad:?}");
        assert!(f.engine.clone_repo(&created, &parent_text, bad).await.is_err(), "phải từ chối tên {bad:?}");
    }
    let err = f.engine.create_repo(&f.root.join("khong-co").to_string_lossy(), "x").await.unwrap_err();
    assert!(format!("{err:#}").contains("không thấy thư mục"), "{err:#}");
    assert!(f.engine.create_repo(&created, "thu-muc-con").await.is_ok(), "thư mục cha là repo vẫn được tạo thư mục con");
    assert!(f.engine.create_repo(&parent_text, "repo-moi").await.is_err(), "không ghi đè thư mục có nội dung");

    let cloned = f.engine.clone_repo(&created, &parent_text, "ban-sao").await.unwrap();
    assert!(Path::new(&cloned).join(".git").exists() && cloned.ends_with("ban-sao"), "{cloned}");
    assert!(f.engine.clone_repo(&created, &parent_text, "ban-sao").await.is_err(), "đích đã có nội dung");
    assert!(f.engine.clone_repo("-evil", &parent_text, "khac").await.is_err());
    assert!(!parent.join("khac").exists(), "lỗi thì không để lại thư mục");
}

fn root_ref(project: &str, kind: RootKind, task: Option<&str>) -> FileRootRef {
    FileRootRef { project: project.into(), kind, task: task.map(String::from) }
}

async fn set_workspace_status(f: &Fixture, id: &str, status: &str) {
    sqlx::query("UPDATE workspaces SET status = ? WHERE id = ?").bind(status).bind(id).execute(f.engine.pool()).await.unwrap();
}

/// Gốc xem tệp của project code: repo, rồi chỉ các việc còn mở hoặc chờ merge theo thứ tự tạo.
#[tokio::test]
async fn file_roots_of_code_project() {
    let f = fixture("roots-code").await;
    let repo = coding_team(&f, "").await;
    let mut ids = Vec::new();
    for name in ["w-open", "w-ready", "w-merged", "w-discarded", "w-open-2"] {
        ids.push(f.engine.create_workspace("coding", name, None, None, None).await.unwrap().0.id);
    }
    set_workspace_status(&f, &ids[1], "ready").await;
    set_workspace_status(&f, &ids[2], "merged").await;
    set_workspace_status(&f, &ids[3], "discarded").await;

    let roots = f.engine.list_file_roots("coding").await.unwrap();
    let summary: Vec<(RootKind, Option<&str>, &str)> = roots.iter().map(|r| (r.kind, r.task.as_deref(), r.label.as_str())).collect();
    assert_eq!(
        summary,
        vec![
            (RootKind::Repo, None, "Repo · repo"),
            (RootKind::Task, Some(ids[0].as_str()), "Việc · w-open (coding)"),
            (RootKind::Task, Some(ids[1].as_str()), "Việc · w-ready (coding)"),
            (RootKind::Task, Some(ids[4].as_str()), "Việc · w-open-2 (coding)"),
        ]
    );
    let r = &roots[0];
    assert!(r.has_base && r.exists && r.name == "repo");
    assert_eq!(PathBuf::from(&r.path), std::path::absolute(&repo).unwrap());
    assert_eq!(r.parent, std::path::absolute(&repo).unwrap().parent().unwrap().to_string_lossy().replace('\\', "/"));
    assert!(roots[1..].iter().all(|t| t.has_base && t.exists && t.name.starts_with("w-")));

    // Chỉ việc còn mở mới xem được; việc đã merge/huỷ thì từ chối.
    let task = |id: &str| root_ref("coding", RootKind::Task, Some(id));
    assert!(f.engine.list_dir(&task(&ids[0]), "").await.is_ok());
    for closed in [&ids[2], &ids[3]] {
        let err = f.engine.list_dir(&task(closed), "").await.unwrap_err().to_string();
        assert!(err.contains("Việc không còn mở"), "{err}");
        assert!(f.engine.tree_status(&task(closed)).await.is_err());
        assert!(f.engine.read_file(&task(closed), "a.txt").await.is_err());
    }
    assert!(f.engine.list_dir(&root_ref("coding", RootKind::Task, None), "").await.is_err(), "thiếu mã việc");
    assert!(f.engine.list_dir(&task("khong-co"), "").await.is_err());
    assert!(f.engine.list_file_roots("khong-co").await.is_err());
    assert!(f.engine.list_dir(&root_ref("coding", RootKind::Report, None), "").await.is_err(), "project không có team báo cáo");

    // Sửa trong việc: trạng thái so với base_commit, đọc tệp, bản vá; repo chính không đổi.
    let ws_path = PathBuf::from(&roots[1].path);
    std::fs::write(ws_path.join("a.txt"), "một\nhai\n").unwrap();
    std::fs::write(ws_path.join("moi.txt"), "x\n").unwrap();
    let st = f.engine.tree_status(&task(&ids[0])).await.unwrap();
    assert!(st.git_error.is_none(), "{:?}", st.git_error);
    let by: Vec<(&str, &str)> = st.changes.iter().map(|c| (c.path.as_str(), c.status)).collect();
    assert_eq!(by, vec![("a.txt", "modified"), ("moi.txt", "added")]);
    let diff = f.engine.file_diff(&task(&ids[0]), "a.txt").await.unwrap();
    assert!(diff.patch.contains("+hai"));
    assert_eq!(f.engine.read_file(&task(&ids[0]), "moi.txt").await.unwrap().text.as_deref(), Some("x\n"));
    assert!(f.engine.read_file(&task(&ids[0]), ".git").await.is_err());
    assert!(f.engine.read_file(&task(&ids[0]), "../repo/a.txt").await.is_err());
    let listing = f.engine.list_dir(&root_ref("coding", RootKind::Repo, None), "").await.unwrap();
    assert!(listing.entries.iter().all(|e| e.name != ".git"));
    assert!(listing.entries.iter().any(|e| e.name == ".gitignore"));
    let st = f.engine.tree_status(&root_ref("coding", RootKind::Repo, None)).await.unwrap();
    assert!(st.changes.is_empty() && st.base.as_deref().map(str::len) == Some(40), "{st:?}");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "", "repo chính không bị đụng");

    // file_status: cùng kết quả với mục tương ứng của tree_status.
    let fs_a = f.engine.file_status(&task(&ids[0]), "a.txt").await.unwrap();
    let fs_new = f.engine.file_status(&task(&ids[0]), "moi.txt").await.unwrap();
    let st = f.engine.tree_status(&task(&ids[0])).await.unwrap();
    for (got, want) in [(fs_a, &st.changes[0]), (fs_new, &st.changes[1])] {
        let c = got.change.clone().unwrap_or_else(|| panic!("{got:?} vs {want:?}"));
        assert_eq!((c.path.as_str(), c.status, c.added, c.removed, c.dir), (want.path.as_str(), want.status, want.added, want.removed, false));
        assert!(!got.ignored && got.git_error.is_none());
    }
    let clean = f.engine.file_status(&root_ref("coding", RootKind::Repo, None), "a.txt").await.unwrap();
    assert!(clean.change.is_none() && !clean.ignored && clean.git_error.is_none());
    assert!(f.engine.file_status(&task(&ids[0]), ".git/config").await.is_err());
    assert!(f.engine.file_status(&task(&ids[2]), "a.txt").await.is_err(), "việc đã đóng");
}

/// Project chỉ có team báo cáo: chỉ có gốc báo cáo, không có mốc so sánh.
#[tokio::test]
async fn file_roots_of_report_only_project() {
    let f = fixture("roots-report").await;
    let roots = f.engine.list_file_roots("t").await.unwrap();
    assert_eq!(roots.len(), 1);
    let r = &roots[0];
    assert_eq!((r.kind, r.task.as_deref(), r.label.as_str()), (RootKind::Report, None, "Báo cáo · work/t"));
    assert!(!r.has_base && !r.exists && r.name == "t", "{r:?}");
    assert!(r.path.ends_with(&format!("work{}t", std::path::MAIN_SEPARATOR)), "{}", r.path);

    let report = root_ref("t", RootKind::Report, None);
    // Chưa có thư mục: không liệt kê được, nhưng trạng thái cây rỗng không lỗi git.
    assert!(f.engine.list_dir(&report, "").await.is_err());
    let st = f.engine.tree_status(&report).await.unwrap();
    assert!((st.base.is_none(), st.changes.len(), st.ignored.len(), st.git_error.is_none()) == (true, 0, 0, true));
    assert!(f.engine.file_diff(&report, "x.md").await.unwrap_err().to_string().contains("không có mốc so sánh"));
    let fs = f.engine.file_status(&report, "x.md").await.unwrap();
    assert!(fs.change.is_none() && !fs.ignored && fs.git_error.is_none());
    assert!(f.engine.file_status(&report, "../x").await.is_err());
    assert!(f.engine.list_dir(&root_ref("t", RootKind::Repo, None), "").await.is_err(), "project không có repo");

    std::fs::create_dir_all(f.engine.report_dir("t").join("sub")).unwrap();
    std::fs::write(f.engine.report_dir("t").join("sub/bao-cao.md"), "# xin chào\n").unwrap();
    assert!(f.engine.list_file_roots("t").await.unwrap()[0].exists);
    let l = f.engine.list_dir(&report, "").await.unwrap();
    assert_eq!(l.entries.iter().map(|e| (e.name.as_str(), e.kind)).collect::<Vec<_>>(), vec![("sub", "dir")]);
    assert_eq!(f.engine.read_file(&report, "sub/bao-cao.md").await.unwrap().text.as_deref(), Some("# xin chào\n"));
    assert!(f.engine.stat_file(&report, "sub/bao-cao.md").await.unwrap().exists);
    assert!(!f.engine.stat_file(&report, "sub/khong-co.md").await.unwrap().exists);
    assert!(f.engine.stat_file(&report, "..").await.is_err());
}

/// Project có repo và team báo cáo: repo trước, báo cáo sau; việc của project khác không xem được.
#[tokio::test]
async fn file_roots_of_repo_plus_report_project() {
    let f = fixture("roots-duo").await;
    duo_project(&f).await;
    let roots = f.engine.list_file_roots("duo").await.unwrap();
    let kinds: Vec<(RootKind, &str)> = roots.iter().map(|r| (r.kind, r.label.as_str())).collect();
    assert_eq!(kinds, vec![(RootKind::Repo, "Repo · repo"), (RootKind::Report, "Báo cáo · work/duo")]);
    assert!(roots[0].has_base && !roots[1].has_base);

    // Việc của project `duo` không xem được qua project `t`, và ngược lại.
    let (ws, _) = f.engine.create_workspace("duo", "viec-duo", None, None, None).await.unwrap();
    let foreign = root_ref("t", RootKind::Task, Some(&ws.id));
    assert!(f.engine.list_dir(&foreign, "").await.unwrap_err().to_string().contains("Việc không còn mở"));
    assert!(f.engine.read_file(&foreign, "a.txt").await.is_err());
    assert!(f.engine.reveal_file(&foreign, "a.txt").await.is_err());
    let roots = f.engine.list_file_roots("duo").await.unwrap();
    assert_eq!(roots.len(), 3);
    assert_eq!((roots[1].kind, roots[1].label.as_str()), (RootKind::Task, "Việc · viec-duo (coding)"));
    assert!(f.engine.list_file_roots("t").await.unwrap().iter().all(|r| r.kind != RootKind::Task));
}

// ---------------------------------------------------------------------------------------------
// Vai và team do người dùng tạo, sửa trong app (danh mục chồng lên bản dựng sẵn).

fn ai(name: &str, tools: &[&str]) -> AgentInput {
    AgentInput {
        name: name.into(),
        description: format!("vai {name}"),
        model: "claude-sonnet-5-5".into(),
        effort: Some("medium".into()),
        tools: tools.iter().map(|t| t.to_string()).collect(),
        max_turns: Some(10),
        prompt: "Bạn là vai thử.".into(),
    }
}

fn ti(slug: &str, kind: &str, lead: &str, members: &[&str]) -> TeamInput {
    TeamInput {
        slug: slug.into(),
        name: format!("Team {slug}"),
        lead: lead.into(),
        members: members.iter().map(|m| m.to_string()).collect(),
        kind: kind.into(),
        max_review_rounds: 3,
    }
}

fn err_text<T>(r: Result<T>) -> String {
    format!("{:#}", r.err().expect("lẽ ra phải lỗi"))
}

async fn catalog_fixture(tag: &str) -> Fixture {
    let f = fixture(tag).await;
    let agents = f.root.join("agents");
    write_agent(&agents, "lead", "Read, Grep, studio.list_team, studio.assign_task");
    write_agent(&agents, "coder", "Read, Write, Edit, Bash");
    write_agent(&agents, "tester", "Read, Bash");
    write_agent(&agents, "reviewer", "Read, Grep");
    write_agent(&agents, "slow", "Read");
    write_agent(&agents, "waiter", "Read");
    f
}

#[tokio::test]
async fn catalog_overlay_sources_and_used_by() {
    let f = catalog_fixture("cat-overlay").await;
    let e = &f.engine;
    let agent = |name: &str| e.agent_views().unwrap().into_iter().find(|a| a.agent.name == name).unwrap();
    assert_eq!((agent("echo").source, agent("echo").used_by), (Source::Builtin, vec!["t".to_string()]));
    assert!(agent("lead").used_by.is_empty());
    let names: Vec<String> = e.agent_views().unwrap().into_iter().map(|a| a.agent.name).collect();
    assert!(names.windows(2).all(|w| w[0] < w[1]), "sắp theo tên: {names:?}");

    // Sửa vai dựng sẵn: bản của người dùng đè lên, nguồn `modified`, file gốc không đổi.
    let before = std::fs::read_to_string(f.root.join("agents/echo.md")).unwrap();
    let mut edit = ai("echo", &["Read", "Grep"]);
    edit.description = "echo đã sửa".into();
    let saved = e.save_agent(edit, false).await.unwrap();
    assert_eq!((saved.item.source, saved.item.agent.description.as_str()), (Source::Modified, "echo đã sửa"));
    assert_eq!(saved.item.used_by, vec!["t"]);
    assert_eq!(std::fs::read_to_string(f.root.join("agents/echo.md")).unwrap(), before);
    assert_eq!(e.agents().unwrap().iter().find(|a| a.name == "echo").unwrap().description, "echo đã sửa");

    // Tạo vai mới: `custom`, runtime mặc định claude-sdk.
    let made = e.save_agent(ai("vai-moi", &["Read"]), true).await.unwrap();
    assert_eq!((made.item.source, made.item.agent.runtime), (Source::Custom, RuntimeKind::ClaudeSdk));
    assert!(made.warnings.is_empty());
    assert!(f.root.join("user-agents/vai-moi.md").is_file());

    // Team: cùng cách; used_by là các project gắn team.
    let team = |slug: &str| e.team_views().unwrap().into_iter().find(|t| t.team.slug == slug).unwrap();
    assert_eq!((team("t").source, team("t").used_by), (Source::Builtin, vec!["t".to_string()]));
    let mut edit = ti("t", "report", "boss", &["echo"]);
    edit.name = "T đã sửa".into();
    let saved = e.save_team(edit, false).await.unwrap();
    assert_eq!((saved.item.source, saved.item.team.name.as_str()), (Source::Modified, "T đã sửa"));
    assert_eq!(saved.item.used_by, vec!["t"]);
    let made = e.save_team(ti("moi", "report", "boss", &["vai-moi"]), true).await.unwrap();
    assert_eq!((made.item.source, made.item.used_by.len()), (Source::Custom, 0));
    assert_eq!(agent("vai-moi").used_by, vec!["moi"]);
    // Các lần ghi đi qua file tạm: không để sót.
    let leftovers: Vec<_> = std::fs::read_dir(f.root.join("user-teams")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(leftovers.len(), 2, "{leftovers:?}");
}

#[tokio::test]
async fn save_agent_round_trips_tricky_text_and_keeps_runtime() {
    let f = catalog_fixture("cat-tricky").await;
    std::fs::write(
        f.root.join("agents/ra.md"),
        "---\nname: ra\ndescription: gốc\nmodel: claude-haiku-5-5\nruntime: managed-agents\ntools: [Read]\n---\nx",
    )
    .unwrap();
    let mut input = ai("ra", &["Read", "studio.list_team"]);
    input.description = "Có \"nháy\" và 'nháy', dấu: hai chấm # và --- gạch".into();
    input.prompt = "Dòng một.\n\n---\nsau dòng gạch\n---\n\nCó \"nháy\", dấu: hai chấm, `code`.\n\t- thụt lề".into();
    input.max_turns = None;
    input.effort = None;
    let saved = f.engine.save_agent(input.clone(), false).await.unwrap();
    let def = f.engine.agents().unwrap().into_iter().find(|a| a.name == "ra").unwrap();
    assert_eq!((def.description.as_str(), def.prompt.as_str()), (input.description.as_str(), input.prompt.as_str()));
    assert_eq!((def.runtime, def.effort.clone(), def.max_turns), (RuntimeKind::ManagedAgents, None, None), "giữ runtime của vai có sẵn");
    assert_eq!(saved.item.agent.prompt, input.prompt);

    // Tạo mới với chữ có dấu tiếng Việt và khoảng trắng đầu/cuối thì được cắt gọn.
    let mut input = ai("tieng-viet", &["Read"]);
    input.description = "  Phân tích mã nguồn  ".into();
    input.prompt = "\n  Bạn là chuyên gia.  \n".into();
    let saved = f.engine.save_agent(input, true).await.unwrap();
    assert_eq!((saved.item.agent.description.as_str(), saved.item.agent.prompt.as_str()), ("Phân tích mã nguồn", "Bạn là chuyên gia."));
}

#[tokio::test]
async fn save_agent_validation() {
    let f = catalog_fixture("cat-validate").await;
    let e = &f.engine;
    let bad = |name: &str| ai(name, &["Read"]);
    for name in ["", "Coder", "1abc", "-a", "a_b", "a b", "../x", &"a".repeat(41), "nul"] {
        let msg = err_text(e.save_agent(bad(name), true).await);
        assert!(msg.contains("tên vai"), "{name:?}: {msg}");
    }
    // Tên không đổi được: tạo trùng (dựng sẵn hoặc tự tạo) và sửa vai không có đều lỗi.
    assert!(err_text(e.save_agent(bad("echo"), true).await).contains("đã có vai 'echo'"));
    e.save_agent(bad("mot"), true).await.unwrap();
    assert!(err_text(e.save_agent(bad("mot"), true).await).contains("đã có vai 'mot'"));
    assert!(err_text(e.save_agent(bad("khong-co"), false).await).contains("không có vai 'khong-co'"));

    let mut cases: Vec<(&str, AgentInput)> = Vec::new();
    let mut c = bad("x1");
    c.description = " ".into();
    cases.push(("mô tả không được rỗng", c));
    let mut c = bad("x1");
    c.description = "hai\ndòng".into();
    cases.push(("một dòng", c));
    let mut c = bad("x1");
    c.description = "a".repeat(301);
    cases.push(("tối đa 300", c));
    for model in ["", "gpt-5", "claude-Opus", "claude opus", "claude-", "claude--x", "claude-.5"] {
        let mut c = bad("x1");
        c.model = model.into();
        cases.push(("model phải bắt đầu bằng 'claude-'", c));
    }
    let mut c = bad("x1");
    c.effort = Some("cao".into());
    cases.push(("effort chỉ nhận", c));
    for n in [0, 201] {
        let mut c = bad("x1");
        c.max_turns = Some(n);
        cases.push(("từ 1 đến 200", c));
    }
    let mut c = bad("x1");
    c.prompt = "  \n".into();
    cases.push(("prompt của vai không được rỗng", c));
    cases.push(("tool 'Foo' không hợp lệ", ai("x1", &["Read", "Foo"])));
    cases.push(("tool studio 'studio.nope' không có", ai("x1", &["studio.nope"])));
    cases.push(("tool studio 'studio.propose_plan' không có", ai("x1", &["studio.propose_plan"])));
    cases.push(("tool bị trùng: 'Read'", ai("x1", &["Read", "Read"])));
    for (expect, input) in cases {
        let msg = err_text(e.save_agent(input, true).await);
        assert!(msg.contains(expect), "mong '{expect}', được: {msg}");
    }
    assert!(!f.root.join("user-agents/x1.md").exists(), "lỗi thì không ghi file");
    // Mọi tool hợp lệ đều qua, kể cả tool studio.
    let all = ["Read", "Write", "Edit", "Glob", "Grep", "Bash", "WebSearch", "WebFetch", "studio.list_team", "studio.create_workspace",
        "studio.list_workspaces", "studio.workspace_diff", "studio.request_merge", "studio.assign_task", "studio.wait_task",
        "studio.send_message", "studio.read_messages"];
    e.save_agent(ai("day-du", &all), true).await.unwrap();
}

#[tokio::test]
async fn team_rules_warnings_and_agent_edit_guard() {
    let f = catalog_fixture("cat-rules").await;
    let e = &f.engine;
    // Lead không được viết code; team code cần vai viết code.
    e.save_agent(ai("lead-sai", &["Read", "Write"]), true).await.unwrap();
    let msg = err_text(e.save_team(ti("c1", "code", "lead-sai", &["coder"]), true).await);
    assert!(msg.contains("team 'c1'") && msg.contains("lead không viết code"), "{msg}");
    let msg = err_text(e.save_team(ti("c1", "code", "lead", &["tester", "reviewer"]), true).await);
    assert!(msg.contains("cần ít nhất một vai viết code"), "{msg}");
    // Team báo cáo: lead được viết file, không cần vai viết code.
    e.save_team(ti("r1", "report", "lead-sai", &["reviewer"]), true).await.unwrap();

    // Các lỗi của form.
    for slug in ["C2", "a b", ""] {
        let msg = err_text(e.save_team(ti(slug, "code", "lead", &["coder"]), true).await);
        assert!(msg.contains("mã team"), "{slug:?}: {msg}");
    }
    assert!(err_text(e.save_team(ti("khong-co", "code", "lead", &["coder"]), false).await).contains("không có team 'khong-co'"));
    let mut cases: Vec<(&str, TeamInput)> = vec![
        ("loại team", ti("c2", "khac", "lead", &["coder"])),
        ("không có trong danh sách vai", ti("c2", "code", "ma", &["coder"])),
        ("không có trong danh sách vai", ti("c2", "code", "lead", &["ma"])),
        ("không được trùng lead", ti("c2", "code", "lead", &["coder", "lead"])),
        ("thành viên bị trùng", ti("c2", "code", "lead", &["coder", "coder"])),
    ];
    let mut c = ti("c2", "code", "lead", &["coder"]);
    c.name = " ".into();
    cases.push(("tên team", c));
    for rounds in [0, 11] {
        let mut c = ti("c2", "code", "lead", &["coder"]);
        c.max_review_rounds = rounds;
        cases.push(("từ 1 đến 10", c));
    }
    for (expect, input) in cases {
        let msg = err_text(e.save_team(input, true).await);
        assert!(msg.contains(expect), "mong '{expect}', được: {msg}");
    }

    // Cảnh báo thành phần team code.
    let w = e.save_team(ti("c3", "code", "lead", &["coder"]), true).await.unwrap().warnings;
    assert_eq!(w, vec!["Team chưa có vai chỉ đọc để review.", "Team chưa có vai kiểm thử riêng; vai viết code sẽ tự chạy test."]);
    let w = e.save_team(ti("c4", "code", "lead", &["coder", "tester", "reviewer"]), true).await.unwrap().warnings;
    assert!(w.is_empty(), "{w:?}");
    assert!(err_text(e.save_team(ti("c4", "code", "lead", &["coder"]), true).await).contains("đã có team 'c4'"));

    // Sửa vai: bỏ quyền viết của vai viết code duy nhất làm hỏng team c3 và c4 → chặn, nêu tên team.
    let msg = err_text(e.save_agent(ai("coder", &["Read", "Bash"]), false).await);
    assert!(msg.contains("team 'c3'") && msg.contains("cần ít nhất một vai viết code"), "{msg}");
    assert!(!f.root.join("user-agents/coder.md").exists());
    // Cho lead thêm Bash cũng bị chặn.
    let msg = err_text(e.save_agent(ai("lead", &["Read", "Bash"]), false).await);
    assert!(msg.contains("lead không viết code") && msg.contains("team 'c"), "{msg}");
    // Sửa vai tester thành chỉ đọc: team c4 mất vai kiểm thử → chỉ cảnh báo, không chặn.
    let saved = e.save_agent(ai("tester", &["Read"]), false).await.unwrap();
    assert_eq!(saved.warnings, vec!["Team chưa có vai kiểm thử riêng; vai viết code sẽ tự chạy test. (team 'c4')"]);
    // Lưu lại đúng như cũ không tạo cảnh báo mới (cảnh báo đã có từ trước).
    assert!(e.save_agent(ai("tester", &["Read"]), false).await.unwrap().warnings.is_empty());

    // Gỡ thành viên khi team còn việc đang mở → cảnh báo.
    sqlx::query(
        "INSERT INTO workspaces (id, team, team_template, name, branch, path, base_branch, base_commit, status) \
         VALUES ('w1', 'p', 'c4', 'viec', 'studio/viec', 'x', 'main', 'abc', 'open')",
    )
    .execute(e.pool())
    .await
    .unwrap();
    let w = e.save_team(ti("c4", "code", "lead", &["coder", "reviewer"]), false).await.unwrap().warnings;
    assert_eq!(
        w,
        vec!["Team chưa có vai kiểm thử riêng; vai viết code sẽ tự chạy test.", "Việc đang mở của team này có thể cần vai đã gỡ: tester."]
    );
    // Việc đã merge thì không còn cảnh báo.
    sqlx::query("UPDATE workspaces SET status = 'merged' WHERE id = 'w1'").execute(e.pool()).await.unwrap();
    let w = e.save_team(ti("c4", "code", "lead", &["coder"]), false).await.unwrap().warnings;
    assert!(w.iter().all(|m| !m.contains("Việc đang mở")), "{w:?}");
}

#[tokio::test]
async fn team_save_rechecks_projects() {
    let f = catalog_fixture("cat-project").await;
    let e = &f.engine;
    // Project `t` không có repo, gắn team báo cáo `t`: đổi sang team code phải bị chặn.
    let msg = err_text(e.save_team(ti("t", "code", "lead", &["coder"]), false).await);
    assert!(msg.contains("project 't'") && msg.contains("cần project có repo"), "{msg}");
    assert!(!f.root.join("user-teams/t.toml").exists());
    // Đổi nội dung nhưng vẫn là team báo cáo thì được.
    e.save_team(ti("t", "report", "boss", &["echo"]), false).await.unwrap();
}

#[tokio::test]
async fn delete_and_reset_rules() {
    let f = catalog_fixture("cat-delete").await;
    let e = &f.engine;
    // Builtin không xoá được; vai đã sửa phải khôi phục chứ không xoá.
    assert!(err_text(e.delete_agent("echo").await).contains("dựng sẵn, không xoá được"));
    e.save_agent(ai("echo", &["Read", "Grep"]), false).await.unwrap();
    assert!(err_text(e.delete_agent("echo").await).contains("khôi phục bản gốc"));
    assert!(err_text(e.reset_agent("boss").await).contains("chưa sửa"));
    assert!(err_text(e.delete_agent("khong-co").await).contains("không có vai"));

    // Khôi phục: bản dựng sẵn trở lại, file của người dùng biến mất.
    assert_eq!(e.agents().unwrap().iter().find(|a| a.name == "echo").unwrap().tools, vec!["Read", "Grep"]);
    let back = e.reset_agent("echo").await.unwrap();
    assert_eq!((back.source, back.agent.tools.clone(), back.agent.description.as_str()), (Source::Builtin, vec!["Read".to_string()], "vai echo"));
    assert!(!f.root.join("user-agents/echo.md").exists());

    // Vai đang được team dùng thì không xoá được; hết dùng thì xoá được.
    e.save_agent(ai("tam", &["Read"]), true).await.unwrap();
    e.save_team(ti("nhom", "report", "boss", &["tam"]), true).await.unwrap();
    let msg = err_text(e.delete_agent("tam").await);
    assert!(msg.contains("đang được dùng trong team: nhom"), "{msg}");
    // Team đang gắn vào project thì không xoá được.
    write_project(&f.root, "du-an", "teams = [\"nhom\"]\n");
    let msg = err_text(e.delete_team("nhom").await);
    assert!(msg.contains("gắn vào project: du-an"), "{msg}");
    assert_eq!(e.team_views().unwrap().into_iter().find(|t| t.team.slug == "nhom").unwrap().used_by, vec!["du-an"]);
    std::fs::remove_file(f.root.join("projects/du-an.toml")).unwrap();
    e.delete_team("nhom").await.unwrap();
    e.delete_agent("tam").await.unwrap();
    assert!(e.agents().unwrap().iter().all(|a| a.name != "tam"));
    assert!(e.team_templates().unwrap().iter().all(|t| t.slug != "nhom"));
    assert!(err_text(e.delete_team("t").await).contains("dựng sẵn, không xoá được"));
    e.save_team(ti("t", "report", "boss", &["echo"]), false).await.unwrap();
    assert!(err_text(e.delete_team("t").await).contains("khôi phục bản gốc"));
    assert!(err_text(e.reset_team("khong-co").await).contains("không có team"));
    let back = e.reset_team("t").await.unwrap();
    assert_eq!((back.source, back.team.members.len()), (Source::Builtin, 6));
}

#[tokio::test]
async fn reset_refuses_when_original_would_break_something() {
    let f = catalog_fixture("cat-reset-break").await;
    let e = &f.engine;
    // Bản dựng sẵn của `chief` có Write (nên làm lead team code sẽ sai); người dùng đã sửa thành chỉ đọc.
    write_agent(&f.root.join("agents"), "chief", "Read, Write");
    e.save_agent(ai("chief", &["Read"]), false).await.unwrap();
    e.save_team(ti("kip", "code", "chief", &["coder"]), true).await.unwrap();
    let msg = err_text(e.reset_agent("chief").await);
    assert!(msg.contains("không khôi phục được") && msg.contains("team 'kip'"), "{msg}");
    assert!(f.root.join("user-agents/chief.md").exists(), "từ chối thì giữ nguyên bản của người dùng");

    // Team dựng sẵn là code, gắn vào project không repo; người dùng đã đổi sang báo cáo → khôi phục bị từ chối.
    write_template(&f.root, "bt", "lead", &["coder"], "code");
    write_project(&f.root, "khong-repo", "teams = [\"bt\"]\n");
    e.save_team(ti("bt", "report", "lead", &["coder"]), false).await.unwrap();
    let msg = err_text(e.reset_team("bt").await);
    assert!(msg.contains("không khôi phục được") && msg.contains("project 'khong-repo'"), "{msg}");
    assert!(f.root.join("user-teams/bt.toml").exists());
}

#[tokio::test]
async fn lead_gets_member_roster_in_context() {
    let f = catalog_fixture("cat-roster").await;
    let agents = f.engine.agents().unwrap();
    let project = ProjectDef::parse("p", "name = \"P\"\nteams = [\"c\"]", Path::new(".")).unwrap();
    let team = TeamTemplate::parse("c", "name = \"C\"\nlead = \"lead\"\nmembers = [\"coder\", \"tester\", \"reviewer\", \"ma\"]\nkind = \"report\"").unwrap();
    let cwd = Path::new("work");
    let lead = workspaces::context_block(&project, &team, "lead", cwd, None, &agents, &[]);
    for line in [
        "- Thành viên: coder — vai coder (viết code)",
        "- Thành viên: tester — vai tester (chạy lệnh, không sửa file)",
        "- Thành viên: reviewer — vai reviewer (chỉ đọc)",
        "- Chỉ giao việc cho các thành viên trên; tên vai lấy đúng như danh sách.",
    ] {
        assert!(lead.contains(line), "thiếu {line:?}:\n{lead}");
    }
    assert!(!lead.contains("Thành viên: ma"), "vai không có định nghĩa thì bỏ qua:\n{lead}");
    let member = workspaces::context_block(&project, &team, "coder", cwd, None, &agents, &[]);
    assert!(!member.contains("Thành viên:") && !member.contains("Chỉ giao việc"), "{member}");
    // Team không có thành viên: không có dòng dặn giao việc.
    let solo = TeamTemplate::parse("c", "name = \"C\"\nlead = \"lead\"\nkind = \"report\"").unwrap();
    assert!(!workspaces::context_block(&project, &solo, "lead", cwd, None, &agents, &[]).contains("Chỉ giao việc"));
}

/// Vai và team tự tạo dùng được như bản dựng sẵn: chạy, và `list_team` thấy đúng thành viên.
#[tokio::test]
async fn custom_agent_and_team_work_in_runs_and_list_team() {
    let f = catalog_fixture("cat-run").await;
    let e = &f.engine;
    e.save_agent(ai("khach", &["Read"]), true).await.unwrap();
    e.save_team(ti("moi", "report", "boss", &["khach"]), true).await.unwrap();
    write_project(&f.root, "moi", "teams = [\"moi\"]\n");

    let done = run_in_team(&f, "moi", "khach", "chào").await;
    assert_eq!((done.status.as_str(), done.result.as_deref()), ("done", Some("xong: chào")), "{:?}", done.error);
    // `echo` không thuộc team tự tạo.
    let err = e
        .start_run(StartRun { agent: "echo".into(), prompt: "x".into(), team: Some("moi".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("không thuộc team"), "{err:#}");

    let caller = Caller {
        run_id: "r".into(),
        team: "moi".into(),
        team_template: "moi".into(),
        agent: "boss".into(),
        depth: 0,
        allowed: vec!["list_team".into()],
    };
    let list = tools::call(e, &caller, "list_team", &json!({})).await.unwrap();
    let list: Value = serde_json::from_str(&list).unwrap();
    assert_eq!(list.as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["khach"]);

    // Sửa vai: lượt chạy kế tiếp thấy bản mới (file đọc lại mỗi lượt).
    e.save_agent(ai("khach", &["Read", "Grep"]), false).await.unwrap();
    let again = run_in_team(&f, "moi", "khach", "lại").await;
    assert_eq!(again.result.as_deref(), Some("xong: lại"));
}


async fn insert_workspace(e: &Engine, id: &str, team_template: &str, name: &str, status: &str) {
    sqlx::query(
        "INSERT INTO workspaces (id, team, team_template, name, branch, path, base_branch, base_commit, status) \
         VALUES (?, 'p', ?, ?, ?, 'x', 'main', 'abc', ?)",
    )
    .bind(id)
    .bind(team_template)
    .bind(name)
    .bind(format!("studio/{name}"))
    .bind(status)
    .execute(e.pool())
    .await
    .unwrap();
}

/// Team còn việc open/ready thì không đổi loại, không xoá, không khôi phục sang bản gốc khác loại.
#[tokio::test]
async fn team_with_unfinished_workspaces_is_locked() {
    let f = catalog_fixture("cat-locked").await;
    let e = &f.engine;
    e.save_team(ti("nhom", "code", "lead", &["coder"]), true).await.unwrap();
    insert_workspace(e, "w1", "nhom", "viec-a", "open").await;
    insert_workspace(e, "w2", "nhom", "viec-b", "ready").await;
    insert_workspace(e, "w3", "nhom", "viec-c", "merged").await;

    // Đổi loại bị chặn; sửa không đổi loại thì được.
    let msg = err_text(e.save_team(ti("nhom", "report", "lead", &["coder"]), false).await);
    assert_eq!(msg, "Team 'nhom' đang có việc chưa merge/huỷ: viec-a, viec-b. Merge hoặc huỷ các việc đó trước khi đổi loại team.");
    assert_eq!(e.team_templates().unwrap().iter().find(|t| t.slug == "nhom").unwrap().kind, TeamKind::Code);
    e.save_team(ti("nhom", "code", "lead", &["coder", "reviewer"]), false).await.unwrap();

    // Xoá bị chặn.
    let msg = err_text(e.delete_team("nhom").await);
    assert!(msg.contains("Team 'nhom' đang có việc chưa merge/huỷ: viec-a, viec-b") && msg.contains("xoá team"), "{msg}");
    assert!(f.root.join("user-teams/nhom.toml").exists());

    // Khôi phục sang bản gốc khác loại bị chặn: `bt` dựng sẵn là team báo cáo, người dùng đổi thành code.
    write_template(&f.root, "bt", "lead", &["coder"], "report");
    e.save_team(ti("bt", "code", "lead", &["coder"]), false).await.unwrap();
    insert_workspace(e, "w4", "bt", "viec-d", "open").await;
    let msg = err_text(e.reset_team("bt").await);
    assert!(msg.contains("Team 'bt' đang có việc chưa merge/huỷ: viec-d"), "{msg}");
    assert!(f.root.join("user-teams/bt.toml").exists());
    // Hết việc mở thì khôi phục được.
    sqlx::query("UPDATE workspaces SET status = 'merged' WHERE id = 'w4'").execute(e.pool()).await.unwrap();
    e.reset_team("bt").await.unwrap();

    // Hết việc mở thì đổi loại và xoá được.
    sqlx::query("UPDATE workspaces SET status = 'discarded' WHERE id IN ('w1', 'w2')").execute(e.pool()).await.unwrap();
    e.save_team(ti("nhom", "report", "lead", &["coder"]), false).await.unwrap();
    e.delete_team("nhom").await.unwrap();
}

/// File project hỏng chặn xoá/khôi phục team: không coi team là "không ai dùng".
#[tokio::test]
async fn broken_project_file_blocks_team_delete_and_reset() {
    let f = catalog_fixture("cat-strict").await;
    let e = &f.engine;
    e.save_team(ti("nhom", "report", "boss", &["echo"]), true).await.unwrap();
    e.save_team(ti("t", "report", "boss", &["echo"]), false).await.unwrap();
    std::fs::write(f.root.join("projects/hong.toml"), "name = [[[").unwrap();
    // Danh sách vẫn hiển thị được (lenient).
    assert!(e.team_views().unwrap().iter().any(|t| t.team.slug == "nhom"));
    let msg = err_text(e.delete_team("nhom").await);
    assert!(msg.contains("Không đọc được projects/hong.toml") && msg.contains("sửa file này trước khi xoá"), "{msg}");
    assert!(f.root.join("user-teams/nhom.toml").exists());
    let msg = err_text(e.save_team(ti("nhom", "report", "boss", &["echo"]), false).await);
    assert!(msg.contains("projects/hong.toml"), "{msg}");
    let msg = err_text(e.reset_team("t").await);
    assert!(msg.contains("projects/hong.toml"), "{msg}");
    std::fs::remove_file(f.root.join("projects/hong.toml")).unwrap();
    e.delete_team("nhom").await.unwrap();
}

#[tokio::test]
async fn reset_custom_has_distinct_message_and_capability_and_tools() {
    let f = catalog_fixture("cat-custom-reset").await;
    let e = &f.engine;
    e.save_agent(ai("vai-moi", &["Read"]), true).await.unwrap();
    e.save_team(ti("nhom", "report", "boss", &["vai-moi"]), true).await.unwrap();
    let msg = err_text(e.reset_agent("vai-moi").await);
    assert_eq!(msg, "Vai 'vai-moi' do bạn tạo, không có bản mặc định để khôi phục; dùng Xoá.");
    let msg = err_text(e.reset_team("nhom").await);
    assert_eq!(msg, "Team 'nhom' do bạn tạo, không có bản mặc định để khôi phục; dùng Xoá.");
    assert!(err_text(e.reset_agent("echo").await).contains("chưa sửa"));

    // Khả năng: AgentView và list_team dùng cùng nhãn.
    let cap = |n: &str| e.agent_views().unwrap().into_iter().find(|a| a.agent.name == n).unwrap().capability;
    assert_eq!((cap("coder").as_str(), cap("tester").as_str(), cap("reviewer").as_str()), ("viết code", "chạy lệnh, không sửa file", "chỉ đọc"));
    e.save_team(ti("kip", "code", "lead", &["coder", "tester", "reviewer"]), true).await.unwrap();
    let caller = Caller { run_id: "r".into(), team: "p".into(), team_template: "kip".into(), agent: "lead".into(), depth: 0, allowed: vec!["list_team".into()] };
    let list: Value = serde_json::from_str(&tools::call(e, &caller, "list_team", &json!({})).await.unwrap()).unwrap();
    let caps: Vec<(&str, &str)> = list.as_array().unwrap().iter().map(|m| (m["name"].as_str().unwrap(), m["capability"].as_str().unwrap())).collect();
    assert_eq!(caps, vec![("coder", "viết code"), ("reviewer", "chỉ đọc"), ("tester", "chạy lệnh, không sửa file")]);

    // Danh sách tool gán được: có sẵn trước, studio sau, không có propose_plan; mọi mục đều qua kiểm tool khi lưu.
    let tools_list = e.assignable_tools();
    assert_eq!(tools_list[..8], ["Read", "Write", "Edit", "Glob", "Grep", "Bash", "WebSearch", "WebFetch"]);
    assert!(tools_list[8..].iter().all(|t| t.starts_with("studio.")) && tools_list.contains(&"studio.list_team".to_string()));
    assert!(!tools_list.contains(&"studio.propose_plan".to_string()));
    e.save_agent(ai("du", &tools_list.iter().map(String::as_str).collect::<Vec<_>>()), true).await.unwrap();
}

mod approve_merge;
mod commit_identity;
mod cost;
mod guidance;
mod lifecycle;
mod mcp;
mod test_runs;
