// Chat với leader bot: trao đổi → lead đề xuất kế hoạch → bạn duyệt → team chạy.

import { useEffect, useImperativeHandle, useRef, useState, type KeyboardEvent, type ReactNode, type Ref } from "react";
import { api, type ConversationDetail, type ConversationRow, type PlanRow, type ProjectView, type RunEvent, type TeamTemplate, type TurnRow, type WorkspaceMode, type WorkspaceView } from "./api";
import { describe, eventKey, mergeEvents } from "./events";

export interface ChatHandle {
  /**
   * Gửi một tin vào hội thoại đang mở; chưa có hội thoại thì tạo mới.
   * Có `teamSlug` mà hội thoại đang mở thuộc team khác thì mở hội thoại mới với team đó.
   */
  send: (text: string, teamSlug?: string) => Promise<void>;
}

export interface ChatProps {
  project: ProjectView;
  templates: TeamTemplate[];
  /** Hiện ở đầu thanh bên (menu project). */
  sidebarTop?: ReactNode;
  /** Ghim ở đáy thanh bên (nút Cài đặt). */
  sidebarBottom?: ReactNode;
  /** Team đang hiển thị (hội thoại đang mở, hoặc team sẽ dùng cho hội thoại mới). */
  onActiveTeam?: (teamSlug: string) => void;
  /** Hiện ở đầu cột giữa (thanh tab Chat / tệp đang mở). */
  centerTop?: ReactNode;
  /** Ẩn cột chat khi một tab tệp đang được xem; vẫn giữ mounted để lượt đang chạy không bị gián đoạn. */
  hidden?: boolean;
  /** Mã tab Chat (khi có thanh tab): phần thân chat trở thành tabpanel do tab đó điều khiển. */
  panelLabelledBy?: string;
  /** Các việc của project (App đã tải): để thẻ kế hoạch biết kế hoạch làm tiếp trên việc có sẵn. */
  workspaces?: WorkspaceView[];
  ref?: Ref<ChatHandle>;
}

const PLAN_STATUS: Record<PlanRow["status"], string> = { proposed: "chờ bạn duyệt", approved: "đã duyệt", superseded: "đã bị thay" };
const RISK: Record<PlanRow["body"]["risk_level"], string> = { low: "rủi ro thấp", medium: "rủi ro vừa", high: "rủi ro cao" };
const AUTONOMY: Record<number, string> = {
  1: "Nấc 1: bạn duyệt kế hoạch và bấm Merge",
  2: "Nấc 2: kế hoạch tự duyệt, bạn bấm Merge",
};

/** Bỏ các đoạn `..` trong đường dẫn để hiển thị gọn. */
export function shortPath(p: string): string {
  const out: string[] = [];
  for (const part of p.split(/[\\/]+/)) {
    if (part === "..") out.pop();
    else if (part && part !== ".") out.push(part);
  }
  return out.slice(-2).join("/");
}

function EventList({ events, lead }: { events: RunEvent[]; lead: string }) {
  return (
    <ol className="events">
      {events.map((ev) => {
        const text = describe(ev);
        if (!text) return null;
        const child = ev.agent !== lead;
        return (
          <li key={eventKey(ev)} className={`${ev.type}${child ? " child" : ""}`}>
            {child && <span className="who">{ev.agent}</span>}
            {text}
          </li>
        );
      })}
    </ol>
  );
}

function PlanCard({ plan, canApprove, canDirect, baseBranch, existing, error, onApprove }: {
  plan: PlanRow;
  canApprove: boolean;
  /** Sửa trực tiếp cần repo và team viết code (không phải team báo cáo). */
  canDirect: boolean;
  baseBranch: string;
  /** Việc đang mở/chờ merge trùng tên việc của kế hoạch: duyệt là làm tiếp trên việc đó, giữ nguyên chế độ của nó. */
  existing: WorkspaceView | null;
  /** Lỗi khi duyệt thẻ này; thẻ vẫn giữ nguyên để thử lại. */
  error: string | null;
  /** `null`: không chọn chế độ (làm tiếp trên việc có sẵn, engine dùng chế độ của việc). */
  onApprove: (mode: WorkspaceMode | null) => void;
}) {
  const [open, setOpen] = useState(plan.status !== "superseded");
  useEffect(() => setOpen(plan.status !== "superseded"), [plan.status]);
  const suggested: WorkspaceMode = plan.body.mode ?? "worktree";
  const [mode, setMode] = useState<WorkspaceMode>(suggested);
  useEffect(() => setMode(plan.body.mode ?? "worktree"), [plan.id, plan.body.mode]);
  const chosen: WorkspaceMode = canDirect ? mode : "worktree";
  const b = plan.body;
  const status = plan.status === "approved" && plan.approved_by === "auto" ? "tự duyệt" : PLAN_STATUS[plan.status];
  return (
    <div className={`plan-card ${plan.status}`}>
      <div className="plan-head" onClick={() => setOpen(!open)}>
        <span className="badge">Kế hoạch v{plan.version}</span>
        <strong>{b.title}</strong>
        <span className={`badge risk-${b.risk_level}`}>{RISK[b.risk_level]}</span>
        <span className={`badge plan-${plan.status}`}>{status}</span>
      </div>
      {open && (
        <div className="plan-body">
          <p>{b.goal}</p>
          <p className="muted">Việc <code>{b.workspace}</code> · nhánh <code>studio/{b.workspace}</code></p>
          <h4>Các bước</h4>
          <ol>{b.steps.map((s, i) => <li key={i}>{s}</li>)}</ol>
          {b.files.length > 0 && (
            <>
              <h4>File dự kiến sửa</h4>
              <ul className="files">{b.files.map((f) => <li key={f}><code>{f}</code></li>)}</ul>
            </>
          )}
          <h4>Tiêu chí nghiệm thu</h4>
          <ul className="criteria">{b.acceptance_criteria.map((c, i) => <li key={i}>{c}</li>)}</ul>
          {b.risks.length > 0 && (
            <>
              <h4>Rủi ro</h4>
              <ul>{b.risks.map((r, i) => <li key={i}>{r}</li>)}</ul>
            </>
          )}
          {plan.status === "proposed" && existing && (
            <>
              <p className="plan-existing">
                Làm tiếp trên việc có sẵn '{existing.name}' ({existing.mode === "direct" ? "Sửa trực tiếp" : "Nhánh riêng"})
              </p>
              <div className="row">
                <button className="primary" disabled={!canApprove} onClick={() => onApprove(null)}>Duyệt & chạy</button>
                <span className="muted">Muốn sửa thì gõ góp ý bên dưới, lead sẽ đề xuất bản mới.</span>
              </div>
              {error && <p className="error" role="alert">{error}</p>}
            </>
          )}
          {plan.status === "proposed" && !existing && (
            <>
              <fieldset className="plan-mode">
                <legend>Cách làm</legend>
                <label className={chosen === "worktree" ? "on" : ""}>
                  <input type="radio" name={`mode-${plan.id}`} checked={chosen === "worktree"} onChange={() => setMode("worktree")} />
                  <span>Nhánh riêng (an toàn, chạy song song được){suggested === "worktree" && " (lead gợi ý)"}</span>
                </label>
                <label className={chosen === "direct" ? "on" : ""}>
                  <input type="radio" name={`mode-${plan.id}`} checked={chosen === "direct"} disabled={!canDirect}
                    aria-describedby={`mode-direct-${plan.id}`} onChange={() => setMode("direct")} />
                  <span>Sửa trực tiếp trên {baseBranch} (nhanh, cho việc nhỏ){suggested === "direct" && " (lead gợi ý)"}</span>
                </label>
                <p className="muted" id={`mode-direct-${plan.id}`}>
                  {canDirect
                    ? `Agent sửa ngay trong repo của bạn, không tự commit; repo phải sạch và đang ở ${baseBranch}. Đừng sửa repo trong lúc việc chạy.`
                    : "Không dùng được: project không có repo hoặc team này chỉ viết báo cáo."}
                </p>
              </fieldset>
              <div className="row">
                <button className="primary" disabled={!canApprove} onClick={() => onApprove(chosen)}>Duyệt & chạy</button>
                <span className="muted">Muốn sửa thì gõ góp ý bên dưới, lead sẽ đề xuất bản mới.</span>
              </div>
              {error && <p className="error" role="alert">{error}</p>}
            </>
          )}
        </div>
      )}
    </div>
  );
}

/** Tooltip chi phí của lượt: tách lead và thành viên, báo số lượt không rõ chi phí. */
function costTitle(turn: TurnRow): string {
  const lead = turn.lead_cost_usd != null ? `$${turn.lead_cost_usd.toFixed(3)}` : "không rõ";
  const base = `lead ${lead} + thành viên $${turn.members_cost_usd.toFixed(3)}`;
  return turn.unknown_cost_runs > 0 ? `${base}; ${turn.unknown_cost_runs} lượt không rõ chi phí` : base;
}

function Turn({ turn, lead, live, running }: { turn: TurnRow; lead: string; live: RunEvent[]; running: boolean }) {
  const [showLog, setShowLog] = useState(false);
  const [log, setLog] = useState<RunEvent[] | null>(null);
  useEffect(() => {
    if (showLog && !log && !running) api.run(turn.id).then((d) => setLog(d?.events ?? [])).catch(() => setLog([]));
  }, [showLog, running]);

  return (
    <>
      {turn.turn === "chat"
        ? <div className="msg user">{turn.user_message}</div>
        : <div className="msg system">✔ {turn.user_message} · team bắt đầu làm</div>}
      <div className="msg lead">
        <div className="lead-name">{lead}</div>
        {running ? (
          <>
            <EventList events={live} lead={lead} />
            <span className="typing">đang làm…</span>
          </>
        ) : turn.status === "done" ? (
          <div className="text">{turn.result}</div>
        ) : (
          <div className="error">{turn.status === "cancelled" ? "Đã dừng." : `Lỗi: ${turn.error ?? "không rõ"}`}</div>
        )}
        {!running && (
          <div className="turn-foot">
            <button className="link" onClick={() => setShowLog(!showLog)}>{showLog ? "Ẩn hoạt động" : "Xem hoạt động"}</button>
            <span className="muted" title={costTitle(turn)}>{turn.unknown_cost_runs > 0 ? "≥ " : ""}${turn.team_cost_usd.toFixed(3)}</span>
          </div>
        )}
        {showLog && log && <EventList events={log} lead={lead} />}
      </div>
    </>
  );
}

export function Chat({ project, templates, sidebarTop, sidebarBottom, onActiveTeam, centerTop, hidden, panelLabelledBy, workspaces = [], ref }: ChatProps) {
  const [convs, setConvs] = useState<ConversationRow[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [newTeam, setNewTeam] = useState<string>(project.teams[0] ?? "");
  const [picking, setPicking] = useState(false);
  const [detail, setDetail] = useState<ConversationDetail | null>(null);
  const [live, setLive] = useState<RunEvent[]>([]);
  const [text, setText] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const [approveError, setApproveError] = useState<{ plan: string; text: string } | null>(null);
  const activeRef = useRef<string | null>(null);
  activeRef.current = activeId;
  const runningRef = useRef<string | null>(null);
  const family = useRef<Set<string>>(new Set());
  // Lượt đã bấm Dừng nhưng chưa kết thúc: runtime còn đang dừng nhẹ (có thể mất vài giây) và trả chi phí đã tiêu.
  const [stoppingId, setStoppingId] = useState<string | null>(null);
  const bottom = useRef<HTMLDivElement>(null);

  const running = detail?.turns.find((t) => t.status === "running") ?? null;

  const defaultTeam = project.teams[0] ?? "";
  const newTeamSlug = project.teams.includes(newTeam) ? newTeam : defaultTeam;
  const activeConv = (detail && detail.conversation.id === activeId ? detail.conversation : null) ?? convs.find((c) => c.id === activeId) ?? null;
  // Hội thoại đang mở hoặc (chưa có hội thoại) team sẽ dùng cho hội thoại mới; NULL là team mặc định.
  const teamSlug = activeConv ? activeConv.team_template ?? defaultTeam : newTeamSlug;
  const team = templates.find((t) => t.slug === teamSlug) ?? null;
  const lead = team?.lead ?? "lead";
  const removed = !!activeConv && !project.teams.includes(teamSlug);
  const nameOf = (slug: string) => templates.find((t) => t.slug === slug)?.name ?? slug;
  const leadRef = useRef(lead);
  leadRef.current = lead;

  useEffect(() => {
    onActiveTeam?.(teamSlug);
  }, [teamSlug, project.slug]);

  async function refreshConvs(selectFirst = false) {
    const list = await api.conversations(project.slug);
    setConvs(list);
    if (selectFirst && !activeRef.current) setActiveId(list[0]?.id ?? null);
  }

  async function loadDetail(id: string) {
    const d = await api.conversation(id);
    if (activeRef.current !== id) return;
    setDetail(d);
    const turn = d?.turns.find((t) => t.status === "running");
    if (!turn) {
      runningRef.current = null;
      return;
    }
    if (runningRef.current !== turn.id) {
      runningRef.current = turn.id;
      family.current = new Set([turn.id]);
      setLive([]);
    }
    // Sự kiện đã ghi trước khi giao diện kịp theo dõi lượt này.
    const stored = (await api.run(turn.id))?.events ?? [];
    setLive((prev) => mergeEvents(stored, prev));
  }

  useEffect(() => {
    activeRef.current = null;
    setActiveId(null);
    setDetail(null);
    setConvs([]);
    setPicking(false);
    setNewTeam(project.teams[0] ?? "");
    refreshConvs(true).catch((e) => setError(String(e)));
  }, [project.slug]);

  useEffect(() => {
    setLive([]);
    runningRef.current = null;
    family.current = new Set();
    setDetail(null);
    if (activeId) loadDetail(activeId).catch((e) => setError(String(e)));
  }, [activeId]);

  useEffect(() => {
    const reload = () => {
      if (activeRef.current) loadDetail(activeRef.current).catch(() => {});
    };
    const unlisten = api.onStudioEvent((ev) => {
      switch (ev.kind) {
        case "conversation":
          if (ev.team === project.slug) refreshConvs().catch(() => {});
          return;
        case "plan":
          if (ev.conversation_id === activeRef.current) reload();
          return;
        case "status":
          if (ev.parent_run_id && family.current.has(ev.parent_run_id)) family.current.add(ev.run_id);
          // Lượt của lead bắt đầu (kể cả khi kế hoạch tự duyệt) hoặc lượt đang theo dõi kết thúc.
          // Lượt con của lượt vừa theo dõi kết thúc sau lead (hoặc sau khi dừng) cũng làm đổi tổng chi phí của team: tải lại.
          if (
            (ev.status === "running" && ev.agent === leadRef.current && !ev.parent_run_id) ||
            ev.run_id === runningRef.current ||
            (ev.status !== "running" && family.current.has(ev.run_id))
          ) reload();
          return;
        case "run":
          if (ev.parent_run_id && family.current.has(ev.parent_run_id)) family.current.add(ev.run_id);
          if (family.current.has(ev.run_id)) setLive((prev) => mergeEvents(prev, [ev]));
          return;
      }
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, [project.slug]);

  useEffect(() => {
    bottom.current?.scrollIntoView({ block: "end" });
  }, [detail, live.length]);

  async function send(raw?: string, wantTeam?: string) {
    const msg = (raw ?? text).trim();
    if (!msg) return;
    setError(null);
    setPending(true);
    try {
      let id = activeRef.current;
      // Hội thoại đang mở thuộc team khác với việc cần làm tiếp: mở hội thoại mới với đúng team.
      if (id && wantTeam && wantTeam !== teamSlug) id = null;
      if (!id) {
        const c = await api.createConversation(project.slug, wantTeam ?? newTeamSlug);
        id = c.id;
        activeRef.current = id;
        setActiveId(id);
      }
      await api.sendChat(id, msg);
      if (raw === undefined) setText("");
      await loadDetail(id);
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(false);
    }
  }

  useImperativeHandle(ref, () => ({ send: (t: string, s?: string) => send(t, s) }));

  // Hội thoại chỉ được tạo khi gửi tin đầu tiên, để danh sách không đầy hội thoại trống.
  function newConversation(teamChoice?: string) {
    setError(null);
    activeRef.current = null;
    setActiveId(null);
    setNewTeam(teamChoice ?? defaultTeam);
    setPicking(false);
  }
  const showPicker = picking && !activeId && project.teams.length > 1;

  // Nhiều team: mở hội thoại trống kèm bộ chọn team (mặc định chọn sẵn team đầu); hội thoại tạo khi gửi tin đầu.
  function onNewClick() {
    newConversation();
    setPicking(project.teams.length > 1);
  }

  async function approve(plan: PlanRow, mode: WorkspaceMode | null) {
    setError(null);
    setApproveError(null);
    setPending(true);
    try {
      await (mode === null ? api.approvePlan(plan.id) : api.approvePlan(plan.id, mode));
      if (activeRef.current) await loadDetail(activeRef.current);
    } catch (e) {
      setApproveError({ plan: plan.id, text: String(e) });
    } finally {
      setPending(false);
    }
  }

  async function stop() {
    if (!running) return;
    setStoppingId(running.id);
    try {
      await api.cancelRun(running.id);
    } catch (e) {
      setStoppingId(null);
      setError(String(e));
    }
  }

  function onKey(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      if (!running && !pending && !removed) send();
    }
  }

  const plansByTurn = new Map<string, PlanRow[]>();
  for (const p of detail?.plans ?? []) {
    const k = p.created_by_run ?? "";
    plansByTurn.set(k, [...(plansByTurn.get(k) ?? []), p]);
  }
  const busy = Boolean(running) || pending;

  return (
    <>
      <aside className="sidebar">
        {sidebarTop}
        <button className="new-chat" onClick={onNewClick}>+ Hội thoại mới</button>
        {showPicker && (
          <div className="team-picker" role="radiogroup" aria-label="Team cho hội thoại mới">
            {project.teams.map((s) => (
              <label key={s} className={`team-pick${s === newTeamSlug ? " on" : ""}`}>
                <input type="radio" name="new-team" checked={s === newTeamSlug} onChange={() => setNewTeam(s)} />
                <span>{nameOf(s)}</span>
                {s === defaultTeam && <span className="tag default">mặc định</span>}
              </label>
            ))}
          </div>
        )}
        <ul className="conv-list">
          {convs.map((c) => (
            <li key={c.id} className={c.id === activeId ? "active" : ""} onClick={() => setActiveId(c.id)} title={c.title}>
              <span className="conv-title">{c.title}</span>
              {project.teams.length > 1 && <span className="tag conv-team">{nameOf(c.team_template ?? defaultTeam)}</span>}
            </li>
          ))}
        </ul>
        {sidebarBottom}
      </aside>
      <section className="chat" hidden={hidden}>
        {centerTop}
        <div className="chat-panel" role={panelLabelledBy ? "tabpanel" : undefined} id={panelLabelledBy ? "panel-chat" : undefined} aria-labelledby={panelLabelledBy}>
        <div className="messages" tabIndex={-1}>
          {!detail || detail.turns.length === 0 ? (
            <div className="welcome">
              <h2>Làm việc với {lead} (team {team?.name ?? teamSlug})</h2>
              {team?.kind === "report" ? (
                <p>Mô tả chủ đề cần tìm hiểu. Lead điều phối team, đọc repo (nếu có) và ghi báo cáo vào thư mục báo cáo của project.</p>
              ) : (
                <p>Mô tả tính năng cần làm hoặc lỗi cần sửa. Lead đọc repo, hỏi lại nếu chưa rõ, rồi đề xuất kế hoạch để bạn duyệt.
                  Sau khi duyệt, team tự tạo nhánh riêng, viết code, chạy test, review, và báo khi việc chờ bạn bấm Merge.</p>
              )}
              <p className="muted">
                {AUTONOMY[project.autonomy] ?? `Nấc ${project.autonomy}`} · {" "}
                {project.repo ? <>repo <code title={project.repo}>{shortPath(project.repo)}</code></> : "không có repo"}
              </p>
            </div>
          ) : (
            detail.turns.map((t) => (
              <div key={t.id} className="turn">
                <Turn turn={t} lead={lead} live={t.id === running?.id ? live : []} running={t.id === running?.id} />
                {(plansByTurn.get(t.id) ?? []).map((p) => (
                  <PlanCard key={p.id} plan={p} canApprove={!busy && !removed}
                    canDirect={!!project.repo && team?.kind !== "report"} baseBranch={project.base_branch}
                    existing={workspaces.find((w) => w.name === p.body.workspace && (w.status === "open" || w.status === "ready") && (w.team_template ?? defaultTeam) === teamSlug) ?? null}
                    error={approveError?.plan === p.id ? approveError.text : null}
                    onApprove={(mode) => approve(p, mode)} />
                ))}
              </div>
            ))
          )}
          <div ref={bottom} />
        </div>
        <div className="composer">
          {error && <p className="error">{error}</p>}
          {removed && <p className="warn">Team '{nameOf(teamSlug)}' đã gỡ khỏi project; mở hội thoại mới để tiếp tục.</p>}
          <textarea
            rows={3}
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={onKey}
            disabled={Boolean(running) || removed}
            placeholder={removed ? "Hội thoại chỉ đọc" : running ? "Lead đang làm…" : "Mô tả việc cần làm, hoặc góp ý kế hoạch… (Enter để gửi, Shift+Enter xuống dòng)"}
          />
          <div className="row">
            <span className="muted" style={{ flex: 1 }}>{project.test_command && team?.kind !== "report" ? `Test: ${project.test_command}` : ""}</span>
            {running && (
              <button className="stop" onClick={stop} disabled={stoppingId === running.id}>
                {stoppingId === running.id ? "đang dừng…" : "Dừng"}
              </button>
            )}
            <button className="primary" onClick={() => send()} disabled={busy || removed || !text.trim()}>Gửi</button>
          </div>
        </div>
        </div>
      </section>
    </>
  );
}
