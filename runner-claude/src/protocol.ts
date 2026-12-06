// Giao thức với backend Rust. Giữ khớp với crates/studio-core/src/protocol.rs.

/**
 * Phiên bản giao thức stdin/stdout giữa Rust và runner. Giữ khớp `PROTOCOL_VERSION` trong
 * crates/studio-runtime/src/claude_sdk.rs. Tăng khi đổi cách nói chuyện (v2: request một dòng + stdin mở + lệnh cancel; v3: MCP server ngoài + sự kiện mcp_status + probe_mcp).
 */
export const PROTOCOL_VERSION = 3;

/** Dòng đầu tiên runner ghi ra stdout ngay khi chạy, trước khi chờ RunRequest. Không phải RunEvent; Rust không chuyển tiếp. */
export interface RunnerHello {
  type: "ready";
  protocol: number;
}

export type RuntimeKind = "claude-sdk" | "managed-agents";

export interface AgentDef {
  name: string;
  description: string;
  model: string;
  effort?: "low" | "medium" | "high" | "xhigh" | "max" | null;
  runtime: RuntimeKind;
  tools: string[];
  maxTurns?: number | null;
  prompt: string;
}

/** MCP server ngoài do người dùng khai báo trong app (Rust đã phân giải secret). Giữ khớp `ExternalMcp` trong protocol.rs. */
export type ExternalMcp =
  | { type: "http" | "sse"; url: string; headers?: Record<string, string>; always_load?: boolean }
  | { type: "stdio"; command: string; args?: string[]; env?: Record<string, string>; always_load?: boolean };

/** Yêu cầu kiểm kết nối: có thể thay RunRequest ở dòng đầu stdin. Runner trả đúng một `mcp_status` rồi thoát. */
export interface ProbeMcpRequest {
  type: "probe_mcp";
  servers: Record<string, ExternalMcp>;
  /** Thư mục làm việc cho server stdio; mặc định là cwd của runner. */
  cwd?: string;
}

export interface RunRequest {
  run_id: string;
  agent: AgentDef;
  prompt: string;
  cwd: string;
  max_budget_usd?: number | null;
  /** Thư mục đọc thêm (vd. repo code của dự án khi team báo cáo chạy trong thư mục riêng). Chỉ đọc, ghi vẫn giới hạn trong cwd. */
  read_dirs?: string[] | null;
  /** Chế độ sửa trực tiếp: làm thẳng trong repo của người dùng, guard chặn các dạng lệnh git ghi thường gặp (hàng rào chống nhầm, không phải ranh giới an ninh; app kiểm HEAD/nhánh trước khi Commit). */
  git_read_only?: boolean;
  mcp?: { url: string; token: string } | null;
  /** MCP server ngoài (khoá = tên server). Vắng khi không có. */
  mcp_servers?: Record<string, ExternalMcp> | null;
  /** Phiên nối tiếp qua nhiều lượt (chat với lead). Lượt đầu tạo phiên với id này, các lượt sau resume. */
  session?: { id: string; resume: boolean } | null;
}

export interface Usage {
  input_tokens: number;
  output_tokens: number;
  cache_read_input_tokens: number;
  cache_creation_input_tokens: number;
}

/** Trạng thái một MCP server ngoài. `status`: connected | failed | needs-auth | pending | disabled | skipped. */
export interface McpServerState {
  name: string;
  status: string;
  error?: string;
  /** Số tool, khi đã biết. */
  tools?: number;
  /** true nếu danh sách tool đã biết, không rỗng và MỌI tool có annotations.readOnly === true; false nếu đã biết mà không phải; vắng nếu chưa biết. */
  tools_read_only?: boolean;
}

export type RunEvent =
  | { type: "mcp_status"; servers: McpServerState[] }
  | { type: "text"; text: string }
  | { type: "tool_use"; id: string; name: string; input: unknown }
  | { type: "tool_result"; tool_use_id: string; is_error: boolean; content: string }
  | { type: "usage"; usage: Usage }
  | { type: "done"; result: string; num_turns: number; cost_usd: number | null; usage: Usage; duration_ms: number }
  | {
      type: "error";
      message: string;
      /** Có khi lỗi đến từ kết quả của SDK (hết ngân sách, hết lượt, bị dừng...): chi phí tích luỹ của PHIÊN SDK tới lúc đó. */
      cost_usd?: number | null;
      usage?: Usage;
      num_turns?: number;
      /** Subtype kết quả của SDK, ví dụ error_max_budget_usd, error_during_execution. */
      subtype?: string;
    };

/**
 * Lệnh điều khiển Rust gửi cho runner sau dòng RunRequest (stdin GIỮ MỞ suốt lượt chạy).
 * `cancel`: dừng nhẹ (interrupt); runner trả sự kiện `error` kèm chi phí rồi thoát.
 * Rust đóng stdin khi lượt chạy đã xong; đóng sớm hơn (trước khi có kết quả) cũng được hiểu là dừng.
 */
export type ControlMessage = { type: "cancel" };
