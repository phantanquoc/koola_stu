// Quản lý MCP server ngoài cho agent: dùng chung (Cài đặt > MCP) hoặc theo project (Sửa project > MCP).
// Giá trị bí mật (header/env) chỉ đi MỘT chiều lên backend; danh sách và form chỉ biết TÊN khoá.
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  api,
  type ImportCandidate,
  type ImportGroup,
  type ImportResult,
  type McpScope,
  type McpSecretField,
  type McpServerDef,
  type McpServerInput,
  type McpServerItem,
  type McpServerState,
  type McpSource,
  type McpType,
} from "./api";
import { askConfirm } from "./confirm";
import { UNSAVED_MSG, UNSAVED_OPTS } from "./defs";

const SOURCE_LABEL: Record<McpSource, string> = {
  "claude-user": "Claude Code CLI",
  "claude-local": "Claude Code CLI",
  "mcp-json": ".mcp.json",
  manual: "tự thêm",
};

const OUTCOME_LABEL: Record<ImportResult["outcome"], string> = {
  imported: "đã nhập",
  updated: "đã cập nhật",
  skipped: "bỏ qua",
  missing: "không còn trong nguồn",
};

const errText = (e: unknown) => String(e);

/** Kết quả kiểm kết nối thành một câu. `alert` = lỗi cần đọc ngay. */
export function probeText(st: McpServerState): string {
  switch (st.status) {
    case "connected": return typeof st.tools === "number" ? `Đã kết nối · ${st.tools} tool` : "Đã kết nối";
    case "needs-auth": return "Cần đăng nhập: mở `claude` → `/mcp` → Authenticate, rồi bấm Kiểm lại";
    case "failed": return `Không kết nối được: ${st.error ?? "không rõ lỗi"}`;
    case "pending": return "Quá 30 giây chưa kết nối";
    case "skipped": return `Bỏ qua: ${st.error ?? "không rõ lý do"}`;
    case "disabled": return "Server đang tắt";
  }
}

const PROBING_TEXT = "Đang kết nối… (server chạy bằng lệnh có thể mất tới 30 giây)";

/** Input mcp_probe/mcp_save cho server đã lưu: mọi giá trị bí mật giữ nguyên ("keep"). */
function inputFromDef(def: McpServerDef): McpServerInput {
  const keep = (k: string): McpSecretField => ({ key: k, edit: "keep" });
  return {
    name: def.name,
    original_name: def.name,
    type: def.type,
    url: def.url ?? null,
    command: def.command ?? null,
    args: def.args ?? [],
    headers: (def.headers ?? []).map(keep),
    env: (def.env ?? []).map(keep),
    read_only: !!def.read_only,
    always_load: !!def.always_load,
  };
}

/** Tiêu đề panel: nhận focus khi panel mở. */
function PanelHeading({ children, focus = true }: { children: ReactNode; focus?: boolean }) {
  const ref = useRef<HTMLHeadingElement>(null);
  useEffect(() => { if (focus) ref.current?.focus(); }, [focus]);
  return <h3 ref={ref} tabIndex={-1} className="mcp-h">{children}</h3>;
}

function ResultList({ results, sourceOf }: { results: ImportResult[]; sourceOf?: (name: string) => string | null }) {
  return (
    <ul className="mcp-results">
      {results.map((r) => (
        <li key={r.name}>
          <code>{r.name}</code>: {r.outcome === "missing" ? `không còn trong ${sourceOf?.(r.name) ?? "nguồn nhập"}` : OUTCOME_LABEL[r.outcome]}
          {r.reason && r.outcome !== "missing" ? ` (${r.reason})` : ""}
        </li>
      ))}
    </ul>
  );
}

type View =
  | { k: "list" }
  | { k: "import"; kind: "cli" | "mcp-json" }
  | { k: "paste" }
  | { k: "edit"; item: McpServerItem | null };

interface Props {
  scope: McpScope;
  /** Project có repo (cho nút "Lấy từ .mcp.json"). */
  hasRepo?: boolean;
  /** Báo form đang có thay đổi chưa lưu. */
  onDirty?: (dirty: boolean) => void;
  /** Đặt focus vào tiêu đề danh sách khi mở mục. */
  focusOnMount?: boolean;
  /** Gọi sau khi lưu/xoá/nhập thành công. */
  onChanged?: () => void;
}

export function McpServers({ scope, hasRepo, onDirty, focusOnMount, onChanged }: Props) {
  const isProject = scope.kind === "project";
  const slug = scope.kind === "project" ? scope.slug : null;
  const [items, setItems] = useState<McpServerItem[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [view, setView] = useState<View>({ k: "list" });
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionWarnings, setActionWarnings] = useState<string[]>([]);
  const [reimport, setReimport] = useState<ImportResult[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [rowProbe, setRowProbe] = useState<Record<string, { busy: boolean; text: string; alert: boolean }>>({});
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<string | null>(null);
  const listHeading = useRef<HTMLHeadingElement>(null);

  const load = useCallback(async () => {
    setLoadError(null);
    try {
      setItems(await api.mcpList(scope));
    } catch (e) {
      setLoadError(errText(e));
    }
    // scope là đối tượng mới mỗi render: khoá theo nội dung.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope.kind, slug]);

  useEffect(() => { void load(); }, [load]);
  useEffect(() => { if (focusOnMount) listHeading.current?.focus(); }, [focusOnMount]);
  const dirtyRef = useRef(onDirty);
  dirtyRef.current = onDirty;
  useEffect(() => () => dirtyRef.current?.(false), []);

  // Quay về danh sách: trả focus cho nút đã mở panel (hoặc tiêu đề nếu nút không còn).
  useEffect(() => {
    if (view.k !== "list" || !trigger.current) return;
    const id = trigger.current;
    trigger.current = null;
    const el = Array.from(root.current?.querySelectorAll<HTMLElement>("[data-mcp-btn]") ?? []).find((x) => x.dataset.mcpBtn === id);
    (el ?? listHeading.current)?.focus();
  }, [view]);

  function open(v: View, from: string) {
    trigger.current = from;
    setActionError(null);
    setActionWarnings([]);
    setReimport(null);
    setView(v);
  }

  const back = useCallback(() => {
    onDirty?.(false);
    setView({ k: "list" });
  }, [onDirty]);

  const changed = useCallback(async () => {
    await load();
    onChanged?.();
  }, [load, onChanged]);

  async function remove(item: McpServerItem) {
    const name = item.def.name;
    if (!(await askConfirm(`Xoá server '${name}'? Bí mật đã lưu của nó cũng bị xoá.`, { okLabel: "Xoá server", cancelLabel: "Thôi" }))) return;
    setActionError(null);
    setActionWarnings([]);
    try {
      const warnings = await api.mcpDelete(scope, name);
      setActionWarnings(warnings);
      await changed();
      listHeading.current?.focus();
    } catch (e) {
      setActionError(errText(e));
    }
  }

  async function probeRow(item: McpServerItem) {
    const name = item.def.name;
    const key = `${item.tier}:${name}`;
    setRowProbe((p) => ({ ...p, [key]: { busy: true, text: PROBING_TEXT, alert: false } }));
    try {
      // Bí mật của server dùng chung nằm ở tầng chung: probe phải dùng scope chung.
      const st = await api.mcpProbe(item.tier === "shared" ? { kind: "shared" } : scope, inputFromDef(item.def));
      setRowProbe((p) => ({ ...p, [key]: { busy: false, text: probeText(st), alert: false } }));
    } catch (e) {
      setRowProbe((p) => ({ ...p, [key]: { busy: false, text: errText(e), alert: true } }));
    }
  }

  async function toggle(item: McpServerItem, on: boolean) {
    if (!slug || !items) return;
    const name = item.def.name;
    const off = items.filter((i) => i.tier === "shared" && !i.enabled && i.def.name !== name).map((i) => i.def.name);
    if (!on) off.push(name);
    setActionError(null);
    try {
      await api.mcpSetOff(slug, off);
      await changed();
    } catch (e) {
      setActionError(errText(e));
    }
  }

  async function doReimport() {
    setBusy(true);
    setActionError(null);
    setReimport(null);
    try {
      setReimport(await api.mcpReimport(scope));
      await changed();
    } catch (e) {
      setActionError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  const sourceOf = (name: string) => {
    const it = items?.find((i) => i.def.name === name && i.tier === (isProject ? "project" : "shared"));
    return it ? SOURCE_LABEL[it.def.source] : null;
  };

  if (view.k === "import") {
    return (
      <div ref={root} className="mcp">
        <ImportPanel scope={scope} kind={view.kind} onChanged={changed} onBack={back} />
      </div>
    );
  }
  if (view.k === "paste") {
    return (
      <div ref={root} className="mcp">
        <PastePanel scope={scope} onChanged={changed} onBack={back} />
      </div>
    );
  }
  if (view.k === "edit") {
    return (
      <div ref={root} className="mcp">
        <EditorPanel scope={scope} item={view.item} onChanged={changed} onBack={back} onDirty={onDirty} />
      </div>
    );
  }

  const buttons = (
    <div className="row mcp-add">
      <button type="button" data-mcp-btn="add-cli" onClick={() => open({ k: "import", kind: "cli" }, "add-cli")}>Nhập từ Claude Code CLI</button>
      {isProject && hasRepo && (
        <button type="button" data-mcp-btn="add-json" onClick={() => open({ k: "import", kind: "mcp-json" }, "add-json")}>Lấy từ .mcp.json</button>
      )}
      <button type="button" data-mcp-btn="add-paste" onClick={() => open({ k: "paste" }, "add-paste")}>Dán lệnh hoặc JSON</button>
      <button type="button" data-mcp-btn="add-manual" onClick={() => open({ k: "edit", item: null }, "add-manual")}>Thêm thủ công</button>
      <button type="button" onClick={doReimport} disabled={busy || !items || items.length === 0}>{busy ? "Đang nhập lại…" : "Nhập lại"}</button>
    </div>
  );

  return (
    <div ref={root} className="mcp">
      <h3 ref={listHeading} tabIndex={-1} className="mcp-h">
        {isProject ? "Server MCP của project" : "Server MCP dùng chung"}
      </h3>
      <p className="muted">
        {isProject
          ? "Mọi vai trong project nhận các server bên dưới (dùng chung đang bật + của project). Server có ghi chỉ được cấp cho vai có Write/Edit."
          : "Dùng chung cho mọi project. Server có ghi (không tick \"chỉ đọc\") chỉ được cấp cho vai có Write/Edit."}
      </p>
      {items === null && !loadError && <p className="muted" role="status">Đang đọc…</p>}
      {loadError && (
        <div>
          <p className="error" role="alert">{loadError}</p>
          <button type="button" onClick={load}>Thử lại</button>
        </div>
      )}
      {actionError && <p className="error" role="alert">{actionError}</p>}
      {actionWarnings.length > 0 && (
        <ul className="warn mcp-warnings" role="alert">
          {actionWarnings.map((w) => <li key={w}>{w}</li>)}
        </ul>
      )}
      {reimport && (
        <div role="status">
          <p className="muted">Kết quả nhập lại:</p>
          {reimport.length === 0 ? <p className="muted">Không có server nào để nhập lại.</p> : <ResultList results={reimport} sourceOf={sourceOf} />}
        </div>
      )}
      {items !== null && items.length === 0 && (
        <div>
          <p className="muted">Chưa có server MCP nào.</p>
          {buttons}
        </div>
      )}
      {items !== null && items.length > 0 && (
        <>
          {buttons}
          <ul className="mcp-list">
            {items.map((item) => {
              const d = item.def;
              const key = `${item.tier}:${d.name}`;
              const p = rowProbe[key];
              const own = item.tier === (isProject ? "project" : "shared");
              const where = d.type === "stdio" ? [d.command, ...(d.args ?? [])].join(" ") : d.url;
              return (
                <li key={key} className={`mcp-row${item.enabled ? "" : " off"}`}>
                  <div className="mcp-head">
                    <strong>{d.name}</strong>
                    <span className="badge">{d.type}</span>
                    {isProject && <span className="badge">{item.tier === "shared" ? "dùng chung" : "của project"}</span>}
                    <span className="badge">{d.read_only ? "chỉ đọc" : "có ghi"}</span>
                    {d.always_load && <span className="badge">nạp sẵn</span>}
                    <span className="badge">{SOURCE_LABEL[d.source]}</span>
                    {isProject && item.overridden && item.tier === "project" && <span className="badge">đè server dùng chung</span>}
                    {isProject && item.tier === "shared" && item.overridden && (
                      <span className="badge">bị server của project đè</span>
                    )}
                  </div>
                  <code className="mcp-where">{where}</code>
                  {item.missing_secrets.length > 0 && (
                    <p className="warn mcp-warn">thiếu bí mật: {item.missing_secrets.join(", ")}</p>
                  )}
                  <div className="row mcp-actions">
                    {isProject && item.tier === "shared" && (
                      <>
                        <label className="check mcp-toggle">
                          <input type="checkbox" checked={item.enabled} onChange={(e) => toggle(item, e.target.checked)} />
                          Dùng trong project này
                        </label>
                        <small className="muted">Bật/tắt có hiệu lực ngay, không cần bấm Lưu.</small>
                      </>
                    )}
                    {own && (
                      <button type="button" data-mcp-btn={`edit:${key}`} aria-label={`Sửa server ${d.name}`} onClick={() => open({ k: "edit", item }, `edit:${key}`)}>Sửa</button>
                    )}
                    <button type="button" aria-label={`Kiểm kết nối server ${d.name}`} disabled={p?.busy} onClick={() => probeRow(item)}>Kiểm</button>
                    {own && <button type="button" className="stop" aria-label={`Xoá server ${d.name}`} onClick={() => remove(item)}>Xoá</button>}
                    {!own && <small className="muted">Sửa ở Cài đặt › MCP</small>}
                  </div>
                  {p && (p.alert
                    ? <p className="error" role="alert">{p.text}</p>
                    : <p className="muted" role="status">{p.text}</p>)}
                </li>
              );
            })}
          </ul>
        </>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// Nhập từ Claude Code CLI / .mcp.json

function ImportPanel({ scope, kind, onChanged, onBack }: {
  scope: McpScope;
  kind: "cli" | "mcp-json";
  onChanged: () => Promise<void>;
  onBack: () => void;
}) {
  const [groups, setGroups] = useState<ImportGroup[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sel, setSel] = useState<Set<string>>(new Set());
  const [importing, setImporting] = useState(false);
  const [results, setResults] = useState<{ group: string; list: ImportResult[] }[] | null>(null);
  const [importError, setImportError] = useState<string | null>(null);
  const status = useRef<HTMLDivElement>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      const all = await api.mcpImportCandidates(scope);
      setGroups(all.filter((g) => (kind === "mcp-json" ? g.source === "mcp-json" : g.source !== "mcp-json" && g.source !== "manual")));
    } catch (e) {
      setError(errText(e));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope.kind, kind, scope.kind === "project" ? scope.slug : ""]);
  useEffect(() => { void load(); }, [load]);
  useEffect(() => { if (results) status.current?.focus(); }, [results]);

  const key = (src: McpSource, name: string) => `${src}\u0000${name}`;
  const toggle = (k: string, on: boolean) => setSel((s) => { const n = new Set(s); if (on) n.add(k); else n.delete(k); return n; });

  async function run() {
    if (!groups) return;
    setImporting(true);
    setImportError(null);
    const out: { group: string; list: ImportResult[] }[] = [];
    try {
      for (const g of groups) {
        const names = g.candidates.filter((c) => !c.error && sel.has(key(g.source, c.name))).map((c) => c.name);
        if (names.length === 0) continue;
        out.push({ group: g.label, list: await api.mcpImport(scope, g.source, names) });
      }
    } catch (e) {
      setImportError(errText(e));
    }
    setResults(out);
    setSel(new Set());
    setImporting(false);
    if (out.length > 0) {
      await onChanged();
      await load();
    }
  }

  return (
    <div>
      <PanelHeading>{kind === "mcp-json" ? "Lấy server từ .mcp.json của repo" : "Nhập từ Claude Code CLI"}</PanelHeading>
      <p className="muted">
        {kind === "mcp-json"
          ? "Đọc file .mcp.json ở thư mục gốc repo. Giá trị ${VAR} giữ nguyên, được khai triển lúc chạy."
          : "Giữ nguyên tên server nên dùng lại được phiên đăng nhập OAuth của Claude Code CLI."}
      </p>
      {!groups && !error && <p className="muted" role="status">Đang đọc…</p>}
      {error && (
        <div>
          <p className="error" role="alert">{error}</p>
          <button type="button" onClick={load}>Thử lại</button>
        </div>
      )}
      {groups?.map((g) => (
        <fieldset key={g.source} className="mcp-group">
          <legend>{g.label}</legend>
          {g.error && <p className="error" role="alert">{g.error}</p>}
          {!g.error && g.candidates.length === 0 && <p className="muted">Không có server nào</p>}
          {!g.error && g.candidates.map((c) => <CandidateRow key={c.name} c={c} checked={sel.has(key(g.source, c.name))} onToggle={(on) => toggle(key(g.source, c.name), on)} />)}
        </fieldset>
      ))}
      {importError && <p className="error" role="alert">{importError}</p>}
      {results && (
        <div ref={status} tabIndex={-1} role="status" className="mcp-status">
          {results.length === 0 && !importError && <p className="muted">Chưa chọn server nào.</p>}
          {results.map((r) => (
            <div key={r.group}>
              <p className="muted">{r.group}:</p>
              <ResultList results={r.list} />
            </div>
          ))}
        </div>
      )}
      <div className="row">
        <button type="button" className="primary" onClick={run} disabled={importing || sel.size === 0}>{importing ? "Đang nhập…" : "Nhập"}</button>
        <button type="button" onClick={onBack}>Quay lại danh sách</button>
      </div>
    </div>
  );
}

function CandidateRow({ c, checked, onToggle, skipExisting }: { c: ImportCandidate; checked: boolean; onToggle: (on: boolean) => void; skipExisting?: boolean }) {
  const d = c.def;
  const where = d ? (d.type === "stdio" ? [d.command, ...(d.args ?? [])].join(" ") : d.url) : "";
  // Dán lệnh/JSON chỉ thêm tên chưa có (bỏ qua tên trùng); nhập từ nguồn thì cập nhật server đã có.
  const blocked = !!c.error || (!!skipExisting && c.exists);
  return (
    <div className="mcp-cand">
      <label className="check">
        <input type="checkbox" checked={checked && !blocked} disabled={blocked} onChange={(e) => onToggle(e.target.checked)} />
        <strong>{c.name}</strong>
        {d && <span className="badge">{d.type}</span>}
        {where && <code>{where}</code>}
      </label>
      {c.exists && !c.error && <small className="muted"> {skipExisting ? "đã có — sẽ bỏ qua" : "đã có — sẽ cập nhật"}</small>}
      {c.overrides_shared && !c.error && <small className="muted"> sẽ đè server dùng chung</small>}
      {c.error && <small className="error"> {c.error}</small>}
      {c.warnings.map((w) => <p key={w} className="warn">{w}</p>)}
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// Dán lệnh `claude mcp add …` hoặc JSON

function PastePanel({ scope, onChanged, onBack }: {
  scope: McpScope;
  onChanged: () => Promise<void>;
  onBack: () => void;
}) {
  const [text, setText] = useState("");
  const [name, setName] = useState("");
  const [cands, setCands] = useState<ImportCandidate[] | null>(null);
  const [parseError, setParseError] = useState<string | null>(null);
  const [sel, setSel] = useState<Set<string>>(new Set());
  const [reading, setReading] = useState(false);
  const [adding, setAdding] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const [results, setResults] = useState<ImportResult[] | null>(null);
  const status = useRef<HTMLDivElement>(null);
  useEffect(() => { if (results) status.current?.focus(); }, [results]);

  function edited() {
    setCands(null);
    setParseError(null);
    setResults(null);
    setAddError(null);
  }

  async function read() {
    setReading(true);
    edited();
    try {
      const list = await api.mcpParsePaste(scope, text, name.trim() || undefined);
      setCands(list);
      setSel(new Set(list.filter((c) => !c.error && !c.exists).map((c) => c.name)));
    } catch (e) {
      setParseError(errText(e));
    } finally {
      setReading(false);
    }
  }

  async function add() {
    if (!cands) return;
    setAdding(true);
    setAddError(null);
    try {
      const names = cands.filter((c) => !c.error && !c.exists && sel.has(c.name)).map((c) => c.name);
      setResults(await api.mcpAddFromPaste(scope, text, name.trim() || undefined, names));
      setCands(null);
      await onChanged();
    } catch (e) {
      setAddError(errText(e));
    } finally {
      setAdding(false);
    }
  }

  return (
    <div>
      <PanelHeading>Dán lệnh hoặc JSON</PanelHeading>
      <label className="field mcp-field">
        <span>Lệnh `claude mcp add …` hoặc JSON</span>
        <textarea rows={6} value={text} onChange={(e) => { setText(e.target.value); edited(); }} spellCheck={false} aria-describedby={parseError ? "mcp-parse-err" : undefined} />
      </label>
      {parseError && <p id="mcp-parse-err" className="error" role="alert">{parseError}</p>}
      <label className="field mcp-field">
        <span>Tên server (tuỳ chọn)</span>
        <input value={name} onChange={(e) => { setName(e.target.value); edited(); }} />
        <small>Cần khi dán JSON của một server đơn lẻ (không có tên).</small>
      </label>
      <div className="row">
        <button type="button" onClick={read} disabled={reading || !text.trim()}>{reading ? "Đang đọc…" : "Đọc"}</button>
      </div>
      {cands && (
        <fieldset className="mcp-group">
          <legend>Tìm thấy</legend>
          {cands.length === 0 && <p className="muted">Không có server nào</p>}
          {cands.map((c) => (
            <CandidateRow key={c.name} c={c} skipExisting checked={sel.has(c.name)} onToggle={(on) => setSel((s) => { const n = new Set(s); if (on) n.add(c.name); else n.delete(c.name); return n; })} />
          ))}
        </fieldset>
      )}
      {addError && <p className="error" role="alert">{addError}</p>}
      {results && (
        <div ref={status} tabIndex={-1} role="status" className="mcp-status">
          <ResultList results={results} />
        </div>
      )}
      <div className="row">
        <button type="button" className="primary" onClick={add} disabled={adding || !cands || sel.size === 0}>{adding ? "Đang thêm…" : "Thêm"}</button>
        <button type="button" onClick={onBack}>Quay lại danh sách</button>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// Form thêm / sửa

interface Row { id: number; key: string; value: string; existing: boolean }
interface Form {
  name: string;
  type: McpType;
  url: string;
  command: string;
  args: string;
  headers: Row[];
  env: Row[];
  readOnly: boolean;
  alwaysLoad: boolean;
}

let rowId = 0;
const newRow = (key = "", existing = false): Row => ({ id: ++rowId, key, value: "", existing });

function formFromItem(item: McpServerItem | null): Form {
  const d = item?.def;
  return {
    name: d?.name ?? "",
    type: d?.type ?? "http",
    url: d?.url ?? "",
    command: d?.command ?? "",
    args: (d?.args ?? []).join("\n"),
    headers: (d?.headers ?? []).map((k) => newRow(k, true)),
    env: (d?.env ?? []).map((k) => newRow(k, true)),
    readOnly: !!d?.read_only,
    alwaysLoad: !!d?.always_load,
  };
}

const snap = (f: Form) =>
  JSON.stringify({ ...f, headers: f.headers.map(({ id: _i, ...r }) => r), env: f.env.map(({ id: _i, ...r }) => r) });

function toInput(f: Form, original: string | null): McpServerInput {
  const http = f.type !== "stdio";
  const fields = (rows: Row[]): McpSecretField[] =>
    rows.filter((r) => r.key.trim()).map((r) => ({
      key: r.key.trim(),
      edit: r.existing && r.value === "" ? "keep" : { set: r.value },
    }));
  return {
    name: f.name.trim(),
    original_name: original,
    type: f.type,
    url: http ? f.url.trim() : null,
    command: http ? null : f.command.trim(),
    args: http ? [] : f.args.split(/\r?\n/).map((a) => a.trim()).filter(Boolean),
    headers: http ? fields(f.headers) : [],
    env: http ? [] : fields(f.env),
    read_only: f.readOnly,
    always_load: f.alwaysLoad,
  };
}

function SecretRows({ label, rows, onChange, addLabel }: { label: string; rows: Row[]; onChange: (r: Row[]) => void; addLabel: string }) {
  const set = (id: number, patch: Partial<Row>) => onChange(rows.map((r) => (r.id === id ? { ...r, ...patch } : r)));
  return (
    <fieldset className="mcp-group">
      <legend>{label}</legend>
      {rows.length === 0 && <p className="muted">Chưa có.</p>}
      {rows.map((r) => (
        <div key={r.id} className="row mcp-secret">
          <input aria-label={`Tên ${label.toLowerCase()}`} value={r.key} readOnly={r.existing} placeholder="Tên" onChange={(e) => set(r.id, { key: e.target.value })} />
          <input
            type="password"
            autoComplete="off"
            aria-label={`Giá trị ${label.toLowerCase()}${r.key ? ` ${r.key}` : ""}`}
            value={r.value}
            placeholder={r.existing ? "đã lưu — để trống để giữ" : "Giá trị"}
            onChange={(e) => set(r.id, { value: e.target.value })}
          />
          <button type="button" aria-label={`Bỏ ${label.toLowerCase()} ${r.key || "chưa đặt tên"}`} onClick={() => onChange(rows.filter((x) => x.id !== r.id))}>Bỏ</button>
        </div>
      ))}
      <div className="row"><button type="button" onClick={() => onChange([...rows, newRow()])}>{addLabel}</button></div>
    </fieldset>
  );
}

function EditorPanel({ scope, item, onChanged, onBack, onDirty }: {
  scope: McpScope;
  item: McpServerItem | null;
  onChanged: () => Promise<void>;
  onBack: () => void;
  onDirty?: (d: boolean) => void;
}) {
  const [form, setForm] = useState<Form>(() => formFromItem(item));
  const [original, setOriginal] = useState<string | null>(item?.def.name ?? null);
  const initial = useRef(snap(form));
  const formRef = useRef(form);
  formRef.current = form;
  const source = item?.def.source ?? "manual";
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [warnings, setWarnings] = useState<string[]>([]);
  const [saved, setSaved] = useState(false);
  const [probing, setProbing] = useState(false);
  const [probeRes, setProbeRes] = useState<{ text: string; alert: boolean } | null>(null);
  const [autoNote, setAutoNote] = useState(false);
  const savedMsg = useRef<HTMLParagraphElement>(null);

  const dirty = snap(form) !== initial.current;
  useEffect(() => { onDirty?.(dirty); }, [dirty, onDirty]);
  useEffect(() => { if (saved) savedMsg.current?.focus(); }, [saved]);

  const patch = (p: Partial<Form>) => { setSaved(false); setForm((f) => ({ ...f, ...p })); };
  const http = form.type !== "stdio";
  const unnamedNew = (rows: Row[]) => rows.some((r) => !r.existing && r.key.trim() && r.value === "");
  const invalid = !form.name.trim() ? "Nhập tên server."
    : http && !form.url.trim() ? "Nhập URL."
    : !http && !form.command.trim() ? "Nhập lệnh."
    : unnamedNew(http ? form.headers : form.env) ? "Mục mới cần có giá trị."
    : null;
  const renamed = original !== null && source !== "manual" && form.name.trim() !== original;

  async function save() {
    if (invalid) return;
    setSaving(true);
    setError(null);
    setSaved(false);
    try {
      const r = await api.mcpSave(scope, toInput(form, original));
      setWarnings(r.warnings);
      // Các mục đã gõ giá trị giờ đã lưu: lần sau để trống nghĩa là giữ.
      const settle = (rows: Row[]) => rows.filter((x) => x.key.trim()).map((x) => ({ ...x, key: x.key.trim(), value: "", existing: true }));
      const next: Form = { ...form, name: form.name.trim(), headers: settle(form.headers), env: settle(form.env) };
      setForm(next);
      initial.current = snap(next);
      setOriginal(next.name);
      setAutoNote(false);
      setSaved(true);
      await onChanged();
    } catch (e) {
      setError(errText(e));
    } finally {
      setSaving(false);
    }
  }

  async function probe() {
    setProbing(true);
    setProbeRes(null);
    setAutoNote(false);
    try {
      const st = await api.mcpProbe(scope, toInput(formRef.current, original));
      setProbeRes({ text: probeText(st), alert: false });
      if (st.status === "connected") {
        const cur = formRef.current;
        const p: Partial<Form> = {};
        if (st.tools_read_only === true && !cur.readOnly) p.readOnly = true;
        if ((st.tools ?? Infinity) <= 5 && !cur.alwaysLoad) p.alwaysLoad = true;
        if (Object.keys(p).length > 0) {
          setForm((f) => ({ ...f, ...p }));
          setSaved(false);
          setAutoNote(true);
        }
      }
    } catch (e) {
      setProbeRes({ text: errText(e), alert: true });
    } finally {
      setProbing(false);
    }
  }

  async function leave() {
    if (dirty && !(await askConfirm(UNSAVED_MSG, UNSAVED_OPTS))) return;
    onBack();
  }

  return (
    <div>
      <PanelHeading>{item ? `Sửa server ${original ?? item.def.name}` : "Thêm server MCP"}</PanelHeading>
      <p className="warn">Chỉ thêm server bạn tin: app không kiểm được tool MCP ghi những gì.</p>

      <label className="field mcp-field">
        <span>Tên</span>
        <input value={form.name} onChange={(e) => patch({ name: e.target.value })} />
        <small>1-64 ký tự chữ, số, '-' và '_'; không dùng 'studio'.</small>
      </label>
      {renamed && (
        <p className="warn">Đổi tên làm mất phiên đăng nhập OAuth dùng chung với Claude Code CLI (phiên gắn với tên server)</p>
      )}

      <label className="field mcp-field">
        <span>Loại</span>
        <select value={form.type} onChange={(e) => patch({ type: e.target.value as McpType })}>
          <option value="http">http</option>
          <option value="sse">sse</option>
          <option value="stdio">stdio (chạy lệnh)</option>
        </select>
      </label>

      {http ? (
        <>
          <label className="field mcp-field">
            <span>URL</span>
            <input value={form.url} onChange={(e) => patch({ url: e.target.value })} placeholder="https://…" />
            <small>Đừng để token trong URL — dùng header.</small>
          </label>
          <SecretRows label="Header" rows={form.headers} onChange={(headers) => patch({ headers })} addLabel="Thêm header" />
        </>
      ) : (
        <>
          <label className="field mcp-field">
            <span>Lệnh</span>
            <input value={form.command} onChange={(e) => patch({ command: e.target.value })} placeholder="npx" />
          </label>
          <label className="field mcp-field">
            <span>Tham số (mỗi dòng một tham số)</span>
            <textarea rows={4} value={form.args} onChange={(e) => patch({ args: e.target.value })} spellCheck={false} />
          </label>
          <SecretRows label="Biến môi trường" rows={form.env} onChange={(env) => patch({ env })} addLabel="Thêm biến môi trường" />
        </>
      )}

      <div className="field mcp-field">
        <label className="check">
          <input type="checkbox" checked={form.readOnly} onChange={(e) => patch({ readOnly: e.target.checked })} />
          chỉ đọc
        </label>
        <small>Server có ghi (không tick) chỉ được cấp cho vai viết code (có Write/Edit).</small>
        <label className="check">
          <input type="checkbox" checked={form.alwaysLoad} onChange={(e) => patch({ alwaysLoad: e.target.checked })} />
          nạp sẵn tool
        </label>
        <small>Tool luôn có trong ngữ cảnh; nên bật cho server ít tool như context engine.</small>
      </div>

      <div className="row">
        <button type="button" onClick={probe} disabled={probing || !!invalid}>Kiểm kết nối</button>
      </div>
      {probing && <p className="muted" role="status">{PROBING_TEXT}</p>}
      {probeRes && !probing && (probeRes.alert
        ? <p className="error" role="alert">{probeRes.text}</p>
        : <p className="muted" role="status">{probeRes.text}</p>)}
      {autoNote && <p className="muted" role="status">Đã tự đặt theo kết quả kiểm, bấm Lưu để giữ</p>}

      {error && <p className="error" role="alert">{error}</p>}
      {warnings.length > 0 && (
        <ul className="warn mcp-warnings">
          {warnings.map((w) => <li key={w}>{w}</li>)}
        </ul>
      )}
      {saved && <p ref={savedMsg} tabIndex={-1} className="mcp-saved" role="status">Đã lưu.</p>}
      {!error && invalid && <p className="muted">{invalid}</p>}
      <div className="row">
        <button type="button" className="primary" onClick={save} disabled={saving || !!invalid || (!dirty && saved)}>{saving ? "Đang lưu…" : "Lưu"}</button>
        <button type="button" onClick={leave}>Quay lại danh sách</button>
      </div>
    </div>
  );
}
