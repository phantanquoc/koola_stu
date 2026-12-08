//! Test duyệt kế hoạch nguyên tử (`approving`, `approve_error`, chuẩn bị lại worktree), tên việc đã dùng, `commit_title`,
//! merge gộp (squash) có hook và dấu `KOOLA-Task`, và nhận ra việc đã merge. Dùng repo git tạm và runner giả.

use super::lifecycle::{commit_file, full_team, new_ws, ready_ws, reload, run_in_ws, tool};
use super::*;

/// Lệnh setup luôn lỗi (mã 4, có dòng báo trên stderr).
const FAILING_SETUP: &str = "setup_command = \"node -e \\\"console.error('npm ERR! thiếu gói'); process.exit(4)\\\"\"\n";

async fn plan_of(f: &Fixture, conv: &str) -> PlanRow {
    f.engine.conversation(conv).await.unwrap().unwrap().plans.remove(0)
}

fn plan_events(f: &Fixture) -> Vec<PlanRow> {
    f.events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            StudioEvent::Plan(p) => Some(p.clone()),
            _ => None,
        })
        .collect()
}

/// Hai lần duyệt đồng thời: đúng một lần đi tiếp, lần kia bị từ chối; chỉ một việc được tạo.
#[tokio::test]
async fn double_approve_creates_one_workspace() {
    let f = fixture("double-approve").await;
    coding_team(&f, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;
    let plan = plan_of(&f, &conv.id).await;

    let (a, b) = tokio::join!(f.engine.approve_plan(&plan.id, "user"), f.engine.approve_plan(&plan.id, "user"));
    let (ok, err) = match (a, b) {
        (Ok(s), Err(e)) | (Err(e), Ok(s)) => (s, e),
        (Ok(_), Ok(_)) => panic!("cả hai lần duyệt đều thành công"),
        (Err(a), Err(b)) => panic!("cả hai lần duyệt đều lỗi: {a:#} / {b:#}"),
    };
    let message = format!("{err:#}");
    assert!(message.contains("đang được duyệt") || message.contains("đã được duyệt"), "{message}");
    assert_eq!(f.engine.list_workspaces(Some("coding")).await.unwrap().len(), 1, "chỉ một việc được tạo");
    f.engine.wait_for(&ok.id, Duration::from_secs(60)).await.unwrap().unwrap();

    let stored = f.engine.plan(&plan.id).await.unwrap().unwrap();
    assert_eq!(stored.status, "approved");
    assert!(stored.approve_error.is_none());
    assert_eq!(stored.execution_run.as_deref(), Some(ok.id.as_str()));
    // Mọi chặng đều phát sự kiện Plan: approving rồi approved.
    let statuses: Vec<String> = plan_events(&f).into_iter().filter(|p| p.id == plan.id).map(|p| p.status).collect();
    assert!(statuses.iter().any(|s| s == "approving") && statuses.last().map(String::as_str) == Some("approved"), "{statuses:?}");
}

/// Setup lỗi lúc duyệt: kế hoạch về `proposed`, `approve_error` mang lỗi, có sự kiện Plan; sửa xong duyệt lại thì worktree được
/// chuẩn bị lại (chép file, setup chạy lại) và `prepared_at` được đặt.
#[tokio::test]
async fn setup_failure_is_recorded_then_retry_prepares_again() {
    let f = fixture("approve-error").await;
    coding_team(&f, FAILING_SETUP).await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;
    let plan = plan_of(&f, &conv.id).await;

    let err = format!("{:#}", f.engine.approve_plan(&plan.id, "user").await.unwrap_err());
    assert!(err.contains("thiếu gói") && err.contains("setup"), "{err}");
    let stored = f.engine.plan(&plan.id).await.unwrap().unwrap();
    assert_eq!(stored.status, "proposed");
    assert_eq!(stored.approve_error.as_deref(), Some(err.as_str()));
    assert!(stored.execution_run.is_none() && stored.workspace_id.is_none());
    let events = plan_events(&f);
    assert!(
        events.iter().any(|p| p.id == plan.id && p.status == "proposed" && p.approve_error.as_deref().is_some_and(|e| e.contains("thiếu gói"))),
        "lỗi duyệt phải được phát cho giao diện"
    );
    let ws = f.engine.list_workspaces(Some("coding")).await.unwrap().remove(0);
    assert_eq!((ws.status.as_str(), ws.prepared_at.as_deref()), ("open", None), "việc còn nhưng chưa chuẩn bị xong");

    // Sửa lệnh setup rồi duyệt lại: chạy lại trên worktree có sẵn, KHÔNG tạo việc thứ hai.
    write_project(
        &f.root,
        "coding",
        "repo = \"repo\"\ntest_command = \"node --test\"\nteams = [\"coding\"]\n\
         setup_command = \"node -e \\\"require('fs').writeFileSync('chuan-bi.txt', 'đã chuẩn bị')\\\"\"\n",
    );
    let started = f.engine.approve_plan(&plan.id, "user").await.unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    assert_eq!(f.engine.list_workspaces(Some("coding")).await.unwrap().len(), 1);
    let ws = reload(&f, &ws.id).await;
    assert!(ws.prepared_at.is_some(), "chuẩn bị xong êm thì đặt prepared_at");
    assert_eq!(std::fs::read_to_string(Path::new(&ws.path).join("chuan-bi.txt")).unwrap(), "đã chuẩn bị");
    let stored = f.engine.plan(&plan.id).await.unwrap().unwrap();
    assert_eq!(stored.status, "approved");
    assert!(stored.approve_error.is_none(), "duyệt xong thì xoá lỗi cũ");
    assert_eq!(stored.workspace_id.as_deref(), Some(ws.id.as_str()));
}

/// Việc đã chuẩn bị xong (`prepared_at` có giá trị) thì duyệt lại không chạy lại setup.
#[tokio::test]
async fn prepared_workspace_is_not_prepared_again() {
    let f = fixture("approve-prepared").await;
    coding_team(&f, "setup_command = \"node -e \\\"require('fs').appendFileSync('dem.txt', 'x')\\\"\"\n").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;
    let plan = plan_of(&f, &conv.id).await;
    // Việc cùng tên đã có, đã chuẩn bị (setup chạy đúng một lần lúc tạo).
    let ws = new_ws(&f, "them-b").await;
    assert!(ws.prepared_at.is_some());
    let started = f.engine.approve_plan(&plan.id, "user").await.unwrap();
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(Path::new(&ws.path).join("dem.txt")).unwrap(), "x", "setup không chạy lại");
}

/// Nấc tự động 2 dùng đúng hàm duyệt: lỗi của nó nằm ở `approve_error`, không chỉ trong log.
#[tokio::test]
async fn auto_approve_failure_is_recorded() {
    let f = fixture("auto-approve-error").await;
    coding_team(&f, &format!("autonomy = 2\n{FAILING_SETUP}")).await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;

    let mut plan = None;
    for _ in 0..300 {
        let p = plan_of(&f, &conv.id).await;
        if p.approve_error.is_some() {
            plan = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let plan = plan.expect("lỗi tự duyệt phải được ghi vào approve_error");
    assert_eq!(plan.status, "proposed");
    assert!(plan.approve_error.as_deref().unwrap().contains("thiếu gói"), "{:?}", plan.approve_error);
    // Sự kiện phát SAU lệnh UPDATE mà vòng chờ ở trên đã thấy: chờ nó thay vì giả định đã có.
    for _ in 0..100 {
        if plan_events(&f).iter().any(|p| p.id == plan.id && p.approve_error.is_some()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(plan_events(&f).iter().any(|p| p.id == plan.id && p.approve_error.is_some()));
}

/// Mở app khi còn kế hoạch `approving` (app đóng giữa lúc duyệt): trả về `proposed` kèm lý do.
#[tokio::test]
async fn startup_resets_approving_plans() {
    let f = fixture("approve-reset").await;
    coding_team(&f, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;
    let plan = plan_of(&f, &conv.id).await;
    sqlx::query("UPDATE plans SET status = 'approving' WHERE id = ?").bind(&plan.id).execute(f.engine.pool()).await.unwrap();
    assert!(f.engine.approve_plan(&plan.id, "user").await.unwrap_err().to_string().contains("đang được duyệt"));

    let reopened = Engine::open(config(&f.root), Arc::new(|_| {})).await.unwrap();
    let stored = reopened.plan(&plan.id).await.unwrap().unwrap();
    assert_eq!(stored.status, "proposed");
    assert_eq!(stored.approve_error.as_deref(), Some("app đã đóng khi đang duyệt"));
    // Duyệt lại được sau khi mở app.
    let started = reopened.approve_plan(&plan.id, "user").await.unwrap();
    reopened.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
}

/// Tên việc đã merge hoặc huỷ bị từ chối lúc đề xuất (không lưu kế hoạch); việc đang mở thì được làm tiếp.
#[tokio::test]
async fn used_workspace_names_are_refused_at_proposal() {
    let f = fixture("used-name").await;
    coding_team(&f, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    let ws = new_ws(&f, "them-b").await;

    for status in ["merged", "discarded"] {
        sqlx::query("UPDATE workspaces SET status = ? WHERE id = ?").bind(status).bind(&ws.id).execute(f.engine.pool()).await.unwrap();
        let first = chat(&f, &conv.id, "thêm b.txt").await;
        assert_eq!(first["planError"], true, "{status}: {}", first["plan"]);
        assert!(first["plan"].as_str().unwrap().contains("đặt tên việc khác"), "{}", first["plan"]);
        assert!(f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.is_empty(), "không lưu kế hoạch");
    }
    sqlx::query("UPDATE workspaces SET status = 'open' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    let ok = chat(&f, &conv.id, "thêm b.txt").await;
    assert_eq!(ok["planError"], false, "việc đang mở được làm tiếp: {}", ok["plan"]);
    // Tên khác (them-c) không bị ảnh hưởng.
    sqlx::query("UPDATE workspaces SET status = 'merged' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    let other = chat(&f, &conv.id, "đổi tên việc TEN_KHAC").await;
    assert_eq!(other["planError"], false, "{}", other["plan"]);
}

#[test]
fn commit_title_rules() {
    use crate::workspaces::validate_commit_title as v;
    assert_eq!(v("  Thêm b.txt \n").unwrap().as_deref(), Some("Thêm b.txt"));
    assert_eq!(v("   ").unwrap(), None);
    assert!(v(&"a".repeat(100)).unwrap().is_some());
    let long = v(&"a".repeat(101)).unwrap_err().to_string();
    assert!(long.contains("100") && long.contains("101"), "{long}");
    // Tính theo ký tự, không theo byte: 100 chữ có dấu vẫn hợp lệ.
    assert!(v(&"ệ".repeat(100)).unwrap().is_some());
    assert!(v("dòng một\ndòng hai").unwrap_err().to_string().contains("một dòng"));
    assert!(v("dòng một\r\ndòng hai").is_err());
}

#[test]
fn squash_message_falls_back_and_ends_with_trailer() {
    use crate::lifecycle::squash_message_of;
    let body = |title: &str, criteria: &[&str]| -> crate::conversations::PlanBody {
        serde_json::from_value(json!({
            "title": title, "goal": "g", "workspace": "them-b", "steps": ["s"],
            "acceptance_criteria": criteria, "risk_level": "low"
        }))
        .unwrap()
    };
    let squash_message = |title: Option<&str>, summary: Option<&str>, plan: Option<&crate::conversations::PlanBody>| squash_message_of("id-1", "them-b", title, summary, plan, &[]);
    let plan = body("Thêm b.txt", &["b.txt chứa 'hai'", "test qua"]);

    // commit_title thắng; có tóm tắt, tiêu chí và dòng cuối là trailer.
    let (subject, text) = squash_message(Some("feat: thêm b"), Some("  Đã thêm b.txt.  "), Some(&plan));
    assert_eq!(subject, "feat: thêm b");
    assert_eq!(text, "Đã thêm b.txt.\n\nTiêu chí nghiệm thu:\n- b.txt chứa 'hai'\n- test qua\n\nKOOLA-Task: id-1");
    // Không commit_title: tiêu đề kế hoạch.
    assert_eq!(squash_message(None, None, Some(&plan)).0, "Thêm b.txt");
    // Không kế hoạch: tên việc, không có phần tiêu chí.
    let (subject, text) = squash_message(None, Some("tóm tắt"), None);
    assert_eq!(subject, "Việc 'them-b'");
    assert_eq!(text, "tóm tắt\n\nKOOLA-Task: id-1");
    // Tiêu đề kế hoạch quá dài hoặc nhiều dòng: lấy dòng đầu, cắt còn 100 ký tự.
    let long = body(&format!("{}\nphần sau", "x".repeat(150)), &["c"]);
    let subject = squash_message(None, None, Some(&long)).0;
    assert_eq!(subject.chars().count(), 100);
    assert!(subject.ends_with('…') && !subject.contains('\n'));

    // Có khai báo test bị xoá/đổi tên: phần riêng đặt SAU tiêu chí, TRƯỚC trailer; trailer vẫn là dòng cuối.
    let removed = vec![
        crate::workspaces::RemovedTest { test: "src/a.test.ts::cũ một".into(), reason: "luật đổi: nửa ngày nghỉ là 4 giờ".into() },
        crate::workspaces::RemovedTest { test: "src/a.test.ts::cũ hai".into(), reason: "gộp vào test mới".into() },
    ];
    let (_, text) = squash_message_of("id-1", "them-b", Some("feat: x"), Some("tóm tắt"), Some(&plan), &removed);
    assert_eq!(
        text,
        "tóm tắt\n\nTiêu chí nghiệm thu:\n- b.txt chứa 'hai'\n- test qua\n\nTest bị xoá/đổi tên:\n- src/a.test.ts::cũ một — luật đổi: nửa ngày nghỉ là 4 giờ\n- src/a.test.ts::cũ hai — gộp vào test mới\n\nKOOLA-Task: id-1"
    );
    assert_eq!(text.lines().last(), Some("KOOLA-Task: id-1"));
}

/// `request_merge` từ chối `commit_title` sai (việc giữ nguyên `open`), nhận tiêu đề đúng và lưu bản đã cắt khoảng trắng.
#[tokio::test]
async fn request_merge_validates_and_stores_commit_title() {
    let f = fixture("commit-title").await;
    full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let out = run_in_ws(&f, "coder", "viec-1", "thêm b").await;
    assert_eq!(out.status, "done", "{:?}", out.error);
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();

    let long = "t".repeat(120);
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong", "commit_title": long })).await.unwrap_err();
    assert!(err.contains("100 ký tự"), "{err}");
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong", "commit_title": "một\nhai" })).await.unwrap_err();
    assert!(err.contains("một dòng"), "{err}");
    let now = reload(&f, &ws.id).await;
    assert_eq!((now.status.as_str(), now.commit_title.as_deref()), ("open", None));

    tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong", "commit_title": "  Thêm b.txt  " })).await.unwrap();
    let now = reload(&f, &ws.id).await;
    assert_eq!((now.status.as_str(), now.commit_title.as_deref()), ("ready", Some("Thêm b.txt")));
    // Xin lại không nêu tiêu đề thì giữ tiêu đề cũ.
    tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong lần hai" })).await.unwrap();
    assert_eq!(reload(&f, &ws.id).await.commit_title.as_deref(), Some("Thêm b.txt"));
}

/// Merge tạo ĐÚNG MỘT commit trên nhánh gốc: cha là HEAD cũ, tiêu đề là `commit_title`, dòng cuối là `KOOLA-Task: <mã>`.
#[tokio::test]
async fn merge_creates_one_squash_commit_with_trailer() {
    let f = fixture("squash-merge").await;
    let repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    // Nhiều commit trên nhánh việc: commit điểm kiểm của lượt coder cộng thêm hai commit nữa.
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "thêm b").await.status, "done");
    commit_file(Path::new(&ws.path), "c.txt", "ba\n").await;
    commit_file(Path::new(&ws.path), "d.txt", "bốn\n").await;
    let checkpoints = git(&repo, &["rev-list", "--count", &format!("main..{}", ws.branch)]).await.parse::<u32>().unwrap();
    assert!(checkpoints >= 3, "{checkpoints}");
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();
    tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "Thêm b.txt, test qua", "commit_title": "feat: thêm b.txt" }))
        .await
        .unwrap();
    let before = git(&repo, &["rev-parse", "HEAD"]).await;

    let merged = f.engine.merge_workspace(&ws.id, false).await.unwrap();
    assert_eq!(merged.status, "merged");
    let head = git(&repo, &["rev-parse", "HEAD"]).await;
    assert_eq!(merged.merge_commit.as_deref(), Some(head.as_str()), "merge_commit là SHA của commit gộp");
    assert_eq!(git(&repo, &["rev-list", "--count", &format!("{before}..HEAD")]).await, "1", "đúng một commit mới");
    assert_eq!(git(&repo, &["rev-parse", "HEAD^"]).await, before);
    assert_eq!(git(&repo, &["rev-list", "--parents", "-n", "1", "HEAD"]).await.split_whitespace().count(), 2, "không phải commit merge");
    let message = git(&repo, &["log", "-1", "--format=%B"]).await;
    assert!(message.starts_with("feat: thêm b.txt\n\nThêm b.txt, test qua"), "{message}");
    assert!(message.ends_with(&format!("KOOLA-Task: {}", ws.id)), "{message}");
    assert!(repo.join("b.txt").exists() && repo.join("c.txt").exists() && repo.join("d.txt").exists());
}

/// Hook pre-commit của repo từ chối: checkout được khôi phục, việc vẫn `ready`, lỗi mang đầu ra của hook; bỏ hook thì merge lại được.
#[tokio::test]
async fn hook_failure_restores_checkout_and_keeps_task_ready() {
    let f = fixture("squash-hook").await;
    let repo = full_team(&f, "").await;
    let ws = ready_ws(&f, "viec-1").await;
    let hook = repo.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho 'hook của repo từ chối' >&2\nexit 1\n").unwrap();
    let before = git(&repo, &["rev-parse", "HEAD"]).await;

    let err = format!("{:#}", f.engine.merge_workspace(&ws.id, false).await.unwrap_err());
    assert!(err.contains("hook của repo từ chối"), "{err}");
    let stored = reload(&f, &ws.id).await;
    assert_eq!((stored.status.as_str(), stored.merge_commit.as_deref()), ("ready", None));
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).await, before, "không có commit mới");
    assert_eq!(git(&repo, &["status", "--porcelain"]).await, "", "không còn thay đổi đã stage");
    assert!(!repo.join("b.txt").exists());
    assert!(Path::new(&ws.path).exists(), "worktree của việc còn nguyên");

    std::fs::remove_file(&hook).unwrap();
    let merged = f.engine.merge_workspace(&ws.id, false).await.unwrap();
    assert_eq!(merged.status, "merged");
    assert!(repo.join("b.txt").exists());
}

/// Sự cố sau khi commit gộp xong nhưng trước khi ghi trạng thái: merge lại chỉ ghi `merged` với SHA đã có, không commit lần hai.
#[tokio::test]
async fn already_squashed_task_is_found_by_trailer() {
    let f = fixture("squash-crash").await;
    let repo = full_team(&f, "").await;
    let ws = ready_ws(&f, "viec-1").await;
    // Giả lập lần merge trước: commit gộp đã vào nhánh gốc nhưng DB vẫn `ready`.
    let team_repo = studio_workspace::TeamRepo::open_existing(&repo).await.unwrap();
    let sha = team_repo.squash_task(&ws.branch, "main", "feat: thêm b", &format!("tóm tắt\n\nKOOLA-Task: {}", ws.id)).await.unwrap();
    let count = git(&repo, &["rev-list", "--count", "main"]).await;
    assert_eq!(reload(&f, &ws.id).await.status, "ready");

    let merged = f.engine.merge_workspace(&ws.id, false).await.unwrap();
    assert_eq!((merged.status.as_str(), merged.merge_commit.as_deref()), ("merged", Some(sha.as_str())));
    assert_eq!(git(&repo, &["rev-list", "--count", "main"]).await, count, "không commit lần hai");
}

/// Lời dặn đầu lượt thực hiện nêu tối đa 8 tiêu đề commit gần nhất của nhánh gốc và cách dùng `commit_title`.
#[tokio::test]
async fn execute_preamble_lists_up_to_eight_recent_subjects() {
    let f = fixture("recent-subjects").await;
    let repo = full_team(&f, "").await;
    for i in 1..=10 {
        std::fs::write(repo.join(format!("f{i}.txt")), "x").unwrap();
        git(&repo, &["add", "-A"]).await;
        git(&repo, &["commit", "-m", &format!("fix: lần {i}")]).await;
    }
    let ws = new_ws(&f, "viec-1").await;
    let note = f.engine.commit_style_note(&ws).await;
    assert!(note.contains("commit_title") && note.contains("100 ký tự"), "{note}");
    assert!(note.contains("fix: lần 10") && note.contains("fix: lần 3"), "{note}");
    assert!(!note.contains("fix: lần 2\n") && !note.contains("fix: lần 1\n") && !note.contains("init"), "chỉ 8 tiêu đề gần nhất: {note}");
    assert_eq!(note.matches("    fix: lần").count(), 8);
}

/// Lời dặn đầu lượt THỰC HIỆN dựng thật (đúng hàm production dùng) cho việc code có hướng dẫn `removed_tests` và luật không đặt lại tên cũ,
/// cùng chỗ với hướng dẫn `commit_title`; không chỉ hằng số.
#[tokio::test]
async fn real_execute_preamble_carries_the_removed_tests_instruction_and_old_title_rule() {
    use crate::conversations::{execute_preamble, ExecutePreamble};
    let f = fixture("preamble-removed").await;
    let _repo = full_team(&f, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let commit_style = f.engine.commit_style_note(&ws).await;
    let preamble = execute_preamble(&ExecutePreamble {
        version: 1,
        who: "người dùng đã duyệt",
        ws: &ws,
        note: "",
        assign: "Giao coder kèm đủ bước",
        summary: "thay đổi gì",
        commit_style: &commit_style,
        rounds: 2,
        plan_json: "{}",
    });
    assert!(preamble.contains("THỰC HIỆN KẾ HOẠCH v1") && preamble.contains("viec-1"), "{preamble}");
    assert!(preamble.contains("`removed_tests`") && preamble.contains("KHÔNG BAO GIỜ bảo coder đặt lại tên cũ"), "{preamble}");
    assert!(preamble.contains("commit_title"), "hướng dẫn removed_tests nằm cùng lời dặn với commit_title: {preamble}");
    assert!(preamble.contains("skip"), "nêu cả test bị bỏ qua: {preamble}");
}

/// Lời dặn đầu lượt của lead, mô tả tool `request_merge` và prompt của agent đều nêu `removed_tests` và luật không đặt lại tên cũ.
#[test]
fn prompts_and_tool_schema_explain_removed_tests() {
    let note = crate::conversations::REMOVED_TESTS_NOTE;
    assert!(note.contains("`removed_tests`") && note.contains("KHÔNG BAO GIỜ") && note.contains("tên cũ"), "{note}");
    let tools = crate::tools::definitions(&["request_merge".to_string()]);
    let merge = tools.iter().find(|t| t["name"] == "request_merge").expect("có tool request_merge");
    let items = &merge["inputSchema"]["properties"]["removed_tests"]["items"];
    assert_eq!(items["additionalProperties"], false);
    assert_eq!(items["required"], json!(["test", "reason"]));
    assert!(merge["description"].as_str().unwrap().contains("removed_tests"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agents");
    for (file, needle) in [("coder.md", "đặt lại tên cũ"), ("tech-lead.md", "`removed_tests`")] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(text.contains(needle) && text.contains("KHÔNG BAO GIỜ"), "{file}");
    }
}
