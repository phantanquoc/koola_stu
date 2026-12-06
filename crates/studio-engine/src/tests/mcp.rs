//! Test MCP server ngoài: gộp tầng, `mcp_off`, lọc theo vai, bỏ qua server thiếu biến/bí mật, bí mật không lọt vào DB,
//! nhập từ Claude Code CLI và `.mcp.json`, CRUD với bí mật, chú thích TOML, gợi ý trong bối cảnh. Không đụng keyring hay home thật.

use std::collections::HashMap;

use async_trait::async_trait;
use studio_core::{ExternalMcp, McpSource};
use studio_runtime::{AgentRuntime, CancelSignal};
use tokio::sync::mpsc;

use super::*;

const SECRET: &str = "e2e-secret-123";

/// Runtime giả: ghi lại `RunRequest` nhận được rồi báo xong.
struct Capture {
    name: &'static str,
    seen: Arc<Mutex<Vec<RunRequest>>>,
}

#[async_trait]
impl AgentRuntime for Capture {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn run_with_cancel(&self, req: RunRequest, events: mpsc::Sender<RunEvent>, _cancel: CancelSignal) -> anyhow::Result<()> {
        self.seen.lock().unwrap().push(req);
        let _ = events.send(RunEvent::Done { result: "xong".into(), num_turns: 1, cost_usd: None, usage: Default::default(), duration_ms: 1 }).await;
        Ok(())
    }
}

struct M {
    f: Fixture,
    store: Arc<MemorySecretStore>,
    seen: Arc<Mutex<Vec<RunRequest>>>,
    env: Arc<Mutex<HashMap<String, String>>>,
    claude: PathBuf,
}

async fn mfix(tag: &str) -> M {
    let f = fixture(tag).await;
    let agents = f.root.join("agents");
    write_agent(&agents, "coder", "Read, Write");
    write_agent(&agents, "reviewer", "Read");
    write_agent(&agents, "tester", "Read, Bash");
    let store = Arc::new(MemorySecretStore::default());
    f.engine.set_secret_store(store.clone());
    let claude = f.root.join("claude.json");
    f.engine.set_claude_config_path(claude.clone());
    let env: Arc<Mutex<HashMap<String, String>>> = Default::default();
    let e = env.clone();
    f.engine.set_env_lookup(Arc::new(move |n| e.lock().unwrap().get(n).cloned()));
    let seen: Arc<Mutex<Vec<RunRequest>>> = Default::default();
    for (kind, name) in [(RuntimeKind::ClaudeSdk, "claude-sdk"), (RuntimeKind::ManagedAgents, "managed-agents")] {
        f.engine.runtimes.write().unwrap().insert(kind, Arc::new(Capture { name, seen: seen.clone() }));
    }
    M { f, store, seen, env, claude }
}

fn inp(v: Value) -> McpServerInput {
    serde_json::from_value(v).unwrap()
}

fn shared() -> McpScope {
    McpScope::Shared
}

fn proj(slug: &str) -> McpScope {
    McpScope::Project(slug.into())
}

/// Chạy một lượt với `agent` trong project `t`; trả về kết quả và `RunRequest` mà runtime nhận.
async fn run_as(m: &M, agent: &str, runtime: Option<RuntimeKind>) -> (RunOutcome, RunRequest) {
    let before = m.seen.lock().unwrap().len();
    let started = m
        .f
        .engine
        .start_run(StartRun { agent: agent.into(), prompt: "làm đi".into(), team: Some("t".into()), team_template: None, runtime, max_budget_usd: None, workspace: None })
        .await
        .unwrap();
    let out = m.f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().expect("lượt chạy không xong");
    let seen = m.seen.lock().unwrap();
    assert_eq!(seen.len(), before + 1, "runtime phải nhận đúng một yêu cầu");
    (out, seen.last().unwrap().clone())
}

fn url_of(x: &ExternalMcp) -> &str {
    match x {
        ExternalMcp::Http { url, .. } | ExternalMcp::Sse { url, .. } => url,
        ExternalMcp::Stdio { command, .. } => command,
    }
}

fn names(req: &RunRequest) -> Vec<&str> {
    req.mcp_servers.keys().map(String::as_str).collect()
}

async fn status_events(m: &M, run_id: &str) -> Vec<Vec<studio_core::McpServerState>> {
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT payload FROM run_events WHERE run_id = ? AND type = 'mcp_status' ORDER BY seq").bind(run_id).fetch_all(m.f.engine.pool()).await.unwrap();
    rows.into_iter()
        .map(|(p,)| match serde_json::from_str::<RunEvent>(&p).unwrap() {
            RunEvent::McpStatus { servers } => servers,
            other => panic!("{other:?}"),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn tiers_merge_off_and_role_filter() {
    let m = mfix("mcp-tiers").await;
    let e = &m.f.engine;
    let http = |name: &str, url: &str, ro: bool| inp(json!({"name": name, "type": "http", "url": url, "read_only": ro}));
    e.save_mcp_server(&shared(), http("docs", "https://shared/docs", true)).unwrap();
    e.save_mcp_server(&shared(), inp(json!({"name": "fs", "type": "stdio", "command": "fs-server"}))).unwrap();
    e.save_mcp_server(&shared(), http("over", "https://shared/over", false)).unwrap();
    e.save_mcp_server(&proj("t"), http("over", "https://project/over", false)).unwrap();
    e.save_mcp_server(&proj("t"), http("mine", "https://project/mine", true)).unwrap();
    assert_eq!(e.set_mcp_off("t", &["fs".into()]).unwrap(), vec!["fs"]);

    // Vai viết code: dùng chung trừ fs, project thắng khi trùng tên.
    let (_, req) = run_as(&m, "coder", None).await;
    assert_eq!(names(&req), vec!["docs", "mine", "over"]);
    assert_eq!(url_of(&req.mcp_servers["over"]), "https://project/over");

    // Vai chỉ đọc / chỉ chạy lệnh / lead: chỉ server read_only.
    for agent in ["reviewer", "tester", "boss"] {
        let (_, req) = run_as(&m, agent, None).await;
        assert_eq!(names(&req), vec!["docs", "mine"], "vai {agent}");
    }

    // Danh sách tầng project: có cờ bật/tắt và cờ bị đè.
    let items = e.list_mcp_servers(&proj("t")).unwrap();
    let find = |n: &str, tier: McpTier| items.iter().find(|i| i.def.name == n && i.tier == tier).unwrap_or_else(|| panic!("thiếu {n}"));
    assert!(!find("fs", McpTier::Shared).enabled);
    assert!(find("docs", McpTier::Shared).enabled && !find("docs", McpTier::Shared).overridden);
    assert!(find("over", McpTier::Shared).overridden);
    // Dòng của project cũng báo đang đè server dùng chung cùng tên; dòng không trùng thì không.
    assert!(find("over", McpTier::Project).overridden);
    assert!(!find("mine", McpTier::Project).overridden);
    assert!(e.list_mcp_servers(&shared()).unwrap().iter().all(|i| !i.overridden), "phạm vi dùng chung không có cờ đè");
    assert_eq!(items.iter().filter(|i| i.tier == McpTier::Project).count(), 2);
    assert_eq!(e.list_mcp_servers(&shared()).unwrap().len(), 3);

    // mcp_off chỉ nhận tên server dùng chung đang có.
    let err = err_text(e.set_mcp_off("t", &["khong-co".into()]).map(|_| ()));
    assert!(err.contains("khong-co"), "{err}");
    assert_eq!(e.set_mcp_off("t", &[]).unwrap(), Vec::<String>::new());
    let (_, req) = run_as(&m, "coder", None).await;
    assert!(names(&req).contains(&"fs"));
}

#[tokio::test]
async fn managed_agents_skips_every_server_and_logs_status() {
    let m = mfix("mcp-managed").await;
    let e = &m.f.engine;
    e.save_mcp_server(&shared(), inp(json!({"name": "a", "type": "http", "url": "https://x/a", "read_only": true}))).unwrap();
    e.save_mcp_server(&proj("t"), inp(json!({"name": "b", "type": "http", "url": "https://x/b"}))).unwrap();
    let (out, req) = run_as(&m, "coder", Some(RuntimeKind::ManagedAgents)).await;
    assert!(req.mcp_servers.is_empty());
    let events = status_events(&m, &out.run_id).await;
    assert_eq!(events.len(), 1);
    let states = &events[0];
    assert_eq!(states.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
    assert!(states.iter().all(|s| s.status == "skipped" && s.error.as_deref().unwrap().contains("managed-agents")));
    // Cũng đã đi tới giao diện, trước kết quả cuối.
    let ui = m.f.events.lock().unwrap();
    let pos = |pred: &dyn Fn(&RunEvent) -> bool| ui.iter().position(|e| matches!(e, StudioEvent::Run(u) if pred(&u.event))).unwrap();
    assert!(pos(&|e| matches!(e, RunEvent::McpStatus { .. })) < pos(&|e| matches!(e, RunEvent::Done { .. })));
    // Không có server nào thì không có sự kiện.
    drop(ui);
    let (out2, _) = run_as(&m, "reviewer", Some(RuntimeKind::ManagedAgents)).await;
    assert_eq!(status_events(&m, &out2.run_id).await.len(), 1, "a là read_only nên vẫn được báo bỏ qua");
}

#[tokio::test]
async fn missing_env_secret_and_default_expansion() {
    let m = mfix("mcp-expand").await;
    let e = &m.f.engine;
    e.save_mcp_server(&shared(), inp(json!({"name": "needs-var", "type": "stdio", "command": "srv", "args": ["--k", "${MISSING_VAR}"]}))).unwrap();
    e.save_mcp_server(&shared(), inp(json!({"name": "dflt", "type": "http", "url": "https://h/${HOST:-fallback}/mcp"}))).unwrap();
    e.save_mcp_server(
        &shared(),
        inp(json!({"name": "tok", "type": "http", "url": "https://t/mcp", "headers": [{"key": "Authorization", "edit": {"set": "Bearer ${TOK}"}}]})),
    )
    .unwrap();
    e.save_mcp_server(&shared(), inp(json!({"name": "nosecret", "type": "stdio", "command": "x", "env": [{"key": "API_KEY"}]}))).unwrap();
    m.env.lock().unwrap().insert("TOK".into(), "abc".into());

    let (out, req) = run_as(&m, "coder", None).await;
    assert_eq!(names(&req), vec!["dflt", "tok"]);
    assert_eq!(url_of(&req.mcp_servers["dflt"]), "https://h/fallback/mcp");
    match &req.mcp_servers["tok"] {
        ExternalMcp::Http { headers, .. } => assert_eq!(headers["Authorization"], "Bearer abc"),
        other => panic!("{other:?}"),
    }
    let states = status_events(&m, &out.run_id).await.remove(0);
    let reason = |n: &str| states.iter().find(|s| s.name == n).unwrap().error.clone().unwrap();
    assert!(reason("needs-var").contains("MISSING_VAR"), "{}", reason("needs-var"));
    assert!(reason("nosecret").contains("thiếu bí mật API_KEY") && reason("nosecret").contains("Cài đặt › MCP nhập lại"), "{}", reason("nosecret"));
    assert_eq!(states.len(), 2);

    // Server của project thiếu bí mật: chỉ dẫn trỏ về Sửa project.
    e.save_mcp_server(&proj("t"), inp(json!({"name": "pnosecret", "type": "stdio", "command": "x", "env": [{"key": "API_KEY"}]}))).unwrap();
    let (out, _) = run_as(&m, "coder", None).await;
    let states = status_events(&m, &out.run_id).await.remove(0);
    let r = states.iter().find(|s| s.name == "pnosecret").unwrap().error.clone().unwrap();
    assert!(r.contains("Sửa project › MCP nhập lại") && !r.contains("Cài đặt"), "{r}");
    e.delete_mcp_server(&proj("t"), "pnosecret").unwrap();

    // Có biến thì dùng biến, không dùng mặc định.
    m.env.lock().unwrap().insert("HOST".into(), "real".into());
    m.env.lock().unwrap().insert("MISSING_VAR".into(), "v".into());
    let (_, req) = run_as(&m, "coder", None).await;
    assert_eq!(url_of(&req.mcp_servers["dflt"]), "https://h/real/mcp");
    match &req.mcp_servers["needs-var"] {
        ExternalMcp::Stdio { args, .. } => assert_eq!(args, &vec!["--k".to_string(), "v".to_string()]),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn secrets_reach_the_runner_but_never_the_database() {
    let m = mfix("mcp-secret").await;
    let e = &m.f.engine;
    e.save_mcp_server(
        &shared(),
        inp(json!({"name": "api", "type": "http", "url": "https://x/mcp", "headers": [{"key": "Authorization", "edit": {"set": SECRET}}]})),
    )
    .unwrap();
    e.save_mcp_server(
        &proj("t"),
        inp(json!({"name": "loc", "type": "stdio", "command": "srv", "args": ["${NOPE}"], "env": [{"key": "TOKEN", "edit": {"set": SECRET}}]})),
    )
    .unwrap();
    let (out, req) = run_as(&m, "coder", None).await;
    match &req.mcp_servers["api"] {
        ExternalMcp::Http { headers, .. } => assert_eq!(headers["Authorization"], SECRET),
        other => panic!("{other:?}"),
    }
    assert!(!format!("{req:?}").contains(SECRET), "Debug của RunRequest không được lộ bí mật");
    assert_eq!(status_events(&m, &out.run_id).await.len(), 1, "loc bị bỏ qua vì thiếu biến NOPE");

    // Quét toàn bộ DB: không có chỗ nào chứa bí mật.
    let prompts: Vec<String> = sqlx::query_scalar("SELECT prompt FROM runs").fetch_all(e.pool()).await.unwrap();
    let payloads: Vec<String> = sqlx::query_scalar("SELECT payload FROM run_events").fetch_all(e.pool()).await.unwrap();
    assert!(!prompts.is_empty() && !payloads.is_empty());
    assert!(prompts.iter().chain(&payloads).all(|t| !t.contains(SECRET)));
    // File cấu hình cũng không chứa bí mật.
    assert!(!std::fs::read_to_string(e.shared_mcp_path()).unwrap().contains(SECRET));
    assert!(!std::fs::read_to_string(m.f.root.join("projects/t.toml")).unwrap().contains(SECRET));
    assert_eq!(
        m.store.accounts(),
        vec!["mcp/global/api/header/Authorization".to_string(), "mcp/project:t/loc/env/TOKEN".to_string()]
    );
}

#[tokio::test]
async fn save_keep_set_remove_rename_delete() {
    let m = mfix("mcp-save").await;
    let e = &m.f.engine;
    let acc = |s: &str| format!("mcp/global/s/{s}");
    let r = e
        .save_mcp_server(
            &shared(),
            inp(json!({"name": "s", "type": "http", "url": "https://x/mcp", "headers": [
                {"key": "A", "edit": {"set": "va"}}, {"key": "B", "edit": {"set": "vb"}}, {"key": "C"}]})),
        )
        .unwrap();
    assert_eq!(r.item.missing_secrets, vec!["C"]);
    assert!(r.warnings.iter().any(|w| w.contains("C")), "{:?}", r.warnings);
    assert_eq!(m.store.get(&acc("header/A")).unwrap().as_deref(), Some("va"));

    // Trùng tên khi tạo bị từ chối; tên `studio` cũng vậy; giá trị rỗng bị từ chối.
    assert!(e.save_mcp_server(&shared(), inp(json!({"name": "s", "type": "http", "url": "https://y/mcp"}))).is_err());
    assert!(err_text(e.save_mcp_server(&shared(), inp(json!({"name": "studio", "type": "http", "url": "https://y/mcp"}))).map(|_| ())).contains("studio"));
    assert!(e
        .save_mcp_server(&shared(), inp(json!({"name": "s", "original_name": "s", "type": "http", "url": "https://x/mcp", "headers": [{"key": "A", "edit": {"set": ""}}]})))
        .is_err());

    // Sửa: A giữ, B bỏ, C đặt mới, D mới.
    e.save_mcp_server(
        &shared(),
        inp(json!({"name": "s", "original_name": "s", "type": "http", "url": "https://x/v2", "read_only": true, "headers": [
            {"key": "A"}, {"key": "C", "edit": {"set": "vc"}}, {"key": "D", "edit": {"set": "vd"}}]})),
    )
    .unwrap();
    assert_eq!(m.store.accounts(), vec![acc("header/A"), acc("header/C"), acc("header/D")]);
    assert_eq!(m.store.get(&acc("header/A")).unwrap().as_deref(), Some("va"), "Keep giữ nguyên giá trị");
    assert_eq!(m.store.get(&acc("header/C")).unwrap().as_deref(), Some("vc"));

    // Đổi tên: bí mật Keep được chép sang tên mới, tên cũ bị xoá sạch.
    e.save_mcp_server(
        &shared(),
        inp(json!({"name": "s2", "original_name": "s", "type": "http", "url": "https://x/v2", "headers": [{"key": "A"}, {"key": "C"}, {"key": "D"}]})),
    )
    .unwrap();
    let list = e.list_mcp_servers(&shared()).unwrap();
    assert_eq!(list.iter().map(|i| i.def.name.as_str()).collect::<Vec<_>>(), vec!["s2"]);
    assert_eq!(
        m.store.accounts(),
        vec!["mcp/global/s2/header/A".to_string(), "mcp/global/s2/header/C".into(), "mcp/global/s2/header/D".into()]
    );
    assert_eq!(m.store.get("mcp/global/s2/header/A").unwrap().as_deref(), Some("va"));

    // Xoá server xoá luôn bí mật.
    e.delete_mcp_server(&shared(), "s2").unwrap();
    assert!(m.store.accounts().is_empty());
    assert!(e.list_mcp_servers(&shared()).unwrap().is_empty());
    assert!(e.delete_mcp_server(&shared(), "s2").is_err());
}

#[tokio::test]
async fn project_toml_keeps_comments_and_removal_deletes_secrets() {
    let m = mfix("mcp-toml").await;
    let e = &m.f.engine;
    write_project(&m.f.root, "p2", "# giữ chú thích này\nteams = [\"t\"]\nautonomy = 2 # cuối dòng\n");
    e.save_mcp_server(&shared(), inp(json!({"name": "sh", "type": "http", "url": "https://x/sh"}))).unwrap();
    e.save_mcp_server(
        &proj("p2"),
        inp(json!({"name": "loc", "type": "http", "url": "https://x/loc", "headers": [{"key": "K", "edit": {"set": SECRET}}], "read_only": true})),
    )
    .unwrap();
    e.set_mcp_off("p2", &["sh".into()]).unwrap();
    e.save_mcp_server(&proj("p2"), inp(json!({"name": "loc2", "type": "stdio", "command": "c"}))).unwrap();
    let text = std::fs::read_to_string(m.f.root.join("projects/p2.toml")).unwrap();
    assert!(text.contains("# giữ chú thích này") && text.contains("# cuối dòng"), "{text}");
    assert!(text.contains("[mcp.loc]") && text.contains("[mcp.loc2]") && text.contains("mcp_off"), "{text}");
    assert!(!text.contains(SECRET));
    let def = e.project("p2").unwrap().unwrap();
    assert_eq!(def.mcp_off, vec!["sh"]);
    assert_eq!(def.mcp.keys().collect::<Vec<_>>(), vec!["loc", "loc2"]);
    assert_eq!(def.autonomy, 2);
    // Project không có thật: từ chối.
    assert!(e.save_mcp_server(&proj("khong-co"), inp(json!({"name": "x", "type": "http", "url": "https://x"}))).is_err());

    // Gỡ project xoá bí mật của server project, không đụng bí mật dùng chung.
    e.save_mcp_server(&shared(), inp(json!({"name": "g", "type": "http", "url": "https://g", "headers": [{"key": "H", "edit": {"set": "g"}}]}))).unwrap();
    assert_eq!(m.store.accounts().len(), 2);
    e.remove_project("p2").await.unwrap();
    assert_eq!(m.store.accounts(), vec!["mcp/global/g/header/H".to_string()]);
}

#[tokio::test]
async fn import_from_claude_config_and_mcp_json() {
    let m = mfix("mcp-import").await;
    let e = &m.f.engine;
    // Project có repo thật (cho `.mcp.json`), và một project khác có đường dẫn khác kiểu viết để thử chuẩn hoá.
    let repo = make_repo(&m.f).await;
    std::fs::write(
        repo.join(".mcp.json"),
        r#"{"mcpServers":{"repo-srv":{"type":"http","url":"https://r/mcp","headers":{"X-Key":"repo-secret"}},"studio":{"command":"x"}}}"#,
    )
    .unwrap();
    write_project(&m.f.root, "r", &format!("repo = '{}'\nteams = [\"t\"]\n", repo.display()));
    write_project(&m.f.root, "fake", "repo = 'd:\\x\\repo\\'\nteams = [\"t\"]\n");

    // Chưa có ~/.claude.json: chỉ nguồn đó báo lỗi, `.mcp.json` vẫn đọc được.
    let groups = e.import_candidates(&proj("r")).unwrap();
    let by = |g: &[ImportGroup], s: McpSource| g.iter().position(|x| x.source == s).unwrap();
    assert!(groups[by(&groups, McpSource::ClaudeUser)].error.as_deref().unwrap().starts_with("Không đọc được cấu hình Claude Code CLI"));
    assert!(groups[by(&groups, McpSource::ClaudeLocal)].error.is_some());
    let mj = &groups[by(&groups, McpSource::McpJson)];
    assert!(mj.error.is_none());
    assert_eq!(mj.candidates.iter().map(|c| (c.name.as_str(), c.error.is_some())).collect::<Vec<_>>(), vec![("repo-srv", false), ("studio", true)]);
    assert!(mj.candidates[1].error.as_deref().unwrap().contains("studio"));

    std::fs::write(
        &m.claude,
        json!({
            "mcpServers": {
                "user-a": {"type": "http", "url": "https://u/a", "headers": {"Authorization": "tok1"}},
                "studio": {"command": "x"},
                "weird": {"type": "ws", "url": "ws://x"},
            },
            "projects": {
                "D:/X/repo": {"mcpServers": {"loc": {"command": "node", "args": ["s.js"], "env": {"K": "kv"}}}},
                "D:/other": {"mcpServers": {"nope": {"command": "n"}}},
            },
        })
        .to_string(),
    )
    .unwrap();

    // Chuẩn hoá đường dẫn: `d:\x\repo\` khớp `D:/X/repo`; project khác không thấy `nope`.
    let groups = e.import_candidates(&proj("fake")).unwrap();
    let local = &groups[by(&groups, McpSource::ClaudeLocal)];
    assert_eq!(local.candidates.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["loc"]);
    // Repo không có .mcp.json: vẫn có nhóm, kèm lỗi, không có ứng viên.
    let mj = &groups[by(&groups, McpSource::McpJson)];
    assert_eq!(mj.error.as_deref(), Some("Repo không có .mcp.json"));
    assert!(mj.candidates.is_empty());    let user = &groups[by(&groups, McpSource::ClaudeUser)];
    let err_of = |n: &str| user.candidates.iter().find(|c| c.name == n).unwrap().error.clone();
    assert!(err_of("studio").unwrap().contains("studio"));
    assert!(err_of("weird").is_some() && err_of("user-a").is_none());
    // Tầng dùng chung chỉ có nguồn người dùng.
    assert_eq!(e.import_candidates(&shared()).unwrap().len(), 1);

    let res = e.import_mcp(&proj("fake"), McpSource::ClaudeLocal, &["loc".into(), "nope".into()]).unwrap();
    assert_eq!((res[0].outcome, res[1].outcome), (ImportOutcome::Imported, ImportOutcome::Skipped));
    assert_eq!(m.store.get("mcp/project:fake/loc/env/K").unwrap().as_deref(), Some("kv"));
    assert_eq!(e.project("fake").unwrap().unwrap().mcp["loc"].source, McpSource::ClaudeLocal);

    let res = e.import_mcp(&shared(), McpSource::ClaudeUser, &["user-a".into(), "studio".into(), "weird".into()]).unwrap();
    assert_eq!(res.iter().map(|r| r.outcome).collect::<Vec<_>>(), vec![ImportOutcome::Imported, ImportOutcome::Skipped, ImportOutcome::Skipped]);
    assert!(res[1].reason.as_deref().unwrap().contains("studio"));
    assert_eq!(m.store.get("mcp/global/user-a/header/Authorization").unwrap().as_deref(), Some("tok1"));

    // `.mcp.json` của repo: nhập vào project r.
    let res = e.import_mcp(&proj("r"), McpSource::McpJson, &["repo-srv".into()]).unwrap();
    assert_eq!(res[0].outcome, ImportOutcome::Imported);
    assert_eq!(m.store.get("mcp/project:r/repo-srv/header/X-Key").unwrap().as_deref(), Some("repo-secret"));
    let again = e.import_candidates(&proj("r")).unwrap();
    assert!(again[by(&again, McpSource::McpJson)].candidates.iter().find(|c| c.name == "repo-srv").unwrap().exists);

    // Nhập lại một server đã có: cập nhật, giữ cờ của app.
    e.save_mcp_server(
        &shared(),
        inp(json!({"name": "user-a", "original_name": "user-a", "type": "http", "url": "https://u/a", "read_only": true, "always_load": true, "headers": [{"key": "Authorization"}]})),
    )
    .unwrap();
    std::fs::write(&m.claude, json!({"mcpServers": {"user-a": {"type": "http", "url": "https://u/a2", "headers": {"Authorization": "tok2"}}}}).to_string()).unwrap();
    let res = e.import_mcp(&shared(), McpSource::ClaudeUser, &["user-a".into()]).unwrap();
    assert_eq!(res[0].outcome, ImportOutcome::Updated);
    let def = &e.list_mcp_servers(&shared()).unwrap()[0].def;
    assert!(def.read_only && def.always_load && def.source == McpSource::ClaudeUser);
    assert_eq!(url_of_def(def), "https://u/a2");
    assert_eq!(m.store.get("mcp/global/user-a/header/Authorization").unwrap().as_deref(), Some("tok2"));
}

fn url_of_def(d: &McpServerDef) -> &str {
    match &d.transport {
        studio_core::McpTransport::Http { url } | studio_core::McpTransport::Sse { url } => url,
        studio_core::McpTransport::Stdio { command, .. } => command,
    }
}

use studio_core::McpServerDef;

#[tokio::test]
async fn reimport_updates_and_reports_missing() {
    let m = mfix("mcp-reimport").await;
    let e = &m.f.engine;
    std::fs::write(
        &m.claude,
        json!({"mcpServers": {
            "a": {"type": "http", "url": "https://u/a", "headers": {"Authorization": "t1"}},
            "gone": {"command": "old"},
            "same": {"command": "keep"},
        }})
        .to_string(),
    )
    .unwrap();
    e.import_mcp(&shared(), McpSource::ClaudeUser, &["a".into(), "gone".into(), "same".into()]).unwrap();
    e.save_mcp_server(&shared(), inp(json!({"name": "hand", "type": "http", "url": "https://hand"}))).unwrap();
    e.save_mcp_server(
        &shared(),
        inp(json!({"name": "a", "original_name": "a", "type": "http", "url": "https://u/a", "read_only": true, "headers": [{"key": "Authorization"}]})),
    )
    .unwrap();

    std::fs::write(
        &m.claude,
        json!({"mcpServers": {
            "a": {"type": "http", "url": "https://u/a2", "headers": {"Authorization": "t2"}},
            "same": {"command": "keep"},
        }})
        .to_string(),
    )
    .unwrap();
    let res = e.reimport_mcp(&shared()).unwrap();
    let get = |n: &str| res.iter().find(|r| r.name == n).unwrap();
    assert_eq!(get("a").outcome, ImportOutcome::Updated);
    assert_eq!(get("same").outcome, ImportOutcome::Updated);
    assert_eq!(get("gone").outcome, ImportOutcome::Missing);
    assert!(get("gone").reason.as_deref().unwrap().starts_with("không còn trong"));
    assert!(res.iter().all(|r| r.name != "hand"), "server nhập tay không bị đụng");

    let list = e.list_mcp_servers(&shared()).unwrap();
    let a = &list.iter().find(|i| i.def.name == "a").unwrap().def;
    assert_eq!(url_of_def(a), "https://u/a2");
    assert!(a.read_only, "giữ cờ của app");
    assert_eq!(m.store.get("mcp/global/a/header/Authorization").unwrap().as_deref(), Some("t2"));
    assert!(list.iter().any(|i| i.def.name == "gone"), "server không còn trong nguồn vẫn được giữ");

    // Không đọc được nguồn: mọi server của nguồn đó được báo bỏ qua, không mất gì.
    std::fs::remove_file(&m.claude).unwrap();
    let res = e.reimport_mcp(&shared()).unwrap();
    assert!(res.iter().all(|r| r.outcome == ImportOutcome::Skipped && r.reason.as_deref().unwrap().starts_with("Không đọc được cấu hình")));
    assert_eq!(e.list_mcp_servers(&shared()).unwrap().len(), 4);
}

#[tokio::test]
async fn paste_command_and_json() {
    let m = mfix("mcp-paste").await;
    let e = &m.f.engine;
    let cmd = "claude mcp add --transport http docs https://x/mcp -H \"Authorization: Bearer abc\"";
    let c = e.parse_paste(&shared(), cmd, None).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].name, "docs");
    assert!(c[0].error.is_none() && !c[0].exists);
    let res = e.add_from_paste(&shared(), cmd, None, &["docs".into()]).unwrap();
    assert_eq!(res[0].outcome, ImportOutcome::Imported);
    assert_eq!(m.store.get("mcp/global/docs/header/Authorization").unwrap().as_deref(), Some("Bearer abc"));
    // Dán lại cùng tên: bỏ qua, không đè.
    assert!(e.parse_paste(&shared(), cmd, None).unwrap()[0].exists);
    let res = e.add_from_paste(&shared(), cmd, None, &["docs".into()]).unwrap();
    assert_eq!(res[0].outcome, ImportOutcome::Skipped);

    let json_text = r#"{"mcpServers":{"a":{"command":"n"},"studio":{"command":"s"}}}"#;
    let c = e.parse_paste(&proj("t"), json_text, None).unwrap();
    assert!(c[0].error.is_none() && c[1].error.is_some());
    // JSON một mục đơn cần tên; có tên thì dùng.
    assert!(e.parse_paste(&shared(), r#"{"command":"n"}"#, None).is_err());
    assert_eq!(e.parse_paste(&shared(), r#"{"command":"n"}"#, Some("solo")).unwrap()[0].name, "solo");
    assert!(e.parse_paste(&shared(), "", None).is_err());
}

#[tokio::test]
async fn inspect_repo_reports_mcp_json_names() {
    let m = mfix("mcp-inspect").await;
    let repo = make_repo(&m.f).await;
    assert!(m.f.engine.inspect_repo(&repo.to_string_lossy()).await.unwrap().mcp_json_servers.is_empty());
    std::fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"zeta":{"command":"z"},"alpha":{"command":"a"}}}"#).unwrap();
    assert_eq!(m.f.engine.inspect_repo(&repo.to_string_lossy()).await.unwrap().mcp_json_servers, vec!["alpha", "zeta"]);
    std::fs::write(repo.join(".mcp.json"), "không phải json").unwrap();
    assert!(m.f.engine.inspect_repo(&repo.to_string_lossy()).await.unwrap().mcp_json_servers.is_empty());
}

#[tokio::test]
async fn context_hint_only_when_cwd_differs_from_repo_and_servers_exist() {
    let m = mfix("mcp-hint").await;
    let agents = m.f.engine.agents().unwrap();
    let project = ProjectDef::parse("p", "name = \"P\"\nrepo = 'D:\\proj\\repo'\nteams = [\"c\"]", Path::new(".")).unwrap();
    let team = TeamTemplate::parse("c", "name = \"C\"\nlead = \"lead\"\nmembers = [\"coder\"]\nkind = \"code\"").unwrap();
    let servers = vec!["a".to_string(), "b".to_string()];
    let block = |cwd: &str, s: &[String]| workspaces::context_block(&project, &team, "coder", Path::new(cwd), None, &agents, s);

    let wt = block("D:\\proj\\worktree", &servers);
    assert!(wt.contains("Server MCP ngoài dùng được: a, b") && wt.contains("mcp__<server>__<tool>"), "{wt}");
    assert!(wt.contains("KHÔNG thấy thay đổi của bạn trong D:\\proj\\worktree") && wt.contains("D:\\proj\\repo"), "{wt}");
    // Chạy ngay trong repo chính: có danh sách server nhưng không có cảnh báo về worktree.
    let main = block("D:\\proj\\repo", &servers);
    assert!(main.contains("Server MCP ngoài dùng được") && !main.contains("KHÔNG thấy thay đổi"), "{main}");
    // Không có server: không có dòng nào.
    let none = block("D:\\proj\\worktree", &[]);
    assert!(!none.contains("MCP") && !none.contains("KHÔNG thấy thay đổi"), "{none}");
}

/// Runtime giả cho kiểm MCP: ghi lại server nhận được, trả `connected` cho từng server.
struct ProbeRt {
    seen: Arc<Mutex<Vec<std::collections::BTreeMap<String, ExternalMcp>>>>,
}

#[async_trait]
impl AgentRuntime for ProbeRt {
    fn name(&self) -> &'static str {
        "claude-sdk"
    }

    async fn run_with_cancel(&self, _req: RunRequest, _events: mpsc::Sender<RunEvent>, _cancel: CancelSignal) -> anyhow::Result<()> {
        Ok(())
    }

    async fn probe_mcp(
        &self,
        servers: std::collections::BTreeMap<String, ExternalMcp>,
        _cwd: Option<PathBuf>,
    ) -> anyhow::Result<Vec<studio_core::McpServerState>> {
        let states = servers
            .keys()
            .map(|n| studio_core::McpServerState { name: n.clone(), status: "connected".into(), error: None, tools: Some(1), tools_read_only: None })
            .collect();
        self.seen.lock().unwrap().push(servers);
        Ok(states)
    }
}

#[tokio::test]
async fn probe_resolves_form_secrets_and_skips_when_missing() {
    let m = mfix("probe").await;
    let seen: Arc<Mutex<Vec<_>>> = Default::default();
    m.f.engine.runtimes.write().unwrap().insert(RuntimeKind::ClaudeSdk, Arc::new(ProbeRt { seen: seen.clone() }));
    m.env.lock().unwrap().insert("HOST".into(), "h.example".into());

    // Chưa lưu, bí mật vừa nhập: dùng giá trị trong form, `${VAR}` được khai triển.
    let form = |edit: Value| {
        inp(json!({"name": "api", "type": "http", "url": "https://${HOST}/mcp", "headers": [{"key": "Authorization", "edit": edit}]}))
    };
    let st = m.f.engine.probe_mcp_server(&shared(), form(json!({"set": SECRET}))).await.unwrap();
    assert_eq!((st.name.as_str(), st.status.as_str()), ("api", "connected"));
    let sent = seen.lock().unwrap().pop().unwrap();
    match &sent["api"] {
        ExternalMcp::Http { url, headers, .. } => {
            assert_eq!(url, "https://h.example/mcp");
            assert_eq!(headers["Authorization"], SECRET);
        }
        other => panic!("{other:?}"),
    }
    assert!(m.store.accounts().is_empty(), "kiểm không được ghi bí mật");

    // `keep` mà chưa có bí mật trong kho: bỏ qua, không gọi runtime.
    let st = m.f.engine.probe_mcp_server(&shared(), form(json!("keep"))).await.unwrap();
    assert_eq!(st.status, "skipped");
    assert!(st.error.unwrap().contains("Authorization"));
    assert!(seen.lock().unwrap().is_empty());

    // Đã lưu rồi sửa: `keep` đọc theo tên gốc.
    m.f.engine.save_mcp_server(&shared(), inp(json!({"name": "api", "type": "http", "url": "https://a/mcp", "headers": [{"key": "Authorization", "edit": {"set": SECRET}}]}))).unwrap();
    let st = m.f.engine.probe_mcp_server(&shared(), inp(json!({"name": "api2", "original_name": "api", "type": "http", "url": "https://a/mcp", "headers": [{"key": "Authorization", "edit": "keep"}]}))).await.unwrap();
    assert_eq!(st.status, "connected");

    // Thiếu biến môi trường.
    let st = m.f.engine.probe_mcp_server(&shared(), inp(json!({"name": "x", "type": "http", "url": "https://${NOPE}/m"}))).await.unwrap();
    assert_eq!(st.status, "skipped");
    assert!(st.error.unwrap().contains("NOPE"));
}

#[tokio::test]
async fn probe_reads_secrets_from_the_tier_of_the_probed_server() {
    let m = mfix("probe-tier").await;
    let e = &m.f.engine;
    let seen: Arc<Mutex<Vec<_>>> = Default::default();
    e.runtimes.write().unwrap().insert(RuntimeKind::ClaudeSdk, Arc::new(ProbeRt { seen: seen.clone() }));
    let form = || inp(json!({"name": "api", "original_name": "api", "type": "http", "url": "https://a/mcp", "headers": [{"key": "Authorization", "edit": "keep"}]}));
    let save = |v: &str| json!({"name": "api", "type": "http", "url": "https://a/mcp", "headers": [{"key": "Authorization", "edit": {"set": v}}]});
    e.save_mcp_server(&shared(), inp(save("secret-shared"))).unwrap();
    e.save_mcp_server(&proj("t"), inp(save("secret-project"))).unwrap();
    let auth = |seen: &Arc<Mutex<Vec<std::collections::BTreeMap<String, ExternalMcp>>>>| match &seen.lock().unwrap().pop().unwrap()["api"] {
        ExternalMcp::Http { headers, .. } => headers["Authorization"].clone(),
        other => panic!("{other:?}"),
    };
    // Dòng dùng chung kiểm với phạm vi Shared dù đang đứng trong project: đọc mcp/global/...
    assert_eq!(e.probe_mcp_server(&shared(), form()).await.unwrap().status, "connected");
    assert_eq!(auth(&seen), "secret-shared");
    // Dòng của project: đọc mcp/project:t/...
    assert_eq!(e.probe_mcp_server(&proj("t"), form()).await.unwrap().status, "connected");
    assert_eq!(auth(&seen), "secret-project");
    // Server chỉ có ở tầng dùng chung mà kiểm bằng phạm vi project: không tìm thấy bí mật (không rơi sang tầng khác).
    e.save_mcp_server(&shared(), inp(json!({"name": "only", "type": "http", "url": "https://o/mcp", "headers": [{"key": "K", "edit": {"set": "v"}}]}))).unwrap();
    let only = || inp(json!({"name": "only", "original_name": "only", "type": "http", "url": "https://o/mcp", "headers": [{"key": "K", "edit": "keep"}]}));
    assert_eq!(e.probe_mcp_server(&proj("t"), only()).await.unwrap().status, "skipped");
    assert_eq!(e.probe_mcp_server(&shared(), only()).await.unwrap().status, "connected");
}

#[tokio::test]
async fn lead_chat_turn_gets_only_read_only_servers_and_reports_skipped() {
    let m = mfix("mcp-chat").await;
    let e = &m.f.engine;
    e.save_mcp_server(&shared(), inp(json!({"name": "docs", "type": "http", "url": "https://x/docs", "read_only": true}))).unwrap();
    e.save_mcp_server(&shared(), inp(json!({"name": "writer", "type": "http", "url": "https://x/w", "read_only": false}))).unwrap();
    // read_only nhưng thiếu bí mật: bị bỏ qua và báo trong sự kiện McpStatus.
    e.save_mcp_server(&proj("t"), inp(json!({"name": "nosec", "type": "stdio", "command": "x", "read_only": true, "env": [{"key": "TOKEN"}]}))).unwrap();

    let conv = e.create_conversation("t", None).await.unwrap();
    let started = e.send_chat(&conv.id, "xin chào").await.unwrap();
    e.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().expect("lượt chat không xong");
    let req = m.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(names(&req), vec!["docs"], "lượt chat của lead chỉ nhận server read_only còn dùng được");
    let events = status_events(&m, &started.id).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].len(), 1);
    assert_eq!(events[0][0].name, "nosec");
    assert!(events[0][0].error.as_deref().unwrap().contains("Sửa project"), "{:?}", events[0][0].error);
}

#[tokio::test]
async fn names_are_case_insensitive_and_case_only_rename_keeps_the_secret() {
    let m = mfix("mcp-case").await;
    let e = &m.f.engine;
    // Windows Credential Manager không phân biệt hoa thường: mô phỏng bằng kho riêng.
    let ci = Arc::new(MemorySecretStore::case_insensitive());
    e.set_secret_store(ci.clone());
    e.save_mcp_server(&shared(), inp(json!({"name": "Api", "type": "http", "url": "https://x/m", "headers": [{"key": "Authorization", "edit": {"set": SECRET}}]}))).unwrap();

    // Trùng tên chỉ khác hoa thường bị từ chối khi tạo, kể cả ở tầng project.
    let err = err_text(e.save_mcp_server(&shared(), inp(json!({"name": "api", "type": "http", "url": "https://y/m"}))).map(|_| ()));
    assert!(err.contains("hoa thường"), "{err}");
    e.save_mcp_server(&proj("t"), inp(json!({"name": "Loc", "type": "http", "url": "https://y/m"}))).unwrap();
    assert!(e.save_mcp_server(&proj("t"), inp(json!({"name": "LOC", "type": "http", "url": "https://y/m"}))).is_err());
    // Khoá env chỉ khác hoa thường bị từ chối; header cũng vậy.
    let env = e.save_mcp_server(&shared(), inp(json!({"name": "e", "type": "stdio", "command": "c", "env": [{"key": "K", "edit": {"set": "1"}}, {"key": "k", "edit": {"set": "2"}}]}))).map(|_| ());
    assert!(err_text(env).contains("bị trùng"));
    assert!(e.save_mcp_server(&shared(), inp(json!({"name": "h", "type": "http", "url": "https://h/m", "headers": [{"key": "A"}, {"key": "a"}]}))).is_err());

    // Nhập/dán: tên khác hoa thường với server đã có thì bị bỏ qua, ứng viên báo lỗi.
    let cmd = "claude mcp add --transport http API https://x/mcp";
    let cands = e.parse_paste(&shared(), cmd, None).unwrap();
    assert!(cands[0].error.as_deref().unwrap().contains("hoa thường"));
    assert_eq!(e.add_from_paste(&shared(), cmd, None, &["API".into()]).unwrap()[0].outcome, ImportOutcome::Skipped);
    std::fs::write(&m.claude, json!({"mcpServers": {"API": {"command": "x"}}}).to_string()).unwrap();
    assert_eq!(e.import_mcp(&shared(), McpSource::ClaudeUser, &["API".into()]).unwrap()[0].outcome, ImportOutcome::Skipped);
    assert_eq!(e.list_mcp_servers(&shared()).unwrap().len(), 1);

    // Đổi tên chỉ khác hoa thường: được phép, bí mật còn nguyên (không bị xoá nhầm sau khi chép).
    let acc = "mcp/global/api/header/Authorization";
    e.save_mcp_server(
        &shared(),
        inp(json!({"name": "api", "original_name": "Api", "type": "http", "url": "https://x/m", "headers": [{"key": "Authorization"}]})),
    )
    .unwrap();
    assert_eq!(ci.get(acc).unwrap().as_deref(), Some(SECRET));
    assert_eq!(ci.accounts().len(), 1, "{:?}", ci.accounts());
    assert_eq!(e.list_mcp_servers(&shared()).unwrap()[0].def.name, "api");
    assert!(e.list_mcp_servers(&shared()).unwrap()[0].missing_secrets.is_empty());

    // Đổi hoa thường của chính khoá header: giá trị còn nguyên.
    e.save_mcp_server(
        &shared(),
        inp(json!({"name": "api", "original_name": "api", "type": "http", "url": "https://x/m", "headers": [{"key": "authorization"}]})),
    )
    .unwrap();
    assert_eq!(ci.get("mcp/global/api/header/authorization").unwrap().as_deref(), Some(SECRET));
    assert_eq!(ci.accounts().len(), 1);
}

/// Cố tình làm bước ghi file lỗi bằng cách đặt một thư mục vào chỗ file tạm.
fn block_write(dir: &Path, tmp_name: &str) -> PathBuf {
    let tmp = dir.join(tmp_name);
    std::fs::create_dir_all(&tmp).unwrap();
    tmp
}

#[tokio::test]
async fn failed_toml_write_keeps_old_secrets_and_rolls_back_new_ones() {
    let m = mfix("mcp-txn").await;
    let e = &m.f.engine;
    let form = |extra: Value| {
        let mut v = json!({"name": "loc", "original_name": "loc", "type": "http", "url": "https://x/loc"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        inp(v)
    };
    e.save_mcp_server(
        &proj("t"),
        inp(json!({"name": "loc", "type": "http", "url": "https://x/loc", "headers": [
            {"key": "A", "edit": {"set": "va"}}, {"key": "B", "edit": {"set": "vb"}}]})),
    )
    .unwrap();
    let acc = |k: &str| format!("mcp/project:t/loc/header/{k}");
    let tmp = block_write(&m.f.root.join("projects"), ".t.toml.tmp");

    // Bỏ B, đổi A, thêm C nhưng file không ghi được: B và A cũ còn nguyên, C không tồn tại.
    let err = e.save_mcp_server(
        &proj("t"),
        form(json!({"headers": [{"key": "A", "edit": {"set": "moi"}}, {"key": "C", "edit": {"set": "vc"}}]})),
    );
    assert!(err.is_err());
    assert_eq!(m.store.get(&acc("A")).unwrap().as_deref(), Some("va"));
    assert_eq!(m.store.get(&acc("B")).unwrap().as_deref(), Some("vb"), "khoá bị bỏ chỉ xoá sau khi file đã ghi");
    assert_eq!(m.store.get(&acc("C")).unwrap(), None);
    assert_eq!(e.list_mcp_servers(&proj("t")).unwrap().iter().filter(|i| i.tier == McpTier::Project).count(), 1);

    // Đổi tên lỗi: bí mật tên cũ còn, tên mới không có.
    let err = e.save_mcp_server(&proj("t"), form(json!({"name": "loc2", "headers": [{"key": "A"}, {"key": "B"}]})));
    assert!(err.is_err());
    assert_eq!(m.store.accounts(), vec![acc("A"), acc("B")]);

    // Nhập lại lỗi: server mới không để lại bí mật mồ côi.
    std::fs::write(&m.claude, json!({"mcpServers": {"n": {"type": "http", "url": "https://n/m", "headers": {"H": "hv"}}}}).to_string()).unwrap();
    assert!(e.import_mcp(&proj("t"), McpSource::ClaudeUser, &["n".into()]).is_err());
    assert_eq!(m.store.accounts(), vec![acc("A"), acc("B")]);

    // Hết lỗi: cùng thao tác chạy được, và lúc này B mới bị xoá.
    std::fs::remove_dir_all(&tmp).unwrap();
    e.save_mcp_server(&proj("t"), form(json!({"headers": [{"key": "A", "edit": {"set": "moi"}}, {"key": "C", "edit": {"set": "vc"}}]}))).unwrap();
    assert_eq!(m.store.accounts(), vec![acc("A"), acc("C")]);
    assert_eq!(m.store.get(&acc("A")).unwrap().as_deref(), Some("moi"));

    // Cùng nguyên tắc ở tầng dùng chung: ghi mcp.toml lỗi thì không xoá bí mật nào.
    e.save_mcp_server(&shared(), inp(json!({"name": "s", "type": "http", "url": "https://s/m", "headers": [{"key": "A", "edit": {"set": "sa"}}]}))).unwrap();
    let shared_dir = e.shared_mcp_path().parent().unwrap().to_path_buf();
    block_write(&shared_dir, ".mcp.toml.tmp");
    assert!(e.delete_mcp_server(&shared(), "s").is_err());
    assert_eq!(m.store.get("mcp/global/s/header/A").unwrap().as_deref(), Some("sa"));
}

#[tokio::test]
async fn shared_rename_and_delete_update_every_project_mcp_off() {
    let m = mfix("mcp-off").await;
    let e = &m.f.engine;
    write_project(&m.f.root, "p1", "# giữ chú thích\nteams = [\"t\"]\n");
    write_project(&m.f.root, "p2", "teams = [\"t\"]\n");
    e.save_mcp_server(&shared(), inp(json!({"name": "sh", "type": "http", "url": "https://x/sh"}))).unwrap();
    e.save_mcp_server(&shared(), inp(json!({"name": "other", "type": "http", "url": "https://x/o"}))).unwrap();
    e.set_mcp_off("p1", &["sh".into(), "other".into()]).unwrap();
    e.set_mcp_off("p2", &["sh".into()]).unwrap();
    let off = |slug: &str| e.project(slug).unwrap().unwrap().mcp_off;

    e.save_mcp_server(&shared(), inp(json!({"name": "sh2", "original_name": "sh", "type": "http", "url": "https://x/sh"}))).unwrap();
    assert_eq!(off("p1"), vec!["sh2", "other"]);
    assert_eq!(off("p2"), vec!["sh2"]);
    let text = std::fs::read_to_string(m.f.root.join("projects/p1.toml")).unwrap();
    assert!(text.contains("# giữ chú thích"), "{text}");

    e.delete_mcp_server(&shared(), "sh2").unwrap();
    assert_eq!(off("p1"), vec!["other"]);
    assert!(off("p2").is_empty());
    let text = std::fs::read_to_string(m.f.root.join("projects/p2.toml")).unwrap();
    assert!(!text.contains("mcp_off"), "{text}");
    // Xoá server của project không đụng mcp_off của ai.
    e.delete_mcp_server(&shared(), "other").unwrap();
    assert!(off("p1").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_edit_takes_the_mcp_edit_lock() {
    let m = mfix("mcp-lock").await;
    let e = m.f.engine.clone();
    write_project(&m.f.root, "p3", "teams = [\"t\"]\n");
    let guard = e.edit_lock();
    // update_project phải chờ khoá của MCP: giữ khoá thì chưa xong, nhả khoá thì xong.
    let task = tokio::spawn({
        let e = e.clone();
        async move { e.update_project(project_input("p3", "", &["t"])).await.map(|_| ()) }
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!task.is_finished(), "update_project không được ghi file project khi MCP đang giữ khoá sửa");
    drop(guard);
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn project_server_overrides_shared_ignoring_ascii_case() {
    let m = mfix("mcp-ci-override").await;
    let e = &m.f.engine;
    let http = |name: &str, url: &str| inp(json!({"name": name, "type": "http", "url": url}));
    e.save_mcp_server(&shared(), http("Api", "https://shared/api")).unwrap();
    e.save_mcp_server(&shared(), http("keep", "https://shared/keep")).unwrap();
    let saved = e.save_mcp_server(&proj("t"), http("api", "https://project/api")).unwrap();
    assert!(saved.item.overridden, "kết quả lưu phải báo đang đè server dùng chung khác hoa thường");

    let (_, req) = run_as(&m, "coder", None).await;
    assert_eq!(names(&req), vec!["api", "keep"], "chỉ gửi bản của project, không gửi cả `Api` dùng chung");
    assert_eq!(url_of(&req.mcp_servers["api"]), "https://project/api");

    let items = e.list_mcp_servers(&proj("t")).unwrap();
    let find = |n: &str, tier: McpTier| items.iter().find(|i| i.def.name == n && i.tier == tier).unwrap();
    assert!(find("Api", McpTier::Shared).overridden);
    assert!(find("api", McpTier::Project).overridden);
    assert!(!find("keep", McpTier::Shared).overridden);
}

#[tokio::test]
async fn hash_in_header_or_env_key_is_rejected() {
    let m = mfix("mcp-hash-key").await;
    let e = &m.f.engine;
    let bad_header = inp(json!({"name": "h", "type": "http", "url": "https://x/m", "headers": [{"key": "X#1", "edit": {"set": "v"}}]}));
    assert!(err_text(e.save_mcp_server(&shared(), bad_header).map(|_| ())).contains("'#'"));
    let bad_env = inp(json!({"name": "s", "type": "stdio", "command": "node", "env": [{"key": "K#a1", "edit": {"set": "v"}}]}));
    assert!(err_text(e.save_mcp_server(&shared(), bad_env).map(|_| ())).contains("'#'"));
    assert!(m.store.accounts().is_empty(), "không được ghi bí mật nào");
}

#[tokio::test]
async fn mcp_off_update_failure_is_returned_as_warning() {
    let m = mfix("mcp-off-warn").await;
    let e = &m.f.engine;
    write_project(&m.f.root, "p1", "teams = [\"t\"]\n");
    write_project(&m.f.root, "p2", "teams = [\"t\"]\n");
    e.save_mcp_server(&shared(), inp(json!({"name": "sh", "type": "http", "url": "https://x/sh"}))).unwrap();
    e.set_mcp_off("p1", &["sh".into()]).unwrap();
    e.set_mcp_off("p2", &["sh".into()]).unwrap();
    let off = |slug: &str| e.project(slug).unwrap().unwrap().mcp_off;

    // p1 không ghi được file tạm: đổi tên vẫn xong nhưng phải có cảnh báo nêu p1; p2 vẫn được cập nhật.
    block_write(&m.f.root.join("projects"), ".p1.toml.tmp");
    let r = e.save_mcp_server(&shared(), inp(json!({"name": "sh2", "original_name": "sh", "type": "http", "url": "https://x/sh"}))).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("p1") && w.contains("mcp_off")), "{:?}", r.warnings);
    assert!(!r.warnings.iter().any(|w| w.contains("p2")), "{:?}", r.warnings);
    assert_eq!(off("p1"), vec!["sh"]);
    assert_eq!(off("p2"), vec!["sh2"]);

    // Xoá: cùng cảnh báo qua giá trị trả về.
    let blocker = m.f.root.join("projects").join(".p1.toml.tmp");
    std::fs::remove_dir_all(&blocker).unwrap();
    e.save_mcp_server(&shared(), inp(json!({"name": "z", "type": "http", "url": "https://x/z"}))).unwrap();
    e.set_mcp_off("p1", &["z".into()]).unwrap();
    block_write(&m.f.root.join("projects"), ".p1.toml.tmp");
    let w = e.delete_mcp_server(&shared(), "z").unwrap();
    assert!(w.iter().any(|w| w.contains("p1")), "{w:?}");
    assert_eq!(off("p1"), vec!["z"], "file p1 không đổi vì không ghi được");
    // Không lỗi thì không cảnh báo.
    assert!(e.delete_mcp_server(&shared(), "sh2").unwrap().is_empty());
    assert!(off("p2").is_empty());
}

/// Kho ghi dở rồi mới báo lỗi (như keyring ghi được vài đoạn rồi hỏng).
struct HalfWrite(MemorySecretStore, &'static str, std::sync::atomic::AtomicBool);

impl SecretStore for HalfWrite {
    fn get(&self, a: &str) -> anyhow::Result<Option<String>> {
        self.0.get(a)
    }
    fn set(&self, a: &str, v: &str) -> anyhow::Result<()> {
        if a.ends_with(self.1) && !self.2.swap(true, std::sync::atomic::Ordering::SeqCst) {
            self.0.set(a, "ghi-do")?;
            anyhow::bail!("kho lỗi giữa chừng");
        }
        self.0.set(a, v)
    }
    fn delete(&self, a: &str) -> anyhow::Result<()> {
        self.0.delete(a)
    }
}

#[tokio::test]
async fn partially_failed_secret_write_is_rolled_back() {
    let m = mfix("mcp-half").await;
    let e = &m.f.engine;
    let mk = |k: &str, v: &str| inp(json!({"name": "s", "type": "http", "url": "https://x/m", "headers": [{"key": k, "edit": {"set": v}}]}));
    e.save_mcp_server(&shared(), mk("Bad", "cu")).unwrap();
    let store = Arc::new(HalfWrite(MemorySecretStore::default(), "/Bad", Default::default()));
    store.0.set("mcp/global/s/header/Bad", "cu").unwrap();
    e.set_secret_store(store.clone());
    assert!(e.save_mcp_server(&shared(), inp(json!({"name": "s", "original_name": "s", "type": "http", "url": "https://x/m", "headers": [{"key": "Bad", "edit": {"set": "moi"}}]}))).is_err());
    assert_eq!(store.0.get("mcp/global/s/header/Bad").unwrap().as_deref(), Some("cu"), "ghi dở phải được hoàn lại");
}

#[tokio::test]
async fn unreadable_old_secret_does_not_block_overwriting_it() {
    let m = mfix("mcp-broken-old").await;
    let e = &m.f.engine;
    let mk = |v: &str| inp(json!({"name": "s", "original_name": "s", "type": "http", "url": "https://x/m", "headers": [{"key": "K", "edit": {"set": v}}]}));
    let store = Arc::new(Flaky(MemorySecretStore::default()));
    e.set_secret_store(store.clone());
    e.save_mcp_server(&shared(), inp(json!({"name": "s", "type": "http", "url": "https://x/m", "headers": [{"key": "K", "edit": {"set": "hỏng"}}]}))).unwrap();
    // Danh sách coi như thiếu (không đọc được), nhưng ghi đè được và sau đó đọc lại bình thường.
    assert_eq!(e.list_mcp_servers(&shared()).unwrap()[0].missing_secrets, vec!["K"]);
    e.save_mcp_server(&shared(), mk("moi")).unwrap();
    assert_eq!(store.get("mcp/global/s/header/K").unwrap().as_deref(), Some("moi"));
    assert!(e.list_mcp_servers(&shared()).unwrap()[0].missing_secrets.is_empty());
}

#[tokio::test]
async fn non_ascii_keys_clash_case_insensitively() {
    let m = mfix("mcp-unicode-keys").await;
    let e = &m.f.engine;
    let bad = inp(json!({"name": "u", "type": "http", "url": "https://x/m", "headers": [{"key": "Ünï", "edit": {"set": "a"}}, {"key": "ÜNÏ", "edit": {"set": "b"}}]}));
    assert!(err_text(e.save_mcp_server(&shared(), bad).map(|_| ())).contains("trùng"));
    let bad_env = inp(json!({"name": "u", "type": "stdio", "command": "n", "env": [{"key": "ключ", "edit": {"set": "a"}}, {"key": "КЛЮЧ", "edit": {"set": "b"}}]}));
    assert!(err_text(e.save_mcp_server(&shared(), bad_env).map(|_| ())).contains("trùng"));
    assert!(m.store.accounts().is_empty());
    // Đổi hoa/thường của một khoá không ASCII: bí mật mới ghi xong không bị lần dọn bí mật cũ xoá nhầm (cùng credential trên Windows).
    let store = Arc::new(MemorySecretStore::case_insensitive());
    e.set_secret_store(store.clone());
    e.save_mcp_server(&shared(), inp(json!({"name": "u", "type": "http", "url": "https://x/m", "headers": [{"key": "Ünï", "edit": {"set": "v1"}}]}))).unwrap();
    e.save_mcp_server(&shared(), inp(json!({"name": "u", "original_name": "u", "type": "http", "url": "https://x/m", "headers": [{"key": "ÜNÏ", "edit": "keep"}]}))).unwrap();
    assert_eq!(store.get("mcp/global/u/header/ÜNÏ").unwrap().as_deref(), Some("v1"));
    assert_eq!(store.accounts().len(), 1);
}

#[tokio::test]
async fn importing_over_a_shared_server_inherits_its_flags_and_is_flagged() {
    let m = mfix("mcp-import-override").await;
    let e = &m.f.engine;
    let repo = make_repo(&m.f).await;
    std::fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"Codebase":{"type":"http","url":"https://r/mcp"},"other":{"type":"http","url":"https://r/o"}}}"#).unwrap();
    write_project(&m.f.root, "r", &format!("repo = '{}'\nteams = [\"t\"]\n", repo.display()));
    e.save_mcp_server(&shared(), inp(json!({"name": "codebase", "type": "http", "url": "https://shared/c", "read_only": true, "always_load": true}))).unwrap();

    // Ứng viên được đánh dấu đè server dùng chung (không phân biệt hoa thường), chỉ ở phạm vi project.
    let groups = e.import_candidates(&proj("r")).unwrap();
    let mj = groups.iter().find(|g| g.source == McpSource::McpJson).unwrap();
    assert!(mj.candidates.iter().find(|c| c.name == "Codebase").unwrap().overrides_shared);
    assert!(!mj.candidates.iter().find(|c| c.name == "other").unwrap().overrides_shared);
    assert!(serde_json::to_value(&mj.candidates[0]).unwrap().get("overrides_shared").is_some());
    let paste = e.parse_paste(&proj("r"), r#"{"command":"n"}"#, Some("CODEBASE")).unwrap();
    assert!(paste[0].overrides_shared);
    assert!(!e.parse_paste(&shared(), r#"{"command":"n"}"#, Some("zzz")).unwrap()[0].overrides_shared);

    // Nhập mới: lấy cờ của server dùng chung, kèm ghi chú; server không đè thì cờ mặc định.
    let res = e.import_mcp(&proj("r"), McpSource::McpJson, &["Codebase".into(), "other".into()]).unwrap();
    assert_eq!(res[0].outcome, ImportOutcome::Imported);
    assert!(res[0].reason.as_deref().unwrap().contains("đè server dùng chung 'codebase'"), "{:?}", res[0].reason);
    assert!(res[1].reason.is_none());
    let items = e.list_mcp_servers(&proj("r")).unwrap();
    let d = |n: &str| items.iter().find(|i| i.def.name == n && i.tier == McpTier::Project).unwrap().def.clone();
    assert!(d("Codebase").read_only && d("Codebase").always_load);
    assert!(!d("other").read_only);

    // Nhập lại (cập nhật server project đã có): giữ cờ riêng của project, không lấy lại từ bản dùng chung.
    let mut form = inp(json!({"name": "Codebase", "original_name": "Codebase", "type": "http", "url": "https://r/mcp", "read_only": false}));
    form.always_load = false;
    e.save_mcp_server(&proj("r"), form).unwrap();
    let res = e.import_mcp(&proj("r"), McpSource::McpJson, &["Codebase".into()]).unwrap();
    assert_eq!(res[0].outcome, ImportOutcome::Updated);
    assert!(res[0].reason.is_none());
    let items = e.list_mcp_servers(&proj("r")).unwrap();
    assert!(!items.iter().find(|i| i.def.name == "Codebase" && i.tier == McpTier::Project).unwrap().def.read_only);

    // Dán: cũng lấy cờ.
    let res = e.add_from_paste(&proj("r"), r#"{"command":"n"}"#, Some("CODEBASE2"), &["CODEBASE2".into()]).unwrap();
    assert!(res[0].reason.is_none(), "không có server dùng chung tên đó");
    e.save_mcp_server(&shared(), inp(json!({"name": "pasted", "type": "http", "url": "https://shared/p", "read_only": true}))).unwrap();
    let res = e.add_from_paste(&proj("r"), r#"{"command":"n"}"#, Some("Pasted"), &["Pasted".into()]).unwrap();
    assert!(res[0].reason.as_deref().unwrap().contains("chỉ đọc"));
    let items = e.list_mcp_servers(&proj("r")).unwrap();
    assert!(items.iter().find(|i| i.def.name == "Pasted" && i.tier == McpTier::Project).unwrap().def.read_only);
}

#[tokio::test]
async fn saving_a_non_read_only_override_of_a_read_only_shared_server_warns() {
    let m = mfix("mcp-override-warn").await;
    let e = &m.f.engine;
    e.save_mcp_server(&shared(), inp(json!({"name": "docs", "type": "http", "url": "https://s/d", "read_only": true}))).unwrap();
    let r = e.save_mcp_server(&proj("t"), inp(json!({"name": "Docs", "type": "http", "url": "https://p/d", "read_only": false}))).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("Write/Edit")), "{:?}", r.warnings);
    let r = e.save_mcp_server(&proj("t"), inp(json!({"name": "Docs", "original_name": "Docs", "type": "http", "url": "https://p/d", "read_only": true}))).unwrap();
    assert!(!r.warnings.iter().any(|w| w.contains("Write/Edit")), "{:?}", r.warnings);
}

/// Kho giả: giá trị "hỏng" đọc ra lỗi `MissingChunk` (bí mật dài mất đoạn, không cứu được); giá trị "tạm" đọc ra lỗi thường
/// (keyring lỗi tạm thời trên giá trị còn tốt).
struct Flaky(MemorySecretStore);

impl SecretStore for Flaky {
    fn get(&self, a: &str) -> anyhow::Result<Option<String>> {
        match self.0.get(a)?.as_deref() {
            Some("hỏng") => Err(anyhow::Error::new(crate::chunked::MissingChunk { account: a.into(), index: 2, total: 3 })),
            Some("tạm") => anyhow::bail!("keyring tạm thời không đọc được"),
            other => Ok(other.map(String::from)),
        }
    }
    fn set(&self, a: &str, v: &str) -> anyhow::Result<()> {
        self.0.set(a, v)
    }
    fn delete(&self, a: &str) -> anyhow::Result<()> {
        self.0.delete(a)
    }
}

fn set_k(v: &str) -> McpServerInput {
    inp(json!({"name": "s", "original_name": "s", "type": "http", "url": "https://x/m", "headers": [{"key": "K", "edit": {"set": v}}]}))
}

#[tokio::test]
async fn transient_read_error_on_old_secret_fails_the_save_and_keeps_it() {
    let m = mfix("mcp-transient-old").await;
    let e = &m.f.engine;
    let store = Arc::new(Flaky(MemorySecretStore::default()));
    e.set_secret_store(store.clone());
    e.save_mcp_server(&shared(), inp(json!({"name": "s", "type": "http", "url": "https://x/m", "headers": [{"key": "K", "edit": {"set": "tạm"}}]}))).unwrap();
    assert!(e.save_mcp_server(&shared(), set_k("moi")).is_err(), "lỗi đọc thường phải làm thao tác thất bại");
    assert_eq!(store.0.get("mcp/global/s/header/K").unwrap().as_deref(), Some("tạm"), "bí mật cũ còn nguyên, không bị ghi/xoá");
}

#[tokio::test]
async fn missing_chunk_plus_failed_toml_write_leaves_it_absent() {
    let m = mfix("mcp-missing-rollback").await;
    let e = &m.f.engine;
    let store = Arc::new(Flaky(MemorySecretStore::default()));
    e.set_secret_store(store.clone());
    e.save_mcp_server(&shared(), inp(json!({"name": "s", "type": "http", "url": "https://x/m", "headers": [{"key": "K", "edit": {"set": "hỏng"}}]}))).unwrap();
    let shared_dir = e.shared_mcp_path().parent().unwrap().to_path_buf();
    block_write(&shared_dir, ".mcp.toml.tmp");
    assert!(e.save_mcp_server(&shared(), set_k("moi")).is_err());
    assert_eq!(store.0.get("mcp/global/s/header/K").unwrap(), None, "rollback để trống tài khoản không cứu được");
}

/// Kho thô trong bộ nhớ cho `ChunkedStore` (giống `KeyringRaw` nhưng không đụng keyring).
#[derive(Default)]
struct MemRaw(Mutex<HashMap<String, String>>);

impl crate::chunked::RawSecrets for MemRaw {
    fn get_raw(&self, a: &str) -> anyhow::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(a).cloned())
    }
    fn set_raw(&self, a: &str, v: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().insert(a.into(), v.into());
        Ok(())
    }
    fn delete_raw(&self, a: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().remove(a);
        Ok(())
    }
}

/// `SecretStore` đi qua đúng các hàm `chunked::*` như `KeyringSecretStore`.
struct ChunkedStore(MemRaw);

impl SecretStore for ChunkedStore {
    fn get(&self, a: &str) -> anyhow::Result<Option<String>> {
        crate::chunked::get(&self.0, a)
    }
    fn set(&self, a: &str, v: &str) -> anyhow::Result<()> {
        crate::chunked::set(&self.0, a, v)
    }
    fn delete(&self, a: &str) -> anyhow::Result<()> {
        crate::chunked::delete(&self.0, a)
    }
}

#[tokio::test]
async fn real_chunked_store_with_a_lost_chunk_can_be_overwritten() {
    let m = mfix("mcp-real-chunked").await;
    let e = &m.f.engine;
    let store = Arc::new(ChunkedStore(MemRaw::default()));
    e.set_secret_store(store.clone());
    let long = "x".repeat(2500);
    e.save_mcp_server(&shared(), inp(json!({"name": "s", "type": "http", "url": "https://x/m", "headers": [{"key": "K", "edit": {"set": long}}]}))).unwrap();
    // Mất một đoạn thật: `chunked::get` trả lỗi có kiểu `MissingChunk`, đi qua `SecretStore` (anyhow) vẫn nhận ra được.
    let lost = store.0.0.lock().unwrap().keys().find(|k| k.contains("#a2")).cloned().unwrap();
    store.0.delete_raw_for_test(&lost);
    let err = store.get("mcp/global/s/header/K").unwrap_err();
    assert!(err.downcast_ref::<crate::chunked::MissingChunk>().is_some(), "{err:#}");
    assert_eq!(e.list_mcp_servers(&shared()).unwrap()[0].missing_secrets, vec!["K"]);
    // Ghi đè thành công, và giá trị mới đọc lại trọn vẹn.
    e.save_mcp_server(&shared(), set_k("moi")).unwrap();
    assert_eq!(store.get("mcp/global/s/header/K").unwrap().as_deref(), Some("moi"));
    // Chỉ còn đoạn đuôi nằm sau chỗ trống do chính test tạo ra (sweep dừng ở đoạn thiếu đầu tiên); các đoạn liền mạch đã được dọn.
    assert!(store.0.0.lock().unwrap().keys().filter(|k| k.contains('#')).all(|k| k.ends_with("#a3")));
}

impl MemRaw {
    fn delete_raw_for_test(&self, a: &str) {
        self.0.lock().unwrap().remove(a);
    }
}
