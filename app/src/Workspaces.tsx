import { useEffect, useRef, useState } from "react";
import { api, type MergeCheck, type Verdict, type WorkspaceDiff, type WorkspaceView } from "./api";
import { Patch } from "./Patch";
import { askConfirm } from "./confirm";

const STATUS: Record<WorkspaceView["status"], string> = {
  open: "đang làm",
  ready: "chờ bạn duyệt",
  merged: "đã merge",
  discarded: "đã huỷ",
};
const MODE: Record<WorkspaceView["mode"], string> = { worktree: "nhánh riêng", direct: "sửa trực tiếp" };
const MAX_LISTED = 30;

/** Liệt kê tối đa MAX_LISTED tệp, phần còn lại gộp thành một dòng. */
function listFiles(files: string[]): string {
  const shown = files.slice(0, MAX_LISTED).map((f) => `  ${f}`);
  if (files.length > MAX_LISTED) shown.push(`  … và ${files.length - MAX_LISTED} tệp nữa`);
  return shown.join("\n");
}

function VerdictLine({ label, v, pass, fail }: { label: string; v: Verdict | null; pass: string; fail: string }) {
  if (!v) return <li><strong>{label}:</strong> <span className="muted">chưa có kết quả</span></li>;
  return (
    <li>
      <strong>{label}:</strong>{" "}
      <span className={`badge ${v.passed ? "gate-ok" : "gate-bad"}`}>{v.passed ? pass : fail}</span>{" "}
      <span className="muted">{v.current ? "áp dụng cho bản hiện tại" : "cũ, code đã đổi sau đó"}</span>
      {v.summary && <div className="verdict-summary">{v.summary}</div>}
      <div className="muted">
        {v.agent}{v.command ? <> · <code>{v.command}</code></> : null} · {v.at}
      </div>
    </li>
  );
}

export function Workspaces({
  items,
  onChanged,
  onFollowUp,
  onShowFiles,
  teamLabel,
}: {
  /** Mở cây tệp của worktree việc này. */
  onShowFiles: (workspaceId: string) => void;
  items: WorkspaceView[];
  /** Tên team của một việc (NULL là team mặc định của project). */
  teamLabel: (teamTemplate: string | null) => string;
  onChanged: () => void;
  /** Giao lead làm tiếp trên việc này với phản hồi của người dùng. */
  onFollowUp: (workspace: string, feedback: string) => Promise<void>;
}) {
  const [openId, setOpenId] = useState<string | null>(null);
  const [feedback, setFeedback] = useState("");
  const [diff, setDiff] = useState<WorkspaceDiff | null>(null);
  const [check, setCheck] = useState<MergeCheck | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const msgRef = useRef<HTMLParagraphElement>(null);
  const current = items.find((w) => w.id === openId) ?? null;
  const active = !!current && (current.status === "open" || current.status === "ready");
  const isDirect = current?.mode === "direct";
  const conflictKey = current?.conflict_files?.join("\n") ?? "";

  // Đổi việc đang mở thì bỏ thông báo cũ; làm mới danh sách sau thao tác thì giữ lại.
  useEffect(() => setMsg(null), [openId]);

  useEffect(() => {
    setDiff(null);
    if (!current || !active) return;
    let stale = false;
    api.workspaceDiff(current.id).then((d) => { if (!stale) setDiff(d); }).catch((e) => { if (!stale) setMsg(String(e)); });
    return () => { stale = true; };
  }, [openId, current?.updated_at]);

  // Kiểm tra trước khi merge: khi mở việc và mỗi khi việc đổi (sau cập nhật, huỷ cập nhật, lượt chạy xong).
  async function loadCheck(id: string, isStale: () => boolean = () => false) {
    try {
      const c = await api.checkMerge(id);
      if (!isStale()) setCheck(c);
    } catch (e) {
      if (!isStale()) setCheck({ state: "unknown", files: [], error: String(e) });
    }
  }
  useEffect(() => {
    setCheck(null);
    if (!current || !active || isDirect) return;
    let stale = false;
    loadCheck(current.id, () => stale);
    return () => { stale = true; };
  }, [openId, current?.updated_at, current?.status, current?.running, conflictKey]);

  // Sau mỗi thao tác, đưa focus vào dòng thông báo để trình đọc màn hình đọc kết quả.
  useEffect(() => {
    if (msg) msgRef.current?.focus();
  }, [msg]);

  /** Chạy một thao tác: khoá nút, báo lỗi/kết quả tại chỗ, làm mới danh sách và kiểm tra merge. */
  async function run(action: () => Promise<string>) {
    if (!current) return;
    const id = current.id;
    setBusy(true);
    setMsg(null);
    try {
      setMsg(await action());
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy(false);
      onChanged();
      if (!isDirect) loadCheck(id);
    }
  }

  async function merge(force: boolean) {
    if (!current) return;
    const base = current.base_branch;
    const question = force
      ? `Việc chưa qua cổng kiểm tra:\n${current.gate.missing.map((m) => `- ${m}`).join("\n") || "- (không rõ)"}\n\nVẫn merge nhánh ${current.branch} vào ${base}?`
      : `Merge nhánh ${current.branch} vào ${base} trong repo của bạn?`;
    if (!(await askConfirm(question, { okLabel: force ? "Merge dù chưa qua cổng" : "Merge", cancelLabel: "Thôi" }))) return;
    await run(async () => {
      const w = await api.mergeWorkspace(current.id, force);
      const done = `Đã merge vào ${w.base_branch} (commit ${w.merge_commit}). Chưa push.`;
      return w.cleanup_pending ? `${done} Chưa dọn được thư mục việc; bấm Dọn lại.` : done;
    });
  }

  async function sync() {
    if (!current) return;
    const id = current.id;
    const base = current.base_branch;
    await run(async () => {
      const r = await api.syncWorkspace(id);
      if (r.state === "up_to_date") return `Đã mới nhất so với ${base}.`;
      if (r.state === "merged") return `Đã cập nhật từ ${base}, team đang kiểm lại.`;
      return `Có xung đột ở: ${r.files.join(", ")}; team đang gỡ.`;
    });
  }

  async function abortSync() {
    if (!current) return;
    const base = current.base_branch;
    if (!(await askConfirm(`Huỷ lần cập nhật từ ${base}? Việc quay lại trạng thái trước khi cập nhật; phần team đã gỡ xung đột dở sẽ mất.`, { okLabel: "Huỷ cập nhật", cancelLabel: "Thôi" }))) return;
    await run(async () => {
      await api.abortSync(current.id);
      return "Đã huỷ cập nhật.";
    });
  }

  async function discard() {
    if (!current) return;
    let what: string;
    if (isDirect) {
      // Engine huỷ việc trực tiếp = dừng các lượt rồi bỏ thay đổi như "Bỏ thay đổi": cho người dùng thấy đúng tập tệp bị đụng.
      let changes;
      try {
        changes = await api.directChanges(current.id);
      } catch (e) {
        setMsg(String(e));
        return;
      }
      const restore = [...changes.modified, ...changes.deleted];
      const parts: string[] = [];
      if (restore.length) parts.push(`Các tệp sẽ được khôi phục về bản trước khi làm:\n${listFiles(restore)}`);
      if (changes.created.length) parts.push(`Các tệp việc này tạo ra sẽ bị xoá:\n${listFiles(changes.created)}`);
      if (!parts.length) parts.push("Không phát hiện thay đổi nào cần hoàn lại.");
      const live = current.running
        ? "\n\nDanh sách trên là tại thời điểm này và có thể tăng thêm cho tới khi các lượt đang chạy dừng hẳn (tệp việc tạo ra trong lúc đó cũng bị xoá)."
        : "";
      what = `Huỷ việc '${current.name}'? Các lượt đang chạy của việc sẽ bị dừng trước, rồi thay đổi của việc được bỏ đúng như "Bỏ thay đổi".\n\n${parts.join("\n\n")}${live}`;
    } else {
      what = `Huỷ việc '${current.name}'? Các lượt đang chạy sẽ bị dừng. Worktree và nhánh ${current.branch} sẽ bị xoá.`;
    }
    if (!(await askConfirm(what, { okLabel: "Huỷ việc", cancelLabel: "Thôi" }))) return;
    await run(async () => {
      const w = await api.discardWorkspace(current.id);
      return w.cleanup_pending ? "Đã huỷ việc. Chưa dọn được thư mục việc; bấm Dọn lại." : "Đã huỷ việc.";
    });
  }

  async function cleanup() {
    if (!current) return;
    await run(async () => {
      const w = await api.cleanupWorkspace(current.id);
      return w.cleanup_pending ? "Vẫn chưa dọn được; thử lại sau khi đóng chương trình đang dùng thư mục việc." : "Đã dọn xong.";
    });
  }

  async function resume() {
    if (!current) return;
    await run(async () => {
      await api.resumeWorkspace(current.id);
      return "Team đang làm tiếp.";
    });
  }

  async function commitDirect(force: boolean) {
    if (!current) return;
    const base = current.base_branch;
    if (force) {
      const q = `Việc chưa qua cổng kiểm tra:\n${current.gate.missing.map((m) => `- ${m}`).join("\n") || "- (không rõ)"}\n\nVẫn commit thay đổi lên ${base}?`;
      if (!(await askConfirm(q, { okLabel: "Commit dù chưa qua cổng", cancelLabel: "Thôi" }))) return;
    }
    await run(async () => {
      const w = await api.commitDirect(current.id, force);
      return `Đã commit lên ${w.base_branch} (commit ${w.merge_commit}). Chưa push.`;
    });
  }

  async function revertDirect() {
    if (!current) return;
    const id = current.id;
    let changes;
    try {
      changes = await api.directChanges(id);
    } catch (e) {
      setMsg(String(e));
      return;
    }
    const restore = [...changes.modified, ...changes.deleted];
    const parts: string[] = [];
    if (restore.length) parts.push(`Các tệp sẽ được khôi phục về bản trước khi làm:\n${listFiles(restore)}`);
    if (changes.created.length) parts.push(`Các tệp việc này tạo ra sẽ bị xoá:\n${listFiles(changes.created)}`);
    if (!parts.length) parts.push("Không phát hiện thay đổi nào cần hoàn lại.");
    if (!(await askConfirm(`Bỏ thay đổi của việc '${current.name}'?\n\n${parts.join("\n\n")}`, { okLabel: "Bỏ thay đổi", cancelLabel: "Thôi" }))) return;
    await run(async () => {
      await api.revertDirect(id);
      return "Đã bỏ thay đổi.";
    });
  }

  if (items.length === 0) {
    return <p className="muted">Chưa có việc nào. Chat với lead và duyệt kế hoạch; team sẽ tạo việc (nhánh riêng hoặc sửa trực tiếp).</p>;
  }

  const base = current?.base_branch ?? "";
  const hasDiff = !!diff && !!diff.stat;
  const canNormal = !!current && current.status === "ready" && current.gate.ok && !current.running;
  const showForce = !!current && active && !canNormal && hasDiff;
  const forceDisabled = busy || !current || current.running;

  return (
    <>
      <ul className="ws-list">
        {items.map((w) => (
          <li key={w.id} className={w.id === openId ? "active" : ""} onClick={() => setOpenId(w.id === openId ? null : w.id)}>
            <span className={`badge ${w.status}`}>{STATUS[w.status]}</span>
            <strong>{w.name}</strong>
            <span className="tag">{teamLabel(w.team_template)}</span>
            <span className="tag">{MODE[w.mode]}</span>
            {w.running && <span className="tag running">đang chạy</span>}
            {w.conflict_files && <span className="tag conflict">xung đột</span>}
            {w.cleanup_pending && <span className="tag conflict">chưa dọn xong</span>}
            {(w.status === "open" || w.status === "ready") && (
              <span className={`tag ${w.gate.ok ? "gate-ok" : "gate-warn"}`}>{w.gate.ok ? "đã qua cổng" : "chưa qua cổng"}</span>
            )}
            {w.mode === "worktree" && <span className="muted"> {w.branch}</span>}
          </li>
        ))}
      </ul>
      {current && (
        <div className="ws-detail">
          {current.summary && <p className="summary">{current.summary}</p>}

          {isDirect && current.running && (
            <p className="warn" role="status">Đang sửa trực tiếp trong repo của bạn — đừng sửa repo lúc này.</p>
          )}

          {active && (
            <section className="gate" aria-label="Cổng kiểm tra">
              <h4>Cổng kiểm tra: {current.gate.ok ? "đã qua" : "chưa qua"}</h4>
              <ul>
                {current.gate.test_required
                  ? <VerdictLine label="Test" v={current.gate.test} pass="QUA" fail="HỎNG" />
                  : <li><strong>Test:</strong> <span className="muted">Project chưa có lệnh test</span></li>}
                <VerdictLine label="Review" v={current.gate.review} pass="DUYỆT" fail="CẦN SỬA" />
              </ul>
              {!current.gate.ok && current.gate.missing.length > 0 && (
                <>
                  <p className="muted">Còn thiếu:</p>
                  <ul className="missing">{current.gate.missing.map((m, i) => <li key={i}>{m}</li>)}</ul>
                </>
              )}
            </section>
          )}

          {active && !isDirect && check && (
            <p className={`merge-check ${check.state}`}>
              {check.state === "clean" && `Merge sạch vào ${base}.`}
              {check.state === "conflict" && `Sẽ xung đột với ${base}: ${check.files.join(", ")}`}
              {check.state === "unknown" && `Không kiểm được: ${check.error ?? "không rõ lý do"}`}
              {check.state === "not_applicable" && "Không cần kiểm tra merge cho việc này."}
            </p>
          )}
          {current.conflict_files && (
            <p className="warn">Đang xung đột ở: {current.conflict_files.join(", ")}. Team đang gỡ; chờ team xong hoặc huỷ cập nhật.</p>
          )}

          <div className="row">
            {active && !isDirect && (
              <>
                <button onClick={sync} disabled={busy || current.running || !!current.conflict_files}
                  title={current.running ? "Chờ lượt đang chạy xong" : `Merge ${base} vào nhánh của việc này`}>
                  Cập nhật từ {base}
                </button>
                {current.conflict_files && (
                  <button onClick={abortSync} disabled={busy}>Huỷ cập nhật</button>
                )}
                {canNormal && (
                  <button className="primary" onClick={() => merge(false)} disabled={busy}>Merge vào {base}</button>
                )}
                {showForce && (
                  <button onClick={() => merge(true)} disabled={forceDisabled}
                    title={current.running ? "Chờ lượt đang chạy xong" : "Bỏ qua cổng kiểm tra"}>
                    Merge dù chưa qua cổng
                  </button>
                )}
                {!canNormal && !showForce && (
                  <button disabled title="Chờ team báo xong và có thay đổi">Merge vào {base}</button>
                )}
              </>
            )}
            {active && isDirect && (
              <>
                {canNormal && (
                  <button className="primary" onClick={() => commitDirect(false)} disabled={busy}>Commit lên {base}</button>
                )}
                {showForce && (
                  <button onClick={() => commitDirect(true)} disabled={forceDisabled}
                    title={current.running ? "Chờ lượt đang chạy xong" : "Bỏ qua cổng kiểm tra"}>
                    Commit dù chưa qua cổng
                  </button>
                )}
                {!canNormal && !showForce && (
                  <button disabled title="Chờ team báo xong và có thay đổi">Commit lên {base}</button>
                )}
                <button onClick={revertDirect} disabled={busy || current.running}
                  title={current.running ? "Chờ lượt đang chạy xong" : "Hoàn lại các thay đổi trong repo"}>
                  Bỏ thay đổi
                </button>
              </>
            )}
            {current.can_resume && (
              <button onClick={resume} disabled={busy || current.running}>Làm tiếp</button>
            )}
            {active && <button onClick={discard} disabled={busy}>Huỷ việc</button>}
            {current.cleanup_pending && (current.status === "merged" || current.status === "discarded") && (
              <button onClick={cleanup} disabled={busy}>Dọn lại</button>
            )}
            {active && !isDirect && (
              <button onClick={() => onShowFiles(current.id)} title="Mở cây tệp của worktree việc này">Xem cây tệp</button>
            )}
          </div>
          {msg && <p className="muted ws-msg" role="status" tabIndex={-1} ref={msgRef}>{msg}</p>}
          {active && (
            <div className="followup">
              <textarea
                rows={3}
                value={feedback}
                onChange={(e) => setFeedback(e.target.value)}
                placeholder="Chưa ưng? Ghi yêu cầu sửa thêm; lead sẽ đề xuất kế hoạch sửa trên đúng việc này trong khung chat…"
              />
              <button
                disabled={busy || !feedback.trim()}
                onClick={async () => {
                  setBusy(true);
                  try {
                    await onFollowUp(current.name, feedback.trim());
                    setFeedback("");
                  } catch (e) {
                    setMsg(String(e));
                  } finally {
                    setBusy(false);
                  }
                }}
              >
                Gửi cho lead
              </button>
            </div>
          )}
          {diff && (diff.stat ? (
            <>
              <pre className="stat">{diff.stat}</pre>
              <Patch text={diff.patch} />
              {diff.truncated && <p className="muted">Bản vá dài, đã bị cắt.</p>}
            </>
          ) : <p className="muted">Chưa có thay đổi nào.</p>)}
        </div>
      )}
    </>
  );
}
