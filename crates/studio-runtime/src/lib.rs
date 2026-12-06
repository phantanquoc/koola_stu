//! Ranh giới giữa Rust và vòng lặp agent.
//!
//! Mọi runtime nhận cùng một `RunRequest` và đẩy về cùng một dòng `RunEvent`.
//! Thêm runtime mới (Codex, Antigravity…) chỉ là thêm một impl của trait này.

mod claude_sdk;
mod managed;
mod sse;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use studio_core::{ExternalMcp, McpServerState, RunEvent, RunRequest};
use tokio::sync::{mpsc, watch};

pub use claude_sdk::{ClaudeSdkRuntime, PROBE_TIMEOUT, PROTOCOL_VERSION, READY_TIMEOUT};
pub use managed::{ManagedAgentsConfig, ManagedAgentsRuntime};

/// Thời gian tối đa runtime chờ một lượt dừng nhẹ (interrupt) trước khi tắt cả cây tiến trình.
pub const CANCEL_GRACE: Duration = Duration::from_secs(10);

/// Tín hiệu dừng gửi cho một lượt chạy: engine bật `true` khi người dùng bấm Dừng.
///
/// Runtime tự quyết cách dừng: `claude-sdk` xin runner interrupt rồi chờ tối đa `grace` để nhận chi phí đã tiêu;
/// quá hạn thì tắt cả cây tiến trình. Runtime không có cách dừng nhẹ thì dừng ngay.
#[derive(Debug, Clone)]
pub struct CancelSignal {
    rx: watch::Receiver<bool>,
    /// Thời gian chờ dừng nhẹ trước khi tắt cứng.
    pub grace: Duration,
}

impl CancelSignal {
    /// Cặp (bên gửi, tín hiệu). `tx.send(true)` để dừng.
    pub fn channel(grace: Duration) -> (watch::Sender<bool>, CancelSignal) {
        let (tx, rx) = watch::channel(false);
        (tx, CancelSignal { rx, grace })
    }

    /// Tín hiệu không bao giờ bật (CLI, test): bên gửi bị bỏ nên `cancelled()` chờ mãi.
    pub fn never() -> CancelSignal {
        CancelSignal::channel(CANCEL_GRACE).1
    }

    /// Hoàn tất khi đã có yêu cầu dừng. Chờ mãi nếu không bao giờ có.
    pub async fn cancelled(&mut self) {
        loop {
            if *self.rx.borrow_and_update() {
                return;
            }
            if self.rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }
}

#[async_trait]
pub trait AgentRuntime: Send + Sync {
    /// Tên ngắn để ghi log và lưu vào DB.
    fn name(&self) -> &'static str;

    /// `true` nếu `cost_usd` runtime báo là TỔNG TÍCH LUỸ theo phiên (`RunRequest.session`, nối tiếp qua `resume`) như Agent SDK,
    /// nên chi phí riêng của một lượt là hiệu với lượt trước cùng phiên. `false` (mặc định): `cost_usd` đã là chi phí của riêng lượt
    /// (Managed Agents báo `list_cost` của từng session).
    fn reports_session_total(&self) -> bool {
        false
    }

    /// Chạy một lượt. Gửi sự kiện vào `events` đến khi gặp `Done` hoặc `Error`.
    /// Khi `cancel` bật, runtime dừng lượt chạy và vẫn nên gửi sự kiện kết thúc (`Error`, kèm chi phí nếu biết).
    /// Engine còn có hạn chót cứng: quá `grace` + một đoạn đệm mà chưa xong thì abort task đang gọi hàm này.
    async fn run_with_cancel(&self, req: RunRequest, events: mpsc::Sender<RunEvent>, cancel: CancelSignal) -> Result<()>;

    /// Thăm dò kết nối các MCP server ngoài (không chạy agent). Mặc định: runtime không hỗ trợ.
    async fn probe_mcp(&self, _servers: BTreeMap<String, ExternalMcp>, _cwd: Option<PathBuf>) -> Result<Vec<McpServerState>> {
        anyhow::bail!("runtime này không hỗ trợ kiểm MCP")
    }

    /// Chạy không có tín hiệu dừng (CLI, test).
    async fn run(&self, req: RunRequest, events: mpsc::Sender<RunEvent>) -> Result<()> {
        self.run_with_cancel(req, events, CancelSignal::never()).await
    }
}

/// Chạy rồi gom toàn bộ sự kiện. Tiện cho CLI và test.
pub async fn run_collect(rt: &dyn AgentRuntime, req: RunRequest) -> Result<Vec<RunEvent>> {
    let (tx, mut rx) = mpsc::channel(256);
    let fut = rt.run(req, tx);
    let collect = async {
        let mut out = Vec::new();
        while let Some(ev) = rx.recv().await {
            out.push(ev);
        }
        out
    };
    let (res, events) = tokio::join!(fut, collect);
    res?;
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_signal_fires_once_sent_and_never_otherwise() {
        let (tx, mut sig) = CancelSignal::channel(Duration::from_secs(1));
        assert!(!sig.is_cancelled());
        assert!(tokio::time::timeout(Duration::from_millis(50), sig.cancelled()).await.is_err(), "chưa gửi thì chờ mãi");
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(1), sig.cancelled()).await.expect("đã gửi thì xong ngay");
        assert!(sig.is_cancelled());

        let mut never = CancelSignal::never();
        assert!(tokio::time::timeout(Duration::from_millis(50), never.cancelled()).await.is_err());
    }
}
