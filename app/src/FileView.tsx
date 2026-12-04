// Xem một tệp trong cột giữa (chỉ đọc): nội dung hoặc bản vá so với mốc so sánh của gốc.

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, type FileChange, type FileContent, type FileDiff, type FileRoot, type FileStat } from "./api";
import { rootKey, toRootRef, useWindowActive } from "./FileTree";
import { Patch } from "./Patch";

/** Hỏi stat (không chạy git) mỗi 2 giây. */
const POLL_MS = 2000;
/**
 * Trạng thái git (file_status) chỉ gọi khi mở tab, khi bấm ⟳, khi stat đổi (size/mtime/tồn tại),
 * và định kỳ chậm mỗi 10 giây để bắt các thay đổi không đụng tới tệp (ví dụ commit làm tệp hết "đã sửa").
 */
const STATUS_MS = 10_000;

export interface OpenFile {
  /** Mã project sở hữu tab này. */
  project: string;
  key: string;
  root: FileRoot;
  rel: string;
}

export const fileKey = (root: FileRoot, rel: string) => `${rootKey(root)}|${rel}`;

type Mode = "content" | "diff";

function badgeText(c: FileChange): string {
  const a = c.added !== null && c.added > 0 ? ` +${c.added}` : "";
  const r = c.removed !== null && c.removed > 0 ? ` −${c.removed}` : "";
  const word = c.status === "added" ? "mới" : c.status === "modified" ? "đã sửa" : "đã xoá";
  return `${word}${a}${r}`;
}

const sameChange = (a: FileChange | null, b: FileChange | null) =>
  a === b || (!!a && !!b && a.path === b.path && a.status === b.status && a.added === b.added && a.removed === b.removed && a.dir === b.dir);
const statKeyOf = (s: FileStat) => `${s.exists}|${s.is_dir}|${s.size ?? ""}|${s.mtime_ms ?? ""}`;
const sameContent = (a: FileContent | null, b: FileContent) =>
  !!a && a.path === b.path && a.size === b.size && a.mtime_ms === b.mtime_ms && a.kind === b.kind && a.truncated === b.truncated && a.text === b.text;
const sameDiff = (a: FileDiff | null, b: FileDiff) => !!a && a.patch === b.patch && a.truncated === b.truncated;

export function FileView({ file, tabs, labelledBy }: { file: OpenFile; tabs: ReactNode; labelledBy?: string }) {
  const { project } = file;
  const { root, rel } = file;
  const ref = useMemo(() => toRootRef(project, root), [project, root]);
  const winActive = useWindowActive();

  const [stat, setStat] = useState<FileStat | null>(null);
  const [change, setChange] = useState<FileChange | null>(null);
  const [ignored, setIgnored] = useState(false);
  const [gone, setGone] = useState(false);
  const [content, setContent] = useState<FileContent | null>(null);
  const [diff, setDiff] = useState<FileDiff | null>(null);
  const [contentErr, setContentErr] = useState<string | null>(null);
  const [diffErr, setDiffErr] = useState<string | null>(null);
  const [pref, setPref] = useState<Mode | null>(null);
  const [msg, setMsg] = useState<{ text: string; error: boolean } | null>(null);

  const deleted = change?.status === "deleted";
  const mode: Mode = deleted ? "diff" : change && root.has_base ? pref ?? "content" : "content";

  // Vòng đọc định kỳ giữ closure cũ nên cần bản mới nhất của các giá trị này.
  const prefRef = useRef(pref);
  prefRef.current = pref;
  const changeRef = useRef<FileChange | null>(null);
  const statKeyRef = useRef<string | null>(null);
  const lastStatusAt = useRef(0);
  const statusDone = useRef(false);
  // Một lượt làm mới tại một thời điểm; yêu cầu bắt buộc thêm trong lúc đang chạy gộp thành đúng một lượt nữa.
  const busy = useRef(false);
  const pending = useRef(false);
  const seq = useRef(0);
  const sig = useRef<string | null>(null);
  const contentSig = useRef<string | null>(null);
  const diffSig = useRef<string | null>(null);
  const contentSeq = useRef(0);
  const diffSeq = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const alive = useRef(true);

  async function ensureLoaded(m: Mode, force: boolean) {
    const s = sig.current;
    if (s === null) return;
    if (m === "content") {
      if (!force && contentSig.current === s) return;
      contentSig.current = s;
      const my = ++contentSeq.current;
      setContentErr((p) => (p === null ? p : null));
      try {
        const c = await api.readFile(ref, rel);
        if (alive.current && my === contentSeq.current) setContent((p) => (sameContent(p, c) ? p : c));
      } catch (e) {
        if (alive.current && my === contentSeq.current) setContentErr(String(e));
      }
    } else {
      if (!force && diffSig.current === s) return;
      diffSig.current = s;
      const my = ++diffSeq.current;
      setDiffErr((p) => (p === null ? p : null));
      try {
        const d = await api.fileDiff(ref, rel);
        if (alive.current && my === diffSeq.current) setDiff((p) => (sameDiff(p, d) ? p : d));
      } catch (e) {
        if (alive.current && my === diffSeq.current) setDiffErr(String(e));
      }
    }
  }

  async function once(force: boolean) {
    const my = ++seq.current;
    const stale = () => !alive.current || my !== seq.current;
    let s: FileStat;
    try {
      s = await api.statFile(ref, rel);
    } catch {
      // Gốc đã biến mất (việc đã đóng): tệp không còn, dù trước đó là tệp "đã xoá".
      if (!stale()) setGone(true);
      return;
    }
    if (stale()) return;
    const statKey = statKeyOf(s);
    const statChanged = statKey !== statKeyRef.current;
    if (statChanged) {
      statKeyRef.current = statKey;
      setStat(s);
    }
    let ch = changeRef.current;
    const due = force || statChanged || !statusDone.current || Date.now() - lastStatusAt.current >= STATUS_MS;
    if (due) {
      if (root.has_base) {
        try {
          const fs = await api.fileStatus(ref, rel);
          if (stale()) return;
          if (!fs.git_error) {
            ch = fs.change;
            changeRef.current = ch;
            setChange((p) => (sameChange(p, ch) ? p : ch));
            const ig = !fs.change && fs.ignored;
            setIgnored((p) => (p === ig ? p : ig));
          }
        } catch {
          if (!stale()) setGone(true);
          return;
        }
      }
      statusDone.current = true;
      lastStatusAt.current = Date.now();
    }
    const isDeleted = ch?.status === "deleted";
    // Tệp "đã xoá" mà gốc còn thì vẫn xem bản vá.
    const goneNow = (!s.exists || s.is_dir) && !isDeleted;
    setGone(goneNow);
    if (goneNow) return;
    sig.current = `${statKey}|${ch ? `${ch.status}${ch.added}${ch.removed}` : ""}`;
    await ensureLoaded(isDeleted ? "diff" : ch && root.has_base ? prefRef.current ?? "content" : "content", force);
  }

  async function refresh(force: boolean) {
    if (busy.current) {
      if (force) pending.current = true;
      return;
    }
    busy.current = true;
    try {
      let f = force;
      do {
        pending.current = false;
        await once(f);
        f = true;
      } while (pending.current && alive.current);
    } finally {
      busy.current = false;
    }
  }

  useEffect(() => {
    alive.current = true;
    refresh(true);
    return () => {
      alive.current = false;
      if (timer.current) clearTimeout(timer.current);
    };
  }, []);

  useEffect(() => {
    if (!winActive) return;
    refresh(false);
    const id = setInterval(() => refresh(false), POLL_MS);
    return () => clearInterval(id);
  }, [winActive]);

  // Đổi chế độ xem (hoặc tệp chuyển trạng thái) thì nạp phần còn thiếu.
  useEffect(() => {
    ensureLoaded(mode, false);
  }, [mode]);

  // Tách dòng và cột số dòng chỉ khi nội dung đổi (không tách lại mỗi lần render/poll).
  const code = useMemo(() => {
    if (!content || content.kind === "binary") return null;
    const text = content.text ?? "";
    if (text === "") return { empty: true, gutter: "", src: "" };
    const lines = text.split("\n");
    if (lines[lines.length - 1] === "") lines.pop();
    return { empty: false, gutter: lines.map((_, i) => i + 1).join("\n"), src: lines.join("\n") };
  }, [content]);

  function flash(text: string, error = false) {
    setMsg({ text, error });
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => setMsg(null), error ? 6000 : 1800);
  }

  async function copyPath() {
    const abs = stat?.path ?? content?.path ?? null;
    if (!abs) {
      flash("Chưa biết đường dẫn tuyệt đối của tệp.", true);
      return;
    }
    try {
      await navigator.clipboard.writeText(abs);
      flash("Đã chép");
    } catch (e) {
      flash(`Không chép được: ${String(e)}`, true);
    }
  }

  async function reveal() {
    try {
      await api.revealFile(ref, rel);
    } catch (e) {
      flash(String(e), true);
    }
  }

  const badge = root.has_base ? (change ? badgeText(change) : ignored ? "bị gitignore" : null) : null;
  const badgeCls = change ? change.status : ignored ? "ignored" : "";

  function body() {
    if (gone) return <p className="muted fv-msg">Tệp không còn (đã bị xoá hoặc việc đã merge/huỷ).</p>;
    if (mode === "diff") {
      if (diffErr) return <p className="error fv-msg">{diffErr} <button className="link" onClick={() => ensureLoaded("diff", true)}>Thử lại</button></p>;
      if (!diff) return <p className="muted fv-msg">Đang đọc…</p>;
      return (
        <div className="fv-diff">
          {diff.patch.trim() === "" ? <p className="muted fv-msg">Không có thay đổi</p> : <Patch text={diff.patch} />}
          {diff.truncated && <p className="muted fv-msg">Bản vá dài, đã bị cắt.</p>}
        </div>
      );
    }
    if (contentErr) return <p className="error fv-msg">{contentErr} <button className="link" onClick={() => ensureLoaded("content", true)}>Thử lại</button></p>;
    if (!content) return <p className="muted fv-msg">Đang đọc…</p>;
    if (content.kind === "binary") {
      return <p className="muted fv-msg">Tệp nhị phân ({(content.size / 1024).toFixed(1)} KB), không hiển thị.</p>;
    }
    if (!code || code.empty) return <p className="muted fv-msg">(tệp trống)</p>;
    return (
      <>
        {content.truncated && <p className="muted fv-msg">Tệp lớn hơn 1 MB, chỉ hiện 1 MB đầu.</p>}
        <div className="fv-code" tabIndex={0} aria-label={`Nội dung ${rel}`}>
          <pre className="fv-gutter" aria-hidden="true">{code.gutter}</pre>
          <pre className="fv-src">{code.src}</pre>
        </div>
      </>
    );
  }

  return (
    <section className="chat fileview">
      {tabs}
      <div className="fv-panel" role={labelledBy ? "tabpanel" : undefined} id={labelledBy ? "panel-file" : undefined} aria-labelledby={labelledBy}>
        <div className="fv-head">
          <div className="fv-path">
            <strong className="selectable">{rel}</strong>
            <span className="muted">{root.label}</span>
            {badge && <span className={`badge fv-badge ${badgeCls}`}>{badge}</span>}
          </div>
          <div className="fv-actions">
            {change && root.has_base && !deleted && (
              <div className="fv-modes" role="group" aria-label="Kiểu xem">
                <button aria-pressed={mode === "content"} className={mode === "content" ? "on" : ""} onClick={() => setPref("content")}>Nội dung</button>
                <button aria-pressed={mode === "diff"} className={mode === "diff" ? "on" : ""} onClick={() => setPref("diff")}>Thay đổi</button>
              </div>
            )}
            {deleted && (
              <div className="fv-modes" role="group" aria-label="Kiểu xem">
                <button aria-pressed="true" className="on">Thay đổi</button>
              </div>
            )}
            <button aria-label="Đọc lại" title="Đọc lại" onClick={() => refresh(true)}>⟳</button>
            <button onClick={reveal} disabled={gone}>Hiện trong Explorer</button>
            <button onClick={copyPath} disabled={gone}>Chép đường dẫn</button>
            {msg && <span className={msg.error ? "error" : "muted"} role="status">{msg.text}</span>}
          </div>
        </div>
        <div className="fv-body">{body()}</div>
      </div>
    </section>
  );
}
