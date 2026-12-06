//! Giao thức giữa Rust và mọi runtime agent.
//!
//! Bắt tay: ngay khi chạy, runner ghi dòng `{"type":"ready","protocol":2}` (không phải `RunEvent`); Rust chờ dòng này trước khi
//! gửi yêu cầu (xem `PROTOCOL_VERSION` trong studio-runtime và protocol.ts).
//!
//! Runner TS (`runner-claude/src/protocol.ts`) đọc `RunRequest` từ DÒNG ĐẦU của stdin và ghi
//! `RunEvent` ra stdout, mỗi dòng một JSON. Rust giữ stdin mở suốt lượt chạy để gửi thêm lệnh
//! điều khiển (`RunControl`, hiện chỉ có `cancel`); đóng stdin khi lượt chạy đã xong, hoặc đóng sớm
//! để báo runner dừng. Sửa file này thì sửa cả file TS.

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
