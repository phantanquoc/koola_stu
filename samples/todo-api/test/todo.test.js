import { test } from "node:test";
import assert from "node:assert/strict";
import { createStore } from "../src/todo.js";

test("thêm và liệt kê todo", () => {
  const store = createStore();
  store.add("mua sữa");
  store.add("  viết báo cáo  ");
  assert.deepEqual(
    store.list().map((t) => t.title),
    ["mua sữa", "viết báo cáo"],
  );
});

test("không cho title rỗng", () => {
  assert.throws(() => createStore().add("   "), /rỗng/);
});

test("đánh dấu hoàn thành", () => {
  const store = createStore();
  const { id } = store.add("chạy bộ");
  assert.equal(store.complete(id).done, true);
  assert.throws(() => store.complete(999), /không có todo/);
});
