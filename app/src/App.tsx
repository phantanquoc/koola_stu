import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { Background, Controls, MarkerType, ReactFlow, type Edge, type Node } from "@xyflow/react";
import { api, type AgentDef, type AgentView, type FileRoot, type ProjectView, type RunEvent, type RunRow, type TeamView, type WorkspaceView } from "./api";
import { Chat, shortPath, type ChatHandle } from "./Chat";
import { eventLines, mergeEvents } from "./events";
import { FileTree, rootKey, type RootRequest } from "./FileTree";
import { FileView, fileKey, type OpenFile } from "./FileView";
import { ProjectForm, type FormMode } from "./ProjectForm";
import { ProjectMenu } from "./ProjectMenu";
import { SettingsScreen, type SettingsTarget } from "./SettingsScreen";
import { Workspaces } from "./Workspaces";

// Canvas team: lead ở trên, thành viên xếp hàng bên dưới. Agent đang chạy được tô viền.
function layout(agents: AgentDef[], lead: string | null, busy: Set<string>): { nodes: Node[]; edges: Edge[] } {
  const leadDef = agents.find((a) => a.name === lead);
  const others = agents.filter((a) => a !== leadDef);
  const node = (a: AgentDef, x: number, y: number): Node => ({
    id: a.name,
    position: { x, y },
    className: busy.has(a.name) ? "busy" : undefined,
    data: {
      label: (
        <div className="node">
          <strong>{a.name}</strong>
          <span>{a.model.replace("claude-", "")} · {a.effort ?? "mặc định"}</span>
          <span className="tag">{busy.has(a.name) ? "đang chạy" : "rảnh"}</span>
        </div>
      ),
    },
  });
  const nodes = others.map((a, i) => node(a, i * 230 - ((others.length - 1) * 230) / 2, 200));
  const edges: Edge[] = [];
  if (leadDef) {
    nodes.push(node(leadDef, 0, 0));
    for (const a of others) {
      edges.push({ id: `${leadDef.name}-${a.name}`, source: leadDef.name, target: a.name, animated: busy.has(a.name), markerEnd: { type: MarkerType.ArrowClosed } });
    }
  }
  return { nodes, edges };
}

type Tab = "team" | "workspaces" | "runs" | "files";

export function App() {
  const [agents, setAgents] = useState<AgentView[]>([]);
  const [projects, setProjects] = useState<ProjectView[]>([]);
  const [templates, setTemplates] = useState<TeamView[]>([]);
  const [teamSlug, setTeamSlug] = useState<string>("");
  // Team mà khung chat đang hiển thị; null khi chưa biết thì dùng team mặc định của project.
  const [activeTeam, setActiveTeam] = useState<string | null>(null);
  const [runs, setRuns] = useState<RunRow[]>([]);
  const [workspaces, setWorkspaces] = useState<WorkspaceView[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [prompt, setPrompt] = useState("");
  const [events, setEvents] = useState<RunEvent[]>([]);
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>("team");
  const [settingsTarget, setSettingsTarget] = useState<SettingsTarget | null>(null);
  // Phần tử đã mở màn hình cài đặt (nút Cài đặt hoặc Sửa team này); focus trả về đó khi đóng.
  const settingsOpener = useRef<HTMLElement | null>(null);
  const [projectForm, setProjectForm] = useState<FormMode | null>(null);
  const [rootId, setRootId] = useState<string | null>(null);
  // Lượt gốc đã bấm Dừng nhưng chưa kết thúc (runtime còn đang dừng nhẹ): nút hiện "đang dừng…" và bị vô hiệu.
  const [stoppingRoot, setStoppingRoot] = useState<string | null>(null);
  // Tab tệp mở ở cột giữa; activeFile null nghĩa là đang xem Chat.
  const [fileTabs, setFileTabs] = useState<OpenFile[]>([]);
  const [activeFile, setActiveFile] = useState<string | null>(null);
  const [fileRequest, setFileRequest] = useState<RootRequest | null>(null);
  const root = useRef<string | null>(null);
  const family = useRef<Set<string>>(new Set());
  const early = useRef<RunEvent[]>([]);
  const teamRef = useRef(teamSlug);
  teamRef.current = teamSlug;
  const chat = useRef<ChatHandle>(null);

  const project = projects.find((p) => p.slug === teamSlug) ?? null;
  // Chỉ tab của project đang chọn (tab project cũ bị dọn ngay sau khi đổi).
  const openTabs = fileTabs.filter((f) => f.project === project?.slug);
  const current = openTabs.find((f) => f.key === activeFile) ?? null;
  // Yêu cầu focus tường minh: chỉ được tạo bởi thao tác bàn phím/chuột/đóng tab thật sự cần dời focus, và bị xóa ngay
  // sau khi thực hiện, nên các lần render khác (sự kiện agent, đổi project...) không bao giờ dời focus.
  const [focusReq, setFocusReq] = useState<{ to: "tab" | "composer" } | null>(null);
  // Đọc lại danh sách project; giữ project đang chọn nếu còn, không thì chọn `select` hoặc project đầu tiên.
  const refreshProjects = (select?: string) =>
    Promise.all([api.projects(), api.teamTemplates(), api.agents()]).then(([ps, ts, as]) => {
      setProjects(ps);
      setAgents(as);
      setTemplates(ts);
      setTeamSlug((cur) => {
        const want = select ?? cur;
        return ps.some((p) => p.slug === want) ? want : ps[0]?.slug ?? "";
      });
    }).catch((e) => setError(String(e)));
  function openSettings(target: SettingsTarget) {
    settingsOpener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setSettingsTarget(target);
  }
  function closeSettings() {
    setSettingsTarget(null);
    refreshProjects();
    const el = settingsOpener.current;
    settingsOpener.current = null;
    // Chờ hộp thoại gỡ khỏi DOM rồi mới trả focus.
    setTimeout(() => { if (el?.isConnected) el.focus(); }, 0);
  }
  const projectsTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const refreshRuns = () => api.runs().then(setRuns).catch(() => {});
  const refreshWorkspaces = () => api.workspaces(teamRef.current || undefined).then(setWorkspaces).catch(() => {});

  useEffect(() => {
    refreshProjects();
    refreshRuns();
    const unlisten = api.onStudioEvent((ev) => {
      if (ev.kind === "workspace") {
        if (ev.team === teamRef.current) refreshWorkspaces();
        return;
      }
      if (ev.kind === "plan" || ev.kind === "conversation") return;
      if (ev.kind === "status") {
        setBusy((prev) => {
          const next = new Set(prev);
          if (ev.status === "running") next.add(ev.agent);
          else next.delete(ev.agent);
          return next;
        });
        if (ev.parent_run_id && family.current.has(ev.parent_run_id)) family.current.add(ev.run_id);
        setTimeout(refreshRuns, 300);
        // `running` của việc suy ra từ các lượt chạy: làm mới khi lượt đổi trạng thái.
        setTimeout(refreshWorkspaces, 300);
        // Reviewer có thể vừa đề xuất bài học: đọc lại project để số "chờ duyệt" đúng (gộp loạt lượt con thành một lần đọc).
        if (ev.status !== "running" && ev.team === teamRef.current) {
          if (projectsTimer.current) clearTimeout(projectsTimer.current);
          projectsTimer.current = setTimeout(() => { projectsTimer.current = null; void refreshProjects(); }, 1000);
        }
        return;
      }
      const run = ev as RunEvent;
      if (root.current === null) {
        early.current.push(run);
        return;
      }
      if (run.parent_run_id && family.current.has(run.parent_run_id)) family.current.add(run.run_id);
      if (family.current.has(run.run_id)) setEvents((prev) => mergeEvents(prev, [run]));
    });
    return () => {
      unlisten.then((f) => f());
      if (projectsTimer.current) clearTimeout(projectsTimer.current);
    };
  }, []);

  useEffect(() => {
    setSelected(null);
    refreshWorkspaces();
    // Đổi project: đóng cây tệp và mọi tab tệp của project trước.
    setFileTabs([]);
    setActiveFile(null);
    setFileRequest(null);
  }, [teamSlug]);

  function openFile(r: FileRoot, rel: string) {
    if (!project) return;
    const key = fileKey(r, rel);
    setFileTabs((prev) => (prev.some((f) => f.key === key) ? prev : [...prev, { key, project: project.slug, root: r, rel }]));
    setActiveFile(key);
  }

  // forceFocus: đóng bằng bàn phím luôn dời focus; đóng bằng chuột chỉ dời khi đóng tab đang active.
  function closeFile(key: string, forceFocus = false) {
    const i = openTabs.findIndex((f) => f.key === key);
    if (i < 0) return;
    const wasActive = activeFile === key;
    // Đọc focus trước khi đổi state: thanh tab có thể bị hủy/dựng lại và kéo focus theo.
    const el = document.activeElement;
    const focusInBar = !!el?.closest(".ctabs");
    const focusOnClosed = el?.id === `ctab-${i + 1}`;
    const remain = openTabs.length > 1;
    if (wasActive) setActiveFile(openTabs[i + 1]?.key ?? openTabs[i - 1]?.key ?? null);
    setFileTabs(fileTabs.filter((f) => f.key !== key));
    if (wasActive || forceFocus || (focusInBar && (!remain || focusOnClosed))) setFocusReq({ to: remain ? "tab" : "composer" });
  }

  function showFiles(workspaceId: string) {
    if (!project) return;
    const name = workspaces.find((w) => w.id === workspaceId)?.name;
    setFileRequest((r) => ({ project: project.slug, kind: "task", task: workspaceId, name, n: (r?.n ?? 0) + 1 }));
    setTab("files");
  }

  // Tên việc theo mã, để cây tệp báo việc đã đóng bằng tên.
  const taskNames = useMemo(() => Object.fromEntries(workspaces.map((w) => [w.id, w.name])), [workspaces]);

  // Tab ở cột giữa: [Chat, ...tab tệp]. Mũi tên/Home/End chuyển tab, Delete đóng tab tệp.
  // Yêu cầu focus tường minh (state `focusReq` khai báo phía trên): xem effect dưới.
  useEffect(() => {
    if (!focusReq) return;
    setFocusReq(null);
    if (focusReq.to === "tab") {
      const tab = document.querySelector<HTMLElement>('.ctabs [role="tab"][aria-selected="true"]');
      if (tab) {
        tab.focus();
        return;
      }
    }
    // Thanh tab biến mất (đóng tab cuối): focus về ô nhập chat; nếu ô đang bị khóa thì focus vùng tin nhắn
    // (cuộn được bằng bàn phím, có viền :focus-visible nhẹ) để người dùng bàn phím không mất vị trí.
    const panel = document.querySelector<HTMLElement>(".chat-panel");
    const box = panel?.querySelector<HTMLElement>("textarea:not([disabled])");
    if (box) box.focus();
    else panel?.querySelector<HTMLElement>(".messages")?.focus();
  }, [focusReq]);
  function onTabKey(e: KeyboardEvent<HTMLElement>, idx: number) {
    const keys: (string | null)[] = [null, ...openTabs.map((f) => f.key)];
    const n = keys.length;
    let to = -1;
    if (e.key === "ArrowRight") to = (idx + 1) % n;
    else if (e.key === "ArrowLeft") to = (idx - 1 + n) % n;
    else if (e.key === "Home") to = 0;
    else if (e.key === "End") to = n - 1;
    else if (e.key === "Delete" && idx > 0) {
      e.preventDefault();
      closeFile(keys[idx]!, true);
      return;
    }
    if (to < 0) return;
    e.preventDefault();
    // Đích là tab đang active và focus đã nằm trên nó thì không có gì đổi: không tạo yêu cầu focus.
    // Nếu focus đang ở tab không active khác thì vẫn phải dời focus về tab active.
    if (keys[to] === (current?.key ?? null) && e.currentTarget.getAttribute("aria-selected") === "true") return;
    setActiveFile(keys[to]);
    setFocusReq({ to: "tab" });
  }

  // Bấm chuột vào tab: thanh tab bị dựng lại (chuyển giữa Chat/FileView) nên nút đang focus bị hủy;
  // yêu cầu focus lại đúng tab vừa bấm. Bấm tab đang active thì focus đã ở đó, không cần yêu cầu.
  function activateTab(key: string | null) {
    if (key === (current?.key ?? null)) return;
    setActiveFile(key);
    setFocusReq({ to: "tab" });
  }

  useEffect(() => {
    refreshWorkspaces();
  }, [projects]);

  // Team đang hiển thị: hội thoại đang mở (hoặc team chọn cho hội thoại mới), không thì team mặc định.
  const shownSlug = activeTeam ?? project?.teams[0] ?? null;
  const team = templates.find((t) => t.slug === shownSlug) ?? null;
  const teamLabel = (slug: string | null) => {
    const s = slug ?? project?.teams[0] ?? "";
    return templates.find((t) => t.slug === s)?.name ?? s;
  };

  const teamAgents = useMemo(
    () => (team ? agents.filter((a) => a.name === team.lead || team.members.includes(a.name)) : agents),
    [agents, team],
  );
  const graph = useMemo(() => layout(teamAgents, team?.lead ?? null, busy), [teamAgents, team, busy]);
  const agent = teamAgents.find((a) => a.name === selected);
  const waiting = workspaces.filter((w) => w.status === "ready").length;
  const projectRuns = runs.filter((r) => !project || r.team === project.slug);

  // Giao thẳng cho một agent, bỏ qua bước kế hoạch (dùng để thử từng vai).
  async function launch(agentName: string, text: string) {
    setError(null);
    setEvents([]);
    root.current = null;
    family.current = new Set();
    early.current = [];
    if (!project || !team) throw new Error("Chưa chọn project.");
    const { id } = await api.startRun({ agent: agentName, prompt: text, team: project.slug, team_template: team.slug });
    root.current = id;
    setRootId(id);
    family.current.add(id);
    const buffered = early.current.filter((ev) => family.current.has(ev.run_id));
    const stored = (await api.run(id))?.events ?? [];
    setEvents((prev) => mergeEvents(mergeEvents(prev, buffered), stored));
    refreshRuns();
  }

  async function start() {
    if (!agent || !prompt.trim()) return;
    try {
      await launch(agent.name, prompt);
    } catch (e) {
      setError(String(e));
    }
  }

  // Yêu cầu sửa thêm từ tab Việc đi vào hội thoại với lead, để lead đề xuất kế hoạch trên đúng việc đó.
  async function followUp(workspace: string, feedback: string) {
    if (!chat.current) return;
    const ws = workspaces.find((w) => w.name === workspace);
    const wsTeam = ws?.team_template ?? project?.teams[0];
    await chat.current.send(`Sửa thêm cho việc '${workspace}': ${feedback}`, wsTeam);
  }

  async function stop() {
    if (!rootId) return;
    setStoppingRoot(rootId);
    try {
      await api.cancelRun(rootId);
    } catch (e) {
      setStoppingRoot(null);
      setError(String(e));
    }
  }

  const rootRunning = rootId !== null && runs.some((r) => r.id === rootId && r.status === "running")
    || (rootId !== null && !runs.some((r) => r.id === rootId));

  const menu = (
    <ProjectMenu projects={projects} templates={templates} current={project} onSelect={setTeamSlug} onAdd={setProjectForm} />
  );

  const settingsButton = (
    <button className="sidebar-settings" onClick={() => openSettings({ section: "general" })}>
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
        <circle cx="12" cy="12" r="3" />
        <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3h0a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5h0a1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8v0a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
      </svg>
      <span>Cài đặt</span>
    </button>
  );

  const tabBar = openTabs.length > 0 && (
    <>
      <div className="ctabs" role="tablist" aria-label="Tab cột giữa">
        <button
          role="tab"
          id="ctab-chat"
          aria-selected={!current}
          aria-controls="panel-chat"
          tabIndex={current ? -1 : 0}
          className={`ctab${current ? "" : " on"}`}
          onClick={() => activateTab(null)}
          onKeyDown={(e) => onTabKey(e, 0)}
        >
          <span className="ctab-main">Chat</span>
        </button>
        {openTabs.map((f, i) => {
          const name = f.rel.slice(f.rel.lastIndexOf("/") + 1);
          const on = f.key === current?.key;
          return (
            // Mọi con của tablist đều là role="tab". "×" chỉ để bấm chuột (ẩn khỏi cây trợ năng, không
            // focus được); bàn phím đóng bằng phím Delete, được mô tả qua aria-describedby.
            <button
              key={f.key}
              role="tab"
              id={`ctab-${i + 1}`}
              aria-selected={on}
              aria-controls={on ? "panel-file" : undefined}
              aria-label={`${name} — ${f.root.label} · ${f.rel}`}
              aria-describedby="ctab-hint"
              tabIndex={on ? 0 : -1}
              className={`ctab${on ? " on" : ""}`}
              title={`${f.root.label} · ${f.rel}`}
              onClick={() => activateTab(f.key)}
              onKeyDown={(e) => onTabKey(e, i + 1)}
              onMouseDown={(e) => { if (e.button === 1) e.preventDefault(); }}
              onAuxClick={(e) => { if (e.button === 1) { e.preventDefault(); closeFile(f.key); } }}
            >
              <span className="ctab-main">{name}</span>
              <span className="ctab-x" aria-hidden="true" onMouseDown={(e) => e.preventDefault()} onClick={(e) => { e.stopPropagation(); closeFile(f.key); }}>×</span>
            </button>
          );
        })}
      </div>
      <span id="ctab-hint" className="sr-only">Nhấn Delete để đóng tab</span>
    </>
  );

  return (
    <div className="shell">
      <header>
        <h1>KOOLA_Studio</h1>
        {project && (
          <span className="muted" title={project.repo ?? undefined}>
            {project.repo ? `repo: ${shortPath(project.repo)} · ${project.base_branch}` : "không có repo"}
          </span>
        )}
        {project && <span className="badge" title="Đổi trong Sửa project">nấc tự động {project.autonomy}</span>}
        {project && <button onClick={() => setProjectForm("edit")} title="Sửa project: tên, team, nhánh gốc, lệnh test/setup, file cục bộ, nấc tự động">Sửa</button>}
      </header>
      {project ? (
        <>
          <Chat ref={chat} project={project} templates={templates} workspaces={workspaces} sidebarTop={menu} sidebarBottom={settingsButton} onActiveTeam={setActiveTeam} centerTop={current ? null : tabBar} hidden={current !== null} panelLabelledBy={openTabs.length > 0 ? "ctab-chat" : undefined} />
          {current && <FileView key={current.key} file={current} tabs={tabBar} labelledBy={`ctab-${openTabs.indexOf(current) + 1}`} />}
        </>
      ) : (
        <>
          <aside className="sidebar">{menu}<span className="sidebar-spacer" />{settingsButton}</aside>
          <section className="chat">
            <div className="welcome">
              <h2>Chưa có project nào</h2>
              <p>Mở thư mục repo git trên máy, hoặc tạo project không có repo để dùng team báo cáo. Clone repo và tạo repo mới nằm trong menu project ở thanh bên.</p>
              <div className="row">
                <button className="primary" onClick={() => setProjectForm("open")}>Mở thư mục repo…</button>
                <button onClick={() => setProjectForm("norepo")}>Project không có repo…</button>
              </div>
            </div>
          </section>
        </>
      )}
      <aside className="inspector">
        <nav className="tabs">
          <button className={tab === "team" ? "on" : ""} onClick={() => setTab("team")}>Team</button>
          <button className={tab === "workspaces" ? "on" : ""} onClick={() => setTab("workspaces")}>
            Việc{waiting > 0 ? ` (${waiting} chờ duyệt)` : ""}
          </button>
          <button className={tab === "runs" ? "on" : ""} onClick={() => setTab("runs")}>Lượt chạy</button>
          <button className={tab === "files" ? "on" : ""} onClick={() => setTab("files")}>Tệp</button>
        </nav>
        {error && <p className="error">{error}</p>}

        {tab === "team" && (
          <>
            {team && (
              <div className="team-head">
                <strong>{team.name}</strong> <span className="tag kind">{team.kind === "report" ? "báo cáo" : "code"}</span>
                <button className="link edit-team" onClick={() => openSettings({ section: "teams", team: team.slug })}>Sửa team này</button>
                {team.kind === "report" && project && (
                  <p className="muted report-dir">Thư mục báo cáo: <span className="selectable">{project.report_dir}</span></p>
                )}
              </div>
            )}
            <div className="team-canvas">
              <ReactFlow nodes={graph.nodes} edges={graph.edges} fitView onNodeClick={(_, n) => setSelected(n.id)}>
                <Background />
                <Controls showInteractive={false} />
              </ReactFlow>
            </div>
            {agent ? (
              <>
                <h2>{agent.name}</h2>
                <p className="muted">{agent.description}</p>
                <p className="muted">Tools: {agent.tools.join(", ") || "không có"}</p>
                <details className="direct">
                  <summary>Giao thẳng cho {agent.name} (bỏ qua bước kế hoạch)</summary>
                  <textarea value={prompt} onChange={(e) => setPrompt(e.target.value)} rows={3} placeholder="Việc giao trực tiếp cho agent này…" />
                  <div className="row">
                    <span style={{ flex: 1 }} />
                    {rootRunning && (
                      <button className="stop" onClick={stop} disabled={stoppingRoot === rootId}>
                        {stoppingRoot === rootId ? "đang dừng…" : "Dừng"}
                      </button>
                    )}
                    <button onClick={start} disabled={busy.has(agent.name) || !prompt.trim()}>Chạy</button>
                  </div>
                  <ol className="events">
                    {eventLines(events).map(({ key, ev, cls, text }) => {
                      const child = ev.run_id !== root.current;
                      return (
                        <li key={key} className={`${cls}${child ? " child" : ""}`}>
                          {child && <span className="who">{ev.agent}</span>}
                          {text}
                        </li>
                      );
                    })}
                  </ol>
                </details>
              </>
            ) : <p className="muted">Bấm vào một agent để xem vai và công cụ của nó. Giao việc cho team bằng khung chat.</p>}
          </>
        )}

        {tab === "workspaces" && <Workspaces items={workspaces} onChanged={refreshWorkspaces} onFollowUp={followUp} onShowFiles={showFiles} teamLabel={teamLabel} />}

        {tab === "files" && !project && <p className="muted">Chưa có project</p>}
        {project && (
          // Luôn mounted để giữ trạng thái cây (thư mục đã mở); chỉ đọc định kỳ khi tab đang hiện.
          <div hidden={tab !== "files"}>
            <FileTree
              key={project.slug}
              project={project.slug}
              visible={tab === "files"}
              workspacesVersion={workspaces}
              taskNames={taskNames}
              request={fileRequest}
              activeFile={current ? { rootKey: rootKey(current.root), rel: current.rel } : null}
              onOpenFile={openFile}
            />
          </div>
        )}

        {tab === "runs" && (
          <table>
            <thead>
              <tr><th>Agent</th><th>Trạng thái</th><th>Token vào/ra</th><th>Chi phí</th></tr>
            </thead>
            <tbody>
              {projectRuns.map((r) => (
                <tr key={r.id}>
                  <td>{r.depth > 0 ? "↳ " : ""}{r.agent}{r.turn ? <span className="muted"> · {r.turn === "chat" ? "chat" : "thực hiện"}</span> : null}</td>
                  <td>{r.status}</td>
                  <td>{r.input_tokens.toLocaleString()} / {r.output_tokens.toLocaleString()}</td>
                  <td>{r.cost_usd != null ? `$${r.cost_usd.toFixed(4)}` : "–"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </aside>
      {settingsTarget && <SettingsScreen target={settingsTarget} onClose={closeSettings} onChanged={refreshProjects} />}
      {projectForm && (
        <ProjectForm
          mode={projectForm}
          project={projectForm === "edit" ? project ?? undefined : undefined}
          templates={templates}
          onClose={() => setProjectForm(null)}
          onRefresh={() => { void refreshProjects(); }}
          onSaved={(p) => {
            setProjectForm(null);
            refreshProjects(p.slug);
          }}
          onRemoved={() => {
            setProjectForm(null);
            refreshProjects("");
          }}
        />
      )}
    </div>
  );
}
