//! Ranh giới giữa Rust và vòng lặp agent.
//!
//! Mọi runtime nhận cùng một `RunRequest` và đẩy về cùng một dòng `RunEvent`.
//! Thêm runtime mới (Codex, Antigravity…) chỉ là thêm một impl của trait này.

mod claude_sdk;
mod managed;
mod sse;

use anyhow::Result;
use async_trait::async_trait;
use studio_core::{RunEvent, RunRequest};
use tokio::sync::mpsc;

pub use claude_sdk::ClaudeSdkRuntime;
pub use managed::{ManagedAgentsConfig, ManagedAgentsRuntime};

#[async_trait]
pub trait AgentRuntime: Send + Sync {
    /// Tên ngắn để ghi log và lưu vào DB.
    fn name(&self) -> &'static str;

    /// Chạy một lượt. Gửi sự kiện vào `events` đến khi gặp `Done` hoặc `Error`.
    /// Huỷ lượt chạy bằng cách abort task đang gọi hàm này.
    async fn run(&self, req: RunRequest, events: mpsc::Sender<RunEvent>) -> Result<()>;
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
