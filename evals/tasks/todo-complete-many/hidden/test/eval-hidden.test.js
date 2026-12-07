import { test } from "node:test";
import assert from "node:assert/strict";
import { createStore } from "../src/todo.js";

function seed() {
  const store = createStore();
  const a = store.add("a");
  const b = store.add("b");
  const c = store.add("c");
  return { store, a, b, c };
}

test("completeMany đánh dấu xong và trả số todo đổi từ mở sang xong", () => {
  const { store, a, b, c } = seed();
  assert.equal(store.completeMany([a.id, c.id]), 2);
  assert.deepEqual(
    store.list().map((t) => [t.id, t.done]),
    [
      [a.id, true],
      [b.id, false],
      [c.id, true],
    ],
  );
});

test("todo đã xong từ trước không được đếm", () => {
  const { store, a, b } = seed();
  store.complete(a.id);
  assert.equal(store.completeMany([a.id, b.id]), 1);
  assert.equal(store.completeMany([a.id, b.id]), 0);
});

test("id trùng nhau thì chỉ đếm một lần", () => {
  const { store, a, b } = seed();
  assert.equal(store.completeMany([a.id, a.id, b.id, a.id]), 2);
  assert.deepEqual(store.stats(), { total: 3, done: 2, open: 1 });
});

test("mảng rỗng trả 0 và không đổi gì", () => {
  const { store } = seed();
  assert.equal(store.completeMany([]), 0);
  assert.deepEqual(store.stats(), { total: 3, done: 0, open: 3 });
});

test("không phải mảng thì báo lỗi /mảng/", () => {
  const { store, a } = seed();
  for (const bad of [a.id, String(a.id), undefined, null, {}, { length: 1, 0: a.id }]) {
    assert.throws(() => store.completeMany(bad), /mảng/, `ids=${JSON.stringify(bad)}`);
  }
  assert.equal(store.stats().done, 0);
});

test("nguyên tử: một id không tồn tại thì báo lỗi và không đổi todo nào", () => {
  const { store, a, b } = seed();
  assert.throws(() => store.completeMany([a.id, 999, b.id]), /không có todo/);
  assert.deepEqual(store.stats(), { total: 3, done: 0, open: 3 });
  assert.throws(() => store.completeMany([a.id, b.id, 12345]), /không có todo/);
  assert.equal(store.list({ done: true }).length, 0);
});

test("id đã xoá cũng bị coi là không tồn tại", () => {
  const { store, a, b } = seed();
  store.remove(b.id);
  assert.throws(() => store.completeMany([a.id, b.id]), /không có todo/);
  assert.equal(store.list({ done: true }).length, 0);
});
