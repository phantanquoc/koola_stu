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
