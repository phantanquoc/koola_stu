import { test } from "node:test";
import assert from "node:assert/strict";
import { readDirOptions } from "./options.js";
import { checkToolCall } from "./guard.js";

const win = process.platform === "win32";
const cwd = win ? "C:/work/report" : "/work/report";
const repo = win ? "C:/work/repo" : "/work/repo";

test("read_dirs có giá trị → additionalDirectories", () => {
  assert.deepEqual(readDirOptions({ read_dirs: [repo] }), { additionalDirectories: [repo] });
});

test("read_dirs rỗng hoặc thiếu → không đặt additionalDirectories", () => {
  assert.deepEqual(readDirOptions({ read_dirs: [] }), {});
  assert.deepEqual(readDirOptions({ read_dirs: null }), {});
  assert.deepEqual(readDirOptions({}), {});
});

test("thư mục đọc thêm vẫn không cho ghi", () => {
  assert.notEqual(checkToolCall(cwd, "Write", { file_path: `${repo}/src/a.ts` }), null);
  assert.notEqual(checkToolCall(cwd, "Edit", { file_path: `${repo}/src/a.ts` }), null);
  assert.equal(checkToolCall(cwd, "Read", { file_path: `${repo}/src/a.ts` }), null);
});

import { externalAllowedTools, mapExternalMcp, summarizeTools } from "./options.js";

test("mapExternalMcp: http/sse/stdio, chỉ đặt alwaysLoad khi true, bỏ headers/env/args rỗng", () => {
  const logs: string[] = [];
  const out = mapExternalMcp(
    {
      h: { type: "http", url: "https://a/mcp", headers: { Authorization: "Bearer x" }, always_load: true },
      s: { type: "sse", url: "https://b/sse", headers: {}, always_load: false },
      c: { type: "stdio", command: "npx", args: ["-y", "pkg"], env: { K: "v" }, always_load: true },
      e: { type: "stdio", command: "bin", args: [], env: {} },
    },
    (m) => logs.push(m),
  );
  assert.deepEqual(out, {
    h: { type: "http", url: "https://a/mcp", headers: { Authorization: "Bearer x" }, alwaysLoad: true },
    s: { type: "sse", url: "https://b/sse" },
    c: { type: "stdio", command: "npx", args: ["-y", "pkg"], env: { K: "v" }, alwaysLoad: true },
    e: { type: "stdio", command: "bin" },
  });
  assert.equal(logs.length, 0);
});

test("mapExternalMcp: bỏ server tên studio (không phân biệt hoa thường) và ghi chú", () => {
  const logs: string[] = [];
  const out = mapExternalMcp({ Studio: { type: "http", url: "u" }, ok: { type: "http", url: "v" } }, (m) => logs.push(m));
  assert.deepEqual(Object.keys(out), ["ok"]);
  assert.equal(logs.length, 1);
  assert.deepEqual(mapExternalMcp(undefined), {});
  assert.deepEqual(mapExternalMcp(null), {});
});

test("externalAllowedTools: mcp__<name>", () => {
  assert.deepEqual(externalAllowedTools(["figma", "gh"]), ["mcp__figma", "mcp__gh"]);
});

test("summarizeTools: số tool và tools_read_only", () => {
  assert.deepEqual(summarizeTools(undefined), {});
  assert.deepEqual(summarizeTools([]), { tools: 0, tools_read_only: false });
  assert.deepEqual(summarizeTools([{ annotations: { readOnly: true } }, { annotations: { readOnly: true } }]), { tools: 2, tools_read_only: true });
  assert.deepEqual(summarizeTools([{ annotations: { readOnly: true } }, {}]), { tools: 2, tools_read_only: false });
});
