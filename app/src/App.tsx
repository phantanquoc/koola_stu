import { useEffect, useMemo, useRef, useState } from "react";
import { Background, Controls, MarkerType, ReactFlow, type Edge, type Node } from "@xyflow/react";
import { api, type AgentDef, type RunEvent, type RunRow, type TeamDef, type WorkspaceRow } from "./api";
import { Settings } from "./Settings";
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

function describe(ev: RunEvent): string {
  switch (ev.type) {
    case "text": return ev.text;
    case "tool_use": {
      const name = ev.name.replace(/^mcp__studio__/, "studio.");
      return `→ ${name} ${JSON.stringify(ev.input).slice(0, 160)}`;
    }
    case "tool_result": return ev.is_error ? `✗ ${ev.content.slice(0, 160)}` : "";
    case "usage": return "";
    case "done": return `Xong: ${ev.num_turns} lượt · ${(ev.duration_ms / 1000).toFixed(0)}s · ${ev.cost_usd != null ? `$${ev.cost_usd.toFixed(4)}` : "chưa rõ chi phí"}`;
    case "error": return `Lỗi: ${ev.message}`;
  }
}

const key = (ev: RunEvent) => `${ev.run_id}:${ev.seq}`;

function mergeEvents(a: RunEvent[], b: RunEvent[]): RunEvent[] {
  const m = new Map<string, RunEvent>();
  for (const ev of [...a, ...b]) m.set(key(ev), ev);
  return [...m.values()];
}

type Tab = "run" | "workspaces" | "runs";

export function App() {
  const [agents, setAgents] = useState<AgentDef[]>([]);
  const [teams, setTeams] = useState<TeamDef[]>([]);
  const [teamSlug, setTeamSlug] = useState<string>("");
  const [runs, setRuns] = useState<RunRow[]>([]);
  const [workspaces, setWorkspaces] = useState<WorkspaceRow[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [prompt, setPrompt] = useState("");
  const [events, setEvents] = useState<RunEvent[]>([]);
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>("run");
  const [showSettings, setShowSettings] = useState(false);
  const [rootId, setRootId] = useState<string | null>(null);
  const root = useRef<string | null>(null);
  const family = useRef<Set<string>>(new Set());
  const early = useRef<RunEvent[]>([]);
  const teamRef = useRef(teamSlug);
  teamRef.current = teamSlug;

  const team = teams.find((t) => t.slug === teamSlug) ?? null;
  const refreshRuns = () => api.runs().then(setRuns).catch(() => {});
  const refreshWorkspaces = () => api.workspaces(teamRef.current || undefined).then(setWorkspaces).catch(() => {});

  useEffect(() => {
    api.agents().then(setAgents).catch((e) => setError(String(e)));
    api.teams().then((ts) => {
      setTeams(ts);
      const first = ts.find((t) => t.slug === "coding") ?? ts[0];
      if (first) setTeamSlug(first.slug);
    }).catch((e) => setError(String(e)));
    refreshRuns();
    const unlisten = api.onStudioEvent((ev) => {
      if (ev.kind === "workspace") {
        if (ev.team === teamRef.current) refreshWorkspaces();
        return;
      }
      if (ev.kind === "status") {
        setBusy((prev) => {
          const next = new Set(prev);
          if (ev.status === "running") next.add(ev.agent);
          else next.delete(ev.agent);
          return next;
        });
        if (ev.parent_run_id && family.current.has(ev.parent_run_id)) family.current.add(ev.run_id);
        if (ev.status !== "running") setTimeout(refreshRuns, 300);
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
    };
  }, []);

  useEffect(() => {
    setSelected(team?.lead ?? null);
    refreshWorkspaces();
  }, [teamSlug, teams]);

  const teamAgents = useMemo(
    () => (team ? agents.filter((a) => a.name === team.lead || team.members.includes(a.name)) : agents),
    [agents, team],
  );
  const graph = useMemo(() => layout(teamAgents, team?.lead ?? null, busy), [teamAgents, team, busy]);
  const agent = teamAgents.find((a) => a.name === selected);
  const waiting = workspaces.filter((w) => w.status === "ready").length;
  const teamRuns = runs.filter((r) => !team || r.team === team.slug);

  async function launch(agentName: string, text: string, workspace?: string) {
    setError(null);
    setEvents([]);
    root.current = null;
    family.current = new Set();
    early.current = [];
    const { id } = await api.startRun({ agent: agentName, prompt: text, team: team?.slug, workspace });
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

  async function followUp(workspace: string, feedback: string) {
    if (!team) return;
    setSelected(team.lead);
    setTab("run");
    await launch(team.lead, feedback, workspace);
  }

  async function stop() {
    if (!rootId) return;
    try {
      await api.cancelRun(rootId);
    } catch (e) {
      setError(String(e));
    }
  }

  const rootRunning = rootId !== null && runs.some((r) => r.id === rootId && r.status === "running")
    || (rootId !== null && !runs.some((r) => r.id === rootId));

  return (
    <div className="shell">
      <header>
        <h1>Agent Studio</h1>
        <select value={teamSlug} onChange={(e) => setTeamSlug(e.target.value)}>
          {teams.map((t) => <option key={t.slug} value={t.slug}>{t.name}</option>)}
        </select>
        {team?.repo && <span className="muted" title={team.repo}>repo: {team.repo.split(/[\\/]/).slice(-2).join("/")} · {team.base_branch}</span>}
        <span style={{ flex: 1 }} />
        <button onClick={() => setShowSettings(true)}>Cài đặt</button>
      </header>
      <main className="canvas">
        <ReactFlow nodes={graph.nodes} edges={graph.edges} fitView onNodeClick={(_, n) => setSelected(n.id)}>
          <Background />
          <Controls />
        </ReactFlow>
      </main>
      <aside className="inspector">
        <nav className="tabs">
          <button className={tab === "run" ? "on" : ""} onClick={() => setTab("run")}>Chạy</button>
          <button className={tab === "workspaces" ? "on" : ""} onClick={() => setTab("workspaces")}>
            Việc{waiting > 0 ? ` (${waiting} chờ duyệt)` : ""}
          </button>
          <button className={tab === "runs" ? "on" : ""} onClick={() => setTab("runs")}>Lượt chạy</button>
        </nav>
        {error && <p className="error">{error}</p>}

        {tab === "run" && (agent ? (
          <>
            <h2>{agent.name}</h2>
            <p className="muted">{agent.description}</p>
            <p className="muted">Tools: {agent.tools.join(", ") || "không có"}</p>
            <textarea
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              rows={4}
              placeholder={agent.name === team?.lead ? "Mô tả tính năng cần làm hoặc lỗi cần sửa…" : "Việc giao trực tiếp cho agent này…"}
            />
            <div className="row">
              <span style={{ flex: 1 }} className="muted">
                {team?.test_command ? `Test: ${team.test_command}` : ""}
              </span>
              {rootRunning && <button className="stop" onClick={stop}>Dừng</button>}
              <button onClick={start} disabled={busy.has(agent.name) || !prompt.trim()}>Chạy</button>
            </div>
            <h3>Hoạt động của team</h3>
            <ol className="events">
              {events.map((ev) => {
                const text = describe(ev);
                if (!text) return null;
                const child = ev.run_id !== root.current;
                return (
                  <li key={key(ev)} className={`${ev.type}${child ? " child" : ""}`}>
                    {child && <span className="who">{ev.agent}</span>}
                    {text}
                  </li>
                );
              })}
            </ol>
          </>
        ) : <p className="muted">Bấm vào một agent trên canvas để xem và chạy.</p>)}

        {tab === "workspaces" && <Workspaces items={workspaces} onChanged={refreshWorkspaces} onFollowUp={followUp} />}

        {tab === "runs" && (
          <table>
            <thead>
              <tr><th>Agent</th><th>Trạng thái</th><th>Token vào/ra</th><th>Chi phí</th></tr>
            </thead>
            <tbody>
              {teamRuns.map((r) => (
                <tr key={r.id}>
                  <td>{r.depth > 0 ? "↳ " : ""}{r.agent}</td>
                  <td>{r.status}</td>
                  <td>{r.input_tokens.toLocaleString()} / {r.output_tokens.toLocaleString()}</td>
                  <td>{r.cost_usd != null ? `$${r.cost_usd.toFixed(4)}` : "–"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </aside>
      {showSettings && <Settings onClose={() => setShowSettings(false)} />}
    </div>
  );
}
