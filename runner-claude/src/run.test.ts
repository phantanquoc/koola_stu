import { test } from "node:test";
import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import type { query as sdkQuery } from "@anthropic-ai/claude-agent-sdk";
import { CANCELLED_BEFORE_START, CANCELLED_MESSAGE, readLines, runOnce } from "./run.js";
import type { RunEvent } from "./protocol.js";

const REQ = {
  run_id: "r1",
  agent: { name: "a", description: "d", model: "m", runtime: "claude-sdk", tools: ["Read", "studio.list_team"], prompt: "vai" },
  prompt: "làm đi",
  cwd: process.cwd(),
  max_budget_usd: 1,
  mcp: { url: "http://127.0.0.1:1/mcp", token: "t" },
};

const USAGE = { input_tokens: 7, output_tokens: 3, cache_read_input_tokens: 1, cache_creation_input_tokens: 2 };

interface Fake {
  q: typeof sdkQuery;
  interrupts: () => number;
  /** Tin nhắn người dùng mà runner đưa vào SDK. */
  prompts: unknown[];
  /** Tuỳ chọn runner truyền cho SDK. */
  options: () => Record<string, unknown>;
  closes: () => number;
}

/**
 * SDK giả ở chế độ streaming-input: nhận tin đầu, rồi chờ tới khi `finish` hoặc `interrupt()` đủ điều kiện.
 * Các cổng (gate) cho phép dựng đúng thời điểm của lệnh dừng.
 */
interface Script {
  finish?: Promise<unknown>;
  interruptedResult?: unknown;
  /** SDK chưa kéo tin người dùng từ generator cho tới khi cổng mở (lệnh dừng tới trước tin). */
  initGate?: Promise<void>;
  /** SDK đã kéo tin nhưng chưa phát tin nào cho tới khi cổng mở (interrupt tới trước khi lượt bắt đầu). */
  ackGate?: Promise<void>;
  /** Số lần interrupt đầu bị mất tác dụng (CLI chưa có lượt để dừng). */
  ignoreInterrupts?: number;
  /** Số lần interrupt đầu ném lỗi. */
  throwInterrupts?: number;
  /** Phát tin trống mỗi 30ms trong lúc chờ (để có "tin kế tiếp"). */
  heartbeat?: boolean;
}

function fakeQuery(script: Script): Fake {
  let interrupts = 0;
  const prompts: unknown[] = [];
  let options: Record<string, unknown> = {};
  let wake!: (v: unknown) => void;
  const interrupted = new Promise<unknown>((r) => (wake = r));
  let closed = 0;
  const q = ((params: { prompt: AsyncIterable<unknown>; options: Record<string, unknown> }) => {
    options = params.options;
    async function* gen() {
      if (script.initGate) await script.initGate;
      let got = false;
      for await (const m of params.prompt) {
        prompts.push(m);
        got = true;
        break; // chỉ cần tin đầu; generator của runner vẫn mở tới khi có kết quả
      }
      if (!got) return; // đầu vào kết thúc mà không có tin: SDK dừng, không có kết quả
      if (script.ackGate) await script.ackGate;
      yield { type: "assistant", message: { content: [{ type: "text", text: "đang làm" }] } };
      for (;;) {
        const tick = script.heartbeat ? new Promise((r) => setTimeout(() => r("tick"), 30)) : new Promise<never>(() => {});
        const result = await Promise.race([script.finish ?? new Promise<never>(() => {}), interrupted, tick]);
        if (result === "tick") {
          yield { type: "assistant", message: { content: [] } };
          continue;
        }
        yield result;
        return;
      }
    }
    const it = gen();
    return Object.assign(it, {
      interrupt: async () => {
        interrupts++;
        if (interrupts <= (script.throwInterrupts ?? 0)) throw new Error("control request timeout");
        if (interrupts > (script.ignoreInterrupts ?? 0)) wake(script.interruptedResult);
      },
      close: () => {
        closed++;
      },
    });
  }) as unknown as typeof sdkQuery;
  return { q, interrupts: () => interrupts, prompts, options: () => options, closes: () => closed };
}

const SUCCESS = { type: "result", subtype: "success", is_error: false, result: "xong", num_turns: 2, total_cost_usd: 0.5, usage: USAGE };
const INTERRUPTED = {
  type: "result",
  subtype: "error_during_execution",
  is_error: true,
  errors: [],
  num_turns: 1,
  total_cost_usd: 0.42,
  usage: USAGE,
};

function harness(fake: Fake) {
  const stdin = new PassThrough();
  const events: RunEvent[] = [];
  const hellos: unknown[] = [];
  const logs: string[] = [];
  const done = runOnce({
    query: fake.q,
    stdin,
    emit: (e) => (e.type === "ready" ? hellos.push(e) : events.push(e)),
    log: (m) => logs.push(m),
    env: {},
  });
  return { stdin, events, hellos, logs, done };
}

const tick = () => new Promise((r) => setTimeout(r, 30));

test("readLines tách dòng, bỏ dòng rỗng và xử lý dòng cuối không có xuống dòng", async () => {
  const input = (async function* () {
    yield Buffer.from('{"a":1}\n\n{"b"');
    yield Buffer.from(':2}\r\n{"c":3}');
  })();
  const out: string[] = [];
  for await (const l of readLines(input)) out.push(l);
  assert.deepEqual(out, ['{"a":1}', '{"b":2}', '{"c":3}']);
});

test("hoàn thành bình thường: sự kiện done như cũ, không interrupt", async () => {
  const fake = fakeQuery({ finish: Promise.resolve(SUCCESS) });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n"); // stdin giữ mở sau dòng đầu
  assert.equal(await h.done, 0);
  assert.deepEqual(h.events[0], { type: "text", text: "đang làm" });
  const done = h.events[1];
  assert.equal(done.type, "done");
  if (done.type === "done") {
    assert.equal(done.result, "xong");
    assert.equal(done.cost_usd, 0.5);
    assert.equal(done.num_turns, 2);
    assert.deepEqual(done.usage, USAGE);
  }
  assert.equal(fake.interrupts(), 0);
  // Đưa vào SDK đúng một tin người dùng, dạng streaming-input.
  assert.deepEqual(fake.prompts, [
    { type: "user", message: { role: "user", content: "làm đi" }, parent_tool_use_id: null, session_id: "" },
  ]);
  const opts = fake.options();
  assert.deepEqual(opts.allowedTools, ["Read", "mcp__studio__list_team"]);
  assert.equal(opts.maxBudgetUsd, 1);
  assert.equal(opts.permissionMode, "dontAsk");
  h.stdin.end();
});

test("dòng đầu là request: không cần chờ stdin đóng", async () => {
  const fake = fakeQuery({ finish: Promise.resolve(SUCCESS) });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  // Không end() stdin: nếu runner còn đọc tới EOF thì sẽ treo ở đây.
  assert.equal(await h.done, 0);
  assert.ok(h.events.some((e) => e.type === "done"));
});

test("lệnh cancel → interrupt → sự kiện error mang chi phí, token, số lượt, subtype", async () => {
  const fake = fakeQuery({ interruptedResult: INTERRUPTED });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await tick();
  assert.equal(fake.interrupts(), 0);
  h.stdin.write('{"type":"cancel"}\n');
  assert.equal(await h.done, 0);
  assert.equal(fake.interrupts(), 1);
  assert.deepEqual(h.events.at(-1), {
    type: "error",
    message: CANCELLED_MESSAGE,
    cost_usd: 0.42,
    usage: USAGE,
    num_turns: 1,
    subtype: "error_during_execution",
  });
});

test("cancel gửi nhiều lần chỉ interrupt một lần", async () => {
  const fake = fakeQuery({ interruptedResult: INTERRUPTED });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await tick();
  h.stdin.write('{"type":"cancel"}\n{"type":"cancel"}\n');
  await h.done;
  assert.equal(fake.interrupts(), 1);
});

test("stdin đóng trước khi có kết quả → interrupt", async () => {
  const fake = fakeQuery({ interruptedResult: INTERRUPTED });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await tick();
  h.stdin.end();
  assert.equal(await h.done, 0);
  assert.equal(fake.interrupts(), 1);
  const last = h.events.at(-1);
  assert.equal(last?.type, "error");
  if (last?.type === "error") {
    assert.equal(last.message, CANCELLED_MESSAGE);
    assert.equal(last.cost_usd, 0.42);
  }
});

test("dòng điều khiển sai dạng bị bỏ qua, không interrupt", async () => {
  const fake = fakeQuery({ finish: new Promise((r) => setTimeout(() => r(SUCCESS), 150)) });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await tick();
  h.stdin.write('không phải json\n{"type":"la-hoac"}\n');
  assert.equal(await h.done, 0);
  assert.equal(fake.interrupts(), 0);
  assert.ok(h.events.some((e) => e.type === "done"));
  assert.ok(h.logs.some((l) => l.includes("sai dạng")), h.logs.join("|"));
  assert.ok(h.logs.some((l) => l.includes("không hiểu")), h.logs.join("|"));
});

test("lỗi khác (hết ngân sách) giữ nguyên lý do và vẫn mang chi phí", async () => {
  const budget = { ...INTERRUPTED, subtype: "error_max_budget_usd", total_cost_usd: 1.01, num_turns: 4 };
  const fake = fakeQuery({ finish: Promise.resolve(budget) });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await h.done;
  const last = h.events.at(-1);
  assert.equal(last?.type, "error");
  if (last?.type === "error") {
    assert.match(last.message, /^error_max_budget_usd/);
    assert.equal(last.cost_usd, 1.01);
    assert.equal(last.subtype, "error_max_budget_usd");
    assert.equal(last.num_turns, 4);
  }
  assert.equal(fake.interrupts(), 0);
  h.stdin.end();
});

test("stdin đóng mà không có RunRequest → error", async () => {
  const fake = fakeQuery({});
  const h = harness(fake);
  h.stdin.end();
  assert.equal(await h.done, 1);
  assert.equal(h.events[0].type, "error");
});

test("bắt tay: runner báo ready protocol 2 ngay, trước khi nhận request", async () => {
  const fake = fakeQuery({ finish: Promise.resolve(SUCCESS) });
  const h = harness(fake);
  assert.deepEqual(h.hellos, [{ type: "ready", protocol: 2 }]);
  assert.equal(h.events.length, 0);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await h.done;
  assert.equal(h.hellos.length, 1);
});

test("dừng trước khi SDK kéo tin: không đưa tin, kết thúc bằng lỗi có cấu trúc, chưa tiêu gì", async () => {
  let open!: () => void;
  const fake = fakeQuery({ initGate: new Promise<void>((r) => (open = r)) });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await tick();
  h.stdin.write('{"type":"cancel"}\n');
  await tick();
  open();
  assert.equal(await h.done, 0);
  assert.deepEqual(fake.prompts, [], "tin người dùng không được đưa cho SDK");
  assert.equal(fake.interrupts(), 0, "chưa có lượt để interrupt");
  assert.deepEqual(h.events.at(-1), {
    type: "error",
    message: CANCELLED_MESSAGE,
    usage: { input_tokens: 0, output_tokens: 0, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 },
    num_turns: 0,
    subtype: CANCELLED_BEFORE_START,
  });
});

test("dừng sau khi đưa tin nhưng trước khi SDK nhận lượt: gửi lại interrupt khi có tin đầu", async () => {
  let open!: () => void;
  const fake = fakeQuery({ ackGate: new Promise<void>((r) => (open = r)), ignoreInterrupts: 1, interruptedResult: INTERRUPTED });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await tick();
  h.stdin.write('{"type":"cancel"}\n');
  await tick();
  assert.equal(fake.interrupts(), 1, "interrupt đầu (bị mất vì CLI chưa có lượt)");
  open();
  assert.equal(await h.done, 0);
  assert.equal(fake.interrupts(), 2, "gửi lại khi tin đầu của lượt tới");
  const last = h.events.at(-1);
  assert.equal(last?.type, "error");
  if (last?.type === "error") {
    assert.equal(last.message, CANCELLED_MESSAGE);
    assert.equal(last.cost_usd, 0.42);
  }
});

test("interrupt() ném lỗi: thử lại một lần ở tin kế tiếp và ghi log", async () => {
  const fake = fakeQuery({ throwInterrupts: 1, interruptedResult: INTERRUPTED, heartbeat: true });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await tick();
  h.stdin.write('{"type":"cancel"}\n');
  assert.equal(await h.done, 0);
  assert.equal(fake.interrupts(), 2);
  assert.ok(h.logs.some((l) => l.includes("interrupt lỗi")), h.logs.join("|"));
  const last = h.events.at(-1);
  assert.equal(last?.type, "error");
  if (last?.type === "error") assert.equal(last.message, CANCELLED_MESSAGE);
});

test("cancel sau khi đã có kết quả: bỏ qua, không interrupt, không thêm sự kiện", async () => {
  const fake = fakeQuery({ finish: Promise.resolve(SUCCESS) });
  const h = harness(fake);
  h.stdin.write(JSON.stringify(REQ) + "\n");
  await h.done;
  const before = h.events.length;
  h.stdin.write('{"type":"cancel"}\n');
  await tick();
  assert.equal(fake.interrupts(), 0);
  assert.equal(h.events.length, before);
  assert.ok(!h.logs.some((l) => l.includes("lỗi")), h.logs.join("|"));
  h.stdin.end();
});
