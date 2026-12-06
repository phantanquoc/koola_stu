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
    /// tên agent → (id, nội dung đã đồng bộ lần cuối)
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

    /// Tạo agent nếu chưa có; cập nhật (không tạo mới) nếu file `.md` đã đổi.
    async fn ensure_agent(&self, def: &AgentDef) -> Result<String> {
        let body = agent_body(def);
        let mut lock = self.lock.lock().await;
        if let Some(locked) = lock.agents.get(&def.name).cloned() {
            if locked.body != body {
                self.post(&format!("/v1/agents/{}", locked.id), &body).await?;
                lock.agents.insert(def.name.clone(), LockedAgent { id: locked.id.clone(), body });
                self.save_lock(&lock)?;
            }
            return Ok(locked.id);
        }
        let agent = self.post("/v1/agents", &body).await?;
        let id = agent["id"].as_str().context("agent không có id")?.to_string();
        lock.agents.insert(def.name.clone(), LockedAgent { id: id.clone(), body });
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
}
