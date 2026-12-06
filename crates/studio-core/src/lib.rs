//! Kiểu dùng chung của KOOLA_Studio: định nghĩa agent và giao thức chạy.

pub mod agent;
pub mod protocol;
pub mod project;
pub mod mcp;
mod common;
pub mod template;
pub mod catalog;

pub use agent::{AgentDef, RuntimeKind, STUDIO_TOOL_PREFIX, check_agent_name, is_modifying_tool};
pub use catalog::{AgentView, Source, TeamView, check_new_team_slug, check_team_rules, composition_warnings, merge_agents, merge_teams};
pub use project::ProjectDef;
pub use mcp::{McpSource, McpTransport, McpServerDef};
pub use protocol::{ExternalMcp, McpAccess, McpProbeRequest, McpServerState, RunControl, RunEvent, RunRequest, SessionSpec, Usage};
pub use template::{TeamKind, TeamTemplate};
