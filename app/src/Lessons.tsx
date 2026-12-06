// Bài học của project: reviewer đề xuất sau mỗi lần review (chờ duyệt), người dùng duyệt/sửa/bỏ hoặc thêm tay.
// Bài đang dùng được đưa vào lời dặn của mọi vai. Lưu ở projects/<mã>.lessons.md; mỗi thao tác có hiệu lực ngay.
import { useCallback, useEffect, useRef, useState } from "react";
import { api, type Lesson, type LessonList } from "./api";
import { askConfirm } from "./confirm";

const MAX_ACTIVE = 30;
const MAX_LEN = 300;

interface Props {
  slug: string;
  /** Báo form đang có chữ chưa lưu (ô sửa dòng hoặc ô thêm). */
  onDirty?: (dirty: boolean) => void;
  /** Gọi sau mỗi thao tác thành công (để làm mới số bài chờ duyệt ở danh sách project). */
  onChanged?: () => void;
}

const oneLine = (s: string) => s.replace(/\s*[\r\n]+\s*/g, " ").trim();

export function Lessons({ slug, onDirty, onChanged }: Props) {
  const [data, setData] = useState<LessonList | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [edit, setEdit] = useState<{ id: string; text: string } | null>(null);
  const [addText, setAddText] = useState("");
  const heading = useRef<HTMLHeadingElement>(null);

  const load = useCallback(async () => {
    setLoadError(null);
    try {
      setData(await api.lessonsList(slug));
    } catch (e) {
      setLoadError(String(e));
    }
  }, [slug]);
  useEffect(() => { void load(); }, [load]);

  const original = edit && data ? [...data.pending, ...data.active].find((l) => l.id === edit.id)?.text : undefined;
  const dirty = addText.trim() !== "" || (!!edit && original !== undefined && oneLine(edit.text) !== original);
  const dirtyRef = useRef(onDirty);
  dirtyRef.current = onDirty;
  useEffect(() => { dirtyRef.current?.(dirty); }, [dirty]);
  useEffect(() => () => dirtyRef.current?.(false), []);

  /** Chạy một thao tác; lỗi "đã đổi" thì tải lại danh sách. Trả true nếu thành công. */
  async function run(fn: () => Promise<unknown>): Promise<boolean> {
    setBusy(true);
    setActionError(null);
    try {
      await fn();
      await load();
      onChanged?.();
      return true;
    } catch (e) {
      const msg = String(e);
      setActionError(msg);
      if (msg.includes("đã đổi")) {
        setEdit(null);
        await load();
      }
      return false;
    } finally {
      setBusy(false);
    }
  }

  async function save() {
    if (!edit) return;
    const text = oneLine(edit.text);
    if (await run(() => api.lessonsUpdate(slug, edit.id, text))) setEdit(null);
  }

  async function add() {
    if (await run(() => api.lessonsAdd(slug, oneLine(addText)))) setAddText("");
  }

  async function remove(l: Lesson, pending: boolean) {
    if (!pending && !(await askConfirm(`Xoá bài học này? Reviewer sẽ không đề xuất lại.\n\n${l.text}`, { okLabel: "Xoá bài học", cancelLabel: "Thôi" }))) return;
    if (edit?.id === l.id) setEdit(null);
    await run(() => api.lessonsDelete(slug, l.id));
    heading.current?.focus();
  }

  const editLen = edit ? oneLine(edit.text).length : 0;
  const editInvalid = !edit ? null : editLen === 0 ? "Bài học không được để trống." : editLen > MAX_LEN ? `Tối đa ${MAX_LEN} ký tự (đang ${editLen}).` : null;
  const addLen = oneLine(addText).length;
  const activeCount = data?.active.length ?? 0;
  const addInvalid = addLen > MAX_LEN ? `Tối đa ${MAX_LEN} ký tự (đang ${addLen}).` : activeCount >= MAX_ACTIVE ? `Đã đủ ${MAX_ACTIVE} bài đang dùng: xoá bớt trước khi thêm.` : null;

  function row(l: Lesson, pending: boolean) {
    const editing = edit?.id === l.id;
    return (
      <li key={l.id} className="lesson-row">
        {editing ? (
          <>
            <textarea
              rows={2}
              aria-label="Nội dung bài học"
              value={edit.text}
              maxLength={MAX_LEN * 2}
              onChange={(e) => setEdit({ id: l.id, text: e.target.value })}
              autoFocus
            />
            {editInvalid && <small className="error" role="alert">{editInvalid}</small>}
            <div className="row">
              <button type="button" className="primary" disabled={busy || !!editInvalid} onClick={save}>Lưu</button>
              <button type="button" disabled={busy} onClick={() => setEdit(null)}>Huỷ</button>
            </div>
          </>
        ) : (
          <>
            <span className="lesson-text">{l.text}</span>
            {l.source && <small className="muted"> · {l.source}</small>}
            <div className="row lesson-actions">
              {pending && <button type="button" className="primary" aria-label={`Duyệt bài học: ${l.text}`} disabled={busy || activeCount >= MAX_ACTIVE} onClick={() => run(() => api.lessonsApprove(slug, l.id))}>Duyệt</button>}
              <button type="button" aria-label={`Sửa bài học: ${l.text}`} disabled={busy} onClick={() => setEdit({ id: l.id, text: l.text })}>Sửa</button>
              <button type="button" className="stop" aria-label={`${pending ? "Bỏ" : "Xoá"} bài học: ${l.text}`} disabled={busy} title="Reviewer sẽ không đề xuất lại" onClick={() => remove(l, pending)}>{pending ? "Bỏ" : "Xoá"}</button>
            </div>
          </>
        )}
      </li>
    );
  }

  const empty = data && data.active.length === 0 && data.pending.length === 0;

  return (
    <div className="lessons">
      <h3 ref={heading} tabIndex={-1} className="mcp-h">Bài học của project</h3>
      <p className="muted">Bài học đang dùng được đưa vào lời dặn của mọi vai. Mỗi thao tác có hiệu lực ngay, không cần bấm Lưu.</p>
      {data === null && !loadError && <p className="muted" role="status">Đang đọc…</p>}
      {loadError && (
        <div>
          <p className="error" role="alert">{loadError}</p>
          <button type="button" onClick={load}>Thử lại</button>
        </div>
      )}
      {actionError && <p className="error" role="alert">{actionError}</p>}
      {empty && <p className="muted">Chưa có bài học nào. Reviewer sẽ đề xuất sau mỗi lần review, hoặc thêm tay.</p>}
      {data && data.pending.length > 0 && (
        <section aria-label="Bài học chờ duyệt">
          <h4>Chờ duyệt ({data.pending.length})</h4>
          <ul className="lesson-list">{data.pending.map((l) => row(l, true))}</ul>
        </section>
      )}
      {data && data.active.length > 0 && (
        <section aria-label="Bài học đang dùng">
          <h4>Đang dùng ({data.active.length}/{MAX_ACTIVE})</h4>
          <ul className="lesson-list">{data.active.map((l) => row(l, false))}</ul>
        </section>
      )}
      {data && (
        <div className="field lesson-add">
          <label>
            <span>Thêm bài học</span>
            <input
              value={addText}
              placeholder="Một dòng, ví dụ: Test viết bằng node:test trong thư mục test/"
              onChange={(e) => setAddText(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter" && addLen > 0 && !addInvalid && !busy) { e.preventDefault(); void add(); } }}
            />
          </label>
          <small className={addInvalid ? "error" : "muted"}>{addInvalid ?? `Một dòng, tối đa ${MAX_LEN} ký tự; thêm thẳng vào Đang dùng.`}</small>
          <div className="row">
            <button type="button" disabled={busy || addLen === 0 || !!addInvalid} onClick={add}>Thêm</button>
          </div>
        </div>
      )}
    </div>
  );
}
