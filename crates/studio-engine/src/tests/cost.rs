//! Test chi phí: dừng nhẹ có ghi chi phí, lỗi ghi chi phí, chi phí riêng từng lượt trong phiên SDK, tổng chi phí của team
//! theo lượt chat, và điền lại lịch sử bằng migration 008.

use std::time::Instant;

use async_trait::async_trait;
use studio_runtime::{AgentRuntime, CancelSignal};
use tokio::sync::mpsc;

use super::*;

/// Thêm các vai vào team mẫu `t` (đã có sẵn trong fixture).
fn team_t_with(f: &Fixture, extra: &[&str]) {
    let mut members = vec!["echo", "slow", "waiter", "coder", "tester", "reviewer"];
    members.extend_from_slice(extra);
    write_template(&f.root, "t", "boss", &members, "report");
}

fn start(f: &Fixture, agent: &str, prompt: &str) -> impl Future<Output = StartedRun> {
    let engine = f.engine.clone();
    let (agent, prompt) = (agent.to_string(), prompt.to_string());
    async move {
        engine
            .start_run(StartRun { agent, prompt, team: Some("t".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None })
            .await
            .unwrap()
    }
}

async fn run_row(f: &Fixture, id: &str) -> RunRow {
    f.engine.get_run(id).await.unwrap().unwrap().run
}

async fn session_cost(f: &Fixture, id: &str) -> Option<f64> {
    sqlx::query_scalar("SELECT session_cost_usd FROM runs WHERE id = ?").bind(id).fetch_one(f.engine.pool()).await.unwrap()
}

fn approx(a: Option<f64>, b: f64) {
    let a = a.unwrap_or_else(|| panic!("mong {b}, nhận NULL"));
    assert!((a - b).abs() < 1e-9, "mong {b}, nhận {a}");
}

/// Dừng nhẹ: runner trả lỗi có cấu trúc kèm chi phí → lượt `cancelled` và có chi phí, token, số lượt.
#[tokio::test]
async fn graceful_cancel_records_cost() {
    let f = fixture("cost-graceful").await;
    write_agent(&f.root.join("agents"), "graceful", "Read");
    team_t_with(&f, &["graceful"]);
    let started = start(&f, "graceful", "x").await;
    wait_until(
        || f.events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Run(u) if matches!(u.event, RunEvent::Text { .. }))),
        "runner giả đã chạy",
    )
    .await;

    assert_eq!(f.engine.cancel_run(&started.id).await.unwrap(), 1);
    let out = f.engine.wait_for(&started.id, Duration::from_secs(20)).await.unwrap().expect("lượt phải dừng");
    assert_eq!(out.status, "cancelled");
    approx(out.cost_usd, 0.42);
    let row = run_row(&f, &started.id).await;
    assert_eq!(row.status, "cancelled");
    approx(row.cost_usd, 0.42);
    assert_eq!(row.num_turns, Some(1));
    assert_eq!((row.input_tokens, row.output_tokens), (10, 4));
    assert!(row.error.unwrap().contains("dừng"));
}

/// Runner không chịu dừng nhẹ: bị tắt cứng sau thời gian chờ, chi phí không rõ (NULL), không sót tiến trình.
#[tokio::test]
async fn cancel_ignored_is_killed_after_grace() {
    let f = fixture("cost-stubborn").await;
    f.engine.set_cancel_grace(Duration::from_secs(1));
    write_agent(&f.root.join("agents"), "slow", "Read");
    let started = start(&f, "slow", "x").await;
    let pid_file = f.root.join("work/t/.worktrees/slow/grandchild.pid");
    wait_until(|| pid_file.exists(), "runner giả khởi động").await;
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(process_alive(pid));

    let t0 = Instant::now();
    // Gọi lại liên tục trong lúc chờ: không được gửi lại tín hiệu hay đặt lại hạn chót.
    let out = loop {
        let _ = f.engine.cancel_run(&started.id).await;
        if let Some(o) = f.engine.wait_for(&started.id, Duration::from_millis(100)).await.unwrap() {
            break o;
        }
        assert!(t0.elapsed() < Duration::from_secs(15), "hạn chót bị đặt lại, lượt không bao giờ dừng");
    };
    assert!(t0.elapsed() >= Duration::from_millis(900), "phải chờ hết thời gian dừng nhẹ trước khi tắt: {:?}", t0.elapsed());
    assert_eq!(out.status, "cancelled");
    assert_eq!(out.cost_usd, None);
    let row = run_row(&f, &started.id).await;
    assert_eq!(row.cost_usd, None);
    assert_eq!(session_cost(&f, &started.id).await, None);
    wait_until(|| !process_alive(pid), "tiến trình cháu bị tắt").await;
}

/// Lỗi của SDK (hết ngân sách) vẫn mang chi phí đã tiêu.
#[tokio::test]
async fn error_event_with_cost_is_recorded() {
    let f = fixture("cost-error").await;
    let out = run_to_end(&f, "echo", "ERR_COST=1.01").await;
    assert_eq!(out.status, "error");
    approx(out.cost_usd, 1.01);
    let row = run_row(&f, &out.run_id).await;
    approx(row.cost_usd, 1.01);
    assert_eq!(row.num_turns, Some(4));
    assert_eq!((row.input_tokens, row.output_tokens), (10, 4));
    assert!(row.error.unwrap().contains("error_max_budget_usd"));
    assert_eq!(session_cost(&f, &out.run_id).await, None, "lượt không có phiên thì không có session_cost_usd");
}

/// Lượt của lead trong một phiên SDK.
async fn session_turn(f: &Fixture, conv: &str, session: &str, resume: bool, prompt: &str) -> RunOutcome {
    let started = f
        .engine
        .spawn_run_with(
            StartRun { agent: "echo".into(), prompt: prompt.into(), team: Some("t".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None },
            None,
            RunExtras {
                session: Some(SessionSpec { id: session.into(), resume }),
                conversation_id: Some(conv.into()),
                turn: Some("chat"),
                user_message: Some(prompt.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().expect("lượt không xong")
}

/// `total_cost_usd` của SDK là tích luỹ theo phiên: mỗi lượt lưu phần chênh lệch với lượt trước cùng phiên.
#[tokio::test]
async fn resumed_turns_store_per_turn_cost() {
    let f = fixture("cost-session").await;
    let conv = f.engine.create_conversation("t", None).await.unwrap().id;

    let a1 = session_turn(&f, &conv, "S-A", false, "DONE_COST=0.10").await;
    let a2 = session_turn(&f, &conv, "S-A", true, "DONE_COST=0.25").await;
    let a3 = session_turn(&f, &conv, "S-A", true, "DONE_COST=0.40").await;
    approx(a1.cost_usd, 0.10);
    approx(a2.cost_usd, 0.15);
    approx(a3.cost_usd, 0.15);
    approx(run_row(&f, &a2.run_id).await.cost_usd, 0.15);
    approx(session_cost(&f, &a2.run_id).await, 0.25);
    approx(session_cost(&f, &a3.run_id).await, 0.40);
    let sid: Option<String> = sqlx::query_scalar("SELECT session_id FROM runs WHERE id = ?").bind(&a1.run_id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(sid.as_deref(), Some("S-A"));

    // Phiên khác: tính lại từ 0, không trừ cho phiên A.
    let b1 = session_turn(&f, &conv, "S-B", false, "DONE_COST=0.05").await;
    approx(b1.cost_usd, 0.05);
    // Tổng nhỏ hơn lượt trước cùng phiên (phiên bị đặt lại): giữ nguyên tổng.
    let b2 = session_turn(&f, &conv, "S-B", true, "DONE_COST=0.02").await;
    approx(b2.cost_usd, 0.02);
    approx(session_cost(&f, &b2.run_id).await, 0.02);

    let detail = f.engine.conversation(&conv).await.unwrap().unwrap();
    let costs: Vec<f64> = detail.turns.iter().map(|t| t.lead_cost_usd.unwrap()).collect();
    for (got, want) in costs.iter().zip([0.10, 0.15, 0.15, 0.05, 0.02]) {
        assert!((got - want).abs() < 1e-9, "{costs:?}");
    }
}

/// Lỗi có chi phí cũng trừ theo phiên; lượt không rõ tổng (bị tắt cứng) ở giữa thì lượt kế gánh phần đã tiêu.
#[tokio::test]
async fn error_turn_and_unknown_turn_in_session() {
    let f = fixture("cost-session-err").await;
    let conv = f.engine.create_conversation("t", None).await.unwrap().id;
    let t1 = session_turn(&f, &conv, "S", false, "DONE_COST=0.10").await;
    let t2 = session_turn(&f, &conv, "S", true, "ERR_COST=0.25").await;
    assert_eq!(t2.status, "error");
    approx(t1.cost_usd, 0.10);
    approx(t2.cost_usd, 0.15);
    approx(session_cost(&f, &t2.run_id).await, 0.25);

    // Giả lập lượt giữa bị tắt cứng: không biết tổng.
    let t3 = session_turn(&f, &conv, "S", true, "DONE_COST=0.30").await;
    sqlx::query("UPDATE runs SET cost_usd = NULL, session_cost_usd = NULL WHERE id = ?").bind(&t3.run_id).execute(f.engine.pool()).await.unwrap();
    let t4 = session_turn(&f, &conv, "S", true, "DONE_COST=0.45").await;
    approx(t4.cost_usd, 0.20); // 0.45 - 0.25 (lượt trước còn biết tổng): gồm cả phần của lượt NULL
}

/// Dừng trước khi tin tới SDK: chưa tiêu gì (chi phí riêng 0), tổng phiên không đổi nên lượt sau vẫn trừ đúng.
#[tokio::test]
async fn cancel_before_start_costs_nothing_and_keeps_session_total() {
    let f = fixture("cost-before-start").await;
    let conv = f.engine.create_conversation("t", None).await.unwrap().id;
    let t1 = session_turn(&f, &conv, "S", false, "DONE_COST=0.10").await;
    let t2 = session_turn(&f, &conv, "S", true, "BEFORE_START").await;
    assert_eq!(t2.status, "error");
    assert_eq!(run_row(&f, &t2.run_id).await.cost_usd, Some(0.0));
    assert_eq!(session_cost(&f, &t2.run_id).await, None);
    assert_eq!(run_row(&f, &t2.run_id).await.num_turns, Some(0));
    let t3 = session_turn(&f, &conv, "S", true, "DONE_COST=0.25").await;
    approx(t1.cost_usd, 0.10);
    approx(t3.cost_usd, 0.15);
}

async fn insert_run(f: &Fixture, id: &str, parent: Option<&str>, conv: Option<&str>, status: &str, cost: Option<f64>) {
    sqlx::query(
        "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, status, cost_usd, parent_run_id, conversation_id, turn) \
         VALUES (?, 't', 'boss', 'claude-sdk', 'm', 'p', '.', ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(status)
    .bind(cost)
    .bind(parent)
    .bind(conv)
    .bind(conv.map(|_| "execute"))
    .execute(f.engine.pool())
    .await
    .unwrap();
}

/// Tổng của team cho một lượt chat gồm lead và mọi lượt con cháu; lượt đã xong mà không rõ chi phí được đếm riêng.
#[tokio::test]
async fn team_total_includes_descendants_and_counts_unknown() {
    let f = fixture("cost-team").await;
    let conv = f.engine.create_conversation("t", None).await.unwrap().id;
    insert_run(&f, "lead1", None, Some(&conv), "done", Some(0.10)).await;
    insert_run(&f, "c1", Some("lead1"), None, "done", Some(0.20)).await;
    insert_run(&f, "g1", Some("c1"), None, "done", Some(0.05)).await;
    insert_run(&f, "c2", Some("lead1"), None, "cancelled", None).await; // đã xong, không rõ chi phí
    insert_run(&f, "c3", Some("lead1"), None, "running", None).await; // đang chạy: chưa tính là "không rõ"
    insert_run(&f, "other", None, None, "done", Some(9.0)).await; // ngoài cây
    insert_run(&f, "lead2", None, Some(&conv), "done", None).await; // lead cũng không rõ chi phí

    let d = f.engine.conversation(&conv).await.unwrap().unwrap();
    let (t1, t2) = (&d.turns[0], &d.turns[1]);
    assert_eq!((t1.id.as_str(), t2.id.as_str()), ("lead1", "lead2"));
    approx(t1.lead_cost_usd, 0.10);
    assert!((t1.members_cost_usd - 0.25).abs() < 1e-9, "{}", t1.members_cost_usd);
    assert!((t1.team_cost_usd - 0.35).abs() < 1e-9, "{}", t1.team_cost_usd);
    assert_eq!(t1.unknown_cost_runs, 1);
    assert_eq!(t2.lead_cost_usd, None);
    assert_eq!((t2.members_cost_usd, t2.team_cost_usd, t2.unknown_cost_runs), (0.0, 0.0, 1));
}

/// Runtime thử cho engine. `total`: báo tổng tích luỹ theo phiên (như claude-sdk) hay chi phí riêng từng lượt (như Managed Agents).
/// `ignore_cancel`: không bao giờ tự dừng (kể cả khi nhận tín hiệu dừng), để thử hạn chót cứng của engine.
struct TestRuntime {
    total: bool,
    ignore_cancel: bool,
}

#[async_trait]
impl AgentRuntime for TestRuntime {
    fn name(&self) -> &'static str {
        if self.total { "claude-sdk" } else { "managed-agents" }
    }

    fn reports_session_total(&self) -> bool {
        self.total
    }

    async fn run_with_cancel(&self, req: RunRequest, events: mpsc::Sender<RunEvent>, _cancel: CancelSignal) -> anyhow::Result<()> {
        if self.ignore_cancel {
            let _ = events.send(RunEvent::Text { text: "chạy mãi".into() }).await;
            std::future::pending::<()>().await;
        }
        let cost = req.prompt.split("DONE_COST=").nth(1).and_then(|r| r.split_whitespace().next()).and_then(|c| c.parse::<f64>().ok());
        let _ = events
            .send(RunEvent::Done { result: "xong".into(), num_turns: 1, cost_usd: cost, usage: Default::default(), duration_ms: 1 })
            .await;
        Ok(())
    }
}

fn install_runtime(f: &Fixture, kind: RuntimeKind, rt: TestRuntime) {
    f.engine.runtimes.write().unwrap().insert(kind, Arc::new(rt));
}

/// Managed Agents báo chi phí của riêng từng session: không trừ lượt trước, không lưu phiên.
#[tokio::test]
async fn runtimes_without_session_totals_keep_reported_cost() {
    let f = fixture("cost-managed").await;
    install_runtime(&f, RuntimeKind::ManagedAgents, TestRuntime { total: false, ignore_cancel: false });
    let conv = f.engine.create_conversation("t", None).await.unwrap().id;
    let mut costs = Vec::new();
    for (i, c) in ["0.10", "0.25", "0.40"].iter().enumerate() {
        let started = f
            .engine
            .spawn_run_with(
                StartRun { agent: "echo".into(), prompt: format!("DONE_COST={c}"), team: Some("t".into()), team_template: None, runtime: Some(RuntimeKind::ManagedAgents), max_budget_usd: None, workspace: None },
                None,
                RunExtras {
                    session: Some(SessionSpec { id: "S-M".into(), resume: i > 0 }),
                    conversation_id: Some(conv.clone()),
                    turn: Some("chat"),
                    user_message: Some("x".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let out = f.engine.wait_for(&started.id, Duration::from_secs(30)).await.unwrap().unwrap();
        assert_eq!(out.status, "done");
        let sid: Option<String> = sqlx::query_scalar("SELECT session_id FROM runs WHERE id = ?").bind(&started.id).fetch_one(f.engine.pool()).await.unwrap();
        assert_eq!(sid, None, "runtime không báo tổng phiên thì không lưu session_id");
        assert_eq!(session_cost(&f, &started.id).await, None);
        costs.push(out.cost_usd.unwrap());
    }
    assert_eq!(costs, vec![0.10, 0.25, 0.40]);
}

/// Runtime phớt lờ tín hiệu dừng: engine abort đúng hạn chót ban đầu (grace + đệm), dù `cancel_run` bị gọi lặp lại
/// (nếu mỗi lần gọi đặt lại hạn chót thì lượt không bao giờ dừng). Lượt con của lượt đang bị dừng bị từ chối.
#[tokio::test]
async fn engine_aborts_runtime_that_ignores_cancel_at_original_deadline() {
    let f = fixture("cost-abort").await;
    f.engine.set_cancel_grace(Duration::from_secs(1));
    install_runtime(&f, RuntimeKind::ClaudeSdk, TestRuntime { total: true, ignore_cancel: true });
    let started = start(&f, "echo", "x").await;
    wait_until(|| f.events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Run(u) if u.run_id == started.id)), "runtime đã chạy").await;

    let t0 = Instant::now();
    let mut child_refused = false;
    let out = loop {
        let _ = f.engine.cancel_run(&started.id).await;
        if !child_refused {
            let caller = Caller { run_id: started.id.clone(), team: "t".into(), team_template: "t".into(), agent: "echo".into(), depth: 0, allowed: vec![] };
            let err = f
                .engine
                .spawn_run(StartRun { agent: "echo".into(), prompt: "con muộn".into(), team: None, team_template: None, runtime: None, max_budget_usd: None, workspace: None }, Some(&caller))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("đang bị dừng"), "{err:#}");
            child_refused = true;
        }
        if let Some(o) = f.engine.wait_for(&started.id, Duration::from_millis(100)).await.unwrap() {
            break o;
        }
        assert!(t0.elapsed() < Duration::from_secs(8), "hạn chót cứng bị đặt lại: lượt không bao giờ dừng");
    };
    let elapsed = t0.elapsed();
    assert!(elapsed >= Duration::from_millis(2900), "abort quá sớm, trước grace + đệm: {elapsed:?}");
    assert!(elapsed < Duration::from_millis(5500), "abort quá muộn so với hạn chót ban đầu: {elapsed:?}");
    assert_eq!(out.status, "cancelled");
    assert_eq!(out.cost_usd, None);
    assert!(f.engine.list_runs().await.unwrap().iter().all(|r| !r.prompt.contains("con muộn")), "lượt con không được tạo");
}

/// Lượt đang trong thời gian chờ dừng nhẹ cố giao thêm việc qua MCP: bị từ chối, không có lượt con nào được tạo.
#[tokio::test]
async fn assign_task_refused_while_parent_is_being_cancelled() {
    let f = fixture("cost-late-assign").await;
    write_agent(&f.root.join("agents"), "lateassign", "Read, studio.assign_task");
    team_t_with(&f, &["lateassign"]);
    let started = start(&f, "lateassign", "x").await;
    wait_until(
        || f.events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Run(u) if matches!(u.event, RunEvent::Text { .. }))),
        "runner giả đã chạy",
    )
    .await;
    f.engine.cancel_run(&started.id).await.unwrap();
    let out = f.engine.wait_for(&started.id, Duration::from_secs(20)).await.unwrap().expect("lượt phải dừng");
    assert_eq!(out.status, "cancelled");
    let err = out.error.unwrap();
    assert!(err.contains("đang bị dừng") && err.contains("không giao thêm việc"), "{err}");
    let runs = f.engine.list_runs().await.unwrap();
    assert_eq!(runs.len(), 1, "không có lượt con nào được tạo: {:?}", runs.iter().map(|r| &r.agent).collect::<Vec<_>>());
}

/// Hai lượt cùng hội thoại bắt đầu đồng thời: đúng một lượt thành công; chỉ mục duy nhất là chốt chặn cuối.
#[tokio::test]
async fn concurrent_turn_start_exactly_one_succeeds() {
    let f = fixture("cost-concurrent").await;
    coding_team(&f, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap().id;
    let (a, b) = tokio::join!(f.engine.send_chat(&conv, "một"), f.engine.send_chat(&conv, "hai"));
    let (ok, err) = match (a, b) {
        (Ok(s), Err(e)) | (Err(e), Ok(s)) => (s, e),
        other => panic!("phải đúng một lượt thành công: {:?}", (other.0.is_ok(), other.1.is_ok())),
    };
    assert!(err.to_string().contains("lead đang làm trong hội thoại này"), "{err:#}");
    f.engine.wait_for(&ok.id, Duration::from_secs(60)).await.unwrap().unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE conversation_id = ?").bind(&conv).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(n, 1);

    // Chốt chặn ở DB: hai dòng 'running' cùng hội thoại không ghi được.
    insert_run(&f, "dup1", None, Some(&conv), "running", None).await;
    let dup = sqlx::query(
        "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, status, conversation_id) VALUES ('dup2', 't', 'a', 'claude-sdk', 'm', 'p', '.', 'running', ?)",
    )
    .bind(&conv)
    .execute(f.engine.pool())
    .await;
    assert!(dup.is_err_and(|e| e.as_database_error().is_some_and(|d| d.is_unique_violation())));
}

/// Backfill của migration 008 trên dữ liệu viết theo schema trước 008.
#[tokio::test]
async fn migration_008_backfills_per_turn_cost() {
    const MIGRATION_008: &str = include_str!("../../../../migrations/20261205000008_cost_accounting.sql");
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
    let all = sqlx::migrate!("../../migrations");
    let mut applied = 0;
    for m in all.iter().filter(|m| m.version < 20261205000008) {
        sqlx::raw_sql(&m.sql).execute(&pool).await.unwrap();
        applied += 1;
    }
    assert_eq!(applied, 7, "schema trước 008");

    sqlx::query("INSERT INTO conversations (id, team, title, session_id) VALUES ('c1', 't', 'a', 'S1'), ('c2', 't', 'b', 'S2'), ('c3', 't', 'c', 'S3'), ('c4', 't', 'd', 'S4')")
        .execute(&pool)
        .await
        .unwrap();
    // (id, hội thoại, runtime, started_at, status, cost)
    type Row = (&'static str, Option<&'static str>, &'static str, &'static str, &'static str, Option<f64>);
    let rows: [Row; 13] = [
        // c1: 0.10, 0.25, 0.40, (NULL), 0.30 (phiên đặt lại); c2: 0.20 (không bị trừ cho c1); một lượt con không thuộc hội thoại.
        ("r1", Some("c1"), "claude-sdk", "2026-12-05T01:00:00Z", "done", Some(0.10)),
        ("r2", Some("c1"), "claude-sdk", "2026-12-05T02:00:00Z", "done", Some(0.25)),
        ("r3", Some("c1"), "claude-sdk", "2026-12-05T03:00:00Z", "done", Some(0.40)),
        ("r4", Some("c1"), "claude-sdk", "2026-12-05T04:00:00Z", "error", None),
        ("r5", Some("c1"), "claude-sdk", "2026-12-05T05:00:00Z", "done", Some(0.30)),
        ("x1", Some("c2"), "claude-sdk", "2026-12-05T02:30:00Z", "done", Some(0.20)),
        ("child", None, "claude-sdk", "2026-12-05T03:30:00Z", "done", Some(0.70)),
        // c3: hai lượt cùng started_at: thứ tự theo rowid (s1 chèn trước s2).
        ("s1", Some("c3"), "claude-sdk", "2026-12-05T06:00:00Z", "done", Some(0.10)),
        ("s2", Some("c3"), "claude-sdk", "2026-12-05T06:00:00Z", "done", Some(0.30)),
        // c4: lượt managed-agents báo chi phí riêng: không đụng tới; lượt claude-sdk sau nó trừ với lượt claude-sdk trước, không phải managed.
        ("m1", Some("c4"), "managed-agents", "2026-12-05T07:00:00Z", "done", Some(0.50)),
        ("m2", Some("c4"), "claude-sdk", "2026-12-05T08:00:00Z", "done", Some(0.60)),
        // Lượt còn 'running' sót lại (app tắt giữa chừng), hai dòng cùng hội thoại: migration đánh dấu lỗi để tạo được chỉ mục duy nhất.
        ("z1", Some("c2"), "claude-sdk", "2026-12-05T09:00:00Z", "running", None),
        ("z2", Some("c2"), "claude-sdk", "2026-12-05T09:30:00Z", "running", None),
    ];
    for (id, conv, runtime, at, status, cost) in rows {
        sqlx::query(
            "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, status, cost_usd, conversation_id, started_at) \
             VALUES (?, 't', 'a', ?, 'm', 'p', '.', ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(runtime)
        .bind(status)
        .bind(cost)
        .bind(conv)
        .bind(at)
        .execute(&pool)
        .await
        .unwrap();
    }

    sqlx::raw_sql(MIGRATION_008).execute(&pool).await.unwrap();

    let got: Vec<(String, Option<f64>, Option<f64>, Option<String>, String)> =
        sqlx::query_as("SELECT id, cost_usd, session_cost_usd, session_id, status FROM runs ORDER BY id").fetch_all(&pool).await.unwrap();
    type Want = (&'static str, Option<f64>, Option<f64>, Option<&'static str>);
    let want: [Want; 13] = [
        ("child", Some(0.70), None, None),
        ("m1", Some(0.50), None, None),
        ("m2", Some(0.60), Some(0.60), Some("S4")),
        ("r1", Some(0.10), Some(0.10), Some("S1")),
        ("r2", Some(0.15), Some(0.25), Some("S1")),
        ("r3", Some(0.15), Some(0.40), Some("S1")),
        ("r4", None, None, None),
        ("r5", Some(0.30), Some(0.30), Some("S1")),
        ("s1", Some(0.10), Some(0.10), Some("S3")),
        ("s2", Some(0.20), Some(0.30), Some("S3")),
        ("x1", Some(0.20), Some(0.20), Some("S2")),
        ("z1", None, None, None),
        ("z2", None, None, None),
    ];
    assert_eq!(got.len(), want.len());
    for ((id, cost, total, sid, status), (wid, wcost, wtotal, wsid)) in got.iter().zip(want) {
        assert_eq!(id, wid);
        let close = |a: &Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => (a - b).abs() < 1e-9,
            (None, None) => true,
            _ => false,
        };
        assert!(close(cost, wcost), "{id}: cost_usd {cost:?} != {wcost:?}");
        assert!(close(total, wtotal), "{id}: session_cost_usd {total:?} != {wtotal:?}");
        assert_eq!(sid.as_deref(), wsid, "{id}: session_id");
        if id.starts_with('z') {
            assert_eq!(status, "error", "lượt 'running' sót lại phải thành error");
        }
    }
    // Chỉ mục duy nhất đã có: hai lượt 'running' cùng hội thoại không ghi được.
    sqlx::query("INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, status, conversation_id) VALUES ('n1', 't', 'a', 'claude-sdk', 'm', 'p', '.', 'running', 'c1')").execute(&pool).await.unwrap();
    assert!(
        sqlx::query("INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, status, conversation_id) VALUES ('n2', 't', 'a', 'claude-sdk', 'm', 'p', '.', 'running', 'c1')")
            .execute(&pool)
            .await
            .is_err()
    );
}

/// `spawn_turn` chọn phiên theo hội thoại ĐỌC LẠI trong khoá, không theo bản người gọi đã đọc từ trước (duyệt kế hoạch có thể
/// mất hàng phút giữa lúc đọc và lúc mở lượt, trong đó một lượt khác đã tạo phiên).
#[tokio::test]
async fn spawn_turn_uses_current_session_not_the_callers_stale_row() {
    let f = fixture("cost-stale-session").await;
    let conv = f.engine.create_conversation("t", None).await.unwrap().id;
    let stale = f.engine.conversation_row(&conv).await.unwrap().unwrap();
    assert_eq!(stale.session_id, None);

    let turn = |prompt: &str| {
        (
            StartRun { agent: "echo".into(), prompt: prompt.into(), team: Some("t".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None },
            RunExtras { conversation_id: Some(conv.clone()), turn: Some("chat"), user_message: Some("x".into()), ..Default::default() },
        )
    };
    let (req, extras) = turn("DONE_COST=0.10");
    let first = f.engine.spawn_turn(&stale, req, extras).await.unwrap();
    f.engine.wait_for(&first.id, Duration::from_secs(30)).await.unwrap().unwrap();
    let current = f.engine.conversation_row(&conv).await.unwrap().unwrap().session_id.expect("lượt đầu tạo phiên");

    // Người gọi vẫn cầm bản cũ (chưa có phiên): lượt này phải nối tiếp đúng phiên hiện tại.
    let (req, extras) = turn("DONE_COST=0.25");
    let second = f.engine.spawn_turn(&stale, req, extras).await.unwrap();
    let out = f.engine.wait_for(&second.id, Duration::from_secs(30)).await.unwrap().unwrap();
    let used: Option<String> = sqlx::query_scalar("SELECT session_id FROM runs WHERE id = ?").bind(&second.id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(used.as_deref(), Some(current.as_str()), "lượt phải dùng phiên hiện tại");
    let after = f.engine.conversation_row(&conv).await.unwrap().unwrap().session_id;
    assert_eq!(after.as_deref(), Some(current.as_str()), "phiên của hội thoại không bị ghi đè");
    approx(out.cost_usd, 0.15); // trừ đúng với lượt đầu cùng phiên
}

/// Lượt con đang chờ khoá của project (trong `open_for_run`) khi lượt cha bị dừng và kết thúc: lượt con phải bị từ chối, không có
/// dòng nào 'running' sót lại.
#[tokio::test]
async fn child_waiting_on_project_lock_is_refused_after_parent_finishes() {
    use super::lifecycle::{full_team, new_ws};
    let f = fixture("cost-late-child").await;
    f.engine.set_cancel_grace(Duration::from_secs(1));
    full_team(&f, "").await;
    new_ws(&f, "viec").await;
    install_runtime(&f, RuntimeKind::ClaudeSdk, TestRuntime { total: true, ignore_cancel: true });
    let parent = f
        .engine
        .start_run(StartRun { agent: "lead".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap();
    let caller = Caller {
        run_id: parent.id.clone(),
        team: "coding".into(),
        team_template: "coding".into(),
        agent: "lead".into(),
        depth: 0,
        allowed: vec!["assign_task".into()],
    };

    // Giữ khoá của project: lượt con dừng ở `open_for_run`.
    let guard = f.engine.project_lock("coding").await;
    let engine = f.engine.clone();
    let task = tokio::spawn(async move {
        tools::call(&engine, &caller, "assign_task", &json!({ "agent": "coder", "task": "x", "workspace": "viec" })).await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!task.is_finished(), "lượt con phải đang chờ khoá");

    // Dừng lượt cha tới khi nó kết thúc hẳn (runtime phớt lờ nên bị abort sau grace + đệm), rồi mới nhả khoá.
    f.engine.cancel_run(&parent.id).await.unwrap();
    let out = f.engine.wait_for(&parent.id, Duration::from_secs(20)).await.unwrap().expect("lượt cha phải dừng");
    assert_eq!(out.status, "cancelled");
    drop(guard);

    let res = tokio::time::timeout(Duration::from_secs(10), task).await.expect("lượt con phải trả lời").unwrap();
    let err = res.expect_err("lượt con của lượt cha đã kết thúc phải bị từ chối");
    assert!(err.contains("lượt cha đã kết thúc") || err.contains("lượt cha đang bị dừng"), "{err}");
    let children: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE parent_run_id = ?").bind(&parent.id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(children, 0, "không có dòng lượt con nào được ghi");
}
