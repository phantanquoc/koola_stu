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

export interface GuardOptions {
  /**
   * Chế độ sửa trực tiếp: agent làm thẳng trong repo của người dùng. Mọi lệnh git GHI bị chặn (kể cả dạng
   * `git -C <thư mục> ...` và `git --git-dir ...`); chỉ các lệnh xem được chạy. Người dùng tự Commit trong app.
   */
  gitReadOnly?: boolean;
}

export function isInside(root: string, target: string): boolean {
  const rel = path.relative(path.resolve(root), path.resolve(root, target));
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

// ---- Chế độ git chỉ đọc -------------------------------------------------------------------------------------

/** Lệnh con git chỉ đọc. `branch` được xét riêng (chỉ khi liệt kê). */
const READ_ONLY_GIT = new Set([
  "status", "diff", "log", "show", "ls-files", "grep", "blame", "rev-parse", "cat-file", "describe",
  "ls-tree", "rev-list", "show-ref", "merge-base",
]);

/** Tuỳ chọn của `git` (trước lệnh con) nhận thêm một giá trị ở đối số kế tiếp. */
const GIT_GLOBAL_WITH_VALUE = new Set(["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--super-prefix", "--config-env"]);

/** Từ đứng trước lệnh thật mà vẫn chạy lệnh đó (bọc, rẽ nhánh, shell con...). */
const WRAPPERS = new Set([
  "xargs", "exec", "eval", "command", "time", "nohup", "env", "call", "start", "nice", "timeout", "cmd", "cmd.exe",
  "bash", "sh", "zsh", "dash", "pwsh", "powershell", "powershell.exe", "busybox", "then", "do", "else", "if", "while", "until",
]);

const FIND_EXEC = new Set(["-exec", "-execdir", "-ok", "-okdir"]);

const BRANCH_LIST_FLAGS = new Set([
  "--list", "-l", "--show-current", "-a", "--all", "-r", "--remotes", "-v", "-vv", "--verbose", "--merged", "--no-merged",
  "--contains", "--no-contains", "--points-at", "--column", "--no-column",
]);

/** Tách lệnh shell thành các đoạn (cách nhau bởi ; & | xuống dòng ngoặc), mỗi đoạn là danh sách từ đã bỏ dấu nháy. */
function shellSegments(command: string): string[][] {
  const segments: string[][] = [];
  let words: string[] = [];
  let cur = "";
  let has = false;
  const endWord = () => {
    if (has) words.push(cur);
    cur = "";
    has = false;
  };
  const endSegment = () => {
    endWord();
    if (words.length > 0) segments.push(words);
    words = [];
  };
  for (let i = 0; i < command.length; i++) {
    const ch = command[i];
    if (ch === "'" || ch === '"') {
      has = true;
      i++;
      while (i < command.length && command[i] !== ch) {
        if (ch === '"' && command[i] === "\\" && command[i + 1] === '"') i++;
        cur += command[i];
        i++;
      }
    } else if (/\s/.test(ch) && ch !== "\n") {
      endWord();
    } else if (";&|\n(){}`".includes(ch)) {
      endSegment();
    } else {
      cur += ch;
      has = true;
    }
  }
  endSegment();
  return segments;
}

function baseName(word: string): string {
  return (word.split(/[\\/]/).pop() ?? word).toLowerCase();
}

function isGit(word: string): boolean {
  const name = baseName(word);
  return name === "git" || name === "git.exe";
}

/** Lý do chặn nếu `args` (sau chữ `git`) là lệnh git GHI; `null` nếu chỉ xem. */
function gitWriteReason(args: string[]): string | null {
  let i = 0;
  while (i < args.length && args[i].startsWith("-")) {
    i += GIT_GLOBAL_WITH_VALUE.has(args[i]) ? 2 : 1;
  }
  const sub = args[i];
  if (sub === undefined) return null; // `git` trần chỉ in trợ giúp
  const rest = args.slice(i + 1);
  if (sub === "branch") {
    const writes = rest.some((a) => /^-[a-zA-Z]*[dDmMcCfu]/.test(a) && !BRANCH_LIST_FLAGS.has(a)) || rest.some((a) => /^--(delete|move|copy|force|set-upstream|set-upstream-to|unset-upstream|edit-description)/.test(a));
    const lists = rest.some((a) => BRANCH_LIST_FLAGS.has(a));
    const positional = rest.some((a) => !a.startsWith("-"));
    if (writes || (positional && !lists)) return `git ${sub} ${rest.join(" ")}`.trim();
    return null;
  }
  if (!READ_ONLY_GIT.has(sub)) return `git ${sub}`;
  // Lệnh xem nhưng vẫn ghi ra file hoặc chạy lệnh khác.
  if (rest.some((a) => a === "--output" || a.startsWith("--output=") || a === "-O" || a.startsWith("--open-files-in-pager"))) {
    return `git ${sub} ${rest.join(" ")}`.trim();
  }
  return null;
}

/** Duyệt một đoạn lệnh: tìm `git` ở vị trí chạy lệnh (đầu đoạn, sau từ bọc, sau `-exec`, trong `sh -c "..."`). */
function segmentGitReason(words: string[], depth: number): string | null {
  let i = 0;
  while (i < words.length) {
    const w = words[i];
    if (/^\w+=/.test(w)) {
      i++;
    } else if (WRAPPERS.has(baseName(w)) || w.startsWith("-") || /^\/[a-z]$/i.test(w) || /^\d+$/.test(w)) {
      const shellFlag = /^-[a-zA-Z]*c$/.test(w) || /^\/[ck]$/i.test(w) || /^-command$/i.test(w);
      if (shellFlag && words[i + 1] !== undefined) {
        const inner = commandGitReason(words[i + 1], depth + 1);
        if (inner) return inner;
      }
      if (w === "eval") {
        const inner = commandGitReason(words.slice(i + 1).join(" "), depth + 1);
        if (inner) return inner;
      }
      i++;
    } else {
      break;
    }
  }
  if (i < words.length && isGit(words[i])) {
    const reason = gitWriteReason(words.slice(i + 1));
    if (reason) return reason;
  }
  for (let j = 0; j < words.length - 1; j++) {
    if (FIND_EXEC.has(words[j])) {
      const inner = segmentGitReason(words.slice(j + 1), depth);
      if (inner) return inner;
    }
  }
  return null;
}

function commandGitReason(command: string, depth = 0): string | null {
  if (depth > 4) return null;
  for (const words of shellSegments(command)) {
    const reason = segmentGitReason(words, depth);
    if (reason) return reason;
  }
  return null;
}

export function checkToolCall(cwd: string, toolName: string, input: Record<string, unknown>, opts: GuardOptions = {}): string | null {
  if (toolName === "Bash") {
    const command = String(input.command ?? "");
    const hit = DANGEROUS_BASH.find((re) => re.test(command));
    if (hit) return `Lệnh bị chặn bởi studio (${hit}): ${command}`;
    if (opts.gitReadOnly) {
      const write = commandGitReason(command);
      if (write) {
        return `Chế độ sửa trực tiếp: không được chạy git ghi (${write}); người dùng sẽ Commit trong app. Chỉ được dùng git status, diff, log, show...: ${command}`;
      }
    }
  }
  if (WRITE_TOOLS.has(toolName)) {
    const target = String(input.file_path ?? input.notebook_path ?? "");
    if (!target || !isInside(cwd, target)) return `Chỉ được ghi trong worktree ${cwd}, không được ghi ${target}`;
  }
  return null;
}

export function makeGuard(cwd: string, opts: GuardOptions = {}): HookCallback {
  return async (input) => {
    if (input.hook_event_name !== "PreToolUse") return {};
    const reason = checkToolCall(cwd, input.tool_name, (input.tool_input ?? {}) as Record<string, unknown>, opts);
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
