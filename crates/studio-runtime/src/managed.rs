//! Adapter Claude Managed Agents (beta), gọi REST + SSE trực tiếp.
//!
//! Anthropic không có SDK Rust chính thức, nên adapter dùng HTTP thô theo tài
//! liệu Managed Agents. Agent và environment được tạo MỘT lần rồi ghi id vào
//! file khoá (`.studio/managed-agents.lock.json`); mỗi lượt chạy chỉ tạo session.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use futures::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use studio_core::{AgentDef, RunEvent, RunRequest, Usage};
use tokio::sync::{Mutex, mpsc};

use crate::{AgentRuntime, CancelSignal, sse};

const API_VERSION: &str = "2026-10-21";
const BETA: &str = "managed-agents-2026-04-01";

#[derive(Debug, Clone)]
pub struct ManagedAgentsConfig {
    pub api_key: String,
    pub base_url: String,
    /// Dùng environment có sẵn; để trống thì tạo một cái và ghi vào file khoá.
    pub environment_id: Option<String>,
    pub lock_path: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct LockFile {
    environment_id: Option<String>,
    /// `<tên vai>@<dấu vân tay nội dung>` → (id agent từ xa, nội dung đã tạo). Khoá cũ chỉ theo tên vai không còn được dùng.
    agents: BTreeMap<String, LockedAgent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LockedAgent {
    id: String,
    body: Value,
}

pub struct ManagedAgentsRuntime {
    http: reqwest::Client,
    cfg: ManagedAgentsConfig,
    lock: Mutex<LockFile>,
}

impl ManagedAgentsRuntime {
    pub fn new(cfg: ManagedAgentsConfig) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", HeaderValue::from_str(&cfg.api_key).context("API key không hợp lệ")?);
        headers.insert("anthropic-version", HeaderValue::from_static(API_VERSION));
        headers.insert("anthropic-beta", HeaderValue::from_static(BETA));
        let http = reqwest::Client::builder().default_headers(headers).build()?;
        let lock = match std::fs::read_to_string(&cfg.lock_path) {
            Ok(text) => serde_json::from_str(&text).context("file khoá hỏng")?,
            Err(_) => LockFile::default(),
        };
        Ok(Self { http, cfg, lock: Mutex::new(lock) })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.cfg.base_url.trim_end_matches('/'), path)
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let resp = self.http.post(self.url(path)).json(body).send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            bail!("POST {path} trả về {status}: {text}");
        }
        Ok(serde_json::from_str(&text)?)
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let resp = self.http.get(self.url(path)).send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            bail!("GET {path} trả về {status}: {text}");
        }
        Ok(serde_json::from_str(&text)?)
    }

    fn save_lock(&self, lock: &LockFile) -> Result<()> {
        if let Some(dir) = self.cfg.lock_path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.cfg.lock_path, serde_json::to_string_pretty(lock)?)?;
        Ok(())
    }

    async fn ensure_environment(&self) -> Result<String> {
        if let Some(id) = &self.cfg.environment_id {
            return Ok(id.clone());
        }
        let mut lock = self.lock.lock().await;
        if let Some(id) = &lock.environment_id {
            return Ok(id.clone());
        }
        let env = self
            .post(
                "/v1/environments",
                &json!({
                    "name": "agent-studio",
                    "config": {
                        "type": "cloud",
                        "networking": { "type": "limited", "allow_package_managers": true, "allow_mcp_servers": true }
                    }
                }),
            )
            .await?;
        let id = env["id"].as_str().context("environment không có id")?.to_string();
        lock.environment_id = Some(id.clone());
        self.save_lock(&lock)?;
        Ok(id)
    }

    /// Mỗi định nghĩa agent ĐẦY ĐỦ (kể cả prompt, vốn khác nhau theo project: hướng dẫn repo + bài học) có một agent từ xa riêng,
    /// khoá theo tên vai + dấu vân tay của nội dung. Không bao giờ cập nhật agent đang có: session luôn gắn với đúng agent tạo
    /// cho đúng prompt đó, nên hai prompt khác nhau không thể dùng chung (lượt chạy song song ở hai project không lẫn prompt).
    async fn ensure_agent(&self, def: &AgentDef) -> Result<String> {
        let body = agent_body(def);
        let key = agent_key(&def.name, &body);
        let mut lock = self.lock.lock().await;
        if let Some(locked) = lock.agents.get(&key) {
            if locked.body != body {
                bail!("hai định nghĩa agent '{}' trùng dấu vân tay; không dùng chung agent từ xa", def.name);
            }
            return Ok(locked.id.clone());
        }
        let agent = self.post("/v1/agents", &body).await?;
        let id = agent["id"].as_str().context("agent không có id")?.to_string();
        lock.agents.insert(key, LockedAgent { id: id.clone(), body });
        self.save_lock(&lock)?;
        Ok(id)
    }
}

/// Đổi tên tool kiểu Claude Code sang tên trong `agent_toolset_20260401`.
fn toolset_name(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "Bash" => "bash",
        "Read" => "read",
        "Write" => "write",
        "Edit" => "edit",
        "Glob" => "glob",
        "Grep" => "grep",
        "WebFetch" => "web_fetch",
        "WebSearch" => "web_search",
        _ => return None,
    })
}

/// Khoá trong file khoá: `<tên vai>@<FNV-1a 64 bit của nội dung agent>` (ổn định giữa các lần chạy, khác `DefaultHasher`).
fn agent_key(name: &str, body: &Value) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in body.to_string().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{name}@{h:016x}")
}

fn agent_body(def: &AgentDef) -> Value {
    let mut model = json!({ "id": def.model });
    if let Some(effort) = &def.effort {
        model["effort"] = json!(effort);
    }
    // Tắt mọi tool rồi chỉ bật những tool vai này khai báo.
    let configs: Vec<Value> = def
        .tools
        .iter()
        .filter_map(|t| toolset_name(t))
        .map(|name| json!({ "name": name, "enabled": true }))
        .collect();
    let mut body = json!({
        "name": def.name,
        "model": model,
        "system": def.prompt,
        "tools": [{
            "type": "agent_toolset_20260401",
            "default_config": { "enabled": false, "permission_policy": { "type": "auto" } },
            "configs": configs
        }]
    });
    if !def.description.is_empty() {
        body["description"] = json!(def.description);
    }
    body
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn u(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

#[async_trait]
impl AgentRuntime for ManagedAgentsRuntime {
    fn name(&self) -> &'static str {
        "managed-agents"
    }

    /// Managed Agents không có dừng nhẹ kèm chi phí: nhận tín hiệu dừng thì bỏ stream ngay (như khi engine abort).
    async fn run_with_cancel(&self, req: RunRequest, events: mpsc::Sender<RunEvent>, mut cancel: CancelSignal) -> Result<()> {
        tokio::select! {
            r = self.run_session(req, events.clone()) => r,
            _ = cancel.cancelled() => {
                let _ = events.send(RunEvent::error("người dùng đã dừng lượt chạy")).await;
                Ok(())
            }
        }
    }
}

impl ManagedAgentsRuntime {
    async fn run_session(&self, req: RunRequest, events: mpsc::Sender<RunEvent>) -> Result<()> {
        let started = Instant::now();
        let env_id = self.ensure_environment().await?;
        let agent_id = self.ensure_agent(&req.agent).await?;

        let mut session_body = json!({
            "agent": agent_id,
            "environment_id": env_id,
            "title": format!("{} · {}", req.agent.name, req.run_id),
        });
        if let Some(usd) = req.max_budget_usd {
            let cents = (usd * 100.0).round().max(1.0) as u64;
            session_body["budget"] =
                json!({ "type": "limit", "max_list_cost": { "amount": cents.to_string(), "currency": "USD" } });
        }
        let session = self.post("/v1/sessions", &session_body).await?;
        let sid = session["id"].as_str().context("session không có id")?.to_string();
        tracing::info!(run_id = %req.run_id, session = %sid, "đã tạo session Managed Agents");

        // Mở stream TRƯỚC khi gửi tin, để không lỡ sự kiện đầu.
        let resp = self
            .http
            .get(self.url(&format!("/v1/sessions/{sid}/events/stream")))
            .header("accept", "text/event-stream")
            .send()
            .await?
            .error_for_status()?;
        let mut stream = Box::pin(sse::parse(resp.bytes_stream()));

        self.post(
            &format!("/v1/sessions/{sid}/events"),
            &json!({ "events": [{ "type": "user.message", "content": [{ "type": "text", "text": req.prompt }] }] }),
        )
        .await?;

        let mut usage = Usage::default();
        let mut turns = 0u32;
        let mut last_text = String::new();
        let send = |ev: RunEvent| {
            let events = events.clone();
            async move { events.send(ev).await.is_ok() }
        };

        while let Some(item) = stream.next().await {
            let ev: Value = match item.and_then(|e| Ok(serde_json::from_str(&e.data)?)) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("bỏ qua sự kiện SSE lỗi: {e}");
                    continue;
                }
            };
            let id = ev["id"].as_str().unwrap_or_default().to_string();
            match ev["type"].as_str().unwrap_or_default() {
                "agent.message" => {
                    let text = text_of(&ev["content"]);
                    if !text.is_empty() {
                        last_text = text.clone();
                        if !send(RunEvent::Text { text }).await {
                            break;
                        }
                    }
                }
                "agent.tool_use" | "agent.mcp_tool_use" => {
                    let name = ev["name"].as_str().unwrap_or("?").to_string();
                    send(RunEvent::ToolUse { id: id.clone(), name, input: ev["input"].clone() }).await;
                    // Studio chưa có cổng duyệt cho Managed Agents: lượt chạy không người
                    // trông thì từ chối mọi lời gọi cần hỏi.
                    if ev["evaluated_permission"].as_str() == Some("ask") {
                        self.post(
                            &format!("/v1/sessions/{sid}/events"),
                            &json!({ "events": [{ "type": "user.tool_confirmation", "tool_use_id": id, "result": "deny" }] }),
                        )
                        .await?;
                    }
                }
                "agent.tool_result" | "agent.mcp_tool_result" => {
                    let tool_use_id = ev["tool_use_id"].as_str().unwrap_or_default().to_string();
                    let is_error = ev["is_error"].as_bool().unwrap_or(false);
                    send(RunEvent::ToolResult { tool_use_id, is_error, content: text_of(&ev["content"]) }).await;
                }
                "span.model_request_end" => {
                    turns += 1;
                    let m = &ev["model_usage"];
                    let step = Usage {
                        input_tokens: u(m, "input_tokens"),
                        output_tokens: u(m, "output_tokens"),
                        cache_read_input_tokens: u(m, "cache_read_input_tokens"),
                        cache_creation_input_tokens: u(m, "cache_creation_input_tokens"),
                    };
                    usage.add(&step);
                    send(RunEvent::Usage { usage: step }).await;
                }
                "session.status_idle" => {
                    let reason = ev["stop_reason"]["type"].as_str().unwrap_or_default();
                    if reason == "requires_action" {
                        continue; // đang chờ ta trả lời một lời gọi tool
                    }
                    let info = self.get(&format!("/v1/sessions/{sid}")).await.unwrap_or(Value::Null);
                    let cost_usd = info["usage"]["list_cost"]["amount"]
                        .as_str()
                        .and_then(|c| c.parse::<f64>().ok())
                        .map(|cents| cents / 100.0);
                    let result = if reason == "end_turn" {
                        last_text.clone()
                    } else {
                        format!("dừng: {reason}")
                    };
                    send(RunEvent::Done {
                        result,
                        num_turns: turns,
                        cost_usd,
                        usage: usage.clone(),
                        duration_ms: started.elapsed().as_millis() as u64,
                    })
                    .await;
                    return Ok(());
                }
                "session.status_terminated" => {
                    send(RunEvent::error(format!("session {sid} đã kết thúc trước khi xong lượt"))).await;
                    return Ok(());
                }
                "session.error" => tracing::warn!(session = %sid, "session.error: {ev}"),
                _ => {}
            }
        }
        send(RunEvent::error("stream SSE đóng trước khi lượt chạy kết thúc")).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_enables_only_declared_tools() {
        let def = AgentDef::parse(
            "---\nname: r\nmodel: claude-opus-5-5\neffort: low\ntools: [Read, WebSearch, Task]\n---\nVai.",
        )
        .unwrap();
        let body = agent_body(&def);
        assert_eq!(body["model"], json!({ "id": "claude-opus-5-5", "effort": "low" }));
        assert_eq!(body["tools"][0]["default_config"]["enabled"], json!(false));
        assert_eq!(
            body["tools"][0]["configs"],
            json!([{ "name": "read", "enabled": true }, { "name": "web_search", "enabled": true }])
        );
    }

    /// Máy chủ giả: mỗi `POST /v1/agents` trả một id mới và ghi lại phần thân; trả về (địa chỉ, các thân đã nhận).
    async fn mock_api() -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let bodies: std::sync::Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
        let seen = bodies.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let body = loop {
                        let n = sock.read(&mut chunk).await.unwrap();
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some(split) = text.find("\r\n\r\n") {
                            let len = text[..split]
                                .lines()
                                .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                                .unwrap_or(0);
                            if buf.len() >= split + 4 + len {
                                break serde_json::from_slice::<Value>(&buf[split + 4..split + 4 + len]).unwrap();
                            }
                        }
                    };
                    let id = {
                        let mut s = seen.lock().unwrap();
                        s.push(body);
                        format!("agent_{}", s.len())
                    };
                    let payload = json!({ "id": id }).to_string();
                    let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}", payload.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (url, bodies)
    }

    #[tokio::test]
    async fn different_prompts_never_share_a_remote_agent() {
        let (url, bodies) = mock_api().await;
        let lock_path = std::env::temp_dir().join(format!("studio-managed-lock-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&lock_path);
        let rt = ManagedAgentsRuntime::new(ManagedAgentsConfig { api_key: "k".into(), base_url: url, environment_id: Some("env".into()), lock_path: lock_path.clone() }).unwrap();
        let def = |prompt: &str| AgentDef::parse(&format!("---\nname: r\nmodel: claude-opus-5-5\ntools: [Read]\n---\n{prompt}")).unwrap();

        // Cùng vai, hai project: prompt khác nhau (một bên có CLAUDE.md của repo không tin cậy) → hai agent từ xa khác nhau.
        let (a, b) = (def("Vai.\n\nHướng dẫn repo A"), def("Vai."));
        let (id_a, id_b) = (rt.ensure_agent(&a).await.unwrap(), rt.ensure_agent(&b).await.unwrap());
        assert_ne!(id_a, id_b);
        // Cùng định nghĩa thì dùng lại, không tạo thêm; không cập nhật tại chỗ agent đang có.
        assert_eq!(rt.ensure_agent(&a).await.unwrap(), id_a);
        assert_eq!(rt.ensure_agent(&b).await.unwrap(), id_b);
        let sent = bodies.lock().unwrap().clone();
        assert_eq!(sent.len(), 2, "mỗi prompt tạo đúng một agent");
        assert!(sent[0]["system"].as_str().unwrap().contains("repo A") && !sent[1]["system"].as_str().unwrap().contains("repo A"));

        // Khởi động lại: file khoá giữ nguyên ánh xạ.
        let rt2 = ManagedAgentsRuntime::new(ManagedAgentsConfig { api_key: "k".into(), base_url: rt.cfg.base_url.clone(), environment_id: Some("env".into()), lock_path: lock_path.clone() }).unwrap();
        assert_eq!(rt2.ensure_agent(&a).await.unwrap(), id_a);
        assert_eq!(bodies.lock().unwrap().len(), 2);
        let _ = std::fs::remove_file(&lock_path);
    }
}
