import { useEffect, useRef, useState } from "react";
import { api, type AgentView, type ProjectView, type TeamInput, type TeamKind, type TeamView } from "./api";
import { askConfirm } from "./confirm";
import { CAP_READONLY, CAP_WRITE, TEAM_CODE_RE, SOURCE_LABEL, UNSAVED_MSG, UNSAVED_OPTS, modelLabel, useDeferredFocus } from "./defs";
import { slugify } from "./ProjectForm";

interface Form {
  slug: string;
  name: string;
  lead: string;
  members: string[];
  kind: TeamKind;
  rounds: string;
}

const EMPTY: Form = { slug: "", name: "", lead: "", members: [], kind: "code", rounds: "3" };

const toForm = (t: TeamView): Form => ({
  slug: t.slug,
  name: t.name,
  lead: t.lead,
  members: [...t.members],
  kind: t.kind,
  rounds: String(t.max_review_rounds),
});

/** Lỗi nhập rõ ràng phía giao diện (chặn nút Lưu); các luật còn lại hiện dạng gợi ý và backend quyết định. */
function formError(f: Form, creating: boolean): string | null {
  if (creating && !TEAM_CODE_RE.test(f.slug)) return "Mã team: chữ thường, số, '-' và '_', 1–40 ký tự.";
  if (!f.name.trim()) return "Cần nhập tên team.";
  if (f.name.trim().length > 60) return "Tên team tối đa 60 ký tự.";
  if (!f.lead) return "Cần chọn lead.";
  const n = Number(f.rounds);
  if (f.rounds.trim() === "" || !Number.isInteger(n) || n < 1 || n > 10) return "Số vòng sửa tối đa phải từ 1 đến 10.";
  return null;
}

interface Props {
  agents: AgentView[];
  teams: TeamView[];
  projects: ProjectView[];
  initialSelect?: string | null;
  onChanged: () => Promise<void>;
  onDirty: (dirty: boolean) => void;
}

export function TeamEditor({ agents, teams, projects, initialSelect, onChanged, onDirty }: Props) {
  const [selected, setSelected] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [form, setForm] = useState<Form>(EMPTY);
  const [baseline, setBaseline] = useState<Form>(EMPTY);
  const [slugTouched, setSlugTouched] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [warnings, setWarnings] = useState<string[]>([]);
  const nameRef = useRef<HTMLInputElement>(null);
  const initDone = useRef(false);
  const statusRef = useRef<HTMLParagraphElement>(null);
  const errorRef = useRef<HTMLParagraphElement>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const newBtnRef = useRef<HTMLButtonElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const want = useDeferredFocus({ status: statusRef, error: errorRef, heading: headingRef, newBtn: newBtnRef, list: listRef });
  // Sau khi xoá: chờ danh sách đã đọc lại không còn team vừa xoá rồi chọn team kế bên.
  const afterDelete = useRef<{ deleted: string; next: string | null } | null>(null);

  const projectName = (slug: string) => projects.find((p) => p.slug === slug)?.name ?? slug;
  const agentOf = (name: string) => agents.find((a) => a.name === name);
  const current = selected ? teams.find((t) => t.slug === selected) ?? null : null;
  const editing = selected !== null || creating;
  const dirty = editing && JSON.stringify(form) !== JSON.stringify(baseline);
  useEffect(() => { onDirty(dirty); }, [dirty]);
  useEffect(() => () => onDirty(false), []);

  function load(f: Form, sel: string | null, isNew: boolean, touched: boolean, keepStatus = false) {
    setForm(f);
    setBaseline(f);
    setSelected(sel);
    setCreating(isNew);
    setSlugTouched(touched);
    setError(null);
    if (!keepStatus) { setStatus(null); setWarnings([]); }
    want.current = null;
    afterDelete.current = null;
    if (isNew) setTimeout(() => nameRef.current?.focus(), 0);
  }

  useEffect(() => {
    const p = afterDelete.current;
    if (!p || teams.some((t) => t.slug === p.deleted)) return;
    const next = p.next ? teams.find((t) => t.slug === p.next) : undefined;
    if (next) {
      load(toForm(next), next.slug, false, true, true);
      want.current = { item: next.slug };
    } else {
      afterDelete.current = null;
      newBtnRef.current?.focus();
    }
  });

  // Mở sẵn team được yêu cầu (nút "Sửa team này"); chỉ một lần khi dữ liệu đã có.
  useEffect(() => {
    if (initDone.current || !initialSelect) return;
    const t = teams.find((x) => x.slug === initialSelect);
    if (t) {
      initDone.current = true;
      load(toForm(t), t.slug, false, true);
    }
  }, [teams, initialSelect]);

  async function guard() {
    return !dirty || (await askConfirm(UNSAVED_MSG, UNSAVED_OPTS));
  }

  async function select(t: TeamView) {
    if (t.slug === selected && !creating) return;
    if (!(await guard())) return;
    load(toForm(t), t.slug, false, true);
  }

  async function startNew(prefill?: Form) {
    if (!(await guard())) return;
    load(prefill ?? EMPTY, null, true, false);
  }

  function setName(name: string) {
    setForm((f) => ({ ...f, name, slug: creating && !slugTouched ? (name.trim() ? slugify(name) : "") : f.slug }));
  }

  function setLead(lead: string) {
    setForm((f) => ({ ...f, lead, members: f.members.filter((m) => m !== lead) }));
  }

  function toggleMember(name: string) {
    setForm((f) => ({ ...f, members: f.members.includes(name) ? f.members.filter((m) => m !== name) : [...f.members, name] }));
  }

  const err = editing ? formError(form, creating) : null;

  // Gợi ý theo luật của backend, hiện trước khi lưu.
  const hints: string[] = [];
  if (editing) {
    if (!form.lead) hints.push("Chưa chọn lead.");
    if (form.kind === "code") {
      const lead = agentOf(form.lead);
      if (lead && lead.capability !== CAP_READONLY) hints.push("Lead của team code không được có quyền sửa file hoặc chạy lệnh. Hãy chọn vai điều phối khác làm lead.");
      const writers = form.members.map(agentOf).filter((a) => a?.capability === CAP_WRITE);
      if (writers.length === 0) hints.push("Team code cần ít nhất một vai viết code.");
    }
    if (form.members.length === 0) hints.push("Team chưa có thành viên nào.");
  }

  async function save() {
    if (err || saving) return;
    setSaving(true);
    setError(null);
    setStatus(null);
    setWarnings([]);
    const input: TeamInput = {
      slug: form.slug,
      name: form.name.trim(),
      lead: form.lead,
      members: form.members,
      kind: form.kind,
      max_review_rounds: Number(form.rounds),
    };
    try {
      const res = await api.saveTeam(input, creating);
      load(toForm(res.item), res.item.slug, false, true, true);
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
    const name = `${current.name} (bản sao)`;
    load({ ...toForm(current), name, slug: slugify(name) }, null, true, false);
  }

  async function reset() {
    if (!current || saving) return;
    if (!(await askConfirm(`Khôi phục team "${current.name}" về bản mặc định? Các chỉnh sửa sẽ mất.`, { okLabel: "Khôi phục", cancelLabel: "Thôi" }))) return;
    setSaving(true);
    setError(null);
    try {
      const t = await api.resetTeam(current.slug);
      load(toForm(t), t.slug, false, true, true);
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
    if (!(await askConfirm(`Xoá team "${current.name}"? Không hoàn tác được.`, { okLabel: "Xoá", cancelLabel: "Thôi" }))) return;
    setSaving(true);
    setError(null);
    const idx = teams.findIndex((t) => t.slug === current.slug);
    const next = teams[idx + 1] ?? teams[idx - 1] ?? null;
    try {
      await api.deleteTeam(current.slug);
      load(EMPTY, null, false, false, true);
      setStatus(`Đã xoá team "${current.name}".`);
      setWarnings([]);
      afterDelete.current = { deleted: current.slug, next: next?.slug ?? null };
      await onChanged();
    } catch (e) {
      setError(String(e));
      want.current = "error";
    } finally {
      setSaving(false);
    }
  }

  const memberCandidates = agents.filter((a) => a.name !== form.lead);
  // Thành viên đã lưu nhưng vai không còn tồn tại: vẫn hiện để người dùng bỏ chọn.
  const missing = form.members.filter((m) => !agentOf(m));
  const inUse = current ? current.used_by.length > 0 : false;
  const usedNames = current ? current.used_by.map(projectName).join(", ") : "";
  const describeMember = (n: string) => {
    const a = agentOf(n);
    return a ? `${n} (${a.capability})` : `${n} (không tìm thấy)`;
  };

  return (
    <div className="ss-split">
      <div className="ss-list" role="region" aria-label="Danh sách team" ref={listRef}>
        <button ref={newBtnRef} className="primary ss-new" onClick={() => startNew()}>+ Team mới</button>
        {teams.length === 0 && <p className="muted">Chưa có team nào.</p>}
        <ul>
          {teams.map((t) => (
            <li key={t.slug}>
              <button
                data-item={t.slug}
                className={`ss-item${t.slug === selected && !creating ? " on" : ""}`}
                aria-current={t.slug === selected && !creating ? "true" : undefined}
                onClick={() => select(t)}
              >
                <span className="ss-item-head">
                  <strong>{t.name}</strong>
                  <span className="tag kind">{t.kind === "report" ? "báo cáo" : "code"}</span>
                  <span className={`tag src-${t.source}`}>{SOURCE_LABEL[t.source]}</span>
                </span>
                <span className="muted ss-item-sub">
                  {t.used_by.length > 0 ? `dùng ở: ${t.used_by.map(projectName).join(", ")}` : "chưa gắn project nào"}
                </span>
              </button>
            </li>
          ))}
        </ul>
      </div>

      <div className="ss-editor">
        {!editing ? (
          <p className="muted">Chọn một team ở danh sách, hoặc bấm "+ Team mới".</p>
        ) : (
          <form onSubmit={(e) => { e.preventDefault(); save(); }}>
            <h3 ref={headingRef} tabIndex={-1}>{creating ? "Team mới" : `Team: ${current?.name ?? form.name}`}{current && <span className={`tag src-${current.source}`}>{SOURCE_LABEL[current.source]}</span>}</h3>
            <p className="muted">Thay đổi áp dụng từ lượt chạy sau; lượt đang chạy không bị ảnh hưởng.</p>
            {current && <p className="muted">{inUse ? `Đang dùng ở project: ${usedNames}` : "Chưa gắn project nào."}</p>}

            <label className="ss-field">
              <span>Tên</span>
              <input ref={nameRef} value={form.name} onChange={(e) => setName(e.target.value)} maxLength={60} />
            </label>
            <label className="ss-field">
              <span>Mã</span>
              <input
                value={form.slug}
                onChange={(e) => { setSlugTouched(true); setForm((f) => ({ ...f, slug: e.target.value })); }}
                disabled={!creating}
                spellCheck={false}
              />
              <small>{creating ? "Gợi ý từ tên, sửa được. Chữ thường, số, '-' và '_', tối đa 40 ký tự. Không đổi được sau khi tạo." : "Mã không đổi được sau khi tạo."}</small>
            </label>

            <fieldset className="ss-field">
              <legend>Loại</legend>
              <label className="check">
                <input type="radio" name="team-kind" checked={form.kind === "code"} onChange={() => setForm((f) => ({ ...f, kind: "code" }))} />
                <span><strong>code</strong> <span className="muted">làm việc trong worktree riêng rồi merge vào nhánh gốc</span></span>
              </label>
              <label className="check">
                <input type="radio" name="team-kind" checked={form.kind === "report"} onChange={() => setForm((f) => ({ ...f, kind: "report" }))} />
                <span><strong>báo cáo</strong> <span className="muted">ghi báo cáo vào thư mục của app, chỉ đọc repo</span></span>
              </label>
            </fieldset>

            <label className="ss-field">
              <span>Lead</span>
              <select value={form.lead} onChange={(e) => setLead(e.target.value)}>
                <option value="">— chọn vai —</option>
                {agents.map((a) => <option key={a.name} value={a.name}>{a.name} ({a.capability}, {modelLabel(a.model)})</option>)}
              </select>
            </label>

            <fieldset className="ss-field">
              <legend>Thành viên</legend>
              {memberCandidates.length === 0 && missing.length === 0 && <p className="muted">Chưa có vai nào để chọn.</p>}
              <div className="ss-members">
                {memberCandidates.map((a) => (
                  <label key={a.name} className="check ss-tool">
                    <input type="checkbox" checked={form.members.includes(a.name)} onChange={() => toggleMember(a.name)} />
                    <span>
                      <strong>{a.name}</strong> <span className="tag">{a.capability}</span> <span className="tag">{modelLabel(a.model)}</span>
                    </span>
                  </label>
                ))}
                {missing.map((m) => (
                  <label key={m} className="check ss-tool">
                    <input type="checkbox" checked onChange={() => toggleMember(m)} />
                    <span><strong>{m}</strong> <span className="tag">không tìm thấy</span></span>
                  </label>
                ))}
              </div>
            </fieldset>

            <label className="ss-field ss-narrow">
              <span>Số vòng sửa tối đa</span>
              <input type="number" min={1} max={10} value={form.rounds} onChange={(e) => setForm((f) => ({ ...f, rounds: e.target.value }))} />
            </label>

            <div className="ss-preview" aria-label="Xem trước đội hình">
              <strong>Đội hình: </strong>
              Lead: {form.lead || "(chưa chọn)"} → thành viên: {form.members.length > 0 ? form.members.map(describeMember).join(", ") : "(chưa có)"}
            </div>
            {hints.length > 0 && (
              <ul className="warn ss-warnings" role="note">
                {hints.map((h, i) => <li key={i}>{h}</li>)}
              </ul>
            )}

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
                  title={inUse ? `Đang dùng ở project: ${usedNames}. Gỡ khỏi project trước khi xoá.` : undefined}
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
