//! Engine tự chạy test của việc và so với baseline (spec `engine-test-runs`).
//!
//! Phần thuần (không I/O ngoài đọc `package.json`): `detect` suy ra cách đọc kết quả từng test từ `test_command`, các bộ đọc báo
//! cáo jest-json và JUnit, và `compare` so kết quả HEAD với baseline. Phần chạy thật (`impl Engine`) ở cuối file.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use studio_core::{ProjectDef, TeamKind};
use studio_workspace as sw;
use tokio::sync::watch;

use crate::workspaces::{RemovedTest, SETUP_TIMEOUT, ensure_not_legacy_direct};
use crate::{Engine, WorkspaceRow};

/// Một lần chạy test chạy tối đa bấy nhiêu rồi bị tắt cả cây tiến trình.
pub(crate) const TEST_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// `request_merge` chờ test của HEAD tối đa bấy nhiêu.
pub(crate) const MAX_WAIT: Duration = Duration::from_secs(600);
/// Số ký tự cuối của đầu ra được giữ lại.
const OUTPUT_TAIL: usize = 2_000;
/// Số mã test tối đa liệt kê trong thông báo từ chối.
pub(crate) const MAX_LISTED: usize = 30;
/// Lý do ghi cho lần chạy dở dang khi app đóng (xem `Engine::open`); baseline lỗi vì lý do này không được dùng lại.
pub(crate) const CRASH_NOTE: &str = "app đã đóng khi đang chạy test";

// ---------------------------------------------------------------------------------------------------------------------
// Định dạng báo cáo và kế hoạch chạy
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    /// jest, và vitest (reporter json của vitest cùng cấu trúc).
    JestJson,
    /// Báo cáo JSON-lines của reporter nhúng sẵn trong engine cho `node --test` (có đường dẫn file).
    NodeTest,
    /// JUnit XML có thuộc tính `file` (công cụ khác); `node --test` KHÔNG dùng JUnit vì Node 22 không ghi file.
    Junit,
    /// Không đọc được từng test: chỉ biết mã thoát.
    ExitCode,
}

impl Format {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Format::JestJson => "jest-json",
            Format::NodeTest => "node-test",
            Format::Junit => "junit",
            Format::ExitCode => "exit-code",
        }
    }

    fn parse(s: &str) -> Format {
        match s {
            "jest-json" => Format::JestJson,
            "node-test" => Format::NodeTest,
            "junit" => Format::Junit,
            _ => Format::ExitCode,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TestStatus {
    Passed,
    Failed,
    Skipped,
}

/// Một test trong báo cáo: trạng thái, tên đã chuẩn hoá (`<file>::<tên đã thay token đổi theo lần chạy>`) và thứ tự trong báo cáo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TestEntry {
    pub status: TestStatus,
    pub norm: String,
    pub seq: usize,
    /// Chỉ có ở test của HEAD bị BỎ QUA trong khi test ghép với nó ở baseline đang QUA (xem `compare`): mã thô của test baseline đó. Dùng để
    /// phân biệt "bị bỏ qua ở HEAD" với "biến mất" trong câu chữ (`TestRunView::skipped_at_head`); không ảnh hưởng so sánh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_base: Option<String>,
}

impl PartialEq<TestStatus> for TestEntry {
    fn eq(&self, other: &TestStatus) -> bool {
        self.status == *other
    }
}

/// Mã test thô → mục. Mã thô = `<file tương đối từ gốc worktree, dấu />::<tên đầy đủ nguyên văn>` (kèm `#n` nếu trùng hệt).
pub(crate) type TestMap = BTreeMap<String, TestEntry>;

/// Kết quả một lần chạy đã đọc xong.
#[derive(Debug, Clone)]
pub(crate) struct Outcome {
    pub exit_code: Option<i32>,
    pub format: Format,
    /// Rỗng khi `format = ExitCode`.
    pub tests: TestMap,
}

/// Cách chạy một lệnh test: thư mục, lệnh thật (đã thêm tham số báo cáo) và định dạng báo cáo mong đợi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestPlan {
    pub dir: PathBuf,
    /// Đường dẫn của `dir` so với gốc worktree, dấu `/`; rỗng khi chạy ở gốc.
    pub rel_dir: String,
    pub exec: String,
    pub format: PlanFormat,
    /// File báo cáo (ngoài worktree); `None` khi chế độ mã thoát.
    pub report: Option<PathBuf>,
    /// Module reporter (ESM) phải được ghi ra trước khi chạy; chỉ có với `node --test`.
    pub reporter: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlanFormat {
    JestJson,
    NodeTest,
    /// Chưa có lệnh nào chọn định dạng này (cần một runner khác ghi JUnit có `file`); bộ đọc vẫn giữ theo spec.
    #[allow(dead_code)]
    Junit,
    ExitCode,
}

impl PlanFormat {
    fn format(self) -> Format {
        match self {
            PlanFormat::JestJson => Format::JestJson,
            PlanFormat::NodeTest => Format::NodeTest,
            PlanFormat::Junit => Format::Junit,
            PlanFormat::ExitCode => Format::ExitCode,
        }
    }
}

#[derive(Clone, Copy)]
enum Runner {
    Jest,
    Vitest,
    NodeTest,
}

/// Suy ra kế hoạch chạy từ `command` (quy tắc 1-5 của spec). Không nhận ra, hoặc đọc `package.json` lỗi → chế độ mã thoát,
/// chạy nguyên lệnh ở gốc worktree.
pub(crate) fn detect(command: &str, worktree: &Path, report_dir: &Path, run_id: &str) -> TestPlan {
    plan_for(command, worktree, report_dir, run_id).unwrap_or_else(|| TestPlan {
        dir: worktree.to_path_buf(),
        rel_dir: String::new(),
        exec: command.trim().to_string(),
        format: PlanFormat::ExitCode,
        report: None,
        reporter: None,
    })
}

fn starts_with_word(s: &str, word: &str) -> bool {
    s.starts_with(word) && s[word.len()..].chars().next().is_none_or(char::is_whitespace)
}

/// `cd <đường dẫn>` (kể cả `cd /d <đường dẫn>` của cmd): trả về đường dẫn đã bỏ ngoặc kép; `None` nếu không phải lệnh `cd`.
fn cd_target(segment: &str) -> Option<Option<String>> {
    let mut tokens = segment.split_whitespace();
    if tokens.next()? != "cd" {
        return None;
    }
    let rest: Vec<&str> = tokens.filter(|t| !t.eq_ignore_ascii_case("/d")).collect();
    Some(match rest.as_slice() {
        [one] => Some(one.trim_matches(['"', '\'']).to_string()),
        _ => None,
    })
}

/// Thêm `cd` vào danh sách thành phần: đường dẫn phải tương đối và không thoát khỏi worktree.
fn push_rel(rel: &mut Vec<String>, target: &str) -> Option<()> {
    if target.is_empty()
        || target.starts_with(['/', '\\', '~'])
        || target.contains([':', '$', '%'])
        || Path::new(target).is_absolute()
    {
        return None;
    }
    for part in target.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                rel.pop()?;
            }
            p => rel.push(p.to_string()),
        }
    }
    Some(())
}

fn script_body(dir: &Path, script: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    json.get("scripts")?.get(script)?.as_str().map(|s| s.trim().to_string())
}

fn classify_body(body: &str) -> Option<Runner> {
    if body.contains(['|', ';', '<', '>']) || body.contains("&&") || body.contains('&') {
        return None;
    }
    if starts_with_word(body, "jest") {
        Some(Runner::Jest)
    } else if starts_with_word(body, "vitest") {
        Some(Runner::Vitest)
    } else if starts_with_word(body, "node --test") {
        Some(Runner::NodeTest)
    } else {
        None
    }
}

fn quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.contains(char::is_whitespace) { format!("\"{s}\"") } else { s.into_owned() }
}

/// Mã nguồn reporter của engine cho `node --test` (ESM, ghi cạnh file báo cáo).
pub(crate) const NODE_REPORTER: &str = include_str!("node_reporter.mjs");

/// `--test-reporter=` nhận đường dẫn hoặc URL; trên Windows đường dẫn tuyệt đối `C:\...` bị loader ESM từ chối, nên luôn dùng URL `file://`.
fn file_url(path: &Path) -> String {
    let p = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !p.starts_with('/') {
        out.push('/');
    }
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"/:-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `node --test <đối số>` → `node --test <reporter> <đối số>`: tham số reporter đứng NGAY SAU `--test`, không bao giờ sau tên file.
fn insert_node_reporters(body: &str, reporter: &Path, report: &Path) -> String {
    let prefix = "node --test";
    let rest = &body[prefix.len()..];
    format!(
        "{prefix} --test-reporter=spec --test-reporter-destination=stdout --test-reporter={} --test-reporter-destination={}{rest}",
        file_url(reporter),
        quote(report)
    )
}

fn is_name_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

/// Tên biến môi trường hợp lệ: `[A-Za-z_][A-Za-z0-9_]*`.
fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.first().is_some_and(|c| is_name_start(*c)) && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// Một phép gán `NAME=value` ở đầu `s` (NAME = `[A-Za-z_][A-Za-z0-9_]*`; value trần tới khoảng trắng, hoặc đặt trong '...'/"..."):
/// trả về phần còn lại sau phép gán (bắt đầu ở khoảng trắng hoặc rỗng). `None` nếu `s` không bắt đầu bằng phép gán hợp lệ.
fn parse_assignment(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    if !b.first().is_some_and(|c| is_name_start(*c)) {
        return None;
    }
    let mut i = 1;
    while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
        i += 1;
    }
    if b.get(i) != Some(&b'=') {
        return None;
    }
    i += 1;
    // Value: các đoạn trần và đoạn trong ngoặc nối liền nhau tới khi gặp khoảng trắng ngoài ngoặc.
    while let Some(&c) = b.get(i) {
        if c.is_ascii_whitespace() {
            break;
        }
        if c == b'\'' || c == b'"' {
            let close = s[i + 1..].find(c as char)?;
            i += close + 2;
        } else {
            i += 1;
        }
    }
    Some(&s[i..])
}

/// Đoạn gán biến môi trường đứng trước lệnh test: `set NAME=value` / `set "NAME=value"` (cmd, `set` không phân biệt hoa thường) hoặc
/// `export NAME=value [NAME2=value2 ...]` (sh). Từ chối (để về chế độ mã thoát): `set /a`, `set /p`, `set` không có `=`, và mọi đoạn có
/// `| < > & ;`, dấu huyền, `$(` hay xuống dòng.
fn is_env_segment(seg: &str) -> bool {
    if seg.contains(['|', '<', '>', '&', ';', '`', '\n', '\r']) || seg.contains("$(") {
        return false;
    }
    let (word, rest) = match seg.split_once(char::is_whitespace) {
        Some((w, r)) => (w, r.trim()),
        None => return false,
    };
    if word.eq_ignore_ascii_case("set") {
        // Dạng có ngoặc: ngoặc kép đóng phải kết thúc đoạn, cả bên trong là một phép gán. Dạng không ngoặc: cmd lấy mọi thứ sau `=`
        // làm giá trị (kể cả khoảng trắng), nên `"` hay `^` trong giá trị làm cmd hiểu khác (ngoặc kép nuốt cả lệnh test và tham số
        // reporter phía sau) → từ chối.
        let assignment = match rest.strip_prefix('"') {
            Some(inner) => match inner.strip_suffix('"') {
                Some(inner) if !inner.contains('"') => inner,
                _ => return false,
            },
            None if rest.contains(['"', '^']) => return false,
            None => rest,
        };
        return assignment.split_once('=').is_some_and(|(name, _)| valid_name(name));
    }
    if word == "export" {
        let mut left = rest;
        let mut count = 0;
        while !left.is_empty() {
            let Some(after) = parse_assignment(left) else { return false };
            count += 1;
            left = after.trim_start();
        }
        return count > 0;
    }
    false
}

/// Tách các phép gán `NAME=value` nội tuyến đứng đầu đoạn lệnh (`DATABASE_URL=x npm test`): trả về `(phần gán nguyên văn kèm khoảng trắng
/// đứng sau nó, phần lệnh còn lại)`. Phần gán rỗng nếu không có.
fn split_inline_env(segment: &str) -> Option<(&str, &str)> {
    let mut left = segment;
    while let Some(after) = parse_assignment(left) {
        left = after.trim_start();
    }
    let consumed = segment.len() - left.len();
    let prefix = &segment[..consumed];
    if prefix.contains(['`', '\n', '\r']) || prefix.contains("$(") {
        return None;
    }
    Some((prefix, left))
}

fn plan_for(command: &str, worktree: &Path, report_dir: &Path, run_id: &str) -> Option<TestPlan> {
    // Giữ nguyên văn từng đoạn (kể cả khoảng trắng hai đầu): cmd tính khoảng trắng trước `&&` vào giá trị của `set` không ngoặc
    // (`set X=1&&…` → `1`, còn `set X=1 &&…` → `1 `), nên dựng lại bằng " && " sẽ đổi giá trị biến của người dùng.
    let mut raw: Vec<&str> = command.trim().split("&&").collect();
    let mut rel: Vec<String> = Vec::new();
    // Các đoạn đứng đầu (trước lệnh test) chỉ được là `cd` (đổi thư mục chạy) hoặc gán biến môi trường (giữ NGUYÊN VĂN, đúng thứ tự,
    // đặt trước lệnh test); mọi thứ khác, `cd` lạ hay cd ra ngoài worktree → chế độ mã thoát.
    let mut env_segments: Vec<&str> = Vec::new();
    let last_raw = raw.pop()?;
    for seg_raw in raw {
        let seg = seg_raw.trim();
        match cd_target(seg) {
            Some(target) => push_rel(&mut rel, &target?)?,
            None if is_env_segment(seg) => env_segments.push(seg_raw),
            None => return None,
        }
    }
    let last = last_raw.trim();
    if last.is_empty() || last.contains(['|', ';', '<', '>', '&']) {
        return None;
    }
    let (inline_env, runner) = split_inline_env(last)?;
    if runner.is_empty() {
        return None;
    }
    // Mọi thứ trừ tham số reporter nối thêm giữ đúng như người dùng viết: mỗi đoạn gán giữ nguyên văn, nối bằng `&&` trần, rồi tới
    // khoảng trắng đứng đầu đoạn lệnh test (nếu có đoạn gán) và phần gán nội tuyến.
    let mut env_prefix = String::new();
    for seg in &env_segments {
        env_prefix.push_str(seg);
        env_prefix.push_str("&&");
    }
    if !env_segments.is_empty() {
        env_prefix.push_str(&last_raw[..last_raw.len() - last_raw.trim_start().len()]);
    }
    env_prefix.push_str(inline_env);
    let dir = rel.iter().fold(worktree.to_path_buf(), |d, p| d.join(p));
    let tokens: Vec<&str> = runner.split_whitespace().collect();

    let json_report = report_dir.join(format!("{run_id}.json"));
    let node_report = report_dir.join(format!("{run_id}.jsonl"));
    let node_reporter = report_dir.join(format!("{run_id}.reporter.mjs"));
    let reporter_args = |r: Runner| match r {
        Runner::Jest => format!("--json --outputFile={}", quote(&json_report)),
        Runner::Vitest => format!("--reporter=json --outputFile={}", quote(&json_report)),
        Runner::NodeTest => String::new(),
    };
    let plan_format = |r: Runner| if matches!(r, Runner::NodeTest) { PlanFormat::NodeTest } else { PlanFormat::JestJson };
    let report_of = |r: Runner| if matches!(r, Runner::NodeTest) { node_report.clone() } else { json_report.clone() };

    let (runner_kind, exec) = if tokens.first() == Some(&"npm") {
        let (script, head, rest): (&str, String, &[&str]) = match tokens.get(1)? {
            &"test" | &"t" => ("test", format!("npm {}", tokens[1]), &tokens[2..]),
            &"run" | &"run-script" => {
                let name = *tokens.get(2)?;
                (name, format!("npm {} {name}", tokens[1]), &tokens[3..])
            }
            _ => return None,
        };
        let user_args: Vec<&str> = match rest.first() {
            None => Vec::new(),
            Some(&"--") => rest[1..].to_vec(),
            Some(_) => return None,
        };
        let body = script_body(&dir, script)?;
        let kind = classify_body(&body)?;
        let exec = if matches!(kind, Runner::NodeTest) {
            // Chạy thẳng thân script (không qua npm) để chèn reporter ngay sau `--test`.
            let mut exec = insert_node_reporters(&body, &node_reporter, &node_report);
            for a in &user_args {
                exec.push(' ');
                exec.push_str(a);
            }
            exec
        } else {
            let mut exec = format!("{head} --");
            for a in &user_args {
                exec.push(' ');
                exec.push_str(a);
            }
            format!("{exec} {}", reporter_args(kind))
        };
        (kind, exec)
    } else {
        let mut idx = 0;
        if tokens[0] == "npx" {
            idx = 1;
            while tokens.get(idx).is_some_and(|t| t.starts_with('-')) {
                idx += 1;
            }
        }
        let kind = match tokens.get(idx)? {
            &"jest" => Runner::Jest,
            &"vitest" => Runner::Vitest,
            &"node" if idx == 0 && tokens.get(1) == Some(&"--test") => Runner::NodeTest,
            _ => return None,
        };
        let exec = if matches!(kind, Runner::NodeTest) {
            insert_node_reporters(runner, &node_reporter, &node_report)
        } else {
            format!("{runner} {}", reporter_args(kind))
        };
        (kind, exec)
    };
    let exec = format!("{env_prefix}{exec}");
    Some(TestPlan { dir, rel_dir: rel.join("/"), exec, format: plan_format(runner_kind), report: Some(report_of(runner_kind)),
        reporter: matches!(runner_kind, Runner::NodeTest).then_some(node_reporter),
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// Đọc báo cáo
// ---------------------------------------------------------------------------------------------------------------------

fn norm_slashes(s: &str) -> String {
    let s = s.replace('\\', "/");
    let s = s.strip_prefix("//?/").map(String::from).unwrap_or(s);
    s.trim_end_matches('/').to_string()
}

/// Các dạng đường dẫn của gốc worktree mà báo cáo có thể dùng (đường dẫn thường và đã giải symlink), dấu `/`.
pub(crate) fn path_roots(worktree: &Path) -> Vec<String> {
    let mut roots = vec![norm_slashes(&worktree.to_string_lossy())];
    if let Ok(canonical) = worktree.canonicalize() {
        let c = norm_slashes(&canonical.to_string_lossy());
        if !roots.contains(&c) {
            roots.push(c);
        }
    }
    roots
}

fn is_absolute_like(p: &str) -> bool {
    p.starts_with('/') || p.as_bytes().get(1) == Some(&b':')
}

/// File trong báo cáo → đường dẫn tương đối từ gốc worktree, dấu `/`. Đường dẫn tương đối (JUnit) được hiểu là tính từ thư mục
/// chạy (`rel_dir`).
fn rel_to_root(file: &str, roots: &[String], rel_dir: &str) -> String {
    let file = norm_slashes(file);
    let same = |a: &str, b: &str| if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b };
    for root in roots {
        if file.len() > root.len() + 1 && same(&file[..root.len()], root) && file.as_bytes()[root.len()] == b'/' {
            return file[root.len() + 1..].to_string();
        }
    }
    if is_absolute_like(&file) {
        return file;
    }
    let file = file.trim_start_matches("./");
    if rel_dir.is_empty() { file.to_string() } else { format!("{rel_dir}/{file}") }
}

/// Phiên bản cách đặt mã test, ghi vào `test_runs.id_scheme` của mọi dòng mới. Tăng khi cách đặt mã hoặc định dạng `tests_json` đổi:
/// dòng cũ không so được (hoặc không đọc được) nên `cached_baseline`, `start_head_run` và `latest_test_run` bỏ qua, chạy lại.
/// 1 = `tests_json` là mã thô → trạng thái; 2 = bản trung gian chưa phát hành (mã đã chuẩn hoá + `#n`, cùng định dạng với 1);
/// 3 = `tests_json` là mã thô → `{status, norm, seq}` (tên chuẩn hoá và thứ tự báo cáo để ghép hai bước). Định dạng đổi nên PHẢI là 3:
/// đọc dòng cũ bằng định dạng scheme 3 sẽ ra baseline rỗng, và baseline rỗng biến mọi test hỏng ở HEAD thành "test mới hỏng". Vì vậy dòng cũ
/// không bao giờ được dùng để so hay để qua cổng (chỉ còn để hiển thị lịch sử).
pub(crate) const TEST_ID_SCHEME: i64 = 3;

fn is_alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// `n` chữ số liên tiếp bắt đầu ở `i`; trả về vị trí sau chúng.
fn digits_at(b: &[u8], i: usize, n: usize) -> Option<usize> {
    (i + n <= b.len() && b[i..i + n].iter().all(u8::is_ascii_digit)).then_some(i + n)
}

/// UUID `8-4-4-4-12` chữ số hex bắt đầu ở `i`; trả về vị trí sau nó.
fn uuid_at(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    for (k, n) in [8, 4, 4, 4, 12].into_iter().enumerate() {
        if k > 0 {
            if b.get(j) != Some(&b'-') {
                return None;
            }
            j += 1;
        }
        if j + n > b.len() || !b[j..j + n].iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        j += n;
    }
    Some(j)
}

/// Các điểm kết thúc có thể của thời gian ISO-8601 `YYYY-MM-DD[T ]HH:MM[:SS[.fff]][Z|±HH[:]MM]` bắt đầu ở `i`, dài trước ngắn sau.
fn datetime_ends(b: &[u8], i: usize) -> Vec<usize> {
    let date = (|| {
        let j = digits_at(b, i, 4)?;
        let j = (b.get(j) == Some(&b'-')).then_some(j + 1)?;
        let j = digits_at(b, j, 2)?;
        let j = (b.get(j) == Some(&b'-')).then_some(j + 1)?;
        let j = digits_at(b, j, 2)?;
        let j = matches!(b.get(j), Some(b'T' | b' ')).then_some(j + 1)?;
        let j = digits_at(b, j, 2)?;
        let j = (b.get(j) == Some(&b':')).then_some(j + 1)?;
        digits_at(b, j, 2)
    })();
    let Some(mut j) = date else { return Vec::new() };
    if b.get(j) == Some(&b':') {
        if let Some(k) = digits_at(b, j + 1, 2) {
            j = k;
            if b.get(j) == Some(&b'.') {
                let mut k = j + 1;
                while b.get(k).is_some_and(u8::is_ascii_digit) {
                    k += 1;
                }
                if k > j + 1 {
                    j = k;
                }
            }
        }
    }
    let mut ends = Vec::new();
    if b.get(j) == Some(&b'Z') {
        ends.push(j + 1);
    } else if matches!(b.get(j), Some(b'+' | b'-')) {
        if let Some(k) = digits_at(b, j + 1, 2) {
            let k = if b.get(k) == Some(&b':') { k + 1 } else { k };
            if let Some(k) = digits_at(b, k, 2) {
                ends.push(k);
            }
        }
    }
    ends.push(j);
    ends
}

/// Thay các token đổi theo từng lần chạy trong TÊN test bằng chỗ giữ chỗ, để cùng một test có cùng mã giữa các lần chạy:
/// UUID → `<id>`; chuỗi hex ≥ 16 ký tự có ít nhất một chữ số (ví dụ ObjectId) → `<id>`; thời gian ISO-8601 → `<time>`;
/// chuỗi số ≥ 10 chữ số (ví dụ epoch) → `<n>`. Mỗi token phải đứng giữa các ký tự không phải chữ-số ASCII.
pub(crate) fn normalize_test_name(name: &str) -> String {
    let b = name.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let at_start = i == 0 || !is_alnum(b[i - 1]);
        let bounded = |end: usize| b.get(end).is_none_or(|c| !is_alnum(*c));
        let hit: Option<(usize, &str)> = if !at_start || !b[i].is_ascii_alphanumeric() {
            None
        } else if let Some(end) = datetime_ends(b, i).into_iter().find(|e| bounded(*e)) {
            Some((end, "<time>"))
        } else if let Some(end) = uuid_at(b, i).filter(|e| bounded(*e)) {
            Some((end, "<id>"))
        } else {
            let mut hex = i;
            while b.get(hex).is_some_and(u8::is_ascii_hexdigit) {
                hex += 1;
            }
            let mut dig = i;
            while b.get(dig).is_some_and(u8::is_ascii_digit) {
                dig += 1;
            }
            if hex - i >= 16 && bounded(hex) && b[i..hex].iter().any(u8::is_ascii_digit) {
                Some((hex, "<id>"))
            } else if dig - i >= 10 && bounded(dig) {
                Some((dig, "<n>"))
            } else {
                None
            }
        };
        match hit {
            Some((end, placeholder)) => {
                out.extend_from_slice(placeholder.as_bytes());
                i = end;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    // Chỉ thay các đoạn ASCII bằng chuỗi ASCII nên kết quả vẫn là UTF-8 hợp lệ.
    String::from_utf8(out).unwrap_or_else(|_| name.to_string())
}

/// Gom mã: mỗi mục là `(tiền tố đường dẫn kèm "::" hoặc rỗng, tên test, trạng thái)`. Mã THÔ = tiền tố + tên nguyên văn; hai test trùng
/// hệt nhau (cùng file, cùng tên) thì lần xuất hiện thứ n (n ≥ 2) có hậu tố `#n` theo thứ tự trong báo cáo. Mỗi test còn ghi tên đã chuẩn
/// hoá (`normalize_test_name`, đường dẫn file không bị chuẩn hoá) và thứ tự trong báo cáo, để `compare` ghép hai bước (xem `pair_tests`).
fn collect(entries: Vec<(String, String, TestStatus)>) -> TestMap {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut map = TestMap::new();
    for (seq, (prefix, name, status)) in entries.into_iter().enumerate() {
        let id = format!("{prefix}{name}");
        let norm = format!("{prefix}{}", normalize_test_name(&name));
        let n = seen.entry(id.clone()).and_modify(|n| *n += 1).or_insert(1);
        map.insert(if *n == 1 { id } else { format!("{id}#{n}") }, TestEntry { status, norm, seq, skipped_base: None });
    }
    map
}

pub(crate) fn parse_report(format: PlanFormat, text: &str, roots: &[String], rel_dir: &str) -> Result<TestMap> {
    match format {
        PlanFormat::JestJson => parse_jest(text, roots),
        PlanFormat::NodeTest => parse_node_test(text, roots, rel_dir),
        PlanFormat::Junit => parse_junit(text, roots, rel_dir),
        PlanFormat::ExitCode => Ok(TestMap::new()),
    }
}

fn parse_jest(text: &str, roots: &[String]) -> Result<TestMap> {
    let json: Value = serde_json::from_str(text).context("báo cáo jest không phải JSON hợp lệ")?;
    let files = json.get("testResults").and_then(Value::as_array).context("báo cáo jest không có testResults")?;
    let mut entries = Vec::new();
    for file in files {
        let name = file.get("name").and_then(Value::as_str).unwrap_or("?");
        let path = rel_to_root(name, roots, "");
        let assertions = file.get("assertionResults").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        if assertions.is_empty() {
            // File không chạy được (lỗi cú pháp, thiếu module): không có test nào để gắn, nên gắn vào chính file.
            if file.get("status").and_then(Value::as_str) == Some("failed") {
                entries.push((format!("{path}::"), "<file failed to run>".to_string(), TestStatus::Failed));
            }
            continue;
        }
        for a in assertions {
            let full = a
                .get("fullName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| {
                    let mut parts: Vec<&str> = a.get("ancestorTitles").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                    parts.push(a.get("title").and_then(Value::as_str).unwrap_or("?"));
                    parts.join(" > ")
                });
            let status = match a.get("status").and_then(Value::as_str) {
                Some("passed") => TestStatus::Passed,
                Some("failed") => TestStatus::Failed,
                _ => TestStatus::Skipped, // pending, todo, skipped, disabled
            };
            entries.push((format!("{path}::"), full, status));
        }
    }
    Ok(collect(entries))
}

/// Báo cáo JSON-lines của `node_reporter.mjs`: mỗi dòng `{ file, names, status, type }`. Mã = `<file>::<tên lồng nhau nối bằng " > ">`;
/// file không nạp được (`type = "file"`) → `<file>::<file failed to run>`. Thứ tự dòng không ảnh hưởng mã, trừ hậu tố `#n` của mã trùng
/// trong CÙNG một file (Node chạy tuần tự trong một file nên thứ tự đó ổn định).
fn parse_node_test(text: &str, roots: &[String], rel_dir: &str) -> Result<TestMap> {
    let mut entries = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(line).context("dòng báo cáo node-test không phải JSON hợp lệ")?;
        let file = v.get("file").and_then(Value::as_str).unwrap_or("");
        let names: Vec<&str> = v.get("names").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let status = match v.get("status").and_then(Value::as_str).context("dòng báo cáo node-test thiếu status")? {
            "passed" => TestStatus::Passed,
            "failed" => TestStatus::Failed,
            _ => TestStatus::Skipped,
        };
        let name = if v.get("type").and_then(Value::as_str) == Some("file") { "<file failed to run>".to_string() } else { names.join(" > ") };
        let prefix = if file.is_empty() { String::new() } else { format!("{}::", rel_to_root(file, roots, rel_dir)) };
        entries.push((prefix, name, status));
    }
    Ok(collect(entries))
}

fn parse_junit(text: &str, roots: &[String], rel_dir: &str) -> Result<TestMap> {
    let doc = roxmltree::Document::parse(text).context("báo cáo JUnit không phải XML hợp lệ")?;
    let mut entries = Vec::new();
    walk_junit(doc.root_element(), &mut Vec::new(), None, roots, rel_dir, &mut entries);
    Ok(collect(entries))
}

fn walk_junit(
    node: roxmltree::Node,
    chain: &mut Vec<String>,
    file: Option<&str>,
    roots: &[String],
    rel_dir: &str,
    out: &mut Vec<(String, String, TestStatus)>,
) {
    let own_file = node.attribute("file").or(file);
    let is_suite = node.has_tag_name("testsuite");
    if is_suite {
        chain.push(node.attribute("name").unwrap_or("").to_string());
    }
    for child in node.children().filter(roxmltree::Node::is_element) {
        if child.has_tag_name("testcase") {
            let mut parts: Vec<&str> = chain.iter().map(String::as_str).filter(|s| !s.is_empty()).collect();
            parts.push(child.attribute("name").unwrap_or("?"));
            let name = parts.join(" > ");
            let status = if child.children().any(|c| c.has_tag_name("failure") || c.has_tag_name("error")) {
                TestStatus::Failed
            } else if child.children().any(|c| c.has_tag_name("skipped")) {
                TestStatus::Skipped
            } else {
                TestStatus::Passed
            };
            let prefix = match child.attribute("file").or(own_file) {
                Some(f) => format!("{}::", rel_to_root(f, roots, rel_dir)),
                None => String::new(), // JUnit của `node --test` không ghi file
            };
            out.push((prefix, name, status));
        } else {
            walk_junit(child, chain, own_file, roots, rel_dir, out);
        }
    }
    if is_suite {
        chain.pop();
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// So sánh với baseline
// ---------------------------------------------------------------------------------------------------------------------

/// Lý do chặn khi lần chạy HEAD bị chặn vì mã thoát (không có test mới hỏng). Ghi vào `test_runs.block_reason`
/// (`as_str`) để cổng, `request_merge` và giao diện cùng một câu (`block_message`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockReason {
    /// Không so được từng test (lệnh chưa nhận ra hoặc báo cáo không đọc được) và baseline cũng thoát khác 0.
    UnrecognizedBaselineFailing,
    /// Không so được từng test, baseline sạch (thoát 0), HEAD thoát khác 0: code làm hỏng lệnh test.
    UnrecognizedBaselineClean,
    /// Baseline đọc được từng test nhưng HEAD thì không (script/cấu hình/runner bị đổi làm báo cáo mất), bất kể mã thoát: do thay đổi của việc.
    HeadReportLost,
    /// Không có baseline dùng được (chạy lỗi) và HEAD thoát khác 0.
    NoBaseline,
    /// So được từng test, không test nào mới hỏng, nhưng HEAD thoát khác 0 còn baseline thoát 0: lỗi ngoài từng test. Ghi cả khi đồng thời
    /// có test bị mất (khi đó khai báo `removed_tests` không được miễn: xem `waive_missing`).
    OutsideTests,
}

impl BlockReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            BlockReason::UnrecognizedBaselineFailing => "unrecognized_baseline_failing",
            BlockReason::UnrecognizedBaselineClean => "unrecognized_baseline_clean",
            BlockReason::HeadReportLost => "head_report_lost",
            BlockReason::NoBaseline => "no_baseline",
            BlockReason::OutsideTests => "outside_tests",
        }
    }

    fn parse(s: &str) -> Option<BlockReason> {
        [Self::UnrecognizedBaselineFailing, Self::UnrecognizedBaselineClean, Self::HeadReportLost, Self::NoBaseline, Self::OutsideTests].into_iter().find(|r| r.as_str() == s)
    }
}

/// Cụm "N test đang qua ở nhánh gốc nay ..." cho test bị mất. Test BỊ BỎ QUA ở HEAD (vẫn còn trong báo cáo, trạng thái skip) khác test
/// biến mất hẳn: cách xử lý khác nhau (xem `gate::SKIPPED_HELP`), nên câu chữ phải nói đúng cái nào. `skipped` là số test bị bỏ qua trong `missing`.
pub(crate) fn missing_phrase(missing: usize, skipped: usize) -> String {
    let skipped = skipped.min(missing);
    if skipped == 0 {
        format!("{missing} test đang qua ở nhánh gốc nay biến mất")
    } else if skipped == missing {
        format!("{missing} test đang qua ở nhánh gốc nay bị bỏ qua (skip/xit/todo) ở HEAD")
    } else {
        format!("{missing} test đang qua ở nhánh gốc nay biến mất hoặc bị bỏ qua ({skipped} test bị bỏ qua ở HEAD)")
    }
}

/// Câu giải thích một lần chạy HEAD bị chặn (dùng chung cho cổng, `request_merge` và giao diện). Có test mới hỏng/bị mất thì nêu số đó;
/// chỉ bị chặn vì mã thoát thì nêu đúng lý do và việc cần làm. Dòng cũ (trước khi có `block_reason`) không có lý do mà cũng không có
/// test hỏng nào thì nói thẳng là chỉ biết mã thoát.
///
/// `skipped`: trong `missing`, số test vẫn còn nhưng bị bỏ qua ở HEAD (xem `missing_phrase`).
pub fn block_message(reason: Option<&str>, exit_code: Option<i64>, new_failures: usize, missing: usize, skipped: usize) -> String {
    let exit = exit_code.map_or_else(|| "không có mã thoát (bị dừng)".to_string(), |c| format!("mã thoát {c}"));
    let gone = missing_phrase(missing, skipped);
    match reason.and_then(BlockReason::parse) {
        // Vừa có test bị mất vừa có lỗi mã thoát ngoài từng test: nêu cả hai, và nói rõ khai báo chỉ giải quyết được phần test bị mất.
        Some(BlockReason::OutsideTests) if new_failures == 0 && missing > 0 => format!(
            "test HỎNG: {gone}, VÀ lệnh test thoát {exit} trong khi nhánh gốc thoát 0: lỗi nằm ngoài từng test \
             (ví dụ typecheck, ngưỡng coverage, file test không nạp được). Khai báo `removed_tests` không miễn được lỗi mã thoát: sửa lỗi này \
             (xem đầu ra test), rồi mới xử lý test bị mất"
        ),
        _ if new_failures > 0 || missing > 0 => {
            format!("test HỎNG: {new_failures} test mới hỏng, {gone}")
        }
        Some(BlockReason::UnrecognizedBaselineFailing) => format!(
            "test HỎNG: lần chạy test ở nhánh gốc không đọc được từng test (lệnh test chưa được nhận ra là jest/vitest/node --test, \
             hoặc báo cáo không đọc được) nên chỉ dựa vào mã thoát: lệnh test ở bản code này thoát {exit} và lần chạy ở nhánh gốc cũng thoát khác 0, \
             không phân biệt được lỗi có sẵn với lỗi mới. Không sửa được bằng code của việc: người dùng cần làm cho lần chạy ở nhánh gốc đọc được \
             từng test (`test_command` mà engine nhận ra là jest/vitest/node --test) hoặc sửa các test đang hỏng sẵn ở nhánh gốc"
        ),
        Some(BlockReason::UnrecognizedBaselineClean) => format!(
            "test HỎNG: lần chạy test ở nhánh gốc không đọc được từng test (lệnh test chưa được nhận ra là jest/vitest/node --test, hoặc báo cáo không đọc được); \
             nhánh gốc chạy sạch (thoát 0) nhưng lệnh test ở bản code này thoát {exit}: code của việc đã làm hỏng lệnh test, xem đầu ra test"
        ),
        Some(BlockReason::HeadReportLost) => format!(
            "test HỎNG: ở nhánh gốc engine đọc được kết quả từng test nhưng ở bản code này thì không (lệnh test thoát {exit} và không có báo cáo \
             đọc được; thoát 0 mà không có báo cáo từng test thì không chứng minh được gì): thay đổi của việc đã làm hỏng lệnh hoặc báo cáo test (ví dụ script `test` trong package.json, cấu hình jest/vitest, hay runner). \
             Khôi phục để lệnh test chạy lại như ở nhánh gốc; xem đầu ra test. Không cần người dùng sửa `test_command`"
        ),
        Some(BlockReason::NoBaseline) => format!(
            "test HỎNG: không có kết quả baseline của nhánh gốc dùng được (lần chạy baseline lỗi) nên không so được từng test, và lệnh test ở bản \
             code này thoát {exit}. Xem đầu ra test; nếu lỗi có sẵn từ nhánh gốc thì người dùng cần sửa chúng hoặc sửa chỗ khiến baseline không chạy được"
        ),
        Some(BlockReason::OutsideTests) => format!(
            "test HỎNG: không test nào mới hỏng hay biến mất, nhưng lệnh test thoát {exit} trong khi nhánh gốc thoát 0: lỗi nằm ngoài từng test \
             (ví dụ typecheck, ngưỡng coverage, file test không nạp được), xem đầu ra test"
        ),
        None => format!(
            "test HỎNG: lệnh test thoát {exit} nhưng không có test nào mới hỏng hay biến mất theo báo cáo (không rõ lý do cụ thể, xem đầu ra test)"
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Comparison {
    pub blocking: bool,
    /// Test HỎNG ở HEAD mà baseline không hỏng (qua, bỏ qua hoặc không có).
    pub new_failures: Vec<String>,
    /// Test QUA ở baseline mà HEAD không còn.
    pub missing: Vec<String>,
    /// Trong `missing`: test vẫn còn ở HEAD nhưng bị bỏ qua, dạng `(mã thô ở HEAD, mã thô ở baseline)`.
    pub skipped: Vec<(String, String)>,
    /// Chỉ có khi bị chặn vì mã thoát (không có test mới hỏng); có thể đi kèm test bị mất.
    pub reason: Option<BlockReason>,
}

/// Ghép test của baseline với test của HEAD, hai bước: (1) theo mã thô giống hệt; (2) phần còn lại theo tên đã chuẩn hoá trong cùng file,
/// theo thứ tự báo cáo (lần n của một tên chuẩn hoá ở baseline ↔ lần n ở HEAD). Trả về `head_id → base_id` cho các test đã ghép.
/// Giới hạn: token thật sự ngẫu nhiên (ObjectId, UUID mỗi lần một khác) chỉ khớp theo vị trí trong nhóm còn lại; nên một test chèn thêm
/// hay bớt đi giữa các test cùng tên chuẩn hoá có thể làm lệch cặp. Token cố định thì luôn khớp ở bước (1) nên không bị ảnh hưởng.
fn pair_tests<'a>(base: &'a TestMap, head: &'a TestMap) -> HashMap<&'a str, &'a str> {
    let mut pairs: HashMap<&str, &str> = HashMap::new();
    for id in head.keys().filter(|id| base.contains_key(*id)) {
        pairs.insert(id.as_str(), id.as_str());
    }
    let group = |map: &'a TestMap, used: &dyn Fn(&str) -> bool| {
        let mut groups: BTreeMap<&'a str, Vec<(usize, &'a str)>> = BTreeMap::new();
        for (id, e) in map.iter().filter(|(id, _)| !used(id)) {
            groups.entry(e.norm.as_str()).or_default().push((e.seq, id.as_str()));
        }
        for v in groups.values_mut() {
            v.sort();
        }
        groups
    };
    let base_left = group(base, &|id| head.contains_key(id));
    let head_left = group(head, &|id| base.contains_key(id));
    for (norm, heads) in &head_left {
        if let Some(bases) = base_left.get(norm) {
            for ((_, h), (_, b)) in heads.iter().zip(bases) {
                pairs.insert(h, b);
            }
        }
    }
    pairs
}

/// So lần chạy HEAD với baseline. `baseline = None` (không có hoặc lỗi): HEAD phải thoát 0.
pub(crate) fn compare(baseline: Option<&Outcome>, head: &Outcome) -> Comparison {
    let head_ok = head.exit_code == Some(0);
    // Baseline đọc được từng test mà HEAD thì không: chính thay đổi của việc làm mất báo cáo (ví dụ đổi script thành `jest || true`
    // hay `echo ok`). HEAD thoát 0 mà không có báo cáo từng test thì không chứng minh được gì, nên LUÔN chặn, bất kể mã thoát.
    if baseline.is_some_and(|b| b.format != Format::ExitCode) && head.format == Format::ExitCode {
        return Comparison { blocking: true, reason: Some(BlockReason::HeadReportLost), ..Default::default() };
    }
    let Some(base) = baseline.filter(|b| b.format != Format::ExitCode && head.format != Format::ExitCode) else {
        let reason = (!head_ok).then(|| match baseline {
            None => BlockReason::NoBaseline,
            Some(b) if b.exit_code == Some(0) => BlockReason::UnrecognizedBaselineClean,
            Some(_) => BlockReason::UnrecognizedBaselineFailing,
        });
        return Comparison { blocking: !head_ok, reason, ..Default::default() };
    };
    let pairs = pair_tests(&base.tests, &head.tests);
    // Danh sách trả về dùng tên THÔ (tên thật, grep được): HEAD cho test hỏng mới, baseline cho test bị mất.
    let new_failures: Vec<String> = head
        .tests
        .iter()
        .filter(|(id, e)| e.status == TestStatus::Failed && pairs.get(id.as_str()).and_then(|b| base.tests.get(*b)).map(|b| b.status) != Some(TestStatus::Failed))
        .map(|(id, _)| id.clone())
        .collect();
    // Test QUA ở baseline mà HEAD không còn, HOẶC còn nhưng bị bỏ qua (it.skip, xit, test.todo...): bỏ qua một test đang qua là cách che
    // test không trung thực nhất, nên tính như bị mất (chặn trừ khi khai báo kèm lý do). Test đã bỏ qua sẵn ở baseline thì không bao giờ chặn.
    let head_of: HashMap<&str, &str> = pairs.iter().map(|(h, b)| (*b, *h)).collect();
    let mut missing: Vec<String> = Vec::new();
    let mut skipped: Vec<(String, String)> = Vec::new();
    for (id, _) in base.tests.iter().filter(|(_, e)| e.status == TestStatus::Passed) {
        match head_of.get(id.as_str()) {
            None => missing.push(id.clone()),
            Some(h) if head.tests.get(*h).is_some_and(|he| he.status == TestStatus::Skipped) => {
                missing.push(id.clone());
                skipped.push((h.to_string(), id.clone()));
            }
            Some(_) => {}
        }
    }
    // Mã thoát khác 0 mà không có test mới hỏng: chỉ chấp nhận khi baseline cũng không thoát 0 (lỗi có sẵn từ trước). Điều kiện này
    // ĐỘC LẬP với test bị mất: lệnh test thoát khác 0 vì lý do ngoài từng test (coverage, typecheck...) thì phải ghi lý do ngay cả khi
    // đồng thời có test bị mất, nếu không khai báo test bị mất sẽ che mất lỗi mã thoát.
    let exit_blocks = !head_ok && new_failures.is_empty() && base.exit_code == Some(0);
    let reason = exit_blocks.then_some(BlockReason::OutsideTests);
    Comparison { blocking: !new_failures.is_empty() || !missing.is_empty() || exit_blocks, new_failures, missing, skipped, reason }
}

// ---------------------------------------------------------------------------------------------------------------------
// Chạy thật: lưu trữ, việc nền, baseline
// ---------------------------------------------------------------------------------------------------------------------

/// Một việc nền đang chạy test của một việc (workspace): tối đa một việc nền mỗi workspace.
pub(crate) struct TestJob {
    id: u64,
    commit: String,
    kind: &'static str,
    cancel: watch::Sender<bool>,
    /// `true` khi việc nền đã kết thúc hẳn (đã dọn worktree, đã ghi dòng `test_runs`).
    done: watch::Receiver<bool>,
}

/// Trạng thái chạy test của Engine.
pub(crate) struct TestState {
    jobs: Mutex<HashMap<String, TestJob>>,
    next_job: Mutex<u64>,
    /// Khoá theo `(project, commit, lệnh)`: hai việc cùng cần một baseline thì chỉ chạy một lần.
    baselines: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Thời gian `request_merge` chờ; mặc định `MAX_WAIT`, đổi được để test.
    wait: Mutex<Duration>,
    /// Trần thời gian một lần chạy; mặc định `TEST_TIMEOUT`, đổi được để test.
    limit: Mutex<Duration>,
    /// Các việc đang được CHUẨN BỊ (chép file, setup, baseline) mà không giữ khoá project suốt thời gian đó (xem `PreparingGuard`).
    preparing: Arc<Mutex<HashSet<String>>>,
    /// Số lần chạy test nền đang chờ được đăng ký (xem `spawn_head_trigger`), kể cả lượt quét lúc khởi động: test dùng để chờ hết.
    triggers: Arc<AtomicUsize>,
    /// Như `triggers` nhưng theo từng việc (chỉ lượt đăng ký cho đúng việc đó, không tính lượt quét): `head_rerun_pending` dựa vào đây để
    /// không báo "đang chạy lại" cho việc không có gì sắp chạy.
    pending: Arc<Mutex<HashMap<String, usize>>>,
}

impl Default for TestState {
    fn default() -> Self {
        Self {
            jobs: Mutex::new(HashMap::new()),
            next_job: Mutex::new(0),
            baselines: Mutex::new(HashMap::new()),
            wait: Mutex::new(MAX_WAIT),
            limit: Mutex::new(TEST_TIMEOUT),
            preparing: Arc::new(Mutex::new(HashSet::new())),
            triggers: Arc::new(AtomicUsize::new(0)),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

tokio::task_local! {
    /// Các dòng `test_runs` mà việc nền hiện tại đã tạo (xem `Engine::insert_test_run`): nếu việc nền chết bất thường (panic) thì
    /// `start_job` chuyển những dòng còn `running` sang `error`.
    static JOB_ROWS: Arc<Mutex<Vec<String>>>;
}

/// Đã kết thúc: đã báo xong, hoặc bên gửi đã bị huỷ mà chưa báo (việc nền chết giữa chừng) nên sẽ không bao giờ báo nữa.
fn is_done(done: &watch::Receiver<bool>) -> bool {
    *done.borrow() || done.has_changed().is_err()
}

/// Handle để chờ một việc nền kết thúc.
pub(crate) struct JobWait(watch::Receiver<bool>);

impl JobWait {
    /// Chờ xong. Kênh đã đóng (bên gửi bị huỷ) cũng là xong, không bao giờ treo.
    pub(crate) async fn finished(mut self) {
        let _ = self.0.wait_for(|done| *done).await;
    }
}

/// Đánh dấu một việc đang được chuẩn bị (đặt dưới khoá project, xem `Engine::mark_preparing`); hết phạm vi (kể cả panic) thì bỏ dấu.
/// Trong lúc dấu còn: `lock_and_quiesce`, `open_for_run` và đăng ký chạy test của việc đó đều từ chối, nên không gì khác đụng được
/// worktree dù khoá project đã nhả.
pub(crate) struct PreparingGuard {
    set: Arc<Mutex<HashSet<String>>>,
    id: String,
}

impl Drop for PreparingGuard {
    fn drop(&mut self) {
        self.set.lock().unwrap().remove(&self.id);
    }
}

/// Dọn đăng ký của việc nền khi nó kết thúc, bằng mọi cách (xong, panic, task bị huỷ): gỡ khỏi sổ rồi báo xong.
struct JobGuard {
    engine: Arc<Engine>,
    ws_id: String,
    job_id: u64,
    done: watch::Sender<bool>,
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        {
            let mut jobs = self.engine.tests.jobs.lock().unwrap();
            if jobs.get(&self.ws_id).is_some_and(|j| j.id == self.job_id) {
                jobs.remove(&self.ws_id);
            }
        }
        let _ = self.done.send(true);
    }
}

impl TestState {
    /// Còn lượt đăng ký chạy test (`spawn_head_trigger`) cho đúng việc này chưa xong.
    fn trigger_pending(&self, workspace_id: &str) -> bool {
        self.pending.lock().unwrap().get(workspace_id).is_some_and(|n| *n > 0)
    }
}

/// Giữ một lượt đăng ký chạy test nền: tăng bộ đếm chung (và bộ đếm của việc, nếu có) lúc tạo, giảm lại khi bị huỷ (kể cả khi việc nền chết).
struct TriggerGuard {
    total: Arc<AtomicUsize>,
    workspace: Option<(Arc<Mutex<HashMap<String, usize>>>, String)>,
}

impl TriggerGuard {
    fn new(state: &TestState, workspace_id: Option<&str>) -> Self {
        state.triggers.fetch_add(1, Ordering::SeqCst);
        let workspace = workspace_id.map(|id| {
            *state.pending.lock().unwrap().entry(id.to_string()).or_insert(0) += 1;
            (state.pending.clone(), id.to_string())
        });
        Self { total: state.triggers.clone(), workspace }
    }
}

impl Drop for TriggerGuard {
    fn drop(&mut self) {
        if let Some((pending, id)) = &self.workspace {
            let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = map.get_mut(id) {
                *n -= 1;
                if *n == 0 {
                    map.remove(id);
                }
            }
        }
        self.total.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Kết quả của `start_head_run`.
pub(crate) enum HeadStart {
    /// Không áp dụng: không phải team code, không có `test_command`, hay việc chưa sẵn sàng để chạy (đang có lượt sửa, xung đột,
    /// còn thay đổi chưa commit). Cổng sẽ nói lý do.
    NotApplicable,
    /// Đã có kết quả cho đúng HEAD hiện tại.
    Finished,
    Running(JobWait),
}

/// Kết quả chờ test của HEAD khi xin merge.
pub(crate) enum HeadWait {
    NotApplicable,
    Ready,
    StillRunning,
}

/// Baseline dùng được hay không.
enum Baseline {
    Usable(Outcome),
    /// Lỗi, hoặc không chạy được: so sánh rơi về "HEAD phải thoát 0".
    Unusable,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct TestRunView {
    pub id: String,
    /// running | passed | failed | error | cancelled
    pub status: String,
    pub commit_sha: String,
    /// Kết quả áp dụng đúng HEAD hiện tại của worktree.
    pub current: bool,
    pub new_failures: Vec<String>,
    pub missing: Vec<String>,
    /// Trong `missing`: test vẫn còn ở HEAD nhưng bị BỎ QUA (skip/xit/todo hoặc điều kiện lúc chạy như `skipIf`), khác với test biến mất hẳn.
    /// Cùng danh sách `missing` (khai báo, cổng, so khớp đều theo `missing`); chỉ để câu chữ nói đúng cách xử lý. Không có cột riêng: suy ra từ
    /// `TestEntry::skipped_base` của `tests_json`.
    pub skipped_at_head: Vec<String>,
    pub report_format: Option<String>,
    /// Lý do bị chặn chỉ vì mã thoát (xem `BlockReason::as_str`); `None` nếu không thuộc loại này.
    pub block_reason: Option<String>,
    /// Câu giải thích vì sao `failed` (một nguồn duy nhất: cổng, `request_merge` và giao diện dùng chung); `None` khi không `failed`.
    pub block_text: Option<String>,
    pub output_tail: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    /// Chỉ có kết quả theo cách đặt mã test CŨ cho đúng HEAD hiện tại (xem `TEST_ID_SCHEME`): không dùng để qua cổng.
    /// Dòng này chỉ để hiển thị; `current` luôn `false`.
    pub stale_scheme: bool,
    /// Chỉ có nghĩa khi `stale_scheme`: lúc đọc, lần chạy lại cho HEAD đang chạy hoặc sắp được đặt lịch (`head_rerun_pending`). `false` thì
    /// kết quả cũ đó đang chờ ai đó chạy lại (`request_merge` hoặc lượt làm tiếp), không có gì đang chạy.
    pub rerunning: bool,
}

impl TestRunView {
    /// Lần chạy đã kết thúc và không qua (hỏng hoặc lỗi), áp dụng đúng HEAD.
    pub(crate) fn blocking(&self) -> bool {
        self.current && (self.status == "failed" || self.status == "error")
    }
}

/// Kết quả xét khai báo test bị xoá/đổi tên (`removed_tests`) với một lần chạy HEAD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Waiver {
    /// Lần chạy chỉ bị chặn vì test bị mất, và mọi test bị mất đều đã khai báo: không còn chặn.
    pub waived: bool,
    /// Test bị mất mà chưa khai báo (theo mã thô, đúng thứ tự trong lần chạy).
    pub undeclared: Vec<String>,
}

/// Hàm thuần: khai báo chỉ miễn cho TEST BỊ MẤT. Test mới hỏng, mọi `block_reason` (mã thoát, mất báo cáo...) và lần chạy `error` không bao giờ
/// được miễn. So khớp bằng đúng chuỗi mã thô. Tính cả điều kiện "đúng HEAD" (`current`); việc khai báo có cùng HEAD hay không do người gọi quyết định
/// khi chọn tập `declared`.
pub(crate) fn waive_missing(run: &TestRunView, declared: &[RemovedTest]) -> Waiver {
    let undeclared: Vec<String> = run.missing.iter().filter(|m| !declared.iter().any(|d| d.test == **m)).cloned().collect();
    let only_missing = run.current && run.status == "failed" && run.new_failures.is_empty() && run.block_reason.is_none() && !run.missing.is_empty();
    Waiver { waived: only_missing && undeclared.is_empty(), undeclared }
}

/// Trong `missing` (mã thô của test baseline bị mất), các test vẫn còn ở HEAD nhưng bị BỎ QUA, theo thứ tự của `missing`. Suy ra từ
/// `TestEntry::skipped_base` trong `tests_json` của lần chạy HEAD; JSON NULL/hỏng (kể cả dòng cũ chưa có trường này) thì coi như không có.
/// Công khai để bản tóm tắt của bộ đánh giá (`studio eval label`) nói đúng "bị bỏ qua" hay "biến mất" như cổng.
pub fn skipped_in_missing(tests_json: Option<&str>, missing: &[String]) -> Vec<String> {
    if missing.is_empty() {
        return Vec::new();
    }
    let tests: TestMap = tests_json.and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default();
    let skipped: HashSet<&str> = tests.values().filter(|e| e.status == TestStatus::Skipped).filter_map(|e| e.skipped_base.as_deref()).collect();
    missing.iter().filter(|m| skipped.contains(m.as_str())).cloned().collect()
}

#[derive(sqlx::FromRow)]
struct TestRunRow {
    id: String,
    commit_sha: String,
    status: String,
    exit_code: Option<i64>,
    report_format: Option<String>,
    tests_json: Option<String>,
    new_failures_json: Option<String>,
    missing_json: Option<String>,
    block_reason: Option<String>,
    output_tail: Option<String>,
    started_at: String,
    finished_at: Option<String>,
}

const RUN_COLUMNS: &str = "id, commit_sha, status, exit_code, report_format, tests_json, new_failures_json, missing_json, block_reason, \
     output_tail, started_at, finished_at";

fn ids(json: &Option<String>) -> Vec<String> {
    json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
}

impl TestRunRow {
    fn view(self, head: Option<&str>) -> TestRunView {
        let (new_failures, missing) = (ids(&self.new_failures_json), ids(&self.missing_json));
        let skipped_at_head = skipped_in_missing(self.tests_json.as_deref(), &missing);
        let block_text = (self.status == "failed")
            .then(|| block_message(self.block_reason.as_deref(), self.exit_code, new_failures.len(), missing.len(), skipped_at_head.len()));
        TestRunView {
            current: head == Some(self.commit_sha.as_str()),
            new_failures,
            missing,
            skipped_at_head,
            block_reason: self.block_reason,
            block_text,
            stale_scheme: false,
            rerunning: false,
            id: self.id,
            status: self.status,
            commit_sha: self.commit_sha,
            report_format: self.report_format,
            output_tail: self.output_tail,
            started_at: self.started_at,
            finished_at: self.finished_at,
        }
    }

    fn outcome(&self) -> Outcome {
        Outcome {
            exit_code: self.exit_code.map(|c| c as i32),
            format: Format::parse(self.report_format.as_deref().unwrap_or("exit-code")),
            tests: self.tests_json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default(),
        }
    }
}

/// Điều kiện áp dụng của một project: team code có `test_command`.
fn test_command_of(project: &ProjectDef, kind: TeamKind) -> Option<String> {
    (kind == TeamKind::Code).then(|| project.test_command.clone()).flatten().filter(|c| !c.trim().is_empty())
}

/// Một lần chạy lệnh test đã xong phần chạy (chưa ghi kết luận).
pub(crate) enum Ran {
    Finished { outcome: Outcome, tail: String },
    Cancelled { tail: String },
    Error { tail: String },
}

/// Nơi chạy baseline.
enum Where<'a> {
    /// Ngay trong worktree của việc (HEAD đang đúng commit gốc: lúc duyệt việc mới).
    Task(&'a WorkspaceRow),
    /// Worktree tạm tách tại commit gốc, xoá sau khi chạy.
    Temp,
}

fn baseline_key(project: &str, commit: &str, command: &str) -> String {
    format!("{project}\u{1}{commit}\u{1}{command}")
}

fn json_ids(v: &[String]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

impl Engine {
    // ---- tiện ích --------------------------------------------------------------------------------------------------

    /// Thời gian `request_merge` chờ test của HEAD.
    pub(crate) fn test_wait(&self) -> Duration {
        *self.tests.wait.lock().unwrap()
    }

    /// Đổi thời gian `request_merge` chờ test (test dùng để không phải chờ 10 phút).
    #[cfg(test)]
    pub(crate) fn set_test_wait(&self, wait: Duration) {
        *self.tests.wait.lock().unwrap() = wait;
    }

    /// Đổi trần thời gian một lần chạy test (test dùng).
    #[cfg(test)]
    pub(crate) fn set_test_limit(&self, limit: Duration) {
        *self.tests.limit.lock().unwrap() = limit;
    }

    /// Chờ mọi việc nền chạy test kết thúc (test dùng để không dọn thư mục khi test còn chạy).
    #[cfg(test)]
    pub(crate) async fn settle_tests(&self) {
        loop {
            let waits: Vec<JobWait> = self.tests.jobs.lock().unwrap().values().map(|j| JobWait(j.done.clone())).collect();
            if waits.is_empty() && self.tests.triggers.load(Ordering::SeqCst) == 0 {
                return;
            }
            for w in waits {
                w.finished().await;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Chờ mọi lần đăng ký chạy test nền (`spawn_head_trigger`) đăng ký xong (test dùng).
    #[cfg(test)]
    pub(crate) async fn settle_triggers(&self) {
        while self.tests.triggers.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Có việc nền chạy test đang đăng ký cho workspace.
    pub(crate) fn has_test_job(&self, workspace_id: &str) -> bool {
        self.tests.jobs.lock().unwrap().contains_key(workspace_id)
    }

    /// Có lần chạy test HEAD của ĐÚNG việc này đang chạy hoặc sắp được đặt lịch: việc nền đã đăng ký, hoặc còn lượt đăng ký
    /// (`spawn_head_trigger`) cho việc này chưa xong. Lượt quét lúc khởi động và lượt đăng ký của việc khác không tính. Lượt đăng ký xong mà
    /// không chạy (việc chưa sẵn sàng) thì câu chữ đổi thành "cần chạy lại" (lượt quét phát sự kiện việc để giao diện đọc lại).
    pub(crate) fn head_rerun_pending(&self, workspace_id: &str) -> bool {
        self.has_test_job(workspace_id) || self.tests.trigger_pending(workspace_id)
    }

    /// Khi mở app: gỡ các worktree tạm của baseline (`<work_dir>/.tb/<mã>`) còn đăng ký trong repo của project do app đóng giữa chừng,
    /// bằng đúng đường gỡ worktree tạm bình thường (`remove_task`, rồi `worktree prune`). Chỉ đụng worktree nằm dưới `.tb`; mọi thứ khác
    /// (worktree của việc, repo chính) giữ nguyên. Lỗi chỉ được ghi log. Trả về số worktree đã gỡ.
    pub(crate) async fn remove_leftover_baseline_worktrees(&self) -> usize {
        let norm = |p: &Path| norm_slashes(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy()).to_lowercase();
        let prefix = format!("{}/", norm(&self.cfg.work_dir.join(".tb")).trim_end_matches('/'));
        let projects = match self.load_projects() {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!("không đọc được danh sách project để dọn worktree baseline: {e:#}");
                return 0;
            }
        };
        let mut removed = 0;
        for project in projects.iter().filter(|p| p.repo.is_some()) {
            let Ok(repo) = self.repo_for(project, TeamKind::Code).await else { continue };
            let Ok(paths) = repo.worktree_paths().await else { continue };
            for path in paths.into_iter().filter(|p| norm(p).starts_with(&prefix)) {
                match repo.remove_task(&path, "", false).await {
                    Ok(()) => removed += 1,
                    Err(e) => tracing::warn!("chưa gỡ được worktree tạm baseline còn sót {}: {e:#}", path.display()),
                }
            }
            let _ = repo.prune_worktrees().await;
        }
        removed
    }

    fn report_tmp_dir() -> PathBuf {
        std::env::temp_dir().join("koola-test-reports")
    }

    /// Khi mở app: xoá file báo cáo test còn sót từ phiên trước (app đóng khi test đang chạy). Chỉ file cũ hơn 1 ngày, để không đụng
    /// file của một app khác đang chạy cùng lúc. Lỗi bị bỏ qua.
    pub(crate) fn sweep_stale_reports() {
        let Ok(entries) = std::fs::read_dir(Self::report_tmp_dir()) else { return };
        let day = Duration::from_secs(24 * 3600);
        for entry in entries.flatten() {
            let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > day);
            if old {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    pub(crate) async fn insert_test_run(&self, project: &str, workspace_id: Option<&str>, commit: &str, command: &str, kind: &str) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        // Ghi nhớ dòng này cho việc nền đang chạy, để `start_job` chuyển nó sang `error` nếu việc nền chết bất thường.
        sqlx::query("INSERT INTO test_runs (id, project, workspace_id, commit_sha, command, kind, status, id_scheme) VALUES (?, ?, ?, ?, ?, ?, 'running', ?)")
            .bind(&id)
            .bind(project)
            .bind(workspace_id)
            .bind(commit)
            .bind(command)
            .bind(kind)
            .bind(TEST_ID_SCHEME)
            .execute(&self.pool)
            .await?;
        let _ = JOB_ROWS.try_with(|rows| rows.lock().unwrap().push(id.clone()));
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_test_run(
        &self,
        id: &str,
        status: &str,
        outcome: Option<&Outcome>,
        comparison: Option<&Comparison>,
        tail: &str,
    ) -> Result<()> {
        let tests = outcome.map(|o| {
            // Test của HEAD bị bỏ qua thay cho test đang qua ở baseline ghi mã thô của test baseline đó (phân biệt "bị bỏ qua" với "biến mất").
            let mut tests = o.tests.clone();
            for (head_id, base_id) in comparison.map(|c| c.skipped.as_slice()).unwrap_or_default() {
                if let Some(e) = tests.get_mut(head_id) {
                    e.skipped_base = Some(base_id.clone());
                }
            }
            serde_json::to_string(&tests).unwrap_or_else(|_| "{}".into())
        });
        sqlx::query(
            "UPDATE test_runs SET status = ?, exit_code = ?, report_format = ?, tests_json = ?, new_failures_json = ?, missing_json = ?, \
             block_reason = ?, output_tail = ?, finished_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(status)
        .bind(outcome.and_then(|o| o.exit_code))
        .bind(outcome.map(|o| o.format.as_str()))
        .bind(tests)
        .bind(comparison.map(|c| json_ids(&c.new_failures)))
        .bind(comparison.map(|c| json_ids(&c.missing)))
        .bind(comparison.and_then(|c| c.reason).map(BlockReason::as_str))
        .bind(tail)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lần chạy test gần nhất của việc ở dạng `head`, ưu tiên lần áp dụng đúng `head` và lần không bị huỷ. Chỉ tính dòng ghi theo cách đặt
    /// mã hiện tại (`TEST_ID_SCHEME`): dòng cũ không bao giờ được dùng để qua cổng, nên cổng và merge buộc phải có lần chạy HEAD mới.
    ///
    /// Dòng cũ chỉ còn để HIỂN THỊ: (1) việc còn mở mà chỉ có dòng cũ cho đúng HEAD thì trả về dòng đó với `stale_scheme = true` và
    /// `current = false` (`rerunning` cho biết có lần chạy lại đang chạy/đã đặt lịch không); (2) `head = None` (việc đã merge/huỷ, không còn cổng) mà không có
    /// dòng mới nào thì trả dòng cũ gần nhất làm lịch sử.
    pub(crate) async fn latest_test_run(&self, workspace_id: &str, head: Option<&str>) -> Result<Option<TestRunView>> {
        let row: Option<TestRunRow> = sqlx::query_as(&format!(
            "SELECT {RUN_COLUMNS} FROM test_runs WHERE workspace_id = ?1 AND kind = 'head' AND id_scheme = ?3 \
             ORDER BY (commit_sha = ?2) DESC, (status = 'cancelled') ASC, started_at DESC, rowid DESC LIMIT 1"
        ))
        .bind(workspace_id)
        .bind(head)
        .bind(TEST_ID_SCHEME)
        .fetch_optional(&self.pool)
        .await?;
        if row.as_ref().is_some_and(|r| head == Some(r.commit_sha.as_str())) {
            return Ok(row.map(|r| r.view(head)));
        }
        // Không có dòng theo cách đặt mã hiện tại cho đúng HEAD: xem còn dòng cũ để hiển thị không.
        let older: Option<TestRunRow> = if head.is_some() || row.is_none() {
            sqlx::query_as(&format!(
                "SELECT {RUN_COLUMNS} FROM test_runs WHERE workspace_id = ?1 AND kind = 'head' AND id_scheme <> ?3 \
                 AND status IN ('passed', 'failed') AND (?2 IS NULL OR commit_sha = ?2) \
                 ORDER BY started_at DESC, rowid DESC LIMIT 1"
            ))
            .bind(workspace_id)
            .bind(head)
            .bind(TEST_ID_SCHEME)
            .fetch_optional(&self.pool)
            .await?
        } else {
            None
        };
        if let Some(old) = older {
            let mut view = old.view(head);
            view.current = false;
            view.stale_scheme = head.is_some();
            view.rerunning = view.stale_scheme && self.head_rerun_pending(workspace_id);
            return Ok(Some(view));
        }
        Ok(row.map(|r| r.view(head)))
    }

    /// Các việc cần chạy lại test sau khi đổi cách đặt mã (`TEST_ID_SCHEME`): việc code còn `open`/`ready`, worktree còn, và dòng test HEAD
    /// gần nhất của đúng HEAD hiện tại chỉ có theo cách đặt mã cũ (không có dòng theo cách hiện tại cho HEAD đó). Việc đã merge/huỷ không tính.
    async fn workspaces_with_stale_head_rows(&self) -> Result<Vec<String>> {
        // Truy vấn riêng, không dùng `list_workspaces` (giới hạn 100 việc mới nhất): việc mở lâu cũng phải được quét.
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, path FROM workspaces WHERE status IN ('open', 'ready') AND mode <> 'direct' ORDER BY created_at")
                .fetch_all(&self.pool)
                .await?;
        let mut out = Vec::new();
        for (id, path) in rows.into_iter().filter(|(_, p)| Path::new(p).exists()) {
            let Ok(head) = sw::head_sha(Path::new(&path)).await else { continue };
            let (older, current): (i64, i64) = sqlx::query_as(
                "SELECT COALESCE(SUM(id_scheme <> ?3), 0), COALESCE(SUM(id_scheme = ?3), 0) FROM test_runs \
                 WHERE workspace_id = ?1 AND kind = 'head' AND commit_sha = ?2 AND status IN ('passed', 'failed')",
            )
            .bind(&id)
            .bind(&head)
            .bind(TEST_ID_SCHEME)
            .fetch_one(&self.pool)
            .await?;
            if older > 0 && current == 0 {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Lúc khởi động engine: đặt lịch chạy lại test ở nền cho các việc còn `open`/`ready` chỉ có kết quả theo cách đặt mã cũ cho HEAD
    /// (xem `workspaces_with_stale_head_rows`). Đi qua `spawn_head_trigger` → `start_head_run` nên khoá project, kiểm điều kiện và
    /// loại trùng việc nền vẫn áp dụng. Không chờ. Trả về số việc đã đặt lịch.
    async fn rerun_stale_head_tests(self: &Arc<Self>) -> usize {
        let ids = match self.workspaces_with_stale_head_rows().await {
            Ok(ids) => ids,
            Err(e) => {
                tracing::warn!("không xác định được việc cần chạy lại test sau khi đổi cách đặt mã: {e:#}");
                return 0;
            }
        };
        for id in &ids {
            self.spawn_trigger(id, true);
        }
        ids.len()
    }

    /// Chỉ nơi sống lâu gọi (xem `Engine::resume_stale_head_tests`, KHÔNG gọi từ `Engine::open`): quét và đặt lịch chạy lại ở nền, KHÔNG chờ
    /// (khởi động không bị chậm vì git/DB của từng việc). Gọi được từ luồng bất kỳ, kể cả ngoài runtime: spawn qua `self.runtime`.
    /// Bộ đếm `triggers` được giữ suốt lượt quét nên `settle_tests` (test) chờ được cả phần quét.
    pub(crate) fn spawn_stale_head_rerun(self: &Arc<Self>) {
        let guard = TriggerGuard::new(&self.tests, None);
        let engine = self.clone();
        self.runtime.spawn(async move {
            let _guard = guard;
            match engine.rerun_stale_head_tests().await {
                0 => {}
                n => tracing::info!("{n} việc có kết quả test theo cách đặt mã cũ: đã đặt lịch chạy lại ở nền"),
            }
        });
    }

    // ---- chạy một lệnh ----------------------------------------------------------------------------------------------

    /// Chạy `command` trong `root` (gốc một worktree đã chuẩn bị), dọn những gì lần chạy để lại, đọc báo cáo rồi xoá file báo cáo.
    /// `disposable`: worktree sẽ bị xoá ngay sau đó (baseline trong worktree tạm) nên không chụp và không dọn gì.
    ///
    /// Dọn không xong thì lần chạy KHÔNG được coi là qua: worktree còn file rác nên kết quả không còn mô tả đúng commit, và cổng sẽ
    /// báo "còn thay đổi chưa commit". Dòng ghi `error` kèm lý do để người dùng thấy nguyên nhân (huỷ thì vẫn là `cancelled`, thêm ghi chú).
    pub(crate) async fn run_command(&self, root: &Path, command: &str, keep_out: &[String], cancel: &watch::Receiver<bool>, disposable: bool) -> Ran {
        let run_id = uuid::Uuid::new_v4().to_string();
        let report_dir = Self::report_tmp_dir();
        let _ = std::fs::create_dir_all(&report_dir);
        let mut plan = detect(command, root, &report_dir, &run_id);
        if let Some(reporter) = &plan.reporter {
            if let Err(e) = std::fs::write(reporter, NODE_REPORTER) {
                tracing::warn!("không ghi được reporter node-test: {e:#}");
                plan = TestPlan { dir: root.to_path_buf(), rel_dir: String::new(), exec: command.trim().to_string(), format: PlanFormat::ExitCode, report: None, reporter: None };
            }
        }
        // Ảnh chụp "trước khi chạy" là căn cứ duy nhất để dọn đúng phần lần chạy để lại. Không chụp được thì KHÔNG chạy: dọn với ảnh
        // rỗng sẽ coi mọi thay đổi chưa commit của việc là rác của test mà khôi phục hay xoá. Ghi `error` kèm lý do thì an toàn hơn.
        let before = match if disposable { Ok(Vec::new()) } else { sw::dirty_paths(root).await } {
            Ok(before) => before,
            Err(e) => {
                for p in plan.report.iter().chain(plan.reporter.iter()) {
                    let _ = std::fs::remove_file(p);
                }
                return Ran::Error { tail: format!("không chụp được trạng thái worktree trước khi chạy test nên không chạy (tránh dọn nhầm file): {e:#}") };
            }
        };
        let limit = *self.tests.limit.lock().unwrap();
        let shell = sw::run_shell(&plan.dir, &plan.exec, limit, &[("CI", "1")], Some(cancel.clone())).await;
        let restore_problem = if disposable {
            None
        } else {
            match sw::restore_after_run(root, &before, keep_out).await {
                Ok(left) if left.is_empty() => None,
                Ok(left) => Some(format!("chưa dọn được {} file lần chạy test để lại: {}", left.len(), left.join(", "))),
                Err(e) => Some(format!("không dọn được worktree sau khi chạy test: {e:#}")),
            }
        };
        if let Some(problem) = &restore_problem {
            tracing::warn!("{problem}");
        }
        let report_text = plan.report.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        for p in plan.report.iter().chain(plan.reporter.iter()) {
            let _ = std::fs::remove_file(p);
        }
        // Ghi chú nằm CUỐI để không bị cắt khi lấy phần đuôi của đầu ra dài.
        let note = restore_problem.map(|p| format!("
{p}
(kết quả test không được tin vì worktree còn file thừa; dọn tay rồi chạy lại)"));
        let shell = match shell {
            Ok(s) => s,
            Err(e) => {
                return Ran::Error { tail: sw::tail(&format!("{e:#}{}", note.as_deref().unwrap_or("")), OUTPUT_TAIL) };
            }
        };
        let tail = sw::tail(&format!("{}{}", shell.output_tail, note.as_deref().unwrap_or("")), OUTPUT_TAIL);
        if shell.cancelled {
            return Ran::Cancelled { tail };
        }
        if note.is_some() {
            return Ran::Error { tail };
        }
        if shell.timed_out {
            return Ran::Error { tail: format!("test chạy quá {} giây, đã dừng.\n{tail}", limit.as_secs()) };
        }
        // Báo cáo thiếu hoặc hỏng → chế độ mã thoát cho lần chạy này.
        let parsed = report_text.and_then(|text| match parse_report(plan.format, &text, &path_roots(root), &plan.rel_dir) {
            Ok(tests) => Some(tests),
            Err(e) => {
                tracing::warn!("không đọc được báo cáo test: {e:#}");
                None
            }
        });
        let outcome = match parsed {
            Some(tests) => Outcome { exit_code: shell.exit_code, format: plan.format.format(), tests },
            None => Outcome { exit_code: shell.exit_code, format: Format::ExitCode, tests: TestMap::new() },
        };
        Ran::Finished { outcome, tail }
    }

    // ---- baseline -------------------------------------------------------------------------------------------------

    /// Baseline dùng lại được cho `(project, commit, lệnh)`: CHỈ dòng `passed`/`failed` đã ghi theo cách đặt mã test hiện tại
    /// (`TEST_ID_SCHEME`; dòng cũ có mã khác nên không so được, sẽ chạy lại). Dòng `error` vẫn được lưu (để xem lý do) nhưng
    /// không phải kết quả: lần `ensure_baseline` sau chạy lại, vì lỗi thường do môi trường tạm thời chứ không do commit.
    /// Đây là chỗ DUY NHẤT đọc baseline để so sánh (`ensure_baseline` và `baseline_for_new_task_inner` đều đi qua đây).
    async fn cached_baseline(&self, project: &str, commit: &str, command: &str) -> Result<Option<Outcome>> {
        let row: Option<TestRunRow> = sqlx::query_as(&format!(
            "SELECT {RUN_COLUMNS} FROM test_runs WHERE kind = 'baseline' AND project = ? AND commit_sha = ? AND command = ? \
             AND status IN ('passed', 'failed') AND id_scheme = ? ORDER BY started_at DESC, rowid DESC LIMIT 1"
        ))
        .bind(project)
        .bind(commit)
        .bind(command)
        .bind(TEST_ID_SCHEME)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.outcome()))
    }

    /// Có baseline cho `(project, commit, lệnh)` chưa (dùng lại thì không chạy gì).
    async fn ensure_baseline(
        &self,
        project: &ProjectDef,
        commit: &str,
        command: &str,
        place: Where<'_>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Baseline> {
        let lock = self.tests.baselines.lock().unwrap().entry(baseline_key(&project.slug, commit, command)).or_default().clone();
        // Chờ khoá baseline mà vẫn nghe tín hiệu huỷ: việc nền bị huỷ (có lượt sửa, Huỷ việc, Cập nhật...) không được kẹt sau baseline
        // của việc khác đang chạy lâu.
        let mut cancelled = cancel.clone();
        let _guard = tokio::select! {
            guard = lock.lock() => guard,
            _ = async {
                if cancelled.wait_for(|c| *c).await.is_err() {
                    std::future::pending::<()>().await; // bên gửi đã mất: không còn ai huỷ được
                }
            } => return Ok(Baseline::Cancelled),
        };
        if let Some(found) = self.cached_baseline(&project.slug, commit, command).await? {
            return Ok(Baseline::Usable(found));
        }
        if *cancel.borrow() {
            return Ok(Baseline::Cancelled);
        }
        let keep_out = project.copy_files.clone();
        match place {
            Where::Task(ws) => {
                let id = self.insert_test_run(&project.slug, Some(&ws.id), commit, command, "baseline").await?;
                self.emit_workspace(&ws.id).await;
                let ran = self.run_command(Path::new(&ws.path), command, &keep_out, cancel, false).await;
                self.conclude_baseline(&id, ran).await
            }
            Where::Temp => {
                let id = self.insert_test_run(&project.slug, None, commit, command, "baseline").await?;
                let temp = self.cfg.work_dir.join(".tb").join(&id[..8]);
                let ran = self.run_baseline_in_temp(project, commit, command, &temp, &keep_out, cancel).await;
                self.conclude_baseline(&id, ran).await
            }
        }
    }

    /// Dựng worktree tạm ở `commit`, chuẩn bị (copy_files + setup), chạy test, rồi LUÔN xoá worktree tạm.
    async fn run_baseline_in_temp(
        &self,
        project: &ProjectDef,
        commit: &str,
        command: &str,
        temp: &Path,
        keep_out: &[String],
        cancel: &watch::Receiver<bool>,
    ) -> Ran {
        let repo = match self.repo_for(project, TeamKind::Code).await {
            Ok(r) => r,
            Err(e) => return Ran::Error { tail: format!("{e:#}") },
        };
        let ran = async {
            repo.create_detached(commit, temp).await.map_err(|e| format!("không tạo được worktree tạm cho baseline: {e:#}"))?;
            if !project.copy_files.is_empty() {
                sw::copy_local_files(&repo.root, temp, &project.copy_files).await.map_err(|e| format!("không chép được file cục bộ: {e:#}"))?;
            }
            if let Some(setup) = &project.setup_command {
                let out = sw::run_shell(temp, setup, SETUP_TIMEOUT, &[], Some(cancel.clone())).await.map_err(|e| format!("{e:#}"))?;
                if out.cancelled {
                    return Ok(Ran::Cancelled { tail: out.output_tail });
                }
                if !out.ok {
                    return Err(format!("setup `{setup}` lỗi nên không chạy được baseline:\n{}", sw::tail(&out.output_tail, OUTPUT_TAIL)));
                }
            }
            Ok(self.run_command(temp, command, keep_out, cancel, true).await)
        }
        .await;
        if let Err(e) = repo.remove_task(temp, "", false).await {
            tracing::warn!("chưa gỡ được worktree tạm của baseline {}: {e:#}", temp.display());
        }
        match ran {
            Ok(r) => r,
            Err(tail) => Ran::Error { tail },
        }
    }

    /// Ghi kết luận của baseline: qua/hỏng theo mã thoát; lỗi và huỷ ghi đúng như vậy.
    async fn conclude_baseline(&self, id: &str, ran: Ran) -> Result<Baseline> {
        match ran {
            Ran::Finished { outcome, tail } => {
                let status = if outcome.exit_code == Some(0) { "passed" } else { "failed" };
                self.finish_test_run(id, status, Some(&outcome), None, &tail).await?;
                Ok(Baseline::Usable(outcome))
            }
            Ran::Error { tail } => {
                self.finish_test_run(id, "error", None, None, &tail).await?;
                Ok(Baseline::Unusable)
            }
            Ran::Cancelled { tail } => {
                self.finish_test_run(id, "cancelled", None, None, &tail).await?;
                Ok(Baseline::Cancelled)
            }
        }
    }

    /// Lúc duyệt một việc (HEAD còn đúng commit gốc): đảm bảo có baseline cho `(project, base_commit, lệnh)`, chạy ngay trong worktree
    /// của việc nếu chưa có. Baseline lỗi KHÔNG làm hỏng việc duyệt (so sánh sẽ rơi về "HEAD phải thoát 0"); setup lỗi thì bỏ qua: môi
    /// trường hỏng sẽ cho baseline sai và làm mọi test thành "đã hỏng từ trước".
    ///
    /// Người gọi PHẢI đang giữ `PreparingGuard` của việc (xem `mark_preparing`) và KHÔNG giữ khoá project: dấu chuẩn bị chặn mọi thao tác
    /// khác đụng worktree suốt lần chạy baseline, nên khoá chỉ lấy ở đây cho bước kiểm và đăng ký, rồi nhả TRƯỚC khi chờ baseline xong:
    /// Merge/Huỷ/Cập nhật của việc khác trong project không phải chờ cả lần chạy test.
    pub(crate) async fn baseline_for_new_task(self: &Arc<Self>, ws: &WorkspaceRow, setup_ok: bool) {
        if !setup_ok {
            tracing::info!(workspace = %ws.name, "bỏ qua baseline lúc duyệt vì chuẩn bị worktree chưa xong");
            return;
        }
        if let Err(e) = self.baseline_for_new_task_inner(ws).await {
            tracing::warn!(workspace = %ws.name, "không chạy được baseline: {e:#}");
        }
    }

    async fn baseline_for_new_task_inner(self: &Arc<Self>, ws: &WorkspaceRow) -> Result<()> {
        ensure_not_legacy_direct(ws)?;
        let own = self.project_lock(&ws.team).await;
        // Đọc lại SAU khi có khoá: việc có thể đã bị huỷ hay merge trong lúc chờ.
        let Some(ws) = self.workspace(&ws.id).await? else { return Ok(()) };
        if (ws.status != "open" && ws.status != "ready") || !Path::new(&ws.path).exists() {
            return Ok(());
        }
        let (project, template) = self.workspace_context(&ws).await?;
        let Some(command) = test_command_of(&project, template.kind) else { return Ok(()) };
        if self.cached_baseline(&project.slug, &ws.base_commit, &command).await?.is_some() {
            return Ok(());
        }
        let head = sw::head_sha(Path::new(&ws.path)).await?;
        // Việc mới chưa có commit nào: chạy tại chỗ. Khác đi (HEAD đã rời commit gốc) thì để lần chạy HEAD dựng worktree tạm.
        if head != ws.base_commit || self.has_running_modifier(&ws.id).await? {
            return Ok(());
        }
        let engine = self.clone();
        let (ws_id, base_commit) = (ws.id.clone(), ws.base_commit.clone());
        let wait = self
            .start_job(&ws_id, &base_commit, "baseline", false, move |cancel| async move {
                if let Err(e) = engine.ensure_baseline(&project, &ws.base_commit, &command, Where::Task(&ws), &cancel).await {
                    tracing::warn!(workspace = %ws.name, "baseline lỗi: {e:#}");
                }
            })
            .await;
        drop(own);
        wait.finished().await;
        Ok(())
    }

    /// Đang có lượt của agent có quyền sửa chạy trong việc.
    async fn has_running_modifier(&self, workspace_id: &str) -> Result<bool> {
        let defs = self.agents()?;
        let running: Vec<String> = sqlx::query_scalar("SELECT agent FROM runs WHERE workspace_id = ? AND status = 'running'")
            .bind(workspace_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(running.iter().any(|a| defs.iter().any(|d| &d.name == a && d.can_modify())))
    }

    // ---- việc nền và huỷ ---------------------------------------------------------------------------------------------

    /// Đăng ký rồi chạy `body` như việc nền duy nhất của workspace. Có việc cũ thì huỷ và chờ nó dừng hẳn trước; riêng khi
    /// `reuse` và việc cũ cùng loại, cùng commit thì dùng lại nó (không chạy `body`).
    ///
    /// Người gọi PHẢI giữ khoá của project (xem `lock_and_quiesce`) từ lúc kiểm điều kiện chạy tới khi hàm này trả về, để không thao tác
    /// nào đụng worktree chen vào giữa lúc kiểm và lúc đăng ký. Hàm KHÔNG giữ khoá chung nào khi chờ việc cũ dừng: kiểm và đăng ký
    /// diễn ra trong cùng một lần giữ `jobs` (mutex đồng bộ, không `.await`), lặp lại nếu lúc ta chờ lại có việc khác đăng ký.
    pub(crate) async fn start_job<F, Fut>(self: &Arc<Self>, ws_id: &str, commit: &str, kind: &'static str, reuse: bool, body: F) -> JobWait
    where
        F: FnOnce(watch::Receiver<bool>) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut body = Some(body);
        loop {
            let old = {
                let mut jobs = self.tests.jobs.lock().unwrap();
                // Việc nền đã chết mà chưa kịp gỡ (kênh `done` đã đóng) coi như đã xong: không chờ nó, không lặp mãi.
                match jobs.get(ws_id).filter(|j| !is_done(&j.done)) {
                    Some(j) if reuse && j.kind == kind && j.commit == commit => return JobWait(j.done.clone()),
                    Some(j) => Some((j.cancel.clone(), j.done.clone())),
                    None => {
                        let (cancel_tx, cancel_rx) = watch::channel(false);
                        let (done_tx, done_rx) = watch::channel(false);
                        let job_id = {
                            let mut n = self.tests.next_job.lock().unwrap();
                            *n += 1;
                            *n
                        };
                        jobs.insert(
                            ws_id.to_string(),
                            TestJob { id: job_id, commit: commit.to_string(), kind, cancel: cancel_tx, done: done_rx.clone() },
                        );
                        let body = body.take().expect("body chỉ chạy một lần");
                        let engine = self.clone();
                        let rows: Arc<Mutex<Vec<String>>> = Arc::default();
                        // `guard` gỡ đăng ký và báo xong khi task này kết thúc BẰNG MỌI CÁCH (cả khi panic hay bị huỷ): nếu không, người chờ
                        // (`lock_and_quiesce`, `start_job`) sẽ treo hoặc quay vòng trong lúc giữ khoá project.
                        let guard = JobGuard { engine: self.clone(), ws_id: ws_id.to_string(), job_id, done: done_tx };
                        tokio::spawn(async move {
                            let _guard = guard;
                            // `body` chạy trong task riêng để panic của nó thành `Err` ở đây thay vì làm mất việc dọn dẹp.
                            if let Err(e) = tokio::spawn(JOB_ROWS.scope(rows.clone(), body(cancel_rx))).await {
                                let note = format!("việc chạy test dừng đột ngột (lỗi nội bộ): {e}");
                                tracing::error!("{note}");
                                let ids: Vec<String> = rows.lock().unwrap().clone();
                                engine.fail_abandoned_runs(&ids, &note).await;
                                engine.emit_workspace(&_guard.ws_id).await;
                            }
                        });
                        return JobWait(done_rx);
                    }
                }
            };
            if let Some((cancel, done)) = old {
                let _ = cancel.send(true);
                JobWait(done).finished().await;
            }
        }
    }

    /// Dòng `test_runs` của một việc nền chết bất thường: còn `running` thì thành `error` kèm ghi chú (không để mãi `running`, vì
    /// cổng sẽ báo "test đang chạy" mãi mãi).
    async fn fail_abandoned_runs(&self, ids: &[String], note: &str) {
        for id in ids {
            let res = sqlx::query(
                "UPDATE test_runs SET status = 'error', output_tail = ?, finished_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')                  WHERE id = ? AND status = 'running'",
            )
            .bind(note)
            .bind(id)
            .execute(&self.pool)
            .await;
            if let Err(e) = res {
                tracing::warn!(test_run = %id, "không ghi được lỗi cho lần chạy test dở: {e:#}");
            }
        }
    }

    /// Cách DUY NHẤT để một thao tác của engine được đụng worktree của việc (cập nhật, huỷ cập nhật, chuẩn bị lại, merge, huỷ, dọn,
    /// bắt đầu lượt có quyền sửa): lấy khoá của project, từ chối nếu việc đang được chuẩn bị (xem `mark_preparing`), rồi huỷ và chờ
    /// dừng hẳn việc nền chạy test của việc. Giữ guard trả về suốt thao tác. `start_head_run` và baseline trong worktree kiểm điều kiện
    /// rồi đăng ký việc nền dưới CÙNG khoá này, nên trong lúc guard còn sống không lần chạy test nào bắt đầu được. Chạy test trong
    /// worktree mà thao tác đang đổi thì `restore_after_run` sẽ khôi phục "theo HEAD" cả những file thao tác vừa gộp hay gỡ xung đột,
    /// nên thứ tự "khoá, huỷ, rồi mới đụng" là bắt buộc.
    ///
    /// Thao tác huỷ test mà rồi không đổi gì (lỗi, hay không có gì để làm) phải chạy lại test cho HEAD: `spawn_head_trigger`.
    pub(crate) async fn lock_and_quiesce(&self, team: &str, workspace_id: &str) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let guard = self.project_lock(team).await;
        self.ensure_not_preparing(workspace_id).await?;
        self.cancel_tests(workspace_id).await;
        Ok(guard)
    }

    /// Việc đang được chuẩn bị (chép file, setup, baseline) thì từ chối. Gọi dưới khoá project: dấu `preparing` chỉ được đặt và gỡ ở
    /// các đoạn đã có khoá hoặc do chính bên chuẩn bị giữ, nên không có khe hở giữa lúc kiểm và lúc làm.
    pub(crate) async fn ensure_not_preparing(&self, workspace_id: &str) -> Result<()> {
        if !self.tests.preparing.lock().unwrap().contains(workspace_id) {
            return Ok(());
        }
        let name = self.workspace(workspace_id).await.ok().flatten().map(|w| w.name).unwrap_or_else(|| workspace_id.to_string());
        anyhow::bail!("việc '{name}' đang được chuẩn bị (chép file, chạy setup, chạy test gốc); chờ xong rồi thử lại")
    }

    /// Đánh dấu việc đang được chuẩn bị. PHẢI gọi khi đang giữ khoá project và SAU `lock_and_quiesce` (hoặc ngay khi việc vừa được tạo,
    /// chưa ai biết tới), để từ lúc đó tới khi guard bị bỏ không thao tác nào khác đụng được worktree: mọi đường đó
    /// (`lock_and_quiesce`, `open_for_run`, `start_head_run`, baseline) đều kiểm dấu này dưới khoá. Nhờ vậy người gọi nhả khoá project
    /// trong lúc chuẩn bị lâu (setup, baseline có thể mất nhiều phút) mà bất biến "không ai đụng worktree đang chuẩn bị" vẫn giữ.
    pub(crate) fn mark_preparing(&self, workspace_id: &str) -> PreparingGuard {
        self.tests.preparing.lock().unwrap().insert(workspace_id.to_string());
        PreparingGuard { set: self.tests.preparing.clone(), id: workspace_id.to_string() }
    }

    pub(crate) fn is_preparing(&self, workspace_id: &str) -> bool {
        self.tests.preparing.lock().unwrap().contains(workspace_id)
    }

    /// Huỷ việc nền chạy test của workspace (nếu có) và chờ nó dừng hẳn: cây tiến trình đã tắt, worktree đã dọn, dòng `test_runs` đã
    /// ghi `cancelled`. Không có việc nền thì không làm gì. Người gọi PHẢI giữ khoá project (không thì việc mới có thể đăng ký ngay sau
    /// đó): `lock_and_quiesce` hoặc bước kiểm-rồi-chuẩn bị của duyệt kế hoạch.
    pub(crate) async fn cancel_tests(&self, workspace_id: &str) {
        let job = {
            let jobs = self.tests.jobs.lock().unwrap();
            jobs.get(workspace_id).map(|j| (j.cancel.clone(), j.done.clone()))
        };
        if let Some((cancel, done)) = job {
            let _ = cancel.send(true);
            // `finished` coi kênh đã đóng (việc nền chết) là xong, nên không treo; `start_job`/`JobGuard` đã gỡ sổ.
            JobWait(done).finished().await;
        }
    }

    /// Đăng ký chạy test cho HEAD của việc ở nền, KHÔNG chờ: dùng khi một thao tác đã tắt test đang chạy mà rồi không đổi gì (lỗi,
    /// hay không có gì để làm) và sau khi lượt chạy xong. `start_head_run` tự kiểm điều kiện (việc còn mở, không có lượt sửa, không xung
    /// đột, đã commit hết, chưa có kết quả cho HEAD) nên gọi thừa không hại. Cổng xác nhận kết quả theo commit nên trong lúc chưa đăng ký
    /// xong cổng chỉ thấy "chưa có kết quả test", không bao giờ thấy kết quả cũ của commit khác.
    pub(crate) fn spawn_head_trigger(self: &Arc<Self>, workspace_id: &str) {
        self.spawn_trigger(workspace_id, false);
    }

    /// `spawn_head_trigger`; `notify_if_idle`: lượt đăng ký xong mà KHÔNG bắt đầu chạy thì phát sự kiện việc (sau khi gỡ bộ đếm), để giao
    /// diện đang hiện "đang chạy lại" (lượt quét lúc khởi động) đọc lại và đổi sang "cần chạy lại". Bắt đầu chạy thì việc nền tự phát sự kiện.
    fn spawn_trigger(self: &Arc<Self>, workspace_id: &str, notify_if_idle: bool) {
        let guard = TriggerGuard::new(&self.tests, Some(workspace_id));
        let (engine, ws_id) = (self.clone(), workspace_id.to_string());
        self.runtime.spawn(async move {
            let started = {
                let _guard = guard;
                engine.trigger_head_run(&ws_id).await
            };
            if notify_if_idle && !started {
                engine.emit_workspace(&ws_id).await;
            }
        });
    }

    // ---- chạy HEAD ------------------------------------------------------------------------------------------------

    /// Bắt đầu (nền) lần chạy test cho HEAD hiện tại của việc, trừ khi đã có kết quả đã xong cho đúng HEAD, hoặc việc chưa sẵn sàng.
    /// Giữ khoá của project trong lúc kiểm và đăng ký, để lượt sửa mới không chen vào giữa (xem `open_for_run`).
    pub(crate) async fn start_head_run(self: &Arc<Self>, workspace_id: &str) -> Result<HeadStart> {
        let ws = self.workspace(workspace_id).await?.context("không có việc này")?;
        ensure_not_legacy_direct(&ws)?;
        if (ws.status != "open" && ws.status != "ready") || !Path::new(&ws.path).exists() {
            return Ok(HeadStart::NotApplicable);
        }
        let (project, template) = self.workspace_context(&ws).await?;
        let Some(command) = test_command_of(&project, template.kind) else { return Ok(HeadStart::NotApplicable) };
        let worktree = Path::new(&ws.path);

        let _lock = self.project_lock(&ws.team).await;
        // Đọc lại SAU khi có khoá: trạng thái việc có thể đã đổi trong lúc chờ.
        let ws = self.workspace(workspace_id).await?.context("việc không còn")?;
        if ws.status != "open" && ws.status != "ready" {
            return Ok(HeadStart::NotApplicable);
        }
        // Đang chuẩn bị (chép file, setup, baseline): worktree chưa sẵn sàng và bên chuẩn bị đang giữ nó. Duyệt xong lượt lead/lượt sửa
        // đầu tiên sẽ tự chạy test.
        if self.is_preparing(&ws.id) {
            return Ok(HeadStart::NotApplicable);
        }
        if self.has_running_modifier(&ws.id).await? {
            return Ok(HeadStart::NotApplicable); // lượt sửa kết thúc sẽ tự chạy lại
        }
        if ws.conflict_files.is_some() || sw::merge_in_progress(worktree).await.unwrap_or(false) {
            return Ok(HeadStart::NotApplicable);
        }
        let keep_out = project.copy_files.clone();
        if !sw::uncommitted_files(worktree, &keep_out).await?.is_empty() {
            return Ok(HeadStart::NotApplicable);
        }
        let head = sw::head_sha(worktree).await?;
        let done: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM test_runs WHERE workspace_id = ? AND kind = 'head' AND commit_sha = ? AND command = ? \
             AND status IN ('passed', 'failed') AND id_scheme = ?",
        )
        .bind(&ws.id)
        .bind(&head)
        .bind(&command)
        .bind(TEST_ID_SCHEME)
        .fetch_one(&self.pool)
        .await?;
        if done > 0 {
            return Ok(HeadStart::Finished);
        }
        let engine = self.clone();
        let (ws_id, base_commit, commit) = (ws.id.clone(), ws.base_commit.clone(), head.clone());
        let wait = self
            .start_job(&ws.id, &head, "head", true, move |cancel| async move {
                if let Err(e) = engine.head_job(project, ws_id.clone(), base_commit, commit, command, keep_out, cancel).await {
                    tracing::warn!(workspace = %ws_id, "chạy test của việc lỗi: {e:#}");
                }
                engine.emit_workspace(&ws_id).await;
            })
            .await;
        Ok(HeadStart::Running(wait))
    }

    #[allow(clippy::too_many_arguments)]
    async fn head_job(
        &self,
        project: ProjectDef,
        ws_id: String,
        base_commit: String,
        commit: String,
        command: String,
        keep_out: Vec<String>,
        cancel: watch::Receiver<bool>,
    ) -> Result<()> {
        let Some(ws) = self.workspace(&ws_id).await? else { return Ok(()) };
        let id = self.insert_test_run(&project.slug, Some(&ws_id), &commit, &command, "head").await?;
        self.emit_workspace(&ws_id).await;
        let baseline = match self.ensure_baseline(&project, &base_commit, &command, Where::Temp, &cancel).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(workspace = %ws.name, "không có baseline, so với 'phải thoát 0': {e:#}");
                Baseline::Unusable
            }
        };
        if matches!(baseline, Baseline::Cancelled) {
            return self.finish_test_run(&id, "cancelled", None, None, "").await;
        }
        match self.run_command(Path::new(&ws.path), &command, &keep_out, &cancel, false).await {
            Ran::Finished { outcome, tail } => {
                let base = match &baseline {
                    Baseline::Usable(o) => Some(o),
                    _ => None,
                };
                let comparison = compare(base, &outcome);
                let status = if comparison.blocking { "failed" } else { "passed" };
                self.finish_test_run(&id, status, Some(&outcome), Some(&comparison), &tail).await
            }
            Ran::Cancelled { tail } => self.finish_test_run(&id, "cancelled", None, None, &tail).await,
            Ran::Error { tail } => self.finish_test_run(&id, "error", None, None, &tail).await,
        }
    }

    /// `request_merge`: đảm bảo có lần chạy test cho HEAD, chờ (tối đa `MAX_WAIT`) nếu đang chạy.
    pub(crate) async fn ensure_head_run(self: &Arc<Self>, workspace_id: &str) -> Result<HeadWait> {
        match self.start_head_run(workspace_id).await? {
            HeadStart::NotApplicable => Ok(HeadWait::NotApplicable),
            HeadStart::Finished => Ok(HeadWait::Ready),
            HeadStart::Running(wait) => {
                let limit = *self.tests.wait.lock().unwrap();
                Ok(match tokio::time::timeout(limit, wait.finished()).await {
                    Ok(()) => HeadWait::Ready,
                    Err(_) => HeadWait::StillRunning,
                })
            }
        }
    }

    /// Chạy nền sau khi một lượt có quyền sửa kết thúc (hoặc sau khi cập nhật từ nhánh gốc): lỗi chỉ được ghi log.
    /// Trả về `true` khi một lần chạy đã được đăng ký và đang chạy.
    pub(crate) async fn trigger_head_run(self: &Arc<Self>, workspace_id: &str) -> bool {
        match self.start_head_run(workspace_id).await {
            Ok(HeadStart::Running(_)) => true,
            Ok(_) => false,
            Err(e) => {
                tracing::warn!(workspace = %workspace_id, "không bắt đầu được test của việc: {e:#}");
                false
            }
        }
    }
}

/// Phần tóm tắt các mã test (tối đa `MAX_LISTED`) cho thông báo.
pub(crate) fn list_ids(label: &str, ids: &[String]) -> Option<String> {
    if ids.is_empty() {
        return None;
    }
    let mut s = format!("{label} ({}):", ids.len());
    for id in ids.iter().take(MAX_LISTED) {
        s.push_str(&format!("\n  - {id}"));
    }
    if ids.len() > MAX_LISTED {
        s.push_str(&format!("\n  … và {} mã nữa", ids.len() - MAX_LISTED));
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("studio-testrun-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn package(dir: &Path, scripts: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("package.json"), format!("{{ \"scripts\": {scripts} }}")).unwrap();
    }

    #[test]
    fn detect_npm_test_with_jest() {
        let wt = tmp("npm-jest");
        package(&wt, r#"{ "test": "jest --runInBand" }"#);
        let rd = PathBuf::from("R");
        let plan = detect("npm test", &wt, &rd, "id1");
        assert_eq!(plan.exec, format!("npm test -- --json --outputFile={}", rd.join("id1.json").display()));
        assert_eq!(plan.format, PlanFormat::JestJson);
        assert_eq!(plan.report, Some(rd.join("id1.json")));
        assert_eq!(plan.dir, wt);
        // `npm t`, `npm run <script>` và `npm run-script <script>` cùng đọc scripts.
        package(&wt, r#"{ "test": "jest", "ci": "vitest run" }"#);
        assert!(detect("npm t", &wt, &rd, "x").exec.starts_with("npm t -- --json"));
        let ci = detect("npm run ci", &wt, &rd, "x");
        assert!(ci.exec.starts_with("npm run ci -- --reporter=json --outputFile="), "{}", ci.exec);
        assert_eq!(ci.format, PlanFormat::JestJson);
        assert!(detect("npm run-script ci", &wt, &rd, "x").exec.starts_with("npm run-script ci -- --reporter=json"));
        // Đối số người dùng sau `--` được giữ, reporter nối sau.
        let args = detect("npm test -- --silent", &wt, &rd, "x");
        assert!(args.exec.starts_with("npm test -- --silent --json --outputFile="), "{}", args.exec);
    }

    #[test]
    fn detect_chained_or_unknown_script_is_exit_code_mode() {
        let wt = tmp("chained");
        let rd = PathBuf::from("R");
        package(&wt, r#"{ "test": "tsc && vitest run", "alt": "jest | tee out", "lint": "eslint .", "semi": "jest; echo", "amp": "jest & x" }"#);
        for cmd in ["npm test", "npm run alt", "npm run lint", "npm run semi", "npm run amp"] {
            let plan = detect(cmd, &wt, &rd, "x");
            assert_eq!(plan.format, PlanFormat::ExitCode, "{cmd}");
            assert_eq!(plan.exec, cmd);
            assert_eq!(plan.report, None);
        }
        // Script không có, package.json không đọc được, lệnh lạ, nhiều đoạn chạy → mã thoát.
        assert_eq!(detect("npm run khong-co", &wt, &rd, "x").format, PlanFormat::ExitCode);
        assert_eq!(detect("pytest -q", &wt, &rd, "x").format, PlanFormat::ExitCode);
        assert_eq!(detect("npm test && npm run lint", &wt, &rd, "x").format, PlanFormat::ExitCode);
        std::fs::write(wt.join("package.json"), "{ không phải json").unwrap();
        assert_eq!(detect("npm test", &wt, &rd, "x").format, PlanFormat::ExitCode);
        assert_eq!(detect("npm test", &tmp("no-package"), &rd, "x").format, PlanFormat::ExitCode);
    }

    #[test]
    fn detect_cd_prefix_sets_directory_and_stays_inside() {
        let wt = tmp("cd");
        let rd = PathBuf::from("R");
        let plan = detect("cd backend && npx vitest run", &wt, &rd, "id2");
        assert_eq!(plan.dir, wt.join("backend"));
        assert_eq!(plan.rel_dir, "backend");
        assert_eq!(plan.exec, format!("npx vitest run --reporter=json --outputFile={}", rd.join("id2.json").display()));
        assert_eq!(plan.format, PlanFormat::JestJson);
        // Nhiều `cd`, `cd /d` của cmd, ngoặc kép.
        let nested = detect("cd \"a\" && cd /d b/c && jest", &wt, &rd, "x");
        assert_eq!((nested.rel_dir.as_str(), nested.dir), ("a/b/c", wt.join("a").join("b").join("c")));
        // `..` quay lại trong worktree thì được; thoát ra ngoài hoặc đường dẫn tuyệt đối/biến thì mã thoát.
        assert_eq!(detect("cd a && cd .. && jest", &wt, &rd, "x").rel_dir, "");
        for bad in ["cd .. && jest", "cd a/../.. && jest", "cd /tmp && jest", "cd C:/x && jest", "cd $HOME && jest", "cd ~ && jest", "cd a b && jest"] {
            let plan = detect(bad, &wt, &rd, "x");
            assert_eq!(plan.format, PlanFormat::ExitCode, "{bad}");
            assert_eq!(plan.dir, wt, "{bad}");
        }
    }

    #[test]
    fn detect_node_test_inserts_reporters_right_after_test_flag() {
        let wt = tmp("node");
        let rd = PathBuf::from("R");
        package(&wt, r#"{ "test": "node --test test/" }"#);
        let report = rd.join("id3.jsonl");
        let reporter = rd.join("id3.reporter.mjs");
        let expected = format!(
            "node --test --test-reporter=spec --test-reporter-destination=stdout --test-reporter={} --test-reporter-destination={} test/",
            file_url(&reporter),
            report.display()
        );
        let via_npm = detect("npm test", &wt, &rd, "id3");
        assert_eq!(via_npm.exec, expected);
        assert_eq!((via_npm.format, via_npm.report.as_deref(), via_npm.reporter.as_deref()), (PlanFormat::NodeTest, Some(report.as_path()), Some(reporter.as_path())));
        assert!(!via_npm.exec.contains("junit"));
        assert_eq!(detect("node --test test/", &wt, &rd, "id3").exec, expected);
        // Không có tên file: reporter vẫn ngay sau `--test`, không bao giờ nối cuối.
        let bare = detect("node --test", &wt, &rd, "id3");
        assert!(bare.exec.starts_with("node --test --test-reporter=spec") && bare.exec.ends_with(&format!("destination={}", report.display())), "{}", bare.exec);
        // `node` không kèm --test không nhận ra.
        assert_eq!(detect("node a.js", &wt, &rd, "x").format, PlanFormat::ExitCode);
        // Đường dẫn báo cáo có dấu cách được đặt trong ngoặc kép; đường dẫn reporter thành URL đã mã hoá.
        let spaced = detect("node --test", &wt, Path::new("C:/co dau cach"), "q");
        assert!(spaced.exec.contains("destination=\"C:/co dau cach"), "{}", spaced.exec);
        assert!(spaced.exec.contains("--test-reporter=file:///C:/co%20dau%20cach/q.reporter.mjs"), "{}", spaced.exec);
    }

    #[test]
    fn file_url_handles_windows_and_unix_paths() {
        assert_eq!(file_url(Path::new("C:\\Users\\a b\\x.mjs")), "file:///C:/Users/a%20b/x.mjs");
        assert_eq!(file_url(Path::new("/tmp/x.mjs")), "file:///tmp/x.mjs");
    }

    #[test]
    fn detect_direct_jest_and_vitest() {
        let wt = tmp("direct");
        let rd = PathBuf::from("R");
        assert!(detect("jest --ci", &wt, &rd, "x").exec.starts_with("jest --ci --json --outputFile="));
        assert!(detect("npx jest", &wt, &rd, "x").exec.starts_with("npx jest --json --outputFile="));
        assert!(detect("npx --no-install vitest run", &wt, &rd, "x").exec.starts_with("npx --no-install vitest run --reporter=json --outputFile="));
        assert!(detect("vitest", &wt, &rd, "x").exec.starts_with("vitest --reporter=json"));
        assert_eq!(detect("jestx", &wt, &rd, "x").format, PlanFormat::ExitCode);
    }

    fn roots(wt: &str) -> Vec<String> {
        vec![wt.to_string()]
    }

    #[test]
    fn parse_jest_report_with_relative_ids_and_file_failures() {
        let report = r#"{
          "numTotalTests": 4,
          "testResults": [
            { "name": "C:\\work\\wt\\src\\a.test.js", "status": "failed", "assertionResults": [
                { "fullName": "sum adds", "title": "adds", "ancestorTitles": ["sum"], "status": "failed" },
                { "fullName": "sum subtracts", "title": "subtracts", "ancestorTitles": ["sum"], "status": "passed" },
                { "fullName": "sum todo", "title": "todo", "ancestorTitles": ["sum"], "status": "todo" } ] },
            { "name": "C:\\work\\wt\\src\\broken.test.js", "status": "failed", "message": "SyntaxError", "assertionResults": [] },
            { "name": "C:\\work\\wt\\src\\empty.test.js", "status": "passed", "assertionResults": [] },
            { "name": "C:\\work\\wt\\src\\dup.test.js", "status": "passed", "assertionResults": [
                { "title": "same", "ancestorTitles": ["d"], "status": "passed" },
                { "title": "same", "ancestorTitles": ["d"], "status": "failed" },
                { "title": "same", "ancestorTitles": ["d"], "status": "passed" } ] }
          ] }"#;
        let map = parse_jest(report, &roots("C:/work/wt")).unwrap();
        assert_eq!(map["src/a.test.js::sum adds"], TestStatus::Failed);
        assert_eq!(map["src/a.test.js::sum subtracts"], TestStatus::Passed);
        assert_eq!(map["src/a.test.js::sum todo"], TestStatus::Skipped);
        assert_eq!(map["src/broken.test.js::<file failed to run>"], TestStatus::Failed);
        assert!(!map.keys().any(|k| k.contains("empty.test.js")), "file rỗng mà qua thì không có mã test nào");
        // Mã trùng: hậu tố #2, #3 theo thứ tự trong báo cáo; không có fullName thì ghép tiêu đề tổ tiên.
        assert_eq!(map["src/dup.test.js::d > same"], TestStatus::Passed);
        assert_eq!(map["src/dup.test.js::d > same#2"], TestStatus::Failed);
        assert_eq!(map["src/dup.test.js::d > same#3"], TestStatus::Passed);
        // Đường dẫn gốc không khớp (chữ hoa/thường, dấu gạch) vẫn đưa về tương đối trên Windows.
        if cfg!(windows) {
            let m = parse_jest(&report.replace("C:\\\\work\\\\wt", "c:\\\\WORK\\\\wt"), &roots("C:/work/wt")).unwrap();
            assert!(m.contains_key("src/a.test.js::sum adds"));
        }
    }

    #[test]
    fn parse_vitest_report_is_the_same_shape() {
        let report = r#"{ "numTotalTests": 2, "testResults": [
            { "name": "/repo/backend/src/x.test.ts", "status": "passed", "assertionResults": [
              { "ancestorTitles": ["suite"], "fullName": "suite works", "status": "passed", "title": "works" },
              { "ancestorTitles": ["suite"], "fullName": "suite later", "status": "pending", "title": "later" } ] } ] }"#;
        let map = parse_jest(report, &roots("/repo")).unwrap();
        assert_eq!(map["backend/src/x.test.ts::suite works"], TestStatus::Passed);
        assert_eq!(map["backend/src/x.test.ts::suite later"], TestStatus::Skipped);
    }

    #[test]
    fn parse_junit_nested_suites_and_node_output() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<testsuites>
  <testsuite name="math">
    <testcase name="adds"/>
    <testcase name="fails"><failure message="1 == 2">x</failure></testcase>
    <testsuite name="inner"><testcase name="deep"><error message="boom"/></testcase></testsuite>
    <testcase name="later"><skipped/></testcase>
  </testsuite>
  <testcase name="top"/>
  <testcase name="top"/>
</testsuites>"#;
        let map = parse_junit(xml, &[], "").unwrap();
        assert_eq!(map["math > adds"], TestStatus::Passed);
        assert_eq!(map["math > fails"], TestStatus::Failed);
        assert_eq!(map["math > inner > deep"], TestStatus::Failed);
        assert_eq!(map["math > later"], TestStatus::Skipped);
        assert_eq!((map["top"].status, map["top#2"].status), (TestStatus::Passed, TestStatus::Passed));
        // JUnit có file: mã tương đối từ gốc worktree; đường dẫn tương đối tính từ thư mục chạy.
        let with_file = r#"<testsuites><testsuite name="s" file="/wt/pkg/a.js"><testcase name="t"/></testsuite>
            <testsuite name="r"><testcase name="u" file="b.js"/></testsuite></testsuites>"#;
        let m = parse_junit(with_file, &["/wt".to_string()], "pkg").unwrap();
        assert_eq!(m["pkg/a.js::s > t"], TestStatus::Passed);
        assert_eq!(m["pkg/b.js::r > u"], TestStatus::Passed);
    }

    #[test]
    fn parse_node_test_ids_carry_the_file_and_never_depend_on_file_order() {
        let a = r#"{"file":"C:\\wt\\test\\a.test.js","names":["returns 400"],"status":"passed","type":"test"}"#;
        let b = r#"{"file":"C:\\wt\\test\\b.test.js","names":["returns 400"],"status":"failed","type":"test"}"#;
        let nested = r#"{"file":"file:///unused","names":["s","inner"],"status":"skipped","type":"test"}"#;
        let broken = r#"{"file":"C:\\wt\\test\\c.test.js","names":[],"status":"failed","type":"file"}"#;
        let r = roots("C:/wt");
        let one = parse_node_test(&format!("{a}\n{b}\n{nested}\n{broken}\n"), &r, "").unwrap();
        let other = parse_node_test(&format!("{broken}\n\n{b}\n{a}\n"), &r, "").unwrap();
        assert_eq!(one["test/a.test.js::returns 400"], TestStatus::Passed);
        assert_eq!(one["test/b.test.js::returns 400"], TestStatus::Failed);
        assert_eq!(one["test/c.test.js::<file failed to run>"], TestStatus::Failed);
        assert_eq!(one["file:///unused::s > inner"], TestStatus::Skipped);
        for (k, v) in &other {
            assert_eq!(one[k].status, v.status);
        }
        // Mã trùng trong cùng file: hậu tố #2, #3 theo thứ tự trong báo cáo; hai file khác nhau không đánh số.
        let dup = parse_node_test(&format!("{a}\n{a}\n{b}\n{a}\n"), &r, "").unwrap();
        assert_eq!((dup["test/a.test.js::returns 400"].status, dup["test/a.test.js::returns 400#2"].status, dup["test/a.test.js::returns 400#3"].status), (TestStatus::Passed, TestStatus::Passed, TestStatus::Passed));
        assert!(dup.contains_key("test/b.test.js::returns 400") && !dup.contains_key("test/b.test.js::returns 400#2"));
        // Không có file: chỉ có chuỗi tên. Báo cáo rỗng là hợp lệ (không có test nào); dòng hỏng là lỗi.
        assert!(parse_node_test(r#"{"names":["x"],"status":"passed"}"#, &r, "").unwrap().contains_key("x"));
        assert!(parse_node_test("", &r, "").unwrap().is_empty());
        assert!(parse_node_test("{không phải json", &r, "").is_err());
        assert!(parse_node_test(r#"{"names":["x"]}"#, &r, "").is_err());
    }

    /// Chạy reporter thật bằng node trên hai file cùng tên test, một file nạp lỗi, một suite có hook hỏng (bỏ qua khi không có node).
    #[test]
    fn embedded_node_reporter_emits_one_line_per_finished_test() {
        if std::process::Command::new("node").arg("--version").output().is_err() {
            return;
        }
        let dir = tmp("reporter");
        std::fs::create_dir_all(dir.join("test")).unwrap();
        let w = |name: &str, body: &str| std::fs::write(dir.join("test").join(name), body).unwrap();
        w("a.test.js", "const { test, describe } = require('node:test');\ntest('returns 400', () => {});\ndescribe('s', () => { test('in', () => {}); test('in', () => { throw new Error('x'); }); });\n");
        w("b.test.js", "require('node:test')('returns 400', () => { throw new Error('b'); });\n");
        w("c.test.js", "throw new Error('load');\n");
        w("d.test.js", "const { describe, it, before } = require('node:test');\ndescribe('hk', () => { before(() => { throw new Error('h'); }); it('child', () => {}); });\n");
        w("e.test.js", "const { test } = require('node:test');\ntest('sk', { skip: true }, () => {});\n");
        let reporter = dir.join("rep.mjs");
        let report = dir.join("out.jsonl");
        std::fs::write(&reporter, NODE_REPORTER).unwrap();
        let exec = insert_node_reporters("node --test", &reporter, &report);
        let args: Vec<String> = exec.split(' ').skip(1).map(String::from).collect();
        let out = std::process::Command::new("node").args(&args).args(["test/a.test.js", "test/b.test.js", "test/c.test.js", "test/d.test.js", "test/e.test.js"]).current_dir(&dir).output().unwrap();
        assert!(!out.status.success());
        let text = std::fs::read_to_string(&report).unwrap();
        let map = parse_node_test(&text, &path_roots(&dir), "").unwrap();
        let get = |k: &str| map.get(k).map(|e| e.status).unwrap_or_else(|| panic!("thiếu {k}: {map:?}"));
        assert_eq!(get("test/a.test.js::returns 400"), TestStatus::Passed);
        assert_eq!(get("test/b.test.js::returns 400"), TestStatus::Failed);
        assert_eq!(get("test/a.test.js::s > in"), TestStatus::Passed);
        assert_eq!(get("test/a.test.js::s > in#2"), TestStatus::Failed);
        assert_eq!(get("test/c.test.js::<file failed to run>"), TestStatus::Failed);
        assert_eq!(get("test/d.test.js::hk > child"), TestStatus::Failed);
        assert_eq!(get("test/e.test.js::sk"), TestStatus::Skipped);
        assert!(!map.keys().any(|k| k.ends_with("::s")), "suite hỏng vì test con không được ghi riêng: {map:?}");
    }

    #[test]
    fn broken_reports_are_errors() {
        assert!(parse_jest("không phải json", &[]).is_err());
        assert!(parse_jest(r#"{ "x": 1 }"#, &[]).is_err());
        assert!(parse_junit("<testsuites><oops", &[], "").is_err());
    }

    fn outcome(exit: i32, format: Format, tests: &[(&str, TestStatus)]) -> Outcome {
        Outcome { exit_code: Some(exit), format, tests: tests.iter().enumerate().map(|(seq, (k, v))| (k.to_string(), TestEntry { status: *v, norm: k.to_string(), seq, skipped_base: None })).collect() }
    }

    use TestStatus::{Failed as F, Passed as P, Skipped as S};

    #[test]
    fn compare_preexisting_failures_do_not_block() {
        let base = outcome(1, Format::JestJson, &[("a", F), ("b", F), ("c", P)]);
        let head = outcome(1, Format::JestJson, &[("a", F), ("b", F), ("c", P), ("d", P)]);
        assert_eq!(compare(Some(&base), &head), Comparison::default());
    }

    #[test]
    fn compare_new_failure_missing_and_skipped() {
        let base = outcome(0, Format::JestJson, &[("x", P), ("y", P), ("z", S)]);
        let head = outcome(1, Format::JestJson, &[("x", F), ("z", F), ("n", F)]);
        let c = compare(Some(&base), &head);
        assert!(c.blocking);
        assert_eq!(c.new_failures, vec!["n", "x", "z"], "qua, bỏ qua hoặc chưa có ở baseline mà hỏng ở HEAD đều là hỏng mới");
        assert_eq!(c.missing, vec!["y"]);
        // Test hỏng ở baseline mà HEAD không còn: không phải "thiếu" (chỉ test QUA mới tính).
        let base = outcome(1, Format::JestJson, &[("f", F), ("p", P)]);
        let head = outcome(1, Format::JestJson, &[("p", P)]);
        assert_eq!(compare(Some(&base), &head), Comparison::default());
    }

    #[test]
    fn compare_exit_code_rules() {
        // Mã thoát khác 0 không kèm test hỏng nào: chặn nếu baseline sạch, bỏ qua nếu baseline cũng không thoát 0.
        let clean = outcome(0, Format::JestJson, &[("a", P)]);
        let crash = outcome(1, Format::JestJson, &[("a", P)]);
        let c = compare(Some(&clean), &crash);
        assert!(c.blocking && c.new_failures.is_empty() && c.missing.is_empty());
        let dirty_base = outcome(1, Format::JestJson, &[("a", P)]);
        assert!(!compare(Some(&dirty_base), &crash).blocking);
        // Chế độ mã thoát ở một trong hai phía, hoặc không có baseline: HEAD phải thoát 0.
        let exit_only = outcome(0, Format::ExitCode, &[]);
        assert!(!compare(Some(&exit_only), &outcome(0, Format::JestJson, &[("a", F)])).blocking, "HEAD thoát 0 thì qua dù báo cáo có test hỏng");
        assert!(compare(Some(&exit_only), &outcome(1, Format::ExitCode, &[])).blocking);
        assert!(compare(Some(&clean), &outcome(2, Format::ExitCode, &[])).blocking);
        assert!(compare(None, &outcome(1, Format::JestJson, &[])).blocking);
        assert!(!compare(None, &outcome(0, Format::NodeTest, &[("a", F)])).blocking);
        let killed = Outcome { exit_code: None, format: Format::ExitCode, tests: TestMap::new() };
        assert!(compare(None, &killed).blocking);
    }

    #[test]
    fn detect_env_segments_and_inline_assignments_are_kept_verbatim() {
        let wt = tmp("env");
        let rd = PathBuf::from("R");
        package(&wt.join("backend"), r#"{ "test": "jest" }"#);
        package(&wt, r#"{ "test": "jest" }"#);
        let args = format!("--json --outputFile={}", rd.join("e.json").display());

        // Mỗi đoạn gán giữ NGUYÊN VĂN kể cả khoảng trắng hai đầu (đoạn đứng sau `cd &&` giữ dấu cách đứng đầu), nối bằng `&&` trần.
        let p = detect("cd backend && set \"X=a b\" && npm test", &wt, &rd, "e");
        assert_eq!((p.format, p.rel_dir.as_str(), p.dir.clone()), (PlanFormat::JestJson, "backend", wt.join("backend")));
        assert_eq!(p.exec, format!(" set \"X=a b\" && npm test -- {args}"));
        let p = detect("set \"X=a b\" && npm test", &wt, &rd, "e");
        assert_eq!(p.exec, format!("set \"X=a b\" && npm test -- {args}"), "dạng có dấu cách giữ đúng một dấu cách");
        // Không dấu cách quanh `&&`: cmd tính khoảng trắng trước `&&` vào giá trị `set` không ngoặc, nên PHẢI giữ đúng như viết.
        let p = detect("set X=v&&npm test", &wt, &rd, "e");
        assert_eq!((p.format, p.exec.as_str()), (PlanFormat::JestJson, format!("set X=v&&npm test -- {args}").as_str()));
        let p = detect("cd a&&set \"X=1\"&&npx jest", &wt, &rd, "e");
        assert_eq!((p.format, p.rel_dir.as_str()), (PlanFormat::JestJson, "a"));
        assert_eq!(p.exec, format!("set \"X=1\"&&npx jest {args}"));
        let p = detect("cd backend && set X=1&&jest", &wt, &rd, "e");
        assert_eq!(p.exec, format!(" set X=1&&jest {args}"), "đúng từng byte giữa `set` và `&&`");
        assert_eq!(detect("set NODE_ENV=test&&jest", &wt, &rd, "e").exec, format!("set NODE_ENV=test&&jest {args}"));
        assert_eq!(detect("set X=1 &&jest", &wt, &rd, "e").exec, format!("set X=1 &&jest {args}"), "khoảng trắng trước && là một phần giá trị");
        // Thứ tự đoạn `cd` và đoạn gán không quan trọng; mọi đoạn gán giữ đúng thứ tự.
        let p = detect("set A=1 && cd backend && SET \"B=2\" && npx vitest run", &wt, &rd, "e");
        assert_eq!((p.format, p.rel_dir.as_str()), (PlanFormat::JestJson, "backend"));
        assert_eq!(p.exec, format!("set A=1 && SET \"B=2\" && npx vitest run --reporter=json --outputFile={}", rd.join("e.json").display()));
        let p = detect("set X=1 && npx vitest run", &wt, &rd, "e");
        assert!(p.format == PlanFormat::JestJson && p.rel_dir.is_empty() && p.exec.starts_with("set X=1 && npx vitest run --reporter=json"), "{}", p.exec);
        let p = detect("export A=1 B=\"x y\" && npm test", &wt, &rd, "e");
        assert_eq!((p.format, p.exec), (PlanFormat::JestJson, format!("export A=1 B=\"x y\" && npm test -- {args}")));
        // Gán nội tuyến trên đoạn lệnh test.
        let p = detect("DATABASE_URL=x npm test", &wt, &rd, "e");
        assert_eq!((p.format, p.exec), (PlanFormat::JestJson, format!("DATABASE_URL=x npm test -- {args}")));
        let p = detect("cd backend && A=1 B='p q' jest --ci", &wt, &rd, "e");
        assert_eq!((p.format, p.rel_dir.as_str()), (PlanFormat::JestJson, "backend"));
        assert_eq!(p.exec, format!("A=1 B='p q' jest --ci {args}"));

        // Dạng bị từ chối → chế độ mã thoát, chạy nguyên lệnh.
        for bad in [
            "set /a X=1 && npm test",
            "set /p X= && npm test",
            "set X && npm test",
            "set X=1|more && npm test",
            "set \"X=1\" extra && npm test",
            "set \"X=1 && npm test",
            "set X=a\"b && npm test",
            "set X=a^b&&npm test",
            "export A=$(cmd) && npm test",
            "export A=`x` && npm test",
            "export && npm test",
            "foo && npm test",
            "A=$(x) npm test",
            "DATABASE_URL=x",
        ] {
            let p = detect(bad, &wt, &rd, "e");
            assert_eq!((p.format, p.exec.as_str()), (PlanFormat::ExitCode, bad), "{bad}");
        }
    }

    #[test]
    fn normalize_test_name_replaces_only_bounded_volatile_tokens() {
        let n = normalize_test_name;
        assert_eq!(n("delete /businesses/6b17b85d5fe686d5743f45c0/invites/"), "delete /businesses/<id>/invites/");
        assert_eq!(n("user 123e4567-e89b-12d3-a456-426614174000 ok"), "user <id> ok");
        assert_eq!(n("at 2024-05-06T07:08:09.123Z and 2024-05-06 07:08 and 2024-05-06T07:08:09+07:00 /2024-05-06T07:08:09+0700"), "at <time> and <time> and <time> /<time>");
        assert_eq!(n("ts 1715000000123 done"), "ts <n> done");
        // 15 hex, số ngắn, hex không có chữ số, token dính vào chữ: giữ nguyên.
        assert_eq!(n("abcdef012345678 x"), "abcdef012345678 x");
        assert_eq!(n("port 8080 and 123456789"), "port 8080 and 123456789");
        assert_eq!(n("deadbeefdeadbeefdeadbeef"), "deadbeefdeadbeefdeadbeef");
        assert_eq!(n("id6b17b85d5fe686d5743f45c0"), "id6b17b85d5fe686d5743f45c0");
        assert_eq!(n("6b17b85d5fe686d5743f45c0z"), "6b17b85d5fe686d5743f45c0z");
        assert_eq!(n("tiếng Việt 6b17b85d5fe686d5743f45c0 đây"), "tiếng Việt <id> đây");
        assert_eq!(n("x"), "x");
        assert_eq!(n(""), "");
    }

    #[test]
    fn volatile_tokens_are_normalised_in_every_parser_but_never_in_paths() {
        let oid_a = "6b17b85d5fe686d5743f45c0";
        let oid_b = "0123456789abcdef01234567";
        // jest: mã THÔ giữ tên nguyên văn, `norm` là tên đã chuẩn hoá; đường dẫn chứa hex không đổi ở cả hai.
        let jest = |a: &str, b: &str| {
            format!(
                r#"{{ "testResults": [ {{ "name": "/wt/src/{oid_a}/x.test.js", "status": "passed", "assertionResults": [
                  {{ "fullName": "delete /b/{a}/invites", "status": "passed" }}, {{ "fullName": "delete /b/{b}/invites", "status": "failed" }} ] }} ] }}"#
            )
        };
        let one = parse_jest(&jest(oid_a, oid_b), &roots("/wt")).unwrap();
        let norm = format!("src/{oid_a}/x.test.js::delete /b/<id>/invites");
        assert_eq!(one.len(), 2);
        let (ea, eb) = (&one[&format!("src/{oid_a}/x.test.js::delete /b/{oid_a}/invites")], &one[&format!("src/{oid_a}/x.test.js::delete /b/{oid_b}/invites")]);
        assert_eq!((ea.status, ea.norm.as_str(), ea.seq), (TestStatus::Passed, norm.as_str(), 0));
        assert_eq!((eb.status, eb.norm.as_str(), eb.seq), (TestStatus::Failed, norm.as_str(), 1));
        // node-test
        let line = |id: &str| format!(r#"{{"file":"/wt/t/a.test.js","names":["s","get {id}"],"status":"passed","type":"test"}}"#);
        let m = parse_node_test(&format!("{}\n{}\n", line(oid_a), line(oid_b)), &roots("/wt"), "").unwrap();
        assert_eq!(m.keys().map(String::as_str).collect::<Vec<_>>(), [format!("t/a.test.js::s > get {oid_b}"), format!("t/a.test.js::s > get {oid_a}")]);
        assert!(m.values().all(|e| e.norm == "t/a.test.js::s > get <id>"));
        // JUnit
        let xml = format!(r#"<testsuites><testsuite name="s" file="/wt/j.js"><testcase name="g {oid_a}"/><testcase name="g {oid_b}"/></testsuite></testsuites>"#);
        let m = parse_junit(&xml, &roots("/wt"), "").unwrap();
        assert!(m.values().all(|e| e.norm == "j.js::s > g <id>") && m.len() == 2);
        // Trùng hệt (cùng file, cùng tên) vẫn đánh `#n` trên mã thô.
        let dup = parse_node_test(&format!("{}\n{}\n", line(oid_a), line(oid_a)), &roots("/wt"), "").unwrap();
        assert_eq!(dup.keys().map(String::as_str).collect::<Vec<_>>(), [format!("t/a.test.js::s > get {oid_a}"), format!("t/a.test.js::s > get {oid_a}#2")]);
    }

    /// Dựng `TestMap` như bộ đọc: các test của một file theo thứ tự báo cáo.
    fn entries(file: &str, rows: &[(&str, TestStatus)]) -> TestMap {
        collect(rows.iter().map(|(n, s)| (format!("{file}::"), n.to_string(), *s)).collect())
    }

    fn jest_outcome(exit: i32, tests: TestMap) -> Outcome {
        Outcome { exit_code: Some(exit), format: Format::JestJson, tests }
    }

    #[test]
    fn compare_is_not_blocking_when_names_differ_only_by_volatile_tokens() {
        let rows = |a: &str, b: &str, fail: &str| {
            entries("f.js", &[(&format!("get /b/{a}/x"), P), (&format!("get /b/{b}/y"), P), (&format!("legacy {fail}"), F)])
        };
        let base = jest_outcome(1, rows("6b17b85d5fe686d5743f45c0", "6b17b85d5fe686d5743f45c1", "6b17b85d5fe686d5743f45c2"));
        let head = jest_outcome(1, rows("0a17b85d5fe686d5743f45c9", "0a17b85d5fe686d5743f45d9", "0a17b85d5fe686d5743f45c8"));
        assert_eq!(compare(Some(&base), &head), Comparison::default());
        // Test hỏng mới được liệt kê bằng tên THÔ (tên thật, grep được).
        let head = jest_outcome(1, entries("f.js", &[("get /b/0a17b85d5fe686d5743f45c9/x", F), ("get /b/0a17b85d5fe686d5743f45d9/y", P), ("legacy 0a17b85d5fe686d5743f45c8", F)]));
        let c = compare(Some(&base), &head);
        assert!(c.blocking && c.missing.is_empty());
        assert_eq!(c.new_failures, ["f.js::get /b/0a17b85d5fe686d5743f45c9/x"]);
    }

    #[test]
    fn compare_pairs_exact_ids_first_so_stable_literals_never_shift() {
        // `it.each` với số điện thoại VN cố định: cả 10 chữ số đều thành `<n>` khi chuẩn hoá, nhưng khớp theo mã thô nên chèn một dòng ở giữa
        // và một dòng cũ hỏng thì đúng dòng đó là test hỏng mới.
        let base = jest_outcome(0, entries("v.test.js", &[("validates 0901234567", P), ("validates 0912345678", P), ("validates 0923456789", P)]));
        let head = jest_outcome(
            1,
            entries("v.test.js", &[("validates 0901234567", P), ("validates 0900000000", P), ("validates 0912345678", F), ("validates 0923456789", P)]),
        );
        let c = compare(Some(&base), &head);
        assert!(c.blocking && c.missing.is_empty() && c.reason.is_none());
        assert_eq!(c.new_failures, ["v.test.js::validates 0912345678"]);
        // Xoá bớt một dòng đang qua mà không có dòng nào chèn vào: đúng dòng đó là "bị mất".
        let head = jest_outcome(0, entries("v.test.js", &[("validates 0901234567", P), ("validates 0923456789", P)]));
        let c = compare(Some(&base), &head);
        assert!(c.blocking && c.new_failures.is_empty());
        assert_eq!(c.missing, ["v.test.js::validates 0912345678"]);
    }

    #[test]
    fn compare_two_phase_matching_pairs_leftovers_by_normalised_name_in_report_order() {
        let base = jest_outcome(
            1,
            entries("g.test.js", &[("get 6b17b85d5fe686d5743f45c0", P), ("get 6b17b85d5fe686d5743f45c1", F), ("fixed 0911111111", P), ("get 6b17b85d5fe686d5743f45c2", P)]),
        );
        // Mọi ObjectId đổi: ghép theo thứ tự báo cáo trong cùng tên chuẩn hoá (test cố định vẫn khớp thô).
        let same = jest_outcome(
            1,
            entries("g.test.js", &[("get 111111111111111111111111", P), ("get 222222222222222222222222", F), ("fixed 0911111111", P), ("get 333333333333333333333333", P)]),
        );
        assert_eq!(compare(Some(&base), &same), Comparison::default());
        // Cùng thứ tự nhưng test thứ hai (hỏng sẵn) nay qua, test thứ nhất nay hỏng: đúng test thứ nhất của HEAD là hỏng mới.
        let worse = jest_outcome(
            1,
            entries("g.test.js", &[("get 111111111111111111111111", F), ("get 222222222222222222222222", P), ("fixed 0911111111", P), ("get 333333333333333333333333", P)]),
        );
        let c = compare(Some(&base), &worse);
        assert!(c.blocking && c.missing.is_empty());
        assert_eq!(c.new_failures, ["g.test.js::get 111111111111111111111111"]);
        // HEAD thiếu một test ngẫu nhiên đang qua: test cuối của baseline (không có cặp) là "bị mất", nêu bằng tên thô của baseline.
        let fewer = jest_outcome(1, entries("g.test.js", &[("get 111111111111111111111111", P), ("get 222222222222222222222222", F), ("fixed 0911111111", P)]));
        let c = compare(Some(&base), &fewer);
        assert_eq!((c.new_failures.is_empty(), c.missing.as_slice()), (true, ["g.test.js::get 6b17b85d5fe686d5743f45c2".to_string()].as_slice()));
        // Khác file thì không ghép với nhau dù cùng tên chuẩn hoá.
        let other_file = jest_outcome(1, entries("h.test.js", &[("get 111111111111111111111111", F)]));
        let one = jest_outcome(1, entries("g.test.js", &[("get 6b17b85d5fe686d5743f45c0", P)]));
        let c = compare(Some(&one), &other_file);
        assert_eq!((c.new_failures.len(), c.missing.len()), (1, 1));
    }

    #[test]
    fn block_reasons_cover_every_exit_code_only_block() {
        let clean = outcome(0, Format::JestJson, &[("a", P)]);
        let red = outcome(1, Format::JestJson, &[("a", P)]);
        let exit_red = outcome(1, Format::ExitCode, &[]);
        let exit_clean = outcome(0, Format::ExitCode, &[]);
        let reason = |b: Option<&Outcome>, h: &Outcome| compare(b, h).reason;
        // (a) baseline không đọc được từng test và cũng thoát khác 0.
        assert_eq!(reason(Some(&exit_red), &outcome(2, Format::ExitCode, &[])), Some(BlockReason::UnrecognizedBaselineFailing));
        assert_eq!(reason(Some(&exit_red), &red), Some(BlockReason::UnrecognizedBaselineFailing));
        // (b) baseline không đọc được từng test, sạch.
        assert_eq!(reason(Some(&exit_clean), &outcome(2, Format::ExitCode, &[])), Some(BlockReason::UnrecognizedBaselineClean));
        // Baseline đọc được từng test (sạch hay đã hỏng) mà HEAD thì không: chính thay đổi của việc làm mất báo cáo.
        assert_eq!(reason(Some(&clean), &outcome(2, Format::ExitCode, &[])), Some(BlockReason::HeadReportLost));
        assert_eq!(reason(Some(&red), &outcome(2, Format::ExitCode, &[])), Some(BlockReason::HeadReportLost));
        // Không có baseline dùng được.
        assert_eq!(reason(None, &outcome(1, Format::JestJson, &[])), Some(BlockReason::NoBaseline));
        // (c) so được, không test mới hỏng/mất, baseline sạch mà HEAD thoát khác 0.
        assert_eq!(reason(Some(&clean), &red), Some(BlockReason::OutsideTests));
        // Không chặn, hoặc chặn vì test mới hỏng: không có lý do mã thoát.
        assert_eq!(reason(Some(&exit_red), &outcome(0, Format::ExitCode, &[])), None);
        assert_eq!(reason(Some(&red), &red), None);
        let new_fail = compare(Some(&clean), &outcome(1, Format::JestJson, &[("a", F)]));
        assert!(new_fail.blocking && new_fail.reason.is_none() && new_fail.new_failures == ["a"]);

        // Câu chữ.
        let a = block_message(Some("unrecognized_baseline_failing"), Some(2), 0, 0, 0);
        assert!(a.contains("mã thoát 2") && a.contains("`test_command`") && a.contains("jest/vitest/node --test") && a.contains("đang hỏng sẵn"), "{a}");
        assert!(!a.contains("0 test mới hỏng"), "{a}");
        let b = block_message(Some("unrecognized_baseline_clean"), Some(3), 0, 0, 0);
        assert!(b.contains("mã thoát 3") && b.contains("nhánh gốc chạy sạch") && b.contains("làm hỏng lệnh test"), "{b}");
        let l = block_message(Some("head_report_lost"), Some(1), 0, 0, 0);
        assert!(l.contains("mã thoát 1") && l.contains("thay đổi của việc") && l.contains("package.json") && l.contains("Không cần người dùng sửa `test_command`"), "{l}");
        let c = block_message(Some("outside_tests"), Some(1), 0, 0, 0);
        assert!(c.contains("ngoài từng test") && c.contains("typecheck") && c.contains("coverage"), "{c}");
        assert!(block_message(Some("no_baseline"), Some(1), 0, 0, 0).contains("baseline"));
        // Có test mới hỏng/mất: giữ câu cũ. Dòng cũ không lý do mà không có test nào: nói thẳng là chỉ có mã thoát.
        assert_eq!(block_message(None, Some(1), 2, 1, 0), "test HỎNG: 2 test mới hỏng, 1 test đang qua ở nhánh gốc nay biến mất");
        assert!(block_message(None, Some(1), 0, 0, 0).contains("không rõ lý do"));
        assert!(block_message(Some("outside_tests"), None, 0, 0, 0).contains("không có mã thoát"));
        for r in [BlockReason::UnrecognizedBaselineFailing, BlockReason::UnrecognizedBaselineClean, BlockReason::HeadReportLost, BlockReason::NoBaseline, BlockReason::OutsideTests] {
            assert_eq!(BlockReason::parse(r.as_str()), Some(r));
        }
    }

    /// W1: baseline đọc được từng test mà HEAD mất báo cáo thì LUÔN chặn, kể cả khi thoát 0 (ví dụ `jest || true`, `echo ok`).
    #[test]
    fn a_head_that_lost_its_report_always_blocks_even_with_exit_zero() {
        let base = outcome(0, Format::JestJson, &[("a", P)]);
        for base in [&base, &outcome(1, Format::NodeTest, &[("a", P), ("b", F)])] {
            for code in [0, 1, 2] {
                let c = compare(Some(base), &outcome(code, Format::ExitCode, &[]));
                assert!(c.blocking && c.reason == Some(BlockReason::HeadReportLost), "thoát {code}: {c:?}");
                assert!(c.new_failures.is_empty() && c.missing.is_empty());
            }
        }
        // Hai phía đều mã thoát: HEAD thoát 0 vẫn qua (quy tắc cũ), và baseline mã thoát với HEAD đọc được từng test không đổi.
        assert!(!compare(Some(&outcome(0, Format::ExitCode, &[])), &outcome(0, Format::ExitCode, &[])).blocking);
        assert!(!compare(Some(&outcome(0, Format::ExitCode, &[])), &outcome(0, Format::JestJson, &[("a", P)])).blocking);
        // Không có baseline: HEAD thoát 0 vẫn qua.
        assert!(!compare(None, &outcome(0, Format::ExitCode, &[])).blocking);
    }

    #[test]
    fn block_messages_name_the_base_branch_run_and_do_not_claim_an_unrecognised_command_when_head_was_read() {
        let a = block_message(Some("unrecognized_baseline_failing"), Some(2), 0, 0, 0);
        assert!(a.contains("nhánh gốc không đọc được từng test") && a.contains("lần chạy ở nhánh gốc cũng thoát khác 0"), "{a}");
        assert!(!a.contains("engine không so được") && !a.contains("sửa `test_command` của project"), "{a}");
        let b = block_message(Some("unrecognized_baseline_clean"), Some(3), 0, 0, 0);
        assert!(b.contains("lần chạy test ở nhánh gốc không đọc được từng test"), "{b}");
        let l = block_message(Some("head_report_lost"), Some(0), 0, 0, 0);
        assert!(l.contains("mã thoát 0") && l.contains("không chứng minh được gì"), "{l}");
    }

    /// "Sắp chạy lại" tính theo từng việc: lượt đăng ký của việc khác và lượt quét lúc khởi động không làm việc này báo "đang chạy lại".
    #[test]
    fn pending_triggers_are_counted_per_workspace() {
        let state = TestState::default();
        let scan = TriggerGuard::new(&state, None);
        assert!(!state.trigger_pending("a") && !state.trigger_pending("b"));
        let a1 = TriggerGuard::new(&state, Some("a"));
        let a2 = TriggerGuard::new(&state, Some("a"));
        assert!(state.trigger_pending("a") && !state.trigger_pending("b"));
        assert_eq!(state.triggers.load(Ordering::SeqCst), 3);
        drop(a1);
        assert!(state.trigger_pending("a"), "còn một lượt của a");
        drop(a2);
        assert!(!state.trigger_pending("a") && state.pending.lock().unwrap().is_empty());
        drop(scan);
        assert_eq!(state.triggers.load(Ordering::SeqCst), 0);
    }

    fn view(status: &str, new_failures: &[&str], missing: &[&str], reason: Option<&str>) -> TestRunView {
        TestRunView {
            id: "r".into(),
            status: status.into(),
            commit_sha: "h".into(),
            current: true,
            new_failures: new_failures.iter().map(|s| s.to_string()).collect(),
            missing: missing.iter().map(|s| s.to_string()).collect(),
            skipped_at_head: Vec::new(),
            report_format: None,
            block_reason: reason.map(String::from),
            block_text: None,
            output_tail: None,
            started_at: String::new(),
            finished_at: None,
            stale_scheme: false,
            rerunning: false,
        }
    }

    fn declared(tests: &[&str]) -> Vec<RemovedTest> {
        tests.iter().map(|t| RemovedTest { test: t.to_string(), reason: "đổi hành vi".into() }).collect()
    }

    /// Hàm miễn thuần: chỉ test bị mất, chỉ khi mọi test bị mất đều khai báo; không bao giờ miễn test mới hỏng hay lý do mã thoát.
    #[test]
    fn waiver_applies_only_to_fully_declared_missing_tests() {
        let w = waive_missing(&view("failed", &[], &["m1", "m2"], None), &declared(&["m1", "m2", "thừa"]));
        assert!(w.waived && w.undeclared.is_empty());
        let w = waive_missing(&view("failed", &[], &["m1", "m2"], None), &declared(&["m1"]));
        assert!(!w.waived && w.undeclared == ["m2"]);
        // So khớp đúng chuỗi, không cắt khoảng trắng hay bỏ qua hoa thường.
        assert!(!waive_missing(&view("failed", &[], &["M1"], None), &declared(&["m1"])).waived);
        assert!(!waive_missing(&view("failed", &[], &["m1"], None), &declared(&["m1 "])).waived);
        // Test mới hỏng: không bao giờ miễn (kể cả khi chính nó bị khai báo).
        assert!(!waive_missing(&view("failed", &["f"], &["m"], None), &declared(&["f", "m"])).waived);
        // Mọi lý do chỉ-vì-mã-thoát: không bao giờ miễn.
        for reason in ["unrecognized_baseline_failing", "unrecognized_baseline_clean", "head_report_lost", "no_baseline", "outside_tests"] {
            assert!(!waive_missing(&view("failed", &[], &["m"], Some(reason)), &declared(&["m"])).waived, "{reason}");
            assert!(!waive_missing(&view("failed", &[], &[], Some(reason)), &declared(&["m"])).waived, "{reason}");
        }
        // Dòng cũ không lý do, không test nào: không có gì để miễn.
        assert!(!waive_missing(&view("failed", &[], &[], None), &declared(&["m"])).waived);
        // Lần chạy lỗi, đã qua, hay không áp dụng đúng HEAD: không phải trường hợp miễn.
        assert!(!waive_missing(&view("error", &[], &["m"], None), &declared(&["m"])).waived);
        assert!(!waive_missing(&view("passed", &[], &["m"], None), &declared(&["m"])).waived);
        let mut other_head = view("failed", &[], &["m"], None);
        other_head.current = false;
        assert!(!waive_missing(&other_head, &declared(&["m"])).waived);
    }

    /// Mã thoát khác 0 do lỗi ngoài từng test (coverage, typecheck) phải được ghi lý do ngay cả khi đồng thời có test bị mất:
    /// khai báo test bị mất không được che lỗi mã thoát.
    #[test]
    fn an_exit_failure_outside_the_tests_is_recorded_even_when_tests_are_missing() {
        let base = outcome(0, Format::JestJson, &[("a", P), ("b", P)]);
        let head = outcome(1, Format::JestJson, &[("a", P)]);
        let c = compare(Some(&base), &head);
        assert!(c.blocking && c.missing == ["b"] && c.new_failures.is_empty(), "{c:?}");
        assert_eq!(c.reason, Some(BlockReason::OutsideTests), "{c:?}");
        // Câu chữ nêu cả số test bị mất lẫn lỗi mã thoát, và nói khai báo không miễn được lỗi mã thoát.
        let text = block_message(c.reason.map(BlockReason::as_str), Some(1), 0, 1, 0);
        assert!(text.contains("1 test đang qua") && text.contains("mã thoát 1") && text.contains("ngoài từng test") && text.contains("không miễn được"), "{text}");
        // Đã lưu thành dòng chạy thì khai báo không miễn được.
        let mut run = view("failed", &[], &["b"], c.reason.map(BlockReason::as_str));
        run.block_text = Some(text);
        assert!(!waive_missing(&run, &declared(&["b"])).waived);
        // Không có lý do mã thoát khi: HEAD thoát 0, baseline cũng thoát khác 0, hay có test mới hỏng (chính nó giải thích mã thoát).
        assert_eq!(compare(Some(&base), &outcome(0, Format::JestJson, &[("a", P)])).reason, None);
        assert_eq!(compare(Some(&outcome(1, Format::JestJson, &[("a", P), ("b", P)])), &head).reason, None);
        assert_eq!(compare(Some(&base), &outcome(1, Format::JestJson, &[("a", F)])).reason, None);
    }

    /// Bỏ qua (skip) một test đang qua tính như bị mất: chặn trừ khi khai báo. Test đã bỏ qua sẵn ở baseline thì không bao giờ chặn.
    #[test]
    fn skipping_a_passing_test_counts_as_missing() {
        let base = outcome(0, Format::JestJson, &[("a", P), ("b", P), ("c", S), ("d", F), ("e", S)]);
        let head = outcome(0, Format::JestJson, &[("a", S), ("b", P), ("c", S), ("d", S), ("e", P)]);
        let c = compare(Some(&base), &head);
        assert!(c.blocking && c.missing == ["a"] && c.new_failures.is_empty() && c.reason.is_none(), "{c:?}");
        // Khai báo `a` (mã thô của baseline) thì miễn được; thoát 0 nên không có lý do mã thoát.
        let mut run = view("failed", &[], &["a"], None);
        run.missing = c.missing.clone();
        assert!(waive_missing(&run, &declared(&["a"])).waived);
        assert!(!waive_missing(&run, &declared(&["b"])).waived);
        // Qua -> bỏ qua rồi đổi tên cũng chỉ là một test bị mất (không đếm hai lần).
        let renamed = outcome(0, Format::JestJson, &[("a2", S), ("b", P)]);
        assert_eq!(compare(Some(&outcome(0, Format::JestJson, &[("a", P), ("b", P)])), &renamed).missing, ["a"]);
        // Bỏ qua ở baseline và vẫn bỏ qua ở HEAD, hay hỏng ở baseline rồi bỏ qua: không chặn.
        let base = outcome(0, Format::JestJson, &[("s", S), ("f", F)]);
        assert_eq!(compare(Some(&base), &outcome(0, Format::JestJson, &[("s", S), ("f", S)])), Comparison::default());
    }

    #[test]
    fn list_ids_caps_the_listing() {
        assert_eq!(list_ids("x", &[]), None);
        let many: Vec<String> = (0..40).map(|i| format!("t{i}")).collect();
        let s = list_ids("Test hỏng mới", &many).unwrap();
        assert!(s.starts_with("Test hỏng mới (40):") && s.contains("t29") && !s.contains("t30") && s.contains("và 10 mã nữa"), "{s}");
    }
}
