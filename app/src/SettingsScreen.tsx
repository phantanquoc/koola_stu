import { useCallback, useEffect, useRef, useState } from "react";
import { api, type AgentView, type McpScope, type ProjectView, type TeamView } from "./api";
import { askConfirm } from "./confirm";
import { UNSAVED_MSG, UNSAVED_OPTS } from "./defs";
import { AgentEditor } from "./AgentEditor";
import { GeneralSettings } from "./Settings";
import { McpServers } from "./McpServers";
import { TeamEditor } from "./TeamEditor";

export type SettingsSection = "general" | "teams" | "agents" | "mcp";

export interface SettingsTarget {
  section: SettingsSection;
  /** Mã team mở sẵn ở mục Team. */
  team?: string | null;
}

const SHARED_SCOPE: McpScope = { kind: "shared" };

const SECTIONS: { id: SettingsSection; label: string }[] = [
  { id: "general", label: "Chung" },
  { id: "teams", label: "Team" },
  { id: "agents", label: "Vai" },
  { id: "mcp", label: "MCP" },
];

interface Props {
  target: SettingsTarget;
  onClose: () => void;
  /** Gọi sau mỗi lần lưu/xoá/khôi phục thành công để App đọc lại agent, team, project. */
  onChanged: () => void;
}

/** Màn hình cài đặt toàn cửa sổ: Chung, Team, Vai. */
export function SettingsScreen({ target, onClose, onChanged }: Props) {
  const [section, setSection] = useState<SettingsSection>(target.section);
  const [agents, setAgents] = useState<AgentView[]>([]);
  const [teams, setTeams] = useState<TeamView[]>([]);
  const [projects, setProjects] = useState<ProjectView[]>([]);
  const [projectsError, setProjectsError] = useState<string | null>(null);
  const [tools, setTools] = useState<string[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const dirty = useRef(false);
  const dialog = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);

  const load = useCallback(async () => {
    setLoadError(null);
    try {
      // Project đọc riêng: một file project hỏng không được chặn việc sửa team/vai.
      const [[a, t, tl], p] = await Promise.all([
        Promise.all([api.agents(), api.teamTemplates(), api.agentTools()]),
        api.projects().then(
          (list) => ({ list, err: null as string | null }),
          (e) => ({ list: [] as ProjectView[], err: String(e) }),
        ),
      ]);
      setAgents(a);
      setTeams(t);
      setProjects(p.list);
      setProjectsError(p.err);
      setTools(tl);
      setLoaded(true);
    } catch (e) {
      setLoadError(String(e));
    }
  }, []);

  useEffect(() => {
    load();
    heading.current?.focus();
  }, [load]);

  const changed = useCallback(async () => {
    await load();
    onChanged();
  }, [load, onChanged]);

  const setDirty = useCallback((d: boolean) => { dirty.current = d; }, []);

  async function close() {
    if (dirty.current && !(await askConfirm(UNSAVED_MSG, UNSAVED_OPTS))) return;
    onClose();
  }

  async function goto(s: SettingsSection) {
    if (s === section) return;
    if (dirty.current && !(await askConfirm(UNSAVED_MSG, UNSAVED_OPTS))) return;
    dirty.current = false;
    setSection(s);
  }

  // Esc và bẫy Tab gắn ở cấp document (capture) trong suốt thời gian hộp thoại mở, để vẫn hoạt động
  // khi focus rơi về <body> (nút vừa bấm bị vô hiệu hoá/biến mất). focusin kéo focus lạc ngoài về lại.
  const closeRef = useRef(close);
  closeRef.current = close;
  useEffect(() => {
    const tabbables = (): HTMLElement[] => {
      const root = dialog.current;
      if (!root) return [];
      const all = Array.from(
        root.querySelectorAll<HTMLElement>('button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])'),
      ).filter((el) => !(el as HTMLButtonElement).disabled && el.offsetParent !== null && el.getAttribute("tabindex") !== "-1");
      // Nhóm radio chỉ có một điểm dừng Tab: mục đang chọn (hoặc mục đầu nếu chưa chọn).
      const seen = new Set<string>();
      return all.filter((el) => {
        if (!(el instanceof HTMLInputElement) || el.type !== "radio" || !el.name) return true;
        if (seen.has(el.name)) return false;
        const group = all.filter((x): x is HTMLInputElement => x instanceof HTMLInputElement && x.type === "radio" && x.name === el.name);
        const stop = group.find((x) => x.checked) ?? group[0];
        if (el !== stop) return false;
        seen.add(el.name);
        return true;
      });
    };
    const inside = (n: EventTarget | null) => n instanceof Node && !!dialog.current?.contains(n);
    const pullBack = () => (tabbables()[0] ?? heading.current)?.focus();

    const onKey = (e: globalThis.KeyboardEvent) => {
      // Đang gõ tiếng Việt (IME): Esc/Tab chỉ thuộc về bộ gõ, không đóng hộp thoại hay đổi focus.
      if ((e.key === "Escape" || e.key === "Tab") && (e.isComposing || e.keyCode === 229)) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        void closeRef.current();
        return;
      }
      if (e.key !== "Tab") return;
      const items = tabbables();
      if (items.length === 0) { e.preventDefault(); return; }
      const first = items[0];
      const last = items[items.length - 1];
      const active = document.activeElement;
      if (!inside(active) || active === dialog.current) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
      } else if (!items.includes(active as HTMLElement)) {
        // Focus đang ở phần tử không nằm trong danh sách Tab (dòng trạng thái/lỗi, tiêu đề): đi theo vị trí DOM.
        e.preventDefault();
        const before = (x: HTMLElement) => !!(x.compareDocumentPosition(active as Node) & Node.DOCUMENT_POSITION_FOLLOWING);
        const after = (x: HTMLElement) => !!(x.compareDocumentPosition(active as Node) & Node.DOCUMENT_POSITION_PRECEDING);
        if (e.shiftKey) {
          const prev = items.filter(before);
          (prev[prev.length - 1] ?? last).focus();
        } else {
          (items.find(after) ?? first).focus();
        }
      } else if (e.shiftKey && active === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && active === last) {
        e.preventDefault();
        first.focus();
      }
    };
    const onFocusIn = (e: FocusEvent) => {
      if (!inside(e.target)) pullBack();
    };
    document.addEventListener("keydown", onKey, true);
    document.addEventListener("focusin", onFocusIn);
    return () => {
      document.removeEventListener("keydown", onKey, true);
      document.removeEventListener("focusin", onFocusIn);
    };
  }, []);

  const needsData = section === "teams" || section === "agents";

  return (
    <div className="ss-backdrop">
      <div
        ref={dialog}
        className="ss-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="ss-title"
      >
        <nav className="ss-nav" aria-label="Các mục cài đặt">
          <h2 id="ss-title" ref={heading} tabIndex={-1}>Cài đặt</h2>
          <ul>
            {SECTIONS.map((s) => (
              <li key={s.id}>
                <button className={`ss-nav-btn${s.id === section ? " on" : ""}`} aria-current={s.id === section ? "page" : undefined} onClick={() => goto(s.id)}>
                  {s.label}
                </button>
              </li>
            ))}
          </ul>
          <span style={{ flex: 1 }} />
          <button className="ss-close" onClick={close}>Đóng</button>
        </nav>
        <div className="ss-body">
          {section === "general" && (
            <div className="ss-pad">
              <h2 className="ss-h">Chung</h2>
              <GeneralSettings />
            </div>
          )}
          {section === "mcp" && (
            <div className="ss-pad ss-wide">
              <h2 className="ss-h">MCP</h2>
              <McpServers scope={SHARED_SCOPE} onDirty={setDirty} focusOnMount />
            </div>
          )}
          {needsData && !loaded && !loadError &&<p className="muted ss-pad">Đang tải…</p>}
          {needsData && !loaded && loadError && (
            <div className="ss-pad">
              <p className="error" role="alert">{loadError}</p>
              <button onClick={load}>Thử lại</button>
            </div>
          )}
          {needsData && loaded && loadError && (
            <div className="ss-reload-error">
              <p className="error" role="alert">Không tải lại được dữ liệu sau thay đổi: {loadError}. Danh sách bên dưới có thể đã cũ; các chỉnh sửa trong khung soạn vẫn được giữ.</p>
              <button type="button" onClick={load}>Thử lại</button>
            </div>
          )}
          {needsData && loaded && section === "teams" && projectsError && (
            <p className="muted ss-pad">Không đọc được danh sách project: {projectsError}. Tên project hiển thị theo mã.</p>
          )}
          {needsData && loaded && section === "teams" && (
            <TeamEditor agents={agents} teams={teams} projects={projects} initialSelect={target.team} onChanged={changed} onDirty={setDirty} />
          )}
          {needsData && loaded && section === "agents" && (
            <AgentEditor agents={agents} teams={teams} allowedTools={tools} onChanged={changed} onDirty={setDirty} />
          )}
        </div>
      </div>
    </div>
  );
}
