//! Giao thức giữa Rust và mọi runtime agent.
//!
//! Bắt tay: ngay khi chạy, runner ghi dòng `{"type":"ready","protocol":3}` (không phải `RunEvent`); Rust chờ dòng này trước khi
//! gửi yêu cầu (xem `PROTOCOL_VERSION` trong studio-runtime và protocol.ts). Protocol 3 thêm `RunRequest::mcp_servers`,
//! yêu cầu thăm dò `McpProbeRequest` (dòng đầu thay cho `RunRequest`) và sự kiện `McpStatus`.
//!
//! Runner TS (`runner-claude/src/protocol.ts`) đọc `RunRequest` từ DÒNG ĐẦU của stdin và ghi
//! `RunEvent` ra stdout, mỗi dòng một JSON. Rust giữ stdin mở suốt lượt chạy để gửi thêm lệnh
//! điều khiển (`RunControl`, hiện chỉ có `cancel`); đóng stdin khi lượt chạy đã xong, hoặc đóng sớm
//! để báo runner dừng. Sửa file này thì sửa cả file TS.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent::AgentDef;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRequest {
    pub run_id: Uuid,
    pub agent: AgentDef,
    pub prompt: String,
    /// Thư mục làm việc (worktree của agent).
    pub cwd: PathBuf,
    /// Trần chi phí cho một lượt chạy, tính bằng USD.
    #[serde(default)]
    pub max_budget_usd: Option<f64>,
    /// MCP server của studio cho lượt chạy này (chỉ có khi vai khai báo tool `studio.*`).
    #[serde(default)]
    pub mcp: Option<McpAccess>,
    /// Phiên hội thoại nối tiếp qua nhiều lượt (chat với lead). `None`: lượt chạy độc lập,
    /// không lưu phiên. Runtime không hỗ trợ phiên thì bỏ qua.
    #[serde(default)]
    pub session: Option<SessionSpec>,
    /// Thư mục agent được đọc thêm (chỉ đọc), ví dụ repo code của project khi team báo cáo chạy ở thư mục riêng.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_dirs: Vec<PathBuf>,
    /// Chế độ sửa trực tiếp: agent làm thẳng trong repo của người dùng nên guard chặn các dạng lệnh git ghi thường
    /// gặp (chỉ cho status, diff, log...). Đây là hàng rào chống nhầm, không phải ranh giới an ninh: bảo đảm thật là app kiểm
    /// HEAD/nhánh trước khi Commit. Việc commit là của người dùng, trong app.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub git_read_only: bool,
    /// MCP server ngoài (đã giải `${VAR}` và gắn giá trị bí mật) cho lượt chạy này, khoá theo tên server.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_servers: BTreeMap<String, ExternalMcp>,
}

/// Một MCP server ngoài đã sẵn sàng để runner kết nối. Chứa giá trị bí mật (header/env) nên `Debug` chỉ in tên khoá.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ExternalMcp {
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        always_load: bool,
    },
    Sse {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        always_load: bool,
    },
    Stdio {
        command: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        always_load: bool,
    },
}

impl std::fmt::Debug for ExternalMcp {
    /// Không in giá trị header/env: bí mật không được lọt vào log qua `{:?}` của `RunRequest`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExternalMcp::Http { url, headers, always_load } | ExternalMcp::Sse { url, headers, always_load } => {
                let kind = if matches!(self, ExternalMcp::Http { .. }) { "Http" } else { "Sse" };
                f.debug_struct(kind)
                    .field("url", url)
                    .field("headers", &headers.keys().collect::<Vec<_>>())
                    .field("always_load", always_load)
                    .finish()
            }
            ExternalMcp::Stdio { command, args, env, always_load } => f
                .debug_struct("Stdio")
                .field("command", command)
                .field("args", args)
                .field("env", &env.keys().collect::<Vec<_>>())
                .field("always_load", always_load)
                .finish(),
        }
    }
}

/// Dòng stdin đầu tiên thay cho `RunRequest`: chỉ thăm dò kết nối các MCP server rồi runner trả `McpStatus` và thoát.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpProbeRequest {
    #[serde(rename = "type")]
    pub kind: ProbeTag,
    pub servers: BTreeMap<String, ExternalMcp>,
}

impl McpProbeRequest {
    pub fn new(servers: BTreeMap<String, ExternalMcp>) -> Self {
        McpProbeRequest { kind: ProbeTag::ProbeMcp, servers }
    }
}

/// Thẻ `type` cố định `"probe_mcp"` của `McpProbeRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProbeTag {
    #[serde(rename = "probe_mcp")]
    ProbeMcp,
}

/// Trạng thái kết nối của một MCP server ngoài.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerState {
    pub name: String,
    /// `connected` | `failed` | `needs-auth` | `pending` | `disabled` | `skipped`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<u32>,
    /// `true` khi biết danh sách tool và mọi tool đều có `annotations.readOnly === true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_read_only: Option<bool>,
}

/// Phiên Agent SDK: lượt đầu tạo phiên với `id` cho trước, các lượt sau `resume` đúng phiên đó.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSpec {
    pub id: String,
    pub resume: bool,
}

/// Địa chỉ và token MCP của studio. Token gắn với đúng một lượt chạy và hết hạn khi lượt chạy xong.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpAccess {
    pub url: String,
    pub token: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_input_tokens += other.cache_read_input_tokens;
        self.cache_creation_input_tokens += other.cache_creation_input_tokens;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    Text { text: String },
    ToolUse { id: String, name: String, input: serde_json::Value },
    ToolResult { tool_use_id: String, is_error: bool, content: String },
    /// Token của một lần gọi model.
    Usage { usage: Usage },
    /// Kết thúc lượt chạy. `cost_usd` là số runtime báo, có thể thiếu.
    Done {
        result: String,
        num_turns: u32,
        cost_usd: Option<f64>,
        usage: Usage,
        duration_ms: u64,
    },
    /// Lượt chạy kết thúc không thành công (hoặc bị dừng). Các trường sau `message` chỉ có khi runtime biết chi phí
    /// (kết quả lỗi của SDK: hết ngân sách, hết lượt, bị dừng nhẹ...); vắng mặt ở Managed Agents và runner cũ.
    Error {
        message: String,
        /// Chi phí tích luỹ của PHIÊN SDK tới lúc lượt kết thúc (xem `cost_usd` của `Done`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        num_turns: Option<u32>,
        /// Subtype kết quả của SDK, ví dụ `error_max_budget_usd`, `error_during_execution`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subtype: Option<String>,
    },
    /// Trạng thái các MCP server ngoài (runner gửi sau khi SDK khởi tạo, hoặc để trả lời `McpProbeRequest`). Không kết thúc lượt chạy.
    McpStatus { servers: Vec<McpServerState> },
    /// Thông báo của engine cho người dùng (ví dụ file hướng dẫn của repo bị cắt bớt). Không kết thúc lượt chạy.
    Notice { message: String },
}

impl RunEvent {
    /// Lỗi chỉ có thông điệp, không kèm chi phí.
    pub fn error(message: impl Into<String>) -> Self {
        RunEvent::Error { message: message.into(), cost_usd: None, usage: None, num_turns: None, subtype: None }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, RunEvent::Done { .. } | RunEvent::Error { .. })
    }
}

/// Lệnh điều khiển Rust gửi cho runner qua stdin, sau dòng `RunRequest` (mỗi dòng một JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunControl {
    /// Dừng nhẹ: runner interrupt SDK, rồi trả sự kiện `Error` kèm chi phí đã tiêu.
    Cancel,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cờ git chỉ đọc: mặc định tắt và không xuất hiện trong JSON gửi runner; bật thì có `git_read_only: true`.
    #[test]
    fn git_read_only_flag_is_optional_on_the_wire() {
        let agent = serde_json::json!({
            "name": "a", "description": "d", "model": "m", "runtime": "claude-sdk", "tools": [], "prompt": "p"
        });
        let base = serde_json::json!({ "run_id": Uuid::nil(), "agent": agent, "prompt": "x", "cwd": "." });
        let off: RunRequest = serde_json::from_value(base.clone()).unwrap();
        assert!(!off.git_read_only);
        assert!(serde_json::to_value(&off).unwrap().get("git_read_only").is_none());
        let mut on = base;
        on["git_read_only"] = true.into();
        let on: RunRequest = serde_json::from_value(on).unwrap();
        assert!(on.git_read_only);
        assert_eq!(serde_json::to_value(&on).unwrap()["git_read_only"], true);
    }

    fn base_request() -> serde_json::Value {
        let agent = serde_json::json!({
            "name": "a", "description": "d", "model": "m", "runtime": "claude-sdk", "tools": [], "prompt": "p"
        });
        serde_json::json!({ "run_id": Uuid::nil(), "agent": agent, "prompt": "x", "cwd": "." })
    }

    /// `mcp_servers` trống thì không ghi ra; có thì đúng hình dạng runner TS đọc.
    #[test]
    fn mcp_servers_wire_shape() {
        let mut req: RunRequest = serde_json::from_value(base_request()).unwrap();
        assert!(req.mcp_servers.is_empty());
        assert!(serde_json::to_value(&req).unwrap().get("mcp_servers").is_none());
        req.mcp_servers.insert(
            "repo".into(),
            ExternalMcp::Http { url: "http://localhost:6699/mcp-repo/x".into(), headers: BTreeMap::new(), always_load: true },
        );
        req.mcp_servers.insert(
            "fs".into(),
            ExternalMcp::Stdio { command: "node".into(), args: vec!["a.js".into()], env: BTreeMap::from([("K".into(), "v".into())]), always_load: false },
        );
        req.mcp_servers.insert(
            "ev".into(),
            ExternalMcp::Sse { url: "https://e/sse".into(), headers: BTreeMap::from([("H".into(), "1".into())]), always_load: false },
        );
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["mcp_servers"]["repo"], serde_json::json!({"type":"http","url":"http://localhost:6699/mcp-repo/x","always_load":true}));
        assert_eq!(v["mcp_servers"]["fs"], serde_json::json!({"type":"stdio","command":"node","args":["a.js"],"env":{"K":"v"}}));
        assert_eq!(v["mcp_servers"]["ev"], serde_json::json!({"type":"sse","url":"https://e/sse","headers":{"H":"1"}}));
        let back: RunRequest = serde_json::from_value(v).unwrap();
        assert_eq!(back.mcp_servers, req.mcp_servers);
    }

    #[test]
    fn external_mcp_debug_hides_values() {
        let mut req: RunRequest = serde_json::from_value(base_request()).unwrap();
        req.mcp_servers.insert(
            "a".into(),
            ExternalMcp::Http { url: "https://x".into(), headers: BTreeMap::from([("Authorization".into(), "Bearer TOPSECRET".into())]), always_load: false },
        );
        req.mcp_servers.insert(
            "b".into(),
            ExternalMcp::Stdio { command: "n".into(), args: vec![], env: BTreeMap::from([("API_KEY".into(), "TOPSECRET".into())]), always_load: false },
        );
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("TOPSECRET"), "{dbg}");
        assert!(dbg.contains("Authorization") && dbg.contains("API_KEY"), "{dbg}");
    }

    #[test]
    fn probe_request_and_mcp_status() {
        let probe = McpProbeRequest::new(BTreeMap::from([("a".into(), ExternalMcp::Http { url: "https://x".into(), headers: BTreeMap::new(), always_load: false })]));
        let v = serde_json::to_value(&probe).unwrap();
        assert_eq!(v, serde_json::json!({"type":"probe_mcp","servers":{"a":{"type":"http","url":"https://x"}}}));
        assert_eq!(serde_json::from_value::<McpProbeRequest>(v).unwrap(), probe);
        assert!(serde_json::from_value::<McpProbeRequest>(serde_json::json!({"type":"other","servers":{}})).is_err());

        let ev = RunEvent::McpStatus {
            servers: vec![
                McpServerState { name: "a".into(), status: "connected".into(), error: None, tools: Some(3), tools_read_only: Some(true) },
                McpServerState { name: "b".into(), status: "failed".into(), error: Some("hỏng".into()), tools: None, tools_read_only: None },
            ],
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["type"], "mcp_status");
        assert_eq!(v["servers"][0], serde_json::json!({"name":"a","status":"connected","tools":3,"tools_read_only":true}));
        assert_eq!(v["servers"][1], serde_json::json!({"name":"b","status":"failed","error":"hỏng"}));
        assert_eq!(serde_json::from_value::<RunEvent>(v).unwrap(), ev);
        assert!(!ev.is_terminal());
    }

    /// `Error` thêm chi phí là tuỳ chọn: runner cũ/Managed Agents không có thì vẫn đọc được, và không ghi ra khi trống.
    #[test]
    fn error_event_cost_fields_are_optional() {
        let old: RunEvent = serde_json::from_str(r#"{"type":"error","message":"hỏng"}"#).unwrap();
        assert_eq!(old, RunEvent::error("hỏng"));
        assert_eq!(serde_json::to_value(&old).unwrap(), serde_json::json!({ "type": "error", "message": "hỏng" }));

        let full: RunEvent = serde_json::from_str(
            r#"{"type":"error","message":"đã dừng theo yêu cầu","cost_usd":0.42,"usage":{"input_tokens":7,"output_tokens":3},"num_turns":1,"subtype":"error_during_execution"}"#,
        )
        .unwrap();
        match full {
            RunEvent::Error { cost_usd, usage, num_turns, subtype, .. } => {
                assert_eq!(cost_usd, Some(0.42));
                assert_eq!(usage.unwrap().input_tokens, 7);
                assert_eq!(num_turns, Some(1));
                assert_eq!(subtype.as_deref(), Some("error_during_execution"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(serde_json::to_string(&RunControl::Cancel).unwrap(), r#"{"type":"cancel"}"#);
    }

    /// Các dòng mẫu đúng như runner TS ghi ra: giữ hai bên khớp nhau.
    #[test]
    fn parses_runner_lines() {
        let lines = [
            r#"{"type":"text","text":"xin chào"}"#,
            r#"{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"a.md"}}"#,
            r#"{"type":"tool_result","tool_use_id":"t1","is_error":false,"content":"ok"}"#,
            r#"{"type":"usage","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}"#,
            r#"{"type":"done","result":"xong","num_turns":2,"cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"duration_ms":1200}"#,
            r#"{"type":"error","message":"hỏng"}"#,
        ];
        for line in lines {
            serde_json::from_str::<RunEvent>(line).unwrap_or_else(|e| panic!("{line}: {e}"));
        }
    }
}
