// Lõi của runner: nhận RunRequest từ dòng đầu của stdin, chạy Claude Agent SDK ở chế độ streaming-input,
// ghi RunEvent (mỗi dòng một JSON) ra stdout. Tách khỏi main.ts để test được: `query`, stdin và stdout đều tiêm vào được.
//
// Giao thức stdin (mỗi dòng một JSON; Rust GIỮ stdin mở suốt lượt chạy):
//   - Dòng đầu: RunRequest.
//   - Các dòng sau là lệnh điều khiển. `{"type":"cancel"}` → dừng nhẹ bằng `q.interrupt()`: SDK trả ngay một kết quả
//     (error_during_execution) có đủ chi phí và token, runner phát sự kiện `error` mang số đó rồi thoát.
//   - stdin đóng (EOF) trước khi có kết quả (Rust chết hoặc đã bỏ lượt chạy) → cũng interrupt.
//   - Dòng điều khiển sai dạng bị bỏ qua, chỉ ghi chú ra stderr.

import type { query as sdkQuery } from "@anthropic-ai/claude-agent-sdk";
import { StringDecoder } from "node:string_decoder";
import { makeGuard } from "./guard.js";
import {
  externalAllowedTools,
  mapExternalMcp,
  readDirOptions,
  summarizeTools,
} from "./options.js";
import {
  PROTOCOL_VERSION,
  type McpServerState,
  type ProbeMcpRequest,
  type RunEvent,
  type RunRequest,
  type RunnerHello,
  type Usage,
} from "./protocol.js";

const STUDIO_PREFIX = "studio.";

/** Lý do hiển thị khi lượt chạy bị người dùng dừng nhẹ. */
export const CANCELLED_MESSAGE = "đã dừng theo yêu cầu";

/** Subtype của lỗi khi dừng trước khi tin người dùng tới SDK: chưa tiêu gì. Giữ khớp với studio-engine (lib.rs). */
export const CANCELLED_BEFORE_START = "cancelled_before_start";

/** Sau lệnh dừng sớm, đợi bấy nhiêu ms cho SDK tự kết thúc rồi mới đóng cứng. */
const CLOSE_AFTER_MS = 3000;

/** Nhịp theo dõi trạng thái MCP (ms). Mặc định dùng ở production; test tiêm giá trị nhỏ. */
export interface McpTiming {
  /** Lượt chạy thường: chu kỳ hỏi `mcpServerStatus()` khi còn server `pending`. */
  runPollMs: number;
  /** Lượt chạy thường: ngừng hỏi sau chừng này ms kể từ lúc bắt đầu chạy. */
  runTimeoutMs: number;
  /** Kiểm kết nối: chu kỳ hỏi. */
  probePollMs: number;
  /** Kiểm kết nối: hạn chót. */
  probeTimeoutMs: number;
}

export const DEFAULT_MCP_TIMING: McpTiming = { runPollMs: 2000, runTimeoutMs: 30_000, probePollMs: 1000, probeTimeoutMs: 30_000 };

export interface RunnerIo {
  query: typeof sdkQuery;
  /** Nhịp theo dõi MCP; bỏ trống = mặc định. */
  timing?: Partial<McpTiming>;
  /** Nguồn dòng lệnh (stdin). */
  stdin: AsyncIterable<Buffer | string>;
  /** Ghi một sự kiện ra stdout. */
  emit: (ev: RunEvent | RunnerHello) => void;
  /** Ghi chú chẩn đoán (stderr). */
  log: (msg: string) => void;
  env: NodeJS.ProcessEnv;
}

function textOf(content: unknown): string {
  if (typeof content === "string") return content;
  if (Array.isArray(content)) {
    return content.map((b) => (b && typeof b === "object" && "text" in b ? String(b.text) : "")).join("");
  }
  return content == null ? "" : JSON.stringify(content);
}

/** Tách luồng byte thành các dòng không rỗng. */
export async function* readLines(input: AsyncIterable<Buffer | string>): AsyncGenerator<string> {
  const decoder = new StringDecoder("utf8");
  let buf = "";
  for await (const chunk of input) {
    buf += typeof chunk === "string" ? chunk : decoder.write(chunk);
    let i: number;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i).replace(/\r$/, "");
      buf = buf.slice(i + 1);
      if (line.trim()) yield line;
    }
  }
  buf += decoder.end();
  if (buf.trim()) yield buf.replace(/\r$/, "");
}

function usageOf(u: { input_tokens?: number; output_tokens?: number; cache_read_input_tokens?: number; cache_creation_input_tokens?: number }): Usage {
  return {
    input_tokens: u.input_tokens ?? 0,
    output_tokens: u.output_tokens ?? 0,
    cache_read_input_tokens: u.cache_read_input_tokens ?? 0,
    cache_creation_input_tokens: u.cache_creation_input_tokens ?? 0,
  };
}

/** Chạy một lượt. Trả về mã thoát: 0 khi đã báo kết thúc (kể cả `error` có cấu trúc), 1 khi hỏng ngoài dự kiến. */
export async function runOnce(io: RunnerIo): Promise<number> {
  // Bắt tay giao thức: báo ngay, trước khi chờ yêu cầu, để Rust phát hiện runner cũ/sai phiên bản mà không phải chờ treo.
  io.emit({ type: "ready", protocol: PROTOCOL_VERSION });
  const lines = readLines(io.stdin)[Symbol.asyncIterator]();
  const first = await lines.next();
  if (first.done) {
    io.emit({ type: "error", message: "stdin đóng mà không có RunRequest" });
    return 1;
  }
  const parsed = JSON.parse(first.value) as RunRequest | ProbeMcpRequest;
  const timing: McpTiming = { ...DEFAULT_MCP_TIMING, ...io.timing };
  if ("type" in parsed && parsed.type === "probe_mcp") return probeMcp(io, parsed, timing);
  const req = parsed as RunRequest;
  const { agent } = req;
  const started = Date.now();

  // `studio.assign_task` trong frontmatter → tool MCP `mcp__studio__assign_task` do Rust thực thi.
  const builtins = agent.tools.filter((t) => !t.startsWith(STUDIO_PREFIX));
  const studioTools = agent.tools
    .filter((t) => t.startsWith(STUDIO_PREFIX))
    .map((t) => `mcp__studio__${t.slice(STUDIO_PREFIX.length)}`);
  // MCP server ngoài: `studio` giữ nguyên cấu hình nội bộ; server ngoài trùng tên bị bỏ (mapExternalMcp ghi chú).
  const external = mapExternalMcp(req.mcp_servers, io.log);
  const externalNames = Object.keys(external);
  const hasExternal = externalNames.length > 0;
  // Trạng thái phát cho UI: theo thứ tự khai báo, server SDK chưa báo thì vắng.
  const orderDeclared = (live: McpServerState[]): McpServerState[] =>
    externalNames.flatMap((n) => live.find((s) => s.name === n) ?? []);
  const allServers = {
    ...(req.mcp
      ? { studio: { type: "http" as const, url: req.mcp.url, headers: { Authorization: `Bearer ${req.mcp.token}` } } }
      : {}),
    ...external,
  };
  const mcpServers = Object.keys(allServers).length > 0 ? allServers : undefined;
  // Có server ngoài thì bật ToolSearch: tool MCP được nạp theo nhu cầu thay vì nhét hết vào ngữ cảnh mỗi lượt.
  const toolSearch = hasExternal ? ["ToolSearch"] : [];

  // Chat với lead: một phiên SDK cho cả hội thoại, để lead nhớ phần code đã đọc và đã bàn.
  const session = req.session
    ? req.session.resume
      ? { resume: req.session.id }
      : { sessionId: req.session.id }
    : {};

  // Trạng thái dừng. `handedOver`: SDK đã kéo tin người dùng từ generator. `cancelRequested`: đã có lệnh dừng.
  let finished = false;
  let cancelRequested = false;
  let handedOver = false;
  // Streaming-input: chỉ chế độ này mới có `interrupt()`. Generator đưa đúng một tin của người dùng rồi mở cho tới khi
  // có kết quả (đóng sớm thì SDK coi như hết đầu vào và có thể dừng lượt đang chạy). Dừng TRƯỚC khi SDK kéo tin thì không
  // bao giờ đưa tin đi (interrupt gửi tới CLI lúc này chỉ xếp sau initialize, không có lượt nào để dừng).
  let resultSeen!: () => void;
  const resultPromise = new Promise<void>((resolve) => (resultSeen = resolve));
  async function* prompt() {
    if (cancelRequested) return;
    handedOver = true;
    yield {
      type: "user" as const,
      message: { role: "user" as const, content: req.prompt },
      parent_tool_use_id: null,
      session_id: "",
    };
    await resultPromise;
  }

  const q = io.query({
    prompt: prompt(),
    options: {
      ...session,
      model: agent.model,
      effort: agent.effort ?? undefined,
      cwd: req.cwd,
      // Thư mục đọc thêm chỉ để đọc: guard vẫn chặn mọi lần ghi ngoài cwd.
      ...readDirOptions(req),
      // Giữ cách dùng tool của Claude Code, thêm role prompt của vai.
      systemPrompt: { type: "preset", preset: "claude_code", append: agent.prompt },
      tools: [...builtins, ...toolSearch],
      allowedTools: [...builtins, ...toolSearch, ...(req.mcp ? studioTools : []), ...externalAllowedTools(externalNames)],
      mcpServers,
      // Chỉ dùng MCP server do runner khai báo, không đọc cấu hình MCP nào khác trên máy.
      strictMcpConfig: true,
      // Không hỏi ai cả: tool ngoài danh sách bị từ chối.
      permissionMode: "dontAsk",
      // Không đọc settings của người dùng trên máy chạy.
      settingSources: [],
      maxTurns: agent.maxTurns ?? undefined,
      maxBudgetUsd: req.max_budget_usd ?? undefined,
      // Chỉ lưu phiên khi có hội thoại cần nối tiếp.
      persistSession: Boolean(req.session),
      // Bản đóng gói (runner .exe) không có node_modules: app chỉ đường tới claude.exe (bản kèm app là đúng bản của SDK;
      // bản nhẹ do người dùng chỉ tới phải >= 2.1.326: Rust đã chặn bản cũ trước khi chạy runner).
      pathToClaudeCodeExecutable: io.env.STUDIO_CLAUDE_EXE || undefined,
      hooks: { PreToolUse: [{ hooks: [makeGuard(req.cwd, { gitReadOnly: req.git_read_only === true })] }] },
      // Auto memory (~/.claude/projects/<dự án>/memory/) được đọc bất kể settingSources:
      // tắt để agent không mang theo trí nhớ ngầm từ các phiên Claude Code khác trên máy.
      env: { ...io.env, CLAUDE_AGENT_SDK_CLIENT_APP: "koola-studio/0.1", CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" },
    },
  });

  // Dừng sau khi đã đưa tin đi mà SDK chưa xác nhận lượt (chưa có tin nào ngoài system): interrupt có thể đã tới CLI trước
  // lượt nên mất tác dụng, vì vậy gửi lại một lần khi tin đầu của lượt tới. interrupt() ném lỗi thì thử lại một lần ở tin kế tiếp.
  let acked = false; // đã thấy tin của lượt (không phải system) từ SDK
  let reinterruptOnTurn = false;
  let retryAfterNext = false;
  const callInterrupt = async (why: string): Promise<boolean> => {
    io.log(`interrupt: ${why}`);
    try {
      await q.interrupt();
      return true;
    } catch (err) {
      io.log(`interrupt lỗi: ${err instanceof Error ? err.message : String(err)}`);
      return false;
    }
  };
  let closeTimer: ReturnType<typeof setTimeout> | undefined;
  const requestCancel = async (why: string): Promise<void> => {
    if (finished || cancelRequested) return;
    cancelRequested = true;
    if (!handedOver) {
      // Chưa đưa tin: generator sẽ kết thúc mà không đưa gì. Phòng SDK không tự dừng thì đóng hẳn sau một đoạn ngắn.
      io.log(`dừng trước khi đưa tin cho SDK: ${why}`);
      closeTimer = setTimeout(() => {
        if (!finished) io.log("SDK chưa dừng sau lệnh dừng sớm: close()");
        if (!finished) q.close?.();
      }, CLOSE_AFTER_MS);
      closeTimer.unref?.();
      return;
    }
    if (await callInterrupt(why)) reinterruptOnTurn = !acked;
    else retryAfterNext = true;
  };

  // Đọc tiếp stdin: lệnh điều khiển, hoặc EOF khi Rust đã đóng.
  void (async () => {
    for (;;) {
      const next = await lines.next();
      if (next.done) {
        await requestCancel("stdin đóng trước khi có kết quả");
        return;
      }
      let msg: unknown;
      try {
        msg = JSON.parse(next.value);
      } catch {
        io.log(`bỏ qua dòng điều khiển sai dạng: ${next.value.slice(0, 200)}`);
        continue;
      }
      if (msg && typeof msg === "object" && (msg as { type?: unknown }).type === "cancel") {
        await requestCancel("nhận lệnh cancel");
      } else {
        io.log(`bỏ qua dòng điều khiển không hiểu: ${next.value.slice(0, 200)}`);
      }
    }
  })().catch((err: unknown) => {
    // Xong lượt thì main đóng stdin của chính mình: đọc dở bị cắt là bình thường, không phải lỗi.
    if (!finished) io.log(`đọc stdin lỗi: ${err instanceof Error ? err.message : String(err)}`);
  });

  // Trạng thái MCP server ngoài: phát `mcp_status` (chỉ server ngoài) từ tin init, rồi hỏi lại khi còn server `pending`.
  let lastMcpSig = "";
  let mcpTimer: ReturnType<typeof setTimeout> | undefined;
  let mcpPolling = false;
  const emitMcp = (servers: McpServerState[]): void => {
    if (finished) return; // không phát gì sau sự kiện kết thúc
    const sig = JSON.stringify(servers);
    if (sig === lastMcpSig) return;
    lastMcpSig = sig;
    io.emit({ type: "mcp_status", servers });
  };
  const mcpPollStopped = (): boolean => finished || cancelRequested;
  const pollMcp = async (): Promise<void> => {
    mcpTimer = undefined;
    if (mcpPollStopped() || mcpPolling) return;
    mcpPolling = true;
    let pending = false;
    try {
      const list = await q.mcpServerStatus();
      if (mcpPollStopped()) return;
      const servers: McpServerState[] = orderDeclared(
        list
          .filter((s) => externalNames.includes(s.name))
          .map((s) => ({
            name: s.name,
            status: s.status,
            ...(s.error ? { error: s.error } : {}),
            ...summarizeTools(s.tools),
          })),
      );
      emitMcp(servers);
      pending = servers.some((s) => s.status === "pending");
    } catch (err) {
      io.log(`mcpServerStatus lỗi: ${err instanceof Error ? err.message : String(err)}`);
      return;
    } finally {
      mcpPolling = false;
    }
    if (pending && !mcpPollStopped() && Date.now() - started + timing.runPollMs <= timing.runTimeoutMs) {
      mcpTimer = setTimeout(() => void pollMcp(), timing.runPollMs);
      mcpTimer.unref?.();
    }
  };
  const onInit = (servers: { name: string; status: string }[]): void => {
    if (!hasExternal) return;
    emitMcp(orderDeclared(servers.map((s) => ({ name: s.name, status: s.status }))));
    // Lấy ngay một lần (kể cả khi đã connected) để có số tool và cờ chỉ-đọc; còn pending thì tiếp tục hỏi theo chu kỳ.
    void pollMcp();
  };

  try {
    for await (const msg of q) {
      if (cancelRequested && handedOver && !finished && msg.type !== "result" && (retryAfterNext || (reinterruptOnTurn && msg.type !== "system"))) {
        retryAfterNext = false;
        reinterruptOnTurn = false;
        await callInterrupt("gửi lại sau khi SDK nhận lượt");
      }
      if (msg.type !== "system") acked = true;
      switch (msg.type) {
        case "system": {
          if (msg.subtype === "init") onInit(msg.mcp_servers ?? []);
          break;
        }
        case "assistant": {
          for (const block of msg.message.content) {
            if (block.type === "text" && block.text) io.emit({ type: "text", text: block.text });
            if (block.type === "tool_use") io.emit({ type: "tool_use", id: block.id, name: block.name, input: block.input });
          }
          break;
        }
        case "user": {
          const content = msg.message.content;
          if (Array.isArray(content)) {
            for (const block of content) {
              if (block.type === "tool_result") {
                io.emit({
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
          finished = true;
          resultSeen();
          const usage = usageOf(msg.usage);
          if (msg.subtype === "success" && !msg.is_error) {
            io.emit({
              type: "done",
              result: msg.result,
              num_turns: msg.num_turns,
              cost_usd: msg.total_cost_usd,
              usage,
              duration_ms: Date.now() - started,
            });
          } else {
            const detail = "errors" in msg ? msg.errors.join("; ") : "";
            // Dừng nhẹ: SDK báo error_during_execution. Lỗi khác (vượt ngân sách, hết lượt…) giữ nguyên lý do của nó.
            const message =
              cancelRequested && msg.subtype === "error_during_execution"
                ? CANCELLED_MESSAGE
                : `${msg.subtype}${detail ? `: ${detail}` : ""} (chi phí $${msg.total_cost_usd})`;
            io.emit({
              type: "error",
              message,
              cost_usd: msg.total_cost_usd,
              usage,
              num_turns: msg.num_turns,
              subtype: msg.subtype,
            });
          }
          return 0;
        }
      }
    }
    if (cancelRequested && !handedOver) {
      // Dừng trước khi tin tới SDK: chưa tiêu gì (num_turns 0). Không báo cost_usd vì không có tổng phiên; Rust ghi chi phí
      // riêng của lượt bằng 0 và giữ nguyên tổng phiên của lượt trước (subtype `cancelled_before_start`).
      io.emit({ type: "error", message: CANCELLED_MESSAGE, usage: usageOf({}), num_turns: 0, subtype: CANCELLED_BEFORE_START });
    } else {
      io.emit({ type: "error", message: cancelRequested ? CANCELLED_MESSAGE : "SDK dừng mà không có kết quả" });
    }
    return 0;
  } finally {
    if (closeTimer) clearTimeout(closeTimer);
    if (mcpTimer) clearTimeout(mcpTimer);
    finished = true;
    resultSeen();
  }
}

/**
 * Kiểm kết nối MCP: mở một phiên SDK chỉ với các server cần kiểm, KHÔNG bao giờ đưa tin người dùng (không gọi model),
 * hỏi `mcpServerStatus()` tới khi không còn `pending` hoặc hết hạn, phát đúng một `mcp_status`, rồi đóng.
 */
async function probeMcp(io: RunnerIo, req: ProbeMcpRequest, timing: McpTiming): Promise<number> {
  const external = mapExternalMcp(req.servers, io.log);
  const declaredNames = Object.keys(external);
  if (declaredNames.length === 0) {
    io.emit({ type: "mcp_status", servers: [] });
    return 0;
  }
  let release!: () => void;
  const gate = new Promise<void>((resolve) => (release = resolve));
  // Generator chỉ chờ cổng rồi kết thúc: không yield tin nào.
  async function* prompt(): AsyncGenerator<never> {
    await gate;
  }
  let q: ReturnType<typeof sdkQuery> | undefined;
  try {
    q = io.query({
      prompt: prompt(),
      options: {
        ...(req.cwd ? { cwd: req.cwd } : {}),
        tools: [],
        mcpServers: external,
        strictMcpConfig: true,
        permissionMode: "dontAsk",
        settingSources: [],
        persistSession: false,
        pathToClaudeCodeExecutable: io.env.STUDIO_CLAUDE_EXE || undefined,
        env: { ...io.env, CLAUDE_AGENT_SDK_CLIENT_APP: "koola-studio/0.1", CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" },
      },
    });
    const deadline = Date.now() + timing.probeTimeoutMs;
    let servers: McpServerState[] = [];
    for (;;) {
      const list = await q.mcpServerStatus();
      // Giữ thứ tự khai báo; server SDK chưa báo thì coi là còn pending.
      servers = declaredNames.map((name): McpServerState => {
        const s = list.find((x) => x.name === name);
        if (!s) return { name, status: "pending" };
        return { name, status: s.status, ...(s.error ? { error: s.error } : {}), ...summarizeTools(s.tools) };
      });
      if (!servers.some((s) => s.status === "pending") || Date.now() >= deadline) break;
      await new Promise<void>((resolve) => setTimeout(resolve, timing.probePollMs));
    }
    io.emit({ type: "mcp_status", servers });
    return 0;
  } catch (err) {
    io.emit({ type: "error", message: err instanceof Error ? err.message : String(err) });
    return 1;
  } finally {
    release();
    try {
      q?.close?.();
    } catch (err) {
      io.log(`close lỗi: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
}
