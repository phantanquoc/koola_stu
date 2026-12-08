//! Test chạy test do engine làm (spec `engine-test-runs`): baseline có sẵn lỗi không chặn, test hỏng mới chặn, dùng lại baseline,
//! huỷ khi có lượt sửa, `request_merge` từ chối kèm chi tiết, hết giờ, dọn file test để lại, và dọn dòng dở dang khi mở app.
//! Dùng repo mẫu cục bộ chạy `node --test` (không cần mạng hay `npm install`).

use std::collections::BTreeMap;

use super::lifecycle::{commit_file, full_team, new_ws, reload, run_in_ws, tool};
use super::*;
use crate::testrun::HeadStart;

const ADD_OK: &str = "exports.add = (a, b) => a + b;\n";
const ADD_BROKEN: &str = "exports.add = (a, b) => a - b;\n";
const TESTS: &str = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/add.js');\n\
test('adds', () => assert.equal(add(1, 2), 3));\n\
test('legacy broken', () => assert.equal(1, 2));\n";
const SLOW: &str = "node -e \"setTimeout(() => {}, 60000)\"";

/// Repo mẫu: `adds` qua, `legacy broken` hỏng từ trước. `test_command` ghi đè lệnh test của project.
async fn sample_repo(f: &Fixture, test_command: &str, extra_toml: &str) -> PathBuf {
    let repo = full_team(f, "").await;
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("test")).unwrap();
    commit_file(&repo, "src/add.js", ADD_OK).await;
    commit_file(&repo, "test/sample.test.js", TESTS).await;
    write_project(&f.root, "coding", &format!("repo = \"repo\"\ntest_command = {test_command:?}\nteams = [\"coding\"]\n{extra_toml}"));
    repo
}

#[derive(Debug, sqlx::FromRow)]
struct Row {
    status: String,
    workspace_id: Option<String>,
    commit_sha: String,
    exit_code: Option<i64>,
    report_format: Option<String>,
    tests_json: Option<String>,
    new_failures_json: Option<String>,
    missing_json: Option<String>,
    output_tail: Option<String>,
    block_reason: Option<String>,
    id_scheme: i64,
}

async fn rows(f: &Fixture, kind: &str) -> Vec<Row> {
    sqlx::query_as(
        "SELECT status, workspace_id, commit_sha, exit_code, report_format, tests_json, new_failures_json, missing_json, output_tail, \
         block_reason, id_scheme \
         FROM test_runs WHERE kind = ? ORDER BY started_at, rowid",
    )
    .bind(kind)
    .fetch_all(f.engine.pool())
    .await
    .unwrap()
}

/// `tests_json` (mã thô → `{status, norm, seq}`) rút gọn còn mã thô → trạng thái.
fn statuses(json: &str) -> BTreeMap<String, String> {
    let all: BTreeMap<String, serde_json::Value> = serde_json::from_str(json).unwrap();
    all.into_iter().map(|(k, v)| (k, v["status"].as_str().unwrap().to_string())).collect()
}

fn ids(json: &Option<String>) -> Vec<String> {
    serde_json::from_str(json.as_deref().unwrap_or("[]")).unwrap()
}

/// Bắt đầu lần chạy test cho HEAD của việc và chờ nó xong.
async fn head_run(f: &Fixture, ws: &WorkspaceRow) -> Row {
    match f.engine.start_head_run(&ws.id).await.unwrap() {
        HeadStart::Running(wait) => wait.finished().await,
        _ => panic!("phải bắt đầu được lần chạy test cho HEAD của '{}'", ws.name),
    }
    let mut head = rows(f, "head").await;
    head.retain(|r| r.workspace_id.as_deref() == Some(ws.id.as_str()));
    head.pop().expect("phải có dòng test của việc")
}

/// Baseline đã có sẵn trong DB (không chạy gì): để thử các tình huống chỉ cần HEAD chạy.
async fn seed_baseline(f: &Fixture, ws: &WorkspaceRow, command: &str) {
    sqlx::query(
        "INSERT INTO test_runs (id, project, commit_sha, command, kind, status, exit_code, report_format, tests_json, finished_at, id_scheme) \
         VALUES ('bl-seed', 'coding', ?, ?, 'baseline', 'passed', 0, 'exit-code', '{}', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?)",
    )
    .bind(&ws.base_commit)
    .bind(command)
    .bind(crate::testrun::TEST_ID_SCHEME)
    .execute(f.engine.pool())
    .await
    .unwrap();
}

/// Dọn cuối test: chờ các lần đăng ký chạy test nền (sau lượt chạy, sau thao tác thất bại) xong, tắt test chậm còn đang chạy, chờ nó dừng.
async fn stop_tests(f: &Fixture, ws_id: &str) {
    f.engine.settle_triggers().await;
    drop(f.engine.lock_and_quiesce("coding", ws_id).await.unwrap());
    f.engine.settle_tests().await;
}

/// Lỗi có sẵn ở baseline không chặn; test hỏng mới và test bị mất thì chặn; baseline được dùng lại cho việc thứ hai.
#[tokio::test]
async fn preexisting_failures_do_not_block_but_new_failures_and_missing_tests_do() {
    let f = fixture("testrun-flow").await;
    sample_repo(&f, "node --test", "").await;

    // Lúc duyệt: baseline chạy ngay trong worktree của việc mới (HEAD còn ở commit gốc).
    let ws = new_ws(&f, "viec-1").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    let baseline = rows(&f, "baseline").await;
    assert_eq!(baseline.len(), 1, "{baseline:?}");
    let b = &baseline[0];
    assert_eq!((b.status.as_str(), b.workspace_id.as_deref(), b.commit_sha.as_str()), ("failed", Some(ws.id.as_str()), ws.base_commit.as_str()));
    assert_eq!((b.exit_code, b.report_format.as_deref()), (Some(1), Some("node-test")));
    let tests: BTreeMap<String, String> = statuses(b.tests_json.as_deref().unwrap());
    assert_eq!(tests.get("test/sample.test.js::adds").map(String::as_str), Some("passed"));
    assert_eq!(tests.get("test/sample.test.js::legacy broken").map(String::as_str), Some("failed"));
    assert!(b.output_tail.as_deref().unwrap().contains("legacy broken"), "{:?}", b.output_tail);
    // Chạy tại chỗ mà không để lại gì trong worktree.
    assert_eq!(git(Path::new(&ws.path), &["status", "--porcelain"]).await, "");

    // Coder sửa xong (không đụng test): test hỏng sẵn vẫn hỏng, nhưng KHÔNG chặn.
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "thêm b").await.status, "done");
    let head = rows(&f, "head").await.pop().unwrap();
    assert_eq!((head.status.as_str(), head.exit_code, head.report_format.as_deref()), ("passed", Some(1), Some("node-test")), "{head:?}");
    assert!(ids(&head.new_failures_json).is_empty() && ids(&head.missing_json).is_empty());
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();
    tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.expect("lỗi có sẵn không được chặn request_merge");
    assert_eq!(reload(&f, &ws.id).await.status, "ready");

    // Việc thứ hai cùng commit gốc: không chạy baseline mới, dùng lại dòng cũ.
    let ws2 = new_ws(&f, "viec-2").await;
    assert_eq!(ws2.base_commit, ws.base_commit);
    f.engine.baseline_for_new_task(&ws2, true).await;
    assert_eq!(run_in_ws(&f, "coder", "viec-2", "thêm b").await.status, "done");
    assert_eq!(rows(&f, "baseline").await.len(), 1, "baseline phải được dùng lại, không chạy lần nữa");
    let wt2 = PathBuf::from(&ws2.path);
    assert_eq!(rows(&f, "head").await.len(), 2);

    // Việc làm hỏng một test đang qua: chặn, liệt kê mã test và đầu ra; việc vẫn `open`.
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-2", "approved": true, "summary": "ổn" })).await.unwrap();
    commit_file(&wt2, "src/add.js", ADD_BROKEN).await;
    let bad = head_run(&f, &ws2).await;
    assert_eq!(bad.status, "failed", "{bad:?}");
    assert_eq!(ids(&bad.new_failures_json), vec!["test/sample.test.js::adds"]);
    assert!(ids(&bad.missing_json).is_empty());
    let g = f.engine.gate(&reload(&f, &ws2.id).await, None).await.unwrap();
    assert!(!g.ok && g.test_run.as_ref().unwrap().blocking(), "{:?}", g.missing);
    assert!(g.missing.contains(&"test HỎNG: 1 test mới hỏng, 0 test đang qua ở nhánh gốc nay biến mất".to_string()), "{:?}", g.missing);
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-2", "summary": "xong" })).await.unwrap_err();
    assert!(err.contains("Test mới hỏng (1):") && err.contains("\n  - test/sample.test.js::adds") && err.contains("Đầu ra test (phần cuối):"), "{err}");
    assert!(err.contains("legacy broken") && err.contains("test HỎNG"), "đầu ra test phải có trong thông báo: {err}");
    assert_eq!(reload(&f, &ws2.id).await.status, "open", "request_merge bị từ chối thì việc vẫn đang làm");

    // Sửa lại thì qua; xoá mất một test đang qua thì chặn với danh sách "thiếu".
    commit_file(&wt2, "src/add.js", ADD_OK).await;
    assert_eq!(head_run(&f, &ws2).await.status, "passed");
    commit_file(&wt2, "test/sample.test.js", &TESTS.replace("test('adds', () => assert.equal(add(1, 2), 3));\n", "")).await;
    let gone = head_run(&f, &ws2).await;
    assert_eq!(gone.status, "failed", "{gone:?}");
    assert_eq!((ids(&gone.new_failures_json), ids(&gone.missing_json)), (vec![], vec!["test/sample.test.js::adds".to_string()]));
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-2", "summary": "xong" })).await.unwrap_err();
    assert!(err.contains("Test từng qua ở nhánh gốc nay biến mất mà chưa khai báo (1):") && err.contains("\n  - test/sample.test.js::adds"),"{err}");
}

/// Chưa commit hết thì không chạy test (kết quả sẽ mô tả code chưa được chốt); chạy ngay khi đã commit.
#[tokio::test]
async fn head_run_waits_for_everything_to_be_committed() {
    let f = fixture("testrun-dirty").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    std::fs::write(wt.join("tam.txt"), "chưa commit").unwrap();
    assert!(matches!(f.engine.start_head_run(&ws.id).await.unwrap(), HeadStart::NotApplicable));
    assert!(rows(&f, "head").await.is_empty());
    std::fs::remove_file(wt.join("tam.txt")).unwrap();
    assert_eq!(head_run(&f, &ws).await.status, "passed", "không có thay đổi nào, test hỏng sẵn không chặn");
    // Đã có kết quả đã xong cho HEAD này: không chạy lại.
    assert!(matches!(f.engine.start_head_run(&ws.id).await.unwrap(), HeadStart::Finished));
    assert_eq!(rows(&f, "head").await.len(), 1);
}

/// Lượt có quyền sửa bắt đầu thì test đang chạy bị tắt TRƯỚC khi dòng lượt chạy được ghi.
#[tokio::test]
async fn modifier_start_cancels_a_running_test_before_its_run_row_exists() {
    let f = fixture("testrun-cancel").await;
    sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    seed_baseline(&f, &ws, SLOW).await;
    let HeadStart::Running(_wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("phải chạy test") };
    for _ in 0..100 {
        if rows(&f, "head").await.first().is_some_and(|r| r.status == "running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await; // để tiến trình test kịp chạy
    assert_eq!(rows(&f, "head").await[0].status, "running");

    let began = std::time::Instant::now();
    let started = f
        .engine
        .start_run(StartRun {
            agent: "coder".into(),
            prompt: "KHONG_BAO".into(),
            team: Some("coding".into()),
            team_template: None,
            runtime: None,
            max_budget_usd: None,
            workspace: Some("viec-1".into()),
        })
        .await
        .unwrap();
    assert!(began.elapsed() < Duration::from_secs(30), "tiến trình test phải bị tắt ngay, không chờ hết 60 giây");
    let head = rows(&f, "head").await;
    assert_eq!(head[0].status, "cancelled", "{head:?}");
    let (finished, run_started): (String, String) = sqlx::query_as(
        "SELECT (SELECT finished_at FROM test_runs WHERE kind = 'head' ORDER BY started_at LIMIT 1), started_at FROM runs WHERE id = ?",
    )
    .bind(&started.id)
    .fetch_one(f.engine.pool())
    .await
    .unwrap();
    assert!(finished <= run_started, "dòng test phải được chốt `cancelled` trước khi dòng lượt chạy có ({finished} <= {run_started})");
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    // Lượt sửa xong lại chạy test cho HEAD mới (chậm): tắt để test kết thúc nhanh.
    stop_tests(&f, &ws.id).await;
    f.engine.settle_tests().await;
}

/// `request_merge` chờ test của HEAD; hết thời gian chờ mà test chưa xong thì báo gọi lại sau, không đổi trạng thái việc.
#[tokio::test]
async fn request_merge_asks_to_retry_while_the_test_is_still_running() {
    let f = fixture("testrun-wait").await;
    sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    seed_baseline(&f, &ws, SLOW).await;
    f.engine.set_test_wait(Duration::from_secs(1));
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.unwrap_err();
    assert!(err.contains("đang chạy chưa xong") && err.contains("gọi lại request_merge sau"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    // Gọi lại thì dùng lại lần chạy đang có (không chạy thêm).
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.unwrap_err();
    assert!(err.contains("đang chạy chưa xong"), "{err}");
    assert_eq!(rows(&f, "head").await.len(), 1);
    stop_tests(&f, &ws.id).await;
    assert_eq!(rows(&f, "head").await[0].status, "cancelled");
}

/// Quá giờ: tắt cả cây tiến trình, dòng test là `error` kèm ghi chú.
#[tokio::test]
async fn timeout_kills_the_test_and_records_an_error() {
    let f = fixture("testrun-timeout").await;
    sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    seed_baseline(&f, &ws, SLOW).await;
    f.engine.set_test_limit(Duration::from_secs(2));
    let began = std::time::Instant::now();
    let row = head_run(&f, &ws).await;
    assert!(began.elapsed() < Duration::from_secs(30));
    assert_eq!(row.status, "error", "{row:?}");
    assert!(row.output_tail.as_deref().unwrap().contains("quá 2 giây"), "{:?}", row.output_tail);
    let g = f.engine.gate(&ws, None).await.unwrap();
    assert!(g.missing.contains(&"không chạy được test (xem đầu ra test)".to_string()), "{:?}", g.missing);
}

/// File lần chạy test để lại bị dọn (file mới chưa ignore, file đã theo dõi bị sửa); file chỉ để trên máy (`copy_files`) thì giữ nguyên.
#[tokio::test]
async fn artifacts_left_by_a_test_run_are_cleaned_but_copy_files_are_kept() {
    let f = fixture("testrun-artifacts").await;
    let repo = sample_repo(&f, "node make-artifacts.js", "copy_files = [\".env\"]\n").await;
    commit_file(&repo, "snap.txt", "gốc\n").await;
    commit_file(
        &repo,
        "make-artifacts.js",
        "const fs = require('fs');\nfs.mkdirSync('coverage', { recursive: true });\nfs.writeFileSync('coverage/out.json', '{}');\n\
fs.writeFileSync('snap.txt', 'đổi\\n');\nfs.appendFileSync('.env', 'THEM=1\\n');\n",
    )
    .await;
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    let ws = new_ws(&f, "viec-1").await;
    std::fs::write(Path::new(&ws.path).join(".env"), "SECRET=1\n").unwrap();
    let row = head_run(&f, &ws).await;
    assert_eq!((row.status.as_str(), row.report_format.as_deref()), ("passed", Some("exit-code")), "{row:?}");
    let wt = PathBuf::from(&ws.path);
    assert!(!wt.join("coverage").exists(), "file mới chưa ignore phải bị xoá");
    assert_eq!(std::fs::read_to_string(wt.join("snap.txt")).unwrap().trim(), "gốc", "file đã theo dõi phải được khôi phục");
    assert!(std::fs::read_to_string(wt.join(".env")).unwrap().contains("THEM=1"), "file trong copy_files không bị đụng");
    assert_eq!(git(&wt, &["status", "--porcelain"]).await, "?? .env", "chỉ còn file chỉ để trên máy");
    // Baseline chạy trong worktree tạm: worktree tạm bị gỡ, repo của người dùng không còn worktree thừa.
    assert_eq!(rows(&f, "baseline").await.len(), 1);
    let listed = git(&repo, &["worktree", "list", "--porcelain"]).await;
    assert_eq!(listed.matches("worktree ").count(), 2, "chỉ repo chính và worktree của việc: {listed}");
    assert!(!f.root.join("work/.tb").exists() || std::fs::read_dir(f.root.join("work/.tb")).unwrap().count() == 0);
}

/// Huỷ việc khi test đang chạy: tắt test rồi mới xoá worktree.
#[tokio::test]
async fn discarding_a_task_cancels_its_running_test() {
    let f = fixture("testrun-discard").await;
    sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    seed_baseline(&f, &ws, SLOW).await;
    let HeadStart::Running(_wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("phải chạy test") };
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let began = std::time::Instant::now();
    let discarded = f.engine.discard_workspace(&ws.id).await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(30));
    assert_eq!(discarded.status, "discarded");
    assert_eq!(rows(&f, "head").await[0].status, "cancelled");
    assert!(!Path::new(&ws.path).exists());
}

/// Hai file cùng có test `returns 400`, chỉ file `b` hỏng; thứ tự hai file xong khác nhau giữa baseline và HEAD. Mã test mang đường dẫn
/// file nên không va nhau, hai bên cho cùng tập mã và không có "test mới hỏng" giả (reporter `junit` của Node 22 không ghi file).
#[tokio::test]
async fn same_test_name_in_two_node_files_never_collides_or_depends_on_completion_order() {
    let f = fixture("testrun-samename").await;
    let repo = full_team(&f, "").await;
    std::fs::create_dir_all(repo.join("test")).unwrap();
    let slow_a = |ms: u32| {
        format!("const test = require('node:test');\ntest('returns 400', async () => {{ await new Promise((r) => setTimeout(r, {ms})); }});\n")
    };
    commit_file(&repo, "test/a.test.js", &slow_a(1500)).await;
    commit_file(&repo, "test/b.test.js", "const test = require('node:test');\ntest('returns 400', () => { throw new Error('b hỏng'); });\n").await;
    write_project(&f.root, "coding", "repo = \"repo\"\ntest_command = \"node --test\"\nteams = [\"coding\"]\n");

    let ws = new_ws(&f, "viec-1").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    let baseline = rows(&f, "baseline").await.pop().expect("phải có baseline");
    assert_eq!((baseline.status.as_str(), baseline.report_format.as_deref()), ("failed", Some("node-test")), "{baseline:?}");
    let base_tests: BTreeMap<String, String> = statuses(baseline.tests_json.as_deref().unwrap());
    let expected: BTreeMap<String, String> = [
        ("test/a.test.js::returns 400".to_string(), "passed".to_string()),
        ("test/b.test.js::returns 400".to_string(), "failed".to_string()),
    ]
    .into();
    assert_eq!(base_tests, expected);

    // HEAD: file `a` xong ngay (nay `b` không còn xong sau `a`): thứ tự hoàn thành đổi, mã không đổi.
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "test/a.test.js", &slow_a(0)).await;
    let head = head_run(&f, &ws).await;
    let head_tests: BTreeMap<String, String> = statuses(head.tests_json.as_deref().unwrap());
    assert_eq!(head_tests, base_tests);
    assert_eq!(head.status, "passed", "test hỏng sẵn ở b không phải test mới hỏng: {head:?}");
    assert!(ids(&head.new_failures_json).is_empty() && ids(&head.missing_json).is_empty(), "{head:?}");
}

/// Mở lại app: lần chạy test còn `running` (app đóng giữa chừng) thành `error`.
#[tokio::test]
async fn open_marks_unfinished_test_runs_as_errors() {
    let f = fixture("testrun-reopen").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    sqlx::query("INSERT INTO test_runs (id, project, workspace_id, commit_sha, command, kind, status) VALUES ('dang-do', 'coding', ?, 'abc', 'node --test', 'head', 'running')")
        .bind(&ws.id)
        .execute(f.engine.pool())
        .await
        .unwrap();
    let again = Engine::open(config(&f.root), Arc::new(|_| {})).await.unwrap();
    let (status, tail, finished): (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT status, output_tail, finished_at FROM test_runs WHERE id = 'dang-do'").fetch_one(again.pool()).await.unwrap();
    assert_eq!(status, "error");
    assert!(tail.unwrap().contains("app đã đóng khi đang chạy test") && finished.is_some());
    // Baseline lỗi vì app đóng không được dùng lại như baseline "lỗi".
    sqlx::query("INSERT INTO test_runs (id, project, commit_sha, command, kind, status, output_tail) VALUES ('bl-dang-do', 'coding', ?, 'node --test', 'baseline', 'error', 'app đã đóng khi đang chạy test')")
        .bind(&ws.base_commit)
        .execute(again.pool())
        .await
        .unwrap();
    again.baseline_for_new_task(&ws, true).await;
    assert_eq!(rows(&f, "baseline").await.len(), 2, "baseline phải chạy lại, không dùng lại dòng bị đóng giữa chừng");
}

/// Baseline lỗi (không chạy được) KHÔNG làm hỏng việc duyệt và được lưu để xem, nhưng KHÔNG phải kết quả dùng lại: lần `ensure_baseline`
/// sau chạy lại. Khi vẫn không có baseline dùng được thì so sánh rơi về "HEAD phải thoát 0".
#[tokio::test]
async fn an_errored_baseline_is_retried_and_comparison_falls_back_to_exit_code_rules() {
    let f = fixture("testrun-errbase").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    // Baseline đã ghi `error` (không phải do app đóng): được giữ lại nhưng lần sau chạy lại, không dùng như một kết quả.
    sqlx::query("INSERT INTO test_runs (id, project, commit_sha, command, kind, status, output_tail) VALUES ('bl-loi', 'coding', ?, 'node --test', 'baseline', 'error', 'setup lỗi')")
        .bind(&ws.base_commit)
        .execute(f.engine.pool())
        .await
        .unwrap();
    f.engine.baseline_for_new_task(&ws, true).await;
    let base = rows(&f, "baseline").await;
    assert_eq!(base.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), ["error", "failed"], "{base:?}");
    // Từ đây có baseline dùng được (`failed` vì `legacy broken`): lần sau dùng lại, không chạy nữa.
    f.engine.baseline_for_new_task(&ws, true).await;
    assert_eq!(rows(&f, "baseline").await.len(), 2);

    // Chuẩn bị worktree chưa xong (setup lỗi): không chạy baseline, để khỏi lưu baseline sai của môi trường hỏng.
    let ws2 = new_ws(&f, "viec-2").await;
    sqlx::query("DELETE FROM test_runs").execute(f.engine.pool()).await.unwrap();
    f.engine.baseline_for_new_task(&ws2, false).await;
    assert!(rows(&f, "baseline").await.is_empty());

    // Setup luôn lỗi trong worktree tạm của baseline: baseline `error`, mọi lần HEAD sau đó thử lại baseline, và HEAD phải thoát 0.
    write_project(
        &f.root,
        "coding",
        "repo = \"repo\"\ntest_command = \"node --test\"\nsetup_command = \"node -e \\\"process.exit(1)\\\"\"\nteams = [\"coding\"]\n",
    );
    let ws3 = new_ws(&f, "viec-3").await;
    let row = head_run(&f, &ws3).await;
    assert_eq!(rows(&f, "baseline").await.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), ["error"]);
    // `legacy broken` làm lần chạy thoát 1 và không có baseline dùng được: HEAD phải thoát 0 nên chặn.
    assert_eq!(row.status, "failed", "{row:?}");
    assert!(ids(&row.new_failures_json).is_empty());
    assert_eq!(row.block_reason.as_deref(), Some("no_baseline"), "qua đường so sánh thật: baseline lỗi nên lý do là no_baseline");
    commit_file(Path::new(&ws3.path), "x.txt", "x\n").await;
    head_run(&f, &ws3).await;
    assert_eq!(rows(&f, "baseline").await.len(), 2, "baseline lỗi phải được thử lại ở lần HEAD kế tiếp");
}

/// Đợi lần chạy test đầu tiên ở trạng thái `running` và tiến trình test kịp chạy.
async fn await_running_head(f: &Fixture) {
    for _ in 0..100 {
        if rows(f, "head").await.first().is_some_and(|r| r.status == "running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(rows(f, "head").await[0].status, "running");
}

/// Hồi quy mất dữ liệu: cập nhật từ nhánh gốc khi test đang chạy. Test PHẢI bị tắt trước khi gộp, nếu không lúc nó xong
/// `restore_after_run` khôi phục các file đã gộp về HEAD, xoá dấu xung đột và phần sạch của nhánh gốc còn `MERGE_HEAD` thì ở lại.
#[tokio::test]
async fn sync_cancels_a_running_test_so_conflict_state_and_base_changes_survive() {
    let f = fixture("testrun-sync-conflict").await;
    let repo = sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "a.txt", "của việc\n").await;
    seed_baseline(&f, &ws, SLOW).await;
    commit_file(&repo, "a.txt", "của gốc\n").await;
    commit_file(&repo, "c.txt", "sạch của gốc\n").await;
    let HeadStart::Running(_wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("phải chạy test") };
    await_running_head(&f).await;

    let synced = f.engine.sync_workspace(&ws.id).await.unwrap();
    assert_eq!(synced.state, "conflict");
    // Test đã bị tắt TRƯỚC khi gộp: dòng đã chốt `cancelled` và không còn việc nền nào có thể dọn đè lên worktree.
    assert_eq!(rows(&f, "head").await[0].status, "cancelled");
    f.engine.settle_tests().await;
    f.engine.wait_for(synced.run_id.as_deref().unwrap(), Duration::from_secs(60)).await.unwrap().unwrap();
    f.engine.settle_tests().await;

    assert!(studio_workspace::merge_in_progress(&wt).await.unwrap(), "MERGE_HEAD phải còn");
    assert!(std::fs::read_to_string(wt.join("a.txt")).unwrap().contains("<<<<<<<"), "dấu xung đột phải còn");
    assert_eq!(std::fs::read_to_string(wt.join("c.txt")).unwrap().replace("\r\n", "\n"), "sạch của gốc\n", "thay đổi sạch của nhánh gốc phải còn");
    let status = git(&wt, &["status", "--porcelain"]).await;
    assert!(status.contains("UU a.txt") && status.contains("c.txt"), "{status}");
}

/// Huỷ cập nhật khi có test đang chạy: test PHẢI bị tắt TRƯỚC `merge --abort`, không chỉ "đã tắt khi hàm trả về". Lần gộp xung đột có từ
/// TRƯỚC khi test bắt đầu (đăng ký thẳng bằng `start_job` vì `start_head_run` từ chối việc đang xung đột). Lệnh "test" là một script
/// cứ 20ms ghi lại `MERGE_HEAD` còn hay mất: nếu `abort_sync` đụng worktree khi test còn sống, log có dòng `0`.
#[tokio::test]
async fn abort_sync_cancels_a_running_test_before_it_mutates_the_worktree() {
    let f = fixture("testrun-abort-sync").await;
    let repo = sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "a.txt", "của việc\n").await;
    seed_baseline(&f, &ws, SLOW).await;
    commit_file(&repo, "a.txt", "của gốc\n").await;
    assert!(matches!(studio_workspace::sync_from_base(&wt, "main").await.unwrap(), studio_workspace::SyncOutcome::Conflict(_)));
    sqlx::query("UPDATE workspaces SET conflict_files = '[\"a.txt\"]' WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    assert!(studio_workspace::merge_in_progress(&wt).await.unwrap());

    let slash = |p: &str| p.replace(char::from(92), "/");
    let merge_head = format!("{}/MERGE_HEAD", slash(&git(&wt, &["rev-parse", "--absolute-git-dir"]).await));
    let log = f.root.join("poll.log");
    let script = f.root.join("poll.js");
    std::fs::write(
        &script,
        "const fs = require('fs');\nconst [mh, log] = process.argv.slice(2);\n\
         setInterval(() => fs.appendFileSync(log, fs.existsSync(mh) ? '1\\n' : '0\\n'), 20);\n",
    )
    .unwrap();
    let command = format!("node \"{}\" \"{merge_head}\" \"{}\"", slash(&script.to_string_lossy()), slash(&log.to_string_lossy()));
    let head = studio_workspace::head_sha(&wt).await.unwrap();
    let (engine, root) = (f.engine.clone(), wt.clone());
    let _wait = f
        .engine
        .start_job(&ws.id, &head, "head", false, move |cancel| async move {
            let _ = engine.run_command(&root, &command, &[], &cancel, false).await;
        })
        .await;
    for _ in 0..100 {
        if std::fs::read_to_string(&log).is_ok_and(|l| l.contains('1')) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(std::fs::read_to_string(&log).unwrap().contains('1'), "test phải chạy và thấy MERGE_HEAD trước khi huỷ cập nhật");

    let row = f.engine.abort_sync(&ws.id).await.unwrap();
    assert!(row.conflict_files.is_none());
    let seen = std::fs::read_to_string(&log).unwrap();
    assert!(!seen.contains('0'), "test còn sống khi MERGE_HEAD đã mất: abort_sync đụng worktree TRƯỚC khi tắt test");
    // Kết quả huỷ nguyên vẹn: không còn merge, a.txt về bản của việc, không file dư.
    assert!(!studio_workspace::merge_in_progress(&wt).await.unwrap());
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap().replace("\r\n", "\n"), "của việc\n");
    assert_eq!(git(&wt, &["status", "--porcelain"]).await, "");
    // Huỷ xong không đổi HEAD: engine chạy lại test cho HEAD hiện tại (xem `abort_sync`); dọn để test kết thúc nhanh.
    stop_tests(&f, &ws.id).await;
}

/// Duyệt lại việc có sẵn chưa chuẩn bị xong (chuẩn bị lại worktree) khi test đang chạy: tắt test trước khi chuẩn bị lại.
#[tokio::test]
async fn re_prepare_on_approval_cancels_a_running_test() {
    let f = fixture("testrun-reprepare").await;
    sample_repo(&f, SLOW, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;
    let plan = f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.remove(0);
    let ws = new_ws(&f, &plan.body.workspace).await;
    sqlx::query("UPDATE workspaces SET prepared_at = NULL WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    seed_baseline(&f, &ws, SLOW).await;
    let HeadStart::Running(_wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("phải chạy test") };
    await_running_head(&f).await;

    f.engine.set_test_wait(Duration::from_secs(1)); // lượt lead giả gọi request_merge: đừng chờ test chậm 10 phút
    let started = f.engine.approve_plan(&plan.id, "user").await.unwrap();
    assert_eq!(rows(&f, "head").await[0].status, "cancelled", "test phải tắt xong trước khi chuẩn bị lại và mở lượt lead");
    assert!(reload(&f, &ws.id).await.prepared_at.is_some());
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    stop_tests(&f, &ws.id).await; // lần chạy test chậm do request_merge của lượt lead giả mở
    f.engine.settle_tests().await;
}

/// Mở app: worktree tạm của baseline còn đăng ký (app đóng giữa chừng) bị gỡ; worktree khác thì giữ nguyên.
#[tokio::test]
async fn open_removes_leftover_baseline_worktrees_only() {
    let f = fixture("testrun-leftover-tb").await;
    let repo = sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    let leftover = f.root.join("work").join(".tb").join("deadbeef");
    let decoy = f.root.join("khac-wt");
    git(&repo, &["worktree", "add", "--detach", &leftover.to_string_lossy(), "HEAD"]).await;
    git(&repo, &["worktree", "add", "--detach", &decoy.to_string_lossy(), "HEAD"]).await;
    assert!(leftover.exists() && decoy.exists());

    let _again = Engine::open(config(&f.root), Arc::new(|_| {})).await.unwrap();
    assert!(!leftover.exists(), "worktree tạm của baseline phải được gỡ");
    let listed = git(&repo, &["worktree", "list", "--porcelain"]).await.replace('\\', "/");
    assert!(!listed.contains("/.tb/deadbeef"), "{listed}");
    assert!(decoy.exists() && listed.contains("khac-wt"), "worktree ngoài `.tb` không được đụng: {listed}");
    assert!(Path::new(&ws.path).exists() && listed.contains("viec-1"), "worktree của việc không được đụng: {listed}");
}

// ---------------------------------------------------------------------------------------------------------------------
// Việc nền chết bất thường, huỷ ở các đường còn lại, chuẩn bị không giữ khoá
// ---------------------------------------------------------------------------------------------------------------------

/// Việc nền panic: sổ đăng ký được dọn, dòng test thành `error` (không kẹt `running`), người chờ không treo, `lock_and_quiesce` trả về
/// ngay và đăng ký việc nền mới vẫn được (trước đây vòng lặp của `start_job` quay mãi khi giữ khoá project).
#[tokio::test]
async fn a_panicking_test_job_deregisters_marks_its_row_error_and_never_hangs_waiters() {
    let f = fixture("testrun-panic").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    let (engine, ws_id, base) = (f.engine.clone(), ws.id.clone(), ws.base_commit.clone());
    let wait = f
        .engine
        .start_job(&ws.id, &ws.base_commit, "head", false, move |_cancel| async move {
            engine.insert_test_run("coding", Some(&ws_id), &base, "node --test", "head").await.unwrap();
            panic!("thử nghiệm: việc nền chết giữa chừng");
        })
        .await;
    tokio::time::timeout(Duration::from_secs(10), wait.finished()).await.expect("người chờ không được treo khi việc nền panic");
    assert!(!f.engine.has_test_job(&ws.id), "sổ đăng ký phải được dọn");
    let head = rows(&f, "head").await;
    assert_eq!(head.len(), 1);
    assert_eq!(head[0].status, "error", "{head:?}");
    assert!(head[0].output_tail.as_deref().unwrap().contains("dừng đột ngột"), "{:?}", head[0].output_tail);

    // Khoá rồi tắt: không treo. Đăng ký việc nền khác ngay sau đó cũng không treo.
    let guard = tokio::time::timeout(Duration::from_secs(5), f.engine.lock_and_quiesce("coding", &ws.id)).await.expect("lock_and_quiesce treo");
    drop(guard.unwrap());
    let again = tokio::time::timeout(Duration::from_secs(5), f.engine.start_job(&ws.id, &ws.base_commit, "head", false, |_c| async {})).await;
    tokio::time::timeout(Duration::from_secs(5), again.expect("start_job treo").finished()).await.unwrap();
}

/// Duyệt (huỷ) trong lúc chạy test: merge tắt test rồi mới gộp.
#[tokio::test]
async fn merge_cancels_a_running_test() {
    let f = fixture("testrun-merge").await;
    sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    commit_file(Path::new(&ws.path), "b.txt", "việc\n").await;
    seed_baseline(&f, &ws, SLOW).await;
    let HeadStart::Running(_wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("phải chạy test") };
    await_running_head(&f).await;
    let began = std::time::Instant::now();
    let merged = f.engine.merge_workspace(&ws.id, true).await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(30), "merge phải tắt test ngay, không chờ hết 60 giây");
    assert_eq!(merged.status, "merged");
    assert_eq!(rows(&f, "head").await[0].status, "cancelled");
    f.engine.settle_triggers().await;
    assert!(!f.engine.has_test_job(&ws.id), "việc đã merge không được chạy lại test");
}

/// Merge thất bại (chưa xin merge) đã tắt test đang chạy: engine chạy lại test cho HEAD, cổng không kẹt ở "chưa có kết quả test".
#[tokio::test]
async fn a_failed_merge_restarts_the_cancelled_test() {
    let f = fixture("testrun-merge-fail").await;
    sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    commit_file(Path::new(&ws.path), "b.txt", "việc\n").await;
    seed_baseline(&f, &ws, SLOW).await;
    let HeadStart::Running(_wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("phải chạy test") };
    await_running_head(&f).await;
    let err = f.engine.merge_workspace(&ws.id, false).await.unwrap_err();
    assert!(err.to_string().contains("chưa xin merge"), "{err}");
    for _ in 0..100 {
        if rows(&f, "head").await.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let head = rows(&f, "head").await;
    assert_eq!(head.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), ["cancelled", "running"], "{head:?}");
    stop_tests(&f, &ws.id).await;
}

/// Dọn việc đã huỷ khi test còn chạy: tắt test rồi mới gỡ worktree.
#[tokio::test]
async fn cleanup_cancels_a_running_test_before_removing_the_worktree() {
    let f = fixture("testrun-cleanup").await;
    sample_repo(&f, SLOW, "").await;
    let ws = new_ws(&f, "viec-1").await;
    seed_baseline(&f, &ws, SLOW).await;
    let HeadStart::Running(_wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("phải chạy test") };
    await_running_head(&f).await;
    // Dựng trạng thái "đã huỷ mà chưa dọn xong" (lần dọn trước bị ngắt) nhưng việc nền còn đăng ký.
    sqlx::query("UPDATE workspaces SET status = 'discarded', cleanup_pending = 1 WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    let began = std::time::Instant::now();
    let cleaned = f.engine.cleanup_workspace(&ws.id).await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(30));
    assert!(!cleaned.cleanup_pending && !Path::new(&ws.path).exists());
    assert_eq!(rows(&f, "head").await[0].status, "cancelled");
    assert!(!f.engine.has_test_job(&ws.id));
}

/// Huỷ (khi việc nền đang chờ khoá baseline của việc khác) phải ngắt được lúc chờ, không đợi baseline kia chạy xong.
#[tokio::test]
async fn cancel_interrupts_a_head_run_waiting_for_another_tasks_baseline() {
    let f = fixture("testrun-baseline-wait").await;
    sample_repo(&f, SLOW, "").await;
    let a = new_ws(&f, "viec-a").await;
    let b = new_ws(&f, "viec-b").await;
    assert_eq!(a.base_commit, b.base_commit, "cùng commit gốc nên cùng khoá baseline");
    // Việc A: baseline chậm chạy tại chỗ, giữ khoá baseline.
    let (engine, a2) = (f.engine.clone(), a.clone());
    let bg = tokio::spawn(async move { engine.baseline_for_new_task(&a2, true).await });
    for _ in 0..100 {
        if rows(&f, "baseline").await.first().is_some_and(|r| r.status == "running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(rows(&f, "baseline").await[0].status, "running");
    // Việc B: lần chạy HEAD xếp hàng sau baseline đó.
    let HeadStart::Running(_wait) = f.engine.start_head_run(&b.id).await.unwrap() else { panic!("phải chạy test") };
    for _ in 0..100 {
        if rows(&f, "head").await.first().is_some_and(|r| r.status == "running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let began = std::time::Instant::now();
    let guard = tokio::time::timeout(Duration::from_secs(10), f.engine.lock_and_quiesce("coding", &b.id)).await.expect("huỷ phải ngắt được lúc chờ baseline");
    drop(guard.unwrap());
    assert!(began.elapsed() < Duration::from_secs(10));
    let head = rows(&f, "head").await;
    assert_eq!(head[0].status, "cancelled", "{head:?}");
    assert_eq!(rows(&f, "baseline").await[0].status, "running", "baseline của việc A không bị đụng");

    stop_tests(&f, &a.id).await;
    bg.await.unwrap();
}

/// Không chụp được trạng thái worktree trước khi chạy thì KHÔNG chạy lệnh test (dọn với ảnh rỗng sẽ xoá nhầm thay đổi chưa commit):
/// trả `error` kèm lý do. Thư mục không phải repo git làm `git status` lỗi, nên tái hiện chắc chắn. Worktree bỏ đi (`disposable`) thì
/// không cần ảnh chụp và vẫn chạy.
#[tokio::test]
async fn a_failed_pre_run_snapshot_does_not_run_the_test() {
    let f = fixture("testrun-snapshot").await;
    sample_repo(&f, "node --test", "").await;
    let dir = f.root.join("khong-phai-repo");
    std::fs::create_dir_all(&dir).unwrap();
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let command = "node -e \"require('fs').writeFileSync('ran.txt', 'x')\"";
    match f.engine.run_command(&dir, command, &[], &cancel, false).await {
        crate::testrun::Ran::Error { tail } => assert!(tail.contains("không chụp được trạng thái worktree"), "{tail}"),
        _ => panic!("phải là lỗi, không chạy test"),
    }
    assert!(!dir.join("ran.txt").exists(), "lệnh test không được chạy khi không chụp được ảnh");
    assert!(matches!(f.engine.run_command(&dir, command, &[], &cancel, true).await, crate::testrun::Ran::Finished { .. }));
    assert!(dir.join("ran.txt").exists());
}

/// Dọn sau lần chạy thất bại thì lần chạy KHÔNG được coi là qua: dòng `error` kèm ghi chú (trước đây chỉ `tracing::warn`). Lệnh test làm
/// hỏng index của worktree nên `git status` khi dọn lỗi.
#[tokio::test]
async fn a_failed_restore_after_the_run_is_recorded_as_an_error_row() {
    let f = fixture("testrun-restore-fail").await;
    let command = "node -e \"const p = require('child_process').execSync('git rev-parse --absolute-git-dir').toString().trim(); require('fs').writeFileSync(p + '/index', 'rác')\"";
    sample_repo(&f, command, "").await;
    let ws = new_ws(&f, "viec-1").await;
    let row = head_run(&f, &ws).await;
    assert_eq!(row.status, "error", "{row:?}");
    assert!(row.output_tail.as_deref().unwrap().contains("không dọn được worktree sau khi chạy test"), "{:?}", row.output_tail);
    let baseline = rows(&f, "baseline").await;
    assert_eq!(baseline.len(), 1);
    assert_eq!(baseline[0].status, "passed", "baseline trong worktree tạm bỏ đi không cần dọn: {baseline:?}");
}

/// Duyệt lại một việc đã chuẩn bị xong không tắt test đang chạy (lượt lead không sửa gì).
#[tokio::test]
async fn approving_a_prepared_task_does_not_cancel_its_running_test() {
    let f = fixture("testrun-approve-prepared").await;
    sample_repo(&f, SLOW, "").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;
    let plan = f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.remove(0);
    let ws = new_ws(&f, &plan.body.workspace).await;
    assert!(ws.prepared_at.is_some());
    seed_baseline(&f, &ws, SLOW).await;
    let HeadStart::Running(_wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("phải chạy test") };
    await_running_head(&f).await;
    f.engine.set_test_wait(Duration::from_secs(1));
    let started = f.engine.approve_plan(&plan.id, "user").await.unwrap();
    assert_eq!(rows(&f, "head").await[0].status, "running", "không có gì cần chuẩn bị thì không được tắt test");
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    stop_tests(&f, &ws.id).await;
}

/// Chuẩn bị lại khi duyệt (setup chậm) KHÔNG giữ khoá project: project khác thao tác được, còn mọi thứ đụng việc đang chuẩn bị đều bị từ
/// chối bằng thông báo rõ ràng cho tới khi xong.
#[tokio::test]
async fn re_preparing_on_approval_releases_the_project_lock_but_blocks_the_task() {
    let f = fixture("testrun-prepare-lock").await;
    sample_repo(&f, SLOW, "setup_command = \"node -e \\\"setTimeout(() => {}, 4000)\\\"\"\n").await;
    let conv = f.engine.create_conversation("coding", None).await.unwrap();
    chat(&f, &conv.id, "thêm b.txt").await;
    let plan = f.engine.conversation(&conv.id).await.unwrap().unwrap().plans.remove(0);
    let ws = new_ws(&f, &plan.body.workspace).await;
    sqlx::query("UPDATE workspaces SET prepared_at = NULL WHERE id = ?").bind(&ws.id).execute(f.engine.pool()).await.unwrap();
    seed_baseline(&f, &ws, SLOW).await;
    f.engine.set_test_wait(Duration::from_secs(1));

    let (engine, plan_id) = (f.engine.clone(), plan.id.clone());
    let approving = tokio::spawn(async move { engine.approve_plan(&plan_id, "user").await });
    // Chờ tới khi setup đang chạy (việc được đánh dấu đang chuẩn bị).
    for _ in 0..100 {
        if f.engine.is_preparing(&ws.id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(f.engine.is_preparing(&ws.id), "việc phải được đánh dấu đang chuẩn bị");
    // Khoá project rảnh trong lúc setup chạy.
    let lock = tokio::time::timeout(Duration::from_millis(500), f.engine.project_lock("coding")).await.expect("khoá project không được giữ suốt lúc chuẩn bị");
    drop(lock);
    for err in [
        f.engine.merge_workspace(&ws.id, true).await.map(|_| ()),
        f.engine.sync_workspace(&ws.id).await.map(|_| ()),
        f.engine.discard_workspace(&ws.id).await.map(|_| ()),
        f.engine.abort_sync(&ws.id).await.map(|_| ()),
    ] {
        let err = err.unwrap_err().to_string();
        assert!(err.contains("đang được chuẩn bị"), "{err}");
    }
    let err = f
        .engine
        .start_run(StartRun {
            agent: "coder".into(),
            prompt: "KHONG_BAO".into(),
            team: Some("coding".into()),
            team_template: None,
            runtime: None,
            max_budget_usd: None,
            workspace: Some(ws.name.clone()),
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("đang được chuẩn bị"), "{err}");
    assert!(matches!(f.engine.start_head_run(&ws.id).await.unwrap(), HeadStart::NotApplicable), "không chạy test trong lúc chuẩn bị");

    let started = approving.await.unwrap().unwrap();
    assert!(reload(&f, &ws.id).await.prepared_at.is_some());
    f.engine.wait_for(&started.id, Duration::from_secs(60)).await.unwrap().unwrap();
    stop_tests(&f, &ws.id).await;
}

/// Baseline đã lưu theo cách đặt mã cũ (`id_scheme` 1) không được dùng lại: chạy baseline mới, ghi theo cách đặt mã hiện tại;
/// sau đó baseline mới được dùng lại như thường.
#[tokio::test]
async fn a_cached_baseline_with_an_old_id_scheme_is_recomputed() {
    let f = fixture("testrun-scheme").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    sqlx::query(
        "INSERT INTO test_runs (id, project, commit_sha, command, kind, status, exit_code, report_format, tests_json, finished_at) \
         VALUES ('bl-cu', 'coding', ?, 'node --test', 'baseline', 'failed', 1, 'node-test', '{\"cu::x 6b17b85d5fe686d5743f45c0\":\"failed\"}', \
         strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
    )
    .bind(&ws.base_commit)
    .execute(f.engine.pool())
    .await
    .unwrap();
    assert_eq!(rows(&f, "baseline").await[0].id_scheme, 1, "dòng có từ trước migration mặc định là cách đặt mã 1");
    f.engine.baseline_for_new_task(&ws, true).await;
    let base = rows(&f, "baseline").await;
    assert_eq!(base.len(), 2, "baseline cũ không được dùng lại: {base:?}");
    assert_eq!(base[1].id_scheme, crate::testrun::TEST_ID_SCHEME);
    assert!(!base[1].tests_json.as_deref().unwrap().contains("cu::"));
    // Baseline mới (đúng cách đặt mã) được dùng lại.
    f.engine.baseline_for_new_task(&ws, true).await;
    assert_eq!(rows(&f, "baseline").await.len(), 2);
    // Lần chạy HEAD cũng ghi cách đặt mã hiện tại.
    assert_eq!(head_run(&f, &ws).await.id_scheme, crate::testrun::TEST_ID_SCHEME);
}

/// Lần chạy HEAD bị chặn chỉ vì mã thoát: lý do được lưu và cổng/`request_merge` nói đúng lý do và việc cần làm, không còn câu "0 test mới hỏng".
#[tokio::test]
async fn exit_code_only_blocks_say_the_real_reason_in_gate_and_request_merge() {
    let f = fixture("testrun-reason").await;
    // Lệnh không phải jest/vitest/node --test nên engine chỉ đọc được mã thoát.
    sample_repo(&f, "node -e \"process.exit(3)\"", "").await;
    let command = "node -e \"process.exit(3)\"";
    let ws = new_ws(&f, "viec-1").await;
    let seed = |status: &'static str, exit: i32| {
        let (pool, base, id) = (f.engine.pool().clone(), ws.base_commit.clone(), uuid::Uuid::new_v4().to_string());
        async move {
            sqlx::query(
                "INSERT INTO test_runs (id, project, commit_sha, command, kind, status, exit_code, report_format, tests_json, finished_at, id_scheme) \
                 VALUES (?, 'coding', ?, ?, 'baseline', ?, ?, 'exit-code', '{}', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?)",
            )
            .bind(id)
            .bind(base)
            .bind(command)
            .bind(status)
            .bind(exit)
            .bind(crate::testrun::TEST_ID_SCHEME)
            .execute(&pool)
            .await
            .unwrap();
        }
    };

    // (a) baseline cũng thoát khác 0.
    seed("failed", 1).await;
    let a = head_run(&f, &ws).await;
    assert_eq!((a.status.as_str(), a.exit_code, a.block_reason.as_deref()), ("failed", Some(3), Some("unrecognized_baseline_failing")), "{a:?}");
    let gate = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    let line = gate.missing.iter().find(|m| m.starts_with("test HỎNG")).expect("phải có dòng test HỎNG").clone();
    assert!(!line.contains("0 test mới hỏng"), "{line}");
    assert!(line.contains("mã thoát 3") && line.contains("`test_command`") && line.contains("đang hỏng sẵn ở nhánh gốc"), "{line}");
    assert_eq!(gate.test_run.as_ref().unwrap().block_text.as_deref(), Some(line.as_str()), "UI và cổng dùng cùng một câu");
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.unwrap_err();
    assert!(err.contains(&line), "request_merge dùng lại đúng câu của cổng: {err}");

    // (b) baseline sạch: code làm hỏng lệnh test. Commit mới để có lần chạy HEAD mới.
    sqlx::query("DELETE FROM test_runs WHERE kind = 'baseline'").execute(f.engine.pool()).await.unwrap();
    seed("passed", 0).await;
    commit_file(Path::new(&ws.path), "x.txt", "x\n").await;
    let b = head_run(&f, &ws).await;
    assert_eq!((b.status.as_str(), b.block_reason.as_deref()), ("failed", Some("unrecognized_baseline_clean")), "{b:?}");
    let gate = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(gate.missing.iter().any(|m| m.contains("nhánh gốc chạy sạch") && m.contains("mã thoát 3")), "{:?}", gate.missing);

    // (c) dòng đã lưu lý do `outside_tests` hiện đúng câu (so được từng test nhưng lỗi ngoài test).
    sqlx::query("UPDATE test_runs SET block_reason = 'outside_tests' WHERE kind = 'head'").execute(f.engine.pool()).await.unwrap();
    let gate = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(gate.missing.iter().any(|m| m.contains("ngoài từng test")), "{:?}", gate.missing);
    stop_tests(&f, &ws.id).await;
}

/// Dòng HEAD ghi theo cách đặt mã cũ không phải "kết quả hiện tại": cổng coi như chưa có kết quả và `start_head_run` chạy lại.
#[tokio::test]
async fn an_old_scheme_head_row_is_no_current_result_and_forces_a_fresh_run() {
    let f = fixture("testrun-oldhead").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    assert_eq!(head_run(&f, &ws).await.status, "passed");
    assert!(matches!(f.engine.start_head_run(&ws.id).await.unwrap(), HeadStart::Finished));
    let head = sw_head(&ws).await;
    assert!(f.engine.latest_test_run(&ws.id, Some(&head)).await.unwrap().is_some());

    sqlx::query("UPDATE test_runs SET id_scheme = 1 WHERE kind = 'head'").execute(f.engine.pool()).await.unwrap();
    // Dòng scheme cũ chỉ còn để HIỂN THỊ: không bao giờ `current`, đánh dấu `stale_scheme` (không dùng để qua cổng). Chưa có lần chạy nào
    // được đặt lịch thì cổng nói THẬT là cần chạy lại, không nói "đang chạy lại".
    let stale = f.engine.latest_test_run(&ws.id, Some(&head)).await.unwrap().expect("dòng cũ của đúng HEAD hiện ra để hiển thị");
    assert!(stale.stale_scheme && !stale.current && !stale.rerunning, "{stale:?}");
    let gate = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    let need = "kết quả theo cách đặt mã cũ, cần chạy lại test (gọi request_merge hoặc làm tiếp việc)";
    assert!(!gate.ok && gate.missing.iter().any(|m| m == need), "{:?}", gate.missing);
    assert!(!gate.missing.iter().any(|m| m.contains("chưa có kết quả test") || m.contains("đang chạy lại")), "{:?}", gate.missing);
    let HeadStart::Running(wait) = f.engine.start_head_run(&ws.id).await.unwrap() else { panic!("dòng scheme cũ không được coi là đã có kết quả") };
    wait.finished().await;
    let heads = rows(&f, "head").await;
    assert_eq!((heads.len(), heads[1].id_scheme), (2, crate::testrun::TEST_ID_SCHEME));
    assert!(f.engine.latest_test_run(&ws.id, Some(&head)).await.unwrap().is_some_and(|t| t.current && !t.stale_scheme));
    stop_tests(&f, &ws.id).await;
}

async fn sw_head(ws: &WorkspaceRow) -> String {
    git(Path::new(&ws.path), &["rev-parse", "HEAD"]).await.trim().to_string()
}

/// `jest` giả: ghi báo cáo jest-json (một test qua) vào `--outputFile` rồi thoát với mã trong `exit.txt`; có `noreport.txt` thì không ghi báo cáo.
const FAKE_JEST: &str = "const fs = require('fs');\n\
const arg = process.argv.find((a) => a.startsWith('--outputFile='));\n\
const out = arg.slice('--outputFile='.length).replace(/^\"|\"$/g, '');\n\
const code = Number(fs.readFileSync('exit.txt', 'utf8').trim() || 0);\n\
if (!fs.existsSync('noreport.txt')) fs.writeFileSync(out, JSON.stringify({ testResults: [{ name: process.cwd() + '/a.test.js', status: 'passed', assertionResults: [{ fullName: 'ok', status: 'passed' }] }] }));\n\
process.exit(code);\n";

/// Các lý do chặn chỉ vì mã thoát đi qua đường so sánh thật (chạy lệnh, đọc báo cáo, `compare`, ghi DB, cổng), không sửa DB bằng tay:
/// `outside_tests` (báo cáo đọc được, mọi test qua, mã thoát 1 còn baseline 0) và `head_report_lost` (HEAD mất báo cáo còn baseline đọc được).
/// Dùng `node_modules/.bin/jest.cmd` giả (npm thêm thư mục này vào PATH) nên chỉ chạy trên Windows.
#[tokio::test]
async fn outside_tests_and_head_report_lost_come_from_the_real_compare_path() {
    if !cfg!(windows) {
        return;
    }
    let f = fixture("testrun-fakejest").await;
    let repo = full_team(&f, "").await;
    commit_file(&repo, "fake-jest.js", FAKE_JEST).await;
    std::fs::create_dir_all(repo.join("node_modules/.bin")).unwrap();
    commit_file(&repo, "node_modules/.bin/jest.cmd", "@echo off\r\nnode \"%~dp0..\\..\\fake-jest.js\" %*\r\n").await;
    commit_file(&repo, "package.json", r#"{ "scripts": { "test": "jest" } }"#).await;
    commit_file(&repo, "exit.txt", "0").await;
    write_project(&f.root, "coding", "repo = \"repo\"\ntest_command = \"npm test\"\nteams = [\"coding\"]\n");
    let ws = new_ws(&f, "viec-1").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    let base = rows(&f, "baseline").await;
    assert_eq!((base[0].status.as_str(), base[0].report_format.as_deref(), base[0].exit_code), ("passed", Some("jest-json"), Some(0)), "{base:?}");

    // Mọi test qua nhưng lệnh thoát 1 (như typecheck/ngưỡng coverage hỏng).
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "exit.txt", "1").await;
    let outside = head_run(&f, &ws).await;
    assert_eq!((outside.status.as_str(), outside.report_format.as_deref(), outside.exit_code), ("failed", Some("jest-json"), Some(1)), "{outside:?}");
    assert_eq!(outside.block_reason.as_deref(), Some("outside_tests"));
    assert!(ids(&outside.new_failures_json).is_empty() && ids(&outside.missing_json).is_empty());
    let gate = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(gate.missing.iter().any(|m| m.contains("ngoài từng test") && !m.contains("0 test mới hỏng")), "{:?}", gate.missing);

    // HEAD không còn báo cáo (như script/cấu hình jest bị đổi): baseline đọc được từng test mà HEAD thì không.
    commit_file(&wt, "noreport.txt", "x").await;
    let lost = head_run(&f, &ws).await;
    assert_eq!((lost.status.as_str(), lost.report_format.as_deref()), ("failed", Some("exit-code")), "{lost:?}");
    assert_eq!(lost.block_reason.as_deref(), Some("head_report_lost"));
    let gate = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(gate.missing.iter().any(|m| m.contains("thay đổi của việc") && m.contains("mã thoát 1")), "{:?}", gate.missing);
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.unwrap_err();
    assert!(err.contains("thay đổi của việc"), "{err}");

    // W1: cùng tình huống nhưng lệnh thoát 0 (như script đổi thành `jest || true`): vẫn chặn, không khai báo nào miễn được.
    commit_file(&wt, "exit.txt", "0").await;
    let silent = head_run(&f, &ws).await;
    assert_eq!((silent.status.as_str(), silent.report_format.as_deref(), silent.exit_code), ("failed", Some("exit-code"), Some(0)), "{silent:?}");
    assert_eq!(silent.block_reason.as_deref(), Some("head_report_lost"));
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong", "removed_tests": [{ "test": "a.test.js::ok", "reason": "thử né" }] }))
        .await
        .unwrap_err();
    assert!(err.contains("thay đổi của việc") && err.contains("mã thoát 0"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    stop_tests(&f, &ws.id).await;
}

/// Tiền tố biến môi trường đi cùng lệnh đúng nguyên văn tới tiến trình test, kể cả khi `npm test` chạy `node --test` và không có dấu cách
/// quanh `&&` (cmd tính khoảng trắng trước `&&` vào giá trị): test kiểm `GREETING === 'hi'` nên giá trị thừa dấu cách sẽ làm nó hỏng.
#[tokio::test]
async fn env_prefix_reaches_a_node_test_script_run_through_npm_test() {
    let f = fixture("testrun-envprefix").await;
    let repo = full_team(&f, "").await;
    commit_file(&repo, "package.json", r#"{ "scripts": { "test": "node --test" } }"#).await;
    std::fs::create_dir_all(repo.join("test")).unwrap();
    commit_file(
        &repo,
        "test/env.test.js",
        "const test = require('node:test');\nconst assert = require('node:assert');\ntest('env reaches the test', () => assert.equal(process.env.GREETING, 'hi'));\n",
    )
    .await;
    let command = if cfg!(windows) { "set GREETING=hi&&npm test" } else { "export GREETING=hi && npm test" };
    write_project(&f.root, "coding", &format!("repo = \"repo\"\ntest_command = {command:?}\nteams = [\"coding\"]\n"));
    let ws = new_ws(&f, "viec-1").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    let base = rows(&f, "baseline").await;
    assert_eq!((base[0].status.as_str(), base[0].report_format.as_deref()), ("passed", Some("node-test")), "{base:?}");
    commit_file(Path::new(&ws.path), "x.txt", "x\n").await;
    let head = head_run(&f, &ws).await;
    assert_eq!((head.status.as_str(), head.report_format.as_deref(), head.exit_code), ("passed", Some("node-test"), Some(0)), "{head:?}");
    let tests = statuses(head.tests_json.as_deref().unwrap());
    assert_eq!(tests.get("test/env.test.js::env reaches the test").map(String::as_str), Some("passed"), "{tests:?}");
    stop_tests(&f, &ws.id).await;
}

// ---------------------------------------------------------------------------------------------------------------------
// Khai báo test bị xoá/đổi tên (`removed_tests`), cổng gắn với commit, và chạy lại dòng test scheme cũ khi mở app
// ---------------------------------------------------------------------------------------------------------------------

const ADDS_ID: &str = "test/sample.test.js::adds";

/// Việc mà coder đã làm xong, rồi test `adds` bị ĐỔI TÊN thành `sums` (commit mới): `adds` biến mất khỏi lần chạy HEAD, reviewer đã duyệt HEAD mới.
/// Trả về việc và lần chạy HEAD (đã `failed`, chỉ vì thiếu `adds`).
async fn renamed_test_case(f: &Fixture) -> WorkspaceRow {
    sample_repo(f, "node --test", "").await;
    let ws = new_ws(f, "viec-1").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    assert_eq!(run_in_ws(f, "coder", "viec-1", "thêm b").await.status, "done");
    commit_file(Path::new(&ws.path), "test/sample.test.js", &TESTS.replace("test('adds'", "test('sums'")).await;
    let run = head_run(f, &ws).await;
    assert_eq!((run.status.as_str(), ids(&run.missing_json), ids(&run.new_failures_json)), ("failed", vec![ADDS_ID.to_string()], vec![]), "{run:?}");
    tool(f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();
    ws
}

async fn stored_declarations(f: &Fixture, id: &str) -> (Option<String>, Option<String>) {
    sqlx::query_as("SELECT removed_tests_json, removed_tests_commit FROM workspaces WHERE id = ?").bind(id).fetch_one(f.engine.pool()).await.unwrap()
}

fn declare(entries: serde_json::Value) -> serde_json::Value {
    json!({ "workspace": "viec-1", "summary": "xong", "removed_tests": entries })
}

/// Cú pháp sai bị từ chối TRƯỚC mọi việc khác: việc vẫn `open`, tiêu đề và khai báo không được ghi.
#[tokio::test]
async fn invalid_removed_tests_are_rejected_before_anything_is_written() {
    let f = fixture("removed-validate").await;
    let ws = renamed_test_case(&f).await;
    let long = "x".repeat(201);
    let cases = [
        (json!([{ "test": ADDS_ID, "reason": "   " }]), "'reason' không được rỗng"),
        (json!([{ "test": ADDS_ID, "reason": "dòng một\ndòng hai" }]), "một dòng"),
        (json!([{ "test": ADDS_ID, "reason": long }]), "tối đa 200"),
        (json!([{ "test": ADDS_ID, "reason": "a" }, { "test": ADDS_ID, "reason": "b" }]), "hai lần"),
        (json!([{ "test": "", "reason": "a" }]), "thiếu 'test'"),
        (json!([{ "test": ADDS_ID, "reason": "a", "thua": 1 }]), "không có khoá 'thua'"),
        (json!("không phải mảng"), "phải là mảng"),
    ];
    for (entries, needle) in cases {
        let mut args = declare(entries);
        args["commit_title"] = json!("tiêu đề không được ghi");
        let err = tool(&f, "lead", "request_merge", args).await.unwrap_err();
        assert!(err.contains(needle), "{needle}: {err}");
        let now = reload(&f, &ws.id).await;
        assert_eq!((now.status.as_str(), now.commit_title.as_deref(), now.summary.as_deref()), ("open", None, None), "{needle}");
        assert_eq!(stored_declarations(&f, &ws.id).await, (None, None), "{needle}");
    }
    // Lỗi nêu đúng test sai.
    let err = tool(&f, "lead", "request_merge", declare(json!([{ "test": ADDS_ID, "reason": "" }]))).await.unwrap_err();
    assert!(err.contains(ADDS_ID), "{err}");
    stop_tests(&f, &ws.id).await;
}

/// Khai báo đủ thì qua cổng; thiếu thì chặn kèm đúng hai lựa chọn; khai báo test không bị mất thì bị từ chối. Mọi lỗi giữ nguyên việc.
#[tokio::test]
async fn declared_missing_tests_pass_the_gate_and_undeclared_or_unknown_ones_do_not() {
    let f = fixture("removed-gate").await;
    let ws = renamed_test_case(&f).await;

    // Không khai báo: chặn, liệt kê test, đúng hai lựa chọn và luật không đặt lại tên cũ.
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.unwrap_err();
    assert!(err.contains("mà chưa khai báo") && err.contains(&format!("\n  - {ADDS_ID}")), "{err}");
    assert!(err.contains("(1) khôi phục test đó") && err.contains("(2)") && err.contains("`removed_tests`"), "{err}");
    assert!(err.contains("Không bao giờ đặt lại tên cũ"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");

    // Khai báo một test không phải test đang biến mất: bị từ chối, liệt kê mã sai; việc và cột không đổi.
    let err = tool(
        &f,
        "lead",
        "request_merge",
        declare(json!([{ "test": ADDS_ID, "reason": "đổi tên" }, { "test": "test/sample.test.js::khong-co", "reason": "gõ nhầm" }])),
    )
    .await
    .unwrap_err();
    assert!(err.contains("không phải test đang biến mất") && err.contains("\n  - test/sample.test.js::khong-co"), "{err}");
    assert_eq!((reload(&f, &ws.id).await.status.as_str(), stored_declarations(&f, &ws.id).await), ("open", (None, None)));

    // Khai báo đúng: qua cổng, ghi cột kèm HEAD, giao diện thấy danh sách.
    tool(&f, "lead", "request_merge", declare(json!([{ "test": ADDS_ID, "reason": "  luật đổi: tên mới mô tả đúng  " }]))).await.unwrap();
    let ready = reload(&f, &ws.id).await;
    assert_eq!(ready.status, "ready");
    let head = sw_head(&ws).await;
    let (json_col, commit_col) = stored_declarations(&f, &ws.id).await;
    assert_eq!(commit_col.as_deref(), Some(head.as_str()));
    let stored: Vec<crate::workspaces::RemovedTest> = serde_json::from_str(&json_col.unwrap()).unwrap();
    assert_eq!(stored, vec![crate::workspaces::RemovedTest { test: ADDS_ID.into(), reason: "luật đổi: tên mới mô tả đúng".into() }]);
    let gate = f.engine.gate(&ready, None).await.unwrap();
    assert!(gate.ok && gate.removed_tests.len() == 1, "{:?}", gate.missing);
    assert!(gate.test_run.as_ref().is_some_and(|t| t.status == "failed" && t.current), "lần chạy vẫn `failed`, chỉ cổng miễn test đã khai báo");
    // JSON ra giao diện: `removed_tests` là mảng, không phải chuỗi.
    let wire = serde_json::to_value(&ready).unwrap();
    assert_eq!(wire["removed_tests"][0]["test"], ADDS_ID);

    // Xin lại không khai báo: khai báo bị THAY THẾ (NULL), và cổng chặn lại.
    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong lần hai" })).await.unwrap_err();
    assert!(err.contains("mà chưa khai báo"), "{err}");
    assert_eq!(stored_declarations(&f, &ws.id).await.1.as_deref(), Some(head.as_str()), "lần xin lỗi không được ghi gì");
    stop_tests(&f, &ws.id).await;
}

/// Khai báo chỉ miễn test BỊ MẤT: test mới hỏng không bao giờ được miễn (kể cả khi bị khai báo), và `request_merge` nêu rõ.
#[tokio::test]
async fn declarations_never_waive_a_new_failure() {
    let f = fixture("removed-newfail").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "thêm b").await.status, "done");
    // `adds` đổi tên thành `sums` và `sums` HỎNG: `sums` là test mới hỏng, `adds` là test bị mất.
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "test/sample.test.js", &TESTS.replace("test('adds', () => assert.equal(add(1, 2), 3));", "test('sums', () => assert.equal(1, 2));")).await;
    let run = head_run(&f, &ws).await;
    assert_eq!((ids(&run.new_failures_json), ids(&run.missing_json)), (vec!["test/sample.test.js::sums".to_string()], vec![ADDS_ID.to_string()]), "{run:?}");
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();

    // Khai báo cả hai: `sums` không phải test bị mất nên bị từ chối.
    let err = tool(
        &f,
        "lead",
        "request_merge",
        declare(json!([{ "test": ADDS_ID, "reason": "đổi tên" }, { "test": "test/sample.test.js::sums", "reason": "muốn né" }])),
    )
    .await
    .unwrap_err();
    assert!(err.contains("không phải test đang biến mất") && err.contains("\n  - test/sample.test.js::sums"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    // Chỉ khai báo test bị mất: test mới hỏng vẫn chặn, bằng câu gốc.
    let err = tool(&f, "lead", "request_merge", declare(json!([{ "test": ADDS_ID, "reason": "đổi tên" }]))).await.unwrap_err();
    assert!(err.contains("1 test mới hỏng") && !err.contains("mà chưa khai báo"), "{err}");
    assert!(err.contains("Test mới hỏng (1):") && err.contains("\n  - test/sample.test.js::sums"), "{err}");
    assert_eq!((reload(&f, &ws.id).await.status.as_str(), stored_declarations(&f, &ws.id).await), ("open", (None, None)));
    stop_tests(&f, &ws.id).await;
}

/// Khai báo chỉ có hiệu lực ở HEAD đã khai báo; lần merge của người dùng cũng vậy; commit gộp liệt kê khai báo trước dòng `KOOLA-Task`.
#[tokio::test]
async fn declarations_are_bound_to_the_commit_and_listed_in_the_squash_commit() {
    let f = fixture("removed-commit").await;
    let ws = renamed_test_case(&f).await;
    tool(&f, "lead", "request_merge", declare(json!([{ "test": ADDS_ID, "reason": "luật đổi" }]))).await.unwrap();
    let wt = PathBuf::from(&ws.path);
    assert!(f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap().ok);

    // Commit mới (HEAD đổi): test bị mất vẫn như cũ nhưng khai báo cũ bị bỏ qua. Review cũng hết hiệu lực nên duyệt lại để chỉ còn lại lý do test.
    commit_file(&wt, "c.txt", "ba\n").await;
    head_run(&f, &reload(&f, &ws.id).await).await;
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn lần hai" })).await.unwrap();
    let after = reload(&f, &ws.id).await;
    let gate = f.engine.gate(&after, None).await.unwrap();
    assert!(!gate.ok && gate.removed_tests.is_empty(), "{:?}", gate.missing);
    assert!(gate.missing.iter().any(|m| m.contains("chưa khai báo cho bản code hiện tại")), "{:?}", gate.missing);
    assert!(f.engine.merge_workspace(&ws.id, false).await.unwrap_err().to_string().contains("chưa khai báo cho bản code hiện tại"));
    assert_eq!(reload(&f, &ws.id).await.status, "ready");
    // Xin merge lại không khai báo vẫn bị chặn; khai báo lại ở HEAD mới thì qua.
    assert!(tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.is_err());
    tool(&f, "lead", "request_merge", declare(json!([{ "test": ADDS_ID, "reason": "luật đổi" }]))).await.unwrap();
    assert_eq!(stored_declarations(&f, &ws.id).await.1, Some(sw_head(&ws).await));

    // Người dùng merge ở đúng HEAD đã khai báo: qua, và commit gộp có phần khai báo ngay trước trailer.
    let repo = f.root.join("repo");
    f.engine.merge_workspace(&ws.id, false).await.unwrap();
    let message = git(&repo, &["log", "-1", "--format=%B"]).await;
    let section = format!("Test bị xoá/đổi tên:\n- {ADDS_ID} — luật đổi");
    assert!(message.contains(&section), "{message}");
    assert!(message.trim_end().ends_with(&format!("KOOLA-Task: {}", ws.id)), "{message}");
    assert!(message.find("Test bị xoá/đổi tên:").unwrap() < message.find("KOOLA-Task:").unwrap(), "{message}");
}

/// Khởi động engine chạy lại ở nền các việc còn mở chỉ có dòng test theo scheme cũ; trong lúc chờ, cổng và giao diện nói "đang chạy lại".
/// Việc đã merge/huỷ không bị đụng và giữ dòng cũ để xem.
#[tokio::test]
async fn open_reruns_head_tests_that_only_have_an_old_scheme_row() {
    let f = fixture("removed-rerun").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    let discarded = new_ws(&f, "viec-2").await;
    // Việc còn mở nhưng chưa chạy được (còn thay đổi chưa commit): lượt quét đặt lịch rồi bị từ chối.
    let dirty = new_ws(&f, "viec-3").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    assert_eq!(head_run(&f, &ws).await.status, "passed");
    assert_eq!(head_run(&f, &discarded).await.status, "passed");
    assert_eq!(head_run(&f, &dirty).await.status, "passed");
    f.engine.discard_workspace(&discarded.id).await.unwrap();
    sqlx::query("UPDATE test_runs SET id_scheme = 1 WHERE kind = 'head'").execute(f.engine.pool()).await.unwrap();
    std::fs::write(Path::new(&dirty.path).join("tam.txt"), "chưa commit").unwrap();
    let head = sw_head(&ws).await;

    // Trước khi chạy lại: không dùng được để qua cổng; việc đã huỷ giữ dòng cũ làm lịch sử.
    let gate = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(!gate.ok && gate.missing.iter().any(|m| m.starts_with("kết quả theo cách đặt mã cũ")), "{:?}", gate.missing);
    assert!(gate.test_run.as_ref().is_some_and(|t| t.stale_scheme && !t.current));
    let history = f.engine.gate(&reload(&f, &discarded.id).await, None).await.unwrap();
    assert!(history.test_run.as_ref().is_some_and(|t| t.status == "passed" && !t.stale_scheme), "lịch sử giữ dòng Test cũ để hiển thị");

    // Mở mặc định (tiến trình ngắn như `studio ws *`): KHÔNG đặt lịch gì, không có dòng nào đổi.
    let short_lived = Engine::open(config(&f.root), Arc::new(|_| {})).await.unwrap();
    short_lived.settle_tests().await;
    assert!(!short_lived.has_test_job(&ws.id));
    assert_eq!(rows(&f, "head").await.len(), 3, "mở mặc định không chạy lại test");
    assert!(rows(&f, "head").await.iter().all(|r| r.id_scheme == 1));

    // Nơi sống lâu (app) chọn chạy lại: chạy ở nền, không chờ. Giữ khoá project để lượt đăng ký phải chờ, nhìn được trạng thái "sắp chạy".
    let events: Arc<Mutex<Vec<StudioEvent>>> = Arc::default();
    let sink = events.clone();
    let again = Engine::open(config(&f.root), Arc::new(move |e| sink.lock().unwrap().push(e))).await.unwrap();
    let lock = again.project_lock(&ws.team).await;
    again.resume_stale_head_tests();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !(again.head_rerun_pending(&ws.id) && again.head_rerun_pending(&dirty.id)) {
        assert!(std::time::Instant::now() < deadline, "lượt quét phải đặt lịch cho hai việc còn mở");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Đã đặt lịch cho đúng việc đó: giao diện/cổng nói "đang chạy lại". Việc đã huỷ không có gì sắp chạy.
    let during = again.latest_test_run(&ws.id, Some(&head)).await.unwrap().unwrap();
    assert!(during.stale_scheme && during.rerunning, "{during:?}");
    assert!(!again.head_rerun_pending(&discarded.id));
    drop(lock);
    again.settle_tests().await;
    let heads = rows(&f, "head").await;
    let of = |id: &str| heads.iter().filter(|r| r.workspace_id.as_deref() == Some(id)).map(|r| r.id_scheme).collect::<Vec<_>>();
    assert_eq!(of(&ws.id), vec![1, crate::testrun::TEST_ID_SCHEME], "việc còn mở có thêm một lần chạy theo scheme hiện tại");
    assert_eq!(of(&discarded.id), vec![1], "việc đã huỷ không bị chạy lại");
    // Việc bị từ chối: không chạy, câu chữ đổi sang "cần chạy lại", và có sự kiện việc để giao diện đọc lại.
    assert_eq!(of(&dirty.id), vec![1], "việc còn thay đổi chưa commit không chạy được");
    let dirty_head = sw_head(&dirty).await;
    let idle = again.latest_test_run(&dirty.id, Some(&dirty_head)).await.unwrap().unwrap();
    assert!(idle.stale_scheme && !idle.rerunning, "{idle:?}");
    // Sự kiện phát SAU khi gỡ bộ đếm (nên có thể tới sau `settle_tests`): chờ có hạn.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !events.lock().unwrap().iter().any(|e| matches!(e, StudioEvent::Workspace(w) if w.id == dirty.id)) {
        assert!(std::time::Instant::now() < deadline, "lượt quét bị từ chối phải phát sự kiện việc");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Dòng mới thoả cổng (ngoài các điều kiện khác).
    let view = again.latest_test_run(&ws.id, Some(&head)).await.unwrap().unwrap();
    assert!(view.current && !view.stale_scheme && view.status == "passed", "{view:?}");
    let gate = again.gate(&again.workspace(&ws.id).await.unwrap().unwrap(), None).await.unwrap();
    assert!(!gate.missing.iter().any(|m| m.contains("đặt mã cũ") || m.contains("chưa có kết quả test")), "{:?}", gate.missing);
    again.settle_tests().await;
}

// ---------------------------------------------------------------------------------------------------------------------
// Lỗi mã thoát ngoài từng test đi cùng test bị mất; bỏ qua (skip) test đang qua
// ---------------------------------------------------------------------------------------------------------------------

const COVERAGE_CMD: &str = "node --test --experimental-test-coverage --test-coverage-lines=100";
const COV_SRC_FULL: &str = "exports.add = (a, b) => a + b;\n";
const COV_SRC_UNUSED: &str = "exports.add = (a, b) => a + b;\nexports.unused = () => {\n  let x = 1;\n  x += 1;\n  x += 2;\n  return x;\n};\n";
const COV_TEST_HEADER: &str = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/add.js');\n";
const COV_ID_MORE: &str = "test/sample.test.js::adds more";

/// Repo có baseline SẠCH và phủ 100% dòng (ngưỡng coverage), hai test `adds` và `adds more`.
async fn coverage_repo(f: &Fixture, tests: &str) -> WorkspaceRow {
    let repo = sample_repo(f, COVERAGE_CMD, "").await;
    assert_eq!(COV_SRC_FULL, ADD_OK, "nguồn đã commit sẵn bởi sample_repo");
    commit_file(&repo, "test/sample.test.js", tests).await;
    let ws = new_ws(f, "viec-1").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    assert_eq!(run_in_ws(f, "coder", "viec-1", "thêm b").await.status, "done");
    ws
}

/// Test `adds more` bị xoá VÀ code mới làm hụt ngưỡng coverage: jest/node thoát 1 trong khi `adds` vẫn qua. Khai báo test bị xoá
/// không được che lỗi mã thoát: lần chạy ghi `outside_tests` kèm test bị mất, và `request_merge` giữ việc ở `open`.
#[tokio::test]
async fn declaring_a_missing_test_never_waives_a_non_zero_exit_outside_the_tests() {
    let f = fixture("removed-exit-outside").await;
    let both = format!("{COV_TEST_HEADER}test('adds', () => assert.equal(add(1, 2), 3));\ntest('adds more', () => assert.equal(add(2, 2), 4));\n");
    let ws = coverage_repo(&f, &both).await;
    let wt = PathBuf::from(&ws.path);
    commit_file(&wt, "src/add.js", COV_SRC_UNUSED).await;
    commit_file(&wt, "test/sample.test.js", &format!("{COV_TEST_HEADER}test('adds', () => assert.equal(add(1, 2), 3));\n")).await;
    let run = head_run(&f, &ws).await;
    assert_eq!(
        (run.status.as_str(), run.exit_code, ids(&run.missing_json), ids(&run.new_failures_json), run.block_reason.as_deref()),
        ("failed", Some(1), vec![COV_ID_MORE.to_string()], vec![], Some("outside_tests")),
        "{run:?}"
    );
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();

    // Câu của cổng nêu cả test bị mất lẫn lỗi mã thoát.
    let gate = f.engine.gate(&reload(&f, &ws.id).await, None).await.unwrap();
    assert!(gate.missing.iter().any(|m| m.contains("1 test đang qua") && m.contains("mã thoát 1") && m.contains("ngoài từng test")), "{:?}", gate.missing);
    // Khai báo test bị xoá: vẫn bị chặn vì mã thoát; việc giữ nguyên, không ghi khai báo.
    let err = tool(&f, "lead", "request_merge", declare(json!([{ "test": COV_ID_MORE, "reason": "gộp vào test khác" }]))).await.unwrap_err();
    assert!(err.contains("mã thoát 1") && err.contains("ngoài từng test") && err.contains("không miễn được"), "{err}");
    assert_eq!((reload(&f, &ws.id).await.status.as_str(), stored_declarations(&f, &ws.id).await), ("open", (None, None)));
    // Không khai báo cũng bị chặn, cùng câu.
    assert!(tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.is_err());
    stop_tests(&f, &ws.id).await;
}

/// Bỏ qua (`skip`) một test đang qua ở nhánh gốc: bị chặn như test bị mất; khai báo kèm lý do thì qua. (Bỏ qua sẵn ở nhánh gốc rồi vẫn bỏ
/// qua thì không chặn: xem test thuần của `compare` trong testrun.rs.)
#[tokio::test]
async fn skipping_a_passing_test_blocks_until_declared() {
    let f = fixture("removed-skipped").await;
    sample_repo(&f, "node --test", "").await;
    let ws = new_ws(&f, "viec-1").await;
    f.engine.baseline_for_new_task(&ws, true).await;
    assert_eq!(run_in_ws(&f, "coder", "viec-1", "thêm b").await.status, "done");
    // `adds` (đang qua ở nhánh gốc) bị bỏ qua; `legacy broken` vẫn hỏng sẵn như baseline.
    commit_file(Path::new(&ws.path), "test/sample.test.js", &TESTS.replace("test('adds'", "test.skip('adds'")).await;
    let run = head_run(&f, &ws).await;
    assert_eq!((run.status.as_str(), ids(&run.missing_json), ids(&run.new_failures_json)), ("failed", vec![ADDS_ID.to_string()], vec![]), "{run:?}");
    tool(&f, "reviewer", "report_review", json!({ "workspace": "viec-1", "approved": true, "summary": "ổn" })).await.unwrap();

    let err = tool(&f, "lead", "request_merge", json!({ "workspace": "viec-1", "summary": "xong" })).await.unwrap_err();
    // Câu cổng gọi đúng là "bị bỏ qua" (không phải "biến mất") kèm hướng dẫn riêng, và danh sách chi tiết tách đúng nhóm.
    assert!(err.contains("1 test đang qua ở nhánh gốc nay bị bỏ qua (skip/xit/todo) ở HEAD mà chưa khai báo"), "{err}");
    assert!(err.contains("bỏ dấu skip") && err.contains("báo người dùng sửa môi trường"), "{err}");
    assert!(err.contains(&format!("bị bỏ qua ở HEAD mà chưa khai báo (1):\n  - {ADDS_ID}")), "{err}");
    assert!(!err.contains("nay biến mất mà chưa khai báo"), "{err}");
    assert_eq!(reload(&f, &ws.id).await.status, "open");
    tool(&f, "lead", "request_merge", declare(json!([{ "test": ADDS_ID, "reason": "tạm bỏ qua vì phụ thuộc dịch vụ ngoài" }]))).await.unwrap();
    assert_eq!(reload(&f, &ws.id).await.status, "ready");

    stop_tests(&f, &ws.id).await;
}
