// Menu project ở đầu thanh bên: đổi project, mở/clone/tạo repo, hoặc tạo project không có repo.
import { useEffect, useRef, useState } from "react";
import type { ProjectView, TeamTemplate } from "./api";

export type AddMode = "open" | "clone" | "create" | "norepo";

const PALETTE = ["#2563eb", "#7c3aed", "#db2777", "#dc2626", "#ea580c", "#16a34a", "#0891b2", "#4f46e5"];

function hash(s: string): number {
  let h = 0;
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) >>> 0;
  return h;
}

export function Avatar({ project }: { project: Pick<ProjectView, "slug" | "name"> }) {
  const letter = (project.name.trim()[0] ?? "?").toUpperCase();
  return <span className="avatar" style={{ background: PALETTE[hash(project.slug) % PALETTE.length] }}>{letter}</span>;
}

/** Số bài học chờ duyệt cạnh tên project (ẩn khi 0). */
function PendingBadge({ n }: { n: number }) {
  if (!n || n <= 0) return null;
  return <span className="badge ready pending-lessons" role="img" aria-label={`${n} bài học chờ duyệt`} title={`${n} bài học chờ duyệt`}>{n}</span>;
}

const ACTIONS: { mode: AddMode; label: string }[] = [
  { mode: "open", label: "Mở thư mục repo…" },
  { mode: "clone", label: "Clone repo…" },
  { mode: "create", label: "Tạo repo mới…" },
  { mode: "norepo", label: "Project không có repo…" },
];

export function ProjectMenu({
  projects,
  templates,
  current,
  onSelect,
  onAdd,
}: {
  projects: ProjectView[];
  templates: TeamTemplate[];
  current: ProjectView | null;
  onSelect: (slug: string) => void;
  onAdd: (mode: AddMode) => void;
}) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const down = (e: MouseEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", down);
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("mousedown", down);
      document.removeEventListener("keydown", key);
    };
  }, [open]);

  const teamNames = (p: ProjectView) =>
    p.teams.map((s) => templates.find((t) => t.slug === s)?.name ?? s).join(" · ");

  return (
    <div className="project-menu" ref={box}>
      <button type="button" className="project-btn" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}>
        {current && <Avatar project={current} />}
        <span className="project-name">{current ? current.name : "Chưa có project"}</span>
        {current && <PendingBadge n={current.pending_lessons} />}
        <span className="caret">▾</span>
      </button>
      {open && (
        <div className="project-dropdown" role="menu">
          {projects.length > 0 && (
            <div className="project-rows">
              {projects.map((p) => (
                <button
                  type="button"
                  role="menuitem"
                  key={p.slug}
                  className={`project-row${p.slug === current?.slug ? " active" : ""}`}
                  onClick={() => {
                    setOpen(false);
                    onSelect(p.slug);
                  }}
                >
                  <Avatar project={p} />
                  <span className="project-row-text">
                    <span className="project-row-name">{p.name}</span>
                    <PendingBadge n={p.pending_lessons} />
                    <span className="project-row-teams">{teamNames(p)}</span>
                  </span>
                </button>
              ))}
            </div>
          )}
          {projects.length > 0 && <hr />}
          {ACTIONS.map((a) => (
            <button
              type="button"
              role="menuitem"
              key={a.mode}
              className="project-action"
              onClick={() => {
                setOpen(false);
                onAdd(a.mode);
              }}
            >
              {a.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
