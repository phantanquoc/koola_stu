//! Test hướng dẫn repo (`CLAUDE.md`, `AGENTS.md`), bài học đã duyệt, bài học do reviewer đề xuất và thông báo cắt bớt.
//! Dùng runtime giả ghi lại `RunRequest`; không gọi model.

use async_trait::async_trait;
use studio_runtime::{AgentRuntime, CancelSignal};
use tokio::sync::mpsc;

use super::lifecycle::{full_team, new_ws, tool};
use super::*;

struct Capture {
    seen: Arc<Mutex<Vec<RunRequest>>>,
}

#[async_trait]
impl AgentRuntime for Capture {
    fn name(&self) -> &'static str {
        "claude-sdk"
    }

    async fn run_with_cancel(&self, req: RunRequest, events: mpsc::Sender<RunEvent>, _cancel: CancelSignal) -> anyhow::Result<()> {
        self.seen.lock().unwrap().push(req);
        let _ = events.send(RunEvent::Done { result: "xong".into(), num_turns: 1, cost_usd: None, usage: Default::default(), duration_ms: 1 }).await;
        Ok(())
    }
}

fn capture(f: &Fixture) -> Arc<Mutex<Vec<RunRequest>>> {
    let seen: Arc<Mutex<Vec<RunRequest>>> = Default::default();
    f.engine.runtimes.write().unwrap().insert(RuntimeKind::ClaudeSdk, Arc::new(Capture { seen: seen.clone() }));
    seen
}

/// Chạy một lượt của `agent` trong project `coding` (có việc `ws` nếu có); trả về `RunRequest` runtime nhận và mã lượt.
async fn run(f: &Fixture, seen: &Arc<Mutex<Vec<RunRequest>>>, agent: &str, ws: Option<&str>) -> (RunRequest, String) {
    let started = f
        .engine
        .start_run(StartRun {
            agent: agent.into(),
            prompt: "làm đi".into(),
            team: Some("coding".into()),
            team_template: None,
            runtime: None,
            max_budget_usd: None,
            workspace: ws.map(String::from),
        })
        .await
        .unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().expect("lượt chạy không xong");
    (seen.lock().unwrap().last().unwrap().clone(), started.id)
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

async fn notices(f: &Fixture, run_id: &str) -> Vec<String> {
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT payload FROM run_events WHERE run_id = ? AND type = 'notice' ORDER BY seq").bind(run_id).fetch_all(f.engine.pool()).await.unwrap();
    rows.into_iter()
        .map(|(p,)| match serde_json::from_str::<RunEvent>(&p).unwrap() {
            RunEvent::Notice { message } => message,
            other => panic!("{other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn repo_guidance_follows_trust_and_reads_main_repo() {
    let f = fixture("guid-trust").await;
    let repo = full_team(&f, "").await;
    let seen = capture(&f);
    new_ws(&f, "viec-1").await;

    // Không có file nào: prompt vai giữ nguyên.
    let (bare, _) = run(&f, &seen, "reviewer", Some("viec-1")).await;
    assert_eq!(bare.agent.prompt, "Vai thử.");

    // File chưa commit ở repo chính vẫn được nạp cho lượt chạy trong worktree; thứ tự CLAUDE.md rồi AGENTS.md.
    std::fs::write(repo.join("CLAUDE.md"), "Luôn viết test trước.\n").unwrap();
    std::fs::write(repo.join("AGENTS.md"), "Dùng tiếng Việt có dấu.\n").unwrap();
    let (req, id) = run(&f, &seen, "reviewer", Some("viec-1")).await;
    assert_ne!(req.cwd, repo, "lượt chạy trong worktree của việc");
    assert!(!req.cwd.join("CLAUDE.md").exists(), "file chưa commit không có trong worktree");
    let p = &req.agent.prompt;
    assert!(p.starts_with("Vai thử."), "{p}");
    assert!(p.contains("Hướng dẫn từ repo (CLAUDE.md, AGENTS.md)") && p.contains("làm theo KOOLA_Studio"), "{p}");
    let (c, a) = (p.find("Luôn viết test trước.").unwrap(), p.find("Dùng tiếng Việt có dấu.").unwrap());
    assert!(p.find("### CLAUDE.md").unwrap() < c && c < p.find("### AGENTS.md").unwrap() && p.find("### AGENTS.md").unwrap() < a, "{p}");
    assert!(notices(&f, &id).await.is_empty());

    // Đọc lại mỗi lượt; áp dụng cho mọi vai, kể cả lead không có việc.
    std::fs::write(repo.join("CLAUDE.md"), "Quy ước mới.\n").unwrap();
    let (lead, _) = run(&f, &seen, "lead", None).await;
    assert!(lead.agent.prompt.contains("Quy ước mới.") && !lead.agent.prompt.contains("Luôn viết test trước."));

    // Không tin repo: không nạp, nhưng project vẫn chạy bình thường.
    std::fs::write(
        f.root.join("projects/coding.toml"),
        "name = \"coding\"\nrepo = \"repo\"\ntest_command = \"node --test\"\nteams = [\"coding\"]\ntrust_repo_guidance = false\n",
    )
    .unwrap();
    let (off, _) = run(&f, &seen, "reviewer", Some("viec-1")).await;
    assert_eq!(off.agent.prompt, "Vai thử.");

    // Thiếu khoá = tin.
    std::fs::write(f.root.join("projects/coding.toml"), "name = \"coding\"\nrepo = \"repo\"\nteams = [\"coding\"]\n").unwrap();
    let (on, _) = run(&f, &seen, "reviewer", Some("viec-1")).await;
    assert!(on.agent.prompt.contains("Quy ước mới."));
}

#[tokio::test]
async fn guidance_is_capped_with_a_notice() {
    let f = fixture("guid-cap").await;
    let repo = full_team(&f, "").await;
    let seen = capture(&f);
    std::fs::write(repo.join("CLAUDE.md"), "Ж".repeat(9000)).unwrap();
    std::fs::write(repo.join("AGENTS.md"), "ngắn").unwrap();
    let (req, id) = run(&f, &seen, "lead", None).await;
    assert_eq!(count(&req.agent.prompt, "Ж"), 8000, "chỉ nạp 8000 ký tự đầu");
    assert!(req.agent.prompt.contains("ngắn"));
    assert_eq!(notices(&f, &id).await, vec!["CLAUDE.md dài 9000 ký tự, chỉ nạp 8000 ký tự đầu"]);
    // Đã tới giao diện và nằm trước kết quả cuối.
    let ui = f.events.lock().unwrap();
    let pos = |pred: &dyn Fn(&RunEvent) -> bool| ui.iter().position(|e| matches!(e, StudioEvent::Run(u) if pred(&u.event))).unwrap();
    assert!(pos(&|e| matches!(e, RunEvent::Notice { .. })) < pos(&|e| matches!(e, RunEvent::Done { .. })));

    // Cũng báo cho giao diện thêm project.
    drop(ui);
    let info = f.engine.inspect_repo(repo.to_str().unwrap()).await.unwrap();
    let got: Vec<(&str, usize, bool)> = info.guidance_files.iter().map(|g| (g.name.as_str(), g.chars, g.truncated)).collect();
    assert_eq!(got, vec![("CLAUDE.md", 9000, true), ("AGENTS.md", 4, false)]);
    assert_eq!(serde_json::to_value(&RunEvent::Notice { message: "x".into() }).unwrap(), json!({ "type": "notice", "message": "x" }));
}

#[tokio::test]
async fn lessons_store_rules() {
    let f = fixture("lessons-store").await;
    let e = &f.engine;
    let path = f.root.join("projects/t.lessons.md");
    assert_eq!(e.lessons_list("t").unwrap(), Lessons::default(), "thiếu file = rỗng");

    let a = e.lessons_add("t", "  Luôn  chạy test ").unwrap();
    assert_eq!(a.text, "Luôn chạy test");
    assert!(err_text(e.lessons_add("t", "luôn chạy TEST")).contains("đã có"), "trùng theo dạng chuẩn");
    assert!(err_text(e.lessons_add("t", "   ")).contains("không được trống"));
    let long = e.lessons_add("t", &"x".repeat(500)).unwrap();
    assert_eq!(long.text.chars().count(), 300);

    // File ghi theo dạng chuẩn.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# Bài học: t\n"), "{text}");
    assert!(text.contains("## Đang dùng\n- Luôn chạy test\n"), "{text}");
    assert!(text.contains("## Chờ duyệt\n"), "{text}");

    // Người dùng sửa tay: thêm bài chờ duyệt (kèm chú thích nguồn) và một bài trùng bài đang dùng.
    std::fs::write(
        &path,
        text.replace("## Đã bỏ", "- Không dùng any <!-- việc: viec-9, 2026-12-07 -->\n- luôn chạy test\n- Đặt tên rõ nghĩa\n\n## Đã bỏ"),
    )
    .unwrap();
    let l = e.lessons_list("t").unwrap();
    assert_eq!(l.active.len(), 2);
    assert_eq!(l.pending.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), vec!["Không dùng any", "Đặt tên rõ nghĩa"]);
    assert_eq!(l.pending[0].source.as_deref(), Some("viec-9, 2026-12-07"));
    assert_eq!(l.pending[1].source, None);
    let (any, name) = (l.pending[0].clone(), l.pending[1].clone());

    // Duyệt, sửa, xoá/bỏ.
    e.lessons_approve("t", &any.id).unwrap();
    assert!(err_text(e.lessons_approve("t", &any.id)).contains("tải lại danh sách"), "đã chuyển mục nên id không còn ở chờ duyệt");
    let upd = e.lessons_update("t", &name.id, "Đặt tên theo miền nghiệp vụ").unwrap();
    assert_eq!(upd.text, "Đặt tên theo miền nghiệp vụ");
    assert_ne!(upd.id, name.id);
    assert!(err_text(e.lessons_update("t", &name.id, "x")).contains("tải lại danh sách"));
    assert!(err_text(e.lessons_update("t", &upd.id, "Luôn chạy test")).contains("đã có"));
    assert!(err_text(e.lessons_update("t", &upd.id, " ")).contains("không được trống"));
    e.lessons_delete("t", &upd.id).unwrap();
    e.lessons_delete("t", &any.id).unwrap();
    assert!(err_text(e.lessons_delete("t", &any.id)).contains("tải lại danh sách"));
    let l = e.lessons_list("t").unwrap();
    assert_eq!(l.active.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().len(), 2);
    assert!(l.pending.is_empty());

    // Mã bài học ổn định theo nội dung.
    assert_eq!(e.lessons_list("t").unwrap().active[0].id, a.id);
    assert!(e.lessons_list("../x").is_err());
}

#[tokio::test]
async fn lessons_caps() {
    let f = fixture("lessons-caps").await;
    let e = &f.engine;
    for i in 0..30 {
        e.lessons_add("t", &format!("bài {i}")).unwrap();
    }
    let err = err_text(e.lessons_add("t", "bài thứ 31"));
    assert!(err.contains("đã đủ 30 bài đang dùng; gộp hoặc xoá bớt"), "{err}");

    let texts: Vec<String> = (0..60).map(|i| format!("đề xuất {i}")).collect();
    assert_eq!(e.lessons_propose("t", &texts, "viec-1, 2026-12-07").unwrap(), 50, "quá 50 bài chờ duyệt thì bỏ phần dư");
    assert_eq!(e.lessons_propose("t", &texts[..3], "x").unwrap(), 0, "bài trùng bị bỏ");
    let l = e.lessons_list("t").unwrap();
    assert_eq!((l.active.len(), l.pending.len()), (30, 50));
    assert_eq!(l.pending[0].source.as_deref(), Some("viec-1, 2026-12-07"));
    let err = err_text(e.lessons_approve("t", &l.pending[0].id));
    assert!(err.contains("đã đủ 30 bài đang dùng"), "{err}");
    assert_eq!(e.lessons_list("t").unwrap().pending.len(), 50, "duyệt thất bại thì không đổi gì");

    // Xoá bớt thì duyệt được.
    e.lessons_delete("t", &l.active[0].id).unwrap();
    e.lessons_approve("t", &l.pending[0].id).unwrap();
    assert_eq!((e.lessons_list("t").unwrap().active.len(), e.lessons_list("t").unwrap().pending.len()), (30, 49));
}

#[tokio::test]
async fn review_lessons_become_pending_and_approved_ones_are_injected() {
    let f = fixture("lessons-review").await;
    full_team(&f, "").await;
    let seen = capture(&f);
    let ws_row = new_ws(&f, "viec-1").await;

    let review = |lessons: Value| json!({ "workspace": "viec-1", "approved": false, "summary": "cần sửa", "lessons": lessons });
    tool(&f, "reviewer", "report_review", review(json!(["Mọi hàm public phải có test", "  ", "Mọi hàm public phải có test"]))).await.unwrap();
    let l = f.engine.lessons_list("coding").unwrap();
    assert!(l.active.is_empty());
    assert_eq!(l.pending.len(), 1, "bài trống và bài trùng bị bỏ");
    let src = l.pending[0].source.clone().unwrap();
    assert!(src.starts_with("viec-1, 20") && src.len() == "viec-1, 2026-12-07".len(), "{src}");

    // Cổng chỉ do `approved` quyết định: review không chặn vẫn ghi kết luận như thường.
    let gate = f.engine.gate(&ws_row, None).await.unwrap();
    assert!(gate.review.is_some_and(|r| !r.passed), "kết luận CẦN SỬA vẫn được ghi");
    assert!(!gate.ok);

    // Chưa duyệt thì không nạp, với mọi vai.
    for (agent, ws) in [("coder", Some("viec-1")), ("tester", Some("viec-1")), ("reviewer", Some("viec-1")), ("lead", None)] {
        let (req, _) = run(&f, &seen, agent, ws).await;
        assert!(!req.agent.prompt.contains("Bài học đã duyệt"), "vai {agent}: {}", req.agent.prompt);
        assert!(!req.agent.prompt.contains("Mọi hàm public"), "vai {agent}");
    }

    // Duyệt rồi thì nạp cho mọi vai, kể cả khi project không tin hướng dẫn repo; chú thích nguồn không lọt vào prompt.
    f.engine.lessons_approve("coding", &l.pending[0].id).unwrap();
    f.engine.lessons_add("coding", "Commit nhỏ").unwrap();
    std::fs::write(f.root.join("projects/coding.toml"), "name = \"coding\"\nrepo = \"repo\"\nteams = [\"coding\"]\ntrust_repo_guidance = false\n").unwrap();
    for (agent, ws) in [("coder", Some("viec-1")), ("tester", Some("viec-1")), ("reviewer", Some("viec-1")), ("scribe", Some("viec-1")), ("lead", None)] {
        let (req, _) = run(&f, &seen, agent, ws).await;
        let p = &req.agent.prompt;
        assert!(p.contains("Bài học đã duyệt cho project này (làm theo):\n- Mọi hàm public phải có test\n- Commit nhỏ"), "vai {agent}: {p}");
        assert!(!p.contains("viec-1, 20") && !p.contains("<!--"), "vai {agent}: {p}");
    }
}

#[tokio::test]
async fn dismissed_lessons_are_remembered_and_never_injected() {
    let f = fixture("lessons-dismissed").await;
    let e = &f.engine;
    e.lessons_propose("t", &["Dùng tab".into(), "Không dùng any".into()], "v1, 2026-12-07").unwrap();
    let l = e.lessons_list("t").unwrap();
    e.lessons_approve("t", &l.pending[1].id).unwrap();
    // Bỏ một bài chờ duyệt và xoá một bài đang dùng: cả hai được nhớ.
    e.lessons_delete("t", &l.pending[0].id).unwrap();
    e.lessons_delete("t", &l.pending[1].id).unwrap();
    let text = std::fs::read_to_string(f.root.join("projects/t.lessons.md")).unwrap();
    assert!(text.contains("## Đã bỏ\n- dùng tab\n- không dùng any\n"), "{text}");
    assert!(text.contains("không bao giờ được nạp") && text.contains("mọi chữ khác bị bỏ khi app ghi lại file"), "{text}");

    // Reviewer đề xuất lại (khác hoa thường/khoảng trắng): bị bỏ qua.
    assert_eq!(e.lessons_propose("t", &["DÙNG  TAB".into(), "Bài mới".into()], "v2, 2026-12-08").unwrap(), 1);
    assert_eq!(e.lessons_list("t").unwrap().pending.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), vec!["Bài mới"]);

    // Người dùng chủ động thêm lại: gỡ khỏi "Đã bỏ", sau đó reviewer lại bị chặn vì đã có bài đang dùng.
    e.lessons_add("t", "dùng tab").unwrap();
    let text = std::fs::read_to_string(f.root.join("projects/t.lessons.md")).unwrap();
    assert!(!text.contains("- dùng tab\n- không") && text.contains("- không dùng any\n"), "{text}");
    // Mục "Đã bỏ" không bao giờ vào prompt.
    let (block, _) = e.guidance_block(&e.project("t").unwrap().unwrap());
    assert!(block.contains("- dùng tab") && !block.contains("không dùng any") && !block.contains("Bài mới"), "{block}");
}

#[tokio::test]
async fn broken_lesson_lines_and_other_broken_projects_do_not_break_anything() {
    let f = fixture("lessons-broken").await;
    let e = &f.engine;
    std::fs::write(f.root.join("projects/t.lessons.md"), "## Đang dùng\n- x <!-->\n- y <!--->\n## Chờ duyệt\n- z <!-->\n").unwrap();
    assert_eq!(e.project_views().unwrap().iter().find(|v| v.project.slug == "t").unwrap().pending_lessons, 1);
    let (block, _) = e.guidance_block(&e.project("t").unwrap().unwrap());
    assert!(block.contains("\n- x >\n- y ->") && !block.contains("<!--"), "{block}");
    assert_eq!(e.lessons_add("t", "<!-<!----->>w").unwrap().text, ">w");
    // Một file project khác hỏng: lưu bài học vẫn được (tên chỉ dùng làm tiêu đề, rơi về mã project nếu không đọc được).
    std::fs::write(f.root.join("projects/hong.toml"), "đây không phải toml {{{").unwrap();
    e.lessons_add("t", "vẫn lưu được").unwrap();
    assert!(std::fs::read_to_string(f.root.join("projects/t.lessons.md")).unwrap().starts_with("# Bài học: t\n"));
}

#[tokio::test]
async fn remove_project_deletes_lessons_and_view_counts_pending() {
    let f = fixture("lessons-remove").await;
    let e = &f.engine;
    e.lessons_propose("t", &["a".into(), "b".into()], "x").unwrap();
    let view = e.project_views().unwrap().into_iter().find(|v| v.project.slug == "t").unwrap();
    assert_eq!(view.pending_lessons, 2);
    assert_eq!(serde_json::to_value(&view).unwrap()["pending_lessons"], 2);
    // Không phải project nào cũng có file bài học.
    assert_eq!(e.pending_lessons("khong-co"), 0);

    let path = f.root.join("projects/t.lessons.md");
    assert!(path.is_file());
    e.remove_project("t").await.unwrap();
    assert!(!path.exists() && !f.root.join("projects/t.toml").exists());
}
