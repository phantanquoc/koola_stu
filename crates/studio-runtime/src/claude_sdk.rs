//! Adapter chạy `runner-claude` (TypeScript + Claude Agent SDK) như tiến trình con.
//!
//! Giao thức: Rust ghi `RunRequest` thành MỘT dòng JSON vào stdin và GIỮ stdin mở; runner ghi `RunEvent` ra
//! stdout, mỗi dòng một JSON. Khi người dùng dừng lượt chạy, Rust ghi thêm dòng `{"type":"cancel"}`: runner
//! interrupt SDK và trả sự kiện `error` kèm chi phí đã tiêu. Runner không phản hồi trong `CancelSignal::grace`
//! thì tắt cả cây tiến trình (chi phí của lượt đó thành không rõ). Xong lượt, Rust đóng stdin; đóng stdin sớm hơn
//! (Rust chết) cũng làm runner dừng. Giai đoạn 1 sẽ bọc lệnh này trong `docker run`.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::Deserialize;
use studio_core::{ExternalMcp, McpProbeRequest, McpServerState, RunControl, RunEvent, RunRequest, Usage};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::{AgentRuntime, CancelSignal};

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
    /// Thời gian tối đa chờ dòng `ready` đầu tiên của runner (bắt tay giao thức).
    pub ready_timeout: Duration,
    /// Thời gian tối đa cho cả lần thăm dò MCP (từ lúc chạy runner tới khi có `mcp_status`).
    pub probe_timeout: Duration,
}

/// Thời gian tối đa mặc định của một lần thăm dò MCP.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(45);

/// Phiên bản giao thức runner mà bản Rust này nói. Giữ khớp `PROTOCOL_VERSION` trong `runner-claude/src/protocol.ts`.
pub const PROTOCOL_VERSION: u32 = 3;

/// Thời gian chờ dòng `ready` mặc định.
pub const READY_TIMEOUT: Duration = Duration::from_secs(15);

/// Dòng đầu tiên runner ghi ra stdout: `{"type":"ready","protocol":3}`. Không phải `RunEvent`, không chuyển tiếp.
#[derive(Debug, Deserialize)]
struct Hello {
    #[serde(rename = "type")]
    kind: String,
    protocol: Option<u32>,
}

/// Số dòng stderr cuối giữ lại để đưa vào lỗi "runner thoát trước khi báo sẵn sàng".
const STDERR_TAIL_LINES: usize = 5;

/// Dừng trước khi tin người dùng tới runner: chưa tiêu gì. Giữ khớp subtype `cancelled_before_start` của runner (engine ghi chi phí 0).
fn cancelled_before_start() -> RunEvent {
    RunEvent::Error {
        message: "đã dừng theo yêu cầu".into(),
        cost_usd: None,
        usage: Some(Usage::default()),
        num_turns: Some(0),
        subtype: Some("cancelled_before_start".into()),
    }
}

fn mismatch_message() -> String {
    format!(
        "runner không đúng phiên bản giao thức (cần protocol {PROTOCOL_VERSION}); build lại runner-claude (npm run build) \
         hoặc đóng gói lại (npm run package)"
    )
}

impl ClaudeSdkRuntime {
    /// `entry` là `main.js` (chạy bằng node, khi dev) hoặc file runner đã đóng gói (chạy thẳng).
    pub fn new(entry: impl Into<PathBuf>) -> Self {
        Self {
            node: PathBuf::from("node"),
            entry: entry.into(),
            api_key: None,
            claude_exe: None,
            ready_timeout: READY_TIMEOUT,
            probe_timeout: PROBE_TIMEOUT,
        }
    }

    pub fn with_ready_timeout(mut self, timeout: Duration) -> Self {
        self.ready_timeout = timeout;
        self
    }

    pub fn with_api_key(mut self, key: Option<String>) -> Self {
        self.api_key = key;
        self
    }

    pub fn with_claude_exe(mut self, path: Option<PathBuf>) -> Self {
        self.claude_exe = path;
        self
    }

    /// Thời gian tối đa cho một lần thăm dò MCP (mặc định 45 giây).
    pub fn with_probe_timeout(mut self, timeout: Duration) -> Self {
        self.probe_timeout = timeout;
        self
    }

    fn is_script(&self) -> bool {
        matches!(self.entry.extension().and_then(|e| e.to_str()), Some("js" | "mjs" | "cjs"))
    }

    /// Chạy runner như tiến trình con (dùng chung cho lượt chạy và thăm dò MCP): cùng node/entry/env, cùng cờ tiến trình.
    fn spawn_runner(&self) -> Result<tokio::process::Child> {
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
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("không chạy được {} {}", self.node.display(), self.entry.display()))
    }
}

/// Bản Claude Code tối thiểu để MCP server ngoài được chuyển qua stdin (`--await-initialize`) như runner dựa vào; runner
/// không còn đường dự phòng bằng `--mcp-config`/argv.
pub const MIN_CLAUDE_VERSION: (u32, u32, u32) = (2, 1, 326);

/// Thời gian tối đa chờ `claude --version`.
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// Lấy `x.y.z` đầu tiên trong đầu ra của `claude --version` (ví dụ `2.1.326 (Claude Code)`).
fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    text.split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == 'v').find_map(|tok| {
        let mut it = tok.split('.');
        let v = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
        it.next().is_none().then_some(v)
    })
}

/// Bộ nhớ đệm phiên bản `claude.exe` theo (đường dẫn, thời điểm sửa file): mỗi file chỉ hỏi một lần, file đổi thì hỏi lại.
#[derive(Default)]
struct VersionCache(Mutex<std::collections::HashMap<PathBuf, (Option<std::time::SystemTime>, Option<(u32, u32, u32)>)>>);

impl VersionCache {
    /// `Err(lý do)` khi bản quá cũ. Không đọc được phiên bản thì cho qua (chỉ cảnh báo).
    /// `read` trả đầu ra của `<exe> --version` (None nếu không chạy được); chỉ gọi khi đệm không có kết quả còn hiệu lực.
    async fn check<F, Fut>(&self, exe: &std::path::Path, mtime: Option<std::time::SystemTime>, read: F) -> std::result::Result<(), String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Option<String>>,
    {
        let cached = self.0.lock().unwrap().get(exe).filter(|(t, _)| *t == mtime).map(|(_, v)| *v);
        let version = match cached {
            Some(v) => v,
            None => {
                let v = read().await.as_deref().and_then(parse_version);
                if v.is_none() {
                    tracing::warn!("không đọc được phiên bản của {}; vẫn chạy", exe.display());
                }
                // Nhớ cả kết quả "không đọc được": đường đi là cho chạy tiếp nên nhớ là an toàn, và tránh chờ tới 10 giây
                // mỗi lượt khi `--version` bị treo. File đổi (mtime khác) thì hỏi lại.
                self.0.lock().unwrap().insert(exe.to_path_buf(), (mtime, v));
                v
            }
        };
        let Some(version) = version else { return Ok(()) };
        if version < MIN_CLAUDE_VERSION {
            let (a, b, c) = MIN_CLAUDE_VERSION;
            return Err(format!(
                "claude.exe tại {} là bản {}.{}.{}, cần ≥ {a}.{b}.{c}: cập nhật Claude Code",
                exe.display(),
                version.0,
                version.1,
                version.2
            ));
        }
        Ok(())
    }
}

static VERSION_CACHE: std::sync::LazyLock<VersionCache> = std::sync::LazyLock::new(VersionCache::default);

/// Chạy `<exe> --version` (tối đa `VERSION_TIMEOUT`, không bật cửa sổ console trên Windows).
async fn read_claude_version(exe: &std::path::Path) -> Option<String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = tokio::time::timeout(VERSION_TIMEOUT, cmd.output()).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

impl ClaudeSdkRuntime {
    /// Kiểm bản `claude.exe` (nếu có cấu hình) trước khi chạy runner. `Err` là thông báo cho người dùng.
    async fn check_claude_exe(&self) -> std::result::Result<(), String> {
        let Some(exe) = &self.claude_exe else { return Ok(()) };
        let mtime = tokio::fs::metadata(exe).await.and_then(|m| m.modified()).ok();
        VERSION_CACHE.check(exe, mtime, || read_claude_version(exe)).await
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

    fn reports_session_total(&self) -> bool {
        true
    }

    async fn run_with_cancel(&self, req: RunRequest, events: mpsc::Sender<RunEvent>, mut cancel: CancelSignal) -> Result<()> {
        // Kiểm bản claude.exe (có thể chờ tới 10 giây lần đầu); dừng lượt chạy trong lúc chờ thì thoát ngay như dừng trước khi bắt đầu.
        let gate = tokio::select! {
            r = self.check_claude_exe() => Some(r),
            _ = cancel.cancelled() => None,
        };
        match gate {
            None => {
                let _ = events.send(cancelled_before_start()).await;
                return Ok(());
            }
            Some(Err(msg)) => {
                let _ = events.send(RunEvent::error(msg)).await;
                return Ok(());
            }
            Some(Ok(())) => {}
        }
        let mut child = self.spawn_runner()?;
        // Huỷ lượt chạy (future bị drop) phải tắt cả claude.exe con của runner, không chỉ runner.
        let mut tree = TreeKill(child.id());

        // Một dòng JSON, và GIỮ stdin mở: đó là kênh gửi lệnh `cancel`. Đóng stdin sớm là báo runner dừng.
        let mut stdin = Some(child.stdin.take().context("thiếu stdin")?);
        let stderr = child.stderr.take().context("thiếu stderr")?;
        let run_id = req.run_id;
        // Giữ vài dòng stderr cuối: lỗi "runner thoát trước khi báo sẵn sàng" cần cho người dùng thấy runner đã kêu gì.
        let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let tail = stderr_tail.clone();
        let stderr_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(%run_id, "runner: {line}");
                let mut t = tail.lock().unwrap();
                if t.len() >= STDERR_TAIL_LINES {
                    t.pop_front();
                }
                t.push_back(line);
            }
        });

        let stdout = child.stdout.take().context("thiếu stdout")?;
        let mut lines = BufReader::new(stdout).lines();

        // Bắt tay: runner ghi `ready` ngay khi chạy, trước khi chờ yêu cầu. Runner cũ (đợi stdin đóng mới làm việc) hay runner
        // sai phiên bản giao thức thì không gửi đúng dòng này: báo lỗi rõ và tắt cả cây (return sớm làm `tree` bị drop) thay vì treo.
        let handshake = tokio::select! {
            r = tokio::time::timeout(self.ready_timeout, lines.next_line()) => Some(r),
            _ = cancel.cancelled() => None,
        };
        match handshake {
            None => {
                // Dừng khi chưa gửi yêu cầu: chưa tiêu gì, báo như dừng trước khi tin tới SDK để engine ghi chi phí 0.
                let _ = events.send(cancelled_before_start()).await;
                return Ok(());
            }
            Some(Ok(Ok(Some(line)))) => {
                let ok = serde_json::from_str::<Hello>(line.trim()).is_ok_and(|h| h.kind == "ready" && h.protocol == Some(PROTOCOL_VERSION));
                if !ok {
                    tracing::warn!(%run_id, "runner chào sai: {line}");
                    let _ = events.send(RunEvent::error(mismatch_message())).await;
                    return Ok(());
                }
            }
            Some(Ok(Ok(None))) => {
                // stdout đóng trước khi chào: runner chết sớm (thiếu file, lỗi nạp...). Cho stderr kịp về rồi báo mã thoát và các dòng cuối.
                let status = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                let _ = tokio::time::timeout(Duration::from_secs(1), stderr_task).await;
                let status = match status {
                    Ok(Ok(st)) => st.to_string(),
                    _ => "không rõ mã thoát".to_string(),
                };
                let tail = stderr_tail.lock().unwrap().iter().cloned().collect::<Vec<_>>().join(" | ");
                let detail = if tail.is_empty() { String::new() } else { format!("; stderr: {tail}") };
                let _ = events.send(RunEvent::error(format!("runner thoát trước khi báo sẵn sàng ({status}){detail}"))).await;
                tree.disarm();
                return Ok(());
            }
            Some(Ok(Err(e))) => return Err(e.into()),
            Some(Err(_elapsed)) => {
                let _ = events
                    .send(RunEvent::error(format!(
                        "runner không phản hồi sau {} giây (chưa báo sẵn sàng); nếu đang dùng bản runner cũ, build lại runner-claude (npm run build) hoặc đóng gói lại (npm run package)",
                        self.ready_timeout.as_secs_f32().ceil() as u64
                    )))
                    .await;
                return Ok(());
            }
        }

        // Yêu cầu là MỘT dòng JSON, và stdin được GIỮ MỞ: đó là kênh gửi lệnh `cancel`. Đóng stdin sớm là báo runner dừng.
        let mut request = serde_json::to_vec(&req)?;
        request.push(b'\n');
        {
            let w = stdin.as_mut().expect("stdin vừa lấy");
            w.write_all(&request).await.context("không gửi được yêu cầu cho runner")?;
            w.flush().await.context("không gửi được yêu cầu cho runner")?;
        }
        let mut finished = false;
        // Có giá trị khi đã xin dừng nhẹ: hết hạn này mà runner chưa báo kết thúc thì tắt cả cây tiến trình.
        let grace = cancel.grace;
        let mut kill_at: Option<tokio::time::Instant> = None;
        let mut killed = false;
        loop {
            // `biased`: dòng stdout đi trước hạn tắt cứng, để dòng kết thúc mang chi phí không bao giờ bị bỏ vì hết hạn.
            let next = tokio::select! {
                biased;
                line = lines.next_line() => line?,
                _ = cancel.cancelled(), if kill_at.is_none() => {
                    if !finished {
                        if let Some(w) = stdin.as_mut() {
                            let mut msg = serde_json::to_vec(&RunControl::Cancel)?;
                            msg.push(b'\n');
                            // Runner đã chết thì ghi lỗi: bỏ qua, vòng đọc sẽ thấy EOF.
                            let _ = w.write_all(&msg).await;
                            let _ = w.flush().await;
                        }
                    }
                    kill_at = Some(tokio::time::Instant::now() + grace);
                    continue;
                }
                _ = sleep_until_opt(kill_at), if kill_at.is_some() => {
                    killed = true;
                    break;
                }
            };
            let Some(line) = next else { break };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<RunEvent>(line) {
                Ok(ev) => {
                    let terminal = ev.is_terminal();
                    finished |= terminal;
                    if events.send(ev).await.is_err() {
                        break; // bên nhận đã bỏ đi
                    }
                    if terminal {
                        // Xong lượt: runner tự thoát sau sự kiện kết thúc của nó. Đóng stdin ở đây là bình thường,
                        // không phải lỗi: runner chỉ coi stdin đóng là "dừng" khi chưa có kết quả.
                        stdin = None;
                    }
                }
                Err(e) => tracing::warn!(%run_id, "dòng không hợp lệ từ runner ({e}): {line}"),
            }
        }

        if killed {
            // Quá hạn dừng nhẹ: không biết chi phí đã tiêu (NULL). Trả về làm `tree` bị drop, tắt cả cây tiến trình.
            if !finished {
                let _ = events
                    .send(RunEvent::error(format!(
                        "người dùng đã dừng lượt chạy (runner không phản hồi sau {} giây nên bị tắt, chi phí không rõ)",
                        grace.as_secs_f32().ceil() as u64
                    )))
                    .await;
            }
            return Ok(());
        }
        drop(stdin);
        let status = child.wait().await?;
        tree.disarm();
        if !finished {
            let _ = events.send(RunEvent::error(format!("runner thoát mà không báo kết thúc ({status})"))).await;
        }
        Ok(())
    }

    /// Thăm dò: chạy runner, bắt tay, gửi MỘT dòng `McpProbeRequest`, chờ `mcp_status` (hoặc `error`). Không bao giờ ghi nội
    /// dung yêu cầu ra log (có header/env bí mật).
    async fn probe_mcp(&self, servers: BTreeMap<String, ExternalMcp>, cwd: Option<PathBuf>) -> Result<Vec<McpServerState>> {
        self.check_claude_exe().await.map_err(|m| anyhow::anyhow!(m))?;
        let mut child = self.spawn_runner()?;
        let mut tree = TreeKill(child.id());
        let mut stdin = child.stdin.take().context("thiếu stdin")?;
        let stderr = child.stderr.take().context("thiếu stderr")?;
        let stdout = child.stdout.take().context("thiếu stdout")?;
        let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let tail = stderr_tail.clone();
        let stderr_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut t = tail.lock().unwrap();
                if t.len() >= STDERR_TAIL_LINES {
                    t.pop_front();
                }
                t.push_back(line);
            }
        });

        let mut request = serde_json::to_value(McpProbeRequest::new(servers))?;
        if let (Some(cwd), Some(obj)) = (cwd, request.as_object_mut()) {
            obj.insert("cwd".into(), serde_json::to_value(cwd)?);
        }
        let mut request = serde_json::to_vec(&request)?;
        request.push(b'\n');

        let ready_timeout = self.ready_timeout;
        let io = async {
            let mut lines = BufReader::new(stdout).lines();
            match tokio::time::timeout(ready_timeout, lines.next_line()).await {
                Err(_) => anyhow::bail!(
                    "runner không phản hồi sau {} giây (chưa báo sẵn sàng); build lại runner-claude (npm run build) hoặc đóng gói lại (npm run package)",
                    ready_timeout.as_secs_f32().ceil() as u64
                ),
                Ok(Err(e)) => return Err(e.into()),
                Ok(Ok(None)) => anyhow::bail!("runner thoát trước khi báo sẵn sàng"),
                Ok(Ok(Some(line))) => {
                    let ok = serde_json::from_str::<Hello>(line.trim())
                        .is_ok_and(|h| h.kind == "ready" && h.protocol == Some(PROTOCOL_VERSION));
                    if !ok {
                        anyhow::bail!("{}", mismatch_message());
                    }
                }
            }
            stdin.write_all(&request).await.context("không gửi được yêu cầu kiểm MCP cho runner")?;
            stdin.flush().await.context("không gửi được yêu cầu kiểm MCP cho runner")?;
            while let Some(line) = lines.next_line().await? {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<RunEvent>(line) {
                    Ok(RunEvent::McpStatus { servers }) => return Ok(servers),
                    Ok(RunEvent::Error { message, .. }) => anyhow::bail!("{message}"),
                    // Dòng khác (kể cả không đọc được) bỏ qua; không ghi nội dung ra log.
                    _ => {}
                }
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
            let tail = stderr_tail.lock().unwrap().iter().cloned().collect::<Vec<_>>().join(" | ");
            let detail = if tail.is_empty() { String::new() } else { format!("; stderr: {tail}") };
            anyhow::bail!("runner thoát mà chưa trả kết quả kiểm MCP{detail}")
        };
        let outcome = match tokio::time::timeout(self.probe_timeout, io).await {
            Ok(r) => r,
            Err(_) => Err(anyhow::anyhow!("quá {} giây chưa có kết quả kiểm MCP", self.probe_timeout.as_secs_f32().ceil() as u64)),
        };
        // Đóng stdin rồi chờ runner tự thoát; không thoát kịp (hoặc lỗi) thì `tree` bị drop làm tắt cả cây tiến trình.
        drop(stdin);
        if outcome.is_ok() && tokio::time::timeout(Duration::from_secs(3), child.wait()).await.is_ok() {
            tree.disarm();
        }
        stderr_task.abort();
        outcome
    }
}

/// Chờ tới `at`; không có hạn thì chờ mãi (nhánh `select!` tương ứng bị tắt bằng điều kiện).
async fn sleep_until_opt(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending::<()>().await,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_collect;

    #[test]
    fn parses_claude_version_output() {
        assert_eq!(parse_version("2.1.326 (Claude Code)\n"), Some((2, 1, 326)));
        assert_eq!(parse_version("claude v2.0.5"), Some((2, 0, 5)));
        assert_eq!(parse_version("Claude Code 10.20.30"), Some((10, 20, 30)));
        assert_eq!(parse_version("khong co so"), None);
        assert_eq!(parse_version("1.2"), None);
        assert!(parse_version("2.1.325").unwrap() < MIN_CLAUDE_VERSION);
        assert!(parse_version("2.1.326").unwrap() >= MIN_CLAUDE_VERSION);
        assert!(parse_version("2.2.0").unwrap() >= MIN_CLAUDE_VERSION);
        assert!(parse_version("10.0.0").unwrap() >= MIN_CLAUDE_VERSION, "so sánh số, không so chuỗi");
    }

    #[tokio::test]
    async fn version_gate_rejects_old_caches_per_mtime_and_tolerates_unreadable() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration as D, SystemTime};
        let cache = VersionCache::default();
        let exe = PathBuf::from("C:/x/claude.exe");
        let calls = AtomicUsize::new(0);
        let t0 = SystemTime::UNIX_EPOCH + D::from_secs(100);
        let t1 = SystemTime::UNIX_EPOCH + D::from_secs(200);
        let reader = |out: &'static str| {
            let calls = &calls;
            move || async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(out.to_string())
            }
        };

        // Bản cũ bị từ chối với thông báo nêu đường dẫn, bản đang có và bản cần; kết quả được nhớ.
        let err = cache.check(&exe, Some(t0), reader("2.1.300 (Claude Code)")).await.unwrap_err();
        assert!(err.contains("claude.exe") && err.contains("2.1.300") && err.contains("2.1.326") && err.contains("cập nhật"), "{err}");
        assert!(cache.check(&exe, Some(t0), reader("9.9.9")).await.is_err(), "cùng mtime: dùng kết quả đã nhớ, không hỏi lại");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // File đổi (mtime khác): hỏi lại và nhận bản mới.
        assert!(cache.check(&exe, Some(t1), reader("2.1.326 (Claude Code)")).await.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(cache.check(&exe, Some(t1), reader("0.0.1")).await.is_ok(), "đã nhớ bản đủ mới");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Không đọc được phiên bản: cho qua, và cũng được nhớ theo (đường dẫn, mtime) để không chờ lại mỗi lượt; file đổi thì hỏi lại.
        let other = PathBuf::from("C:/y/claude.exe");
        let before = calls.load(Ordering::SeqCst);
        let unreadable = |c: &AtomicUsize| { c.fetch_add(1, Ordering::SeqCst); async { None::<String> } };
        assert!(cache.check(&other, Some(t0), || unreadable(&calls)).await.is_ok());
        assert!(cache.check(&other, Some(t0), || unreadable(&calls)).await.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), before + 1, "kết quả không đọc được cũng được nhớ");
        assert!(cache.check(&other, Some(t1), reader("1.0.0")).await.is_err(), "file đổi: hỏi lại");
    }

    #[tokio::test]
    async fn missing_claude_exe_does_not_block_the_run() {
        // Không chạy được `--version` thì cho qua (chỉ cảnh báo): lỗi, nếu có, phải đến từ runner chứ không từ cổng phiên bản.
        let (_, entry) = script("ver-missing", "process.exit(0);");
        let rt = ClaudeSdkRuntime::new(&entry)
            .with_ready_timeout(Duration::from_millis(1500))
            .with_claude_exe(Some(PathBuf::from("Z:/khong/co/claude.exe")));
        assert!(rt.check_claude_exe().await.is_ok());
    }

    fn request() -> RunRequest {
        serde_json::from_value(serde_json::json!({
            "run_id": "00000000-0000-0000-0000-000000000000",
            "agent": { "name": "a", "description": "d", "model": "m", "runtime": "claude-sdk", "tools": [], "prompt": "p" },
            "prompt": "x",
            "cwd": ".",
        }))
        .unwrap()
    }

    fn script(tag: &str, body: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("studio-runtime-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("fake-runner.cjs");
        let prelude = "require('fs').writeFileSync(require('path').join(__dirname, 'pid'), String(process.pid));\n";
        std::fs::write(&entry, format!("{prelude}{body}")).unwrap();
        (dir, entry)
    }

    fn process_alive(pid: u32) -> bool {
        #[cfg(windows)]
        {
            let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
        }
        #[cfg(unix)]
        {
            std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().map(|s| s.success()).unwrap_or(false)
        }
    }

    async fn assert_error_and_killed(tag: &str, body: &str, expect: &[&str]) {
        let (dir, entry) = script(tag, body);
        let rt = ClaudeSdkRuntime::new(&entry).with_ready_timeout(Duration::from_millis(1500));
        let started = std::time::Instant::now();
        let events = run_collect(&rt, request()).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(10), "phải báo lỗi nhanh, không treo: {:?}", started.elapsed());
        match events.as_slice() {
            [RunEvent::Error { message, .. }] => {
                for part in expect {
                    assert!(message.contains(part), "thiếu {part:?} trong {message:?}");
                }
            }
            other => panic!("{other:?}"),
        }
        let pid: u32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        for _ in 0..50 {
            if !process_alive(pid) {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("runner sai phiên bản vẫn còn chạy (pid {pid})");
    }

    /// Runner cũ: không bao giờ chào, chỉ chờ stdin đóng.
    #[tokio::test]
    async fn runner_without_hello_fails_fast_and_is_killed() {
        assert_error_and_killed(
            "nohello",
            "process.stdin.resume(); process.stdin.on('end', () => process.exit(0));",
            &["runner không phản hồi sau 2 giây", "npm run build", "npm run package"],
        )
        .await;
    }

    #[tokio::test]
    async fn runner_with_wrong_protocol_fails_fast_and_is_killed() {
        assert_error_and_killed(
            "wrongproto",
            r#"process.stdout.write(JSON.stringify({type:'ready',protocol:1})+String.fromCharCode(10)); setInterval(() => {}, 1000);"#,
            &["không đúng phiên bản giao thức (cần protocol 3)", "npm run build", "npm run package"],
        )
        .await;
    }

    /// Runner chết trước khi chào: báo mã thoát và các dòng stderr cuối, không nhầm với sai phiên bản giao thức.
    #[tokio::test]
    async fn runner_exiting_before_ready_reports_status_and_stderr() {
        let (dir, entry) = script("early-exit", "console.error('thiếu module X'); process.exit(3);");
        let rt = ClaudeSdkRuntime::new(&entry).with_ready_timeout(Duration::from_secs(10));
        let events = run_collect(&rt, request()).await.unwrap();
        match events.as_slice() {
            [RunEvent::Error { message, .. }] => {
                assert!(message.contains("runner thoát trước khi báo sẵn sàng"), "{message}");
                assert!(message.contains("3"), "mã thoát: {message}");
                assert!(message.contains("thiếu module X"), "stderr: {message}");
                assert!(!message.contains("không đúng phiên bản"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Dừng trong lúc bắt tay (chưa gửi yêu cầu): lỗi có cấu trúc `cancelled_before_start` để engine ghi chi phí 0.
    #[tokio::test]
    async fn cancel_during_handshake_reports_cancelled_before_start() {
        let (dir, entry) = script("cancel-hs", "setInterval(() => {}, 1000);");
        let rt = ClaudeSdkRuntime::new(&entry).with_ready_timeout(Duration::from_secs(30));
        let (tx, cancel) = CancelSignal::channel(Duration::from_secs(1));
        let (etx, mut erx) = mpsc::channel(8);
        let run = tokio::spawn(async move { rt.run_with_cancel(request(), etx, cancel).await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        tx.send(true).unwrap();
        run.await.unwrap().unwrap();
        match erx.recv().await {
            Some(RunEvent::Error { message, cost_usd, num_turns, subtype, .. }) => {
                assert_eq!(message, "đã dừng theo yêu cầu");
                assert_eq!((cost_usd, num_turns, subtype.as_deref()), (None, Some(0), Some("cancelled_before_start")));
            }
            other => panic!("{other:?}"),
        }
        let pid: u32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        for _ in 0..50 {
            if !process_alive(pid) {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("runner vẫn còn chạy sau khi dừng lúc bắt tay");
    }

    /// Chào đúng: dòng `ready` không được chuyển tiếp, yêu cầu tới runner như một dòng, sự kiện chảy bình thường.
    #[tokio::test]
    async fn runner_with_matching_hello_runs_normally() {
        let body = r#"
process.stdout.write(JSON.stringify({type:'ready',protocol:3})+'\n');
let buf = '';
process.stdin.on('data', d => {
  buf += d;
  const i = buf.indexOf('\n');
  if (i < 0) return;
  const req = JSON.parse(buf.slice(0, i));
  process.stdout.write(JSON.stringify({type:'done',result:'xong '+req.prompt,num_turns:1,cost_usd:0.5,usage:{input_tokens:1,output_tokens:1},duration_ms:1})+'\n');
});
"#;
        let (dir, entry) = script("hello-ok", body);
        let rt = ClaudeSdkRuntime::new(&entry);
        let events = run_collect(&rt, request()).await.unwrap();
        match events.as_slice() {
            [RunEvent::Done { result, cost_usd, .. }] => {
                assert_eq!(result, "xong x");
                assert_eq!(*cost_usd, Some(0.5));
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn probe_servers() -> BTreeMap<String, ExternalMcp> {
        BTreeMap::from([("a".to_string(), ExternalMcp::Http { url: "https://x".into(), headers: BTreeMap::new(), always_load: false })])
    }

    /// Thăm dò: hello 3 → đọc đúng một dòng probe_mcp (kèm cwd) → in mcp_status → thoát.
    #[tokio::test]
    async fn probe_returns_mcp_status() {
        let body = r#"
process.stdout.write(JSON.stringify({type:'ready',protocol:3})+'\n');
let buf = '';
process.stdin.on('data', d => {
  buf += d;
  const i = buf.indexOf('\n');
  if (i < 0) return;
  const req = JSON.parse(buf.slice(0, i));
  const ok = req.type === 'probe_mcp' && req.servers.a.url === 'https://x' && typeof req.cwd === 'string';
  process.stdout.write(JSON.stringify({type:'mcp_status',servers:[{name:'a',status:ok?'connected':'failed',tools:2}]})+'\n');
  process.exit(0);
});
"#;
        let (dir, entry) = script("probe-ok", body);
        let rt = ClaudeSdkRuntime::new(&entry);
        let states = rt.probe_mcp(probe_servers(), Some(dir.clone())).await.unwrap();
        assert_eq!(states.len(), 1);
        assert_eq!((states[0].name.as_str(), states[0].status.as_str(), states[0].tools), ("a", "connected", Some(2)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn probe_error_event_becomes_err() {
        let body = r#"
process.stdout.write(JSON.stringify({type:'ready',protocol:3})+'\n');
process.stdin.on('data', () => {
  process.stdout.write(JSON.stringify({type:'error',message:'hỏng rồi'})+'\n');
  process.exit(1);
});
"#;
        let (dir, entry) = script("probe-err", body);
        let rt = ClaudeSdkRuntime::new(&entry);
        let err = rt.probe_mcp(probe_servers(), None).await.unwrap_err();
        assert!(err.to_string().contains("hỏng rồi"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn probe_timeout_kills_runner() {
        let body = r#"
process.stdout.write(JSON.stringify({type:'ready',protocol:3})+'\n');
process.stdin.resume();
setInterval(() => {}, 1000);
"#;
        let (dir, entry) = script("probe-timeout", body);
        let rt = ClaudeSdkRuntime::new(&entry).with_probe_timeout(Duration::from_millis(1200));
        let started = std::time::Instant::now();
        let err = rt.probe_mcp(probe_servers(), None).await.unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        assert!(err.to_string().contains("chưa có kết quả kiểm MCP"), "{err}");
        let pid: u32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        for _ in 0..50 {
            if !process_alive(pid) {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("runner vẫn còn chạy sau khi quá hạn thăm dò (pid {pid})");
    }

    #[tokio::test]
    async fn probe_wrong_protocol_is_err() {
        let body = r#"process.stdout.write(JSON.stringify({type:'ready',protocol:1})+'\n'); setInterval(() => {}, 1000);"#;
        let (dir, entry) = script("probe-proto", body);
        let rt = ClaudeSdkRuntime::new(&entry);
        let err = rt.probe_mcp(probe_servers(), None).await.unwrap_err();
        assert!(err.to_string().contains("không đúng phiên bản giao thức"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
