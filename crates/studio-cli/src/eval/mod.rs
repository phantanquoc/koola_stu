//! Bộ đánh giá `studio eval`: chạy team thật trên các bài có test ẩn để đo tác dụng của hướng dẫn repo, bài học
//! và lựa chọn model, rẻ và an toàn (mỗi lượt thử có DB, thư mục project và bản clone riêng).
//!
//! Chỉ dùng API công khai của engine và SQL đọc qua `engine.pool()`. Xem `evals/README.md`.

mod arms;
mod attempt;
mod check;
mod glob;
mod label;
mod leak;
mod paths;
mod report;
mod result;
mod run;
mod task;
mod util;

use std::path::PathBuf;

use anyhow::Result;
use clap::Subcommand;

use crate::Cli;

#[derive(Subcommand)]
pub enum EvalCmd {
    /// Kiểm các bài hợp lệ ($0, không gọi model): test ẩn phải thất bại ở commit gốc và đạt khi áp lời giải.
    Check {
        /// Chỉ kiểm bài này (mã hoặc thẻ); lặp lại được. Bỏ trống = tất cả.
        #[arg(long = "task")]
        task: Vec<String>,
        /// Chỉ in bảng độ dài đường dẫn worktree (Windows; không clone, không chạy test): cho biết bài nào sẽ gặp `Filename too long`.
        #[arg(long)]
        paths_only: bool,
    },
    /// Chạy các bài × arm với team thật (TỐN TIỀN). Mỗi lượt thử là một tiến trình con; làm tiếp được nếu bị ngắt.
    Run {
        /// Chỉ chạy bài này (mã hoặc thẻ); lặp lại được. Bỏ trống = tất cả.
        #[arg(long = "task")]
        task: Vec<String>,
        /// Chỉ chạy arm này; lặp lại được. Bỏ trống = tất cả arm trong evals/arms.toml.
        #[arg(long = "arm")]
        arm: Vec<String>,
        /// Trần chi phí của cả vòng, USD (bắt buộc). Lượt mới chỉ bắt đầu khi đã tiêu + trần một lượt vẫn ≤ trần này.
        #[arg(long)]
        max_usd: f64,
        /// Trần chi phí mỗi lượt thử, USD (chi phí chỉ biết khi một lượt chạy xong nên có thể vượt đôi chút).
        #[arg(long, default_value_t = 4.0)]
        attempt_max_usd: f64,
        /// Bài mà các arm bất đồng thì chạy thêm bấy nhiêu lượt cho mỗi arm.
        #[arg(long, default_value_t = 2)]
        rerun_disagreements: u32,
        /// Tên vòng (thư mục .studio/evals/<vòng>); mặc định theo giờ hiện tại. Trùng tên vòng cũ thì làm tiếp vòng đó.
        #[arg(long)]
        round: Option<String>,
        /// Hạn mỗi lượt thử, phút.
        #[arg(long, default_value_t = 40)]
        timeout_min: u64,
        /// Giữ lại bản clone và worktree (ở thư mục tạm) sau khi chấm.
        #[arg(long)]
        keep: bool,
        #[arg(long, env = "STUDIO_RUNNER_ENTRY", default_value = "runner-claude/dist/main.js")]
        runner_entry: PathBuf,
    },
    /// Một lượt thử (do `eval run` gọi, không dùng trực tiếp).
    #[command(hide = true)]
    Attempt {
        #[arg(long)]
        task_dir: PathBuf,
        #[arg(long)]
        arm: String,
        #[arg(long)]
        arms_file: PathBuf,
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, default_value = "manual")]
        round: String,
        #[arg(long, default_value_t = 1)]
        attempt: u32,
        #[arg(long)]
        timeout_min: u64,
        #[arg(long)]
        attempt_max_usd: f64,
        #[arg(long)]
        keep: bool,
        #[arg(long, env = "STUDIO_RUNNER_ENTRY", default_value = "runner-claude/dist/main.js")]
        runner_entry: PathBuf,
    },
    /// In và lưu báo cáo Markdown của một vòng (.studio/evals/<vòng>/report.md).
    Report { round: String },
    /// Gán nhãn nguyên nhân (MAST) cho các lượt thất bại bằng một agent rẻ, không tool (TỐN TIỀN nhỏ).
    Label {
        round: String,
        /// Trần chi phí gán nhãn của lần chạy này, USD.
        #[arg(long, default_value_t = 1.0)]
        max_usd: f64,
        #[arg(long, env = "STUDIO_RUNNER_ENTRY", default_value = "runner-claude/dist/main.js")]
        runner_entry: PathBuf,
    },
}

pub async fn dispatch(cli: &Cli, cmd: &EvalCmd) -> Result<()> {
    match cmd {
        EvalCmd::Check { task, paths_only } => check::run(task, *paths_only).await,
        EvalCmd::Run { task, arm, max_usd, attempt_max_usd, rerun_disagreements, round, timeout_min, keep, runner_entry } => {
            run::run(
                cli,
                &run::RunArgs {
                    tasks: task.clone(),
                    arms: arm.clone(),
                    max_usd: *max_usd,
                    attempt_max_usd: *attempt_max_usd,
                    rerun_disagreements: *rerun_disagreements,
                    round: round.clone(),
                    timeout_min: *timeout_min,
                    keep: *keep,
                    runner_entry: runner_entry.clone(),
                },
            )
            .await
        }
        EvalCmd::Attempt { task_dir, arm, arms_file, out_dir, round, attempt, timeout_min, attempt_max_usd, keep, runner_entry } => {
            attempt::run(
                cli,
                &attempt::AttemptArgs {
                    task_dir: task_dir.clone(),
                    arm: arm.clone(),
                    arms_file: arms_file.clone(),
                    out_dir: out_dir.clone(),
                    round: round.clone(),
                    attempt: *attempt,
                    timeout_min: *timeout_min,
                    attempt_max_usd: *attempt_max_usd,
                    keep: *keep,
                    runner_entry: runner_entry.clone(),
                },
            )
            .await
        }
        EvalCmd::Report { round } => report::run(round),
        EvalCmd::Label { round, max_usd, runner_entry } => label::run(round, *max_usd, runner_entry.clone()).await,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use studio_core::AgentDef;

    use super::{arms, task};

    fn evals_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals")
    }

    #[test]
    fn shipped_arms_parse() {
        let arms = arms::load(&evals_dir().join("arms.toml")).unwrap();
        let names: Vec<&str> = arms.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["baseline", "guidance"]);
        assert!(!arms[0].trust_repo_guidance && !arms[0].lessons);
        assert!(arms[1].trust_repo_guidance && arms[1].lessons);
    }

    #[test]
    fn shipped_tasks_are_valid() {
        let tasks = task::load_all(&evals_dir().join("tasks")).unwrap();
        assert!(tasks.len() >= 3);
        for (id, t) in tasks {
            let t = t.unwrap_or_else(|e| panic!("bài {id} lỗi: {e:#}"));
            assert!(t.warnings().is_empty(), "{id}: {:?}", t.warnings());
            assert!(t.solution_patch.is_some() || t.solution.is_some(), "{id} thiếu lời giải");
        }
    }

    #[test]
    fn shipped_labeler_loads_without_tools() {
        let def = AgentDef::load(&evals_dir().join("agents/eval-labeler.md")).unwrap();
        assert_eq!(def.name, "eval-labeler");
        assert!(def.tools.is_empty());
        assert!(def.prompt.contains("FM-3.3") && def.prompt.contains("ENV") && def.prompt.contains("OTHER"));
    }
}
