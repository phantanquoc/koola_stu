//! Chế độ sửa trực tiếp: việc làm thẳng trong repo của người dùng, không nhánh riêng, không commit tự động.
//!
//! Duyệt kế hoạch ở chế độ này tạo một việc `mode = 'direct'` với `path` là gốc repo, `branch`/`base_branch` là nhánh
//! gốc của project và `base_commit` là HEAD lúc duyệt. Danh sách file chưa theo dõi có sẵn lúc đó (của người dùng) được
//! lưu lại để không bao giờ tính vào việc, không vào commit, không bị xoá. Cuối việc, người dùng bấm Commit
//! (`commit_direct`) hoặc Bỏ thay đổi (`revert_direct`); agent không có đường nào tới hai hàm này.

use std::path::Path;

use anyhow::{Context, Result, bail};
use sqlx::types::Json;
use studio_core::{ProjectDef, TeamKind, TeamTemplate};
use studio_workspace as sw;

use crate::{Engine, WorkspaceRow};

/// Gợi ý ở cuối mọi lỗi khi duyệt kế hoạch ở chế độ sửa trực tiếp.
pub(crate) const WORKTREE_HINT: &str = " (có thể duyệt lại với Nhánh riêng)";

/// Số file tối đa liệt kê trong một thông báo lỗi.
const LIST_LIMIT: usize = 10;

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

fn listed(items: &[String]) -> String {
    let mut s = items.iter().take(LIST_LIMIT).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > LIST_LIMIT {
        s.push_str(&format!(" và {} file nữa", items.len() - LIST_LIMIT));
    }
    s
}

fn where_is(branch: Option<String>) -> String {
    branch.map_or("trạng thái HEAD tách rời".to_string(), |b| format!("nhánh {b}"))
}

impl Engine {
    /// Việc sửa trực tiếp còn hoạt động (chưa commit, chưa bỏ).
    pub(crate) async fn direct_workspace(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.active_workspace(id).await?;
        if ws.mode != "direct" {
            bail!("việc '{}' làm trong nhánh riêng, không phải việc sửa trực tiếp; dùng Merge hoặc Huỷ việc", ws.name);
        }
        Ok(ws)
    }

    /// Phạm vi của việc sửa trực tiếp: file chỉ để trên máy của project và file chưa theo dõi có sẵn lúc duyệt.
    pub(crate) async fn direct_scope(&self, ws: &WorkspaceRow, keep_out: Vec<String>) -> Result<sw::DirectScope> {
        let stored: Option<String> =
            sqlx::query_scalar("SELECT direct_untracked FROM workspaces WHERE id = ?").bind(&ws.id).fetch_one(&self.pool).await?;
        let stored = stored.with_context(|| format!("việc '{}' thiếu danh sách file có sẵn trong repo; không phân biệt được file của bạn", ws.name))?;
        let snapshot: Vec<String> = serde_json::from_str(&stored).context("danh sách file có sẵn của việc bị hỏng")?;
        Ok(sw::DirectScope { keep_out, snapshot })
    }

    async fn direct_scope_of(&self, ws: &WorkspaceRow) -> Result<sw::DirectScope> {
        let keep_out = self.workspace_keep_out(ws).await?;
        self.direct_scope(ws, keep_out).await
    }

    /// Repo vẫn ở đúng nhánh gốc của việc (lượt chạy mới chỉ được sửa trên nhánh mà người dùng đã duyệt).
    pub(crate) async fn ensure_direct_on_base(&self, ws: &WorkspaceRow) -> Result<()> {
        let branch = sw::current_branch(Path::new(&ws.path)).await?;
        if branch.as_deref() != Some(ws.base_branch.as_str()) {
            bail!(
                "repo đang ở {}, không phải nhánh {} của việc sửa trực tiếp '{}'; đưa repo về {} rồi làm tiếp, hoặc Bỏ thay đổi",
                where_is(branch),
                ws.base_branch,
                ws.name,
                ws.base_branch
            );
        }
        Ok(())
    }

    /// Lý do repo đã đổi nhánh hoặc có commit mới kể từ lúc duyệt (cổng và commit đều cần); `None` nếu chưa đổi.
    pub(crate) async fn direct_moved_reason(&self, ws: &WorkspaceRow) -> Result<Option<String>> {
        let repo = Path::new(&ws.path);
        let branch = sw::current_branch(repo).await?;
        let head = sw::head_commit(repo).await?;
        Ok(if branch.as_deref() == Some(ws.base_branch.as_str()) && head == ws.base_commit {
            None
        } else {
            Some(format!(
                "repo đã đổi nhánh hoặc có commit mới (không còn ở {} của {}); xem lại rồi Bỏ hoặc commit tay",
                short(&ws.base_commit),
                ws.base_branch
            ))
        })
    }

    /// Tạo việc sửa trực tiếp cho kế hoạch được duyệt. Kiểm điều kiện và ghi dòng việc trong cùng một khoá, nên hai lần duyệt
    /// đồng thời không cùng lọt qua (chỉ mục duy nhất trong DB là chốt chặn cuối). MỌI lỗi (kể cả lỗi git hay lỗi đọc repo,
    /// không riêng điều kiện tiên quyết) đều kết thúc bằng gợi ý duyệt lại với Nhánh riêng.
    pub(crate) async fn create_direct_workspace(
        &self,
        project: &ProjectDef,
        template: &TeamTemplate,
        name: &str,
        created_by_run: Option<&str>,
    ) -> Result<WorkspaceRow> {
        self.create_direct_workspace_inner(project, template, name, created_by_run)
            .await
            .map_err(|e| anyhow::anyhow!("{e:#}{WORKTREE_HINT}"))
    }

    async fn create_direct_workspace_inner(
        &self,
        project: &ProjectDef,
        template: &TeamTemplate,
        name: &str,
        created_by_run: Option<&str>,
    ) -> Result<WorkspaceRow> {
        let _guard = self.direct_lock.lock().await;
        if template.kind != TeamKind::Code {
            bail!("team báo cáo làm trong thư mục báo cáo riêng nên không có chế độ sửa trực tiếp");
        }
        if project.repo.is_none() {
            bail!("project '{}' không có repo nên không sửa trực tiếp được", project.slug);
        }
        let repo = self.repo_for(project, TeamKind::Code).await?;
        let root = repo.root.as_path();

        let branch = sw::current_branch(root).await?;
        if branch.as_deref() != Some(project.base_branch.as_str()) {
            bail!(
                "repo đang ở {}, không phải nhánh gốc {}; checkout {} trước",
                where_is(branch),
                project.base_branch,
                project.base_branch
            );
        }
        let dirty = sw::tracked_changes(root).await?;
        if !dirty.is_empty() {
            let files: Vec<String> = dirty.iter().map(|l| l.get(3..).unwrap_or(l).trim().to_string()).collect();
            bail!("repo có thay đổi chưa commit ở file đã theo dõi ({}); commit hoặc stash chúng trước", listed(&files));
        }
        if sw::merge_in_progress(root).await.unwrap_or(false) {
            bail!("repo đang giữa một lần merge chưa kết thúc; xử lý xong trước");
        }
        if let Some(other) = self.open_direct_workspace(&project.slug).await? {
            bail!("đang có việc sửa trực tiếp '{}' chưa Commit/Bỏ; xong việc đó trước", other.name);
        }

        let base_commit = sw::head_commit(root).await?;
        let snapshot = sw::untracked_files(root).await?;
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO workspaces (id, team, team_template, name, branch, path, base_branch, base_commit, created_by_run, mode, direct_untracked) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'direct', ?)",
        )
        .bind(&id)
        .bind(&project.slug)
        .bind(&template.slug)
        .bind(name)
        .bind(&project.base_branch)
        .bind(std::path::absolute(root)?.to_string_lossy().to_string())
        .bind(&project.base_branch)
        .bind(&base_commit)
        .bind(created_by_run)
        .bind(Json(&snapshot))
        .execute(&self.pool)
        .await?;
        let ws = self.workspace(&id).await?.context("vừa tạo việc mà không đọc lại được")?;
        (self.sink)(crate::StudioEvent::Workspace(ws.clone()));
        Ok(ws)
    }

    /// Thay đổi của việc so với điểm bắt đầu: file sửa, file mới, file xoá.
    pub async fn direct_changes(&self, id: &str) -> Result<sw::DirectChanges> {
        let ws = self.direct_workspace(id).await?;
        let scope = self.direct_scope_of(&ws).await?;
        sw::direct_changes(Path::new(&ws.path), &ws.base_commit, &scope).await
    }

    /// Tên kế hoạch đã duyệt của việc (làm tiêu đề commit).
    async fn approved_plan_title(&self, workspace_id: &str) -> Result<Option<String>> {
        let body: Option<Json<crate::conversations::PlanBody>> = sqlx::query_scalar(
            "SELECT body FROM plans WHERE workspace_id = ? AND status = 'approved' ORDER BY approved_at DESC, version DESC LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(body.map(|b| b.0.title).filter(|t| !t.trim().is_empty()))
    }

    /// Người dùng bấm Commit: commit đúng tập thay đổi của việc lên nhánh gốc (không push), chạy hook của repo.
    ///
    /// Từ chối khi còn lượt đang chạy, khi repo đã đổi nhánh hoặc có commit mới, và khi cổng chưa qua (trừ `force`).
    pub async fn commit_direct(&self, id: &str, force: bool) -> Result<WorkspaceRow> {
        let _guard = self.direct_lock.lock().await;
        let ws = self.direct_workspace(id).await?;
        self.ensure_not_running(&ws).await?;
        if self.direct_moved_reason(&ws).await?.is_some() {
            bail!("bạn đã commit/đổi nhánh trong lúc việc chạy; hãy tự xử lý rồi Bỏ hoặc commit tay");
        }
        let gate = self.gate(&ws, None).await?;
        if !gate.ok && !force {
            bail!("chưa commit được việc '{}', còn thiếu:\n- {}", ws.name, gate.missing.join("\n- "));
        }
        let repo = Path::new(&ws.path);
        let scope = self.direct_scope_of(&ws).await?;
        let changes = sw::direct_changes(repo, &ws.base_commit, &scope).await?;
        if changes.is_empty() {
            bail!("việc '{}' không có thay đổi nào để commit", ws.name);
        }
        let title = format!("{} (KOOLA_Studio)", self.approved_plan_title(&ws.id).await?.unwrap_or_else(|| ws.name.clone()));
        let sha = sw::commit_direct_changes(repo, &changes, &title, ws.summary.as_deref()).await?;
        sqlx::query(
            "UPDATE workspaces SET merge_commit = ?, status = 'merged', conflict_files = NULL, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(&sha)
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.emit_workspace(id).await;
        self.workspace(id).await?.context("không đọc lại được việc")
    }

    /// Người dùng bấm Bỏ thay đổi: đưa file đã theo dõi về bản ở commit hiện tại (HEAD) của repo, xoá file việc tạo ra (và thư mục rỗng sinh ra).
    /// File chưa theo dõi có sẵn của người dùng và file bị ignore không bao giờ bị đụng. Phần nào không làm được thì báo lỗi
    /// kể rõ và việc vẫn mở để thử lại.
    pub async fn revert_direct(&self, id: &str) -> Result<WorkspaceRow> {
        let _guard = self.direct_lock.lock().await;
        self.revert_direct_locked(id).await
    }

    /// Repo đang ở đúng nhánh gốc của việc: Bỏ thay đổi khôi phục file về HEAD, nên HEAD phải là của nhánh đã duyệt.
    pub(crate) async fn ensure_direct_on_base_for_revert(&self, ws: &WorkspaceRow) -> Result<()> {
        let branch = sw::current_branch(Path::new(&ws.path)).await?;
        if branch.as_deref() != Some(ws.base_branch.as_str()) {
            bail!("repo đang ở {}, không phải {}; chuyển về {} rồi bấm lại", where_is(branch), ws.base_branch, ws.base_branch);
        }
        Ok(())
    }

    /// Thân của `revert_direct`; người gọi PHẢI đang giữ `direct_lock` (tokio Mutex không vào lại được: gọi `revert_direct` từ đây sẽ tự khoá chết).
    pub(crate) async fn revert_direct_locked(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.direct_workspace(id).await?;
        self.ensure_not_running(&ws).await?;
        self.ensure_direct_on_base_for_revert(&ws).await?;
        let repo = Path::new(&ws.path);
        let scope = self.direct_scope_of(&ws).await?;
        let changes = sw::direct_changes(repo, &ws.base_commit, &scope).await?;
        sw::revert_direct_changes(repo, &scope, &changes).await?;
        sqlx::query(
            "UPDATE workspaces SET status = 'discarded', conflict_files = NULL, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.emit_workspace(id).await;
        self.workspace(id).await?.context("không đọc lại được việc")
    }

    /// Việc sửa trực tiếp đang mở hoặc chờ commit của project, nếu có.
    pub(crate) async fn open_direct_workspace(&self, project: &str) -> Result<Option<WorkspaceRow>> {
        let id: Option<String> = sqlx::query_scalar(
            "SELECT id FROM workspaces WHERE team = ? AND mode = 'direct' AND status IN ('open', 'ready') ORDER BY created_at LIMIT 1",
        )
        .bind(project)
        .fetch_optional(&self.pool)
        .await?;
        match id {
            Some(id) => self.workspace(&id).await,
            None => Ok(None),
        }
    }
}
