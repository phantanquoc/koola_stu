import { useEffect, useMemo, useRef, useState } from "react";
import { api, type AgentInput, type AgentView, type TeamView } from "./api";
import { askConfirm } from "./confirm";
import {
  CODE_RE, EFFORTS, MODELS, SOURCE_LABEL, UNSAVED_MSG, UNSAVED_OPTS,
  modelLabel, presetAvailability, presetOf, sameSet, toolNote, useDeferredFocus,
} from "./defs";

interface Form {
  name: string;
  description: string;
  model: string;
  effort: string;
  tools: string[];
  maxTurns: string;
  prompt: string;
}

/** Vai mới bắt đầu với bộ "Kiểm thử"; công cụ không có trong danh sách backend bị lọc bỏ. */
const TESTER_TOOLS = ["Read", "Glob", "Grep", "Bash"];
const emptyForm = (allowed: string[]): Form => ({
  name: "", description: "", model: "claude-sonnet-5-5", effort: "",
  tools: TESTER_TOOLS.filter((t) => allowed.includes(t)), maxTurns: "", prompt: "",
});

const toForm = (a: AgentView): Form => ({
  name: a.name,
  description: a.description,
  model: a.model,
  effort: a.effort ?? "",
  tools: [...a.tools],
  maxTurns: a.maxTurns == null ? "" : String(a.maxTurns),
  prompt: a.prompt,
});

const sortTools = (tools: string[], order: string[]) => {
  const rank = (t: string) => { const i = order.indexOf(t); return i < 0 ? order.length : i; };
  return [...tools].sort((a, b) => rank(a) - rank(b));
};

/** Lỗi nhập rõ ràng phía giao diện (chặn nút Lưu); phần còn lại backend kiểm tra và báo lỗi. */
function formError(f: Form, creating: boolean): string | null {
  if (creating && !CODE_RE.test(f.name)) return "Mã vai: chữ thường, số và '-', 1–40 ký tự, bắt đầu bằng chữ cái.";
  if (!f.description.trim()) return "Cần nhập mô tả.";
  if (/[\r\n]/.test(f.description)) return "Mô tả chỉ một dòng.";
  if (f.description.length > 300) return "Mô tả tối đa 300 ký tự.";
  if (!f.model.startsWith("claude-")) return "Model phải bắt đầu bằng \"claude-\".";
  if (f.maxTurns.trim() !== "") {
    const n = Number(f.maxTurns);
    if (!Number.isInteger(n) || n < 1 || n > 200) return "Số lượt tối đa phải từ 1 đến 200, hoặc để trống.";
  }
  if (!f.prompt.trim()) return "Cần nhập lời dặn.";
  return null;
}

interface Props {
  agents: AgentView[];
  teams: TeamView[];
  /** Công cụ gán được (từ backend), theo thứ tự hiển thị. */
  allowedTools: string[];
  onChanged: () => Promise<void>;
  onDirty: (dirty: boolean) => void;
}

export function AgentEditor({ agents, teams, allowedTools, onChanged, onDirty }: Props) {
  // selected: tên vai đang sửa; null + creating: vai mới chưa lưu; null + !creating: chưa chọn gì.
  const [selected, setSelected] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [form, setForm] = useState<Form>(() => emptyForm(allowedTools));
  const [baseline, setBaseline] = useState<Form>(() => emptyForm(allowedTools));
  const [advanced, setAdvanced] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [warnings, setWarnings] = useState<string[]>([]);
  const nameRef = useRef<HTMLInputElement>(null);
  const statusRef = useRef<HTMLParagraphElement>(null);
  const errorRef = useRef<HTMLParagraphElement>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const newBtnRef = useRef<HTMLButtonElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const want = useDeferredFocus({ status: statusRef, error: errorRef, heading: headingRef, newBtn: newBtnRef, list: listRef });
  // Sau khi xoá: chờ danh sách đã đọc lại không còn vai vừa xoá rồi chọn vai kế bên.
  const afterDelete = useRef<{ deleted: string; next: string | null } | null>(null);

  const teamName = (slug: string) => teams.find((t) => t.slug === slug)?.name ?? slug;
  const current = selected ? agents.find((a) => a.name === selected) ?? null : null;
  const dirty = (selected !== null || creating) && JSON.stringify(form) !== JSON.stringify(baseline);
  useEffect(() => { onDirty(dirty); }, [dirty]);
  useEffect(() => () => onDirty(false), []);

  const editing = selected !== null || creating;
  const preset = presetOf(form.tools, allowedTools);
  const presets = presetAvailability(allowedTools);
  const invalidTools = form.tools.filter((t) => !allowedTools.includes(t));
  const err = editing ? formError(form, creating) : null;

  function load(f: Form, sel: string | null, isNew: boolean, keepStatus = false) {
    setForm(f);
    setBaseline(f);
    setSelected(sel);
    setCreating(isNew);
    setAdvanced(false);
    setError(null);
    if (!keepStatus) { setStatus(null); setWarnings([]); }
    want.current = null;
    afterDelete.current = null;
    if (isNew) setTimeout(() => nameRef.current?.focus(), 0);
  }

  useEffect(() => {
    const p = afterDelete.current;
    if (!p || agents.some((a) => a.name === p.deleted)) return;
    const next = p.next ? agents.find((a) => a.name === p.next) : undefined;
    if (next) {
      load(toForm(next), next.name, false, true);
      want.current = { item: next.name };
    } else {
      afterDelete.current = null;
      newBtnRef.current?.focus();
    }
  });

  async function guard() {
    return !dirty || (await askConfirm(UNSAVED_MSG, UNSAVED_OPTS));
  }

  async function select(a: AgentView) {
    if (a.name === selected && !creating) return;
    if (!(await guard())) return;
    load(toForm(a), a.name, false);
  }

  async function startNew(prefill?: Form) {
    if (!(await guard())) return;
    load(prefill ?? emptyForm(allowedTools), null, true);
  }

  function set<K extends keyof Form>(k: K, v: Form[K]) {
    setForm((f) => ({ ...f, [k]: v }));
  }

  function toggleTool(id: string) {
    setForm((f) => ({ ...f, tools: sortTools(f.tools.includes(id) ? f.tools.filter((t) => t !== id) : [...f.tools, id], allowedTools) }));
  }

  function removeTool(id: string) {
    setForm((f) => ({ ...f, tools: f.tools.filter((t) => t !== id) }));
  }

  async function save() {
    if (err || saving) return;
    setSaving(true);
    setError(null);
    setStatus(null);
    setWarnings([]);
    const input: AgentInput = {
      name: form.name,
      description: form.description.trim(),
      model: form.model,
      effort: form.effort === "" ? null : form.effort,
      tools: form.tools,
      maxTurns: form.maxTurns.trim() === "" ? null : Number(form.maxTurns),
      prompt: form.prompt,
    };
    try {
      const res = await api.saveAgent(input, creating);
      load(toForm(res.item), res.item.name, false, true);
      setStatus("Đã lưu.");
      setWarnings(res.warnings);
      want.current = "status";
      await onChanged();
    } catch (e) {
      setError(String(e));
      want.current = "error";
    } finally {
      setSaving(false);
    }
  }

  async function duplicate() {
    if (!current) return;
    if (!(await guard())) return;
    load({ ...toForm(current), name: `${current.name}-ban-sao` }, null, true);
  }

  async function reset() {
    if (!current || saving) return;
    if (!(await askConfirm(`Khôi phục vai "${current.name}" về bản mặc định? Các chỉnh sửa sẽ mất.`, { okLabel: "Khôi phục", cancelLabel: "Thôi" }))) return;
    setSaving(true);
    setError(null);
    try {
      const a = await api.resetAgent(current.name);
      load(toForm(a), a.name, false, true);
      setStatus("Đã khôi phục mặc định.");
      setWarnings([]);
      want.current = "heading";
      await onChanged();
    } catch (e) {
      setError(String(e));
      want.current = "error";
    } finally {
      setSaving(false);
    }
  }

  async function remove() {
    if (!current || saving) return;
    if (!(await askConfirm(`Xoá vai "${current.name}"? Không hoàn tác được.`, { okLabel: "Xoá", cancelLabel: "Thôi" }))) return;
    setSaving(true);
    setError(null);
    const idx = agents.findIndex((a) => a.name === current.name);
    const next = agents[idx + 1] ?? agents[idx - 1] ?? null;
    try {
      await api.deleteAgent(current.name);
      load(emptyForm(allowedTools), null, false, true);
      setStatus(`Đã xoá vai "${current.name}".`);
      setWarnings([]);
      afterDelete.current = { deleted: current.name, next: next?.name ?? null };
      await onChanged();
    } catch (e) {
      setError(String(e));
      want.current = "error";
    } finally {
      setSaving(false);
    }
  }

  const modelOptions = useMemo(
    () => (MODELS.some((m) => m.id === form.model) ? MODELS : [...MODELS, { id: form.model, label: form.model }]),
    [form.model],
  );
  const inUse = current ? current.used_by.length > 0 : false;
  const builtinTools = allowedTools.filter((t) => !t.startsWith("studio."));
  const studioTools = allowedTools.filter((t) => t.startsWith("studio."));
  const effortUnknown = form.effort !== "" && !EFFORTS.includes(form.effort);
  // Năng lực do backend tính cho bộ công cụ đã lưu; bộ đang sửa chưa lưu thì chưa có nhãn.
  const capText = current && sameSet(form.tools, current.tools) ? current.capability : current || creating ? "sẽ cập nhật sau khi lưu" : "";
  const toolRow = (id: string) => (
    <label key={id} className="check ss-tool">
      <input type="checkbox" checked={form.tools.includes(id)} onChange={() => toggleTool(id)} />
      <span><code>{id}</code> <span className="muted">{toolNote(id)}</span></span>
    </label>
  );

  return (
    <div className="ss-split">
      <div className="ss-list" role="region" aria-label="Danh sách vai" ref={listRef}>
        <button ref={newBtnRef} className="primary ss-new" onClick={() => startNew()}>+ Vai mới</button>
        {agents.length === 0 && <p className="muted">Chưa có vai nào.</p>}
        <ul>
          {agents.map((a) => (
            <li key={a.name}>
              <button
                data-item={a.name}
                className={`ss-item${a.name === selected && !creating ? " on" : ""}`}
                aria-current={a.name === selected && !creating ? "true" : undefined}
                onClick={() => select(a)}
              >
                <span className="ss-item-head">
                  <strong>{a.name}</strong>
                  <span className="tag">{modelLabel(a.model)}</span>
                  <span className={`tag src-${a.source}`}>{SOURCE_LABEL[a.source]}</span>
                </span>
                <span className="muted ss-item-sub">
                  {a.used_by.length > 0 ? `dùng ở: ${a.used_by.map(teamName).join(", ")}` : "chưa dùng ở team nào"}
                </span>
              </button>
            </li>
          ))}
        </ul>
      </div>

      <div className="ss-editor">
        {!editing ? (
          <p className="muted">Chọn một vai ở danh sách, hoặc bấm "+ Vai mới".</p>
        ) : (
          <form onSubmit={(e) => { e.preventDefault(); save(); }}>
            <h3 ref={headingRef} tabIndex={-1}>{creating ? "Vai mới" : `Vai: ${form.name}`}{current && <span className={`tag src-${current.source}`}>{SOURCE_LABEL[current.source]}</span>}</h3>
            <p className="muted">Thay đổi áp dụng từ lượt chạy sau; lượt đang chạy không bị ảnh hưởng.</p>
            {current && (
              <p className="muted">
                {current.used_by.length > 0 ? `Đang dùng trong team: ${current.used_by.map(teamName).join(", ")}` : "Chưa được team nào dùng."}
              </p>
            )}

            <label className="ss-field">
              <span>Mã vai</span>
              <input ref={nameRef} value={form.name} onChange={(e) => set("name", e.target.value)} disabled={!creating} spellCheck={false} />
              <small>{creating ? "Chữ thường, số và '-', tối đa 40 ký tự, bắt đầu bằng chữ cái. Không đổi được sau khi tạo." : "Mã không đổi được sau khi tạo."}</small>
            </label>
            <label className="ss-field">
              <span>Mô tả</span>
              <input value={form.description} onChange={(e) => set("description", e.target.value)} maxLength={300} />
            </label>
            <div className="ss-grid">
              <label className="ss-field">
                <span>Model</span>
                <select value={form.model} onChange={(e) => set("model", e.target.value)}>
                  {modelOptions.map((m) => <option key={m.id} value={m.id}>{m.label}</option>)}
                </select>
              </label>
              <label className="ss-field">
                <span>Mức suy nghĩ</span>
                <select value={form.effort} onChange={(e) => set("effort", e.target.value)}>
                  <option value="">mặc định</option>
                  {EFFORTS.map((x) => <option key={x} value={x}>{x}</option>)}
                  {effortUnknown && <option value={form.effort}>{form.effort} (không hợp lệ)</option>}
                </select>
              </label>
              <label className="ss-field">
                <span>Số lượt tối đa</span>
                <input type="number" min={1} max={200} value={form.maxTurns} placeholder="mặc định" onChange={(e) => set("maxTurns", e.target.value)} />
              </label>
            </div>

            <fieldset className="ss-field ss-tools">
              <legend>Công cụ{capText && <span className="muted"> ({capText})</span>}</legend>
              {effortUnknown && (
                <p className="warn" role="note">Mức suy nghĩ "{form.effort}" không hợp lệ; hãy chọn lại ở ô "Mức suy nghĩ" trước khi lưu.</p>
              )}
              {invalidTools.length > 0 && (
                <div className="warn ss-invalid-tools" role="note">
                  <p>Công cụ không hợp lệ (không có trong danh sách của studio, có thể do sửa tay file vai). Bỏ chúng đi thì mới lưu được:</p>
                  <ul>
                    {invalidTools.map((t) => (
                      <li key={t}>
                        <code>{t}</code> <span className="tag">không hợp lệ</span>
                        <button type="button" className="ss-remove" onClick={() => removeTool(t)} aria-label={`Bỏ công cụ không hợp lệ ${t}`} title="Bỏ công cụ này">×</button>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
              <div className="ss-presets" role="radiogroup" aria-label="Bộ công cụ">
                {presets.map(({ preset: p, missing }) => (
                  <label key={p.id} className="check" title={missing.length > 0 ? `Không dùng được: thiếu công cụ ${missing.join(", ")}` : undefined}>
                    <input type="radio" name="tool-preset" checked={preset === p.id} disabled={missing.length > 0} onChange={() => set("tools", p.tools)} />
                    {p.label}{missing.length > 0 && <span className="muted"> (không khả dụng)</span>}
                  </label>
                ))}
                <label className="check">
                  <input type="radio" name="tool-preset" checked={preset === "custom"} onChange={() => setAdvanced(true)} />
                  Tuỳ chỉnh
                </label>
              </div>
              <label className="check">
                <input type="checkbox" checked={advanced || preset === "custom"} disabled={preset === "custom"} onChange={(e) => setAdvanced(e.target.checked)} />
                Nâng cao: chọn từng công cụ
              </label>
              {(advanced || preset === "custom") && (
                <div className="ss-tool-grid">
                  <div>
                    <h4>Công cụ có sẵn</h4>
                    {builtinTools.map(toolRow)}
                  </div>
                  <div>
                    <h4>Công cụ của studio</h4>
                    {studioTools.map(toolRow)}
                  </div>
                </div>
              )}
            </fieldset>

            <label className="ss-field">
              <span>Lời dặn</span>
              <textarea className="ss-prompt" rows={14} value={form.prompt} onChange={(e) => set("prompt", e.target.value)} spellCheck={false} />
            </label>

            {err && <p className="warn" role="note">{err}</p>}
            <div className="row ss-actions">
              <button type="submit" className="primary" disabled={saving || !!err || (!creating && !dirty)}>{saving ? "Đang lưu…" : "Lưu"}</button>
              {current && <button type="button" onClick={duplicate} disabled={saving}>Nhân bản</button>}
              {current?.source === "modified" && <button type="button" onClick={reset} disabled={saving}>Khôi phục mặc định</button>}
              {current?.source === "custom" && (
                <button
                  type="button"
                  className="stop"
                  onClick={remove}
                  disabled={saving || inUse}
                  title={inUse ? `Đang dùng trong team: ${current.used_by.map(teamName).join(", ")}. Gỡ khỏi team trước khi xoá.` : undefined}
                >Xoá</button>
              )}
            </div>
            {error && <p ref={errorRef} tabIndex={-1} className="error" role="alert">{error}</p>}
          </form>
        )}
        {status && <p ref={statusRef} tabIndex={-1} className="ss-status" role="status">{status}</p>}
        {warnings.length > 0 && (
          <ul className="warn ss-warnings" role="status">
            {warnings.map((w, i) => <li key={i}>{w}</li>)}
          </ul>
        )}
      </div>
    </div>
  );
}
