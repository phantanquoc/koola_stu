//! MCP server tối giản (Streamable HTTP, chỉ trả JSON) để runtime gọi tool của studio.
//!
//! Chỉ cần ba phương thức: `initialize`, `tools/list`, `tools/call` (cộng `ping`). Server không
//! chủ động gửi gì cho client, nên `GET` trả 405 đúng theo đặc tả, và không cấp session id.
//! Mỗi lượt chạy có một token Bearer riêng; token hết hiệu lực khi lượt chạy xong.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{Value, json};

use crate::{Engine, tools};

/// Bản giao thức dùng khi client không nói rõ.
const FALLBACK_PROTOCOL_VERSION: &str = "2025-06-18";

pub(crate) fn router(engine: Arc<Engine>) -> Router {
    Router::new()
        .route("/mcp", post(handle).get(|| async { StatusCode::METHOD_NOT_ALLOWED }))
        .with_state(engine)
}

fn rpc_result(id: &Value, result: Value) -> Response {
    axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Response {
    axum::Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })).into_response()
}

async fn handle(State(engine): State<Arc<Engine>>, headers: HeaderMap, body: String) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    let Some(caller) = engine.caller(token) else {
        return (StatusCode::UNAUTHORIZED, "token không hợp lệ hoặc lượt chạy đã kết thúc").into_response();
    };

    let msg: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => return rpc_error(&Value::Null, -32700, &format!("JSON không hợp lệ: {e}")),
    };
    // Thông báo (không có id) và phản hồi từ client: chỉ cần xác nhận đã nhận.
    let Some(id) = msg.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => {
            let version = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(FALLBACK_PROTOCOL_VERSION);
            rpc_result(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "agent-studio", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Tool của Agent Studio: giao việc cho agent khác trong team và dùng hộp thư."
                }),
            )
        }
        "ping" => rpc_result(&id, json!({})),
        "tools/list" => rpc_result(&id, json!({ "tools": tools::definitions(&caller.allowed) })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return rpc_error(&id, -32602, "thiếu 'name'");
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            tracing::info!(run_id = %caller.run_id, agent = %caller.agent, tool = name, "gọi tool studio");
            // Lỗi của tool trả về dạng kết quả có isError để model đọc và tự sửa cách gọi.
            let (text, is_error) = match tools::call(&engine, &caller, name, &args).await {
                Ok(t) => (t, false),
                Err(e) => (e, true),
            };
            rpc_result(&id, json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        other => rpc_error(&id, -32601, &format!("không hỗ trợ phương thức '{other}'")),
    }
}
