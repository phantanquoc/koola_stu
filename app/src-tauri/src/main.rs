//! App desktop KOOLA_Studio: lõi Rust (`studio-engine`) chạy ngay trong tiến trình app.
//! Giao diện React gọi các lệnh bên dưới qua `invoke` và nghe event `studio-event`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use studio_core::{McpServerState, McpSource, ProjectDef};
use studio_engine::{
    AgentInput, AgentView, DirectChanges, SaveAgentResult, SaveTeamResult, TeamInput, TeamView, ConversationDetail, ConversationRow, DirListing, Engine, EngineConfig, FileContent, FileDiff, FileRoot, FileRootRef, FileStat, FileStatus,
    MergeCheck, ProjectInput, ProjectView, RepoInspection, ResumeStarted, RunDetail, RunRow, RuntimeSettings, StartRun, StartedRun,
    Lesson, Lessons, SyncResult, TreeStatus, WorkspaceDiff, WorkspaceView, ImportCandidate, ImportGroup, ImportResult, KeyringSecretStore, McpScope, McpServerInput, McpServerItem, SaveMcpResult,
};
use tauri::{Emitter, Manager};

struct AppState(Arc<Engine>);

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn anyhow_err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

/// API key nằm trong kho bí mật của hệ điều hành (Windows Credential Manager, macOS Keychain).
mod secret {
    const SERVICE: &str = "agent-studio";
    const USER: &str = "anthropic-api-key";

    fn entry() -> keyring::Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, USER)
    }

    pub fn load() -> Option<String> {
        entry().ok()?.get_password().ok().filter(|k| !k.trim().is_empty())
    }

    pub fn save(key: &str) -> keyring::Result<()> {
        entry()?.set_password(key)
    }

    pub fn clear() -> keyring::Result<()> {
        match entry()?.delete_credential() {
            Err(keyring::Error::NoEntry) => Ok(()),
            other => other,
        }
    }
}

#[derive(Serialize)]
struct Settings {
    #[serde(flatten)]
    runtime: RuntimeSettings,
    /// "keychain" | "env" | null: key đang dùng lấy từ đâu.
    api_key_source: Option<&'static str>,
}

fn current_key() -> (Option<String>, Option<&'static str>) {
    if let Some(k) = secret::load() {
        return (Some(k), Some("keychain"));
    }
    match std::env::var("ANTHROPIC_API_KEY").ok().filter(|k| !k.is_empty()) {
        Some(k) => (Some(k), Some("env")),
        None => (None, None),
    }
}

#[tauri::command]
async fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    let runtime = state.0.runtime_settings().await.map_err(anyhow_err)?;
    Ok(Settings { runtime, api_key_source: current_key().1 })
}

#[tauri::command]
async fn save_settings(
    state: tauri::State<'_, AppState>,
    api_key: Option<String>,
    sdk_uses_api_key: bool,
) -> Result<Settings, String> {
    if let Some(k) = api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        if !k.starts_with("sk-ant-") {
            return Err("API key của Anthropic bắt đầu bằng 'sk-ant-'".into());
        }
        secret::save(k).map_err(err)?;
    }
    state.0.configure(current_key().0, sdk_uses_api_key).await.map_err(anyhow_err)?;
    get_settings(state).await
}

#[tauri::command]
async fn clear_api_key(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    secret::clear().map_err(err)?;
    let sdk_uses = state.0.runtime_settings().await.map_err(anyhow_err)?.sdk_uses_api_key;
    state.0.configure(current_key().0, sdk_uses).await.map_err(anyhow_err)?;
    get_settings(state).await
}

/// Mọi vai (dựng sẵn và của người dùng), kèm nguồn và các team đang dùng.
#[tauri::command]
async fn list_agents(state: tauri::State<'_, AppState>) -> Result<Vec<AgentView>, String> {
    blocking(&state, |e| e.agent_views()).await
}

/// Tạo (`create` = true) hoặc sửa một vai. Tên vai không đổi được sau khi tạo.
#[tauri::command]
async fn save_agent(state: tauri::State<'_, AppState>, input: AgentInput, create: bool) -> Result<SaveAgentResult, String> {
    state.0.save_agent(input, create).await.map_err(anyhow_err)
}

/// Chỉ xoá được vai tự tạo và không team nào dùng.
#[tauri::command]
async fn delete_agent(state: tauri::State<'_, AppState>, name: String) -> Result<(), String> {
    state.0.delete_agent(&name).await.map_err(anyhow_err)
}

/// Bỏ bản sửa của vai dựng sẵn, trả về bản gốc.
#[tauri::command]
async fn reset_agent(state: tauri::State<'_, AppState>, name: String) -> Result<AgentView, String> {
    state.0.reset_agent(&name).await.map_err(anyhow_err)
}

/// Tool gán được cho một vai (tool có sẵn rồi `studio.<tên>`), theo thứ tự hiển thị.
#[tauri::command]
async fn list_agent_tools(state: tauri::State<'_, AppState>) -> Result<Vec<String>, String> {
    blocking(&state, |e| Ok(e.assignable_tools())).await
}

#[tauri::command]
async fn start_run(state: tauri::State<'_, AppState>, req: StartRun) -> Result<StartedRun, String> {
    state.0.start_run(req).await.map_err(anyhow_err)
}

#[tauri::command]
async fn list_runs(state: tauri::State<'_, AppState>) -> Result<Vec<RunRow>, String> {
    state.0.list_runs().await.map_err(anyhow_err)
}

#[tauri::command]
async fn get_run(state: tauri::State<'_, AppState>, id: String) -> Result<Option<RunDetail>, String> {
    state.0.get_run(&id).await.map_err(anyhow_err)
}

/// Danh sách project (kèm thư mục báo cáo của từng project).
#[tauri::command]
async fn list_projects(state: tauri::State<'_, AppState>) -> Result<Vec<ProjectView>, String> {
    blocking(&state, |e| e.project_views()).await
}

/// Các team mẫu dùng chung (code / report) để gắn vào project, kèm nguồn và các project đang gắn.
#[tauri::command]
async fn list_team_templates(state: tauri::State<'_, AppState>) -> Result<Vec<TeamView>, String> {
    blocking(&state, |e| e.team_views()).await
}

/// Tạo (`create` = true) hoặc sửa một team. Mã team không đổi được sau khi tạo.
#[tauri::command]
async fn save_team(state: tauri::State<'_, AppState>, input: TeamInput, create: bool) -> Result<SaveTeamResult, String> {
    state.0.save_team(input, create).await.map_err(anyhow_err)
}

/// Chỉ xoá được team tự tạo và không project nào gắn.
#[tauri::command]
async fn delete_team(state: tauri::State<'_, AppState>, slug: String) -> Result<(), String> {
    state.0.delete_team(&slug).await.map_err(anyhow_err)
}

/// Bỏ bản sửa của team dựng sẵn, trả về bản gốc.
#[tauri::command]
async fn reset_team(state: tauri::State<'_, AppState>, slug: String) -> Result<TeamView, String> {
    state.0.reset_team(&slug).await.map_err(anyhow_err)
}

/// Clone repo từ URL vào `parent_dir/folder_name`, trả về đường dẫn repo.
#[tauri::command]
async fn clone_repo(
    state: tauri::State<'_, AppState>,
    url: String,
    parent_dir: String,
    folder_name: String,
) -> Result<String, String> {
    state.0.clone_repo(&url, &parent_dir, &folder_name).await.map_err(anyhow_err)
}

/// Tạo repo git mới tại `parent_dir/folder_name`, trả về đường dẫn repo.
#[tauri::command]
async fn create_repo(state: tauri::State<'_, AppState>, parent_dir: String, folder_name: String) -> Result<String, String> {
    state.0.create_repo(&parent_dir, &folder_name).await.map_err(anyhow_err)
}

/// Đọc thư mục repo người dùng chọn để điền sẵn form thêm project.
#[tauri::command]
async fn inspect_repo(state: tauri::State<'_, AppState>, path: String) -> Result<RepoInspection, String> {
    state.0.inspect_repo(&path).await.map_err(anyhow_err)
}

#[tauri::command]
async fn create_project(state: tauri::State<'_, AppState>, input: ProjectInput) -> Result<ProjectDef, String> {
    state.0.create_project(input).await.map_err(anyhow_err)
}

#[tauri::command]
async fn update_project(state: tauri::State<'_, AppState>, input: ProjectInput) -> Result<ProjectDef, String> {
    state.0.update_project(input).await.map_err(anyhow_err)
}

/// Gỡ project khỏi app (chỉ xoá file cấu hình; repo và lịch sử giữ nguyên).
#[tauri::command]
async fn remove_project(state: tauri::State<'_, AppState>, slug: String) -> Result<(), String> {
    state.0.remove_project(&slug).await.map_err(anyhow_err)
}

/// Các gốc xem tệp của project: repo, việc đang mở, thư mục báo cáo.
#[tauri::command]
async fn list_file_roots(state: tauri::State<'_, AppState>, project: String) -> Result<Vec<FileRoot>, String> {
    state.0.list_file_roots(&project).await.map_err(anyhow_err)
}

#[tauri::command]
async fn list_dir(state: tauri::State<'_, AppState>, root: FileRootRef, rel: String) -> Result<DirListing, String> {
    state.0.list_dir(&root, &rel).await.map_err(anyhow_err)
}

#[tauri::command]
async fn tree_status(state: tauri::State<'_, AppState>, root: FileRootRef) -> Result<TreeStatus, String> {
    state.0.tree_status(&root).await.map_err(anyhow_err)
}

/// Trạng thái của một đường dẫn: rẻ hơn `tree_status` khi chỉ cần một tệp.
#[tauri::command]
async fn file_status(state: tauri::State<'_, AppState>, root: FileRootRef, rel: String) -> Result<FileStatus, String> {
    state.0.file_status(&root, &rel).await.map_err(anyhow_err)
}

#[tauri::command]
async fn stat_file(state: tauri::State<'_, AppState>, root: FileRootRef, rel: String) -> Result<FileStat, String> {
    state.0.stat_file(&root, &rel).await.map_err(anyhow_err)
}

#[tauri::command]
async fn read_file(state: tauri::State<'_, AppState>, root: FileRootRef, rel: String) -> Result<FileContent, String> {
    state.0.read_file(&root, &rel).await.map_err(anyhow_err)
}

#[tauri::command]
async fn file_diff(state: tauri::State<'_, AppState>, root: FileRootRef, rel: String) -> Result<FileDiff, String> {
    state.0.file_diff(&root, &rel).await.map_err(anyhow_err)
}

/// Hiện tệp trong trình quản lý tệp của hệ điều hành (không mở tệp bằng ứng dụng nào).
#[tauri::command]
async fn reveal_file(state: tauri::State<'_, AppState>, root: FileRootRef, rel: String) -> Result<(), String> {
    state.0.reveal_file(&root, &rel).await.map_err(anyhow_err)
}

/// Các việc kèm cổng merge (test và review đã áp dụng cho bản code hiện tại chưa), khả năng làm tiếp và trạng thái chạy.
#[tauri::command]
async fn list_workspaces(state: tauri::State<'_, AppState>, team: Option<String>) -> Result<Vec<WorkspaceView>, String> {
    state.0.list_workspace_views(team.as_deref()).await.map_err(anyhow_err)
}

#[tauri::command]
async fn workspace_diff(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceDiff, String> {
    state.0.workspace_diff(&id).await.map_err(anyhow_err)
}

/// Thử merge trước, không đụng repo: có xung đột với nhánh gốc không.
#[tauri::command]
async fn check_merge(state: tauri::State<'_, AppState>, id: String) -> Result<MergeCheck, String> {
    state.0.check_merge(&id).await.map_err(anyhow_err)
}

/// Gộp nhánh gốc vào việc rồi mở lượt lead kiểm lại (gộp sạch) hoặc gỡ xung đột.
#[tauri::command]
async fn sync_workspace(state: tauri::State<'_, AppState>, id: String) -> Result<SyncResult, String> {
    state.0.sync_workspace(&id).await.map_err(anyhow_err)
}

/// Huỷ lần cập nhật đang xung đột.
#[tauri::command]
async fn abort_sync(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceView, String> {
    let row = state.0.abort_sync(&id).await.map_err(anyhow_err)?;
    state.0.workspace_view(row).await.map_err(anyhow_err)
}

/// Chỉ người dùng gọi được (qua nút Merge): agent không có đường nào tới lệnh này.
/// `force` bỏ qua cổng (test/review) và cho merge việc còn đang mở.
#[tauri::command]
async fn merge_workspace(state: tauri::State<'_, AppState>, id: String, force: bool) -> Result<WorkspaceView, String> {
    let row = state.0.merge_workspace(&id, force).await.map_err(anyhow_err)?;
    state.0.workspace_view(row).await.map_err(anyhow_err)
}

#[tauri::command]
async fn discard_workspace(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceView, String> {
    let row = state.0.discard_workspace(&id).await.map_err(anyhow_err)?;
    state.0.workspace_view(row).await.map_err(anyhow_err)
}

/// Thay đổi của việc sửa trực tiếp so với lúc bắt đầu: file sửa, file mới, file xoá.
#[tauri::command]
async fn direct_changes(state: tauri::State<'_, AppState>, id: String) -> Result<DirectChanges, String> {
    state.0.direct_changes(&id).await.map_err(anyhow_err)
}

/// Chỉ người dùng gọi được (nút Commit): commit đúng các thay đổi của việc sửa trực tiếp lên nhánh gốc, chưa push.
/// `force` bỏ qua cổng (test/review).
#[tauri::command]
async fn commit_direct(state: tauri::State<'_, AppState>, id: String, force: bool) -> Result<WorkspaceView, String> {
    let row = state.0.commit_direct(&id, force).await.map_err(anyhow_err)?;
    state.0.workspace_view(row).await.map_err(anyhow_err)
}

/// Chỉ người dùng gọi được (nút Bỏ thay đổi): trả file đã sửa về như cũ và xoá file việc tạo ra.
#[tauri::command]
async fn revert_direct(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceView, String> {
    let row = state.0.revert_direct(&id).await.map_err(anyhow_err)?;
    state.0.workspace_view(row).await.map_err(anyhow_err)
}

/// Dọn lại worktree và nhánh của việc đã merge/huỷ mà lần dọn trước lỗi.
#[tauri::command]
async fn cleanup_workspace(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceView, String> {
    let row = state.0.cleanup_workspace(&id).await.map_err(anyhow_err)?;
    state.0.workspace_view(row).await.map_err(anyhow_err)
}

/// Chỉ người dùng gọi được (nút Dừng): dừng mọi lượt đang chạy của việc, giữ nguyên việc và thay đổi của nó.
#[tauri::command]
async fn stop_workspace(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceView, String> {
    state.0.stop_workspace(&id).await.map_err(anyhow_err)
}

/// Mở lượt lead làm tiếp một việc đang mở dở.
#[tauri::command]
async fn resume_workspace(state: tauri::State<'_, AppState>, id: String) -> Result<ResumeStarted, String> {
    state.0.resume_workspace(&id).await.map_err(anyhow_err)
}

#[tauri::command]
async fn list_conversations(state: tauri::State<'_, AppState>, team: String) -> Result<Vec<ConversationRow>, String> {
    state.0.list_conversations(&team).await.map_err(anyhow_err)
}

#[tauri::command]
async fn create_conversation(
    state: tauri::State<'_, AppState>,
    project: String,
    team_template: Option<String>,
) -> Result<ConversationRow, String> {
    state.0.create_conversation(&project, team_template.as_deref()).await.map_err(anyhow_err)
}

#[tauri::command]
async fn get_conversation(state: tauri::State<'_, AppState>, id: String) -> Result<Option<ConversationDetail>, String> {
    state.0.conversation(&id).await.map_err(anyhow_err)
}

/// Người dùng gửi tin cho lead trong một hội thoại.
#[tauri::command]
async fn send_chat(state: tauri::State<'_, AppState>, conversation_id: String, text: String) -> Result<StartedRun, String> {
    state.0.send_chat(&conversation_id, &text).await.map_err(anyhow_err)
}

/// Chỉ người dùng gọi được (qua nút Duyệt): lead không có đường nào tự duyệt kế hoạch của mình.
#[tauri::command]
async fn approve_plan(state: tauri::State<'_, AppState>, plan_id: String, mode: Option<String>) -> Result<StartedRun, String> {
    state.0.approve_plan(&plan_id, "user", mode.as_deref()).await.map_err(anyhow_err)
}

/// Người dùng dừng một lượt chạy (và các lượt con của nó).
#[tauri::command]
async fn cancel_run(state: tauri::State<'_, AppState>, id: String) -> Result<usize, String> {
    state.0.cancel_run(&id).await.map_err(anyhow_err)
}

// ---------------------------------------------------------------------------------------------------------------------
// MCP server ngoài

/// Tầng MCP từ giao diện: `{ "kind": "shared" }` hoặc `{ "kind": "project", "slug": "..." }`.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ScopeArg {
    Shared,
    Project { slug: String },
}

impl From<ScopeArg> for McpScope {
    fn from(s: ScopeArg) -> Self {
        match s {
            ScopeArg::Shared => McpScope::Shared,
            ScopeArg::Project { slug } => McpScope::Project(slug),
        }
    }
}

/// Chạy việc đồng bộ của engine (đọc/ghi file, keyring) trên luồng chặn để không làm đứng luồng giao diện.
async fn blocking<T: Send + 'static>(
    state: &tauri::State<'_, AppState>,
    f: impl FnOnce(&Engine) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    let engine = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || f(&engine)).await.map_err(err)?.map_err(anyhow_err)
}

#[tauri::command]
async fn lessons_list(state: tauri::State<'_, AppState>, slug: String) -> Result<Lessons, String> {
    blocking(&state, move |e| e.lessons_list(&slug)).await
}

#[tauri::command]
async fn lessons_approve(state: tauri::State<'_, AppState>, slug: String, id: String) -> Result<(), String> {
    blocking(&state, move |e| e.lessons_approve(&slug, &id)).await
}

#[tauri::command]
async fn lessons_update(state: tauri::State<'_, AppState>, slug: String, id: String, text: String) -> Result<Lesson, String> {
    blocking(&state, move |e| e.lessons_update(&slug, &id, &text)).await
}

#[tauri::command]
async fn lessons_delete(state: tauri::State<'_, AppState>, slug: String, id: String) -> Result<(), String> {
    blocking(&state, move |e| e.lessons_delete(&slug, &id)).await
}

#[tauri::command]
async fn lessons_add(state: tauri::State<'_, AppState>, slug: String, text: String) -> Result<Lesson, String> {
    blocking(&state, move |e| e.lessons_add(&slug, &text)).await
}

#[tauri::command]
async fn mcp_list(state: tauri::State<'_, AppState>, scope: ScopeArg) -> Result<Vec<McpServerItem>, String> {
    blocking(&state, move |e| e.list_mcp_servers(&scope.into())).await
}

#[tauri::command]
async fn mcp_save(state: tauri::State<'_, AppState>, scope: ScopeArg, input: McpServerInput) -> Result<SaveMcpResult, String> {
    blocking(&state, move |e| e.save_mcp_server(&scope.into(), input)).await
}

/// Trả về cảnh báo (ví dụ project không cập nhật được `mcp_off`).
#[tauri::command]
async fn mcp_delete(state: tauri::State<'_, AppState>, scope: ScopeArg, name: String) -> Result<Vec<String>, String> {
    blocking(&state, move |e| e.delete_mcp_server(&scope.into(), &name)).await
}

/// Đặt danh sách MCP server dùng chung mà project tắt; trả về danh sách đã lưu.
#[tauri::command]
async fn mcp_set_off(state: tauri::State<'_, AppState>, slug: String, names: Vec<String>) -> Result<Vec<String>, String> {
    blocking(&state, move |e| e.set_mcp_off(&slug, &names)).await
}

#[tauri::command]
async fn mcp_import_candidates(state: tauri::State<'_, AppState>, scope: ScopeArg) -> Result<Vec<ImportGroup>, String> {
    blocking(&state, move |e| e.import_candidates(&scope.into())).await
}

#[tauri::command]
async fn mcp_import(state: tauri::State<'_, AppState>, scope: ScopeArg, source: McpSource, names: Vec<String>) -> Result<Vec<ImportResult>, String> {
    blocking(&state, move |e| e.import_mcp(&scope.into(), source, &names)).await
}

#[tauri::command]
async fn mcp_reimport(state: tauri::State<'_, AppState>, scope: ScopeArg) -> Result<Vec<ImportResult>, String> {
    blocking(&state, move |e| e.reimport_mcp(&scope.into())).await
}

#[tauri::command]
async fn mcp_parse_paste(
    state: tauri::State<'_, AppState>,
    scope: ScopeArg,
    text: String,
    name: Option<String>,
) -> Result<Vec<ImportCandidate>, String> {
    blocking(&state, move |e| e.parse_paste(&scope.into(), &text, name.as_deref())).await
}

#[tauri::command]
async fn mcp_add_from_paste(
    state: tauri::State<'_, AppState>,
    scope: ScopeArg,
    text: String,
    name: Option<String>,
    names: Vec<String>,
) -> Result<Vec<ImportResult>, String> {
    blocking(&state, move |e| e.add_from_paste(&scope.into(), &text, name.as_deref(), &names)).await
}

/// Kiểm kết nối theo nội dung form (chưa cần lưu). Mất tới ~45 giây.
#[tauri::command]
async fn mcp_probe(state: tauri::State<'_, AppState>, scope: ScopeArg, input: McpServerInput) -> Result<McpServerState, String> {
    state.0.probe_mcp_server(&scope.into(), input).await.map_err(anyhow_err)
}

/// Thư mục mặc định khi chạy dev từ repo. Bản phát hành sẽ đóng gói `agents/` và runner
/// làm resource/sidecar; hiện có thể ghi đè bằng biến môi trường.
fn repo_path(rel: &str) -> PathBuf {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel);
    // `absolute` gỡ `..` trên Windows để đường dẫn hiển thị gọn; lỗi thì dùng nguyên bản.
    std::path::absolute(&p).unwrap_or(p)
}

fn env_path(key: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(key).map(PathBuf::from).unwrap_or(default)
}

/// Đường dẫn runner, thư mục agents, team mẫu (`teams/`), project (`projects/`) và claude.exe.
/// - Dev (`debug_assertions`): runner `main.js` chạy bằng node; `agents/`, `teams/`, `projects/` trong repo;
///   agent và team người dùng tạo hoặc sửa nằm ở `.studio/agents`, `.studio/teams` (đã gitignore);
///   SDK tự tìm claude.exe.
/// - Bản phát hành: runner đóng gói nằm cạnh app (sidecar `runner-claude`); `agents/`, `teams/` (team mẫu)
///   và (nếu đóng gói kèm) `claude/claude.exe` nằm trong thư mục resource của bản cài (chỉ đọc). Project, agent
///   và team người dùng thêm hoặc sửa nằm trong thư mục dữ liệu của app, để cài lại hay nâng cấp không làm mất.
/// Biến môi trường luôn được ưu tiên.
fn bundled_paths(app: &tauri::App) -> anyhow::Result<BundledPaths> {
    let claude_env = std::env::var_os("STUDIO_CLAUDE_EXE").map(PathBuf::from);
    if cfg!(debug_assertions) {
        return Ok(BundledPaths {
            runner_entry: env_path("STUDIO_RUNNER_ENTRY", repo_path("runner-claude/dist/main.js")),
            agents_dir: env_path("STUDIO_AGENTS_DIR", repo_path("agents")),
            user_agents_dir: env_path("STUDIO_USER_AGENTS_DIR", repo_path(".studio/agents")),
            teams_dir: env_path("STUDIO_TEAMS_DIR", repo_path("teams")),
            user_teams_dir: env_path("STUDIO_USER_TEAMS_DIR", repo_path(".studio/teams")),
            projects_dir: env_path("STUDIO_PROJECTS_DIR", repo_path("projects")),
            claude_exe: claude_env,
        });
    }
    let exe_dir = std::env::current_exe()?.parent().map(PathBuf::from).unwrap_or_default();
    let runner = exe_dir.join(if cfg!(windows) { "runner-claude.exe" } else { "runner-claude" });
    let resources = app.path().resource_dir()?;
    let data = app.path().app_data_dir()?;
    let bundled_claude = resources.join("claude").join(if cfg!(windows) { "claude.exe" } else { "claude" });
    Ok(BundledPaths {
        runner_entry: env_path("STUDIO_RUNNER_ENTRY", runner),
        agents_dir: env_path("STUDIO_AGENTS_DIR", resources.join("agents")),
        user_agents_dir: env_path("STUDIO_USER_AGENTS_DIR", data.join("agents")),
        teams_dir: env_path("STUDIO_TEAMS_DIR", resources.join("teams")),
        user_teams_dir: env_path("STUDIO_USER_TEAMS_DIR", data.join("teams")),
        projects_dir: env_path("STUDIO_PROJECTS_DIR", data.join("projects")),
        claude_exe: claude_env.or_else(|| bundled_claude.exists().then_some(bundled_claude)),
    })
}

struct BundledPaths {
    runner_entry: PathBuf,
    agents_dir: PathBuf,
    user_agents_dir: PathBuf,
    teams_dir: PathBuf,
    user_teams_dir: PathBuf,
    projects_dir: PathBuf,
    claude_exe: Option<PathBuf>,
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data = app.path().app_data_dir()?;
            let home = app.path().home_dir()?;
            let p = bundled_paths(app)?;
            let cfg = EngineConfig {
                db_path: env_path("STUDIO_DB", data.join("studio.db")),
                agents_dir: p.agents_dir,
                user_agents_dir: p.user_agents_dir,
                teams_dir: p.teams_dir,
                user_teams_dir: p.user_teams_dir,
                projects_dir: p.projects_dir,
                // Thư mục làm việc (báo cáo) của mỗi project nằm trong thư mục người dùng.
                work_dir: env_path("STUDIO_WORK_DIR", home.join("AgentStudio").join("work")),
                runner_entry: p.runner_entry,
                claude_exe: p.claude_exe,
                anthropic_api_key: current_key().0,
                anthropic_base_url: std::env::var("ANTHROPIC_BASE_URL").unwrap_or_else(|_| "https://api.anthropic.com".into()),
                managed_environment_id: std::env::var("MANAGED_ENVIRONMENT_ID").ok().filter(|k| !k.is_empty()),
                managed_lock_path: data.join("managed-agents.lock.json"),
            };
            tracing::info!(db = %cfg.db_path.display(), work = %cfg.work_dir.display(), "mở KOOLA_Studio");
            let handle = app.handle().clone();
            let sink = Arc::new(move |event: studio_engine::StudioEvent| {
                if let Err(e) = handle.emit("studio-event", &event) {
                    tracing::warn!("không gửi được studio-event: {e}");
                }
            });
            let engine = tauri::async_runtime::block_on(Engine::open(cfg, sink))?;
            engine.set_secret_store(Arc::new(KeyringSecretStore));
            app.manage(AppState(engine));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_agents,
            save_agent,
            delete_agent,
            reset_agent,
            list_agent_tools,
            start_run,
            list_runs,
            get_run,
            get_settings,
            save_settings,
            clear_api_key,
            list_projects,
            list_team_templates,
            save_team,
            delete_team,
            reset_team,
            clone_repo,
            create_repo,
            list_workspaces,
            workspace_diff,
            check_merge,
            sync_workspace,
            abort_sync,
            merge_workspace,
            discard_workspace,
            cleanup_workspace,
            stop_workspace,
            resume_workspace,
            direct_changes,
            commit_direct,
            revert_direct,
            cancel_run,
            list_conversations,
            create_conversation,
            get_conversation,
            send_chat,
            approve_plan,
            inspect_repo,
            create_project,
            update_project,
            remove_project,
            list_file_roots,
            list_dir,
            tree_status,
            file_status,
            stat_file,
            read_file,
            file_diff,
            reveal_file,
            lessons_list,
            lessons_approve,
            lessons_update,
            lessons_delete,
            lessons_add,
            mcp_list,
            mcp_save,
            mcp_delete,
            mcp_set_off,
            mcp_import_candidates,
            mcp_import,
            mcp_reimport,
            mcp_parse_paste,
            mcp_add_from_paste,
            mcp_probe
        ])
        .run(tauri::generate_context!())
        .expect("không khởi động được KOOLA_Studio");
}
