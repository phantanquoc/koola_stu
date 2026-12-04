// Cây tệp (chỉ đọc): repo của project, worktree của một việc, hoặc thư mục báo cáo.
// Danh sách thư mục đọc lười khi mở; trạng thái git (mới/sửa/xoá/gitignore) lấy từ tree_status.

import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import {
  api,
  type DirEntry,
  type DirListing,
  type FileChange,
  type FileRoot,
  type FileRootKind,
  type FileRootRef,
  type TreeStatus,
} from "./api";
import { FileIcon } from "./fileIcons";

const POLL_MS = 2000;

export interface RootRequest {
  /** Slug project phát ra yêu cầu; cây của project khác bỏ qua. */
  project: string;
  kind: FileRootKind;
  task: string | null;
  /** Tên việc (để báo khi việc đã đóng; không bao giờ hiện mã). */
  name?: string;
  /** Tăng mỗi lần yêu cầu để cùng một gốc vẫn kích hoạt lại. */
  n: number;
}

export const rootKey = (r: { kind: FileRootKind; task?: string | null }) => `${r.kind}:${r.task ?? ""}`;
export const toRootRef = (project: string, r: { kind: FileRootKind; task: string | null }): FileRootRef => ({
  project,
  kind: r.kind,
  task: r.task,
});

/** Cửa sổ đang hiện và có focus: chỉ khi đó mới đọc lại định kỳ. */
export function useWindowActive(): boolean {
  const get = () => document.visibilityState === "visible" && document.hasFocus();
  const [active, setActive] = useState(get);
  useEffect(() => {
    const update = () => setActive(get());
    window.addEventListener("focus", update);
    window.addEventListener("blur", update);
    document.addEventListener("visibilitychange", update);
    return () => {
      window.removeEventListener("focus", update);
      window.removeEventListener("blur", update);
      document.removeEventListener("visibilitychange", update);
    };
  }, []);
  return active;
}

/** `rel` là đường dẫn bị gitignore hoặc nằm dưới một đường dẫn bị gitignore. */
export function isIgnoredPath(ignored: Set<string>, rel: string): boolean {
  if (ignored.size === 0) return false;
  let cur = rel;
  while (cur) {
    if (ignored.has(cur)) return true;
    const i = cur.lastIndexOf("/");
    cur = i < 0 ? "" : cur.slice(0, i);
  }
  return false;
}

const parentOf = (rel: string) => (rel.includes("/") ? rel.slice(0, rel.lastIndexOf("/")) : "");
const sameJson = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

interface Listing {
  data: DirListing | null;
  error: string | null;
  loading: boolean;
}

interface RootData {
  /** Thư mục đang mở (chế độ đầy đủ); "" là gốc, mở sẵn. Giữ nguyên khi thư mục cha đóng. */
  expanded: Set<string>;
  /** Thư mục đã đóng trong chế độ "Chỉ hiện thay đổi" (mặc định mở hết). */
  collapsed: Set<string>;
  listings: Record<string, Listing>;
  status: TreeStatus | null;
  /** Mã hàng (TRow.id) đang giữ focus. */
  focus: string | null;
}

const emptyRoot = (): RootData => ({ expanded: new Set([""]), collapsed: new Set(), listings: {}, status: null, focus: null });
/** Dữ liệu rỗng dùng khi gốc chưa có trạng thái (không bao giờ bị sửa). */
const EMPTY_ROOT: RootData = emptyRoot();

type St = "added" | "modified" | "deleted" | "ignored";

interface Agg {
  added: number;
  removed: number;
  nulls: number;
  count: number;
  nAdded: number;
  nDeleted: number;
}

interface Kid {
  name: string;
  rel: string;
  kind: "dir" | "file";
  change?: FileChange;
}

interface Index {
  changeMap: Map<string, FileChange>;
  agg: Map<string, Agg>;
  kids: Map<string, Map<string, Kid>>;
  ignored: Set<string>;
  /** Repo/worktree lồng nhau: thư mục có thật trên đĩa, git báo như một mục. */
  nested: Set<string>;
}

/** Bỏ qua mục có đường dẫn rỗng, kết thúc bằng "/" hoặc có thành phần rỗng. */
const validChange = (c: FileChange) => c.path !== "" && !c.path.endsWith("/") && !c.path.split("/").some((p) => p === "");

function buildIndex(status: TreeStatus | null): Index {
  const idx: Index = { changeMap: new Map(), agg: new Map(), kids: new Map(), ignored: new Set(status?.ignored ?? []), nested: new Set() };
  if (!status) return idx;
  const addKid = (parent: string, kid: Kid) => {
    let m = idx.kids.get(parent);
    if (!m) idx.kids.set(parent, (m = new Map()));
    const old = m.get(kid.name);
    if (!old) m.set(kid.name, kid);
    else if (kid.change && !old.change) m.set(kid.name, { ...old, change: kid.change });
  };
  for (const c of status.changes) {
    if (!validChange(c)) continue;
    idx.changeMap.set(c.path, c);
    if (c.dir) idx.nested.add(c.path);
    const parts = c.path.split("/");
    let dir = "";
    const dirs = [""];
    for (let i = 0; i < parts.length - 1; i++) {
      const rel = dir ? `${dir}/${parts[i]}` : parts[i];
      addKid(dir, { name: parts[i], rel, kind: "dir" });
      dir = rel;
      dirs.push(rel);
    }
    addKid(dir, { name: parts[parts.length - 1], rel: c.path, kind: c.dir ? "dir" : "file", change: c });
    for (const d of dirs) {
      let a = idx.agg.get(d);
      if (!a) idx.agg.set(d, (a = { added: 0, removed: 0, nulls: 0, count: 0, nAdded: 0, nDeleted: 0 }));
      a.count++;
      if (!c.dir) {
        a.added += c.added ?? 0;
        a.removed += c.removed ?? 0;
        if (c.added === null && c.removed === null) a.nulls++;
      }
      if (c.status === "added") a.nAdded++;
      if (c.status === "deleted") a.nDeleted++;
    }
  }
  return idx;
}

interface TNode {
  type: "node";
  id: string;
  rel: string;
  name: string;
  kind: "dir" | "file" | "link";
  level: number;
  /** Không còn trên đĩa (tệp/thư mục đã xoá, chỉ dựng từ dữ liệu thay đổi). */
  ghost: boolean;
  open: boolean;
  /** Trạng thái mở/đóng nằm ở `expanded` (true) hay `collapsed` (false). */
  exp: boolean;
  parentRel: string | null;
  isRoot: boolean;
}

interface TNote {
  type: "note";
  id: string;
  key: string;
  level: number;
  tone: "muted" | "error";
  text: string;
  /** Thư mục cần đọc lại khi bấm "Thử lại". */
  retry?: string;
  /** Thư mục chứa ghi chú này (để ArrowLeft về hàng cha). */
  parentRel: string;
}

type TRow = TNode | TNote;

/** So sánh theo điểm mã (code point), không theo locale; khớp thứ tự của backend. */
function cmpCodePoints(a: string, b: string): number {
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    const x = a.codePointAt(i)!;
    const y = b.codePointAt(j)!;
    if (x !== y) return x < y ? -1 : 1;
    i += x > 0xffff ? 2 : 1;
    j += y > 0xffff ? 2 : 1;
  }
  return i < a.length ? 1 : j < b.length ? -1 : 0;
}

/** Cùng thứ tự với backend: thư mục trước (kể cả bóng và repo lồng), rồi tệp/liên kết; theo tên chữ thường, hoà thì theo tên gốc. */
const cmpKid = (a: { name: string; kind: string }, b: { name: string; kind: string }) => {
  const da = a.kind === "dir" ? 0 : 1;
  const dbb = b.kind === "dir" ? 0 : 1;
  if (da !== dbb) return da - dbb;
  const c = cmpCodePoints(a.name.toLowerCase(), b.name.toLowerCase());
  return c !== 0 ? c : cmpCodePoints(a.name, b.name);
};

const STATUS_WORD: Record<St, string> = { added: "mới", modified: "đã sửa", deleted: "đã xoá", ignored: "bị gitignore" };

interface View {
  st: St | null;
  added: number;
  removed: number;
  nulls: number;
}

export interface ActiveFile {
  rootKey: string;
  rel: string;
}

export function FileTree({
  project,
  visible,
  workspacesVersion,
  taskNames,
  request,
  activeFile,
  onOpenFile,
}: {
  /** Mã project. */
  project: string;
  /** Tab "Tệp" đang hiện. */
  visible: boolean;
  /** Đổi khi danh sách việc đổi, để đọc lại danh sách gốc. */
  workspacesVersion: unknown;
  /** Tên các việc theo mã, để báo việc đã đóng bằng tên. */
  taskNames: Record<string, string>;
  /** Yêu cầu chuyển sang một gốc cụ thể (từ nút "Xem cây tệp"). */
  request: RootRequest | null;
  activeFile: ActiveFile | null;
  onOpenFile: (root: FileRoot, rel: string) => void;
}) {
  const winActive = useWindowActive();
  const [roots, setRoots] = useState<FileRoot[] | null>(null);
  const [rootsError, setRootsError] = useState<string | null>(null);
  const [selKey, setSelKey] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [changesOnly, setChangesOnly] = useState(false);
  const [data, setData] = useState<Record<string, RootData>>({});

  const rootsRef = useRef<FileRoot[]>([]);
  const selRef = useRef("");
  selRef.current = selKey;
  const dataRef = useRef(data);
  dataRef.current = data;
  const changesOnlyRef = useRef(changesOnly);
  changesOnlyRef.current = changesOnly;
  const taskNamesRef = useRef(taskNames);
  taskNamesRef.current = taskNames;
  /** Tên đã biết của các việc (theo rootKey), để báo đúng tên cả khi việc đã biến mất. */
  const namesRef = useRef(new Map<string, string>());
  // Một lượt làm mới tại một thời điểm; yêu cầu thêm trong lúc đang chạy gộp thành đúng một lượt nữa.
  const inflight = useRef(false);
  const pending = useRef(false);
  const seq = useRef(0);
  const treeRef = useRef<HTMLDivElement>(null);
  const fns = useRef<{ tick: (force: boolean) => Promise<void>; fetchRoots: (sel?: string) => Promise<unknown> }>(null as never);

  const root = roots?.find((r) => rootKey(r) === selKey) ?? null;
  const co = changesOnly && !!root?.has_base;
  const rd = data[selKey] ?? null;

  function update(key: string, fn: (rd: RootData) => RootData) {
    setData((prev) => {
      const cur = prev[key] ?? emptyRoot();
      const next = fn(cur);
      return next === cur && prev[key] ? prev : { ...prev, [key]: next };
    });
  }

  async function fetchRoots(sel?: string) {
    const list = await api.fileRoots(project);
    setRootsError(null);
    const want = sel ?? selRef.current;
    const prevList = rootsRef.current;
    rootsRef.current = list;
    for (const r of list) {
      if (r.kind === "task" && r.task) namesRef.current.set(rootKey(r), taskNamesRef.current[r.task] ?? r.name);
    }
    setRoots((prev) => (sameJson(prev, list) ? prev : list));
    let key = list.some((r) => rootKey(r) === want) ? want : "";
    if (!key) {
      const def = list.find((r) => r.kind === "repo") ?? list.find((r) => r.kind === "report") ?? list[0] ?? null;
      key = def ? rootKey(def) : "";
      if (want.startsWith("task:") && def) {
        const id = want.slice(5);
        const name = taskNamesRef.current[id] ?? namesRef.current.get(want) ?? prevList.find((r) => rootKey(r) === want)?.name;
        setNote(`${name ? `Việc '${name}'` : "Việc này"} đã đóng (merge hoặc huỷ); đang xem ${def.label}.`);
      }
    }
    if (key !== selRef.current) {
      selRef.current = key;
      setSelKey(key);
    }
    return { list, key };
  }

  async function loadDir(r: FileRoot, rel: string) {
    const key = rootKey(r);
    update(key, (cur) => {
      const old = cur.listings[rel];
      return { ...cur, listings: { ...cur.listings, [rel]: { data: old?.data ?? null, error: null, loading: true } } };
    });
    let l: Listing;
    try {
      l = { data: await api.listDir(toRootRef(project, r), rel), error: null, loading: false };
    } catch (e) {
      l = { data: null, error: String(e), loading: false };
    }
    update(key, (cur) => {
      const old = cur.listings[rel];
      if (old && !old.loading && old.error === l.error && sameJson(old.data, l.data)) return cur;
      return { ...cur, listings: { ...cur.listings, [rel]: l } };
    });
  }

  async function refreshRoot(r: FileRoot, my: number) {
    // Thư mục báo cáo chưa tạo: không đọc gì (ghi chú hiện ở cây); khi nó xuất hiện, lượt đọc sau sẽ nạp bình thường.
    if (r.kind === "report" && !r.exists) return;
    const key = rootKey(r);
    const ref = toRootRef(project, r);
    const rd0 = dataRef.current[key] ?? EMPTY_ROOT;
    const onlyChanges = changesOnlyRef.current && r.has_base;
    const statusP: Promise<TreeStatus | null> = r.has_base
      ? api.treeStatus(ref).catch((e): TreeStatus => ({ base: null, changes: [], ignored: [], git_error: String(e) }))
      : Promise.resolve(null);
    const results: Record<string, Listing> = {};
    // Chỉ đọc thư mục đang thấy được: đi từ điểm xuất phát, chỉ xuống thư mục con đã mở có trong danh sách của cha.
    const poll = async (start: string) => {
      const queue = [start];
      while (queue.length > 0) {
        const rel = queue.shift()!;
        try {
          const l = await api.listDir(ref, rel);
          results[rel] = { data: l, error: null, loading: false };
          for (const e of l.entries) if (e.kind === "dir" && rd0.expanded.has(e.rel)) queue.push(e.rel);
        } catch (e) {
          results[rel] = { data: null, error: String(e), loading: false };
        }
      }
    };
    let status: TreeStatus | null;
    if (!onlyChanges) {
      if (rd0.expanded.has("")) await poll("");
      status = await statusP;
    } else {
      status = await statusP;
      // Chế độ chỉ-thay-đổi: chỉ các repo lồng nhau đã mở (và đang thấy) có danh sách thật.
      for (const c of status?.changes ?? []) {
        if (!c.dir || !validChange(c) || !rd0.expanded.has(c.path)) continue;
        let visibleChain = !rd0.collapsed.has("");
        for (let p = parentOf(c.path); visibleChain && p !== ""; p = parentOf(p)) if (rd0.collapsed.has(p)) visibleChain = false;
        if (visibleChain) await poll(c.path);
      }
    }
    // Bỏ kết quả của lượt cũ hoặc của gốc không còn được chọn.
    if (my !== seq.current || selRef.current !== key) return;
    update(key, (cur) => {
      let changed = false;
      const listings = { ...cur.listings };
      for (const [rel, l] of Object.entries(results)) {
        const old = listings[rel];
        if (old && !old.loading && old.error === l.error && sameJson(old.data, l.data)) continue;
        listings[rel] = l;
        changed = true;
      }
      let st = cur.status;
      if (status && !sameJson(status, st)) {
        st = status;
        changed = true;
      }
      return changed ? { ...cur, listings, status: st } : cur;
    });
  }

  async function once() {
    const my = ++seq.current;
    try {
      const res = await fetchRoots();
      if (my !== seq.current) return;
      const r = res.list.find((x) => rootKey(x) === res.key);
      if (r) await refreshRoot(r, my);
    } catch (e) {
      setRootsError(String(e));
    }
  }

  async function tick(force: boolean) {
    if (inflight.current) {
      if (force) pending.current = true;
      return;
    }
    inflight.current = true;
    try {
      do {
        pending.current = false;
        await once();
      } while (pending.current);
    } finally {
      inflight.current = false;
    }
  }
  fns.current = { tick, fetchRoots };

  // Đọc định kỳ chỉ khi tab hiện và cửa sổ đang hiện + có focus; vào lại cửa sổ hoặc đổi gốc thì đọc ngay.
  useEffect(() => {
    if (!visible || !winActive) return;
    fns.current.tick(true);
    const id = setInterval(() => fns.current.tick(false), POLL_MS);
    return () => clearInterval(id);
  }, [visible, winActive, selKey]);

  // Tab hiện nhưng cửa sổ chưa có focus: vẫn đọc lần đầu để không treo ở "Đang đọc…".
  useEffect(() => {
    if (visible && !winActive && !dataRef.current[selRef.current]?.listings[""]) fns.current.tick(true);
  }, [visible, winActive, selKey]);

  useEffect(() => {
    if (visible) fns.current.fetchRoots().catch(() => {});
  }, [workspacesVersion]);

  useEffect(() => {
    // Yêu cầu của project khác (ví dụ còn sót sau khi đổi project) thì bỏ qua.
    if (!request || request.project !== project) return;
    const key = rootKey(request);
    if (request.name) namesRef.current.set(key, request.name);
    selRef.current = key;
    setSelKey(key);
    setNote(null);
    fns.current.fetchRoots(key).catch((e) => setRootsError(String(e)));
  }, [request]);

  const index = useMemo(() => buildIndex(rd?.status ?? null), [rd?.status]);
  const gitError = root?.has_base ? rd?.status?.git_error ?? null : null;
  const statusOn = !!root?.has_base && !!rd?.status && !gitError;

  function viewOf(rel: string, kind: "dir" | "file" | "link", isRoot: boolean): View {
    const none: View = { st: null, added: 0, removed: 0, nulls: 0 };
    if (!statusOn) return none;
    if (kind === "dir" || isRoot) {
      const own = isRoot ? undefined : index.changeMap.get(rel);
      // Repo lồng nhau: một thư mục "mới", không đếm dòng.
      if (own?.dir) return { ...none, st: own.status };
      const a = index.agg.get(rel);
      if (a && a.count > 0) {
        const st: St | null = isRoot ? null : a.nAdded === a.count ? "added" : a.nDeleted === a.count ? "deleted" : "modified";
        return { st, added: a.added, removed: a.removed, nulls: a.nulls };
      }
    } else {
      const c = index.changeMap.get(rel);
      if (c) return { st: c.status, added: c.added ?? 0, removed: c.removed ?? 0, nulls: c.added === null && c.removed === null ? 1 : 0 };
    }
    if (!isRoot && isIgnoredPath(index.ignored, rel)) return { ...none, st: "ignored" };
    return none;
  }

  const rows = useMemo<TRow[]>(() => {
    if (!root) return [];
    const rdv = rd ?? EMPTY_ROOT;
    const out: TRow[] = [];
    const reportMissing = root.kind === "report" && !root.exists;
    const isNested = (rel: string) => statusOn && index.nested.has(rel);

    const addNote = (n: Omit<TNote, "type" | "id">) => {
      out.push({ type: "note", id: `t:${n.key}`, ...n });
    };

    const kidNodes = (rel: string, onlyDeleted: boolean, skip: Set<string>) => {
      const res: { name: string; kind: "dir" | "file"; rel: string; ghost: boolean }[] = [];
      for (const k of index.kids.get(rel)?.values() ?? []) {
        if (skip.has(k.name)) continue;
        if (onlyDeleted) {
          if (k.kind === "file" && k.change?.status !== "deleted") continue;
          if (k.kind === "dir" && !((index.agg.get(k.rel)?.nDeleted ?? 0) > 0)) continue;
        }
        res.push({ name: k.name, kind: k.kind, rel: k.rel, ghost: k.kind === "file" ? k.change?.status === "deleted" : !k.change?.dir });
      }
      return res;
    };

    const pushNode = (n: Omit<TNode, "type" | "id" | "open" | "exp">, exp: boolean) => {
      const open = n.kind === "dir" ? (exp ? rdv.expanded.has(n.rel) : !rdv.collapsed.has(n.rel)) : false;
      out.push({ type: "node", id: `n:${n.rel}`, ...n, exp, open });
      return open;
    };

    // full: true = đọc danh sách thật của thư mục; false = chế độ "Chỉ hiện thay đổi", dựng từ dữ liệu thay đổi.
    const addChildren = (rel: string, level: number, ghost: boolean, full: boolean) => {
      if (!full) {
        if (rel === "" && gitError) {
          addNote({ key: "giterr", level, tone: "error", text: `Không đọc được trạng thái git: ${gitError}`, parentRel: rel });
          return;
        }
        const kids = kidNodes(rel, false, new Set()).sort(cmpKid);
        if (kids.length === 0 && rel === "") {
          if (!rdv.status) addNote({ key: "load-status", level, tone: "muted", text: "Đang đọc…", parentRel: rel });
          else addNote({ key: "empty", level, tone: "muted", text: "Không có thay đổi", parentRel: rel });
        }
        for (const k of kids) {
          const nested = k.kind === "dir" && isNested(k.rel);
          // Thư mục thường không có bóng ở chế độ này; repo lồng nhau có thật trên đĩa và mở như thư mục thường.
          const g = k.kind === "file" ? k.ghost : false;
          if (pushNode({ rel: k.rel, name: k.name, kind: k.kind, level, ghost: g, parentRel: rel, isRoot: false }, nested)) {
            addChildren(k.rel, level + 1, false, nested);
          }
        }
        return;
      }
      const l = rdv.listings[rel];
      if (ghost) {
        const kids = kidNodes(rel, true, new Set()).sort(cmpKid);
        for (const k of kids) {
          if (pushNode({ rel: k.rel, name: k.name, kind: k.kind, level, ghost: true, parentRel: rel, isRoot: false }, true)) addChildren(k.rel, level + 1, true, true);
        }
        if (kids.length === 0) addNote({ key: `empty:${rel}`, level, tone: "muted", text: "(trống)", parentRel: rel });
        return;
      }
      if (!l || (l.loading && !l.data)) {
        addNote({ key: `load:${rel}`, level, tone: "muted", text: "Đang đọc…", parentRel: rel });
        return;
      }
      if (!l.data) {
        addNote({ key: `err:${rel}`, level, tone: "error", text: l.error ?? "Không đọc được thư mục.", retry: rel, parentRel: rel });
        return;
      }
      const real: DirEntry[] = l.data.entries;
      const names = new Set(real.map((e) => e.name));
      const items: { name: string; kind: "dir" | "file" | "link"; rel: string; ghost: boolean }[] = real.map((e) => ({
        name: e.name,
        kind: e.kind,
        rel: e.rel,
        ghost: false,
      }));
      const ghosts = statusOn ? kidNodes(rel, true, names) : [];
      const all = ghosts.length ? [...items, ...ghosts].sort(cmpKid) : items;
      for (const k of all) {
        if (pushNode({ rel: k.rel, name: k.name, kind: k.kind, level, ghost: k.ghost, parentRel: rel, isRoot: false }, true)) addChildren(k.rel, level + 1, k.ghost, true);
      }
      if (all.length === 0) addNote({ key: `empty:${rel}`, level, tone: "muted", text: "(trống)", parentRel: rel });
      if (l.data.truncated) {
        addNote({ key: `more:${rel}`, level, tone: "muted", text: `còn ${Math.max(0, l.data.total - l.data.entries.length)} mục`, parentRel: rel });
      }
    };

    const rootOpen = pushNode({ rel: "", name: root.name, kind: "dir", level: 1, ghost: false, parentRel: null, isRoot: true }, !co);
    if (reportMissing) {
      if (rootOpen) addNote({ key: "missing", level: 2, tone: "muted", text: "Thư mục báo cáo sẽ được tạo khi team báo cáo chạy lần đầu.", parentRel: "" });
    } else if (rootOpen) {
      addChildren("", 2, false, !co);
    }
    return out;
  }, [root, rd, co, index, statusOn, gitError]);

  // aria-setsize / aria-posinset theo từng nhóm anh em (cùng hàng cha).
  const posMap = useMemo(() => {
    const groupOf = (r: TRow) => (r.type === "node" ? (r.parentRel === null ? "\u0000" : r.parentRel) : r.parentRel);
    const total = new Map<string, number>();
    for (const r of rows) total.set(groupOf(r), (total.get(groupOf(r)) ?? 0) + 1);
    const seen = new Map<string, number>();
    const res = new Map<string, { size: number; pos: number }>();
    for (const r of rows) {
      const g = groupOf(r);
      const pos = (seen.get(g) ?? 0) + 1;
      seen.set(g, pos);
      res.set(r.id, { size: total.get(g) ?? 1, pos });
    }
    return res;
  }, [rows]);

  const focusId = rd?.focus != null && rows.some((n) => n.id === rd.focus) ? rd.focus : rows[0]?.id ?? null;

  function focusRow(id: string) {
    update(selKey, (cur) => (cur.focus === id ? cur : { ...cur, focus: id }));
    const el = Array.from(treeRef.current?.querySelectorAll<HTMLElement>('[role="treeitem"]') ?? []).find((x) => x.dataset.nav === id);
    el?.focus();
  }

  function setOpen(node: TNode, open: boolean) {
    if (!root) return;
    if (!node.exp) {
      update(selKey, (cur) => {
        const collapsed = new Set(cur.collapsed);
        if (open) collapsed.delete(node.rel);
        else collapsed.add(node.rel);
        return { ...cur, collapsed };
      });
      return;
    }
    update(selKey, (cur) => {
      const expanded = new Set(cur.expanded);
      if (open) expanded.add(node.rel);
      else expanded.delete(node.rel);
      return { ...cur, expanded };
    });
    if (open && !node.ghost && !(root.kind === "report" && !root.exists)) loadDir(root, node.rel);
  }

  function activate(node: TNode) {
    if (node.kind === "dir") setOpen(node, !node.open);
    else if (node.kind === "file" && root) onOpenFile(root, node.rel);
  }

  function retryNote(n: TNote) {
    if (!root || n.retry === undefined) return;
    if (n.retry === "") retryRoot();
    else loadDir(root, n.retry);
  }

  function onKeyDown(e: KeyboardEvent<HTMLDivElement>) {
    const el = (e.target as HTMLElement).closest<HTMLElement>('[role="treeitem"]');
    if (!el || e.altKey || e.ctrlKey || e.metaKey) return;
    const i = rows.findIndex((n) => n.id === el.dataset.nav);
    const row = rows[i];
    if (!row) return;
    const go = (j: number) => {
      if (rows[j]) focusRow(rows[j].id);
    };
    const parentId = row.parentRel === null ? null : `n:${row.parentRel}`;
    switch (e.key) {
      case "ArrowDown": e.preventDefault(); go(i + 1); break;
      case "ArrowUp": e.preventDefault(); go(i - 1); break;
      case "Home": e.preventDefault(); go(0); break;
      case "End": e.preventDefault(); go(rows.length - 1); break;
      case "ArrowRight":
        e.preventDefault();
        if (row.type === "node" && row.kind === "dir") {
          if (!row.open) setOpen(row, true);
          else if (rows[i + 1]?.level === row.level + 1) go(i + 1);
        }
        break;
      case "ArrowLeft":
        e.preventDefault();
        if (row.type === "node" && row.kind === "dir" && row.open) setOpen(row, false);
        else if (parentId) focusRow(parentId);
        break;
      case "Enter":
      case " ":
        e.preventDefault();
        if (row.type === "node") activate(row);
        else retryNote(row);
        break;
    }
  }

  function describeNode(n: TNode, v: View): { label: string; title: string; counts: string } {
    const word = v.st ? STATUS_WORD[v.st] : "";
    const bits = [v.added > 0 ? `+${v.added}` : "", v.removed > 0 ? `−${v.removed}` : ""].filter(Boolean).join(" ");
    const kindWord = n.kind === "dir" ? "thư mục" : n.kind === "link" ? "liên kết" : "tệp";
    const label = [n.name, kindWord, word, bits, v.nulls > 0 ? "có tệp không đếm được dòng" : ""].filter(Boolean).join(", ");
    const path = n.rel || n.name;
    const title = n.kind === "link" ? `${path} · Liên kết (không mở)` : word ? `${path} · ${word}` : path;
    return { label, title, counts: bits };
  }

  const retryRoot = () => {
    setNote(null);
    fns.current.tick(true);
  };

  return (
    <div className="ftree-wrap">
      <div className="ftree-bar">
        <label className="ftree-root">
          <span>Gốc</span>
          <select
            value={selKey}
            onChange={(e) => {
              setNote(null);
              selRef.current = e.target.value;
              setSelKey(e.target.value);
            }}
            disabled={!roots || roots.length === 0}
          >
            {(roots ?? []).map((r) => (
              <option key={rootKey(r)} value={rootKey(r)}>{r.label}</option>
            ))}
          </select>
        </label>
        <button className="ftree-refresh" aria-label="Làm mới" title="Làm mới" onClick={() => fns.current.tick(true)}>⟳</button>
      </div>
      <label className="check ftree-only" title={root && !root.has_base ? "Gốc này không có nhánh gốc để so sánh" : undefined}>
        <input type="checkbox" checked={co} disabled={!root?.has_base} onChange={(e) => setChangesOnly(e.target.checked)} />
        Chỉ hiện thay đổi
      </label>
      {note && <p className="muted ftree-note">{note}</p>}
      {gitError && !co && <p className="muted ftree-note">Không đọc được trạng thái git: {gitError}</p>}
      {rootsError && (
        <p className="error">
          {rootsError} <button className="link" onClick={retryRoot}>Thử lại</button>
        </p>
      )}
      {!roots && !rootsError && <p className="muted">Đang đọc…</p>}
      {roots && roots.length === 0 && <p className="muted">Project này chưa có thư mục nào để xem.</p>}
      {root && (
        <div ref={treeRef} className="ftree" role="tree" aria-label={`Cây tệp: ${root.label}`} onKeyDown={onKeyDown}>
          {rows.map((row) => {
            const p = posMap.get(row.id);
            if (row.type === "note") {
              const isErr = row.retry !== undefined;
              return (
                <div
                  key={row.id}
                  role="treeitem"
                  aria-level={row.level}
                  aria-setsize={p?.size}
                  aria-posinset={p?.pos}
                  aria-disabled={isErr ? undefined : true}
                  aria-label={isErr ? `${row.text}. Nhấn Enter để thử lại` : undefined}
                  data-nav={row.id}
                  tabIndex={row.id === focusId ? 0 : -1}
                  className={`tnote ${row.tone}`}
                  style={{ paddingLeft: 8 + (row.level - 1) * 14 + 36 }}
                  onClick={() => focusRow(row.id)}
                >
                  {row.text}
                  {isErr && (
                    <>
                      {" "}
                      <button className="link" tabIndex={-1} onClick={(e) => { e.stopPropagation(); retryNote(row); }}>Thử lại</button>
                    </>
                  )}
                </div>
              );
            }
            const v = viewOf(row.rel, row.kind, row.isRoot);
            const d = describeNode(row, v);
            const selected = row.kind === "file" && activeFile?.rootKey === selKey && activeFile.rel === row.rel;
            const cls = ["trow", v.st ? `st-${v.st}` : "", selected ? "sel" : "", row.ghost ? "ghost" : ""].filter(Boolean).join(" ");
            return (
              <div
                key={row.id}
                role="treeitem"
                aria-level={row.level}
                aria-setsize={p?.size}
                aria-posinset={p?.pos}
                aria-expanded={row.kind === "dir" ? row.open : undefined}
                aria-selected={selected}
                aria-label={d.label}
                data-nav={row.id}
                tabIndex={row.id === focusId ? 0 : -1}
                className={cls}
                style={{ paddingLeft: 8 + (row.level - 1) * 14 }}
                title={d.title}
                onClick={() => {
                  focusRow(row.id);
                  activate(row);
                }}
              >
                <span className="chev" aria-hidden="true">{row.kind === "dir" ? (row.open ? "▾" : "▸") : ""}</span>
                <FileIcon name={row.name} kind={row.kind} open={row.open} />
                <span className="tname">{row.name}</span>
                {row.isRoot && root.parent !== "" && <span className="tparent">{root.parent}</span>}
                <span className="tcounts" aria-hidden="true">
                  {v.added > 0 && <span className="cadd">+{v.added}</span>}
                  {v.removed > 0 && <span className="cdel">-{v.removed}</span>}
                  {v.nulls > 0 && <span className="cdot" title="Tệp nhị phân hoặc quá lớn, không đếm dòng">•</span>}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
