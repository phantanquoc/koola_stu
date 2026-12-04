// Kho todo trong bộ nhớ.

export function createStore() {
  const items = new Map();
  let nextId = 1;

  return {
    add(title) {
      const clean = String(title ?? "").trim();
      if (!clean) throw new Error("title không được rỗng");
      const item = { id: nextId++, title: clean, done: false };
      items.set(item.id, item);
      return { ...item };
    },

    list() {
      return [...items.values()].map((item) => ({ ...item }));
    },

    complete(id) {
      const item = items.get(id);
      if (!item) throw new Error(`không có todo ${id}`);
      item.done = true;
      return { ...item };
    },
  };
}
