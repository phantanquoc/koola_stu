//! Định nghĩa agent đọc từ `agents/<tên>.md`.
//!
//! Frontmatter YAML giữ cấu hình (model, effort, tools, runtime); thân file là
//! role prompt. Cùng định dạng với `.claude/agents/*.md`, thêm trường `runtime`.

use std::path::{Path, PathBuf};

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
        self.tools.iter().any(|t| is_modifying_tool(t))
    }

    /// Vai có thể viết code: có tool Write hoặc Edit.
    pub fn can_write_files(&self) -> bool {
        self.tools.iter().any(|t| matches!(t.as_str(), "Write" | "Edit" | "NotebookEdit"))
    }

    /// Khả năng của vai, dùng trong danh sách thành viên đưa cho lead.
    pub fn capability(&self) -> &'static str {
        if self.can_write_files() {
            "viết code"
        } else if self.can_modify() {
            "chạy lệnh, không sửa file"
        } else {
            "chỉ đọc"
        }
    }

    /// Nội dung file `agents/<name>.md`: frontmatter do serde_yaml sinh (không ghép chuỗi tay) rồi đến prompt.
    /// Đọc lại bằng `parse` và so sánh, để mọi ký tự đặc biệt (dấu nháy, `---`, `:`) đều qua vòng ghi/đọc nguyên vẹn.
    pub fn render(&self) -> Result<String> {
        #[derive(Serialize)]
        struct Front<'a> {
            name: &'a str,
            description: &'a str,
            model: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            effort: Option<&'a str>,
            runtime: RuntimeKind,
            tools: &'a [String],
            #[serde(rename = "maxTurns", skip_serializing_if = "Option::is_none")]
            max_turns: Option<u32>,
        }
        let front = Front {
            name: &self.name,
            description: &self.description,
            model: &self.model,
            effort: self.effort.as_deref(),
            runtime: self.runtime,
            tools: &self.tools,
            max_turns: self.max_turns,
        };
        let yaml = serde_yaml::to_string(&front).context("không tạo được frontmatter YAML")?;
        let text = format!("---\n{yaml}---\n\n{}\n", self.prompt.trim());
        let back = Self::parse(&text).context("file agent vừa tạo không đọc lại được")?;
        let same = back.name == self.name
            && back.description == self.description
            && back.model == self.model
            && back.effort == self.effort
            && back.runtime == self.runtime
            && back.tools == self.tools
            && back.max_turns == self.max_turns
            && back.prompt == self.prompt.trim();
        if !same {
            bail!("file agent '{}' đọc lại không khớp nội dung đã nhập; bỏ ký tự đặc biệt rồi thử lại", self.name);
        }
        Ok(text)
    }

    /// Tool của studio mà vai này được dùng, ví dụ `studio.assign_task` → `assign_task`.
    pub fn studio_tools(&self) -> Vec<&str> {
        self.tools.iter().filter_map(|t| t.strip_prefix(STUDIO_TOOL_PREFIX)).collect()
    }

    /// Đọc mọi file `*.md` trong thư mục, sắp theo tên.
    pub fn load_dir(dir: &Path) -> Result<Vec<Self>> {
        let mut out: Vec<(Self, PathBuf)> = Vec::new();
        for entry in std::fs::read_dir(dir).with_context(|| format!("đọc thư mục {}", dir.display()))? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "md") {
                let def = Self::load(&path)?;
                if let Some((_, other)) = out.iter().find(|(d, _)| d.name == def.name) {
                    bail!("vai '{}' khai báo ở hai file: {} và {}; mỗi vai chỉ một file", def.name, other.display(), path.display());
                }
                out.push((def, path));
            }
        }
        let mut out: Vec<Self> = out.into_iter().map(|(d, _)| d).collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }
}

/// Tên agent mới: chữ thường ASCII, số và '-', 1–40 ký tự, bắt đầu bằng chữ. Cũng là tên file nên
/// loại các tên Windows dành riêng (con, nul, com1…).
pub fn check_agent_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !ok {
        bail!("tên vai chỉ gồm chữ thường a-z, số và '-', bắt đầu bằng chữ, tối đa 40 ký tự: {name:?}");
    }
    let reserved = matches!(name, "con" | "prn" | "aux" | "nul")
        || ((name.starts_with("com") || name.starts_with("lpt")) && name.len() == 4 && name.ends_with(|c: char| c.is_ascii_digit()));
    if reserved {
        bail!("tên vai '{name}' là tên dành riêng của Windows; đặt tên khác");
    }
    Ok(())
}

/// Tool sửa file hoặc chạy lệnh.
pub fn is_modifying_tool(name: &str) -> bool {
    matches!(name, "Write" | "Edit" | "Bash" | "NotebookEdit" | "PowerShell")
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

    fn sample(description: &str, prompt: &str) -> AgentDef {
        AgentDef {
            name: "thu-vai".into(),
            description: description.into(),
            model: "claude-sonnet-5-5".into(),
            effort: Some("high".into()),
            runtime: RuntimeKind::ManagedAgents,
            tools: vec!["Read".into(), "studio.list_team".into()],
            max_turns: Some(7),
            prompt: prompt.into(),
        }
    }

    #[test]
    fn render_round_trips_tricky_text() {
        let descriptions = ["đơn giản", "có \"nháy kép\" và 'nháy đơn'", "a: b # không phải chú thích", "--- x", "- gạch đầu dòng", "yes", "null", "  "];
        let prompts = [
            "Dòng một.\n\nDòng ba có \"nháy\" và: dấu hai chấm.",
            "---\nnằm ở đầu\n---\nvà giữa\n---",
            "# tiêu đề\n- gạch\n\tcó tab",
            "kết thúc bằng dấu cách   ",
        ];
        for d in descriptions {
            for p in prompts {
                let mut def = sample(d, p);
                def.prompt = p.trim().to_string();
                let text = def.render().unwrap();
                let back = AgentDef::parse(&text).unwrap();
                assert_eq!((back.description.as_str(), back.prompt.as_str()), (d, p.trim()), "{text}");
                assert_eq!(back.runtime, RuntimeKind::ManagedAgents);
                assert_eq!(back.max_turns, Some(7));
            }
        }
        let mut none = sample("x", "p");
        none.effort = None;
        none.max_turns = None;
        let text = none.render().unwrap();
        assert!(!text.contains("effort") && !text.contains("maxTurns"), "{text}");
    }

    #[test]
    fn agent_name_rules_and_capability() {
        for ok in ["a", "coder", "ban-tin-2", "a".repeat(40).as_str()] {
            check_agent_name(ok).unwrap();
        }
        for bad in ["", "Coder", "2abc", "-a", "a_b", "a b", "../x", "tên", "con", "com1", &"a".repeat(41)] {
            assert!(check_agent_name(bad).is_err(), "phải từ chối {bad:?}");
        }
        let mut d = sample("x", "p");
        d.tools = vec!["Read".into()];
        assert_eq!(d.capability(), "chỉ đọc");
        d.tools = vec!["Read".into(), "Bash".into()];
        assert_eq!(d.capability(), "chạy lệnh, không sửa file");
        d.tools = vec!["Edit".into()];
        assert_eq!(d.capability(), "viết code");
    }
}
