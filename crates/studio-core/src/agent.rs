//! Định nghĩa agent đọc từ `agents/<tên>.md`.
//!
//! Frontmatter YAML giữ cấu hình (model, effort, tools, runtime); thân file là
//! role prompt. Cùng định dạng với `.claude/agents/*.md`, thêm trường `runtime`.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Tool trong frontmatter bắt đầu bằng tiền tố này là tool của studio (do Rust thực thi qua MCP),
/// không phải tool có sẵn của runtime.
pub const STUDIO_TOOL_PREFIX: &str = "studio.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeKind {
    /// Runner TypeScript bọc Claude Agent SDK, chạy như tiến trình con.
    #[default]
    ClaudeSdk,
    /// Claude Managed Agents (beta), gọi qua REST + SSE.
    ManagedAgents,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub model: String,
    /// `low` | `medium` | `high` | `xhigh` | `max`. Opus 5.5 mặc định là `medium`, nên luôn ghi rõ.
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub runtime: RuntimeKind,
    /// Tên tool theo kiểu Claude Code: Read, Write, Edit, Bash, Glob, Grep, WebSearch, WebFetch.
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default, rename = "maxTurns")]
    pub max_turns: Option<u32>,
    /// Role prompt, lấy từ thân file.
    #[serde(skip_deserializing, default)]
    pub prompt: String,
}

impl AgentDef {
    pub fn parse(source: &str) -> Result<Self> {
        let source = source.trim_start_matches('\u{feff}');
        let rest = source
            .strip_prefix("---")
            .context("file agent phải mở đầu bằng frontmatter '---'")?;
        let end = rest
            .find("\n---")
            .context("không tìm thấy dòng '---' đóng frontmatter")?;
        let (front, body) = rest.split_at(end);
        let body = body.trim_start_matches("\n---").trim();

        let mut def: AgentDef = serde_yaml::from_str(front).context("frontmatter YAML không hợp lệ")?;
        if def.name.trim().is_empty() {
            bail!("thiếu trường 'name'");
        }
        def.prompt = body.to_string();
        Ok(def)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("đọc {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("phân tích {}", path.display()))
    }

    /// Vai có thể sửa file hoặc chạy lệnh: phải làm trong worktree, không được chạy trong repo chính.
    pub fn can_modify(&self) -> bool {
        self.tools.iter().any(|t| matches!(t.as_str(), "Write" | "Edit" | "Bash" | "NotebookEdit" | "PowerShell"))
    }

    /// Tool của studio mà vai này được dùng, ví dụ `studio.assign_task` → `assign_task`.
    pub fn studio_tools(&self) -> Vec<&str> {
        self.tools.iter().filter_map(|t| t.strip_prefix(STUDIO_TOOL_PREFIX)).collect()
    }

    /// Đọc mọi file `*.md` trong thư mục, sắp theo tên.
    pub fn load_dir(dir: &Path) -> Result<Vec<Self>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).with_context(|| format!("đọc thư mục {}", dir.display()))? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "md") {
                out.push(Self::load(&path)?);
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_body() {
        let src = "---\nname: reviewer\nmodel: claude-sonnet-5-5\neffort: medium\nruntime: managed-agents\ntools: [Read, Grep]\nmaxTurns: 12\n---\n\nBạn là reviewer.\n";
        let def = AgentDef::parse(src).unwrap();
        assert_eq!(def.name, "reviewer");
        assert_eq!(def.runtime, RuntimeKind::ManagedAgents);
        assert_eq!(def.tools, vec!["Read", "Grep"]);
        assert_eq!(def.max_turns, Some(12));
        assert_eq!(def.prompt, "Bạn là reviewer.");
    }

    #[test]
    fn runtime_defaults_to_claude_sdk() {
        let def = AgentDef::parse("---\nname: a\nmodel: m\n---\nx").unwrap();
        assert_eq!(def.runtime, RuntimeKind::ClaudeSdk);
    }

    #[test]
    fn rejects_missing_frontmatter() {
        assert!(AgentDef::parse("no frontmatter").is_err());
    }
}
