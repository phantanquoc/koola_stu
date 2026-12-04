import { useEffect, useState } from "react";
import { api, type WorkspaceDiff, type WorkspaceRow } from "./api";

const STATUS: Record<WorkspaceRow["status"], string> = {
  open: "đang làm",
  ready: "chờ bạn duyệt",
  merged: "đã merge",
  discarded: "đã huỷ",
};

function Patch({ text }: { text: string }) {
  return (
    <pre className="patch">
      {text.split("\n").map((line, i) => {
        const cls = line.startsWith("+++") || line.startsWith("---") ? "meta"
          : line.startsWith("+") ? "add"
          : line.startsWith("-") ? "del"
          : line.startsWith("@@") || line.startsWith("diff ") ? "meta" : "";
        return <span key={i} className={cls}>{line}{"\n"}</span>;
      })}
    </pre>
  );
}

export function Workspaces({
  items,
  onChanged,
  onFollowUp,
}: {
  items: WorkspaceRow[];
  onChanged: () => void;
  /** Giao lead làm tiếp trên việc này với phản hồi của người dùng. */
  onFollowUp: (workspace: string, feedback: string) => Promise<void>;
}) {
  const [openId, setOpenId] = useState<string | null>(null);
  const [feedback, setFeedback] = useState("");
  const [diff, setDiff] = useState<WorkspaceDiff | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const current = items.find((w) => w.id === openId) ?? null;

  useEffect(() => {
    setDiff(null);
    setMsg(null);
    if (!current || current.status === "merged" || current.status === "discarded") return;
    api.workspaceDiff(current.id).then(setDiff).catch((e) => setMsg(String(e)));
  }, [openId, current?.updated_at]);

  async function act(kind: "merge" | "discard") {
    if (!current) return;
    const question = kind === "merge"
      ? `Merge nhánh ${current.branch} vào ${current.base_branch} trong repo của bạn?`
      : `Huỷ việc '${current.name}'? Worktree và nhánh ${current.branch} sẽ bị xoá.`;
    if (!window.confirm(question)) return;
    setBusy(true);
    setMsg(null);
    try {
      const w = kind === "merge" ? await api.mergeWorkspace(current.id) : await api.discardWorkspace(current.id);
      setMsg(kind === "merge" ? `Đã merge vào ${w.base_branch} (commit ${w.merge_commit}). Chưa push.` : "Đã huỷ việc.");
      onChanged();
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy(false);
    }
  }

  if (items.length === 0) {
    return <p className="muted">Chưa có việc nào. Giao yêu cầu cho lead ở tab Chạy; lead sẽ tạo việc và nhánh riêng.</p>;
  }

  return (
    <>
      <ul className="ws-list">
        {items.map((w) => (
          <li key={w.id} className={w.id === openId ? "active" : ""} onClick={() => setOpenId(w.id === openId ? null : w.id)}>
            <span className={`badge ${w.status}`}>{STATUS[w.status]}</span>
            <strong>{w.name}</strong>
            <span className="muted"> {w.branch}</span>
          </li>
        ))}
      </ul>
      {current && (
        <div className="ws-detail">
          {current.summary && <p className="summary">{current.summary}</p>}
          {(current.status === "open" || current.status === "ready") && (
            <div className="row">
              <button onClick={() => act("merge")} disabled={busy || current.status !== "ready"}
                title={current.status !== "ready" ? "Chờ lead báo xong (request_merge) rồi mới merge" : ""}>
                Merge vào {current.base_branch}
              </button>
              <button onClick={() => act("discard")} disabled={busy}>Huỷ việc</button>
            </div>
          )}
          {msg && <p className="muted">{msg}</p>}
          {(current.status === "open" || current.status === "ready") && (
            <div className="followup">
              <textarea
                rows={3}
                value={feedback}
                onChange={(e) => setFeedback(e.target.value)}
                placeholder="Chưa ưng? Ghi yêu cầu sửa thêm; lead sẽ làm tiếp trên đúng nhánh này…"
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
                Giao lead sửa tiếp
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
