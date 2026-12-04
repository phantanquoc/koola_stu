//! App desktop Agent Studio: lõi Rust (`studio-engine`) chạy ngay trong tiến trình app.
//! Giao diện React gọi các lệnh bên dưới qua `invoke` và nghe event `studio-event`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use studio_core::{AgentDef, TeamDef};
use studio_engine::{Engine, EngineConfig, RunDetail, RunRow, RuntimeSettings, StartRun, StartedRun, WorkspaceDiff, WorkspaceRow};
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

#[tauri::command]
fn list_agents(state: tauri::State<'_, AppState>) -> Result<Vec<AgentDef>, String> {
    state.0.agents().map_err(anyhow_err)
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

#[tauri::command]
fn list_teams(state: tauri::State<'_, AppState>) -> Result<Vec<TeamDef>, String> {
    state.0.teams().map_err(anyhow_err)
}

#[tauri::command]
async fn list_workspaces(state: tauri::State<'_, AppState>, team: Option<String>) -> Result<Vec<WorkspaceRow>, String> {
    state.0.list_workspaces(team.as_deref()).await.map_err(anyhow_err)
}

#[tauri::command]
async fn workspace_diff(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceDiff, String> {
    state.0.workspace_diff(&id).await.map_err(anyhow_err)
}

/// Chỉ người dùng gọi được (qua nút Merge): agent không có đường nào tới lệnh này.
#[tauri::command]
async fn merge_workspace(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceRow, String> {
    state.0.merge_workspace(&id).await.map_err(anyhow_err)
}

#[tauri::command]
async fn discard_workspace(state: tauri::State<'_, AppState>, id: String) -> Result<WorkspaceRow, String> {
    state.0.discard_workspace(&id).await.map_err(anyhow_err)
}

/// Người dùng dừng một lượt chạy (và các lượt con của nó).
#[tauri::command]
async fn cancel_run(state: tauri::State<'_, AppState>, id: String) -> Result<usize, String> {
    state.0.cancel_run(&id).await.map_err(anyhow_err)
}

/// Thư mục mặc định khi chạy dev từ repo. Bản phát hành sẽ đóng gói `agents/` và runner
/// làm resource/sidecar; hiện có thể ghi đè bằng biến môi trường.
fn repo_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel)
}

fn env_path(key: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(key).map(PathBuf::from).unwrap_or(default)
}

/// Đường dẫn runner, thư mục agents và claude.exe.
/// - Dev (`debug_assertions`): runner `main.js` chạy bằng node, `agents/` trong repo, SDK tự tìm claude.exe.
/// - Bản phát hành: runner đóng gói nằm cạnh app (sidecar `runner-claude`), `agents/` và
///   (nếu đóng gói kèm) `claude/claude.exe` nằm trong thư mục resource của bản cài.
/// Biến môi trường luôn được ưu tiên.
fn bundled_paths(app: &tauri::App) -> anyhow::Result<(PathBuf, PathBuf, PathBuf, Option<PathBuf>)> {
    let claude_env = std::env::var_os("STUDIO_CLAUDE_EXE").map(PathBuf::from);
    if cfg!(debug_assertions) {
        return Ok((
            env_path("STUDIO_RUNNER_ENTRY", repo_path("runner-claude/dist/main.js")),
            env_path("STUDIO_AGENTS_DIR", repo_path("agents")),
            env_path("STUDIO_TEAMS_DIR", repo_path("teams")),
            claude_env,
        ));
    }
    let exe_dir = std::env::current_exe()?.parent().map(PathBuf::from).unwrap_or_default();
    let runner = exe_dir.join(if cfg!(windows) { "runner-claude.exe" } else { "runner-claude" });
    let resources = app.path().resource_dir()?;
    let bundled_claude = resources.join("claude").join(if cfg!(windows) { "claude.exe" } else { "claude" });
    Ok((
        env_path("STUDIO_RUNNER_ENTRY", runner),
        env_path("STUDIO_AGENTS_DIR", resources.join("agents")),
        env_path("STUDIO_TEAMS_DIR", resources.join("teams")),
        claude_env.or_else(|| bundled_claude.exists().then_some(bundled_claude)),
    ))
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    tauri::Builder::default()
        .setup(|app| {
            let data = app.path().app_data_dir()?;
            let home = app.path().home_dir()?;
            let (runner_entry, agents_dir, teams_dir, claude_exe) = bundled_paths(app)?;
            let cfg = EngineConfig {
                db_path: env_path("STUDIO_DB", data.join("studio.db")),
                agents_dir,
                teams_dir,
                // Giống ảnh chụp: mỗi team một thư mục làm việc trong thư mục người dùng.
                work_dir: env_path("STUDIO_WORK_DIR", home.join("AgentStudio").join("work")),
                runner_entry,
                claude_exe,
                anthropic_api_key: current_key().0,
                anthropic_base_url: std::env::var("ANTHROPIC_BASE_URL").unwrap_or_else(|_| "https://api.anthropic.com".into()),
                managed_environment_id: std::env::var("MANAGED_ENVIRONMENT_ID").ok().filter(|k| !k.is_empty()),
                managed_lock_path: data.join("managed-agents.lock.json"),
            };
            tracing::info!(db = %cfg.db_path.display(), work = %cfg.work_dir.display(), "mở Agent Studio");
            let handle = app.handle().clone();
            let sink = Arc::new(move |event: studio_engine::StudioEvent| {
                if let Err(e) = handle.emit("studio-event", &event) {
                    tracing::warn!("không gửi được studio-event: {e}");
                }
            });
            let engine = tauri::async_runtime::block_on(Engine::open(cfg, sink))?;
            app.manage(AppState(engine));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_agents,
            start_run,
            list_runs,
            get_run,
            get_settings,
            save_settings,
            clear_api_key,
            list_teams,
            list_workspaces,
            workspace_diff,
            merge_workspace,
            discard_workspace,
            cancel_run
        ])
        .run(tauri::generate_context!())
        .expect("không khởi động được Agent Studio");
}
