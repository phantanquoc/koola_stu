// Hook PreToolUse: chặn lệnh nguy hiểm và mọi lần ghi ra ngoài worktree.

import path from "node:path";
import type { HookCallback } from "@anthropic-ai/claude-agent-sdk";

const DANGEROUS_BASH: RegExp[] = [
  /\brm\s+-[a-z]*r[a-z]*f/i,
  /\brm\s+-[a-z]*f[a-z]*r/i,
  // Git: agent chỉ xem và commit trong worktree của việc. Merge vào nhánh gốc do người dùng làm trong app.
  /\bgit\s+(push|merge|rebase|worktree|remote|switch|filter-branch|update-ref)\b/i,
  /\bgit\s+reset\b.*--hard/i,
  /\bgit\s+checkout\s+(?!--(\s|$))/i, // chỉ cho `git checkout -- <file>`, không cho đổi nhánh
  /\bgit\s+branch\s+.*-[dDmMfc]\b/i,
  /\bgit\s+clean\b.*-[a-z]*f/i,
  /\bsudo\b/i,
  /\bmkfs\b/i,
  /\b(curl|wget)\b[^|]*\|\s*(ba|z)?sh\b/i,
];

const WRITE_TOOLS = new Set(["Write", "Edit", "NotebookEdit"]);

export function isInside(root: string, target: string): boolean {
  const rel = path.relative(path.resolve(root), path.resolve(root, target));
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

export function checkToolCall(cwd: string, toolName: string, input: Record<string, unknown>): string | null {
  if (toolName === "Bash") {
    const command = String(input.command ?? "");
    const hit = DANGEROUS_BASH.find((re) => re.test(command));
    if (hit) return `Lệnh bị chặn bởi studio (${hit}): ${command}`;
  }
  if (WRITE_TOOLS.has(toolName)) {
    const target = String(input.file_path ?? input.notebook_path ?? "");
    if (!target || !isInside(cwd, target)) return `Chỉ được ghi trong worktree ${cwd}, không được ghi ${target}`;
  }
  return null;
}

export function makeGuard(cwd: string): HookCallback {
  return async (input) => {
    if (input.hook_event_name !== "PreToolUse") return {};
    const reason = checkToolCall(cwd, input.tool_name, (input.tool_input ?? {}) as Record<string, unknown>);
    if (!reason) return {};
    return {
      hookSpecificOutput: {
        hookEventName: "PreToolUse",
        permissionDecision: "deny",
        permissionDecisionReason: reason,
      },
    };
  };
}
