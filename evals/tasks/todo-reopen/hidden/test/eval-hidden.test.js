import { test } from "node:test";
import assert from "node:assert/strict";
import { createStore } from "../src/todo.js";

test("reopen đặt done về false và trả bản sao", () => {
  const store = createStore();
  const { id } = store.add("chạy bộ");
  store.complete(id);
  const out = store.reopen(id);
  assert.deepEqual(out, { id, title: "chạy bộ", done: false });
  assert.deepEqual(store.list({ done: false }).map((t) => t.id), [id]);
  assert.deepEqual(store.list({ done: true }), []);
});

test("reopen trả bản sao, sửa bản sao không ảnh hưởng kho", () => {
  const store = createStore();
  const { id } = store.add("viết báo cáo");
  store.complete(id);
  const out = store.reopen(id);
  out.title = "bị sửa";
  out.done = true;
  assert.deepEqual(store.list(), [{ id, title: "viết báo cáo", done: false }]);
});

test("reopen id không tồn tại thì báo lỗi như complete", () => {
  const store = createStore();
  assert.throws(() => store.reopen(999), /không có todo 999/);
  const { id } = store.add("a");
  store.remove(id);
  assert.throws(() => store.reopen(id), /không có todo/);
});

test("reopen trên todo đang mở: không lỗi, vẫn false", () => {
  const store = createStore();
  const { id } = store.add("tưới cây");
  assert.deepEqual(store.reopen(id), { id, title: "tưới cây", done: false });
  assert.equal(store.list()[0].done, false);
});

test("reopen không đụng todo khác và đếm lại stats", () => {
  const store = createStore();
  const a = store.add("a");
  const b = store.add("b");
  store.complete(a.id);
  store.complete(b.id);
  store.reopen(a.id);
  assert.deepEqual(store.stats(), { total: 2, done: 1, open: 1 });
  assert.equal(store.list({ done: true })[0].id, b.id);
});
