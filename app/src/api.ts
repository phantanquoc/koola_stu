// KOOLA_Studio: gọi lõi Rust qua lệnh Tauri. Kiểu khớp với studio-engine; sau này sinh tự động bằng ts-rs.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface AgentDef {
  name: string;
  description: string;
  model: string;
  effort: string | null;
  runtime: "claude-sdk" | "managed-agents";
  tools: string[];
  /** null: dùng mặc định của runner. */
  maxTurns: number | null;
  prompt: string;
}

/** Nguồn của một định nghĩa: đóng sẵn, đóng sẵn nhưng đã sửa, hoặc người dùng tự tạo. */
export type DefSource = "builtin" | "modified" | "custom";
/** used_by: mã các team đang dùng vai này. */
/** capability do backend tính: "viết code" | "chạy lệnh, không sửa file" | "chỉ đọc". */
export type AgentView = AgentDef & { source: DefSource; used_by: string[]; capability: string };
export interface AgentInput {
  name: string;
  description: string;
  model: string;
  effort: string | null;
  tools: string[];
  maxTurns: number | null;
  prompt: string;
}
export interface SaveResult<T> { item: T; warnings: string[] }

/** Project: repo (có thể không có) + danh sách team mẫu; team đầu tiên là mặc định. */
export interface ProjectDef {
  slug: string;
  name: string;
  /** null: project không có repo. */
  repo: string | null;
  base_branch: string;
  test_command: string | null;
  setup_command: string | null;
  copy_files: string[];
  /** 1: duyệt kế hoạch và merge tay; 2: kế hoạch tự duyệt, merge tay. */
  autonomy: number;
  /** Mã các team mẫu được gắn vào project; phần tử đầu là team mặc định. */
  teams: string[];
  /** Đưa CLAUDE.md / AGENTS.md của repo vào lời dặn của mọi vai (file cũ thiếu = true). */
  trust_repo_guidance: boolean;
}

/** Project kèm thư mục báo cáo do app quản lý (work/<project>) và số bài học chờ duyệt. */
export type ProjectView = ProjectDef & { report_dir: string; pending_lessons: number };

/** Bài học của project: một dòng, tối đa 300 ký tự; tối đa 30 bài đang dùng. */
export interface Lesson { id: string; text: string; source: string | null }
export interface LessonList { active: Lesson[]; pending: Lesson[] }

/** File hướng dẫn của repo (CLAUDE.md / AGENTS.md ở thư mục gốc). truncated: chỉ nạp 8000 ký tự đầu. */
export interface GuidanceFile { name: string; chars: number; truncated: boolean }

/** "code": làm việc trong worktree rồi merge; "report": ghi báo cáo vào thư mục của app, chỉ đọc repo. */
export type TeamKind = "code" | "report";

/** Team mẫu dùng chung, nằm trong teams/<slug>.toml. */
export interface TeamTemplate {
  slug: string;
  name: string;
  lead: string;
  members: string[];
  kind: TeamKind;
  max_review_rounds: number;
}

/** used_by: mã các project đang gắn team này. */
export type TeamView = TeamTemplate & { source: DefSource; used_by: string[] };
export interface TeamInput {
  slug: string;
  name: string;
  lead: string;
  members: string[];
  kind: TeamKind;
  max_review_rounds: number;
}

/** Kết quả đọc thư mục repo, để điền sẵn form thêm project. */
export interface RepoInspection {
  root: string;
  picked_subdir: boolean;
  branches: string[];
  current_branch: string | null;
  base_branch: string | null;
  dirty: boolean;
  name: string;
  slug: string;
  stack: string[];
  test_command: string | null;
  setup_command: string | null;
  /** File .env* git không theo dõi: nên chép sang worktree của mỗi việc. */
  local_files: string[];
  used_by: string | null;
  warnings: string[];
  /** Tên các MCP server khai báo trong .mcp.json của repo (rỗng nếu không có file). */
  mcp_json_servers: string[];
  guidance_files: GuidanceFile[];
}

export interface ProjectInput {
  slug: string;
  name: string;
  /** Chỉ dùng khi thêm; repo của project đã có không đổi được. "" = project không có repo. */
  repo: string;
  base_branch: string;
  test_command: string | null;
  setup_command: string | null;
  copy_files: string[];
  autonomy: number;
  /** Mã các team mẫu; phần tử đầu là team mặc định. */
  teams: string[];
  trust_repo_guidance: boolean;
}

export interface ConversationRow {
  id: string;
  /** Mã project. */
  team: string;
  team_template: string | null;
  title: string;
  session_id: string | null;
  created_at: string;
  updated_at: string;
}

export interface PlanBody {
  title: string;
  goal: string;
  workspace: string;
  steps: string[];
  files: string[];
  acceptance_criteria: string[];
  risks: string[];
  risk_level: "low" | "medium" | "high";
}

export interface PlanRow {
  id: string;
  conversation_id: string;
  version: number;
  /** `approving`: engine đang tạo/chuẩn bị việc và mở lượt lead; lỗi thì quay về `proposed` kèm `approve_error`. */
  status: "proposed" | "approving" | "approved" | "superseded";
  body: PlanBody;
  created_by_run: string | null;
  approved_at: string | null;
  approved_by: "user" | "auto" | null;
  execution_run: string | null;
  workspace_id: string | null;
  created_at: string;
  /** Lý do lần duyệt gần nhất thất bại (kế hoạch đã quay về `proposed`); null khi không có lỗi. */
  approve_error: string | null;
}

export interface TurnRow {
  id: string;
  turn: "chat" | "execute";
  user_message: string | null;
  status: "running" | "done" | "error" | "cancelled";
  result: string | null;
  error: string | null;
  /** Chi phí riêng của lượt lead (bằng lead_cost_usd). */
  cost_usd: number | null;
  /** Chi phí riêng của lượt lead, không phải tổng tích luỹ của phiên SDK; null khi không rõ. */
  lead_cost_usd: number | null;
  /** Tổng chi phí mọi lượt con cháu của lượt lead (bỏ qua lượt không rõ chi phí). */
  members_cost_usd: number;
  /** lead + thành viên: chi phí của cả team cho lượt này. */
  team_cost_usd: number;
  /** Số lượt đã kết thúc trong cây (kể cả lead) không rõ chi phí; > 0 thì tổng là cận dưới. */
  unknown_cost_runs: number;
  started_at: string;
  finished_at: string | null;
}

export interface ConversationDetail {
  conversation: ConversationRow;
  turns: TurnRow[];
  plans: PlanRow[];
}

export interface RunRow {
  id: string;
  team: string;
  team_template: string | null;
  agent: string;
  runtime: string;
  model: string;
  status: string;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number | null;
  worktree: string;
  parent_run_id: string | null;
  depth: number;
  workspace_id: string | null;
  conversation_id: string | null;
  turn: "chat" | "execute" | null;
  started_at: string;
}

export interface WorkspaceRow {
  id: string;
  team: string;
  team_template: string | null;
  name: string;
  branch: string;
  path: string;
  base_branch: string;
  base_commit: string;
  status: "open" | "ready" | "merged" | "discarded";
  summary: string | null;
  merge_commit: string | null;
  mode: WorkspaceMode;
  /** Có giá trị khi việc đang ở giữa một lần cập nhật bị xung đột. */
  conflict_files: string[] | null;
  /** Đã merge/huỷ nhưng chưa dọn được thư mục việc. */
  cleanup_pending: boolean;
  /** Lúc worktree chuẩn bị xong (chép file, setup); null = chưa xong, duyệt lại sẽ chuẩn bị lại. */
  prepared_at: string | null;
  /** Tiêu đề commit gộp do lead đặt lúc xin merge; null thì dùng tiêu đề kế hoạch. */
  commit_title: string | null;
  /** Test bị xoá/đổi tên có chủ đích do lead khai báo lúc xin merge; null = không khai báo. Chỉ có hiệu lực khi `removed_tests_commit` là HEAD hiện tại (xem `gate.removed_tests`). */
  removed_tests: RemovedTest[] | null;
  /** HEAD lúc khai báo. */
  removed_tests_commit: string | null;
  created_at: string;
  updated_at: string;
}

/** Một test việc cố ý xoá hoặc đổi tên, kèm lý do (mã thô đúng như engine liệt kê ở test bị mất). */
export interface RemovedTest { test: string; reason: string }
/** `direct` chỉ còn ở việc cũ (chế độ sửa trực tiếp đã bị gỡ): hiện như lịch sử. */
export type WorkspaceMode = "worktree" | "direct";
export interface Verdict { passed: boolean; summary: string; agent: string; at: string; current: boolean }
/** Lần chạy test của engine cho HEAD của việc (so với baseline của commit gốc). */
export interface TestRun {
  id: string;
  status: "running" | "passed" | "failed" | "error" | "cancelled";
  commit_sha: string;
  /** Áp dụng đúng bản code hiện tại của worktree. */
  current: boolean;
  /** Test hỏng mà baseline không hỏng. */
  new_failures: string[];
  /** Test đang qua ở baseline mà HEAD không còn. */
  missing: string[];
  report_format: "jest-json" | "junit" | "node-test" | "exit-code" | null;
  /** Mã lý do bị chặn chỉ vì mã thoát (không có test mới hỏng; có thể kèm test bị mất); null nếu không thuộc loại này. */
  block_reason: string | null;
  /** Câu giải thích vì sao HỎNG (cùng câu với cổng và request_merge); null khi không HỎNG. */
  block_text: string | null;
  output_tail: string | null;
  /** Chỉ có kết quả theo cách đặt mã test cũ cho HEAD này: không dùng để qua cổng. */
  stale_scheme: boolean;
  /** Chỉ có nghĩa khi `stale_scheme`: có lần chạy lại đang chạy/đã đặt lịch không. */
  rerunning: boolean;
  started_at: string;
  finished_at: string | null;
}
export interface Gate {
  ok: boolean;
  missing: string[];
  test_run: TestRun | null;
  review: Verdict | null;
  test_required: boolean;
  /** Khai báo test bị xoá/đổi tên đang có hiệu lực ở HEAD hiện tại (cổng đang dùng). */
  removed_tests: RemovedTest[];
}
export type WorkspaceView = WorkspaceRow & { gate: Gate; can_resume: boolean; running: boolean; merge_in_progress: boolean };
export interface MergeCheck { state: "clean" | "conflict" | "unknown" | "not_applicable"; files: string[]; error: string | null }
export interface SyncResult { state: "up_to_date" | "merged" | "conflict"; files: string[]; run_id: string | null }

export interface WorkspaceDiff {
  stat: string;
  patch: string;
  truncated: boolean;
}

type RunEventBody =
  | { type: "text"; text: string }
  | { type: "tool_use"; id: string; name: string; input: unknown }
  | { type: "tool_result"; tool_use_id: string; is_error: boolean; content: string }
  | { type: "usage"; usage: Record<string, number> }
  | { type: "done"; result: string; num_turns: number; cost_usd: number | null; duration_ms: number }
  | { type: "error"; message: string; cost_usd?: number | null; usage?: Record<string, number>; num_turns?: number; subtype?: string }
  | { type: "mcp_status"; servers: McpServerState[] }
  | { type: "notice"; message: string };

export type RunEvent = { run_id: string; agent: string; parent_run_id: string | null; seq: number } & RunEventBody;

export interface RunStatus {
  run_id: string;
  agent: string;
  team: string;
  parent_run_id: string | null;
  status: "running" | "done" | "error" | "cancelled";
}

export type StudioEvent =
  | ({ kind: "run" } & RunEvent)
  | ({ kind: "status" } & RunStatus)
  | ({ kind: "workspace" } & WorkspaceRow)
  | ({ kind: "plan" } & PlanRow)
  | ({ kind: "conversation" } & ConversationRow);

export interface Settings {
  has_api_key: boolean;
  sdk_uses_api_key: boolean;
  managed_agents_enabled: boolean;
  api_key_source: "keychain" | "env" | null;
}

export interface RunDetail {
  run: RunRow;
  events: RunEvent[];
}

export type FileRootKind = "repo" | "task" | "report";
/** Gốc cây tệp: repo của project, worktree của một việc (task = id việc), hoặc thư mục báo cáo. */
export interface FileRootRef { project: string; kind: FileRootKind; task?: string | null }
export interface FileRoot { kind: FileRootKind; task: string | null; label: string; name: string; parent: string; path: string; has_base: boolean; exists: boolean }
export interface DirEntry { name: string; rel: string; kind: "dir" | "file" | "link"; size: number | null; mtime_ms: number | null }
export interface DirListing { entries: DirEntry[]; total: number; truncated: boolean }
/** `dir`: repo/worktree lồng nhau mà git báo là một mục chưa theo dõi; đó là THƯ MỤC có trên đĩa (không có "/" cuối, status "added", không đếm dòng). */
export interface FileChange { path: string; status: "added" | "modified" | "deleted"; added: number | null; removed: number | null; dir: boolean }
/** Trạng thái nhẹ của một đường dẫn (gốc báo cáo: change null, ignored false). */
export interface FileStatus { change: FileChange | null; ignored: boolean; git_error: string | null }
export interface TreeStatus { base: string | null; changes: FileChange[]; ignored: string[]; git_error: string | null }
export interface FileStat { path: string; exists: boolean; is_dir: boolean; size: number | null; mtime_ms: number | null }
export interface FileContent { path: string; size: number; mtime_ms: number; kind: "text" | "binary"; text: string | null; truncated: boolean }
export interface FileDiff { patch: string; truncated: boolean }

// MCP server ngoài. Giá trị bí mật (header/env) không bao giờ quay lại giao diện: chỉ có TÊN khoá.
export type McpScope = { kind: "shared" } | { kind: "project"; slug: string };
export type McpSource = "claude-user" | "claude-local" | "mcp-json" | "manual";
export type McpType = "http" | "sse" | "stdio";
/** Dạng phẳng backend trả về; trường rỗng/false bị lược bỏ. */
export interface McpServerDef {
  name: string;
  type: McpType;
  url?: string;
  command?: string;
  args?: string[];
  headers?: string[];
  env?: string[];
  read_only?: boolean;
  always_load?: boolean;
  source: McpSource;
}
export interface McpServerItem {
  def: McpServerDef;
  tier: "shared" | "project";
  /** Server dùng chung bị project tắt thì false. */
  enabled: boolean;
  /** Dòng dùng chung: bị server của project cùng tên (không phân biệt hoa thường) đè lên. Dòng của project: đè lên một server dùng chung cùng tên. */
  overridden: boolean;
  missing_secrets: string[];
}
/** "keep": giữ giá trị đã lưu; {set}: đặt giá trị mới. */
export type SecretEdit = "keep" | { set: string };
export interface McpSecretField { key: string; edit: SecretEdit }
export interface McpServerInput {
  name: string;
  original_name?: string | null;
  type: McpType;
  url?: string | null;
  command?: string | null;
  args: string[];
  headers: McpSecretField[];
  env: McpSecretField[];
  read_only: boolean;
  always_load: boolean;
}
export interface SaveMcpResult { item: McpServerItem; warnings: string[] }
export interface ImportCandidate {
  name: string;
  source: McpSource;
  def: McpServerDef | null;
  exists: boolean;
  /** Tầng project: có server dùng chung cùng tên (không phân biệt hoa thường). */
  overrides_shared: boolean;
  warnings: string[];
  error: string | null;
}
export interface ImportGroup { source: McpSource; label: string; candidates: ImportCandidate[]; error: string | null }
export interface ImportResult { name: string; outcome: "imported" | "updated" | "skipped" | "missing"; reason: string | null }
export interface McpServerState {
  name: string;
  status: "connected" | "failed" | "needs-auth" | "pending" | "disabled" | "skipped";
  error?: string;
  tools?: number;
  tools_read_only?: boolean;
}

export const api = {
  mcpList: (scope: McpScope) => invoke<McpServerItem[]>("mcp_list", { scope }),
  mcpSave: (scope: McpScope, input: McpServerInput) => invoke<SaveMcpResult>("mcp_save", { scope, input }),
  mcpDelete: (scope: McpScope, name: string) => invoke<string[]>("mcp_delete", { scope, name }),
  mcpSetOff: (slug: string, names: string[]) => invoke<string[]>("mcp_set_off", { slug, names }),
  mcpImportCandidates: (scope: McpScope) => invoke<ImportGroup[]>("mcp_import_candidates", { scope }),
  mcpImport: (scope: McpScope, source: McpSource, names: string[]) => invoke<ImportResult[]>("mcp_import", { scope, source, names }),
  mcpReimport: (scope: McpScope) => invoke<ImportResult[]>("mcp_reimport", { scope }),
  mcpParsePaste: (scope: McpScope, text: string, name?: string) =>
    invoke<ImportCandidate[]>("mcp_parse_paste", { scope, text, name: name || null }),
  mcpAddFromPaste: (scope: McpScope, text: string, name: string | undefined, names: string[]) =>
    invoke<ImportResult[]>("mcp_add_from_paste", { scope, text, name: name || null, names }),
  mcpProbe: (scope: McpScope, input: McpServerInput) => invoke<McpServerState>("mcp_probe", { scope, input }),
  fileRoots: (project: string) => invoke<FileRoot[]>("list_file_roots", { project }),
  listDir: (root: FileRootRef, rel: string) => invoke<DirListing>("list_dir", { root, rel }),
  treeStatus: (root: FileRootRef) => invoke<TreeStatus>("tree_status", { root }),
  fileStatus: (root: FileRootRef, rel: string) => invoke<FileStatus>("file_status", { root, rel }),
  statFile: (root: FileRootRef, rel: string) => invoke<FileStat>("stat_file", { root, rel }),
  readFile: (root: FileRootRef, rel: string) => invoke<FileContent>("read_file", { root, rel }),
  fileDiff: (root: FileRootRef, rel: string) => invoke<FileDiff>("file_diff", { root, rel }),
  revealFile: (root: FileRootRef, rel: string) => invoke<null>("reveal_file", { root, rel }),
  agents: () => invoke<AgentView[]>("list_agents"),
  /** Các công cụ gán được cho vai, theo thứ tự hiển thị (có sẵn trước, rồi "studio.<tên>"). */
  agentTools: () => invoke<string[]>("list_agent_tools"),
  saveAgent: (input: AgentInput, create: boolean) => invoke<SaveResult<AgentView>>("save_agent", { input, create }),
  deleteAgent: (name: string) => invoke<null>("delete_agent", { name }),
  resetAgent: (name: string) => invoke<AgentView>("reset_agent", { name }),
  projects: () => invoke<ProjectView[]>("list_projects"),
  teamTemplates: () => invoke<TeamView[]>("list_team_templates"),
  saveTeam: (input: TeamInput, create: boolean) => invoke<SaveResult<TeamView>>("save_team", { input, create }),
  deleteTeam: (slug: string) => invoke<null>("delete_team", { slug }),
  resetTeam: (slug: string) => invoke<TeamView>("reset_team", { slug }),
  inspectRepo: (path: string) => invoke<RepoInspection>("inspect_repo", { path }),
  cloneRepo: (url: string, parentDir: string, folderName: string) =>
    invoke<string>("clone_repo", { url, parentDir, folderName }),
  createRepo: (parentDir: string, folderName: string) => invoke<string>("create_repo", { parentDir, folderName }),
  createProject: (input: ProjectInput) => invoke<ProjectDef>("create_project", { input }),
  updateProject: (input: ProjectInput) => invoke<ProjectDef>("update_project", { input }),
  removeProject: (slug: string) => invoke<null>("remove_project", { slug }),
  lessonsList: (slug: string) => invoke<LessonList>("lessons_list", { slug }),
  lessonsApprove: (slug: string, id: string) => invoke<null>("lessons_approve", { slug, id }),
  lessonsUpdate: (slug: string, id: string, text: string) => invoke<Lesson>("lessons_update", { slug, id, text }),
  lessonsDelete: (slug: string, id: string) => invoke<null>("lessons_delete", { slug, id }),
  lessonsAdd: (slug: string, text: string) => invoke<Lesson>("lessons_add", { slug, text }),
  runs: () => invoke<RunRow[]>("list_runs"),
  run: (id: string) => invoke<RunDetail | null>("get_run", { id }),
  startRun: (req: {
    agent: string;
    prompt: string;
    /** Mã project. */
    team: string;
    team_template?: string;
    runtime?: string;
    max_budget_usd?: number;
    workspace?: string;
  }) =>
    invoke<{ id: string; worktree: string }>("start_run", { req }),
  workspaces: (team?: string) => invoke<WorkspaceView[]>("list_workspaces", { team: team ?? null }),
  workspaceDiff: (id: string) => invoke<WorkspaceDiff>("workspace_diff", { id }),
  checkMerge: (id: string) => invoke<MergeCheck>("check_merge", { id }),
  syncWorkspace: (id: string) => invoke<SyncResult>("sync_workspace", { id }),
  abortSync: (id: string) => invoke<WorkspaceView>("abort_sync", { id }),
  mergeWorkspace: (id: string, force: boolean) => invoke<WorkspaceView>("merge_workspace", { id, force }),
  discardWorkspace: (id: string) => invoke<WorkspaceView>("discard_workspace", { id }),
  cleanupWorkspace: (id: string) => invoke<WorkspaceView>("cleanup_workspace", { id }),
  stopWorkspace: (id: string) => invoke<WorkspaceView>("stop_workspace", { id }),
  resumeWorkspace: (id: string) => invoke<{ run_id: string }>("resume_workspace", { id }),
  cancelRun: (id: string) => invoke<number>("cancel_run", { id }),
  conversations: (team: string) => invoke<ConversationRow[]>("list_conversations", { team }),
  createConversation: (project: string, teamTemplate?: string | null) =>
    invoke<ConversationRow>("create_conversation", { project, teamTemplate: teamTemplate ?? null }),
  conversation: (id: string) => invoke<ConversationDetail | null>("get_conversation", { id }),
  sendChat: (conversationId: string, text: string) =>
    invoke<{ id: string; worktree: string }>("send_chat", { conversationId, text }),
  approvePlan: (planId: string) =>
    invoke<{ id: string; worktree: string }>("approve_plan", { planId }),
  settings: () => invoke<Settings>("get_settings"),
  saveSettings: (apiKey: string | null, sdkUsesApiKey: boolean) =>
    invoke<Settings>("save_settings", { apiKey, sdkUsesApiKey }),
  clearApiKey: () => invoke<Settings>("clear_api_key"),
  onStudioEvent: (cb: (ev: StudioEvent) => void): Promise<UnlistenFn> =>
    listen<StudioEvent>("studio-event", (e) => cb(e.payload)),
};
