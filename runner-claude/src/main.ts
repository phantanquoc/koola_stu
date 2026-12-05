// Runner: đọc một RunRequest từ stdin, chạy Claude Agent SDK, ghi RunEvent ra stdout.

import { query } from "@anthropic-ai/claude-agent-sdk";
import { makeGuard } from "./guard.js";
import { readDirOptions } from "./options.js";
import type { RunEvent, RunRequest, Usage } from "./protocol.js";

const STUDIO_PREFIX = "studio.";

function emit(ev: RunEvent): void {
  process.stdout.write(JSON.stringify(ev) + "\n");
}

async function readStdin(): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of process.stdin) chunks.push(chunk as Buffer);
  return Buffer.concat(chunks).toString("utf8");
}

function textOf(content: unknown): string {
  if (typeof content === "string") return content;
  if (Array.isArray(content)) {
    return content.map((b) => (b && typeof b === "object" && "text" in b ? String(b.text) : "")).join("");
  }
  return content == null ? "" : JSON.stringify(content);
}

async function main(): Promise<void> {
  const req = JSON.parse(await readStdin()) as RunRequest;
  const { agent } = req;
  const started = Date.now();

  // `studio.assign_task` trong frontmatter → tool MCP `mcp__studio__assign_task` do Rust thực thi.
  const builtins = agent.tools.filter((t) => !t.startsWith(STUDIO_PREFIX));
  const studioTools = agent.tools
    .filter((t) => t.startsWith(STUDIO_PREFIX))
    .map((t) => `mcp__studio__${t.slice(STUDIO_PREFIX.length)}`);
  const mcpServers = req.mcp
    ? { studio: { type: "http" as const, url: req.mcp.url, headers: { Authorization: `Bearer ${req.mcp.token}` } } }
    : undefined;

  // Chat với lead: một phiên SDK cho cả hội thoại, để lead nhớ phần code đã đọc và đã bàn.
  const session = req.session
    ? req.session.resume
      ? { resume: req.session.id }
      : { sessionId: req.session.id }
    : {};

  const q = query({
    prompt: req.prompt,
    options: {
      ...session,
      model: agent.model,
      effort: agent.effort ?? undefined,
      cwd: req.cwd,
      // Thư mục đọc thêm chỉ để đọc: guard vẫn chặn mọi lần ghi ngoài cwd.
      ...readDirOptions(req),
      // Giữ cách dùng tool của Claude Code, thêm role prompt của vai.
      systemPrompt: { type: "preset", preset: "claude_code", append: agent.prompt },
      tools: builtins,
      allowedTools: [...builtins, ...(req.mcp ? studioTools : [])],
      mcpServers,
      // Không hỏi ai cả: tool ngoài danh sách bị từ chối.
      permissionMode: "dontAsk",
      // Không đọc settings của người dùng trên máy chạy.
      settingSources: [],
      maxTurns: agent.maxTurns ?? undefined,
      maxBudgetUsd: req.max_budget_usd ?? undefined,
      // Chỉ lưu phiên khi có hội thoại cần nối tiếp.
      persistSession: Boolean(req.session),
      // Bản đóng gói (runner .exe) không có node_modules: app chỉ đường tới claude.exe.
      pathToClaudeCodeExecutable: process.env.STUDIO_CLAUDE_EXE || undefined,
      hooks: { PreToolUse: [{ hooks: [makeGuard(req.cwd, { gitReadOnly: req.git_read_only === true })] }] },
      // Auto memory (~/.claude/projects/<dự án>/memory/) được đọc bất kể settingSources:
      // tắt để agent không mang theo trí nhớ ngầm từ các phiên Claude Code khác trên máy.
      env: { ...process.env, CLAUDE_AGENT_SDK_CLIENT_APP: "koola-studio/0.1", CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" },
    },
  });

  for await (const msg of q) {
    switch (msg.type) {
      case "assistant": {
        for (const block of msg.message.content) {
          if (block.type === "text" && block.text) emit({ type: "text", text: block.text });
          if (block.type === "tool_use") emit({ type: "tool_use", id: block.id, name: block.name, input: block.input });
        }
        break;
      }
      case "user": {
        const content = msg.message.content;
        if (Array.isArray(content)) {
          for (const block of content) {
            if (block.type === "tool_result") {
              emit({
                type: "tool_result",
                tool_use_id: block.tool_use_id,
                is_error: Boolean(block.is_error),
                content: textOf(block.content),
              });
            }
          }
        }
        break;
      }
      case "result": {
        const usage: Usage = {
          input_tokens: msg.usage.input_tokens ?? 0,
          output_tokens: msg.usage.output_tokens ?? 0,
          cache_read_input_tokens: msg.usage.cache_read_input_tokens ?? 0,
          cache_creation_input_tokens: msg.usage.cache_creation_input_tokens ?? 0,
        };
        if (msg.subtype === "success" && !msg.is_error) {
          emit({
            type: "done",
            result: msg.result,
            num_turns: msg.num_turns,
            cost_usd: msg.total_cost_usd,
            usage,
            duration_ms: Date.now() - started,
          });
        } else {
          const detail = "errors" in msg ? msg.errors.join("; ") : "";
          emit({ type: "error", message: `${msg.subtype}${detail ? `: ${detail}` : ""} (chi phí $${msg.total_cost_usd})` });
        }
        return;
      }
    }
  }
  emit({ type: "error", message: "SDK dừng mà không có kết quả" });
}

main().catch((err: unknown) => {
  emit({ type: "error", message: err instanceof Error ? err.message : String(err) });
  process.exitCode = 1;
});
