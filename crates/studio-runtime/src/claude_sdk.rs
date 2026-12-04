//! Adapter chạy `runner-claude` (TypeScript + Claude Agent SDK) như tiến trình con.
//!
//! Rust ghi `RunRequest` vào stdin rồi đóng stdin; runner ghi `RunEvent` ra
//! stdout, mỗi dòng một JSON. Giai đoạn 1 sẽ bọc lệnh này trong `docker run`.

use std::path::PathBuf;
use std::process::Stdio;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use anyhow::{Context, Result};
use async_trait::async_trait;
use studio_core::{RunEvent, RunRequest};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::AgentRuntime;

#[derive(Debug, Clone)]
pub struct ClaudeSdkRuntime {
    /// Lệnh node, mặc định `node`.
    pub node: PathBuf,
    /// Đường dẫn tới `runner-claude/dist/main.js`.
    pub entry: PathBuf,
    /// Có key thì runner gọi API bằng key này. Không có thì Claude Code dùng phiên đăng nhập trên máy.
    pub api_key: Option<String>,
    /// Đường dẫn `claude.exe` cho runner bản đóng gói (không có node_modules bên cạnh).
    pub claude_exe: Option<PathBuf>,
}

impl ClaudeSdkRuntime {
    /// `entry` là `main.js` (chạy bằng node, khi dev) hoặc file runner đã đóng gói (chạy thẳng).
    pub fn new(entry: impl Into<PathBuf>) -> Self {
        Self { node: PathBuf::from("node"), entry: entry.into(), api_key: None, claude_exe: None }
    }

    pub fn with_api_key(mut self, key: Option<String>) -> Self {
        self.api_key = key;
        self
    }

    pub fn with_claude_exe(mut self, path: Option<PathBuf>) -> Self {
        self.claude_exe = path;
        self
    }

    fn is_script(&self) -> bool {
        matches!(self.entry.extension().and_then(|e| e.to_str()), Some("js" | "mjs" | "cjs"))
    }
}

/// Một lần `wait_task` có thể chờ agent con vài phút, và `create_workspace` chạy `setup_command`
/// tới 15 phút; nâng trần thời gian gọi tool MCP của Claude Code lên cao hơn cả hai.
const MCP_TOOL_TIMEOUT_MS: &str = "1200000";

#[async_trait]
impl AgentRuntime for ClaudeSdkRuntime {
    fn name(&self) -> &'static str {
        "claude-sdk"
    }

    async fn run(&self, req: RunRequest, events: mpsc::Sender<RunEvent>) -> Result<()> {
        let mut cmd = if self.is_script() {
            let mut c = Command::new(&self.node);
            c.arg(&self.entry);
            c
        } else {
            Command::new(&self.entry)
        };
        cmd.env("MCP_TOOL_TIMEOUT", MCP_TOOL_TIMEOUT_MS);
        if let Some(key) = &self.api_key {
            cmd.env("ANTHROPIC_API_KEY", key);
        }
        if let Some(exe) = &self.claude_exe {
            cmd.env("STUDIO_CLAUDE_EXE", exe);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        // Bản phát hành không có console: thiếu cờ này thì mỗi lượt chạy loé một cửa sổ đen.
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("không chạy được {} {}", self.node.display(), self.entry.display()))?;
        // Huỷ lượt chạy (future bị drop) phải tắt cả claude.exe con của runner, không chỉ runner.
        let mut tree = TreeKill(child.id());

        let mut stdin = child.stdin.take().context("thiếu stdin")?;
        stdin.write_all(&serde_json::to_vec(&req)?).await?;
        stdin.shutdown().await?;
        drop(stdin);

        let stderr = child.stderr.take().context("thiếu stderr")?;
        let run_id = req.run_id;
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(%run_id, "runner: {line}");
            }
        });

        let stdout = child.stdout.take().context("thiếu stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        let mut finished = false;
        while let Some(line) = lines.next_line().await? {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<RunEvent>(line) {
                Ok(ev) => {
                    finished |= ev.is_terminal();
                    if events.send(ev).await.is_err() {
                        break; // bên nhận đã bỏ đi
                    }
                }
                Err(e) => tracing::warn!(%run_id, "dòng không hợp lệ từ runner ({e}): {line}"),
            }
        }

        let status = child.wait().await?;
        tree.disarm();
        if !finished {
            let _ = events
                .send(RunEvent::Error { message: format!("runner thoát mà không báo kết thúc ({status})") })
                .await;
        }
        Ok(())
    }
}

/// Tắt cả cây tiến trình của runner khi bị drop (lượt chạy bị huỷ giữa chừng).
///
/// `kill_on_drop` chỉ tắt tiến trình runner. Trên Unix, tiến trình con của nó (claude.exe, shell
/// của tool Bash) sẽ sống tiếp nếu không tắt cả process group. Trên Windows, Node (libuv) đã gắn
/// tiến trình con vào job object nên chúng thường tự tắt theo; `taskkill /T` là lớp bảo vệ thêm
/// cho tiến trình tách riêng. Đã kiểm bằng test `cancel_stops_children_and_process_tree`.
struct TreeKill(Option<u32>);

impl TreeKill {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TreeKill {
    fn drop(&mut self) {
        let Some(pid) = self.0 else { return };
        #[cfg(windows)]
        let result = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        #[cfg(unix)]
        let result = std::process::Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if let Err(e) = result {
            tracing::warn!("không tắt được cây tiến trình runner {pid}: {e}");
        }
    }
}
