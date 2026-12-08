//! `studio eval report <round>`: gom `results.jsonl` (và `labels.jsonl`) thành báo cáo Markdown.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use super::label::{Label, read_labels};
use super::result::{Aborted, AttemptResult, aborted_cap_cost, read_aborted, result_cap_cost};
use super::run::{disagreements, read_results, total_cost};
use super::util::round_dir;

#[derive(Debug, Clone, PartialEq)]
pub struct ArmStats {
    pub arm: String,
    pub attempts: u32,
    pub passed: u32,
    pub total_cost: f64,
    pub mean_cost: f64,
    pub median_minutes: f64,
    pub mean_coder_rounds: f64,
    pub mean_review_rejections: f64,
    pub mean_test_failures: f64,
    /// Số test khai báo xoá/đổi tên trung bình mỗi lượt (`removed_tests`).
    pub mean_removed_tests: f64,
    pub outcomes: BTreeMap<String, u32>,
    /// Số lượt có dấu hiệu đã nhìn vào repo nguồn/dữ liệu ẩn (`leak_suspects`).
    pub leak_flagged: u32,
}

impl ArmStats {
    pub fn pass_pct(&self) -> f64 {
        if self.attempts == 0 { 0.0 } else { 100.0 * f64::from(self.passed) / f64::from(self.attempts) }
    }
}

fn mean(xs: impl Iterator<Item = f64>) -> f64 {
    let v: Vec<f64> = xs.collect();
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}

pub fn median(mut xs: Vec<f64>) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    xs.sort_by(|a, b| a.total_cmp(b));
    let n = xs.len();
    if n % 2 == 1 { xs[n / 2] } else { (xs[n / 2 - 1] + xs[n / 2]) / 2.0 }
}

/// Thống kê theo arm, sắp theo tên arm.
pub fn arm_stats(results: &[AttemptResult]) -> Vec<ArmStats> {
    let arms: BTreeSet<&str> = results.iter().map(|r| r.arm.as_str()).collect();
    arms.into_iter()
        .map(|arm| {
            let rs: Vec<&AttemptResult> = results.iter().filter(|r| r.arm == arm).collect();
            let mut outcomes = BTreeMap::new();
            for r in &rs {
                *outcomes.entry(r.outcome.clone()).or_insert(0) += 1;
            }
            ArmStats {
                arm: arm.to_string(),
                attempts: rs.len() as u32,
                passed: rs.iter().filter(|r| r.passed).count() as u32,
                total_cost: rs.iter().map(|r| r.cost_usd).sum(),
                mean_cost: mean(rs.iter().map(|r| r.cost_usd)),
                median_minutes: median(rs.iter().map(|r| r.duration_s / 60.0).collect()),
                mean_coder_rounds: mean(rs.iter().map(|r| f64::from(r.coder_rounds))),
                mean_review_rejections: mean(rs.iter().map(|r| f64::from(r.review_rejections))),
                mean_test_failures: mean(rs.iter().map(|r| f64::from(r.test_failures))),
                mean_removed_tests: mean(rs.iter().map(|r| f64::from(r.removed_tests))),
                outcomes,
                leak_flagged: rs.iter().filter(|r| !r.leak_suspects.is_empty()).count() as u32,
            }
        })
        .collect()
}

fn outcome_text(o: &BTreeMap<String, u32>) -> String {
    o.iter().map(|(k, n)| format!("{k}: {n}")).collect::<Vec<_>>().join(", ")
}

/// Ô của ma trận bài × arm: `2/3 ✓ $1.20` (✓ khi pass quá nửa số lượt, ngược lại ✗; $ là chi phí trung bình một lượt).
fn cell(rs: &[&AttemptResult]) -> String {
    if rs.is_empty() {
        return "-".into();
    }
    let n = rs.len();
    let p = rs.iter().filter(|r| r.passed).count();
    let mark = if p * 2 > n { "✓" } else { "✗" };
    let leak = if rs.iter().any(|r| !r.leak_suspects.is_empty()) { " ⚠" } else { "" };
    format!("{p}/{n} {mark} ${:.2}{leak}", mean(rs.iter().map(|r| r.cost_usd)))
}

/// Báo cáo Markdown. Thuần (không đọc đĩa) để thử được.
pub fn render(round: &str, results: &[AttemptResult], labels: &[Label], aborted: &[Aborted]) -> String {
    let mut md = format!("# Báo cáo vòng {round}\n\n");
    if results.is_empty() {
        md.push_str("Chưa có kết quả nào.\n");
        return md;
    }
    let stats = arm_stats(results);

    md.push_str("## Theo arm\n\n");
    md.push_str("| arm | lượt | pass | % | $ TB/lượt | phút (trung vị) | vòng coder TB | review từ chối TB | test lỗi TB | test khai báo xoá TB | ⚠ lộ | kết quả |\n");
    md.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|\n");
    for s in &stats {
        md.push_str(&format!(
            "| {} | {} | {} | {:.0}% | ${:.2} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {} | {} |\n",
            s.arm,
            s.attempts,
            s.passed,
            s.pass_pct(),
            s.mean_cost,
            s.median_minutes,
            s.mean_coder_rounds,
            s.mean_review_rejections,
            s.mean_test_failures,
            s.mean_removed_tests,
            s.leak_flagged,
            outcome_text(&s.outcomes)
        ));
    }
    let flagged: Vec<&AttemptResult> = results.iter().filter(|r| !r.leak_suspects.is_empty()).collect();
    if !flagged.is_empty() {
        md.push_str(&format!(
            "\n⚠ {} lượt có dấu hiệu agent đã nhìn vào repo nguồn, cây KOOLA_Studio hoặc `evals/tasks` (có thể đã thấy lời giải); nên loại các lượt này khỏi kết luận:\n",
            flagged.len()
        ));
        for r in flagged {
            md.push_str(&format!("- {}/{} lần {}: {}\n", r.task, r.arm, r.attempt, r.leak_suspects.first().map(String::as_str).unwrap_or("")));
        }
    }

    let scoped: Vec<&AttemptResult> = results.iter().filter(|r| !r.out_of_scope_files.is_empty()).collect();
    if !scoped.is_empty() {
        md.push_str(&format!("\n{} lượt đụng file ngoài phạm vi (`out_of_scope`; chỉ ghi nhận, không đổi kết quả):\n", scoped.len()));
        for r in scoped {
            md.push_str(&format!("- {}/{} lần {} ({}): {}\n", r.task, r.arm, r.attempt, r.outcome, r.out_of_scope_files.join(", ")));
        }
    }

    md.push_str("\n## Bài × arm\n\n");
    let tasks: BTreeSet<&str> = results.iter().map(|r| r.task.as_str()).collect();
    md.push_str(&format!("| bài | {} |\n|---|{}\n", stats.iter().map(|s| s.arm.as_str()).collect::<Vec<_>>().join(" | "), "---|".repeat(stats.len())));
    for t in &tasks {
        let cells: Vec<String> = stats
            .iter()
            .map(|s| cell(&results.iter().filter(|r| r.task == *t && r.arm == s.arm).collect::<Vec<_>>()))
            .collect();
        md.push_str(&format!("| {t} | {} |\n", cells.join(" | ")));
    }

    md.push_str("\n## Bất đồng giữa các arm\n\n");
    let dis = disagreements(results, None);
    if dis.is_empty() {
        md.push_str("Không có bài nào các arm cho kết quả khác nhau.\n");
    } else {
        for t in dis {
            let per_arm: Vec<String> = stats
                .iter()
                .filter_map(|s| {
                    let rs: Vec<&AttemptResult> = results.iter().filter(|r| r.task == t && r.arm == s.arm).collect();
                    (!rs.is_empty()).then(|| format!("{}: {}/{}", s.arm, rs.iter().filter(|r| r.passed).count(), rs.len()))
                })
                .collect();
            md.push_str(&format!("- {t} ({})\n", per_arm.join(", ")));
        }
    }

    md.push_str(&format!("\n## Tổng chi phí\n\n${:.2} cho {} lượt.\n", total_cost(results), results.len()));
    let incomplete = results.iter().filter(|r| r.cost_incomplete).count();
    if incomplete > 0 {
        let unrecorded: u32 = results.iter().filter(|r| r.cost_incomplete).map(|r| r.runs_without_cost).sum();
        md.push_str(&format!(
            "\n{incomplete} lượt có chi phí chưa đủ: chi phí thật ≥ ${:.2} ({unrecorded} lượt chạy chưa ghi chi phí vì bị kill/hủy).",
            total_cost(results)
        ));
        let cap: f64 = results.iter().map(|r| result_cap_cost(r, 0.0)).sum();
        if cap > total_cost(results) + 1e-9 {
            md.push_str(&format!(" Tính vào trần vòng ở mức xấu nhất: ${cap:.2}."));
        }
        md.push('\n');
    }
    if !aborted.is_empty() {
        let cost: f64 = aborted.iter().map(|a| a.cost_usd).sum();
        let cap: f64 = aborted.iter().map(aborted_cap_cost).sum();
        let unrecorded: u32 = aborted.iter().map(|a| a.unrecorded_runs).sum();
        let bound = if unrecorded > 0 { format!(", ≥ ${cost:.2}: {unrecorded} lượt chạy chưa ghi chi phí, tính vào trần ${cap:.2}") } else { String::new() };
        md.push_str(&format!("\nChi phí lượt bị gián đoạn: ${cost:.2} ({} lượt bị bỏ để chạy lại, chưa tính ở trên{bound}).\n", aborted.len()));
    }

    if !labels.is_empty() {
        md.push_str("\n## Nhãn lỗi (MAST)\n\n");
        let modes: BTreeSet<&str> = labels.iter().map(|l| l.mode.as_str()).collect();
        md.push_str(&format!("| mode | {} |\n|---|{}\n", stats.iter().map(|s| s.arm.as_str()).collect::<Vec<_>>().join(" | "), "---:|".repeat(stats.len())));
        for m in modes {
            let counts: Vec<String> = stats.iter().map(|s| labels.iter().filter(|l| l.mode == m && l.arm == s.arm).count().to_string()).collect();
            md.push_str(&format!("| {m} | {} |\n", counts.join(" | ")));
        }
        let label_cost: f64 = labels.iter().map(|l| l.cost_usd).sum();
        md.push_str(&format!("\nChi phí gán nhãn: ${label_cost:.2}.\n"));
    }
    md
}

/// `studio eval report <round>`: in ra stdout và ghi `<round>/report.md`.
pub fn run(round: &str) -> Result<()> {
    let dir = round_dir(round);
    let results_path = dir.join("results.jsonl");
    if !results_path.is_file() {
        anyhow::bail!("không thấy {}", results_path.display());
    }
    let md = render(round, &read_results(&results_path), &read_labels(&dir.join("labels.jsonl")), &read_aborted(&dir.join("aborted.jsonl")));
    std::fs::write(dir.join("report.md"), &md).with_context(|| format!("ghi {}", dir.join("report.md").display()))?;
    println!("{md}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(task: &str, arm: &str, attempt: u32, outcome: &str, cost: f64, secs: f64) -> AttemptResult {
        AttemptResult {
            task: task.into(),
            arm: arm.into(),
            attempt,
            outcome: outcome.into(),
            passed: outcome == "passed",
            cost_usd: cost,
            duration_s: secs,
            coder_rounds: 2,
            review_rejections: 1,
            ..Default::default()
        }
    }

    fn sample() -> Vec<AttemptResult> {
        vec![
            res("t1", "baseline", 1, "passed", 1.0, 600.0),
            res("t1", "guidance", 1, "failed_tests", 2.0, 1200.0),
            res("t1", "guidance", 2, "passed", 3.0, 1800.0),
            res("t2", "baseline", 1, "passed", 1.0, 300.0),
            res("t2", "guidance", 1, "passed", 1.0, 300.0),
        ]
    }

    #[test]
    fn aggregates_per_arm() {
        let stats = arm_stats(&sample());
        let g = stats.iter().find(|s| s.arm == "guidance").unwrap();
        assert_eq!((g.attempts, g.passed), (3, 2));
        assert!((g.pass_pct() - 66.666).abs() < 0.01);
        assert!((g.mean_cost - 2.0).abs() < 1e-9);
        assert!((g.median_minutes - 20.0).abs() < 1e-9);
        assert_eq!(g.outcomes["failed_tests"], 1);
        assert!((g.mean_coder_rounds - 2.0).abs() < 1e-9);
    }

    #[test]
    fn median_even_and_odd() {
        assert_eq!(median(vec![]), 0.0);
        assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![4.0, 1.0, 2.0, 3.0]), 2.5);
    }

    #[test]
    fn renders_matrix_disagreements_and_total() {
        let md = render("r1", &sample(), &[], &[]);
        assert!(md.contains("# Báo cáo vòng r1"));
        assert!(md.contains("| t1 | 1/1 ✓ $1.00 | 1/2 ✗ $2.50 |"), "{md}");
        assert!(md.contains("- t1 (baseline: 1/1, guidance: 1/2)"), "{md}");
        assert!(!md.contains("- t2 ("));
        assert!(md.contains("$8.00 cho 5 lượt"));
        assert!(!md.contains("MAST"));
    }

    #[test]
    fn renders_labels_when_present() {
        let labels = vec![Label {
            round: "r1".into(),
            task: "t1".into(),
            arm: "guidance".into(),
            attempt: 1,
            mode: "FM-3.2".into(),
            category: "x".into(),
            reason: "y".into(),
            cost_usd: 0.05,
        }];
        let md = render("r1", &sample(), &labels, &[]);
        assert!(md.contains("## Nhãn lỗi (MAST)"));
        assert!(md.contains("| FM-3.2 | 0 | 1 |"), "{md}");
    }

    #[test]
    fn empty_results() {
        assert!(render("r", &[], &[], &[]).contains("Chưa có kết quả"));
    }

    #[test]
    fn marks_leak_suspects_and_unrecorded_costs() {
        let mut rs = sample();
        rs[1].leak_suspects = vec!["Bash: cd d:/work/src_repo".into()];
        rs[3].cost_incomplete = true;
        rs[3].runs_without_cost = 2;
        rs[3].cost_for_cap = 8.0;
        let md = render("r1", &rs, &[], &[]);
        assert!(md.contains("| t1 | 1/1 ✓ $1.00 | 1/2 ✗ $2.50 ⚠ |"), "{md}");
        assert!(md.contains("| guidance | 3 | 2 | 67% | $2.00 | 20.0 | 2.0 | 1.0 | 0.0 | 0.0 | 1 |"), "{md}");
        assert!(md.contains("t1/guidance lần 1"), "{md}");
        assert!(md.contains("chi phí thật ≥ $8.00 (2 lượt chạy chưa ghi chi phí"), "{md}");
        assert!(md.contains("Tính vào trần vòng ở mức xấu nhất: $15.00."), "{md}");
        // Không cờ thì không có cột nào bị đánh dấu.
        let clean = render("r1", &sample(), &[], &[]);
        assert!(!clean.contains("có dấu hiệu") && !clean.contains("$1.00 ⚠"), "{clean}");
    }

    #[test]
    fn report_has_a_removed_tests_column_per_arm() {
        let mut rs = sample();
        // guidance có 3 lượt: 0 + 2 + 1 khai báo => trung bình 1.0; baseline giữ 0.0 (kể cả kết quả cũ chưa có trường này).
        rs[1].removed_tests = 0;
        rs[2].removed_tests = 2;
        rs[4].removed_tests = 1;
        let stats = arm_stats(&rs);
        let g = stats.iter().find(|s| s.arm == "guidance").unwrap();
        assert!((g.mean_removed_tests - 1.0).abs() < 1e-9, "{g:?}");
        assert_eq!(stats.iter().find(|s| s.arm == "baseline").unwrap().mean_removed_tests, 0.0);
        let md = render("r1", &rs, &[], &[]);
        assert!(md.contains("test khai báo xoá TB"), "{md}");
        assert!(md.contains("| guidance | 3 | 2 | 67% | $2.00 | 20.0 | 2.0 | 1.0 | 0.0 | 1.0 | 0 |"), "{md}");
        // result.json cũ (không có trường) vẫn đọc được, mặc định 0.
        let old: AttemptResult = serde_json::from_str(r#"{"task":"t","arm":"a","attempt":1,"test_failures":2}"#).unwrap();
        assert_eq!((old.test_failures, old.removed_tests), (2, 0));
    }

    #[test]
    fn lists_out_of_scope_files_without_touching_stats() {
        let mut rs = sample();
        let before = arm_stats(&rs);
        rs[1].out_of_scope_files = vec!["frontend/src/app.tsx".into()];
        let md = render("r1", &rs, &[], &[]);
        assert!(md.contains("1 lượt đụng file ngoài phạm vi"), "{md}");
        assert!(md.contains("- t1/guidance lần 1 (failed_tests): frontend/src/app.tsx"), "{md}");
        assert_eq!(arm_stats(&rs), before, "out_of_scope không đổi số liệu");
        assert!(!render("r1", &sample(), &[], &[]).contains("ngoài phạm vi"));
    }

    #[test]
    fn renders_aborted_cost() {
        let aborted = vec![Aborted { cost_usd: 1.25, ..Default::default() }];
        let md = render("r1", &sample(), &[], &aborted);
        assert!(md.contains("Chi phí lượt bị gián đoạn: $1.25"), "{md}");
        assert!(!render("r1", &sample(), &[], &[]).contains("gián đoạn"));
    }
}
