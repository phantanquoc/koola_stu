//! Test vòng đời việc: commit điểm kiểm, kết luận test/review, cổng merge, merge/huỷ/dọn, kiểm merge trước,
//! cập nhật từ nhánh gốc, làm tiếp. Dùng repo git tạm và runner giả, không gọi model.

use super::*;

/// Team `coding` đủ vai: lead, coder (viết code), tester (chạy lệnh), reviewer (chỉ đọc), scribe (chỉ đọc,
/// làm rơi một file), slow và waiter (chạy lâu). Repo của người dùng ở `<root>/repo`.
pub(super) async fn full_team(f: &Fixture, extra_toml: &str) -> PathBuf {
    let repo = make_repo(f).await;
    let agents = f.root.join("agents");
    write_agent(&agents, "lead", "Read, studio.create_workspace, studio.assign_task, studio.wait_task, studio.workspace_diff, studio.request_merge");
    write_agent(&agents, "coder", "Read, Write, Edit, Bash");
    write_agent(&agents, "tester", "Read, Bash");
    write_agent(&agents, "reviewer", "Read, Grep, studio.report_review, studio.workspace_diff");
    write_agent(&agents, "scribe", "Read");
    write_agent(&agents, "slow", "Read");
    write_agent(&agents, "waiter", "Read, studio.assign_task, studio.wait_task");
    write_template(&f.root, "coding", "lead", &["coder", "tester", "reviewer", "scribe", "slow", "waiter"], "code");
    write_project(&f.root, "coding", &format!("repo = \"repo\"\ntest_command = \"node --test\"\nteams = [\"coding\"]\n{extra_toml}"));
    repo
}

pub(super) async fn new_ws(f: &Fixture, name: &str) -> WorkspaceRow {
    f.engine.create_workspace("coding", name, None, None, None).await.unwrap().0
}

pub(super) async fn reload(f: &Fixture, id: &str) -> WorkspaceRow {
    f.engine.workspace(id).await.unwrap().unwrap()
}

pub(super) async fn run_in_ws(f: &Fixture, agent: &str, ws: &str, prompt: &str) -> RunOutcome {
    let started = f
        .engine
        .start_run(StartRun {
            agent: agent.into(),
            prompt: prompt.into(),
            team: Some("coding".into()),
            team_template: None,
            runtime: None,
            max_budget_usd: None,
            workspace: Some(ws.into()),
        })
        .await
        .unwrap();
    let out = f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().expect("lượt chạy không xong trong 60 giây");
    // Lượt có quyền sửa vừa xong đã đăng ký lần chạy test nền cho HEAD mới: chờ nó xong để test không chạy chồng lên việc test làm
    // tiếp trong worktree (lần chạy test dọn mọi file mới nó thấy).
    f.engine.settle_tests().await;
    out
}

/// Ghi một dòng `test_runs` (head) như engine ghi sau khi chạy test, để dựng các tình huống của cổng mà không phải chạy test thật.
pub(super) async fn put_test_run(f: &Fixture, ws: &WorkspaceRow, sha: &str, status: &str, new_failures: &[&str], missing: &[&str]) {
    sqlx::query(
        "INSERT INTO test_runs (id, project, workspace_id, commit_sha, command, kind, status, exit_code, report_format,          new_failures_json, missing_json, output_tail, finished_at, id_scheme)          VALUES (?, 'coding', ?, ?, 'node --test', 'head', ?, ?, 'node-test', ?, ?, 'đầu ra của test', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&ws.id)
    .bind(sha)
    .bind(status)
    .bind(if status == "passed" { 0 } else { 1 })
    .bind(serde_json::to_string(new_failures).unwrap())
    .bind(serde_json::to_string(missing).unwrap())
    .bind(crate::testrun::TEST_ID_SCHEME)
    .execute(f.engine.pool())
    .await
    .unwrap();
}

pub(super) fn caller_of(agent: &str) -> Caller {
    Caller {
        run_id: format!("run-{agent}"),
        team: "coding".into(),
        team_template: "coding".into(),
        agent: agent.into(),
        depth: 0,
        allowed: ["report_review", "request_merge", "list_workspaces", "assign_task", "wait_task"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

/// Caller của một lượt reviewer giả đã chạy trong việc `ws_name`, bắt đầu ở commit `head_at_start` (mặc định là HEAD hiện tại):
/// ghi dòng `runs` có `workspace_id` và `head_at_start` như `spawn_run_with` làm cho lượt thật.
pub(super) async fn reviewer_caller(f: &Fixture, ws_name: &str, head_at_start: Option<&str>) -> Caller {
    let ws = f.engine.workspace_by_name("coding", ws_name).await.unwrap().expect("việc phải có");
    let head = match head_at_start {
        Some(h) => h.to_string(),
        None => git(Path::new(&ws.path), &["rev-parse", "HEAD"]).await,
    };
    let mut caller = caller_of("reviewer");
    caller.run_id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, workspace_id, status, head_at_start) \
         VALUES (?, 'coding', 'reviewer', 'claude-sdk', 'm', 'p', ?, ?, 'done', ?)",
    )
    .bind(&caller.run_id)
    .bind(&ws.path)
    .bind(&ws.id)
    .bind(&head)
    .execute(f.engine.pool())
    .await
    .unwrap();
    caller
}

/// Gọi tool như `agent`. Với `report_review` của reviewer: dựng lượt reviewer giả đã chạy trong đúng việc (xem `reviewer_caller`)
/// nếu việc tồn tại, giống lượt thật được giao kèm tham số `workspace`.
pub(super) async fn tool(f: &Fixture, agent: &str, name: &str, args: Value) -> Result<String, String> {
    let existing = match args.get("workspace").and_then(Value::as_str) {
        Some(ws) if agent == "reviewer" && name == "report_review" => f.engine.workspace_by_name("coding", ws).await.unwrap().map(|w| w.name),
        _ => None,
    };
    let caller = match existing {
        Some(ws) => reviewer_caller(f, &ws, None).await,
        None => caller_of(agent),
    };
    tools::call(&f.engine, &caller, name, &args).await
}

pub(super) async fn commit_file(dir: &Path, file: &str, content: &str) {
    std::fs::write(dir.join(file), content).unwrap();
    git(dir, &["add", "-A"]).await;
    git(dir, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-m", &format!("sửa {file}")]).await;
}

/// Việc đã được coder làm (engine tự chạy test cho HEAD, xong khi `run_in_ws` trả về), reviewer duyệt và lead xin merge: trạng thái `ready`.
pub(super) async fn ready_ws(f: &Fixture, name: &str) -> WorkspaceRow {
    let ws = new_ws(f, name).await;
    let out = run_in_ws(f, "coder", name, "thêm b").await;
    assert_eq!(out.status, "done", "{:?}", out.error);
    tool(f, "reviewer", "report_review", json!({ "workspace": name, "approved": true, "summary": "ổn" })).await.unwrap();
    tool(f, "lead", "request_merge", json!({ "workspace": name, "summary": "xong" })).await.unwrap();
    let ws = reload(f, &ws.id).await;
    assert_eq!(ws.status, "ready");
    ws
}

/// Giả lập một lượt đang chạy gắn với việc: lượt con (`workspace_id`) hoặc lượt lead mở riêng (`lead_workspace_id`).
/// Đăng ký một lượt cha giả (dòng 'running' do test ghi) là đang chạy trong engine, như lượt cha thật: engine từ chối giao việc
/// cho lượt cha không còn chạy.
pub(super) fn register_active(e: &Engine, id: &str) {
    let task = tokio::spawn(std::future::pending::<()>());
    let (tx, _rx) = tokio::sync::watch::channel(false);
    e.active.lock().unwrap().insert(id.into(), ActiveRun { cancel: tx, abort: task.abort_handle(), grace: Duration::from_secs(1), signalled: false });
}

pub(super) async fn insert_running(e: &Engine, id: &str, ws: &WorkspaceRow, lead: bool) {
    let column = if lead { "lead_workspace_id" } else { "workspace_id" };
    sqlx::query(&format!(
        "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, {column}, status) \
         VALUES (?, 'coding', 'lead', 'claude-sdk', 'm', 'p', ?, ?, 'running')"
    ))
    .bind(id)
    .bind(&ws.path)
    .bind(&ws.id)
    .execute(e.pool())
    .await
    .unwrap();
}

pub(super) async fn set_run_done(e: &Engine, id: &str) {
    sqlx::query("UPDATE runs SET status = 'done' WHERE id = ?").bind(id).execute(e.pool()).await.unwrap();
}

pub(super) fn parse(out: &RunOutcome) -> Value {
    assert_eq!(out.status, "done", "{:?}", out.error);
    serde_json::from_str(out.result.as_deref().unwrap()).unwrap()
}

#[tokio::test]
async fn only_writers_commit_and_skipped_junk_is_reported() {
    let f = fixture("commit-writers").await;
    full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    let head0 = git(&wt, &["rev-parse", "HEAD"]).await;

    // Vai chỉ đọc làm rơi file: không commit, file ở lại chưa theo dõi.
    let scribe = run_in_ws(&f, "scribe", "viec-1", "x").await;
    assert_eq!(scribe.status, "done");
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]).await, head0, "lượt chỉ đọc không được commit");
    assert!(git(&wt, &["status", "--porcelain"]).await.contains("zz.txt"));
    let sha: Option<String> = sqlx::query_scalar("SELECT commit_sha FROM runs WHERE id = ?").bind(&scribe.run_id).fetch_one(f.engine.pool()).await.unwrap();
    assert!(sha.is_none());

    // Vai viết code commit; thư mục cài đặt mới không bị commit và được ghi chú vào kết quả.
    let coder = run_in_ws(&f, "coder", "viec-1", "thêm b RAC").await;
    assert_eq!(coder.status, "done", "{:?}", coder.error);
    let result = coder.result.unwrap();
    assert!(result.starts_with("đã thêm b.txt"), "{result}");
    assert!(result.contains("đã bỏ qua khi commit: node_modules/ (1 file)"), "{result}");
    let files = git(&wt, &["ls-tree", "-r", "--name-only", "HEAD"]).await;
    assert!(files.lines().any(|l| l == "b.txt") && !files.contains("node_modules"), "{files}");
    let sha: Option<String> = sqlx::query_scalar("SELECT commit_sha FROM runs WHERE id = ?").bind(&coder.run_id).fetch_one(f.engine.pool()).await.unwrap();
    assert!(sha.is_some());
}

#[tokio::test]
async fn commit_failure_fails_the_run_but_hooks_do_not() {
    let f = fixture("commit-fail").await;
    let repo = full_team(&f, "").await;
    std::fs::write(repo.join(".git/hooks/pre-commit"), "#!/bin/sh\necho hook chặn >&2\nexit 1\n").unwrap();

    let ok = new_ws(&f, "viec-1").await;
    let out = run_in_ws(&f, "coder", "viec-1", "x").await;
    assert_eq!(out.status, "done", "hook pre-commit không được chặn commit điểm kiểm: {:?}", out.error);
    assert_eq!(git(Path::new(&ok.path), &["status", "--porcelain"]).await, "");

    // index.lock còn đó: commit không thể thực hiện, lượt phải báo lỗi chứ không được im lặng.
    let bad = new_ws(&f, "viec-2").await;
    let gitdir = git(Path::new(&bad.path), &["rev-parse", "--absolute-git-dir"]).await;
    let lock = Path::new(&gitdir).join("index.lock");
    std::fs::write(&lock, "").unwrap();
    let out = run_in_ws(&f, "coder", "viec-2", "KHONG_BAO").await;
    assert_eq!(out.status, "error");
    assert!(out.error.as_deref().unwrap().starts_with("không commit được thay đổi:"), "{:?}", out.error);
    assert_eq!(out.result.as_deref(), Some("đã thêm b.txt"), "kết quả của agent được giữ");
    let row = f.engine.get_run(&out.run_id).await.unwrap().unwrap().run;
    assert_eq!((row.status.as_str(), row.result.as_deref()), ("error", Some("đã thêm b.txt")));
    std::fs::remove_file(&lock).unwrap();
}

#[tokio::test]
async fn verdict_eligibility_rules() {
    let f = fixture("verdict-rules").await;
    full_team(&f, "").await;
    new_ws(&f, "viec-1").await;
    let review = |ok: bool| json!({ "workspace": "viec-1", "approved": ok, "summary": "đọc kỹ" });

    // Kết quả test không còn do agent báo: tool `report_test_result` không còn trong danh sách tool, và gọi nó là lỗi.
    assert!(!tools::assignable_tool_names().contains(&"report_test_result".to_string()));
    let old = json!({ "workspace": "viec-1", "passed": true, "command": "node --test", "summary": "3 qua" });
    assert!(tool(&f, "tester", "report_test_result", old).await.is_err());

    // Review: vai chỉ đọc trong team; lead không tự duyệt khi team có vai review.
    assert!(tool(&f, "coder", "report_review", review(true)).await.unwrap_err().contains("có quyền sửa"));
    assert!(tool(&f, "tester", "report_review", review(true)).await.is_err());
    assert!(tool(&f, "lead", "report_review", review(true)).await.unwrap_err().contains("reviewer"));
    tool(&f, "reviewer", "report_review", review(false)).await.unwrap();

    // Thiếu hoặc sai tham số.
    let bad_bool = json!({ "workspace": "viec-1", "approved": "có", "summary": "x" });
    assert!(tool(&f, "reviewer", "report_review", bad_bool).await.unwrap_err().contains("'approved'"));
    assert!(tool(&f, "reviewer", "report_review", json!({ "workspace": "khong-co", "approved": true, "summary": "x" })).await.is_err());
    let mut not_allowed = caller_of("reviewer");
    not_allowed.allowed.clear();
    assert!(tools::call(&f.engine, &not_allowed, "report_review", &review(true)).await.unwrap_err().contains("không được dùng"));

    // Team không có vai chỉ đọc nào khác lead: lead được tự báo review.
    write_template(&f.root, "coding", "lead", &["coder", "tester"], "code");
    tool(&f, "lead", "report_review", review(true)).await.unwrap();
    assert!(tool(&f, "coder", "report_review", review(true)).await.is_err());

    // Việc đã merge hay huỷ không nhận thêm kết luận.
    sqlx::query("UPDATE workspaces SET status = 'discarded'").execute(f.engine.pool()).await.unwrap();
    write_template(&f.root, "coding", "lead", &["coder", "tester", "reviewer"], "code");
    assert!(tool(&f, "reviewer", "report_review", review(true)).await.unwrap_err().contains("đã discarded"));
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verdicts").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(n, 2, "chỉ các kết luận hợp lệ được lưu");
}

#[tokio::test]
async fn gate_names_every_missing_reason_and_clears_for_current_code() {
    let f = fixture("gate").await;
    full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    let reasons = |g: &Gate| g.missing.clone();

    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(!g.ok && g.test_required);
    for want in ["diff trống", "chưa có kết quả test cho bản code hiện tại", "chưa có review duyệt bản code hiện tại"] {
        assert!(g.missing.iter().any(|m| m == want), "thiếu '{want}' trong {:?}", g.missing);
    }
    assert!(g.test_run.is_none() && g.review.is_none());

    // Code đã commit; lượt sửa xong thì engine tự chạy test cho HEAD mới (project thử không có test nào: thoát 0).
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await.status, "done");
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(!g.missing.contains(&"diff trống".to_string()), "{:?}", g.missing);
    let t = g.test_run.as_ref().expect("engine phải đã chạy test cho HEAD");
    assert!(t.current && t.status == "passed" && t.new_failures.is_empty(), "{t:?}");
    assert!(!g.missing.iter().any(|m| m.contains("test")), "{:?}", g.missing);

    // Thay đổi chưa commit.
    std::fs::write(wt.join("tam.txt"), "x").unwrap();
    assert!(reasons(&f.engine.gate(&ws, None).await.unwrap()).contains(&"còn thay đổi chưa commit".to_string()));
    std::fs::remove_file(wt.join("tam.txt")).unwrap();
    // Rác mới trong thư mục build thì không tính là thay đổi.
    std::fs::create_dir_all(wt.join("node_modules/p")).unwrap();
    std::fs::write(wt.join("node_modules/p/i.js"), "x").unwrap();
    assert!(!reasons(&f.engine.gate(&ws, None).await.unwrap()).contains(&"còn thay đổi chưa commit".to_string()));

    // Test hỏng và review xin sửa, cùng áp dụng cho đúng bản code hiện tại.
    let head = git(&wt, &["rev-parse", "HEAD"]).await;
    super::lifecycle::put_test_run(&f, &ws, &head, "failed", &["src/a.test.js::sum adds"], &["src/b.test.js::sum subs"]).await;
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": false, "summary": "thiếu test" })).await.unwrap();
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(
        g.missing.contains(&"test HỎNG: 1 test mới hỏng, 1 test đang qua ở nhánh gốc nay biến mất".to_string())
            && g.missing.contains(&"reviewer yêu cầu sửa".to_string()),
        "{:?}",
        g.missing
    );
    let t = g.test_run.as_ref().unwrap();
    assert!(t.current && t.status == "failed" && t.new_failures == ["src/a.test.js::sum adds"] && t.blocking());

    // Lần chạy test lỗi (không chạy được) cũng chặn, với lý do riêng; đang chạy thì nói đang chạy.
    super::lifecycle::put_test_run(&f, &ws, &head, "error", &[], &[]).await;
    assert!(f.engine.gate(&ws, None).await.unwrap().missing.contains(&"không chạy được test (xem đầu ra test)".to_string()));
    sqlx::query("UPDATE test_runs SET status = 'running', finished_at = NULL WHERE id = (SELECT id FROM test_runs ORDER BY rowid DESC LIMIT 1)")
        .execute(f.engine.pool())
        .await
        .unwrap();
    assert!(f.engine.gate(&ws, None).await.unwrap().missing.contains(&"test đang chạy".to_string()));

    // Kết luận tốt: cổng qua; thông tin kết luận đủ.
    super::lifecycle::put_test_run(&f, &ws, &head, "passed", &[], &[]).await;
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(g.ok && g.missing.is_empty(), "{:?}", g.missing);
    let t = g.test_run.as_ref().unwrap();
    assert_eq!((t.status.as_str(), t.current, t.commit_sha.as_str(), t.report_format.as_deref()), ("passed", true, head.as_str(), Some("node-test")));
    let r = g.review.as_ref().unwrap();
    assert_eq!((r.passed, r.agent.as_str(), r.summary.as_str()), (true, "reviewer", "ổn"));

    // File chưa commit không đổi HEAD: kết quả vẫn áp dụng cho commit hiện tại, nhưng cổng chặn vì còn thay đổi chưa commit.
    assert_eq!(run_in_ws(&f, "scribe", "viec-1", "x").await.status, "done"); // làm rơi zz.txt chưa commit
    let g = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(!g.ok && g.test_run.as_ref().unwrap().current && g.review.as_ref().unwrap().current);
    assert_eq!(g.missing, vec!["còn thay đổi chưa commit".to_string()]);
    // Sửa code sau đó (commit mới): review cũ hết hiệu lực dù vẫn là "tốt"; engine đã chạy lại test cho HEAD mới.
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await.status, "done");
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(!g.ok && g.test_run.as_ref().unwrap().current && !g.review.as_ref().unwrap().current);
    assert!(!g.missing.contains(&"còn thay đổi chưa commit".to_string()), "{:?}", g.missing);
    assert_eq!(g.missing, vec!["chưa có review duyệt bản code hiện tại".to_string()]);
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "lại ổn" })).await.unwrap();
    assert!(f.engine.gate(&ws, None).await.unwrap().ok);

    // Test của HEAD cũ không tính cho HEAD mới.
    commit_file(&wt, "c.txt", "mới\n").await;
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(!g.test_run.as_ref().unwrap().current);
    assert!(g.missing.contains(&"chưa có kết quả test cho bản code hiện tại".to_string()), "{:?}", g.missing);

    // Lượt đang chạy tính vào cổng, trừ lượt của chính người gọi.
    f.engine.start_head_run(&ws.id).await.unwrap();
    f.engine.settle_tests().await;
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn nữa" })).await.unwrap();
    assert!(f.engine.gate(&ws, None).await.unwrap().ok);
    insert_running(&f.engine, "chay-1", &ws, false).await;
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert_eq!(g.missing, vec!["còn lượt đang chạy".to_string()]);
    assert!(f.engine.gate(&ws, Some("chay-1")).await.unwrap().ok);
    set_run_done(&f.engine, "chay-1").await;
    insert_running(&f.engine, "lead-1", &ws, true).await; // lượt lead mở riêng cho việc cũng tính
    assert!(f.engine.gate(&ws, None).await.unwrap().missing.contains(&"còn lượt đang chạy".to_string()));
    set_run_done(&f.engine, "lead-1").await;

    // Đang xung đột.
    sqlx::query("UPDATE workspaces SET conflict_files = '[\"a.txt\"]' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    let g = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(g.missing.contains(&"đang có xung đột chưa gỡ".to_string()));
    sqlx::query("UPDATE workspaces SET conflict_files = NULL WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();

    // Giao diện và tool list_workspaces cùng thấy cổng.
    let views = f.engine.list_workspace_views(Some("coding")).await.unwrap();
    let v = serde_json::to_value(&views[0]).unwrap();
    assert_eq!((v["mode"].as_str(), v["cleanup_pending"].as_bool(), v["running"].as_bool(), v["can_resume"].as_bool()), (Some("worktree"), Some(false), Some(false), Some(false)));
    assert!(v["conflict_files"].is_null());
    assert_eq!(v["gate"]["ok"], true);
    assert!(v["gate"]["test_run"]["current"].as_bool().unwrap() && v["gate"]["test_required"].as_bool().unwrap());
    assert_eq!(v["gate"]["test_run"]["status"], "passed");
    assert_eq!(v["name"], "viec-1", "WorkspaceRow được trải phẳng vào view");
    let listed: Vec<Value> = serde_json::from_str(&tool(&f, "lead", "list_workspaces", json!({})).await.unwrap()).unwrap();
    assert_eq!(listed[0]["gate"]["ok"], true);

    // Project không có lệnh test: không đòi kết quả test.
    write_project(&f.root, "coding", "repo = \"repo\"\nteams = [\"coding\"]\n");
    sqlx::query("DELETE FROM test_runs").execute(f.engine.pool()).await.unwrap();
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(g.ok && !g.test_required && g.test_run.is_none(), "{:?}", g.missing);
}

#[tokio::test]
async fn request_merge_is_refused_until_the_gate_passes() {
    let f = fixture("request-merge").await;
    full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let ask = || tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" }));

    // Chưa có thay đổi nào: request_merge tự chạy test cho HEAD (đang là commit gốc) rồi nêu mọi thứ còn thiếu.
    let err = ask().await.unwrap_err();
    assert!(err.contains("diff trống") && err.contains("chưa có review duyệt bản code hiện tại") && !err.contains("kết quả test"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");

    // Coder xong: engine tự chạy test, không agent nào phải báo; còn thiếu review.
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "x").await.status, "done");
    let err = ask().await.unwrap_err();
    assert!(err.contains("chưa có review duyệt bản code hiện tại") && !err.contains("test"), "{err}");
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verdicts").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(n, 0);

    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();
    assert!(ask().await.unwrap().contains("chờ người dùng duyệt"));
    let ready = reload(&f, &ws.id).await;
    assert_eq!((ready.status.as_str(), ready.summary.as_deref()), ("ready", Some("xong")));

    // Lượt khác còn chạy trong việc: chưa xin merge được (lượt của chính lead thì không tính).
    sqlx::query("UPDATE workspaces SET status = 'open' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    insert_running(&f.engine, "chay-1", &ws, false).await;
    assert!(ask().await.unwrap_err().contains("còn lượt đang chạy"));
    insert_running(&f.engine, "run-lead", &ws, true).await;
    set_run_done(&f.engine, "chay-1").await;
    ask().await.unwrap(); // `run-lead` là lượt của chính caller
}

#[tokio::test]
async fn review_rounds_are_enforced_per_lead_turn() {
    let f = fixture("rounds").await;
    full_team(&f, "").await;
    std::fs::write(
        f.root.join("teams/coding.toml"),
        "name = \"coding\"\nlead = \"lead\"\nmembers = [\"coder\", \"scribe\"]\nkind = \"code\"\nmax_review_rounds = 1\n",
    )
    .unwrap();
    let ws = new_ws(&f, "viec-1").await;
    insert_running(&f.engine, "lead-run", &ws, true).await;
    register_active(&f.engine, "lead-run");
    let mut lead = caller_of("lead");
    lead.run_id = "lead-run".into();
    let assign = |agent: &str, lead: Caller| {
        let engine = f.engine.clone();
        let args = json!({ "agent": agent, "task": "KHONG_BAO làm", "workspace": "viec-1" });
        async move { tools::call(&engine, &lead, "assign_task", &args).await }
    };
    let finish = |res: String| {
        let engine = f.engine.clone();
        async move {
            let id = serde_json::from_str::<Value>(&res).unwrap()["run_id"].as_str().unwrap().to_string();
            engine.wait_for(&id, Duration::from_secs(60)).await.unwrap().unwrap()
        }
    };

    assert_eq!(finish(assign("coder", lead.clone()).await.unwrap()).await.status, "done"); // lần làm đầu
    assert_eq!(finish(assign("coder", lead.clone()).await.unwrap()).await.status, "done"); // vòng sửa 1
    let err = assign("coder", lead.clone()).await.unwrap_err();
    assert_eq!(err, "đã hết số vòng sửa (1); dừng và báo người dùng còn vướng gì");
    // Vai không viết code không bị giới hạn.
    assert_eq!(finish(assign("scribe", lead.clone()).await.unwrap()).await.status, "done");
    assert_eq!(finish(assign("scribe", lead.clone()).await.unwrap()).await.status, "done");

    // Lượt lead mới đếm lại từ đầu.
    insert_running(&f.engine, "lead-run-2", &ws, true).await;
    register_active(&f.engine, "lead-run-2");
    lead.run_id = "lead-run-2".into();
    assert_eq!(finish(assign("coder", lead).await.unwrap()).await.status, "done");
}

#[tokio::test]
async fn merge_is_saved_before_cleanup_and_cleanup_can_be_retried() {
    let f = fixture("merge-cleanup").await;
    let repo = full_team(&f, "").await;
    let ws = ready_ws(&f, "viec-1").await;
    // Một worktree khác giữ nhánh việc: xoá nhánh sẽ lỗi sau khi worktree việc đã đi.
    let holder = f.root.join("giu-nhanh");
    git(&repo, &["worktree", "add", "-f", &holder.to_string_lossy(), &ws.branch]).await;

    let merged = f.engine.merge_workspace(&ws.id, false).await.unwrap();
    assert_eq!(merged.status, "merged");
    assert!(merged.merge_commit.is_some() && merged.cleanup_pending, "merge đã ghi dù dọn lỗi: {merged:?}");
    let stored = reload(&f, &ws.id).await;
    assert_eq!((stored.status.as_str(), stored.cleanup_pending), ("merged", true));
    assert!(repo.join("b.txt").exists());
    assert!(!Path::new(&ws.path).exists());
    assert!(!git(&repo, &["branch", "--list", &ws.branch]).await.is_empty(), "nhánh còn vì bị giữ");

    let err = f.engine.cleanup_workspace(&ws.id).await.unwrap_err().to_string();
    assert!(err.contains("chưa dọn được"), "{err}");
    assert!(reload(&f, &ws.id).await.cleanup_pending);

    git(&repo, &["worktree", "remove", "--force", &holder.to_string_lossy()]).await;
    let cleaned = f.engine.cleanup_workspace(&ws.id).await.unwrap();
    assert!(!cleaned.cleanup_pending && cleaned.status == "merged");
    assert!(git(&repo, &["branch", "--list", &ws.branch]).await.is_empty());
    assert!(f.engine.cleanup_workspace(&ws.id).await.is_ok(), "không còn gì để dọn: không lỗi");
    assert!(f.events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Workspace(w) if w.status == "merged" && w.cleanup_pending)));
    // Việc đang mở thì không có gì để dọn.
    let open = new_ws(&f, "viec-2").await;
    assert!(f.engine.cleanup_workspace(&open.id).await.is_err());
}

#[tokio::test]
async fn branch_already_in_base_is_marked_merged_without_a_new_commit() {
    let f = fixture("already-merged").await;
    let repo = full_team(&f, "").await;
    let ws = ready_ws(&f, "viec-1").await;
    git(&repo, &["merge", "--no-ff", "-m", "merge tay", &ws.branch]).await; // người dùng đã merge bằng tay
    let before = git(&repo, &["rev-list", "--count", "main"]).await;

    let merged = f.engine.merge_workspace(&ws.id, false).await.unwrap();
    assert_eq!(merged.status, "merged");
    assert!(merged.merge_commit.is_none(), "không bịa commit merge");
    assert!(!merged.cleanup_pending);
    assert_eq!(git(&repo, &["rev-list", "--count", "main"]).await, before, "không merge lại");
    assert!(!Path::new(&ws.path).exists());
}

#[tokio::test]
async fn merge_refusals_and_force() {
    let f = fixture("merge-rules").await;
    let repo = full_team(&f, "").await;

    // Việc còn mở: không merge, trừ khi ép.
    let open = new_ws(&f, "dang-lam").await;
    let err = f.engine.merge_workspace(&open.id, false).await.unwrap_err().to_string();
    assert!(err.contains("chưa xin merge"), "{err}");

    // Việc đã xin merge nhưng còn file chưa commit: cổng chặn, ép thì qua.
    let ws = ready_ws(&f, "viec-1").await;
    std::fs::write(Path::new(&ws.path).join("tam.txt"), "chưa commit").unwrap();
    let err = f.engine.merge_workspace(&ws.id, false).await.unwrap_err().to_string();
    assert!(err.contains("còn thay đổi chưa commit") && !err.contains("chưa có kết quả test"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "ready");

    // Lượt đang chạy: không merge, kể cả ép.
    insert_running(&f.engine, "chay-1", &ws, false).await;
    assert!(f.engine.merge_workspace(&ws.id, true).await.unwrap_err().to_string().contains("đang chạy"));
    set_run_done(&f.engine, "chay-1").await;

    let merged = f.engine.merge_workspace(&ws.id, true).await.unwrap();
    assert_eq!(merged.status, "merged");
    assert!(repo.join("b.txt").exists() && !repo.join("tam.txt").exists(), "chỉ phần đã commit được merge");
    assert!(f.engine.merge_workspace(&ws.id, true).await.is_err(), "đã merge thì không merge lại");

    // Ép merge việc đang mở (nhánh chưa có commit riêng): ghi merged, không bịa commit.
    let forced = f.engine.merge_workspace(&open.id, true).await.unwrap();
    assert_eq!((forced.status.as_str(), forced.merge_commit.as_deref()), ("merged", None));
}

#[tokio::test]
async fn discard_stops_running_lead_and_children_before_removing() {
    let f = fixture("discard-running").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);

    // Lượt con chạy lâu trong việc, và lượt lead (có lượt con của nó) mở riêng cho việc.
    let slow = f
        .engine
        .start_run(StartRun { agent: "slow".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: Some("viec-1".into()) })
        .await
        .unwrap();
    let lead = f
        .engine
        .spawn_run_with(
            StartRun { agent: "waiter".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None },
            None,
            RunExtras { lead_workspace: Some(ws.id.clone()), ..Default::default() },
        )
        .await
        .unwrap();
    let (pid_in_task, pid_in_repo) = (wt.join("grandchild.pid"), repo.join("grandchild.pid"));
    wait_until(|| pid_in_task.exists() && pid_in_repo.exists(), "hai lượt chạy lâu đã khởi động").await;
    let pids: Vec<u32> = [&pid_in_task, &pid_in_repo].iter().map(|p| std::fs::read_to_string(p).unwrap().trim().parse().unwrap()).collect();
    assert!(f.engine.workspace_running(&ws.id, None).await.unwrap() >= 2);
    assert!(f.engine.merge_workspace(&ws.id, true).await.is_err());

    let discarded = f.engine.discard_workspace(&ws.id).await.unwrap();
    assert_eq!(discarded.status, "discarded");
    assert!(!discarded.cleanup_pending, "dọn xong: {discarded:?}");
    assert!(!wt.exists());
    assert!(git(&repo, &["branch", "--list", &ws.branch]).await.is_empty());
    assert_eq!(f.engine.workspace_running(&ws.id, None).await.unwrap(), 0);
    // Lượt con của waiter không gắn với việc nên không được chờ; cho nó thời gian ghi trạng thái.
    for _ in 0..100 {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE status = 'running'").fetch_one(f.engine.pool()).await.unwrap();
        if n == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let statuses: Vec<(String, String)> = sqlx::query_as("SELECT agent, status FROM runs ORDER BY started_at").fetch_all(f.engine.pool()).await.unwrap();
    assert!(statuses.iter().all(|(_, s)| s == "cancelled"), "{statuses:?}");
    assert_eq!(statuses.len(), 3, "slow trong việc, waiter và slow con của nó");
    let _ = (slow, lead);
    for pid in pids {
        wait_until(|| !process_alive(pid), "tiến trình cháu bị tắt").await;
    }
    assert!(f.engine.discard_workspace(&ws.id).await.is_err(), "không huỷ lại việc đã huỷ");
}

#[tokio::test]
async fn check_merge_reports_clean_conflict_and_not_applicable() {
    let f = fixture("check-merge").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    commit_file(Path::new(&ws.path), "b.txt", "của việc\n").await;

    let check = f.engine.check_merge(&ws.id).await.unwrap();
    assert_eq!((check.state, check.files.is_empty(), check.error.is_none()), (MergeState::Clean, true, true));
    assert_eq!(serde_json::to_value(&check).unwrap()["state"], "clean");

    commit_file(&repo, "b.txt", "của gốc\n").await;
    let check = f.engine.check_merge(&ws.id).await.unwrap();
    assert_eq!((check.state, check.files.clone()), (MergeState::Conflict, vec!["b.txt".to_string()]));
    assert_eq!(serde_json::to_value(&check).unwrap()["state"], "conflict");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "", "kiểm merge không đụng repo");

    sqlx::query("UPDATE workspaces SET branch = 'studio/khong-co' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    let check = f.engine.check_merge(&ws.id).await.unwrap();
    assert_eq!(check.state, MergeState::Unknown);
    assert!(check.error.is_some());

    sqlx::query("UPDATE workspaces SET status = 'merged' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    let check = f.engine.check_merge(&ws.id).await.unwrap();
    assert_eq!(serde_json::to_value(&check).unwrap()["state"], "not_applicable");
}

#[tokio::test]
async fn sync_up_to_date_then_clean_merge_starts_recheck() {
    let f = fixture("sync-clean").await;
    let repo = full_team(&f, "").await;
    let ws = ready_ws(&f, "viec-1").await;

    let same = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!((same.state.as_str(), same.run_id.as_deref()), ("up_to_date", None));
    assert_eq!(reload(&f, &ws.id).await.status, "ready", "đã mới thì không đổi gì");

    commit_file(&repo, "c.txt", "của gốc\n").await;
    let main_tip = git(&repo, &["rev-parse", "main"]).await;
    let synced = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!(synced.state, "merged");
    let run_id = synced.run_id.expect("phải mở lượt kiểm lại");
    let after = reload(&f, &ws.id).await;
    assert_eq!((after.status.as_str(), after.base_commit.as_str()), ("open", main_tip.as_str()));
    assert!(after.conflict_files.is_none());
    assert!(Path::new(&ws.path).join("c.txt").exists());
    let diff = f.engine.workspace_diff(&ws.id).await.unwrap();
    assert!(diff.stat.contains("b.txt") && !diff.stat.contains("c.txt"), "diff chỉ còn phần của việc: {}", diff.stat);

    let out = f.engine.wait_for(&run_id, Duration::from_secs(60)).await.unwrap().unwrap();
    let r = parse(&out);
    let prompt = r["prompt"].as_str().unwrap();
    assert!(prompt.contains("KIỂM LẠI SAU CẬP NHẬT") && prompt.contains("Việc 'viec-1'"), "{prompt}");
    let tools = r["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t == "studio.assign_task") && tools.iter().any(|t| t == "studio.request_merge"));
    assert!(!tools.iter().any(|t| t == "studio.create_workspace"), "lượt kiểm lại không tạo việc mới");
    let linked: Option<String> = sqlx::query_scalar("SELECT lead_workspace_id FROM runs WHERE id = ?").bind(&run_id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(linked.as_deref(), Some(ws.id.as_str()));

    // Mã đã đổi nên review cũ hết hiệu lực (cổng đòi review lại) và engine tự chạy lại test cho HEAD mới.
    f.engine.settle_tests().await;
    let g = f.engine.gate(&after, None).await.unwrap();
    assert!(!g.ok && g.test_run.unwrap().current && !g.review.unwrap().current, "test chạy lại cho HEAD mới, review thì phải làm lại");
    assert_eq!(f.engine.sync_workspace(&ws.id).await.unwrap().state, "up_to_date");

    // Không cập nhật khi còn lượt chạy hoặc đã merge.
    insert_running(&f.engine, "chay-1", &ws, false).await;
    assert!(f.engine.sync_workspace(&ws.id).await.unwrap_err().to_string().contains("đang chạy"));
    set_run_done(&f.engine, "chay-1").await;
    sqlx::query("UPDATE workspaces SET status = 'merged' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    assert!(f.engine.sync_workspace(&ws.id).await.is_err());
}

#[tokio::test]
async fn sync_conflict_keeps_markers_and_commit_waits_until_resolved() {
    let f = fixture("sync-conflict").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "a.txt", "của việc\n").await;
    commit_file(&repo, "a.txt", "của gốc\n").await;
    let main_tip = git(&repo, &["rev-parse", "main"]).await;

    let synced = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!((synced.state.as_str(), synced.files.clone()), ("conflict", vec!["a.txt".to_string()]));
    let stored = reload(&f, &ws.id).await;
    assert_eq!(stored.conflict_files.as_ref().unwrap().0, vec!["a.txt"]);
    assert_eq!(stored.status, "open");
    assert_ne!(stored.base_commit, main_tip, "điểm tách chưa đổi khi còn xung đột");
    assert!(std::fs::read_to_string(wt.join("a.txt")).unwrap().contains("<<<<<<<"), "dấu xung đột được giữ lại");
    assert_eq!(serde_json::to_value(&stored).unwrap()["conflict_files"], json!(["a.txt"]));
    let g = f.engine.gate(&stored, None).await.unwrap();
    assert!(g.missing.contains(&"đang có xung đột chưa gỡ".to_string()));

    let out = f.engine.wait_for(synced.run_id.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();
    let prompt = parse(&out)["prompt"].as_str().unwrap().to_string();
    assert!(prompt.contains("GỠ XUNG ĐỘT") && prompt.contains("a.txt") && prompt.contains("không chạy git"), "{prompt}");

    // Không cập nhật chồng, không merge, khi xung đột chưa gỡ.
    assert!(f.engine.sync_workspace(&ws.id).await.unwrap_err().to_string().contains("xung đột"));
    assert!(f.engine.merge_workspace(&ws.id, true).await.unwrap_err().to_string().contains("xung đột"));

    // Coder làm xong mà còn dấu xung đột: không commit, lượt báo lỗi.
    let head = git(&wt, &["rev-parse", "HEAD"]).await;
    let out = run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await;
    assert_eq!(out.status, "error");
    assert!(out.error.as_deref().unwrap().contains("còn dấu xung đột trong: a.txt"), "{:?}", out.error);
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]).await, head);
    assert!(reload(&f, &ws.id).await.conflict_files.is_some());

    // Gỡ xong: commit của lượt kế tiếp kết thúc lần merge, xoá xung đột, đặt lại điểm tách.
    std::fs::write(wt.join("a.txt"), "của việc và của gốc\n").unwrap();
    let out = run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await;
    assert_eq!(out.status, "done", "{:?}", out.error);
    let after = reload(&f, &ws.id).await;
    assert!(after.conflict_files.is_none());
    assert_eq!(after.base_commit, main_tip);
    assert!(!studio_workspace::merge_in_progress(&wt).await.unwrap());
    let parents = git(&wt, &["rev-list", "--parents", "-n", "1", "HEAD"]).await;
    assert_eq!(parents.split_whitespace().count(), 3, "commit kết thúc merge có hai cha: {parents}");
    assert!(git(&wt, &["show", "HEAD:a.txt"]).await.contains("của việc và của gốc"));
    // Commit kết thúc lần merge có tiêu đề và thân riêng (không phải "<agent>: lượt chạy <id>").
    assert_eq!(git(&wt, &["log", "-1", "--format=%s"]).await, "Gộp main vào việc 'viec-1', gỡ xung đột");
    assert_eq!(git(&wt, &["log", "-1", "--format=%b"]).await, format!("Lượt chạy {} của coder", out.run_id));
    let g = f.engine.gate(&after, None).await.unwrap();
    assert!(!g.missing.contains(&"đang có xung đột chưa gỡ".to_string()) && !g.missing.contains(&"diff trống".to_string()), "{:?}", g.missing);
}

#[tokio::test]
async fn abort_sync_restores_the_worktree() {
    let f = fixture("abort-sync").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    assert!(f.engine.abort_sync(&ws.id).await.unwrap_err().to_string().contains("không có lần cập nhật"));
    commit_file(&wt, "a.txt", "của việc\n").await;
    commit_file(&repo, "a.txt", "của gốc\n").await;
    let synced = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!(synced.state, "conflict");
    f.engine.wait_for(synced.run_id.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();

    insert_running(&f.engine, "chay-1", &ws, false).await;
    assert!(f.engine.abort_sync(&ws.id).await.unwrap_err().to_string().contains("đang chạy"));
    set_run_done(&f.engine, "chay-1").await;

    let row = f.engine.abort_sync(&ws.id).await.unwrap();
    assert!(row.conflict_files.is_none() && row.status == "open");
    assert!(!studio_workspace::merge_in_progress(&wt).await.unwrap());
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap().replace("\r\n", "\n"), "của việc\n");
    assert_eq!(git(&wt, &["status", "--porcelain"]).await, "");
    // Bấm lại lần nữa sau khi huỷ: nhánh gốc vẫn đi trước nên xung đột lại như cũ.
    let again = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!(again.state, "conflict");
    f.engine.wait_for(again.run_id.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();
}

/// Việc có kế hoạch đã duyệt (qua hội thoại), mở dở vì cổng chưa qua (team này có vai review nên lead không tự duyệt).
async fn planned_open_ws(f: &Fixture) -> (WorkspaceRow, String) {
    full_team(f, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    let first = chat(f, &conv.id, "thêm b.txt").await;
    assert_eq!(first["planError"], false, "{}", first["plan"]);
    let plan = f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.remove(0);
    let started = f.engine.approve_plan(&plan.id, "user").await.unwrap();
    let out = f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    let r = parse(&out);
    assert!(r["ready"].as_str().unwrap().contains("chưa xin merge được"), "{}", r["ready"]);
    let ws = f.engine.list_workspaces(Some("coding")).await.unwrap().remove(0);
    assert_eq!(ws.status, "open");
    let linked: Option<String> = sqlx::query_scalar("SELECT lead_workspace_id FROM runs WHERE id = ?").bind(&started.id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(linked.as_deref(), Some(ws.id.as_str()), "lượt thực hiện kế hoạch gắn với việc");
    (ws, conv.id)
}

#[tokio::test]
async fn resume_needs_open_idle_workspace_with_approved_plan() {
    let f = fixture("resume").await;
    let (ws, conv_id) = planned_open_ws(&f).await;
    let view = f.engine.workspace_view(ws.clone()).await.unwrap();
    assert!(view.can_resume && !view.running);

    // Điều kiện: đang chạy thì không; chờ merge thì không.
    insert_running(&f.engine, "chay-1", &ws, true).await;
    let view = f.engine.workspace_view(ws.clone()).await.unwrap();
    assert!(view.running && !view.can_resume);
    assert!(f.engine.resume_workspace(&ws.id).await.unwrap_err().to_string().contains("đang chạy"));
    set_run_done(&f.engine, "chay-1").await;
    sqlx::query("UPDATE workspaces SET status = 'ready' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    assert!(!f.engine.workspace_view(reload(&f, &ws.id).await).await.unwrap().can_resume);
    assert!(f.engine.resume_workspace(&ws.id).await.is_err());
    sqlx::query("UPDATE workspaces SET status = 'open' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();

    let session_before: Option<String> = sqlx::query_scalar("SELECT session_id FROM conversations WHERE id = ?").bind(&conv_id).fetch_one(f.engine.pool()).await.unwrap();
    let started = f.engine.resume_workspace(&ws.id).await.unwrap();
    let out = f.engine.wait_for(&started.run_id, Duration::from_secs(60)).await.unwrap().unwrap();
    let r = parse(&out);
    let prompt = r["prompt"].as_str().unwrap();
    assert!(prompt.contains("LÀM TIẾP"), "{prompt}");
    assert!(prompt.contains("chưa có review duyệt bản code hiện tại"), "kèm những gì cổng còn thiếu: {prompt}");
    assert!(prompt.contains("Thêm b.txt"), "kèm kế hoạch đã duyệt: {prompt}");
    assert_eq!(r["session"], json!({ "id": session_before.unwrap(), "resume": true }), "nối tiếp phiên của hội thoại");
    let (conv, turn): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT conversation_id, turn FROM runs WHERE id = ?").bind(&started.run_id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!((conv.as_deref(), turn.as_deref()), (Some(conv_id.as_str()), Some("execute")));

    // Việc không có kế hoạch đã duyệt thì không làm tiếp được.
    let bare = new_ws(&f, "khong-ke-hoach").await;
    assert!(!f.engine.workspace_view(bare.clone()).await.unwrap().can_resume);
    assert!(f.engine.resume_workspace(&bare.id).await.unwrap_err().to_string().contains("kế hoạch"));
}

/// Kế hoạch cũ có `mode: "direct"` vẫn đọc được và được duyệt như việc nhánh riêng: trường đó bị bỏ qua.
#[tokio::test]
async fn legacy_plan_with_direct_mode_is_approved_as_a_worktree_task() {
    let f = fixture("legacy-mode").await;
    full_team(&f, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;
    let plan = f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.remove(0);

    sqlx::query("UPDATE plans SET body = json_set(body, '$.mode', 'direct') WHERE id = ?").bind(&plan.id).execute(f.engine.pool()).await.unwrap();
    assert_eq!(f.engine.plan(&plan.id).await.unwrap().unwrap().body.mode.as_deref(), Some("direct"));
    let started = f.engine.approve_plan(&plan.id, "user").await.unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    let ws = &f.engine.list_workspaces(Some("coding")).await.unwrap()[0];
    assert_eq!(ws.mode, "worktree");
    assert_eq!(ws.branch, format!("studio/{}", ws.name));
    assert!(!std::path::Path::new(&ws.path).starts_with(f.root.join("repo")), "worktree nằm ngoài repo của người dùng");
}

#[tokio::test]
async fn execute_turn_tools_follow_who_may_review() {
    let f = fixture("execute-tools").await;
    full_team(&f, "").await;
    let with_reviewer = f.engine.team_template("coding").unwrap().unwrap();
    assert!(!f.engine.execute_tools(&with_reviewer).unwrap().contains(&"report_review"));
    write_template(&f.root, "coding", "lead", &["coder", "tester"], "code");
    let without = f.engine.team_template("coding").unwrap().unwrap();
    let tools = f.engine.execute_tools(&without).unwrap();
    assert!(tools.contains(&"report_review") && tools.contains(&"request_merge") && !tools.contains(&"create_workspace"));
}

#[tokio::test]
async fn startup_marks_finished_workspaces_that_still_have_a_folder() {
    let f = fixture("reconcile").await;
    let here = f.root.join("con-thu-muc");
    std::fs::create_dir_all(&here).unwrap();
    let insert = |id: &'static str, status: &'static str, path: String, mode: &'static str, pending: bool| {
        let engine = f.engine.clone();
        async move {
            sqlx::query(
                "INSERT INTO workspaces (id, team, name, branch, path, base_branch, base_commit, status, mode, cleanup_pending) \
                 VALUES (?, 'p', ?, ?, ?, 'main', 'abc', ?, ?, ?)",
            )
            .bind(id)
            .bind(id)
            .bind(format!("studio/{id}"))
            .bind(path)
            .bind(status)
            .bind(mode)
            .bind(pending)
            .execute(engine.pool())
            .await
            .unwrap();
        }
    };
    let here_s = here.to_string_lossy().to_string();
    let gone = f.root.join("da-mat").to_string_lossy().to_string();
    insert("merged-con", "merged", here_s.clone(), "worktree", false).await;
    insert("huy-con", "discarded", here_s.clone(), "worktree", false).await;
    insert("merged-mat", "merged", gone, "worktree", false).await;
    insert("dang-mo", "open", here_s.clone(), "worktree", false).await;
    insert("truc-tiep", "merged", here_s.clone(), "direct", false).await; // `path` là repo của người dùng: không bao giờ dọn
    insert("da-danh-dau", "merged", here_s, "worktree", true).await;

    let reopened = Engine::open(config(&f.root), Arc::new(|_| {})).await.unwrap();
    let flags: Vec<(String, bool)> = sqlx::query_as("SELECT id, cleanup_pending FROM workspaces ORDER BY id").fetch_all(reopened.pool()).await.unwrap();
    let flags: std::collections::BTreeMap<String, bool> = flags.into_iter().collect();
    let want: std::collections::BTreeMap<String, bool> =
        [("da-danh-dau", true), ("dang-mo", false), ("huy-con", true), ("merged-con", true), ("merged-mat", false), ("truc-tiep", false)]
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect();
    assert_eq!(flags, want);
    assert!(here.exists(), "đối chiếu không xoá gì");
}

#[test]
fn plan_mode_is_read_but_not_offered() {
    let mut body = json!({
        "title": "t", "goal": "g", "workspace": "ws", "steps": ["a"], "acceptance_criteria": ["b"], "risk_level": "low"
    });
    let parse = |v: &Value| serde_json::from_value::<conversations::PlanBody>(v.clone()).unwrap();
    assert!(parse(&body).mode.is_none());
    for ok in ["worktree", "direct"] {
        body["mode"] = ok.into();
        assert_eq!(parse(&body).mode.as_deref(), Some(ok));
    }
    // `propose_plan` không còn công bố trường mode cho agent (chỉ còn một cách làm: nhánh riêng).
    let defs = tools::definitions(&["propose_plan".to_string()]);
    assert!(defs[0]["inputSchema"]["properties"].get("mode").is_none());
    let assignable = tools::assignable_tool_names();
    assert!(!assignable.contains(&"report_test_result".to_string()) && assignable.contains(&"report_review".to_string()));
}

/// Nút Dừng: dừng mọi lượt đang chạy của việc (lead và lượt con) nhưng việc, worktree và thay đổi giữ nguyên.
#[tokio::test]
async fn stop_workspace_stops_runs_but_keeps_the_task() {
    let f = fixture("stop-running").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    assert!(f.engine.stop_workspace(&ws.id).await.unwrap_err().to_string().contains("việc 'viec-1' không có lượt nào đang chạy"));

    let slow = f
        .engine
        .start_run(StartRun { agent: "slow".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: Some("viec-1".into()) })
        .await
        .unwrap();
    let lead = f
        .engine
        .spawn_run_with(
            StartRun { agent: "waiter".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None },
            None,
            RunExtras { lead_workspace: Some(ws.id.clone()), ..Default::default() },
        )
        .await
        .unwrap();
    let (pid_in_task, pid_in_repo) = (wt.join("grandchild.pid"), repo.join("grandchild.pid"));
    wait_until(|| pid_in_task.exists() && pid_in_repo.exists(), "hai lượt chạy lâu đã khởi động").await;
    let pids: Vec<u32> = [&pid_in_task, &pid_in_repo].iter().map(|p| std::fs::read_to_string(p).unwrap().trim().parse().unwrap()).collect();
    assert!(f.engine.workspace_running(&ws.id, None).await.unwrap() >= 2);

    let view = f.engine.stop_workspace(&ws.id).await.unwrap();
    assert!(!view.running, "{view:?}");
    assert_eq!(f.engine.workspace_running(&ws.id, None).await.unwrap(), 0);
    assert_eq!(view.row.status, "open", "dừng không đổi trạng thái việc");
    assert!(wt.exists() && git(&repo, &["branch", "--list", &ws.branch]).await.contains(&ws.branch), "worktree và nhánh còn nguyên");
    let st: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?").bind(&slow.id).fetch_one(f.engine.pool()).await.unwrap();
    let lead_st: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?").bind(&lead.id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!((st.as_str(), lead_st.as_str()), ("cancelled", "cancelled"));
    for pid in pids {
        wait_until(|| !process_alive(pid), "tiến trình cháu bị tắt").await;
    }
    // Không còn lượt nào: bấm lại là lỗi; việc vẫn làm tiếp được bình thường.
    assert!(f.engine.stop_workspace(&ws.id).await.unwrap_err().to_string().contains("không có lượt nào đang chạy"));
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await.status, "done");
    // Việc đã huỷ thì không có gì để dừng.
    f.engine.discard_workspace(&ws.id).await.unwrap();
    assert!(f.engine.stop_workspace(&ws.id).await.is_err());
}

/// Commit điểm kiểm thường mang tiêu đề `<agent>: lượt chạy <id>`; commit kết thúc lần cập nhật từ nhánh gốc mang tiêu đề riêng.
#[tokio::test]
async fn ordinary_checkpoint_commit_keeps_the_agent_title() {
    let f = fixture("commit-title").await;
    full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let out = run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await;
    assert_eq!(out.status, "done", "{:?}", out.error);
    let wt = PathBuf::from(&ws.path);
    assert_eq!(git(&wt, &["log", "-1", "--format=%s"]).await, format!("coder: lượt chạy {}", out.run_id));
}

/// Agent `git add` file còn dấu xung đột: index không còn báo chưa gộp, nhưng mọi file trong `conflict_files` vẫn bị quét.
#[tokio::test]
async fn staged_conflict_file_with_markers_does_not_conclude_the_merge() {
    let f = fixture("sync-staged-markers").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "a.txt", "của việc\n").await;
    commit_file(&repo, "a.txt", "của gốc\n").await;
    let synced = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!(synced.state, "conflict");
    f.engine.wait_for(synced.run_id.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();
    let head = git(&wt, &["rev-parse", "HEAD"]).await;

    let out = run_in_ws(&f, "coder", "viec-1", "GIT_ADD KHONG_BAO").await;
    assert_eq!(git(&wt, &["diff", "--name-only", "--diff-filter=U"]).await, "", "agent đã stage file xung đột: index coi là đã gộp");
    assert!(std::fs::read_to_string(wt.join("a.txt")).unwrap().contains("<<<<<<<"));
    assert_eq!(out.status, "error", "{:?}", out.result);
    assert!(out.error.as_deref().unwrap().contains("còn dấu xung đột trong: a.txt"), "{:?}", out.error);
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]).await, head, "không commit");
    assert!(studio_workspace::merge_in_progress(&wt).await.unwrap(), "lần merge vẫn đang dở");
    assert_eq!(reload(&f, &ws.id).await.conflict_files.unwrap().0, vec!["a.txt"], "danh sách xung đột giữ nguyên");

    // Gỡ dấu xong thì commit kết thúc lần merge như bình thường.
    std::fs::write(wt.join("a.txt"), "gộp cả hai\n").unwrap();
    let out = run_in_ws(&f, "coder", "viec-1", "GIT_ADD KHONG_BAO").await;
    assert_eq!(out.status, "done", "{:?}", out.error);
    assert!(reload(&f, &ws.id).await.conflict_files.is_none());
    assert!(!studio_workspace::merge_in_progress(&wt).await.unwrap());
}

/// Review áp dụng cho đúng bản code lúc báo: đang có vai viết code (Write/Edit) trong việc thì từ chối; tester chạy song song thì không.
#[tokio::test]
async fn review_is_refused_only_while_a_code_writer_runs_in_the_task() {
    let f = fixture("review-while-writing").await;
    full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let review = json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" });
    let add_run = |id: &'static str, agent: &'static str| {
        let (engine, ws) = (f.engine.clone(), ws.clone());
        async move {
            sqlx::query(
                "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, workspace_id, status) \
                 VALUES (?, 'coding', ?, 'claude-sdk', 'm', 'p', ?, ?, 'running')",
            )
            .bind(id)
            .bind(agent)
            .bind(&ws.path)
            .bind(&ws.id)
            .execute(engine.pool())
            .await
            .unwrap();
        }
    };

    // Vai chỉ đọc đang chạy (chính reviewer, vai khác) không cản.
    add_run("chay-doc", "scribe").await;
    tool(&f, "reviewer", "report_review", review.clone()).await.unwrap();
    set_run_done(&f.engine, "chay-doc").await;

    // Vai viết code đang chạy: từ chối.
    add_run("chay-coder", "coder").await;
    let err = tool(&f, "reviewer", "report_review", review.clone()).await.unwrap_err();
    assert_eq!(err, "đang có coder sửa việc 'viec-1'; review lại sau khi lượt đó xong");
    set_run_done(&f.engine, "chay-coder").await;
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verdicts WHERE kind = 'review'").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(n, 1, "chỉ lần báo hợp lệ được lưu");
    // Tester (chỉ chạy lệnh) chạy song song với reviewer là luồng bình thường: không cản.
    add_run("chay-tester", "tester").await;
    tool(&f, "reviewer", "report_review", review.clone()).await.unwrap();
    set_run_done(&f.engine, "chay-tester").await;
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verdicts WHERE kind = 'review'").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(n, 2);
    tool(&f, "reviewer", "report_review", review).await.unwrap();
}

/// Không mô tả tool nào chứa hai dấu cách liền nhau (dấu vết của chuỗi dài bị nối sai khi viết trong mã nguồn).
#[test]
fn tool_descriptions_have_no_runs_of_spaces() {
    fn walk(v: &Value, path: &str, bad: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, child) in m {
                    walk(child, &format!("{path}.{k}"), bad);
                }
            }
            Value::Array(a) => a.iter().enumerate().for_each(|(i, child)| walk(child, &format!("{path}[{i}]"), bad)),
            Value::String(s) if s.contains("  ") => bad.push(format!("{path}: {s}")),
            _ => {}
        }
    }
    let all: Vec<String> = tools::assignable_tool_names().into_iter().chain(["propose_plan".to_string()]).collect();
    let defs = tools::definitions(&all);
    assert!(defs.len() >= 10, "phải duyệt đủ mọi tool, chỉ có {}", defs.len());
    let mut bad = Vec::new();
    for d in &defs {
        walk(d, d["name"].as_str().unwrap(), &mut bad);
    }
    assert!(bad.is_empty(), "mô tả có ≥2 dấu cách liền nhau:\n{}", bad.join("\n"));
}

/// Agent tự `git commit` kết thúc lần merge khi file còn dấu xung đột: checkpoint không còn gì để commit, nhưng `conflict_files`
/// chỉ được xoá khi mọi file trong đó sạch dấu, bất kể ai commit.
#[tokio::test]
async fn agent_self_commit_with_markers_keeps_conflict_files_until_clean() {
    let f = fixture("sync-self-commit").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "a.txt", "của việc\n").await;
    commit_file(&repo, "a.txt", "của gốc\n").await;
    let synced = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!(synced.state, "conflict");
    f.engine.wait_for(synced.run_id.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();

    let out = run_in_ws(&f, "coder", "viec-1", "SELF_COMMIT KHONG_BAO").await;
    assert!(!studio_workspace::merge_in_progress(&wt).await.unwrap(), "agent đã kết thúc lần merge");
    assert!(git(&wt, &["show", "HEAD:a.txt"]).await.contains("<<<<<<<"), "commit mang theo dấu xung đột");
    assert_eq!(out.status, "error", "{:?}", out.result);
    let err = out.error.as_deref().unwrap();
    assert!(err.contains("lần gộp đã được kết thúc nhưng còn dấu xung đột trong: a.txt; cần gỡ tiếp"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.conflict_files.unwrap().0, vec!["a.txt"], "danh sách xung đột giữ nguyên");

    // Lượt kế tiếp gỡ dấu: danh sách được xoá và điểm tách đặt lại.
    std::fs::write(wt.join("a.txt"), "gộp cả hai\n").unwrap();
    let out = run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await;
    assert_eq!(out.status, "done", "{:?}", out.error);
    let after = reload(&f, &ws.id).await;
    assert!(after.conflict_files.is_none());
    assert_eq!(after.base_commit, git(&repo, &["rev-parse", "main"]).await);
}

/// Agent đã tự kết thúc lần merge: "Huỷ cập nhật" không được lặng lẽ bỏ danh sách xung đột khi dấu còn ở HEAD; sạch dấu thì chốt như sau một lượt.
#[tokio::test]
async fn abort_sync_after_the_agent_concluded_the_merge_checks_the_markers() {
    let f = fixture("abort-after-self-commit").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "a.txt", "của việc").await;
    commit_file(&repo, "a.txt", "của gốc").await;
    let synced = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!(synced.state, "conflict");
    f.engine.wait_for(synced.run_id.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();
    let view = f.engine.workspace_view(reload(&f, &ws.id).await).await.unwrap();
    assert!(view.merge_in_progress, "đang giữa lần merge: được huỷ");

    let out = run_in_ws(&f, "coder", "viec-1", "SELF_COMMIT KHONG_BAO").await;
    assert_eq!(out.status, "error");
    let view = f.engine.workspace_view(reload(&f, &ws.id).await).await.unwrap();
    assert!(!view.merge_in_progress && view.row.conflict_files.is_some());

    // Còn dấu ở HEAD: từ chối, danh sách xung đột giữ nguyên, cổng vẫn báo xung đột.
    let err = f.engine.abort_sync(&ws.id).await.unwrap_err().to_string();
    assert_eq!(err, "lần gộp đã được kết thúc, không huỷ được; còn dấu xung đột trong: a.txt; giao team gỡ tiếp (Làm tiếp)");
    let still = reload(&f, &ws.id).await;
    assert_eq!(still.conflict_files.as_ref().unwrap().0, vec!["a.txt"]);
    assert!(f.engine.gate(&still, None).await.unwrap().missing.contains(&"đang có xung đột chưa gỡ".to_string()));

    // Dấu đã được gỡ (người dùng tự commit): huỷ cập nhật chốt, xoá danh sách và đặt lại điểm tách.
    commit_file(&wt, "a.txt", "gộp cả hai").await;
    let row = f.engine.abort_sync(&ws.id).await.unwrap();
    assert!(row.conflict_files.is_none());
    assert_eq!(row.base_commit, git(&repo, &["rev-parse", "main"]).await);
}

/// Merge giữ khoá của project từ đầu: chờ khoá (một thao tác khác của cùng project đang giữ, ví dụ merge chạy hook chậm) rồi kiểm lại mọi
/// điều kiện, nên một lượt chạy bắt đầu trong việc lúc Merge đang chờ làm Merge thất bại; worktree còn nguyên.
#[tokio::test]
async fn merge_waits_for_the_lock_and_rechecks_running_runs() {
    let f = fixture("merge-race").await;
    full_team(&f, "").await;
    let wt = new_ws(&f, "viec-wt").await;
    let guard = f.engine.project_lock("coding").await;

    // Lượt chạy chậm bắt đầu trong việc (xếp hàng chờ khoá), rồi Merge bấm sau đó (cũng chờ khoá, đứng sau).
    let engine = f.engine.clone();
    let start = tokio::spawn(async move {
        engine
            .start_run(StartRun { agent: "slow".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: Some("viec-wt".into()) })
            .await
            .map(|r| r.id)
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!start.is_finished(), "lượt chạy phải đang chờ khoá");
    let engine = f.engine.clone();
    let wt_id = wt.id.clone();
    let merge = tokio::spawn(async move { engine.merge_workspace(&wt_id, true).await.map(|w| w.status) });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!merge.is_finished(), "merge phải đang chờ khoá");
    drop(guard);

    let run_id = start.await.unwrap().expect("lượt chạy bắt đầu được (việc vẫn mở)");
    let err = merge.await.unwrap().unwrap_err().to_string();
    assert!(err.contains("đang chạy"), "{err}");
    assert!(Path::new(&wt.path).exists(), "worktree còn nguyên dưới lượt đang chạy");
    assert_eq!(reload(&f, &wt.id).await.status, "open");
    let _ = run_id;
    f.engine.stop_workspace(&wt.id).await.unwrap();
}

/// Khoá theo project: project B không phải chờ khi project A đang giữ khoá; cùng project thì tuần tự.
#[tokio::test]
async fn project_locks_isolate_projects_but_serialize_one_project() {
    let f = fixture("project-lock").await;
    let guard_a = f.engine.project_lock("a").await;
    // Cùng project: phải chờ.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), f.engine.project_lock("a")).await.is_err(),
        "cùng project phải chờ khoá"
    );
    // Project khác: có khoá ngay.
    let guard_b = tokio::time::timeout(Duration::from_secs(2), f.engine.project_lock("b")).await.expect("project B không được chờ project A");
    drop(guard_b);
    // Nhả khoá A thì lần chờ sau lấy được ngay.
    drop(guard_a);
    tokio::time::timeout(Duration::from_secs(2), f.engine.project_lock("a")).await.expect("khoá A đã được nhả");
}
