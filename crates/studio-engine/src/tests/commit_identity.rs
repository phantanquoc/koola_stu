//! Test danh tính theo commit: kết luận review gắn với mã commit, `head_at_start` của lượt chạy, cổng "đã commit hết",
//! khoá theo project, việc cũ chế độ sửa trực tiếp chỉ còn là lịch sử, và migration 009.

use super::lifecycle::{caller_of, commit_file, full_team, new_ws, ready_ws, reload, reviewer_caller, run_in_ws, tool};
use super::*;

async fn head_of(ws: &WorkspaceRow) -> String {
    git(Path::new(&ws.path), &["rev-parse", "HEAD"]).await
}

fn review(ws: &str, ok: bool) -> Value {
    json!({ "workspace": ws, "approved": ok, "summary": "đọc kỹ" })
}

async fn count_verdicts(f: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM verdicts").fetch_one(f.engine.pool()).await.unwrap()
}

/// Lượt chạy trong việc ghi `head_at_start` là HEAD của worktree lúc bắt đầu; lượt không có việc ghi NULL.
#[tokio::test]
async fn runs_record_the_head_they_started_from() {
    let f = fixture("head-at-start").await;
    full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let before = head_of(&ws).await;
    assert_eq!(before, ws.base_commit);

    let out = run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await;
    assert_eq!(out.status, "done", "{:?}", out.error);
    let started: Option<String> = sqlx::query_scalar("SELECT head_at_start FROM runs WHERE id = ?").bind(&out.run_id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(started.as_deref(), Some(before.as_str()));
    let after = head_of(&ws).await;
    assert_ne!(after, before, "lượt coder đã tạo một commit mới");

    // Lượt kế tiếp bắt đầu ở commit mới.
    let out = run_in_ws(&f, "scribe", "viec-1", "x").await;
    let started: Option<String> = sqlx::query_scalar("SELECT head_at_start FROM runs WHERE id = ?").bind(&out.run_id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(started.as_deref(), Some(after.as_str()));

    // Lượt không gắn việc: NULL.
    let started = f
        .engine
        .start_run(StartRun { agent: "lead".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: None })
        .await
        .unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap();
    let none: Option<String> = sqlx::query_scalar("SELECT head_at_start FROM runs WHERE id = ?").bind(&started.id).fetch_one(f.engine.pool()).await.unwrap();
    assert!(none.is_none());
}

/// Review của lượt con gắn với `head_at_start`; commit mới trong lúc review thì bị từ chối và không ghi dòng nào.
#[tokio::test]
async fn review_binds_to_the_commit_and_is_refused_when_head_moved() {
    let f = fixture("review-commit").await;
    full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await.status, "done");
    let wt = PathBuf::from(&ws.path);
    let a = head_of(&ws).await;

    // Reviewer bắt đầu ở A, code không đổi: kết luận gắn với A (cả `commit_sha` lẫn cột `tree` cũ).
    let reviewer = reviewer_caller(&f, "viec-1", None).await;
    tools::call(&f.engine, &reviewer, "report_review", &review("viec-1", true)).await.unwrap();
    let (sha, tree): (Option<String>, String) =
        sqlx::query_as("SELECT commit_sha, tree FROM verdicts WHERE workspace_id = ?").bind(&ws.id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!((sha.as_deref(), tree.as_str()), (Some(a.as_str()), a.as_str()));

    // Reviewer bắt đầu ở A, coder commit B trong cùng việc, rồi reviewer báo: từ chối, không ghi thêm.
    let stale = reviewer_caller(&f, "viec-1", Some(&a)).await;
    commit_file(&wt, "c.txt", "ba\n").await;
    let b = head_of(&ws).await;
    assert_ne!(a, b);
    let err = tools::call(&f.engine, &stale, "report_review", &review("viec-1", true)).await.unwrap_err();
    assert!(err.contains("đã đổi") && err.contains("review lại"), "{err}");
    assert_eq!(count_verdicts(&f).await, 1, "không ghi kết luận cho bản code đã cũ");

    // Verdict cũ gắn với A không còn hiệu lực ở B.
    let g = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(!g.review.as_ref().unwrap().current);
    assert!(g.missing.contains(&"chưa có review duyệt bản code hiện tại".to_string()), "{:?}", g.missing);

    // Reviewer bắt đầu ở B: gắn với B, cổng thấy kết luận còn hiệu lực.
    let fresh = reviewer_caller(&f, "viec-1", None).await;
    tools::call(&f.engine, &fresh, "report_review", &review("viec-1", true)).await.unwrap();
    let g = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(g.review.as_ref().unwrap().current && g.review.as_ref().unwrap().passed);

    // Không có file tạm nào của dấu vân tay cũ trong thư mục git.
    let git_dir = PathBuf::from(git(&wt, &["rev-parse", "--absolute-git-dir"]).await);
    let leftovers: Vec<_> = std::fs::read_dir(&git_dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("studio-fp")).collect();
    assert!(leftovers.is_empty(), "không còn index tạm: {leftovers:?}");
}

/// Lượt review không gắn việc, hoặc gắn việc khác, bị từ chối với lời nhắc giao kèm tham số `workspace`.
#[tokio::test]
async fn review_is_refused_for_a_reviewer_without_the_workspace() {
    let f = fixture("review-no-ws").await;
    full_team(&f, "").await;
    new_ws(&f, "viec-1").await;
    new_ws(&f, "viec-2").await;
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await.status, "done");

    // Lượt không có dòng `runs` gắn việc nào.
    let err = tool_as(&f, caller_of("reviewer"), review("viec-1", true)).await.unwrap_err();
    assert!(err.contains("workspace 'viec-1'"), "{err}");

    // Lượt có dòng `runs` nhưng không có việc.
    let mut loose = caller_of("reviewer");
    loose.run_id = "run-khong-viec".into();
    sqlx::query(
        "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, status) VALUES (?, 'coding', 'reviewer', 'claude-sdk', 'm', 'p', '.', 'done')",
    )
    .bind(&loose.run_id)
    .execute(f.engine.pool())
    .await
    .unwrap();
    let err = tool_as(&f, loose, review("viec-1", true)).await.unwrap_err();
    assert!(err.contains("workspace 'viec-1'"), "{err}");

    // Lượt gắn việc khác.
    let other = reviewer_caller(&f, "viec-2", None).await;
    let err = tool_as(&f, other, review("viec-1", true)).await.unwrap_err();
    assert!(err.contains("thuộc việc khác"), "{err}");

    // Lượt gắn việc nhưng thiếu `head_at_start` (dòng cũ): không biết bản code nào, từ chối.
    let mut unknown = caller_of("reviewer");
    unknown.run_id = "run-cu".into();
    let ws = f.engine.workspace_by_name("coding", "viec-1").await.unwrap().unwrap();
    sqlx::query(
        "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, workspace_id, status) VALUES (?, 'coding', 'reviewer', 'claude-sdk', 'm', 'p', ?, ?, 'done')",
    )
    .bind(&unknown.run_id)
    .bind(&ws.path)
    .bind(&ws.id)
    .execute(f.engine.pool())
    .await
    .unwrap();
    assert!(tool_as(&f, unknown, review("viec-1", true)).await.is_err());
    assert_eq!(count_verdicts(&f).await, 0, "không dòng nào được ghi");
}

async fn tool_as(f: &Fixture, caller: Caller, args: Value) -> Result<String, String> {
    tools::call(&f.engine, &caller, "report_review", &args).await
}

/// Team không có vai chỉ đọc: lead tự duyệt, gắn với HEAD lúc báo.
#[tokio::test]
async fn lead_self_review_binds_the_current_head() {
    let f = fixture("lead-review").await;
    full_team(&f, "").await;
    write_template(&f.root, "coding", "lead", &["coder", "tester"], "code");
    let ws = new_ws(&f, "viec-1").await;
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await.status, "done");
    let head = head_of(&ws).await;

    tool(&f, "lead", "report_review", review("viec-1", true)).await.unwrap();
    let sha: Option<String> = sqlx::query_scalar("SELECT commit_sha FROM verdicts WHERE workspace_id = ?").bind(&ws.id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(sha.as_deref(), Some(head.as_str()));

    // Commit mới: lần tự duyệt sau gắn với HEAD mới.
    commit_file(Path::new(&ws.path), "c.txt", "ba\n").await;
    tool(&f, "lead", "report_review", review("viec-1", true)).await.unwrap();
    let newest: Option<String> =
        sqlx::query_scalar("SELECT commit_sha FROM verdicts WHERE workspace_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 1")
            .bind(&ws.id)
            .fetch_one(f.engine.pool())
            .await
            .unwrap();
    assert_eq!(newest.as_deref(), Some(head_of(&ws).await.as_str()));
}

/// Cổng: file đã theo dõi bị sửa chưa commit thì chặn; file chỉ để trên máy (`copy_files`) thì không.
#[tokio::test]
async fn gate_blocks_on_uncommitted_tracked_change_but_not_on_copy_files() {
    let f = fixture("gate-uncommitted").await;
    let repo = full_team(&f, "copy_files = [\".env\"]\n").await;
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    let ws = ready_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    let uncommitted = "còn thay đổi chưa commit".to_string();
    assert!(f.engine.gate(&ws, None).await.unwrap().ok, "việc đã sẵn sàng: cổng qua");

    // `.env` (copy_files) bị sửa và file untracked chỉ để trên máy: không chặn, kể cả khi `.env` đã được theo dõi sai.
    std::fs::write(wt.join(".env"), "SECRET=2\n").unwrap();
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(g.ok && !g.missing.contains(&uncommitted), "{:?}", g.missing);

    // File đã theo dõi bị sửa mà chưa commit: chặn, và kết luận vẫn áp dụng cho commit hiện tại.
    std::fs::write(wt.join("a.txt"), "đã sửa\n").unwrap();
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(!g.ok && g.missing == vec![uncommitted.clone()], "{:?}", g.missing);
    assert!(g.review.as_ref().unwrap().current && g.test_run.as_ref().unwrap().current);
    git(&wt, &["checkout", "--", "a.txt"]).await;
    assert!(f.engine.gate(&ws, None).await.unwrap().ok);

    // Đã stage mà chưa commit cũng tính.
    std::fs::write(wt.join("moi.txt"), "x\n").unwrap();
    git(&wt, &["add", "moi.txt"]).await;
    assert_eq!(f.engine.gate(&ws, None).await.unwrap().missing, vec![uncommitted]);
}

/// Kết luận cũ (NULL `commit_sha`, ghi trước migration 009) không bao giờ tính là còn hiệu lực.
#[tokio::test]
async fn legacy_verdict_without_commit_sha_never_counts() {
    let f = fixture("legacy-verdict").await;
    full_team(&f, "").await;
    write_template(&f.root, "coding", "lead", &["coder", "tester"], "code");
    let ws = new_ws(&f, "viec-1").await;
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await.status, "done");
    let head = head_of(&ws).await;
    // Kết luận kiểu cũ: `tree` có giá trị (kể cả trùng HEAD) nhưng `commit_sha` NULL.
    sqlx::query(
        "INSERT INTO verdicts (id, workspace_id, kind, passed, summary, agent, run_id, tree) VALUES ('v-cu', ?, 'review', 1, 'cũ', 'lead', 'r', ?)",
    )
    .bind(&ws.id)
    .bind(&head)
    .execute(f.engine.pool())
    .await
    .unwrap();
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(!g.review.as_ref().unwrap().current);
    assert!(g.missing.contains(&"chưa có review duyệt bản code hiện tại".to_string()), "{:?}", g.missing);
}

/// Reviewer (chỉ đọc) chạy trong việc đã xin merge thì việc vẫn `ready`; coder bắt đầu thì việc mở lại.
#[tokio::test]
async fn reviewer_keeps_a_ready_task_ready_and_coder_reopens_it() {
    let f = fixture("ready-reopen").await;
    full_team(&f, "").await;
    let ws = ready_ws(&f, "viec-1").await;
    assert_eq!(ws.status, "ready");

    // `scribe` là vai chỉ đọc như reviewer.
    assert_eq!(run_in_ws(&f, "scribe", "viec-1", "x").await.status, "done");
    assert_eq!(reload(&f, &ws.id).await.status, "ready", "vai chỉ đọc không mở lại việc");

    assert_eq!(run_in_ws(&f, "coder", "viec-1", "KHONG_BAO").await.status, "done");
    assert_eq!(reload(&f, &ws.id).await.status, "open", "vai có quyền sửa mở lại việc");
}

/// Hai project không chờ nhau: merge của project B xong ngay khi project A đang giữ khoá; cùng project thì chờ.
#[tokio::test]
async fn merge_in_another_project_is_not_blocked_by_a_held_project_lock() {
    let f = fixture("lock-isolation").await;
    full_team(&f, "").await;
    let a = new_ws(&f, "viec-a").await;
    let (b, _) = f.engine.create_workspace("t", "viec-b", None, None, None).await.unwrap();
    assert_eq!((a.team.as_str(), b.team.as_str()), ("coding", "t"));

    let guard = f.engine.project_lock("coding").await;
    let engine = f.engine.clone();
    let a_id = a.id.clone();
    let merge_a = tokio::spawn(async move { engine.merge_workspace(&a_id, true).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!merge_a.is_finished(), "merge cùng project phải chờ khoá");

    let merged_b = tokio::time::timeout(Duration::from_secs(20), f.engine.merge_workspace(&b.id, true))
        .await
        .expect("project B không được chờ khoá của project A")
        .unwrap();
    assert_eq!(merged_b.status, "merged");
    assert!(!merge_a.is_finished(), "project A vẫn đang chờ");

    drop(guard);
    let merged_a = tokio::time::timeout(Duration::from_secs(20), merge_a).await.expect("merge A chạy tiếp khi khoá được nhả").unwrap().unwrap();
    assert_eq!(merged_a.status, "merged");
}

/// Việc cũ chế độ sửa trực tiếp chỉ còn là lịch sử: mọi thao tác bị từ chối và không chạy git ở `path` của nó (repo của người dùng).
#[tokio::test]
async fn legacy_direct_rows_are_refused_everywhere_and_never_touch_the_user_repo() {
    let f = fixture("legacy-direct").await;
    let repo = full_team(&f, "").await;
    let head_before = git(&repo, &["rev-parse", "HEAD"]).await;
    std::fs::write(repo.join("cua-nguoi-dung.txt"), "chưa commit của người dùng\n").unwrap();
    std::fs::write(repo.join("a.txt"), "người dùng đang sửa\n").unwrap();
    for (id, team, status) in [("truc-tiep-1", "coding", "open"), ("truc-tiep-2", "t", "ready"), ("truc-tiep-3", "coding", "merged")] {
        sqlx::query(
            "INSERT INTO workspaces (id, team, name, branch, path, base_branch, base_commit, status, mode, cleanup_pending) \
             VALUES (?, ?, ?, 'main', ?, 'main', ?, ?, 'direct', 1)",
        )
        .bind(id)
        .bind(team)
        .bind(id)
        .bind(repo.to_string_lossy().to_string())
        .bind(&head_before)
        .bind(status)
        .execute(f.engine.pool())
        .await
        .unwrap();
    }

    for id in ["truc-tiep-1", "truc-tiep-2", "truc-tiep-3"] {
        let legacy = |e: String| assert!(e.contains("việc sửa trực tiếp cũ"), "{id}: {e}");
        legacy(f.engine.merge_workspace(id, true).await.unwrap_err().to_string());
        legacy(f.engine.discard_workspace(id).await.unwrap_err().to_string());
        legacy(f.engine.cleanup_workspace(id).await.unwrap_err().to_string());
        legacy(f.engine.resume_workspace(id).await.unwrap_err().to_string());
        legacy(f.engine.sync_workspace(id).await.unwrap_err().to_string());
        legacy(f.engine.abort_sync(id).await.unwrap_err().to_string());
        legacy(f.engine.stop_workspace(id).await.unwrap_err().to_string());
        legacy(f.engine.workspace_diff(id).await.unwrap_err().to_string());
        assert_eq!(f.engine.check_merge(id).await.unwrap().state, MergeState::NotApplicable);
        let view = f.engine.workspace_view(f.engine.workspace(id).await.unwrap().unwrap()).await.unwrap();
        assert!(!view.can_resume && !view.merge_in_progress && view.gate.missing.is_empty() && !view.gate.ok);
    }
    // Giao việc vào một việc cũ cũng bị từ chối.
    let started = f
        .engine
        .start_run(StartRun { agent: "coder".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: Some("truc-tiep-1".into()) })
        .await;
    assert!(started.unwrap_err().to_string().contains("việc sửa trực tiếp cũ"));

    // Khởi động lại: đối chiếu bỏ qua mọi dòng direct (không đánh dấu dọn).
    let reopened = Engine::open(config(&f.root), Arc::new(|_| {})).await.unwrap();
    let pending: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workspaces WHERE id = 'truc-tiep-3' AND cleanup_pending = 1").fetch_one(reopened.pool()).await.unwrap();
    assert_eq!(pending, 1, "cờ giữ nguyên, không có lệnh dọn nào chạy");

    // Repo của người dùng còn nguyên: HEAD, nhánh, file chưa commit và file đã sửa.
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).await, head_before);
    assert_eq!(git(&repo, &["branch", "--show-current"]).await, "main");
    assert_eq!(std::fs::read_to_string(repo.join("cua-nguoi-dung.txt")).unwrap(), "chưa commit của người dùng\n");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "người dùng đang sửa\n");
    assert!(repo.join(".git").exists());
    for id in ["truc-tiep-1", "truc-tiep-2"] {
        let status: String = sqlx::query_scalar("SELECT status FROM workspaces WHERE id = ?").bind(id).fetch_one(f.engine.pool()).await.unwrap();
        assert!(status == "open" || status == "ready", "trạng thái không bị đổi bởi thao tác bị từ chối: {status}");
    }
}

/// Migration 009: việc direct còn mở hoặc chờ merge thành `discarded` kèm ghi chú; không đụng file nào, không đánh dấu dọn;
/// việc worktree và việc direct đã xong giữ nguyên.
#[tokio::test]
async fn migration_009_discards_open_direct_rows_without_touching_files() {
    const MIGRATION_009: &str = include_str!("../../../../migrations/20261208000009_commit_identity.sql");
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
    let all = sqlx::migrate!("../../migrations");
    for m in all.iter().filter(|m| m.version < 20261208000009) {
        sqlx::raw_sql(&m.sql).execute(&pool).await.unwrap();
    }
    let user_repo = std::env::temp_dir().join(format!("studio-mig009-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&user_repo);
    std::fs::create_dir_all(&user_repo).unwrap();
    std::fs::write(user_repo.join("tep.txt"), "của người dùng\n").unwrap();
    let path = user_repo.to_string_lossy().to_string();

    // (id, mode, status, summary)
    let rows: [(&str, &str, &str, Option<&str>); 6] = [
        ("d-open", "direct", "open", None),
        ("d-ready", "direct", "ready", Some("đã xong 3 file")),
        ("d-merged", "direct", "merged", Some("đã commit")),
        ("d-discarded", "direct", "discarded", None),
        ("w-open", "worktree", "open", None),
        ("w-ready", "worktree", "ready", Some("chờ merge")),
    ];
    for (id, mode, status, summary) in rows {
        sqlx::query(
            "INSERT INTO workspaces (id, team, name, branch, path, base_branch, base_commit, status, mode, summary, cleanup_pending, updated_at) \
             VALUES (?, ?, ?, 'main', ?, 'main', 'abc', ?, ?, ?, 0, '2026-01-01T00:00:00.000Z')",
        )
        .bind(id)
        .bind(id)
        .bind(id)
        .bind(&path)
        .bind(status)
        .bind(mode)
        .bind(summary)
        .execute(&pool)
        .await
        .unwrap();
    }

    sqlx::raw_sql(MIGRATION_009).execute(&pool).await.unwrap();

    let got: Vec<(String, String, Option<String>, bool, String)> =
        sqlx::query_as("SELECT id, status, summary, cleanup_pending, updated_at FROM workspaces ORDER BY id").fetch_all(&pool).await.unwrap();
    let by_id: std::collections::HashMap<&str, &(String, String, Option<String>, bool, String)> = got.iter().map(|r| (r.0.as_str(), r)).collect();
    let note = |r: &(String, String, Option<String>, bool, String)| r.2.clone().unwrap_or_default().contains("Chế độ sửa trực tiếp đã bị gỡ");
    for id in ["d-open", "d-ready"] {
        let r = by_id[id];
        assert_eq!(r.1, "discarded", "{id}");
        assert!(note(r), "{id}: {:?}", r.2);
        assert!(!r.3, "{id}: không đánh dấu cần dọn (path là repo của người dùng)");
        assert_ne!(r.4, "2026-01-01T00:00:00.000Z", "{id}: updated_at được cập nhật");
    }
    assert!(by_id["d-ready"].2.as_deref().unwrap().starts_with("đã xong 3 file"), "giữ tóm tắt cũ và nối ghi chú");
    for id in ["d-merged", "d-discarded", "w-open", "w-ready"] {
        let r = by_id[id];
        assert!(!note(r), "{id} không đổi ghi chú");
        assert_eq!(r.4, "2026-01-01T00:00:00.000Z", "{id} không bị đụng");
    }
    assert_eq!((by_id["w-open"].1.as_str(), by_id["w-ready"].1.as_str(), by_id["d-merged"].1.as_str()), ("open", "ready", "merged"));
    // Cột mới có mặt và mặc định NULL.
    let cols: (Option<String>, Option<String>) = {
        sqlx::query("INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree) VALUES ('r', 'p', 'a', 'x', 'm', 'p', '.')").execute(&pool).await.unwrap();
        sqlx::query_as("SELECT head_at_start, (SELECT commit_sha FROM verdicts LIMIT 1) FROM runs").fetch_one(&pool).await.unwrap()
    };
    assert_eq!(cols, (None, None));
    // Không file nào của người dùng bị đụng.
    assert_eq!(std::fs::read_to_string(user_repo.join("tep.txt")).unwrap(), "của người dùng\n");
    let _ = std::fs::remove_dir_all(&user_repo);
}
