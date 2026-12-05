//! Test chế độ sửa trực tiếp: duyệt kế hoạch (điều kiện, snapshot, tự duyệt nấc 2), lượt chạy trong repo của người dùng,
//! diff, tập thay đổi, cổng, Commit, Bỏ thay đổi, vòng đời, cây tệp. Dùng repo git tạm và runner giả.

use super::lifecycle::{full_team, insert_running, new_ws, parse, ready_ws, reload, run_in_ws, set_run_done, tool};
use super::*;

/// Mở một việc sửa trực tiếp trên project `coding` (qua cùng đường mà duyệt kế hoạch dùng).
async fn direct_ws(f: &Fixture, name: &str) -> WorkspaceRow {
    let project = f.engine.project("coding").unwrap().unwrap();
    let template = f.engine.team_template("coding").unwrap().unwrap();
    f.engine.create_direct_workspace(&project, &template, name, None).await.unwrap()
}

/// Lượt của coder trong việc sửa trực tiếp; `what` chứa các cờ của runner giả (SUA_A, XOA_A, TAO_THU_MUC, KHONG_BAO).
async fn coder_in(f: &Fixture, ws: &str, what: &str) -> RunOutcome {
    let out = run_in_ws(f, "coder", ws, &format!("WS={ws} {what}")).await;
    assert_eq!(out.status, "done", "{:?}", out.error);
    out
}

/// Hội thoại với một kế hoạch đang chờ duyệt (việc `them-b`; thêm `MODE_DIRECT` vào lời nhắn để lead đề xuất direct).
async fn proposed_plan(f: &Fixture, text: &str) -> PlanRow {
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    let first = chat(f, &conv.id, text).await;
    assert_eq!(first["planError"], false, "{}", first["plan"]);
    f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.remove(0)
}

fn same_dir(a: &str, b: &Path) -> bool {
    std::fs::canonicalize(a).unwrap() == std::fs::canonicalize(b).unwrap()
}

async fn assert_no_workspaces(f: &Fixture) {
    assert!(f.engine.list_workspaces(Some("coding")).await.unwrap().is_empty(), "chưa tạo việc nào");
}

/// Kế hoạch được duyệt ở chế độ sửa trực tiếp: lead và coder chạy ngay trong repo, không commit tự động, cờ git chỉ đọc tới runner,
/// cổng qua, rồi người dùng Commit đúng các file của việc (không file chưa theo dõi có sẵn của họ).
#[tokio::test]
async fn direct_plan_runs_in_the_repo_and_commit_takes_only_the_change_set() {
    let f = fixture("direct-e2e").await;
    let repo = coding_team(&f, "").await;
    std::fs::write(repo.join("ghi-chu.txt"), "của tôi\n").unwrap(); // chưa theo dõi, có sẵn lúc duyệt
    let head0 = git(&repo, &["rev-parse", "HEAD"]).await;
    let plan = proposed_plan(&f, "thêm b.txt").await;

    let started = f.engine.approve_plan(&plan.id, "user", Some("direct")).await.unwrap();
    let out = f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    let r = parse(&out);
    assert_eq!(r["coder"], "done");
    assert!(r["ready"].as_str().unwrap().contains("Commit"), "{}", r["ready"]);

    let ws = f.engine.list_workspaces(Some("coding")).await.unwrap().remove(0);
    assert_eq!((ws.mode.as_str(), ws.status.as_str(), ws.name.as_str()), ("direct", "ready", "them-b"));
    assert_eq!((ws.branch.as_str(), ws.base_branch.as_str(), ws.base_commit.as_str()), ("main", "main", head0.as_str()));
    assert!(same_dir(&ws.path, &repo), "{} != {}", ws.path, repo.display());
    let scope = f.engine.direct_scope(&ws, Vec::new()).await.unwrap();
    assert_eq!(scope.snapshot, vec!["ghi-chu.txt"], "file có sẵn của người dùng được ghi lại");

    // Không commit tự động; coder chạy ngay trong repo với cờ git chỉ đọc; file nằm trong repo thật.
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).await, head0);
    let (cwd, sha, result, prompt): (String, Option<String>, String, String) =
        sqlx::query_as("SELECT worktree, commit_sha, result, prompt FROM runs WHERE agent = 'coder'").fetch_one(f.engine.pool()).await.unwrap();
    assert!(same_dir(&cwd, &repo) && sha.is_none(), "{cwd} {sha:?}");
    assert!(result.ends_with("[git chỉ đọc]"), "{result}");
    assert!(prompt.contains("SỬA TRỰC TIẾP") && prompt.contains("KHÔNG chạy lệnh git ghi") && prompt.contains("không commit"), "{prompt}");
    assert!(!prompt.contains("đã chạy sẵn"), "không có worktree để nói tới setup");
    let lead_prompt: String = sqlx::query_scalar("SELECT prompt FROM runs WHERE agent = 'lead' AND turn = 'execute'").fetch_one(f.engine.pool()).await.unwrap();
    assert!(lead_prompt.contains("CHẾ ĐỘ SỬA TRỰC TIẾP") && lead_prompt.contains("KHÔNG chạy lệnh git ghi"), "{lead_prompt}");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "?? b.txt\n?? ghi-chu.txt");

    // Tập thay đổi và diff không có file của người dùng; cổng qua.
    let changes = f.engine.direct_changes(&ws.id).await.unwrap();
    assert_eq!((changes.modified.len(), changes.deleted.len(), changes.created.as_slice()), (0, 0, &["b.txt".to_string()][..]));
    let diff = f.engine.workspace_diff(&ws.id).await.unwrap();
    assert!(diff.stat.contains("b.txt") && diff.patch.contains("+hai") && !diff.patch.contains("ghi-chu") && !diff.truncated, "{diff:?}");
    let view = f.engine.workspace_view(ws.clone()).await.unwrap();
    assert!(view.gate.ok, "{:?}", view.gate.missing);
    assert!(!view.gate.missing.iter().any(|m| m.contains("chưa commit")));

    // Commit: đúng b.txt; tiêu đề từ kế hoạch, thân từ tóm tắt; file của người dùng vẫn chưa theo dõi.
    let done = f.engine.commit_direct(&ws.id, false).await.unwrap();
    assert_eq!((done.status.as_str(), done.cleanup_pending), ("merged", false));
    assert_eq!(git(&repo, &["rev-parse", "--short", "HEAD"]).await, done.merge_commit.clone().unwrap());
    assert_eq!(git(&repo, &["log", "-1", "--format=%B"]).await, "Thêm b.txt (KOOLA_Studio)\n\nxong theo kế hoạch");
    assert_eq!(git(&repo, &["show", "--name-status", "--format=", "HEAD"]).await, "A\tb.txt");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "?? ghi-chu.txt");
    assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"]).await, "2");
    assert!(f.events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Workspace(w) if w.status == "merged" && w.mode == "direct")));
    assert!(f.engine.commit_direct(&ws.id, true).await.unwrap_err().to_string().contains("đã được merge"), "không commit lại");
}

/// Điều kiện duyệt: sai nhánh, file đã theo dõi đang đổi (liệt kê tối đa 10), đã có việc sửa trực tiếp khác, team báo cáo,
/// project không repo. Lỗi nào cũng gợi ý Nhánh riêng, kế hoạch giữ nguyên, chưa tạo việc.
#[tokio::test]
async fn direct_approval_preconditions() {
    let f = fixture("direct-pre").await;
    let repo = full_team(&f, "").await;
    let plan = proposed_plan(&f, "thêm b.txt").await;
    let direct = |plan_id: String| {
        let engine = f.engine.clone();
        async move { engine.approve_plan(&plan_id, "user", Some("direct")).await.unwrap_err().to_string() }
    };

    // Sai nhánh.
    git(&repo, &["checkout", "-b", "khac"]).await;
    let err = direct(plan.id.clone()).await;
    assert!(err.contains("repo đang ở nhánh khac, không phải nhánh gốc main") && err.contains("Nhánh riêng"), "{err}");
    git(&repo, &["checkout", "main"]).await;

    // File đã theo dõi đang đổi: liệt kê, tối đa 10.
    std::fs::write(repo.join("a.txt"), "đang sửa\n").unwrap();
    let err = direct(plan.id.clone()).await;
    assert!(err.contains("a.txt") && err.contains("chưa commit") && err.contains("Nhánh riêng"), "{err}");
    git(&repo, &["checkout", "--", "a.txt"]).await;
    for i in 0..12 {
        std::fs::write(repo.join(format!("f{i:02}.txt")), "x\n").unwrap();
    }
    git(&repo, &["add", "-A"]).await;
    git(&repo, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-m", "nhiều file"]).await;
    for i in 0..12 {
        std::fs::write(repo.join(format!("f{i:02}.txt")), "y\n").unwrap();
    }
    let err = direct(plan.id.clone()).await;
    assert!(err.contains("f09.txt") && !err.contains("f10.txt") && err.contains("và 2 file nữa"), "{err}");
    git(&repo, &["checkout", "--", "."]).await;

    // File chưa theo dõi thì không cản.
    std::fs::write(repo.join("khong-sao.txt"), "x\n").unwrap();
    assert_no_workspaces(&f).await;
    assert_eq!(f.engine.plan(&plan.id).await.unwrap().unwrap().status, "proposed");

    // Đã có việc sửa trực tiếp khác chưa Commit/Bỏ.
    let first = direct_ws(&f, "viec-1").await;
    let err = direct(plan.id.clone()).await;
    assert!(err.contains("đang có việc sửa trực tiếp 'viec-1' chưa Commit/Bỏ") && err.contains("Nhánh riêng"), "{err}");
    assert_eq!(f.engine.plan(&plan.id).await.unwrap().unwrap().status, "proposed");
    assert_eq!(f.engine.list_workspaces(Some("coding")).await.unwrap().len(), 1);
    // Bỏ việc đó thì duyệt được.
    f.engine.revert_direct(&first.id).await.unwrap();
    let started = f.engine.approve_plan(&plan.id, "user", Some("direct")).await.unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    assert_eq!(f.engine.list_workspaces(Some("coding")).await.unwrap()[0].mode, "direct");
    assert!(repo.join("khong-sao.txt").exists());
}

#[tokio::test]
async fn direct_is_refused_for_report_teams_and_projects_without_a_repo() {
    let f = fixture("direct-report").await;
    duo_project(&f).await;
    let conv = f.engine.create_conversation("duo", Some("bao-cao")).await.unwrap();
    chat(&f, &conv.id, "viết báo cáo").await;
    let plan = f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.remove(0);
    let err = f.engine.approve_plan(&plan.id, "user", Some("direct")).await.unwrap_err().to_string();
    assert!(err.contains("team báo cáo") && err.contains("Nhánh riêng"), "{err}");
    assert_eq!(f.engine.plan(&plan.id).await.unwrap().unwrap().status, "proposed");
    assert!(f.engine.list_workspaces(Some("duo")).await.unwrap().is_empty());

    let mut project = f.engine.project("duo").unwrap().unwrap();
    let template = f.engine.team_template("coding").unwrap().unwrap();
    project.repo = None;
    let err = f.engine.create_direct_workspace(&project, &template, "x", None).await.unwrap_err().to_string();
    assert!(err.contains("không có repo") && err.contains("Nhánh riêng"), "{err}");
}

/// Hai lần duyệt cùng lúc: chỉ một lần qua (khoá trong engine, chỉ mục duy nhất trong DB là chốt chặn cuối).
#[tokio::test]
async fn only_one_open_direct_task_per_project_even_when_racing() {
    let f = fixture("direct-race").await;
    full_team(&f, "").await;
    let project = f.engine.project("coding").unwrap().unwrap();
    let template = f.engine.team_template("coding").unwrap().unwrap();
    let (a, b) = tokio::join!(
        f.engine.create_direct_workspace(&project, &template, "viec-a", None),
        f.engine.create_direct_workspace(&project, &template, "viec-b", None)
    );
    assert_eq!(a.is_ok() as u8 + b.is_ok() as u8, 1, "{:?} / {:?}", a.as_ref().map(|w| &w.name), b.as_ref().map(|w| &w.name));
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workspaces WHERE mode = 'direct'").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(n, 1);
    // Chốt chặn của DB: chèn thẳng một việc direct thứ hai khi đã có việc mở là lỗi.
    let dup = sqlx::query(
        "INSERT INTO workspaces (id, team, name, branch, path, base_branch, base_commit, mode) VALUES ('x', 'coding', 'x', 'main', 'p', 'main', 'abc', 'direct')",
    )
    .execute(f.engine.pool())
    .await;
    assert!(dup.is_err());
}

/// Nấc tự động 2: dùng chế độ kế hoạch gợi ý; sửa trực tiếp không dùng được thì rơi về Nhánh riêng và nói cho lead biết.
#[tokio::test]
async fn autonomy_two_follows_the_plan_mode_and_falls_back_to_worktree() {
    let f = fixture("direct-auto").await;
    let repo = coding_team(&f, "autonomy = 2\n").await;

    async fn auto_done(f: &Fixture, conv: &str) -> PlanRow {
        let mut plan = None;
        for _ in 0..200 {
            let d = f.engine.conversation(conv).await.unwrap().unwrap();
            if let Some(p) = d.plans.last().filter(|p| p.execution_run.is_some()) {
                plan = Some(p.clone());
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let plan = plan.expect("kế hoạch phải tự được duyệt");
        let out = f.engine.wait_for(plan.execution_run.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();
        assert_eq!(out.status, "done", "{:?}", out.error);
        plan
    }

    // Kế hoạch gợi ý direct, repo sạch: làm trực tiếp.
    let conv1 = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv1.id, "thêm b.txt MODE_DIRECT").await;
    let plan1 = auto_done(&f, &conv1.id).await;
    assert_eq!(plan1.body.mode.as_deref(), Some("direct"));
    let ws1 = f.engine.workspace(plan1.workspace_id.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!((ws1.mode.as_str(), ws1.name.as_str()), ("direct", "them-b"));
    assert!(repo.join("b.txt").exists() && !Path::new(&ws1.path).join(".worktrees").exists());

    // Việc trực tiếp thứ nhất còn mở: kế hoạch direct thứ hai rơi về worktree, lead được báo lý do.
    let conv2 = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv2.id, "thêm c TEN_KHAC MODE_DIRECT").await;
    let plan2 = auto_done(&f, &conv2.id).await;
    let ws2 = f.engine.workspace(plan2.workspace_id.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!((ws2.mode.as_str(), ws2.name.as_str()), ("worktree", "them-c"));
    assert!(ws2.branch.starts_with("studio/") && Path::new(&ws2.path).join(".git").exists());
    let prompt: String = sqlx::query_scalar("SELECT prompt FROM runs WHERE id = ?").bind(plan2.execution_run.as_deref().unwrap()).fetch_one(f.engine.pool()).await.unwrap();
    assert!(prompt.contains("gợi ý sửa trực tiếp nhưng không dùng được lúc này"), "{prompt}");
    assert!(prompt.contains("đang có việc sửa trực tiếp 'them-b'"), "{prompt}");
    assert!(!prompt.contains("duyệt lại với Nhánh riêng"), "đã rơi về nhánh riêng nên không gợi ý nữa: {prompt}");
    assert!(!prompt.contains("CHẾ ĐỘ SỬA TRỰC TIẾP"));
}

/// Việc sửa trực tiếp có sẵn: người dùng chọn rõ chế độ khác thì không đổi giữa chừng; không chọn thì theo việc.
#[tokio::test]
async fn existing_workspace_keeps_its_mode() {
    let f = fixture("direct-existing").await;
    full_team(&f, "").await;
    let plan = proposed_plan(&f, "thêm b.txt").await;
    direct_ws(&f, "them-b").await; // trùng tên việc trong kế hoạch
    let err = f.engine.approve_plan(&plan.id, "user", Some("worktree")).await.unwrap_err().to_string();
    assert!(err.contains("đang làm ở chế độ sửa trực tiếp") && err.contains("không đổi chế độ"), "{err}");
    assert_eq!(f.engine.plan(&plan.id).await.unwrap().unwrap().status, "proposed");
    let started = f.engine.approve_plan(&plan.id, "user", None).await.unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    let prompt: String = sqlx::query_scalar("SELECT prompt FROM runs WHERE id = ?").bind(&started.id).fetch_one(f.engine.pool()).await.unwrap();
    assert!(prompt.contains("việc sửa trực tiếp có sẵn") && prompt.contains("CHẾ ĐỘ SỬA TRỰC TIẾP"), "{prompt}");
    let all = f.engine.list_workspaces(Some("coding")).await.unwrap();
    assert_eq!((all.len(), all[0].mode.as_str()), (1, "direct"), "duyệt kế hoạch làm tiếp (mode = None) không đổi chế độ của việc");
}

/// Lượt chạy trong việc sửa trực tiếp: một người viết mỗi lúc, không đổi nhánh giữa chừng, không commit.
#[tokio::test]
async fn direct_runs_keep_the_single_writer_rule_and_need_the_base_branch() {
    let f = fixture("direct-runs").await;
    let repo = full_team(&f, "").await;
    let ws = direct_ws(&f, "viec-1").await;
    let head0 = git(&repo, &["rev-parse", "HEAD"]).await;

    sqlx::query(
        "INSERT INTO runs (id, team, agent, runtime, model, prompt, worktree, workspace_id, status) \
         VALUES ('r1', 'coding', 'coder', 'claude-sdk', 'm', 'p', ?, ?, 'running')",
    )
    .bind(&ws.path)
    .bind(&ws.id)
    .execute(f.engine.pool())
    .await
    .unwrap();
    let start = |agent: &str| {
        let engine = f.engine.clone();
        let agent = agent.to_string();
        async move {
            engine
                .start_run(StartRun { agent, prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: Some("viec-1".into()) })
                .await
        }
    };
    let err = start("tester").await.unwrap_err();
    assert!(format!("{err:#}").contains("đang có coder sửa"), "{err:#}");
    let reader = start("scribe").await.unwrap(); // vai chỉ đọc chạy song song được
    f.engine.wait_for(&reader.id, Duration::from_secs(60)).await.unwrap().unwrap();
    set_run_done(&f.engine, "r1").await;

    git(&repo, &["checkout", "-b", "khac"]).await;
    let err = format!("{:#}", start("coder").await.unwrap_err());
    assert!(err.contains("không phải nhánh main") && err.contains("viec-1"), "{err}");
    git(&repo, &["checkout", "main"]).await;

    let out = coder_in(&f, "viec-1", "KHONG_BAO").await;
    assert!(out.result.unwrap().ends_with("[git chỉ đọc]"));
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).await, head0, "không commit tự động");
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE commit_sha IS NOT NULL").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(n, 0);
    // Lượt chạy của việc worktree thì không có cờ.
    let wt = new_ws(&f, "viec-wt").await;
    assert!(!run_in_ws(&f, "coder", "viec-wt", "x").await.result.unwrap().contains("git chỉ đọc"));
    assert_ne!(wt.mode, "direct");
}

/// Diff, tập thay đổi, dấu vân tay và cổng của việc sửa trực tiếp.
#[tokio::test]
async fn direct_diff_changes_and_gate() {
    let f = fixture("direct-gate").await;
    let repo = full_team(&f, "").await;
    std::fs::write(repo.join("ghi-chu.txt"), "của tôi\n").unwrap();
    let ws = direct_ws(&f, "viec-1").await;

    // Chưa làm gì: không có "chưa commit", có "diff trống".
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(g.missing.contains(&"diff trống".to_string()) && !g.ok, "{:?}", g.missing);
    assert!(f.engine.direct_changes(&ws.id).await.unwrap().is_empty());
    assert!(f.engine.workspace_diff(&ws.id).await.unwrap().stat.is_empty());

    coder_in(&f, "viec-1", "KHONG_BAO SUA_A TAO_THU_MUC").await;
    std::fs::create_dir_all(repo.join("node_modules/p")).unwrap();
    std::fs::write(repo.join("node_modules/p/i.js"), "x").unwrap(); // rác không tính
    let ch = f.engine.direct_changes(&ws.id).await.unwrap();
    assert_eq!((ch.modified.as_slice(), ch.deleted.len()), (&["a.txt".to_string()][..], 0));
    assert_eq!(ch.created, vec!["b.txt", "moi/sau/c.txt"]);
    let diff = f.engine.workspace_diff(&ws.id).await.unwrap();
    for want in ["a.txt", "b.txt", "moi/sau/c.txt"] {
        assert!(diff.stat.contains(want), "{want}: {}", diff.stat);
    }
    assert!(diff.patch.contains("+đã sửa") && diff.patch.contains("+hai") && diff.patch.contains("new file mode"), "{}", diff.patch);
    assert!(!diff.patch.contains("ghi-chu") && !diff.patch.contains("node_modules"));

    // Cổng: thay đổi chưa commit là bình thường; còn thiếu test và review.
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(!g.missing.iter().any(|m| m.contains("chưa commit") || m == "diff trống"), "{:?}", g.missing);
    assert!(g.missing.contains(&"chưa có kết quả test cho bản code hiện tại".to_string()));
    tool(&f, "tester", "report_test_result", json!({ "workspace": "viec-1", "passed": true, "command": "node --test", "summary": "qua" })).await.unwrap();
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();
    assert!(f.engine.gate(&ws, None).await.unwrap().ok);

    // File của người dùng và rác đổi thì kết luận vẫn đúng; code của việc đổi thì hết hiệu lực.
    std::fs::write(repo.join("ghi-chu.txt"), "tôi sửa tiếp\n").unwrap();
    std::fs::write(repo.join("node_modules/p/j.js"), "y").unwrap();
    assert!(f.engine.gate(&ws, None).await.unwrap().ok);
    std::fs::write(repo.join("b.txt"), "hai, đổi\n").unwrap();
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(!g.ok && !g.test.unwrap().current && !g.review.unwrap().current);
    tool(&f, "tester", "report_test_result", json!({ "workspace": "viec-1", "passed": true, "command": "node --test", "summary": "lại qua" })).await.unwrap();
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "lại ổn" })).await.unwrap();
    assert!(f.engine.gate(&ws, None).await.unwrap().ok);

    // request_merge qua cổng; việc ở trạng thái ready.
    let ready = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.unwrap();
    assert!(ready.contains("sửa trực tiếp") && ready.contains("Commit"), "{ready}");
    assert_eq!(reload(&f, &ws.id).await.status, "ready");
    let listed: Vec<Value> = serde_json::from_str(&tool(&f, "lead", "list_workspaces", json!({})).await.unwrap()).unwrap();
    assert_eq!((listed[0]["mode"].as_str(), listed[0]["gate"]["ok"].as_bool()), (Some("direct"), Some(true)));

    // Người dùng tự commit hoặc đổi nhánh: cổng nói rõ.
    git(&repo, &["checkout", "-b", "khac"]).await;
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(g.missing.iter().any(|m| m.contains("repo đã đổi nhánh hoặc có commit mới")), "{:?}", g.missing);
}

/// Chỉ `git add` một file có sẵn của người dùng (không có thay đổi của việc): tập thay đổi vẫn rỗng, cổng báo "diff trống",
/// request_merge bị từ chối và dấu vân tay không đổi.
#[tokio::test]
async fn staging_only_a_snapshot_file_leaves_the_change_set_empty() {
    let f = fixture("direct-snapshot-gate").await;
    let repo = full_team(&f, "").await;
    std::fs::write(repo.join("notes.md"), "v1\n").unwrap();
    let ws = direct_ws(&f, "viec-1").await;
    let scope = f.engine.direct_scope(&ws, Vec::new()).await.unwrap();
    let before = studio_workspace::direct_fingerprint(&repo, &scope).await.unwrap();

    git(&repo, &["add", "notes.md"]).await;
    std::fs::write(repo.join("notes.md"), "v2\n").unwrap();
    assert_eq!(studio_workspace::direct_fingerprint(&repo, &scope).await.unwrap(), before);
    assert!(f.engine.direct_changes(&ws.id).await.unwrap().is_empty());
    assert!(f.engine.workspace_diff(&ws.id).await.unwrap().stat.is_empty());
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(g.missing.contains(&"diff trống".to_string()) && !g.ok, "{:?}", g.missing);
    assert!(tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.is_err());
    assert_eq!(reload(&f, &ws.id).await.status, "open");
}

/// Commit: từ chối khi còn lượt chạy, repo đã đổi, cổng chưa qua (trừ ép), hook từ chối; commit đúng tập thay đổi.
#[tokio::test]
async fn commit_direct_rules() {
    let f = fixture("direct-commit").await;
    let repo = full_team(&f, "").await;
    std::fs::write(repo.join("ghi-chu.txt"), "của tôi\n").unwrap();
    let head0 = git(&repo, &["rev-parse", "HEAD"]).await;
    let ws = direct_ws(&f, "viec-1").await;

    // Không có thay đổi: cổng chặn, ép cũng không commit được.
    let err = f.engine.commit_direct(&ws.id, false).await.unwrap_err().to_string();
    assert!(err.contains("diff trống"), "{err}");
    assert!(f.engine.commit_direct(&ws.id, true).await.unwrap_err().to_string().contains("không có thay đổi"));

    coder_in(&f, "viec-1", "KHONG_BAO SUA_A TAO_THU_MUC").await;
    std::fs::create_dir_all(repo.join("dist")).unwrap();
    std::fs::write(repo.join("dist/o.js"), "x").unwrap();

    // Cổng chưa qua: liệt kê; còn lượt chạy thì từ chối kể cả ép.
    let err = f.engine.commit_direct(&ws.id, false).await.unwrap_err().to_string();
    assert!(err.contains("chưa commit được việc 'viec-1'") && err.contains("chưa có kết quả test") && err.contains("chưa có review"), "{err}");
    insert_running(&f.engine, "chay-1", &ws, false).await;
    assert!(f.engine.commit_direct(&ws.id, true).await.unwrap_err().to_string().contains("đang chạy"));
    set_run_done(&f.engine, "chay-1").await;

    // Hook từ chối: lỗi mang đầu ra của hook, việc vẫn mở, file và index như cũ.
    std::fs::write(repo.join(".git/hooks/pre-commit"), "#!/bin/sh\necho hook chặn commit >&2\nexit 1\n").unwrap();
    let err = f.engine.commit_direct(&ws.id, true).await.unwrap_err().to_string();
    assert!(err.contains("hook chặn commit"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]).await, "");
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).await, head0);
    assert!(repo.join("b.txt").exists() && repo.join("moi/sau/c.txt").exists());
    std::fs::remove_file(repo.join(".git/hooks/pre-commit")).unwrap();

    // Người dùng đổi nhánh hoặc tự commit trong lúc việc chạy.
    git(&repo, &["checkout", "-b", "khac"]).await;
    let err = f.engine.commit_direct(&ws.id, true).await.unwrap_err().to_string();
    assert!(err.contains("bạn đã commit/đổi nhánh trong lúc việc chạy") && err.contains("Bỏ hoặc commit tay"), "{err}");
    git(&repo, &["checkout", "main"]).await;

    // Ép qua cổng: commit đúng tập (không ghi-chu.txt, không dist/), danh tính của người dùng, tiêu đề theo tên việc (chưa có kế hoạch).
    let done = f.engine.commit_direct(&ws.id, true).await.unwrap();
    assert_eq!(done.status, "merged");
    assert_eq!(git(&repo, &["show", "--name-status", "--format=", "HEAD"]).await, "M\ta.txt\nA\tb.txt\nA\tmoi/sau/c.txt");
    assert_eq!(git(&repo, &["log", "-1", "--format=%an <%ae>|%s"]).await, "Dev <dev@example.com>|viec-1 (KOOLA_Studio)");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "?? dist/\n?? ghi-chu.txt");
    assert_ne!(git(&repo, &["rev-parse", "HEAD"]).await, head0);
    // Việc worktree không phải đối tượng của lệnh này.
    let wt = new_ws(&f, "viec-wt").await;
    assert!(f.engine.commit_direct(&wt.id, true).await.unwrap_err().to_string().contains("không phải việc sửa trực tiếp"));
    assert!(f.engine.direct_changes(&wt.id).await.is_err());
    assert!(f.engine.revert_direct(&wt.id).await.is_err());
}

#[tokio::test]
async fn commit_direct_refuses_when_the_user_committed_meanwhile() {
    let f = fixture("direct-moved").await;
    let repo = full_team(&f, "").await;
    let ws = direct_ws(&f, "viec-1").await;
    coder_in(&f, "viec-1", "KHONG_BAO SUA_A").await;
    git(&repo, &["add", "a.txt"]).await;
    git(&repo, &["commit", "-m", "tự commit a"]).await;
    let err = f.engine.commit_direct(&ws.id, true).await.unwrap_err().to_string();
    assert!(err.contains("bạn đã commit/đổi nhánh"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    // Bỏ thay đổi vẫn dùng được và không lùi commit của người dùng.
    let view = f.engine.workspace_view(reload(&f, &ws.id).await).await.unwrap();
    assert!(view.gate.missing.iter().any(|m| m.contains("repo đã đổi nhánh hoặc có commit mới")));
    let done = f.engine.revert_direct(&ws.id).await.unwrap();
    assert_eq!(done.status, "discarded");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "đã sửa\n");
    assert!(!repo.join("b.txt").exists());
}

/// Bỏ thay đổi: khôi phục file sửa và xoá, xoá file mới và thư mục rỗng do việc tạo; giữ file của người dùng, file ignore và rác.
#[tokio::test]
async fn revert_direct_restores_and_keeps_the_users_files() {
    let f = fixture("direct-revert").await;
    let repo = full_team(&f, "").await;
    std::fs::write(repo.join("ghi-chu.txt"), "của tôi\n").unwrap();
    std::fs::create_dir_all(repo.join("deps")).unwrap();
    std::fs::write(repo.join("deps/giu.txt"), "ignore\n").unwrap();
    let head0 = git(&repo, &["rev-parse", "HEAD"]).await;
    let ws = direct_ws(&f, "viec-1").await;

    coder_in(&f, "viec-1", "KHONG_BAO SUA_A TAO_THU_MUC").await;
    std::fs::write(repo.join("sub.txt"), "mới\n").unwrap();
    std::fs::create_dir_all(repo.join("node_modules/p")).unwrap();
    std::fs::write(repo.join("node_modules/p/i.js"), "x").unwrap();
    std::fs::write(repo.join("ghi-chu.txt"), "tôi sửa tiếp\n").unwrap();

    insert_running(&f.engine, "chay-1", &ws, true).await;
    assert!(f.engine.revert_direct(&ws.id).await.unwrap_err().to_string().contains("đang chạy"));
    set_run_done(&f.engine, "chay-1").await;

    let done = f.engine.revert_direct(&ws.id).await.unwrap();
    assert_eq!(done.status, "discarded");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n");
    assert!(!repo.join("b.txt").exists() && !repo.join("sub.txt").exists() && !repo.join("moi").exists());
    assert_eq!(std::fs::read_to_string(repo.join("ghi-chu.txt")).unwrap(), "tôi sửa tiếp\n");
    assert!(repo.join("deps/giu.txt").exists() && repo.join("node_modules/p/i.js").exists());
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).await, head0);
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "?? ghi-chu.txt\n?? node_modules/");
    assert!(f.engine.revert_direct(&ws.id).await.is_err(), "đã bỏ rồi");
    // Bỏ xong thì project nhận việc sửa trực tiếp mới.
    direct_ws(&f, "viec-2").await;

    // Xoá file đã theo dõi rồi bỏ: file quay lại.
    let ws2 = f.engine.list_workspaces(Some("coding")).await.unwrap().into_iter().find(|w| w.name == "viec-2").unwrap();
    coder_in(&f, "viec-2", "KHONG_BAO XOA_A").await;
    assert!(!repo.join("a.txt").exists());
    assert_eq!(f.engine.direct_changes(&ws2.id).await.unwrap().deleted, vec!["a.txt"]);
    f.engine.revert_direct(&ws2.id).await.unwrap();
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n");
}

/// File chưa theo dõi có sẵn lúc duyệt (snapshot) mà người dùng `git add` rồi sửa tiếp: vẫn của người dùng, không bao giờ
/// vào tập thay đổi, diff, commit hay bị Bỏ thay đổi động tới.
#[tokio::test]
async fn staged_snapshot_file_is_never_part_of_the_task() {
    let f = fixture("direct-snapshot-staged").await;
    let repo = full_team(&f, "").await;
    std::fs::write(repo.join("notes.md"), "v1\n").unwrap();
    let ws = direct_ws(&f, "viec-1").await;
    coder_in(&f, "viec-1", "KHONG_BAO SUA_A").await;
    git(&repo, &["add", "notes.md"]).await;
    std::fs::write(repo.join("notes.md"), "v2\n").unwrap();

    let ch = f.engine.direct_changes(&ws.id).await.unwrap();
    assert_eq!(ch.modified, vec!["a.txt"]);
    assert!(ch.created == ["b.txt"] && ch.deleted.is_empty(), "{ch:?}");
    let diff = f.engine.workspace_diff(&ws.id).await.unwrap();
    assert!(diff.stat.contains("a.txt") && !diff.stat.contains("notes") && !diff.patch.contains("notes"), "{diff:?}");

    // Commit: không có notes.md; file vẫn trên đĩa, vẫn staged như người dùng để lại.
    let done = f.engine.commit_direct(&ws.id, true).await.unwrap();
    assert_eq!(done.status, "merged");
    assert_eq!(git(&repo, &["show", "--name-status", "--format=", "HEAD"]).await, "M\ta.txt\nA\tb.txt");
    assert_eq!(std::fs::read_to_string(repo.join("notes.md")).unwrap().replace("\r\n", "\n"), "v2\n");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "AM notes.md");
}

#[tokio::test]
async fn revert_direct_keeps_a_staged_snapshot_file() {
    let f = fixture("direct-snapshot-revert").await;
    let repo = full_team(&f, "").await;
    std::fs::write(repo.join("notes.md"), "v1\n").unwrap();
    let ws = direct_ws(&f, "viec-1").await;
    coder_in(&f, "viec-1", "KHONG_BAO SUA_A TAO_THU_MUC").await;
    git(&repo, &["add", "notes.md"]).await;
    std::fs::write(repo.join("notes.md"), "v2\n").unwrap();

    let done = f.engine.revert_direct(&ws.id).await.unwrap();
    assert_eq!(done.status, "discarded");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n");
    assert!(!repo.join("b.txt").exists() && !repo.join("moi").exists(), "phần của việc đã được bỏ");
    assert_eq!(std::fs::read_to_string(repo.join("notes.md")).unwrap().replace("\r\n", "\n"), "v2\n");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "AM notes.md");
}

/// Bỏ không hết thì báo lỗi kể rõ phần đã làm và phần chưa, việc vẫn mở để thử lại.
#[tokio::test]
async fn revert_direct_reports_partial_failures_and_stays_open() {
    let f = fixture("direct-revert-fail").await;
    let repo = full_team(&f, "").await;
    let ws = direct_ws(&f, "viec-1").await;
    coder_in(&f, "viec-1", "KHONG_BAO SUA_A").await; // sửa a.txt, tạo b.txt
    // Repo git lồng nhau do việc tạo ra: git coi cả thư mục là một mục chưa theo dõi, không tự xoá được.
    git(&repo, &["init", "-b", "main", "long-nhau"]).await;
    let changes = f.engine.direct_changes(&ws.id).await.unwrap();
    assert_eq!((changes.modified.as_slice(), changes.created.as_slice()), (&["a.txt".to_string()][..], &["b.txt".to_string(), "long-nhau/".to_string()][..]));

    let err = f.engine.revert_direct(&ws.id).await.unwrap_err().to_string();
    assert!(err.contains("long-nhau/") && err.contains("đã khôi phục 1 file và xoá 1 file"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    assert!(!repo.join("b.txt").exists() && repo.join("long-nhau").exists());
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n");

    // Người dùng xử lý phần còn lại rồi bỏ lại: xong.
    std::fs::remove_dir_all(repo.join("long-nhau")).unwrap();
    assert_eq!(f.engine.revert_direct(&ws.id).await.unwrap().status, "discarded");
}

/// Vòng đời: merge, cập nhật, huỷ cập nhật và dọn dẹp bị từ chối; kiểm merge không áp dụng; huỷ việc dừng lượt chạy rồi bỏ thay đổi.
#[tokio::test]
async fn lifecycle_for_direct_tasks() {
    let f = fixture("direct-lifecycle").await;
    let repo = full_team(&f, "").await;
    let ws = direct_ws(&f, "viec-1").await;
    let refused = "việc sửa trực tiếp dùng Commit/Bỏ thay đổi";
    assert_eq!(f.engine.merge_workspace(&ws.id, true).await.unwrap_err().to_string(), refused);
    assert_eq!(f.engine.sync_workspace(&ws.id).await.unwrap_err().to_string(), refused);
    assert_eq!(f.engine.abort_sync(&ws.id).await.unwrap_err().to_string(), refused);
    assert_eq!(f.engine.cleanup_workspace(&ws.id).await.unwrap_err().to_string(), refused);
    assert_eq!(f.engine.check_merge(&ws.id).await.unwrap().state, MergeState::NotApplicable);
    assert!(repo.exists() && reload(&f, &ws.id).await.status == "open");

    // Huỷ việc khi còn lượt chạy: dừng lượt (kể cả tiến trình cháu), rồi bỏ thay đổi như revert_direct.
    coder_in(&f, "viec-1", "KHONG_BAO SUA_A").await;
    let slow = f
        .engine
        .start_run(StartRun { agent: "slow".into(), prompt: "x".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: Some("viec-1".into()) })
        .await
        .unwrap();
    let pid_file = repo.join("grandchild.pid");
    wait_until(|| pid_file.exists(), "lượt chạy lâu đã khởi động").await;
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(f.engine.revert_direct(&ws.id).await.is_err(), "Bỏ thay đổi từ chối khi còn chạy");
    assert!(f.engine.commit_direct(&ws.id, true).await.is_err());

    let discarded = f.engine.discard_workspace(&ws.id).await.unwrap();
    assert_eq!((discarded.status.as_str(), discarded.cleanup_pending), ("discarded", false));
    assert_eq!(f.engine.workspace_running(&ws.id, None).await.unwrap(), 0);
    let st: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?").bind(&slow.id).fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(st, "cancelled");
    wait_until(|| !process_alive(pid), "tiến trình cháu bị tắt").await;
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n", "sửa đổi bị bỏ");
    assert!(!repo.join("b.txt").exists() && !repo.join("grandchild.pid").exists(), "file việc tạo ra bị xoá");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "");
    assert!(f.engine.discard_workspace(&ws.id).await.is_err());
}

/// Làm tiếp một việc sửa trực tiếp: cùng luật với worktree, lead được nhắc chế độ.
#[tokio::test]
async fn resume_works_for_direct_tasks() {
    let f = fixture("direct-resume").await;
    let repo = full_team(&f, "").await;
    let plan = proposed_plan(&f, "thêm b.txt").await;
    let started = f.engine.approve_plan(&plan.id, "user", Some("direct")).await.unwrap();
    let out = f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    let r = parse(&out);
    assert!(r["ready"].as_str().unwrap().contains("chưa xin merge được"), "{}", r["ready"]); // team có vai review: lead không tự duyệt
    let ws = f.engine.list_workspaces(Some("coding")).await.unwrap().remove(0);
    assert_eq!((ws.mode.as_str(), ws.status.as_str()), ("direct", "open"));

    let view = f.engine.workspace_view(ws.clone()).await.unwrap();
    assert!(view.can_resume);
    git(&repo, &["checkout", "-b", "khac"]).await;
    assert!(f.engine.resume_workspace(&ws.id).await.unwrap_err().to_string().contains("không phải nhánh main"));
    git(&repo, &["checkout", "main"]).await;

    let resumed = f.engine.resume_workspace(&ws.id).await.unwrap();
    let r = parse(&f.engine.wait_for(&resumed.run_id, Duration::from_secs(60)).await.unwrap().unwrap());
    let prompt = r["prompt"].as_str().unwrap();
    assert!(prompt.contains("LÀM TIẾP") && prompt.contains("CHẾ ĐỘ SỬA TRỰC TIẾP"), "{prompt}");
    assert!(prompt.contains("chưa có review duyệt bản code hiện tại"), "{prompt}");
}

/// Merge việc worktree khi project có việc sửa trực tiếp chưa Commit/Bỏ (dù có thay đổi hay chưa): lỗi nêu tên việc đó.
#[tokio::test]
async fn merge_error_names_the_direct_task_that_dirties_the_repo() {
    let f = fixture("direct-merge-dirty").await;
    let repo = full_team(&f, "").await;
    let wt = ready_ws(&f, "viec-wt").await;
    let direct = direct_ws(&f, "truc-tiep").await;
    coder_in(&f, "truc-tiep", "KHONG_BAO SUA_A").await;

    let err = f.engine.merge_workspace(&wt.id, false).await.unwrap_err().to_string();
    assert!(err.contains("'truc-tiep'") && err.contains("chưa Commit/Bỏ thay đổi; xử lý việc đó trước"), "{err}");
    assert_eq!(reload(&f, &wt.id).await.status, "ready");

    f.engine.revert_direct(&direct.id).await.unwrap();
    assert_eq!(f.engine.merge_workspace(&wt.id, false).await.unwrap().status, "merged");
    assert!(repo.join("b.txt").exists());
}

/// Việc sửa trực tiếp còn mở nhưng chưa có thay đổi nào nào: merge việc worktree vẫn bị từ chối, HEAD không đổi.
#[tokio::test]
async fn merge_is_refused_while_a_direct_task_is_open_even_without_changes() {
    let f = fixture("direct-merge-open").await;
    let repo = full_team(&f, "").await;
    let wt = ready_ws(&f, "viec-wt").await;
    let direct = direct_ws(&f, "truc-tiep").await;
    assert!(f.engine.direct_changes(&direct.id).await.unwrap().is_empty());
    let head = git(&repo, &["rev-parse", "HEAD"]).await;

    for force in [false, true] {
        let err = f.engine.merge_workspace(&wt.id, force).await.unwrap_err().to_string();
        assert_eq!(
            err,
            "chưa merge được việc 'viec-wt': project đang có việc sửa trực tiếp 'truc-tiep' chưa Commit/Bỏ thay đổi; xử lý việc đó trước"
        );
    }
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).await, head, "HEAD không đổi");
    assert_eq!(reload(&f, &wt.id).await.status, "ready");
    // Xong việc trực tiếp thì merge được.
    f.engine.revert_direct(&direct.id).await.unwrap();
    assert_eq!(f.engine.merge_workspace(&wt.id, false).await.unwrap().status, "merged");
}

/// Cây tệp: gốc của việc sửa trực tiếp là repo, mốc là commit gốc; file có sẵn của người dùng không hiện như thay đổi.
#[tokio::test]
async fn file_tree_for_direct_tasks() {
    let f = fixture("direct-tree").await;
    let repo = full_team(&f, "").await;
    std::fs::write(repo.join("ghi-chu.txt"), "của tôi\n").unwrap();
    let ws = direct_ws(&f, "truc-tiep").await;
    coder_in(&f, "truc-tiep", "KHONG_BAO SUA_A").await;

    let roots = f.engine.list_file_roots("coding").await.unwrap();
    let task = roots.iter().find(|r| r.kind == RootKind::Task).unwrap();
    assert_eq!(task.label, "Việc · truc-tiep (coding, sửa trực tiếp)");
    assert!(task.has_base && task.exists && same_dir(&task.path, &repo));
    assert_eq!(roots[0].kind, RootKind::Repo);

    let r = root_ref("coding", RootKind::Task, Some(&ws.id));
    let status = f.engine.tree_status(&r).await.unwrap();
    assert_eq!(status.base.as_deref(), Some(ws.base_commit.as_str()));
    let mut changed: Vec<(&str, &str)> = status.changes.iter().map(|c| (c.path.as_str(), c.status)).collect();
    changed.sort();
    assert_eq!(changed, vec![("a.txt", "modified"), ("b.txt", "added")], "{changed:?}");
    assert!(f.engine.file_status(&r, "ghi-chu.txt").await.unwrap().change.is_none());
    assert_eq!(f.engine.file_status(&r, "b.txt").await.unwrap().change.unwrap().status, "added");
    // Gốc Repo thì vẫn thấy mọi thứ chưa theo dõi, kể cả file của người dùng.
    let repo_status = f.engine.tree_status(&root_ref("coding", RootKind::Repo, None)).await.unwrap();
    assert!(repo_status.changes.iter().any(|c| c.path == "ghi-chu.txt"));

    // Commit xong thì gốc việc đóng lại.
    f.engine.commit_direct(&ws.id, true).await.unwrap();
    assert!(f.engine.tree_status(&r).await.is_err());
    assert!(f.engine.list_file_roots("coding").await.unwrap().iter().all(|r| r.kind != RootKind::Task));
}

/// Bỏ thay đổi khôi phục file về HEAD của repo, nên repo phải đang ở nhánh gốc của việc; Huỷ việc kiểm TRƯỚC khi dừng lượt chạy.
#[tokio::test]
async fn revert_and_discard_need_the_repo_on_the_base_branch() {
    let f = fixture("direct-revert-branch").await;
    let repo = full_team(&f, "").await;
    let ws = direct_ws(&f, "viec-1").await;
    coder_in(&f, "viec-1", "KHONG_BAO SUA_A").await;

    git(&repo, &["checkout", "-b", "khac"]).await;
    let err = f.engine.revert_direct(&ws.id).await.unwrap_err().to_string();
    assert_eq!(err, "repo đang ở nhánh khac, không phải main; chuyển về main rồi bấm lại");

    // Huỷ việc: từ chối ngay, các lượt đang chạy KHÔNG bị dừng (nếu dừng trước thì phải chờ hết 30 giây rồi mới lỗi).
    insert_running(&f.engine, "chay-1", &ws, false).await;
    let started = std::time::Instant::now();
    let err = f.engine.discard_workspace(&ws.id).await.unwrap_err().to_string();
    assert_eq!(err, "repo đang ở nhánh khac, không phải main; chuyển về main rồi bấm lại");
    assert!(started.elapsed() < Duration::from_secs(10), "phải kiểm nhánh trước khi dừng lượt chạy");
    let st: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = 'chay-1'").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(st, "running", "lượt chạy chưa bị đụng tới");
    set_run_done(&f.engine, "chay-1").await;

    // HEAD tách rời: nói rõ.
    git(&repo, &["checkout", "--detach"]).await;
    let err = f.engine.revert_direct(&ws.id).await.unwrap_err().to_string();
    assert_eq!(err, "repo đang ở trạng thái HEAD tách rời, không phải main; chuyển về main rồi bấm lại");
    assert!(f.engine.discard_workspace(&ws.id).await.unwrap_err().to_string().contains("HEAD tách rời"));
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "đã sửa\n", "chưa đụng tới file");

    // Về nhánh gốc rồi bấm lại: bỏ được.
    git(&repo, &["checkout", "main"]).await;
    assert_eq!(f.engine.discard_workspace(&ws.id).await.unwrap().status, "discarded");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n");
}

/// Mọi lỗi khi duyệt kế hoạch ở chế độ sửa trực tiếp, kể cả lỗi đọc repo (không phải điều kiện tiên quyết), kết thúc bằng gợi ý Nhánh riêng.
#[tokio::test]
async fn every_direct_approval_error_ends_with_the_worktree_hint() {
    let f = fixture("direct-hint").await;
    full_team(&f, "").await;
    let template = f.engine.team_template("coding").unwrap().unwrap();
    let hint = "(có thể duyệt lại với Nhánh riêng)";

    // Repo không mở được: lỗi của `repo_for`, không thuộc điều kiện nào được kiểm riêng.
    let mut project = f.engine.project("coding").unwrap().unwrap();
    project.repo = Some(f.root.join("khong-phai-repo"));
    std::fs::create_dir_all(f.root.join("khong-phai-repo")).unwrap();
    let err = f.engine.create_direct_workspace(&project, &template, "x", None).await.unwrap_err().to_string();
    assert!(err.ends_with(hint), "{err}");

    // Điều kiện tiên quyết: cũng đúng một gợi ý ở cuối.
    project.repo = None;
    let err = f.engine.create_direct_workspace(&project, &template, "x", None).await.unwrap_err().to_string();
    assert!(err.ends_with(hint) && err.matches("Nhánh riêng").count() == 1, "{err}");

    // Qua đường duyệt kế hoạch thật: repo đang ở nhánh khác.
    let repo = f.root.join("repo");
    let plan = proposed_plan(&f, "thêm b.txt").await;
    git(&repo, &["checkout", "-b", "khac"]).await;
    let err = f.engine.approve_plan(&plan.id, "user", Some("direct")).await.unwrap_err().to_string();
    assert!(err.ends_with(hint), "{err}");
}

/// Việc sửa trực tiếp được khoá chống chạy chồng: Commit đang xử lý (hook chậm) thì lượt chạy mới trong việc phải chờ rồi bị từ chối
/// vì việc đã commit; không lượt nào sửa repo sau commit.
#[tokio::test]
async fn a_run_cannot_start_on_a_direct_task_while_commit_is_in_progress() {
    let f = fixture("direct-lock").await;
    let repo = full_team(&f, "").await;
    let ws = direct_ws(&f, "viec-1").await;
    coder_in(&f, "viec-1", "KHONG_BAO SUA_A").await;
    let runs_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs").fetch_one(f.engine.pool()).await.unwrap();
    std::fs::write(repo.join(".git/hooks/pre-commit"), "#!/bin/sh\necho 1 > hook-bat-dau.marker\nsleep 2\nexit 0\n").unwrap();

    let engine = f.engine.clone();
    let id = ws.id.clone();
    let commit = tokio::spawn(async move { engine.commit_direct(&id, true).await.map(|w| w.status) });
    wait_until(|| repo.join("hook-bat-dau.marker").exists(), "commit đang chạy hook").await;

    let engine = f.engine.clone();
    let begun = std::time::Instant::now();
    let start = tokio::spawn(async move {
        engine
            .start_run(StartRun { agent: "coder".into(), prompt: "WS=viec-1 SUA_A".into(), team: Some("coding".into()), team_template: None, runtime: None, max_budget_usd: None, workspace: Some("viec-1".into()) })
            .await
            .map(|r| r.id)
    });
    let err = format!("{:#}", start.await.unwrap().unwrap_err());
    assert!(begun.elapsed() >= Duration::from_millis(500), "lượt mới phải chờ khoá của commit, chỉ chờ {:?}", begun.elapsed());
    assert!(err.contains("đã được merge"), "{err}");
    assert_eq!(commit.await.unwrap().unwrap(), "merged");

    let runs_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs").fetch_one(f.engine.pool()).await.unwrap();
    assert_eq!(runs_after, runs_before, "không có lượt nào được tạo sau commit");
    assert_eq!(git(&repo, &["show", "--name-status", "--format=", "HEAD"]).await, "M\ta.txt\nA\tb.txt");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "?? hook-bat-dau.marker", "không ai sửa repo sau commit");
}

/// Cây tệp của việc dùng cùng luật snapshot: mục thư mục (repo lồng nhau, kết thúc '/') che cả cây dưới nó, không hiện là "added".
#[tokio::test]
async fn file_tree_hides_snapshot_directory_entries() {
    let f = fixture("direct-tree-nested").await;
    let repo = full_team(&f, "").await;
    let nested = repo.join("vendor/lib");
    std::fs::create_dir_all(nested.join("src")).unwrap();
    git(&nested, &["init", "-b", "main"]).await;
    std::fs::write(nested.join("src/a.js"), "x\n").unwrap();
    std::fs::write(repo.join("ghi-chu.txt"), "của tôi\n").unwrap();
    let ws = direct_ws(&f, "truc-tiep").await;
    let scope = f.engine.direct_scope(&ws, Vec::new()).await.unwrap();
    assert_eq!(scope.snapshot, vec!["ghi-chu.txt", "vendor/lib/"]);
    coder_in(&f, "truc-tiep", "KHONG_BAO").await;

    let r = root_ref("coding", RootKind::Task, Some(&ws.id));
    let paths = |s: &studio_workspace::files::TreeStatus| {
        let mut p: Vec<String> = s.changes.iter().map(|c| c.path.clone()).collect();
        p.sort();
        p
    };
    assert_eq!(paths(&f.engine.tree_status(&r).await.unwrap()), vec!["b.txt"]);

    // Xoá .git lồng nhau: file bên trong hiện ra như chưa theo dõi nhưng vẫn của người dùng.
    std::fs::remove_dir_all(nested.join(".git")).unwrap();
    assert_eq!(paths(&f.engine.tree_status(&r).await.unwrap()), vec!["b.txt"]);
    assert!(f.engine.file_status(&r, "vendor/lib/src/a.js").await.unwrap().change.is_none());
    assert!(f.engine.file_status(&r, "ghi-chu.txt").await.unwrap().change.is_none());
    assert_eq!(f.engine.file_status(&r, "b.txt").await.unwrap().change.unwrap().status, "added");
    // Gốc Repo thì vẫn thấy hết.
    let repo_status = f.engine.tree_status(&root_ref("coding", RootKind::Repo, None)).await.unwrap();
    assert!(repo_status.changes.iter().any(|c| c.path.starts_with("vendor/lib")));
}

/// Duyệt direct trên việc đang có ở chế độ nhánh riêng: lỗi đổi chế độ cũng kết thúc bằng gợi ý Nhánh riêng.
#[tokio::test]
async fn mode_mismatch_error_on_an_existing_worktree_task_has_the_hint() {
    let f = fixture("direct-mismatch").await;
    full_team(&f, "").await;
    let plan = proposed_plan(&f, "thêm b.txt").await;
    new_ws(&f, "them-b").await;
    let err = f.engine.approve_plan(&plan.id, "user", Some("direct")).await.unwrap_err().to_string();
    assert!(err.contains("không đổi chế độ giữa chừng") && err.ends_with("(có thể duyệt lại với Nhánh riêng)"), "{err}");
    assert_eq!(f.engine.plan(&plan.id).await.unwrap().unwrap().status, "proposed");
}
