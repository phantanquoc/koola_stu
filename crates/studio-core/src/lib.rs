//! Kiểu dùng chung của Agent Studio: định nghĩa agent và giao thức chạy.

pub mod agent;
pub mod protocol;
pub mod team;

pub use agent::{AgentDef, RuntimeKind, STUDIO_TOOL_PREFIX};
pub use protocol::{McpAccess, RunEvent, RunRequest, Usage};
pub use team::TeamDef;
