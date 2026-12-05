// Hook PreToolUse: chặn lệnh nguy hiểm và mọi lần ghi ra ngoài worktree.
//
// Đây là hàng rào chống nhầm, KHÔNG phải ranh giới an ninh: nó chặn các dạng lệnh thường gặp, không chặn biến hay thay thế lệnh
// (`$G add`, `$(echo git) add`), trình thông dịch (`node -e`, `python -c`) hay script gói lệnh (`npm version`). Bảo đảm thật là
// app kiểm HEAD/nhánh trước khi Commit.

import path from "node:path";
import type { HookCallback } from "@anthropic-ai/claude-agent-sdk";

/** Lớp phụ chạy trên chuỗi lệnh thô; lớp chính (có thẩm quyền) là kiểm sau khi tách từ và bóc lệnh bọc, xem `commandReason`. */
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
   * Chế độ sửa trực tiếp: agent làm thẳng trong repo của người dùng. Các dạng lệnh git ghi thường gặp bị chặn (kể cả
   * `git -C <thư mục> ...`, `git --git-dir ...`, `xargs`/`env`/`timeout`..., `g\it`); chỉ các lệnh xem được chạy. Hàng rào chống nhầm,
   * không phải ranh giới an ninh (biến, thay thế lệnh, trình thông dịch không bị chặn). Người dùng tự Commit trong app.
   */
  gitReadOnly?: boolean;
}

export function isInside(root: string, target: string): boolean {
  const rel = path.relative(path.resolve(root), path.resolve(root, target));
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

/**
 * `target` là `<cwd>/.git` (thư mục của repo ở chế độ sửa trực tiếp, hoặc tệp trỏ về git-dir của worktree) hoặc nằm trong đó.
 * Ghi vào đó cài được hook, đổi config, HEAD, index: vượt qua mọi hàng rào lệnh git. Windows không phân biệt hoa thường.
 */
export function isGitMetadata(cwd: string, target: string): boolean {
  const rel = path.relative(path.resolve(cwd), path.resolve(cwd, target));
  const first = rel.split(/[\\/]/)[0] ?? "";
  return (process.platform === "win32" ? first.toLowerCase() : first) === ".git";
}

// ---- Phân tích lệnh shell ----------------------------------------------------------------------------------

/** Lệnh con git chỉ đọc. `branch` được xét riêng (chỉ khi liệt kê). */
const READ_ONLY_GIT = new Set([
  "status", "diff", "log", "show", "ls-files", "grep", "blame", "rev-parse", "cat-file", "describe",
  "ls-tree", "rev-list", "show-ref", "merge-base",
]);

/** Lệnh con git bị chặn ở mọi chế độ: đẩy, gộp, đổi nhánh, sửa lịch sử của nhánh khác. */
const DANGEROUS_GIT = new Set(["push", "merge", "rebase", "worktree", "remote", "switch", "filter-branch", "update-ref"]);

/** Tuỳ chọn của `git` (trước lệnh con) nhận thêm một giá trị ở đối số kế tiếp. */
const GIT_GLOBAL_WITH_VALUE = new Set(["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--super-prefix", "--config-env"]);

/** Từ đứng trước lệnh thật mà vẫn chạy lệnh đó (bọc, rẽ nhánh, shell con...). */
const WRAPPERS = new Set([
  "xargs", "exec", "eval", "command", "time", "nohup", "env", "call", "start", "nice", "timeout", "cmd", "cmd.exe",
  "bash", "sh", "zsh", "dash", "pwsh", "powershell", "powershell.exe", "busybox", "then", "do", "else", "if", "while", "until",
]);

/** Shell của Windows: trong chuỗi lệnh của chúng, gạch chéo ngược là ký tự thường (đường dẫn), không phải thoát. */
const WINDOWS_SHELLS = new Set(["cmd", "cmd.exe", "powershell", "powershell.exe", "pwsh", "pwsh.exe"]);
const POSIX_SHELLS = new Set(["sh", "bash", "zsh", "dash"]);

const FIND_EXEC = new Set(["-exec", "-execdir", "-ok", "-okdir"]);

const BRANCH_LIST_FLAGS = new Set([
  "--list", "-l", "--show-current", "-a", "--all", "-r", "--remotes", "-v", "-vv", "--verbose", "--merged", "--no-merged",
  "--contains", "--no-contains", "--points-at", "--column", "--no-column",
]);

/** Giải mã `$'...'` (ANSI-C quoting) bắt đầu ở `command[i]` (ngay sau dấu `'` mở); trả về chuỗi và vị trí của dấu `'` đóng. */
function decodeAnsiC(command: string, start: number): [string, number] {
  let out = "";
  let i = start;
  const simple: Record<string, string> = { n: "\n", t: "\t", r: "\r", a: "\x07", b: "\b", e: "\x1b", E: "\x1b", f: "\f", v: "\v", "\\": "\\", "'": "'", '"': '"', "?": "?" };
  while (i < command.length && command[i] !== "'") {
    const ch = command[i];
    if (ch !== "\\" || i + 1 >= command.length) {
      out += ch;
      i++;
      continue;
    }
    const next = command[i + 1];
    if (next === "x") {
      const m = /^[0-9a-fA-F]{1,2}/.exec(command.slice(i + 2, i + 4));
      if (m) {
        out += String.fromCharCode(parseInt(m[0], 16));
        i += 2 + m[0].length;
        continue;
      }
    } else if (/[0-7]/.test(next)) {
      const m = /^[0-7]{1,3}/.exec(command.slice(i + 1, i + 4))!;
      out += String.fromCharCode(parseInt(m[0], 8) & 0xff);
      i += 1 + m[0].length;
      continue;
    } else if (next === "u" || next === "U") {
      const m = new RegExp(`^[0-9a-fA-F]{1,${next === "u" ? 4 : 8}}`).exec(command.slice(i + 2));
      if (m) {
        out += String.fromCodePoint(parseInt(m[0], 16));
        i += 2 + m[0].length;
        continue;
      }
    } else if (next in simple) {
      out += simple[next];
      i += 2;
      continue;
    }
    out += ch + next;
    i += 2;
  }
  return [out, i];
}

interface Segments {
  segments: string[][];
  /** `seps[k]`: dấu đã kết thúc đoạn `k` (`|` là ống dẫn, `||`, `&`, `&&`, `;`, xuống dòng...; rỗng ở cuối chuỗi). */
  seps: string[];
}

/**
 * Tách lệnh shell thành các đoạn (cách nhau bởi ; & | xuống dòng ngoặc), mỗi đoạn là danh sách từ đã bỏ dấu nháy.
 * `posix`: bỏ thoát kiểu POSIX (`\x` → `x` ngoài nháy, `$'...'`); tắt cho chuỗi lệnh của cmd/PowerShell, nơi `\` là ký tự thường.
 */
function shellSegments(command: string, posix = true): Segments {
  const segments: string[][] = [];
  const seps: string[] = [];
  let words: string[] = [];
  let cur = "";
  let has = false;
  const endWord = () => {
    if (has) words.push(cur);
    cur = "";
    has = false;
  };
  const endSegment = (sep: string) => {
    endWord();
    if (words.length > 0) {
      segments.push(words);
      seps.push(sep);
    }
    words = [];
  };
  for (let i = 0; i < command.length; i++) {
    const ch = command[i];
    if (posix && ch === "\\") {
      // Ngoài dấu nháy: `\x` → `x` (`g\it` chạy `git`); gạch chéo ngược + xuống dòng là nối dòng.
      i++;
      if (i < command.length && command[i] !== "\n") {
        cur += command[i];
        has = true;
      }
    } else if (posix && ch === "$" && command[i + 1] === "'") {
      const [text, end] = decodeAnsiC(command, i + 2);
      cur += text;
      has = true;
      i = end;
    } else if (ch === "'" || ch === '"') {
      has = true;
      i++;
      while (i < command.length && command[i] !== ch) {
        // Trong nháy kép chỉ `\` đứng trước $ ` " \ hoặc xuống dòng mới là thoát (POSIX); nháy đơn giữ nguyên.
        if (posix && ch === '"' && command[i] === "\\" && i + 1 < command.length && '$`"\\\n'.includes(command[i + 1])) {
          i++;
          if (command[i] === "\n") {
            i++;
            continue;
          }
        }
        cur += command[i];
        i++;
      }
    } else if (/\s/.test(ch) && ch !== "\n") {
      endWord();
    } else if (";&|\n(){}`".includes(ch)) {
      if ((ch === "|" || ch === "&") && command[i + 1] === ch) {
        endSegment(ch + ch);
        i++;
      } else {
        endSegment(ch);
      }
    } else {
      cur += ch;
      has = true;
    }
  }
  endSegment("");
  return { segments, seps };
}

function baseName(word: string): string {
  return (word.split(/[\\/]/).pop() ?? word).toLowerCase();
}

/** `git`, `git.exe`, hoặc đường dẫn tới chúng (`/usr/bin/git`, `C:\Program Files\Git\cmd\git.exe`). */
function isGit(word: string): boolean {
  const name = baseName(word);
  return name === "git" || name === "git.exe";
}

/** Tuỳ chọn của một lệnh bọc (xargs, env, timeout...) nhận giá trị. */
interface WrapperOptions {
  /** Chữ cái tuỳ chọn ngắn nhận giá trị (dính liền, hoặc là đối số kế tiếp). */
  short: string;
  /** Chữ cái tuỳ chọn ngắn mà giá trị (nếu có) chỉ được dính liền, không lấy đối số kế tiếp. */
  attachedOnly: string;
  /** Tên dài nhận giá trị ở đối số kế tiếp khi không viết `--tên=giá-trị`. */
  long: Set<string>;
}

const NO_OPTIONS: WrapperOptions = { short: "", attachedOnly: "", long: new Set() };

/** Lệnh bọc có tuỳ chọn nhận giá trị; `positional`: số đối số cố định đứng trước lệnh thật (vd. DURATION của timeout). */
const WRAPPER_SPECS: Record<string, { options: WrapperOptions; positional: number }> = {
  // GNU xargs: --eof, --max-lines, --replace chỉ nhận giá trị dạng `--tên=giá-trị`, nên không nuốt từ kế tiếp.
  xargs: {
    options: {
      short: "IdnPsLEa",
      attachedOnly: "ile",
      long: new Set(["--delimiter", "--max-args", "--max-procs", "--max-chars", "--arg-file", "--process-slot-var"]),
    },
    positional: 0,
  },
  env: { options: { short: "uCSa", attachedOnly: "", long: new Set(["--unset", "--chdir", "--split-string", "--argv0"]) }, positional: 0 },
  timeout: { options: { short: "sk", attachedOnly: "", long: new Set(["--signal", "--kill-after"]) }, positional: 1 },
  exec: { options: { short: "a", attachedOnly: "", long: new Set() }, positional: 0 },
  nice: { options: { short: "n", attachedOnly: "", long: new Set(["--adjustment"]) }, positional: 0 },
  stdbuf: { options: { short: "ioe", attachedOnly: "", long: new Set(["--input", "--output", "--error"]) }, positional: 0 },
  time: { options: { short: "fo", attachedOnly: "", long: new Set(["--format", "--output"]) }, positional: 0 },
  command: { options: NO_OPTIONS, positional: 0 },
  nohup: { options: NO_OPTIONS, positional: 0 },
};

/** Bỏ qua các tuỳ chọn của lệnh bọc từ `start`; trả về vị trí từ đầu tiên không phải tuỳ chọn và các (tuỳ chọn, giá trị) đã gặp. */
function skipWrapperOptions(words: string[], start: number, spec: WrapperOptions): { next: number; values: [string, string][] } {
  const values: [string, string][] = [];
  let j = start;
  while (j < words.length) {
    const w = words[j];
    if (w === "--") {
      j++;
      break;
    }
    if (w === "-" || !w.startsWith("-")) break;
    if (w.startsWith("--")) {
      const eq = w.indexOf("=");
      if (eq >= 0) values.push([w.slice(0, eq), w.slice(eq + 1)]);
      else if (spec.long.has(w) && words[j + 1] !== undefined) values.push([w, words[++j]]);
      j++;
      continue;
    }
    for (let k = 1; k < w.length; k++) {
      const ch = w[k];
      if (spec.attachedOnly.includes(ch)) break;
      if (spec.short.includes(ch)) {
        const attached = w.slice(k + 1);
        values.push([`-${ch}`, attached || (words[j + 1] !== undefined ? words[++j] : "")]);
        break;
      }
    }
    j++;
  }
  return { next: j, values };
}

/** Bỏ các tuỳ chọn toàn cục của `git` đứng trước lệnh con (`--no-pager`, `-c k=v`, `-C dir`, `--git-dir x`...); trả về vị trí lệnh con. */
function gitSubcommandIndex(args: string[]): number {
  let i = 0;
  while (i < args.length && args[i].startsWith("-")) {
    i += GIT_GLOBAL_WITH_VALUE.has(args[i]) ? 2 : 1;
  }
  return i;
}

/** Chính sách chung (mọi chế độ): lý do chặn nếu `args` (sau chữ `git`) là lệnh git nguy hiểm; `null` nếu không. */
function gitDangerReason(args: string[]): string | null {
  const i = gitSubcommandIndex(args);
  const sub = args[i];
  if (sub === undefined) return null;
  const rest = args.slice(i + 1);
  const show = () => `git ${sub} ${rest.join(" ")}`.trim();
  if (DANGEROUS_GIT.has(sub)) return `git ${sub}`;
  if (sub === "reset" && rest.includes("--hard")) return show();
  // Chỉ cho `git checkout -- <file>` (khôi phục file), không cho đổi nhánh hay tách HEAD.
  if (sub === "checkout" && rest.length > 0 && rest[0] !== "--") return show();
  if (sub === "branch" && rest.some((a) => /^-[a-zA-Z]*[dDmMfcC]/.test(a) || /^--(delete|move|force|copy)/.test(a))) return show();
  if (sub === "clean" && rest.some((a) => /^-[a-zA-Z]*f/.test(a) || a === "--force")) return show();
  return null;
}

/** Chế độ sửa trực tiếp: lý do chặn nếu `args` (sau chữ `git`) là lệnh git GHI; `null` nếu chỉ xem. */
function gitWriteReason(args: string[]): string | null {
  const i = gitSubcommandIndex(args);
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

/** `danger`: chính sách chung của mọi chế độ (git nguy hiểm, rm -rf, sudo, mkfs, curl | sh). `readonly`: chế độ sửa trực tiếp (mọi git ghi). */
type Policy = "danger" | "readonly";

/** `rm` vừa đệ quy vừa ép (`-rf`, `-fr`, `-r -f`, `-Rf`, `--recursive --force`). */
function isForcedRecursiveRm(args: string[]): boolean {
  let recursive = false;
  let force = false;
  for (const a of args) {
    if (a === "--") break;
    if (a === "--recursive") recursive = true;
    else if (a === "--force") force = true;
    else if (/^-[a-zA-Z]+$/.test(a)) {
      if (/[rR]/.test(a)) recursive = true;
      if (/f/.test(a)) force = true;
    }
  }
  return recursive && force;
}

/** Lý do chặn lệnh đã bóc xong lớp bọc (`cmd[0]` là lệnh thật); `null` nếu được. */
function resolvedReason(cmd: string[], policy: Policy): string | null {
  if (cmd.length === 0) return null;
  const name = baseName(cmd[0]);
  if (isGit(cmd[0])) {
    return policy === "danger" ? gitDangerReason(cmd.slice(1)) : gitWriteReason(cmd.slice(1));
  }
  if (policy !== "danger") return null;
  if (name === "rm" || name === "rm.exe") return isForcedRecursiveRm(cmd.slice(1)) ? `rm ${cmd.slice(1).join(" ")}`.trim() : null;
  if (name.startsWith("mkfs")) return name;
  return null;
}

interface Unwrapped {
  /** Vị trí lệnh thật trong đoạn (= độ dài nếu đoạn chỉ gồm lệnh bọc). */
  index: number;
  reason: string | null;
  /** Có bóc qua một shell kiểu POSIX (sh, bash...) hay không (dùng cho `curl ... | sh`). */
  shell: boolean;
}

/** Bóc các lớp bọc (biến môi trường, xargs, env, timeout, sh -c, cmd /c...) để tìm lệnh thật; gặp chuỗi lệnh lồng thì duyệt luôn. */
function unwrap(words: string[], depth: number, policy: Policy): Unwrapped {
  let i = 0;
  let shell = false;
  let windows = false; // lệnh bọc gần nhất là cmd/PowerShell: chuỗi lệnh của nó không bỏ thoát kiểu POSIX
  while (i < words.length) {
    const w = words[i];
    const name = baseName(w);
    if (/^\w+=/.test(w)) {
      i++;
    } else if (name === "sudo" || name === "doas") {
      if (policy === "danger") return { index: i, reason: name, shell };
      i++;
    } else if (Object.hasOwn(WRAPPER_SPECS, name)) {
      // Lệnh bọc có tuỳ chọn nhận giá trị (`xargs -I %`, `env -u X`, `timeout -s KILL 5`, `exec -a x`, `nice -n 5`...): bỏ qua
      // đúng các tuỳ chọn đó để không nuốt mất lệnh thật phía sau. `env -S "git add"` truyền cả chuỗi lệnh.
      const spec = WRAPPER_SPECS[name];
      const skipped = skipWrapperOptions(words, i + 1, spec.options);
      for (const [opt, value] of skipped.values) {
        if (name === "env" && (opt === "-S" || opt === "--split-string")) {
          const inner = commandReason(value, depth + 1, policy);
          if (inner) return { index: i, reason: inner, shell };
        }
      }
      i = Math.min(skipped.next + spec.positional, words.length);
    } else if (WRAPPERS.has(name) || w.startsWith("-") || /^\/\/?[a-z]$/i.test(w) || /^\d+$/.test(w)) {
      if (WINDOWS_SHELLS.has(name)) windows = true;
      else if (POSIX_SHELLS.has(name)) {
        windows = false;
        shell = true;
      }
      // `-c` (sh), `/c` `/k` `//c` `//k` (cmd, kể cả dạng Git Bash), `-Command` (PowerShell): từ kế tiếp là cả một chuỗi lệnh.
      const shellFlag = /^-[a-zA-Z]*c$/.test(w) || /^\/\/?[ck]$/i.test(w) || /^-command$/i.test(w);
      if (shellFlag && words[i + 1] !== undefined) {
        const inner = commandReason(words[i + 1], depth + 1, policy, !windows);
        if (inner) return { index: i, reason: inner, shell };
      }
      if (w === "eval") {
        const inner = commandReason(words.slice(i + 1).join(" "), depth + 1, policy);
        if (inner) return { index: i, reason: inner, shell };
      }
      i++;
    } else {
      break;
    }
  }
  return { index: i, reason: null, shell };
}

/** Duyệt một đoạn lệnh; trả về lý do chặn (nếu có) và lệnh thật đã bóc. */
function segmentReason(words: string[], depth: number, policy: Policy): { reason: string | null; cmd: string[]; shell: boolean } {
  const u = unwrap(words, depth, policy);
  if (u.reason) return { reason: u.reason, cmd: [], shell: u.shell };
  const cmd = words.slice(u.index);
  const direct = resolvedReason(cmd, policy);
  if (direct) return { reason: direct, cmd, shell: u.shell };
  for (let j = 0; j < words.length - 1; j++) {
    if (FIND_EXEC.has(words[j])) {
      const inner = segmentReason(words.slice(j + 1), depth, policy);
      if (inner.reason) return { reason: inner.reason, cmd, shell: u.shell };
    }
  }
  return { reason: null, cmd, shell: u.shell };
}

function commandReason(command: string, depth: number, policy: Policy, posix = true): string | null {
  if (depth > 4) return null;
  const { segments, seps } = shellSegments(command, posix);
  const found: { cmd: string[]; shell: boolean }[] = [];
  for (const words of segments) {
    const r = segmentReason(words, depth, policy);
    if (r.reason) return r.reason;
    found.push({ cmd: r.cmd, shell: r.shell });
  }
  if (policy === "danger") {
    // `curl ... | sh`, kể cả khi tên lệnh bị che (`c\url`) hay bọc (`env sh`, `sudo bash`).
    for (let k = 0; k + 1 < found.length; k++) {
      const fetcher = found[k].cmd.length > 0 && ["curl", "wget"].includes(baseName(found[k].cmd[0]));
      const next = found[k + 1];
      const toShell = next.shell || (next.cmd.length > 0 && POSIX_SHELLS.has(baseName(next.cmd[0])));
      if (fetcher && toShell && seps[k] === "|") return `${baseName(found[k].cmd[0])} | sh`;
    }
  }
  return null;
}

export function checkToolCall(cwd: string, toolName: string, input: Record<string, unknown>, opts: GuardOptions = {}): string | null {
  if (toolName === "Bash") {
    const command = String(input.command ?? "");
    // Kiểm sau khi tách từ và bóc lệnh bọc là lớp có thẩm quyền; regex trên chuỗi thô là lớp phụ.
    const danger = commandReason(command, 0, "danger");
    if (danger) return `Lệnh bị chặn bởi studio (${danger}): ${command}`;
    const hit = DANGEROUS_BASH.find((re) => re.test(command));
    if (hit) return `Lệnh bị chặn bởi studio (${hit}): ${command}`;
    if (opts.gitReadOnly) {
      const write = commandReason(command, 0, "readonly");
      if (write) {
        return `Chế độ sửa trực tiếp: không được chạy git ghi (${write}); người dùng sẽ Commit trong app. Chỉ được dùng git status, diff, log, show...: ${command}`;
      }
    }
  }
  if (WRITE_TOOLS.has(toolName)) {
    const target = String(input.file_path ?? input.notebook_path ?? "");
    if (!target || !isInside(cwd, target)) return `Chỉ được ghi trong worktree ${cwd}, không được ghi ${target}`;
    if (isGitMetadata(cwd, target)) {
      return `Không được ghi vào dữ liệu git của thư mục làm việc (.git: hook, config, HEAD, index...): ${target}`;
    }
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
