// Thêm hoặc sửa project: mở/clone/tạo repo hoặc không có repo, chọn team gắn vào, app tự đọc nhánh,
// công nghệ, lệnh test/setup và file .env; người dùng sửa lại rồi lưu thành projects/<mã>.toml.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type ProjectDef, type ProjectInput, type ProjectView, type RepoInspection, type TeamTemplate } from "./api";
import type { AddMode } from "./ProjectMenu";
import { askConfirm } from "./confirm";
import { UNSAVED_MSG, UNSAVED_OPTS } from "./defs";
import { McpServers } from "./McpServers";
import { Lessons } from "./Lessons";

export type FormMode = AddMode | "edit";

type Props = {
  mode: FormMode;
  /** Chỉ dùng khi mode = "edit". */
  project?: ProjectView;
  templates: TeamTemplate[];
  onClose: () => void;
  onSaved: (project: ProjectDef) => void;
  /** Đọc lại danh sách project mà không đóng form (vd. sau khi duyệt bài học). */
  onRefresh?: () => void;
  onRemoved: (slug: string) => void;
};

const SLUG = /^[A-Za-z0-9_-]{1,60}$/;

/** Mã ASCII từ tên: bỏ dấu tiếng Việt, chữ thường, chuỗi ký tự lạ thành '-', tối đa 40 ký tự. */
export function slugify(s: string): string {
  const folded = s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").replace(/đ/g, "d").replace(/Đ/g, "d").toLowerCase();
  const out = folded.replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40).replace(/-+$/g, "");
  return out || "project";
}

function folderFromUrl(url: string): string {
  const last = url.trim().replace(/[\\/]+$/, "").split(/[\\/:]/).pop() ?? "";
  return last.replace(/\.git$/i, "");
}

const TITLES: Record<AddMode, string> = {
  open: "Thêm project từ thư mục",
  clone: "Clone repo",
  create: "Tạo repo mới",
  norepo: "Project không có repo",
};

const KIND_LABEL = { code: "code", report: "báo cáo" } as const;

export function ProjectForm({ mode, project, templates, onClose, onSaved, onRefresh, onRemoved }: Props) {
  const editing = mode === "edit" && !!project;
  const repoless = mode === "norepo" || (editing && !project?.repo);
  const [path, setPath] = useState(project?.repo ?? "");
  const [info, setInfo] = useState<RepoInspection | null>(null);
  const [inspecting, setInspecting] = useState(false);
  const [url, setUrl] = useState("");
  const [parent, setParent] = useState("");
  const [folder, setFolder] = useState("");
  const [folderTouched, setFolderTouched] = useState(false);
  const [working, setWorking] = useState(false);
  const [madePath, setMadePath] = useState<string | null>(null);
  const [name, setName] = useState(project?.name ?? "");
  const [slug, setSlug] = useState(project?.slug ?? "");
  const [slugTouched, setSlugTouched] = useState(false);
  const [base, setBase] = useState(project?.base_branch ?? "");
  const [test, setTest] = useState(project?.test_command ?? "");
  const [setup, setSetup] = useState(project?.setup_command ?? "");
  const [files, setFiles] = useState<string[]>(project?.copy_files ?? []);
  const [extra, setExtra] = useState("");
  const [autonomy, setAutonomy] = useState(project?.autonomy ?? 1);
  const [sel, setSel] = useState<string[]>(() => {
    if (project) return project.teams;
    const first = templates.find((t) => t.kind === (mode === "norepo" ? "report" : "code")) ?? templates[0];
    return first ? [first.slug] : [];
  });
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  // Thêm project: lấy server từ .mcp.json của repo sau khi tạo (mặc định bật).
  const [importMcp, setImportMcp] = useState(true);
  // Project đã tạo nhưng bước lấy MCP báo lỗi: giữ form để người dùng đọc lỗi, project không bị huỷ.
  const [created, setCreated] = useState<{ def: ProjectDef; error: string } | null>(null);
  // Tin CLAUDE.md/AGENTS.md của repo: thêm project thì bật cho mở/tạo, tắt cho clone (repo lạ); sửa thì giữ giá trị đang lưu.
  const [trustGuidance, setTrustGuidance] = useState(project ? project.trust_repo_guidance : mode !== "clone");
  const mcpDirty = useRef(false);
  const lessonsDirty = useRef(false);
  const mcpScope = useMemo(() => ({ kind: "project" as const, slug: project?.slug ?? "" }), [project?.slug]);

  const setMcpDirty = useCallback((d: boolean) => { mcpDirty.current = d; }, []);
  const setLessonsDirty = useCallback((d: boolean) => { lessonsDirty.current = d; }, []);
  const embeddedDirty = () => mcpDirty.current || lessonsDirty.current;

  async function closeForm() {
    if (embeddedDirty() && !(await askConfirm(UNSAVED_MSG, UNSAVED_OPTS))) return;
    onClose();
  }

  // Sửa project: đọc repo để có danh sách nhánh và file .env, giữ nguyên giá trị đang lưu.
  useEffect(() => {
    if (project?.repo) api.inspectRepo(project.repo).then(setInfo).catch((e) => setError(String(e)));
  }, [project?.repo]);

  async function inspect(dir: string) {
    if (editing || !dir.trim()) return;
    setInspecting(true);
    setError(null);
    setInfo(null);
    try {
      const r = await api.inspectRepo(dir.trim());
      setInfo(r);
      setPath(r.root);
      setName(r.name);
      setSlug(r.slug);
      setBase(r.base_branch ?? "main");
      setTest(r.test_command ?? "");
      setSetup(r.setup_command ?? "");
      setFiles(r.local_files);
    } catch (e) {
      setError(String(e));
    } finally {
      setInspecting(false);
    }
  }

  async function browse() {
    const picked = await open({ directory: true, multiple: false, title: "Chọn thư mục repo của project" });
    if (typeof picked === "string") {
      setPath(picked);
      await inspect(picked);
    }
  }

  async function pickParent() {
    const picked = await open({ directory: true, multiple: false, title: "Chọn thư mục chứa repo" });
    if (typeof picked === "string") setParent(picked);
  }

  // Clone hoặc tạo repo xong thì đọc repo và đi tiếp như chế độ mở thư mục.
  async function makeRepo() {
    setWorking(true);
    setError(null);
    try {
      const made = mode === "clone"
        ? await api.cloneRepo(url.trim(), parent, folder.trim())
        : await api.createRepo(parent, folder.trim());
      setMadePath(made);
      setPath(made);
      setWorking(false);
      await inspect(made);
    } catch (e) {
      setError(String(e));
      setWorking(false);
    }
  }

  const candidates = Array.from(new Set([...(info?.local_files ?? []), ...(project?.copy_files ?? [])]));
  const extraFiles = extra.split(",").map((f) => f.trim()).filter(Boolean);
  const needsRepoStep = mode === "open" || mode === "clone" || mode === "create";
  const blocked = needsRepoStep && (!info || !!info.used_by || info.branches.length === 0);
  const showFields = editing || mode === "norepo" || !!info;
  const invalid = !name.trim()
    ? "Nhập tên project."
    : !SLUG.test(slug) ? "Mã chỉ gồm chữ, số, '-' và '_'."
    : !repoless && !base.trim() ? "Chọn nhánh gốc."
    : sel.length === 0 ? "Chọn ít nhất một team."
    : null;
  const makeReady = mode === "clone"
    ? !!url.trim() && !!parent && !!folder.trim()
    : !!parent && !!folder.trim();

  function toggleTeam(s: string, on: boolean) {
    setSel(on ? [...sel, s] : sel.filter((x) => x !== s));
  }

  async function save() {
    if (blocked || invalid) return;
    // Sửa project: nếu editor MCP nhúng còn thay đổi chưa lưu thì hỏi trước, vì lưu project sẽ bỏ các thay đổi đó.
    if (editing && embeddedDirty() && !(await askConfirm(UNSAVED_MSG, UNSAVED_OPTS))) return;
    setSaving(true);
    setError(null);
    const input: ProjectInput = {
      slug,
      name: name.trim(),
      repo: editing || repoless ? "" : path,
      base_branch: repoless ? project?.base_branch ?? "main" : base.trim(),
      test_command: repoless ? null : test.trim() || null,
      setup_command: repoless ? null : setup.trim() || null,
      copy_files: repoless ? [] : Array.from(new Set([...files, ...extraFiles])),
      autonomy,
      teams: sel,
      trust_repo_guidance: repoless ? project?.trust_repo_guidance ?? true : trustGuidance,
    };
    try {
      if (editing) {
        onSaved(await api.updateProject(input));
        return;
      }
      const def = await api.createProject(input);
      const names = info?.mcp_json_servers ?? [];
      if (importMcp && names.length > 0) {
        let problem: string | null = null;
        try {
          const res = await api.mcpImport({ kind: "project", slug: def.slug }, "mcp-json", names);
          const bad = res.filter((r) => r.outcome === "skipped");
          if (bad.length > 0) problem = bad.map((r) => `${r.name}: ${r.reason ?? "bị bỏ qua"}`).join("; ");
        } catch (e) {
          problem = String(e);
        }
        if (problem) {
          setCreated({ def, error: problem });
          return;
        }
      }
      onSaved(def);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  async function remove() {
    if (!project) return;
    const ok = await askConfirm(
      `Gỡ project "${project.name}" khỏi app?\n\nXoá file projects/${project.slug}.toml và projects/${project.slug}.lessons.md (bài học của project). Repo, các nhánh studio/* và lịch sử chat vẫn giữ nguyên.`,
      { okLabel: "Gỡ project", cancelLabel: "Thôi" },
    );
    if (!ok) return;
    try {
      await api.removeProject(project.slug);
      onRemoved(project.slug);
    } catch (e) {
      setError(String(e));
    }
  }

  // Khi sửa, giá trị đang lưu được giữ; app chỉ đưa lệnh nó đoán được làm gợi ý.
  const suggest = (current: string, suggested: string | null | undefined, apply: (v: string) => void) =>
    editing && suggested && current.trim() !== suggested ? (
      <small className="suggest">
        Gợi ý: <code>{suggested}</code> <button type="button" className="link" onClick={() => apply(suggested)}>Dùng gợi ý</button>
      </small>
    ) : null;

  const branchWarning = info?.current_branch && base && info.current_branch !== base
    ? `Repo đang ở nhánh '${info.current_branch}'. App merge việc vào '${base}' ngay trong thư mục repo, nên lúc bấm Merge repo cần đang ở nhánh '${base}'.`
    : null;

  const intro = editing
    ? repoless
      ? "Đổi tên, nấc tự động và team gắn vào project."
      : "Đổi tên, nhánh gốc, lệnh test/setup, file cục bộ, nấc tự động và team. Repo của project không đổi được."
    : mode === "norepo"
      ? "Project chỉ có thư mục báo cáo do app quản lý, không gắn repo. Chỉ gắn được team báo cáo."
      : mode === "clone"
        ? "Dán địa chỉ git, chọn thư mục chứa repo. App clone về rồi đọc repo để điền sẵn nhánh và lệnh test."
        : mode === "create"
          ? "Chọn thư mục chứa repo và đặt tên thư mục. App chạy git init với nhánh main."
          : "Chọn thư mục repo git trên máy. App đọc repo để điền sẵn nhánh, lệnh test và lệnh cài thư viện; bạn sửa lại nếu cần.";

  const repoPickDone = !!madePath && (inspecting || !!info);
  const ordered = sel.map((s) => templates.find((t) => t.slug === s) ?? ({ slug: s, name: s, lead: "", members: [], kind: "code", max_review_rounds: 0 } as TeamTemplate));

  return (
    <div className="modal-backdrop" onClick={created ? undefined : closeForm}>
      <div className="modal project-form" onClick={(e) => e.stopPropagation()}>
        <h2>{editing ? `Sửa project ${project?.name}` : TITLES[mode as AddMode]}</h2>
        <p className="muted">{intro}</p>

        {mode === "open" && (
          <label className="field">
            <span>Thư mục repo</span>
            <div className="row">
              <input
                value={path}
                placeholder="D:\code\du-an-cua-ban"
                onChange={(e) => setPath(e.target.value)}
                onBlur={() => path.trim() && path !== info?.root && inspect(path)}
                onKeyDown={(e) => e.key === "Enter" && inspect(path)}
              />
              <button type="button" onClick={browse} disabled={inspecting}>Chọn…</button>
            </div>
          </label>
        )}

        {(mode === "clone" || mode === "create") && !repoPickDone && (
          <>
            {mode === "clone" && (
              <label className="field">
                <span>Địa chỉ repo</span>
                <input
                  value={url}
                  disabled={working || !!madePath}
                  placeholder="https://github.com/ten/repo.git"
                  onChange={(e) => {
                    setUrl(e.target.value);
                    if (!folderTouched) setFolder(folderFromUrl(e.target.value));
                  }}
                />
              </label>
            )}
            <label className="field">
              <span>Thư mục chứa repo</span>
              <div className="row">
                <input value={parent} disabled={working || !!madePath} placeholder="D:\code" onChange={(e) => setParent(e.target.value)} />
                <button type="button" onClick={pickParent} disabled={working || !!madePath}>Chọn…</button>
              </div>
            </label>
            <label className="field">
              <span>Tên thư mục repo</span>
              <input
                value={folder}
                disabled={working || !!madePath}
                onChange={(e) => {
                  setFolder(e.target.value);
                  setFolderTouched(true);
                }}
              />
            </label>
            {working && <p className="muted">{mode === "clone" ? "Đang clone… (repo lớn có thể mất vài phút)" : "Đang tạo repo…"}</p>}
            <div className="row">
              <button type="button" className="primary" onClick={() => (madePath ? inspect(madePath) : makeRepo())} disabled={working || (!madePath && !makeReady)}>
                {madePath ? "Đọc lại repo" : mode === "clone" ? "Clone" : "Tạo repo"}
              </button>
            </div>
          </>
        )}

        {(mode === "clone" || mode === "create") && repoPickDone && (
          <label className="field">
            <span>Thư mục repo</span>
            <input value={path} readOnly />
          </label>
        )}

        {editing && !repoless && (
          <label className="field">
            <span>Thư mục repo</span>
            <input value={path} readOnly />
          </label>
        )}
        {editing && repoless && <p className="muted">Project không có repo: chỉ dùng thư mục báo cáo do studio quản lý.</p>}

        {inspecting && <p className="muted">Đang đọc repo…</p>}
        {info && (
          <div className="repo-facts">
            {info.stack.length > 0 && <span>Nhận ra: {info.stack.map((s) => <span key={s} className="badge">{s}</span>)}</span>}
            {!editing && info.mcp_json_servers.length > 0 && (
              <div>
                <span>Repo có .mcp.json: {info.mcp_json_servers.join(", ")}</span>
                <label className="check">
                  <input type="checkbox" checked={importMcp} onChange={(e) => setImportMcp(e.target.checked)} />
                  Lấy các server này sau khi tạo project
                </label>
              </div>
            )}
            {!editing && info.used_by &&<p className="error">Repo này đã có project '{info.used_by}'. Chọn project đó trong danh sách thay vì thêm lại.</p>}
            {!editing && info.warnings.map((w) => <p key={w} className="warn">{w}</p>)}
            {branchWarning && <p className="warn">{branchWarning}</p>}
          </div>
        )}

        {showFields && (
          <>
            <div className="field-grid">
              <label className="field">
                <span>Tên project</span>
                <input
                  value={name}
                  onChange={(e) => {
                    setName(e.target.value);
                    if (mode === "norepo" && !slugTouched) setSlug(slugify(e.target.value));
                  }}
                />
              </label>
              <label className="field">
                <span>Mã</span>
                <input
                  value={slug}
                  readOnly={editing}
                  onChange={(e) => {
                    setSlug(e.target.value);
                    setSlugTouched(true);
                  }}
                />
                <small>Lưu ở projects/{slug || "…"}.toml</small>
              </label>
            </div>

            {!repoless && (
              <>
                <label className="field">
                  <span>Nhánh gốc</span>
                  {info && info.branches.length > 0 ? (
                    <select value={base} onChange={(e) => setBase(e.target.value)}>
                      {!info.branches.includes(base) && <option value={base}>{base || "chọn nhánh"}</option>}
                      {info.branches.map((b) => <option key={b} value={b}>{b}{b === info.current_branch ? " (đang checkout)" : ""}</option>)}
                    </select>
                  ) : (
                    <input value={base} onChange={(e) => setBase(e.target.value)} />
                  )}
                  <small>Mỗi việc tách nhánh studio/&lt;tên&gt; từ nhánh này và merge về đây khi bạn bấm Merge.</small>
                </label>

                <label className="field">
                  <span>Lệnh test</span>
                  <input value={test} placeholder="ví dụ: npm test" onChange={(e) => setTest(e.target.value)} />
                  <small>{test.trim() ? "Tester và reviewer chạy lệnh này để kiểm code." : "Chưa có lệnh test: tester chỉ đọc code, không chạy được test."}</small>
                  {suggest(test, info?.test_command, setTest)}
                </label>

                <label className="field">
                  <span>Lệnh setup</span>
                  <input value={setup} placeholder="ví dụ: npm ci" onChange={(e) => setSetup(e.target.value)} />
                  <small>Chạy một lần khi tạo mỗi việc, vì worktree mới chưa có thư viện. Tối đa 15 phút.</small>
                  {suggest(setup, info?.setup_command, setSetup)}
                </label>

                <div className="field">
                  <span>File cục bộ chép sang mỗi việc</span>
                  {candidates.map((f) => (
                    <label key={f} className="check">
                      <input
                        type="checkbox"
                        checked={files.includes(f)}
                        onChange={(e) => setFiles(e.target.checked ? [...files, f] : files.filter((x) => x !== f))}
                      />
                      <code>{f}</code>
                    </label>
                  ))}
                  <input value={extra} placeholder="Thêm đường dẫn khác, cách nhau bằng dấu phẩy" onChange={(e) => setExtra(e.target.value)} />
                  <small>File không nằm trong git, như .env. Được chép vào worktree, không bao giờ được commit.</small>
                </div>

                <div className="field">
                  <label className="check">
                    <input type="checkbox" checked={trustGuidance} onChange={(e) => setTrustGuidance(e.target.checked)} aria-describedby="guidance-help" />
                    Tin hướng dẫn của repo (CLAUDE.md, AGENTS.md)
                  </label>
                  <small id="guidance-help">Nội dung được đưa vào lời dặn của mọi vai; repo lạ có thể chứa lời dặn độc.</small>
                  {info && (
                    <small className="muted" role="status">
                      {info.guidance_files.length === 0
                        ? "Repo không có CLAUDE.md/AGENTS.md"
                        : info.guidance_files
                            .map((g) => `${g.name} · ${g.chars.toLocaleString("vi-VN")} ký tự${g.truncated ? " (chỉ nạp 8.000 ký tự đầu)" : ""}`)
                            .join("; ")}
                    </small>
                  )}
                </div>
              </>
            )}

            <div className="field">
              <span>Nấc tự động</span>
              <label className="check">
                <input type="radio" checked={autonomy === 1} onChange={() => setAutonomy(1)} />
                1: bạn duyệt kế hoạch và bấm Merge
              </label>
              <label className="check">
                <input type="radio" checked={autonomy === 2} onChange={() => setAutonomy(2)} />
                2: kế hoạch tự duyệt, bạn chỉ bấm Merge
              </label>
              <small>Nấc 3 (tự merge việc rủi ro thấp) mở sau khi app qua bộ đánh giá.</small>
            </div>

            <div className="field team-section">
              <span>Team của project</span>
              {templates.map((t) => {
                const off = repoless && t.kind === "code";
                return (
                  <label key={t.slug} className={`check team-opt${off ? " off" : ""}`}>
                    <input type="checkbox" disabled={off} checked={sel.includes(t.slug)} onChange={(e) => toggleTeam(t.slug, e.target.checked)} />
                    <span>
                      <strong>{t.name}</strong> <span className="tag kind">{KIND_LABEL[t.kind]}</span>
                      <small className="team-members"> {t.lead}{t.members.length > 0 ? ` điều phối ${t.members.join(", ")}` : ""}</small>
                      {off && <small className="team-members"> · Team code cần project có repo</small>}
                    </span>
                  </label>
                );
              })}
              {ordered.length > 0 && (
                <ol className="team-order">
                  {ordered.map((t, i) => (
                    <li key={t.slug}>
                      <span>{t.name}</span>
                      {i === 0
                        ? <span className="tag default">mặc định</span>
                        : <button type="button" className="link" onClick={() => setSel([t.slug, ...sel.filter((x) => x !== t.slug)])}>Đặt mặc định</button>}
                    </li>
                  ))}
                </ol>
              )}
              {sel.length === 0 && <small className="error">Phải giữ ít nhất một team.</small>}
            </div>
          </>
        )}

        {editing && project && (
          <section className="field" aria-label="MCP của project">
            <span>MCP</span>
            <McpServers scope={mcpScope} hasRepo={!!project.repo} onDirty={setMcpDirty} />
          </section>
        )}

        {editing && project && (
          <section className="field" aria-label="Bài học của project">
            <span>Bài học</span>
            <Lessons slug={project.slug} onDirty={setLessonsDirty} onChanged={onRefresh} />
          </section>
        )}

        {error && <p className="error" role="alert">{error}</p>}
        {!error && showFields && invalid && <p className="muted">{invalid}</p>}
        {created && (
          <div role="alert">
            <p className="error">Đã tạo project "{created.def.name}", nhưng lấy server từ .mcp.json chưa trọn vẹn: {created.error}</p>
            <p className="muted">Project không bị huỷ. Bạn thử lại ở Sửa project &gt; MCP &gt; Lấy từ .mcp.json.</p>
            <div className="row">
              <span style={{ flex: 1 }} />
              <button type="button" className="primary" autoFocus onClick={() => onSaved(created.def)}>Đóng</button>
            </div>
          </div>
        )}
        {!created && (
          <div className="row">
            {editing && <button type="button" className="stop" onClick={remove}>Gỡ project</button>}
            <span style={{ flex: 1 }} />
            <button type="button" onClick={closeForm} disabled={working}>Huỷ</button>
            <button type="button" className="primary" onClick={save} disabled={saving || working || blocked || !!invalid || !showFields}>
              {saving ? "Đang lưu…" : editing ? "Lưu" : "Thêm project"}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
