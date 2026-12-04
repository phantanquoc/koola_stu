//! Việc coding (workspace): một nhánh `studio/<tên>` và worktree riêng trong repo của team.
//!
//! Agent tạo việc, sửa code trong worktree, rồi `request_merge`. Chỉ người dùng (qua app) mới
//! merge vào nhánh gốc hoặc huỷ việc. Studio không bao giờ push.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use studio_core::{AgentDef, TeamDef};
use studio_workspace::TeamRepo;

use crate::{Engine, StudioEvent};

/// Bản vá dài hơn mức này bị cắt khi trả cho model hoặc giao diện.
const PATCH_LIMIT: usize = 80_000;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WorkspaceRow {
    pub id: String,
    pub team: String,
    pub name: String,
    pub branch: String,
    pub path: String,
    pub base_branch: String,
    pub base_commit: String,
    /// open | ready | merged | discarded
    pub status: String,
    pub summary: Option<String>,
    pub created_by_run: Option<String>,
    pub merge_commit: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceDiff {
    pub stat: String,
    pub patch: String,
    pub truncated: bool,
}

const COLUMNS: &str = "id, team, name, branch, path, base_branch, base_commit, status, summary, \
     created_by_run, merge_commit, created_at, updated_at";

/// Khối bối cảnh đặt trước việc được giao, để agent biết mình đang ở đâu và chạy test thế nào.
pub(crate) fn context_block(team: &TeamDef, agent: &str, cwd: &Path, ws: Option<&WorkspaceRow>) -> String {
    let mut s = String::from("Bối cảnh do Agent Studio cung cấp:\n");
    s.push_str(&format!("- Team: {} ({})\n", team.name, team.slug));
    if let Some(repo) = &team.repo {
        s.push_str(&format!("- Repo: {} (nhánh gốc: {})\n", repo.display(), team.base_branch));
    }
    s.push_str(&format!("- Thư mục làm việc của bạn: {}\n", cwd.display()));
    match ws {
        Some(w) => {
            s.push_str(&format!(
                "- Việc '{}' trên nhánh {}, tách từ {} tại commit {}. Mọi thay đổi chỉ nằm trong thư mục làm việc này.\n",
                w.name,
                w.branch,
                w.base_branch,
                &w.base_commit[..w.base_commit.len().min(10)]
            ));
            if let Some(summary) = w.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                s.push_str(&format!("- Tóm tắt lần trước của việc này: {}\n", summary.trim().replace('\n', " ")));
            }
            if team.lead == agent {
                s.push_str(&format!(
                    "- Đây là yêu cầu làm tiếp trên việc có sẵn: dùng workspace '{}' cho mọi lần giao, KHÔNG tạo việc mới. \
                     Xem `workspace_diff` để biết hiện trạng trước khi giao.\n",
                    w.name
                ));
            }
        }
        None if team.repo.is_some() => {
            s.push_str("- Bạn đang đọc repo chính: chỉ đọc, không sửa. Sửa code phải làm trong một việc (workspace).\n")
        }
        None => {}
    }
    if let Some(cmd) = &team.test_command {
        s.push_str(&format!("- Lệnh chạy test: `{cmd}` (chạy trong thư mục làm việc)\n"));
    }
    s.push_str(&format!("- Số vòng sửa tối đa cho một việc: {}\n", team.max_review_rounds));
    s.push_str("- Không push, không merge, không đổi nhánh: người dùng sẽ duyệt và merge trong app.");
    s
}

/// Mở việc cho một lượt chạy mới. Việc phải còn mở. Mỗi lúc chỉ MỘT agent có quyền sửa
/// (sửa file hoặc chạy lệnh) làm trong một việc; agent chỉ đọc (như reviewer) chạy song song được.
pub(crate) async fn open_for_run(engine: &Engine, team: &str, name: &str, agent: &AgentDef) -> Result<WorkspaceRow> {
    let ws = engine.workspace_by_name(team, name).await?.with_context(|| {
        format!("team '{team}' không có việc '{name}'; tạo bằng create_workspace trước")
    })?;
    if ws.status == "merged" || ws.status == "discarded" {
        bail!("việc '{name}' đã {}; tạo việc mới", if ws.status == "merged" { "được merge" } else { "bị huỷ" });
    }
    if agent.can_modify() {
        let running: Vec<String> =
            sqlx::query_scalar("SELECT agent FROM runs WHERE workspace_id = ? AND status = 'running'")
                .bind(&ws.id)
                .fetch_all(engine.pool())
                .await?;
        let defs = engine.agents()?;
        let writer = running.iter().find(|r| defs.iter().any(|d| &d.name == *r && d.can_modify()));
        if let Some(other) = writer {
            bail!(
                "việc '{name}' đang có {other} sửa; mỗi lúc chỉ một agent có quyền sửa trong một việc, \
                 hãy chờ (wait_task). Agent chỉ đọc như reviewer thì giao song song được"
            );
        }
    }
    if !Path::new(&ws.path).exists() {
        bail!("worktree của việc '{name}' không còn ở {}", ws.path);
    }
    if ws.status == "ready" {
        // Có người sửa tiếp sau khi đã xin merge: quay về trạng thái đang làm.
        engine.set_status(&ws.id, "open", None).await?;
    }
    Ok(ws)
}

impl Engine {
    pub fn teams(&self) -> Result<Vec<TeamDef>> {
        TeamDef::load_dir(&self.cfg.teams_dir)
    }

    pub fn team(&self, slug: &str) -> Result<Option<TeamDef>> {
        Ok(self.teams()?.into_iter().find(|t| t.slug == slug))
    }

    async fn team_repo(&self, team: &str) -> Result<(TeamRepo, String)> {
        match self.team(team)? {
            Some(TeamDef { repo: Some(path), base_branch, .. }) => Ok((TeamRepo::open_existing(path).await?, base_branch)),
            Some(t) => Ok((TeamRepo::ensure(self.cfg.work_dir.join(team)).await?, t.base_branch)),
            None => Ok((TeamRepo::ensure(self.cfg.work_dir.join(team)).await?, "main".into())),
        }
    }

    fn tasks_dir(&self, team: &str) -> PathBuf {
        self.cfg.work_dir.join(".tasks").join(team)
    }

    async fn set_status(&self, id: &str, status: &str, summary: Option<&str>) -> Result<()> {
        sqlx::query(
            "UPDATE workspaces SET status = ?, summary = COALESCE(?, summary), \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(status)
        .bind(summary)
        .bind(id)
        .execute(&self.pool)
        .await?;
        if let Some(ws) = self.workspace(id).await? {
            (self.sink)(StudioEvent::Workspace(ws));
        }
        Ok(())
    }

    pub(crate) async fn create_workspace(
        &self,
        team: &str,
        name: &str,
        base_branch: Option<&str>,
        created_by_run: Option<&str>,
    ) -> Result<WorkspaceRow> {
        if self.workspace_by_name(team, name).await?.is_some() {
            bail!("team '{team}' đã có việc '{name}'; đặt tên khác");
        }
        let (repo, default_base) = self.team_repo(team).await?;
        let base = base_branch.unwrap_or(&default_base);
        let task = repo.create_task(name, base, &self.tasks_dir(team)).await?;
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO workspaces (id, team, name, branch, path, base_branch, base_commit, created_by_run) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(team)
        .bind(name)
        .bind(&task.branch)
        .bind(task.path.to_string_lossy().to_string())
        .bind(base)
        .bind(&task.base_commit)
        .bind(created_by_run)
        .execute(&self.pool)
        .await?;
        let ws = self.workspace(&id).await?.context("vừa tạo việc mà không đọc lại được")?;
        (self.sink)(StudioEvent::Workspace(ws.clone()));
        Ok(ws)
    }

    pub async fn workspace(&self, id: &str) -> Result<Option<WorkspaceRow>> {
        Ok(sqlx::query_as::<_, WorkspaceRow>(&format!("SELECT {COLUMNS} FROM workspaces WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub(crate) async fn workspace_by_name(&self, team: &str, name: &str) -> Result<Option<WorkspaceRow>> {
        Ok(sqlx::query_as::<_, WorkspaceRow>(&format!("SELECT {COLUMNS} FROM workspaces WHERE team = ? AND name = ?"))
            .bind(team)
            .bind(name)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn list_workspaces(&self, team: Option<&str>) -> Result<Vec<WorkspaceRow>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM workspaces WHERE (?1 IS NULL OR team = ?1) ORDER BY created_at DESC LIMIT 100"
        );
        Ok(sqlx::query_as::<_, WorkspaceRow>(&sql).bind(team).fetch_all(&self.pool).await?)
    }

    pub async fn workspace_diff(&self, id: &str) -> Result<WorkspaceDiff> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        if !Path::new(&ws.path).exists() {
            bail!("worktree của việc '{}' không còn (việc đã {})", ws.name, ws.status);
        }
        let (stat, mut patch) = studio_workspace::diff_since(Path::new(&ws.path), &ws.base_commit).await?;
        let truncated = patch.len() > PATCH_LIMIT;
        if truncated {
            let mut cut = PATCH_LIMIT;
            while !patch.is_char_boundary(cut) {
                cut -= 1;
            }
            patch.truncate(cut);
        }
        Ok(WorkspaceDiff { stat, patch, truncated })
    }

    pub(crate) async fn mark_ready(&self, team: &str, name: &str, summary: &str) -> Result<WorkspaceRow> {
        let ws = self.workspace_by_name(team, name).await?.with_context(|| format!("không có việc '{name}'"))?;
        if ws.status != "open" && ws.status != "ready" {
            bail!("việc '{name}' đã {}", ws.status);
        }
        self.set_status(&ws.id, "ready", Some(summary)).await?;
        Ok(self.workspace(&ws.id).await?.unwrap_or(ws))
    }

    async fn ensure_idle(&self, ws: &WorkspaceRow) -> Result<()> {
        let running: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE workspace_id = ? AND status = 'running'")
            .bind(&ws.id)
            .fetch_one(&self.pool)
            .await?;
        if running > 0 {
            bail!("việc '{}' còn agent đang chạy; chờ xong rồi thử lại", ws.name);
        }
        if ws.status == "merged" || ws.status == "discarded" {
            bail!("việc '{}' đã {}", ws.name, ws.status);
        }
        Ok(())
    }

    /// Người dùng duyệt: merge nhánh việc vào nhánh gốc, rồi xoá worktree và nhánh việc.
    pub async fn merge_workspace(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        self.ensure_idle(&ws).await?;
        let (repo, _) = self.team_repo(&ws.team).await?;
        let mut message = format!("Merge việc '{}' từ Agent Studio", ws.name);
        if let Some(summary) = ws.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            message.push_str("\n\n");
            message.push_str(summary.trim());
        }
        let merge_commit = repo.merge_task(&ws.branch, &ws.base_branch, &message).await?;
        repo.remove_task(Path::new(&ws.path), &ws.branch, true).await?;
        sqlx::query("UPDATE workspaces SET merge_commit = ? WHERE id = ?").bind(&merge_commit).bind(id).execute(&self.pool).await?;
        self.set_status(id, "merged", None).await?;
        self.workspace(id).await?.context("không đọc lại được việc")
    }

    /// Người dùng huỷ việc: xoá worktree và nhánh việc, nhánh gốc không đổi.
    pub async fn discard_workspace(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        self.ensure_idle(&ws).await?;
        let (repo, _) = self.team_repo(&ws.team).await?;
        repo.remove_task(Path::new(&ws.path), &ws.branch, true).await?;
        self.set_status(id, "discarded", None).await?;
        self.workspace(id).await?.context("không đọc lại được việc")
    }
}
