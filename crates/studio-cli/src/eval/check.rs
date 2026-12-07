//! `studio eval check`: kiểm các bài hợp lệ mà không tốn tiền model.
//! Test ẩn phải THẤT BẠI ở commit gốc (chứng tỏ chúng phát hiện được tính năng còn thiếu) và ĐẠT sau khi áp lời giải tham chiếu.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use super::glob::any_match;
use super::task::{self, Task};
use super::util::{self, EVALS_RESULTS, changed_files, copy_dir_all, force_remove_dir, git, run_shell};

/// Trần thời gian cho `setup_command` khi kiểm.
const SETUP_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Default)]
pub struct Row {
    pub id: String,
    /// `Some(true)` = test ẩn đạt ở commit gốc (sai: lẽ ra phải thất bại).
    pub base_pass: Option<bool>,
    pub solution_pass: Option<bool>,
    pub secs: f64,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

impl Row {
    /// Hợp lệ: không lỗi, gốc thất bại, lời giải đạt.
    pub fn valid(&self) -> bool {
        self.errors.is_empty() && self.base_pass == Some(false) && self.solution_pass == Some(true)
    }
}

pub fn base_cell(v: Option<bool>) -> &'static str {
    match v {
        Some(false) => "FAIL✓",
        Some(true) => "PASS✗",
        None => "-",
    }
}

pub fn solution_cell(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "PASS✓",
        Some(false) => "FAIL✗",
        None => "-",
    }
}

pub async fn run(filters: &[String]) -> Result<()> {
    let all = task::load_all(Path::new("evals/tasks"))?;
    let missing = task::unmatched_filters(&all, filters);
    if !missing.is_empty() {
        bail!("không có bài hoặc thẻ nào tên: {}", missing.join(", "));
    }
    let selected = task::select(all, filters);
    if selected.is_empty() {
        bail!("không có bài nào trong evals/tasks");
    }
    let tmp_root = Path::new(EVALS_RESULTS).join("_check");
    let width = id_width(selected.iter().map(|(id, _)| id.as_str()));
    // In ngay từng hàng khi bài xong để bị kill giữa chừng cũng không mất kết quả đã có.
    println!("{}", header_line(width));
    flush_stdout();
    let (mut total, mut bad) = (0usize, 0usize);
    for (id, t) in selected {
        eprintln!("[eval] kiểm {id} ...");
        let row = match t {
            Ok(task) => check_task(&task, &tmp_root).await,
            Err(e) => Row { id, errors: vec![format!("{e:#}")], ..Default::default() },
        };
        println!("{}", row_line(&row, width));
        for w in &row.warnings {
            println!("  cảnh báo [{}]: {w}", row.id);
        }
        for e in &row.errors {
            println!("  LỖI [{}]: {e}", row.id);
        }
        flush_stdout();
        total += 1;
        if !row.valid() {
            bad += 1;
        }
    }
    let _ = std::fs::remove_dir(&tmp_root);

    if bad > 0 {
        bail!("{bad}/{total} bài không hợp lệ");
    }
    println!("\n{total} bài hợp lệ");
    Ok(())
}

fn flush_stdout() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

/// Độ rộng cột id: id dài nhất (tính theo ký tự), tối thiểu bằng độ dài tiêu đề "bài".
fn id_width<'a>(ids: impl Iterator<Item = &'a str>) -> usize {
    ids.map(|i| i.chars().count()).max().unwrap_or(0).max("bài".chars().count())
}

fn header_line(width: usize) -> String {
    format!("{:<width$} {:<8} {:<10} {:>7}", "bài", "gốc", "lời giải", "giây")
}

fn row_line(r: &Row, width: usize) -> String {
    format!("{:<width$} {:<8} {:<10} {:>7.1}", r.id, base_cell(r.base_pass), solution_cell(r.solution_pass), r.secs)
}

async fn check_task(task: &Task, tmp_root: &Path) -> Row {
    let started = Instant::now();
    let mut row = Row { id: task.id.clone(), warnings: task.warnings(), ..Default::default() };
    let dir = match std::path::absolute(tmp_root.join(&task.id)) {
        Ok(d) => d,
        Err(e) => {
            row.errors.push(format!("{e:#}"));
            return row;
        }
    };
    let _ = force_remove_dir(&dir);
    if let Err(e) = check_inner(task, &dir.join("repo"), &mut row).await {
        row.errors.push(format!("{e:#}"));
    }
    if let Err(e) = force_remove_dir(&dir) {
        row.warnings.push(format!("{e:#}"));
    }
    row.secs = started.elapsed().as_secs_f64();
    row
}

async fn grade(task: &Task, repo: &Path) -> Result<bool> {
    copy_dir_all(&task.hidden_dir(), repo)?;
    let out = run_shell(&task.grade_command, repo, Duration::from_secs(task.grade_timeout_secs)).await?;
    if out.timed_out {
        bail!("lệnh chấm quá hạn {}s", task.grade_timeout_secs);
    }
    Ok(out.success())
}

async fn check_inner(task: &Task, repo: &Path, row: &mut Row) -> Result<()> {
    util::prepare_clone(&task.repo_abs()?, repo, &task.base_branch, &task.commit).await?;
    if let Some(setup) = &task.setup_command {
        let out = run_shell(setup, repo, SETUP_TIMEOUT).await?;
        if !out.success() {
            bail!("setup_command thất bại: {}", util::tail_chars(&out.output, 600));
        }
    }

    // 1) Commit gốc: test ẩn phải thất bại.
    row.base_pass = Some(grade(task, repo).await?);
    if row.base_pass == Some(true) {
        row.errors.push("test ẩn ĐẠT ở commit gốc: chúng không phát hiện tính năng còn thiếu".into());
    }

    // 2) Về lại gốc (giữ node_modules do setup tạo: `clean -fd`, không `-x`), rồi áp lời giải.
    git(repo, &["checkout", "-f", &task.base_branch]).await?;
    git(repo, &["clean", "-fd"]).await?;
    match (&task.solution, &task.solution_patch) {
        (Some(s), None) => {
            // Lời giải chỉ có trong bản clone của `check` (không agent nào chạy ở đây); clone của lượt thử không bao giờ có nó.
            let sha = util::add_solution_commit(&task.repo_abs()?, repo, s).await?;
            git(repo, &["checkout", &sha, "--", "."]).await?;
        }
        (None, Some(p)) => {
            let patch = std::path::absolute(task.dir.join(p))?;
            if !patch.is_file() {
                bail!("không thấy solution_patch: {}", patch.display());
            }
            git(repo, &["apply", "--whitespace=nowarn", &patch.to_string_lossy()]).await?;
        }
        _ => bail!("cần đúng một trong `solution` hoặc `solution_patch` để chạy check"),
    }
    let touched: Vec<String> = changed_files(repo, &task.base_branch).await?.into_iter().filter(|f| any_match(&task.forbid, f)).collect();
    if !touched.is_empty() {
        row.warnings.push(format!("lời giải đụng file cấm (forbid): {}", touched.join(", ")));
    }

    // 3) Có lời giải: test ẩn phải đạt.
    row.solution_pass = Some(grade(task, repo).await?);
    if row.solution_pass == Some(false) {
        row.errors.push("test ẩn KHÔNG đạt dù đã áp lời giải tham chiếu".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells() {
        assert_eq!(base_cell(Some(false)), "FAIL✓");
        assert_eq!(base_cell(Some(true)), "PASS✗");
        assert_eq!(solution_cell(Some(true)), "PASS✓");
        assert_eq!(solution_cell(Some(false)), "FAIL✗");
        assert_eq!(solution_cell(None), "-");
    }

    #[test]
    fn column_width_follows_longest_id() {
        assert_eq!(id_width(["a", "abcdef"].into_iter()), 6);
        // Tối thiểu bằng độ dài tiêu đề (3 ký tự, không phải 4 byte).
        assert_eq!(id_width(["a"].into_iter()), 3);
        assert_eq!(id_width(std::iter::empty()), 3);
        let long = "x".repeat(32);
        let w = id_width([long.as_str(), "short"].into_iter());
        assert_eq!(w, 32);
        let r1 = Row { id: long.clone(), base_pass: Some(false), solution_pass: Some(true), secs: 1.5, ..Default::default() };
        let r2 = Row { id: "short".into(), base_pass: Some(false), solution_pass: Some(true), secs: 12.25, ..Default::default() };
        let (h, a, b) = (header_line(w), row_line(&r1, w), row_line(&r2, w));
        // Mọi dòng cùng độ dài (theo ký tự) nên các cột thẳng hàng.
        assert_eq!(a.chars().count(), b.chars().count());
        assert_eq!(h.chars().count(), a.chars().count());
        assert!(b.starts_with("short "));
        assert_eq!(b.chars().nth(w), Some(' '));
        assert_eq!(h.chars().nth(w), Some(' '));
    }

    #[test]
    fn validity() {
        let ok = Row { base_pass: Some(false), solution_pass: Some(true), ..Default::default() };
        assert!(ok.valid());
        assert!(!Row { base_pass: Some(true), ..ok_clone(&ok) }.valid());
        assert!(!Row { solution_pass: Some(false), ..ok_clone(&ok) }.valid());
        assert!(!Row { errors: vec!["x".into()], ..ok_clone(&ok) }.valid());
        assert!(!Row::default().valid());
    }

    fn ok_clone(r: &Row) -> Row {
        Row { base_pass: r.base_pass, solution_pass: r.solution_pass, ..Default::default() }
    }
}
