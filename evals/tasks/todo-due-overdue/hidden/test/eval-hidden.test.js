import { test } from "node:test";
import assert from "node:assert/strict";
import { createStore } from "../src/todo.js";

test("add có due hợp lệ thì trả về kèm due", () => {
  const store = createStore();
  const t = store.add("nộp thuế", { due: "2026-03-31" });
  assert.deepEqual(t, { id: t.id, title: "nộp thuế", done: false, due: "2026-03-31" });
  assert.equal(store.list()[0].due, "2026-03-31");
});

test("todo không có due thì không có khoá due", () => {
  const store = createStore();
  const a = store.add("a");
  const b = store.add("b", {});
  const c = store.add("c", { due: undefined });
  for (const t of [a, b, c]) {
    assert.equal(Object.hasOwn(t, "due"), false);
    assert.deepEqual(t, { id: t.id, title: t.title, done: false });
  }
  for (const t of store.list()) assert.equal(Object.hasOwn(t, "due"), false);
});

test("due sai định dạng hoặc ngày không có thật thì báo lỗi /due/ và không thêm gì", () => {
  const store = createStore();
  const bad = [
    "2026-02-30",
    "2025-02-29",
    "2026-13-01",
    "2026-00-10",
    "2026-04-31",
    "2026-1-5",
    "26-01-05",
    "2026/01/05",
    "2026-01-05T10:00",
    "ngày mai",
    "",
    20260105,
  ];
  for (const due of bad) {
    assert.throws(() => store.add("x", { due }), /due/, `due=${JSON.stringify(due)}`);
  }
  assert.deepEqual(store.list(), []);
});

test("due là ngày nhuận hợp lệ", () => {
  const store = createStore();
  assert.equal(store.add("nhuận", { due: "2024-02-29" }).due, "2024-02-29");
  assert.equal(store.add("cuối năm", { due: "2026-12-31" }).due, "2026-12-31");
});

test("complete, rename, list giữ due", () => {
  const store = createStore();
  const { id } = store.add("họp", { due: "2026-05-01" });
  assert.equal(store.complete(id).due, "2026-05-01");
  assert.equal(store.rename(id, "họp nhóm").due, "2026-05-01");
  assert.equal(store.list()[0].due, "2026-05-01");
});

test("overdue: chưa xong, due < today, sắp theo due rồi id, không tính due = today", () => {
  const store = createStore();
  const a = store.add("a", { due: "2026-03-10" });
  const b = store.add("b", { due: "2026-01-05" });
  const c = store.add("c", { due: "2026-03-10" });
  const d = store.add("d", { due: "2026-03-15" });
  store.add("không hạn");
  const e = store.add("e", { due: "2025-12-31" });
  store.complete(b.id);
  const out = store.overdue("2026-03-15");
  assert.deepEqual(
    out.map((t) => t.id),
    [e.id, a.id, c.id],
  );
  assert.ok(!out.some((t) => t.id === d.id), "due bằng today không quá hạn");
  assert.deepEqual(out[0], { id: e.id, title: "e", done: false, due: "2025-12-31" });
});

test("overdue trả bản sao, rỗng thì trả mảng rỗng", () => {
  const store = createStore();
  assert.deepEqual(store.overdue("2026-01-01"), []);
  const { id } = store.add("a", { due: "2026-01-01" });
  const out = store.overdue("2026-01-02");
  out[0].title = "bị sửa";
  out[0].done = true;
  assert.deepEqual(store.list(), [{ id, title: "a", done: false, due: "2026-01-01" }]);
});

test("overdue kiểm today giống như due", () => {
  const store = createStore();
  store.add("a", { due: "2026-01-01" });
  for (const today of ["2026-02-30", "2026-1-1", "hôm nay", "", undefined, 20260101]) {
    assert.throws(() => store.overdue(today), /due/, `today=${JSON.stringify(today)}`);
  }
});
