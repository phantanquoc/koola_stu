//! Vòng đời một việc sau khi agent làm xong: merge, huỷ, dọn dẹp, kiểm merge trước, cập nhật từ nhánh gốc
//! và làm tiếp. Chỉ người dùng (qua app) gọi được; agent không có đường nào tới các hàm này.
//!
//! Các hàm ở đây làm việc với chế độ `worktree`. Việc sửa trực tiếp (`mode = 'direct'`) có vòng đời riêng trong
//! `direct.rs` (Commit hoặc Bỏ thay đổi): merge, cập nhật, huỷ cập nhật, dọn dẹp bị từ chối (xem `ensure_worktree_mode`);
//! kiểm merge trả "không áp dụng"; làm tiếp dùng chung luật; huỷ việc thì dừng lượt chạy rồi bỏ thay đổi.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use sqlx::types::Json;
use studio_core::TeamKind;
use studio_workspace as sw;

use crate::gate::Gate;
use crate::{Engine, StudioEvent, WorkspaceRow};

/// Chờ tối đa bấy nhiêu để các lượt đang chạy của một việc dừng hẳn khi huỷ việc.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Việc kèm cổng, khả năng làm tiếp và trạng thái đang chạy: thứ giao diện hiển thị.
#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceView {
    #[serde(flatten)]
    pub row: WorkspaceRow,
    pub gate: Gate,
    pub can_resume: bool,
    pub running: bool,
}

/// Kết quả cập nhật việc từ nhánh gốc.
#[derive(Debug, Clone, Serialize)]
pub struct SyncResult {
    /// up_to_date | merged | conflict
    pub state: String,
    pub files: Vec<String>,
    /// Lượt lead mở để kiểm lại hoặc gỡ xung đột; `None` khi không cần.
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResumeStarted {
    pub run_id: String,
}

fn ensure_worktree_mode(ws: &WorkspaceRow) -> Result<()> {
    if ws.mode != "worktree" {
        bail!("việc sửa trực tiếp dùng Commit/Bỏ thay đổi");
    }
    Ok(())
}

impl Engine {
    pub(crate) async fn emit_workspace(&self, id: &str) {
        if let Ok(Some(ws)) = self.workspace(id).await {
            (self.sink)(StudioEvent::Workspace(ws));
        }
    }

    /// Việc còn hoạt động (chưa merge, chưa huỷ).
    pub(crate) async fn active_workspace(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        if ws.status == "merged" || ws.status == "discarded" {
            bail!("việc '{}' đã {}", ws.name, if ws.status == "merged" { "được merge" } else { "bị huỷ" });
        }
        Ok(ws)
    }

    pub(crate) async fn ensure_not_running(&self, ws: &WorkspaceRow) -> Result<()> {
        if self.workspace_running(&ws.id, None).await? > 0 {
            bail!("việc '{}' còn agent đang chạy; chờ xong hoặc bấm Dừng rồi thử lại", ws.name);
        }
        Ok(())
    }

    async fn approved_plan_exists(&self, workspace_id: &str) -> Result<bool> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM plans WHERE workspace_id = ? AND status = 'approved'")
            .bind(workspace_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(n > 0)
    }

    /// Việc đang mở, không ai chạy, có kế hoạch đã duyệt và worktree còn đó.
    async fn can_resume(&self, ws: &WorkspaceRow, running: bool) -> Result<bool> {
        Ok(ws.status == "open" && !running && Path::new(&ws.path).exists() && self.approved_plan_exists(&ws.id).await?)
    }

    /// Việc kèm cổng. Không tính được cổng (project bị gỡ, git lỗi) thì cổng báo lý do chứ không làm hỏng cả danh sách.
    pub async fn workspace_view(&self, ws: WorkspaceRow) -> Result<WorkspaceView> {
        let gate = match self.gate(&ws, None).await {
            Ok(g) => g,
            Err(e) => Gate { ok: false, missing: vec![format!("không tính được cổng merge: {e:#}")], test: None, review: None, test_required: false },
        };
        let running = self.workspace_running(&ws.id, None).await? > 0;
        let can_resume = self.can_resume(&ws, running).await?;
        Ok(WorkspaceView { row: ws, gate, can_resume, running })
    }

    pub async fn list_workspace_views(&self, team: Option<&str>) -> Result<Vec<WorkspaceView>> {
        let mut out = Vec::new();
        for ws in self.list_workspaces(team).await? {
            out.push(self.workspace_view(ws).await?);
        }
        Ok(out)
    }

    /// Xoá worktree và nhánh của việc đã merge hoặc huỷ. Thành công thì bỏ cờ `cleanup_pending`,
    /// lỗi thì giữ cờ để dọn lại sau. Trả về lỗi để lời gọi tự quyết định có báo hay không.
    async fn try_cleanup(&self, ws: &WorkspaceRow) -> Result<()> {
        ensure_worktree_mode(ws)?;
        let (project, template) = self.workspace_context(ws).await?;
        let repo = self.repo_for(&project, template.kind).await?;
        repo.remove_task(Path::new(&ws.path), &ws.branch, true).await?;
        sqlx::query("UPDATE workspaces SET cleanup_pending = 0, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
            .bind(&ws.id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Dọn best-effort sau khi trạng thái đã ghi: lỗi chỉ để lại cờ `cleanup_pending`.
    async fn cleanup_best_effort(&self, ws: &WorkspaceRow) -> Result<WorkspaceRow> {
        if let Err(e) = self.try_cleanup(ws).await {
            tracing::warn!(workspace = %ws.name, "chưa dọn được worktree: {e:#}");
        }
        self.emit_workspace(&ws.id).await;
        self.workspace(&ws.id).await?.context("không đọc lại được việc")
    }

    /// Người dùng duyệt: merge nhánh việc vào nhánh gốc rồi dọn worktree và nhánh việc.
    ///
    /// Cổng (xem `gate`) phải qua, trừ khi `force`. Merge xong thì ghi `merged` NGAY, rồi mới dọn: dọn lỗi
    /// không làm mất việc đã merge, chỉ để lại `cleanup_pending`. Nhánh việc đã nằm sẵn trong nhánh gốc
    /// (merge từ trước mà chưa ghi) thì chỉ ghi trạng thái, không tạo commit merge.
    pub async fn merge_workspace(&self, id: &str, force: bool) -> Result<WorkspaceRow> {
        let ws = self.active_workspace(id).await?;
        ensure_worktree_mode(&ws)?;
        self.ensure_not_running(&ws).await?;
        if ws.status == "open" && !force {
            bail!("việc '{}' chưa xin merge (đang làm); chỉ merge được khi bật ép merge", ws.name);
        }
        if ws.conflict_files.is_some() || sw::merge_in_progress(Path::new(&ws.path)).await.unwrap_or(false) {
            bail!("việc '{}' đang có xung đột chưa gỡ; gỡ xung đột hoặc huỷ lần cập nhật trước", ws.name);
        }
        let gate = self.gate(&ws, None).await?;
        if !gate.ok && !force {
            bail!("chưa merge được việc '{}', còn thiếu:\n- {}", ws.name, gate.missing.join("\n- "));
        }

        let (project, template) = self.workspace_context(&ws).await?;
        let repo = self.repo_for(&project, template.kind).await?;
        // Repo của người dùng đang giữ thay đổi chưa commit của một việc sửa trực tiếp: merge sẽ bị git từ chối, nên nói rõ nguyên nhân.
        if template.kind == TeamKind::Code
            && let Some(direct) = self.open_direct_workspace(&ws.team).await?
            && !sw::tracked_changes(&repo.root).await?.is_empty()
        {
            bail!(
                "chưa merge được việc '{}': repo đang có thay đổi chưa commit của việc sửa trực tiếp '{}'; Commit hoặc Bỏ thay đổi của việc đó trước",
                ws.name,
                direct.name
            );
        }
        let already = sw::is_ancestor(&repo.root, &ws.branch, &ws.base_branch)
            .await
            .with_context(|| format!("không kiểm được nhánh {} đã vào {} chưa", ws.branch, ws.base_branch))?;
        let merge_commit = if already {
            None
        } else {
            let mut message = format!("Merge việc '{}' từ KOOLA_Studio", ws.name);
            if let Some(summary) = ws.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                message.push_str("\n\n");
                message.push_str(summary.trim());
            }
            Some(repo.merge_task(&ws.branch, &ws.base_branch, &message).await?)
        };
        sqlx::query(
            "UPDATE workspaces SET merge_commit = ?, status = 'merged', cleanup_pending = 1, conflict_files = NULL, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(&merge_commit)
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.emit_workspace(id).await;
        self.cleanup_best_effort(&ws).await
    }

    /// Người dùng huỷ việc: dừng mọi lượt đang chạy của việc, xoá worktree và nhánh việc; nhánh gốc không đổi.
    ///
    /// Việc sửa trực tiếp: sau khi dừng các lượt chạy thì bỏ thay đổi y như `revert_direct`. "Huỷ việc" không bao giờ
    /// được để lại file đã sửa trong repo của người dùng; nếu không bỏ hết được thì báo lỗi và việc vẫn mở (các lượt đã dừng).
    pub async fn discard_workspace(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.active_workspace(id).await?;
        if ws.mode == "direct" {
            self.stop_workspace_runs(&ws.id).await?;
            return self.revert_direct(id).await;
        }
        ensure_worktree_mode(&ws)?;
        self.stop_workspace_runs(&ws.id).await?;
        sqlx::query(
            "UPDATE workspaces SET status = 'discarded', cleanup_pending = 1, conflict_files = NULL, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.emit_workspace(id).await;
        self.cleanup_best_effort(&ws).await
    }

    /// Dừng mọi lượt đang chạy gắn với việc (lead và lượt con) rồi chờ chúng thật sự dừng, để không còn
    /// tiến trình nào giữ worktree hay commit vào đó khi xoá.
    async fn stop_workspace_runs(&self, workspace_id: &str) -> Result<()> {
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            let running: Vec<String> = sqlx::query_scalar(
                "SELECT id FROM runs WHERE status = 'running' AND (workspace_id = ?1 OR lead_workspace_id = ?1)",
            )
            .bind(workspace_id)
            .fetch_all(&self.pool)
            .await?;
            if running.is_empty() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("không dừng được {} lượt đang chạy của việc; thử lại sau", running.len());
            }
            for run_id in running {
                // Lượt đã dừng theo lượt cha, hoặc chưa kịp có tiến trình để dừng: vòng sau sẽ kiểm lại.
                let _ = self.cancel_run(&run_id).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Dọn lại worktree và nhánh của việc đã merge/huỷ mà lần dọn trước bị lỗi (`cleanup_pending`).
    pub async fn cleanup_workspace(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        ensure_worktree_mode(&ws)?;
        if ws.status != "merged" && ws.status != "discarded" {
            bail!("việc '{}' chưa merge hay huỷ nên không có gì để dọn", ws.name);
        }
        if ws.cleanup_pending {
            self.try_cleanup(&ws).await.map_err(|e| anyhow::anyhow!("chưa dọn được việc '{}': {e:#}", ws.name))?;
            self.emit_workspace(id).await;
        }
        self.workspace(id).await?.context("không đọc lại được việc")
    }

    /// Thử merge trước, không đụng repo: xung đột với nhánh gốc hiện tại không.
    pub async fn check_merge(&self, id: &str) -> Result<sw::MergeCheck> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        if ws.status == "merged" || ws.status == "discarded" || ws.mode != "worktree" {
            return Ok(sw::MergeCheck::not_applicable());
        }
        let (project, template) = match self.workspace_context(&ws).await {
            Ok(c) => c,
            Err(e) => return Ok(sw::MergeCheck::unknown(format!("{e:#}"))),
        };
        let repo = match self.repo_for(&project, template.kind).await {
            Ok(r) => r,
            Err(e) => return Ok(sw::MergeCheck::unknown(format!("{e:#}"))),
        };
        Ok(sw::check_merge(&repo.root, &ws.base_branch, &ws.branch).await)
    }

    /// Cập nhật việc từ nhánh gốc (gộp nhánh gốc vào nhánh việc trong worktree), rồi mở lượt lead:
    /// gộp sạch thì kiểm lại (test + review), xung đột thì gỡ xung đột. Đã cập nhật sẵn thì không làm gì.
    pub async fn sync_workspace(self: &Arc<Self>, id: &str) -> Result<SyncResult> {
        let ws = self.active_workspace(id).await?;
        ensure_worktree_mode(&ws)?;
        self.ensure_not_running(&ws).await?;
        let worktree = Path::new(&ws.path);
        if !worktree.exists() {
            bail!("worktree của việc '{}' không còn ở {}", ws.name, ws.path);
        }
        if ws.conflict_files.is_some() || sw::merge_in_progress(worktree).await? {
            bail!("việc '{}' đang có xung đột chưa gỡ; gỡ xong hoặc huỷ lần cập nhật rồi mới cập nhật tiếp", ws.name);
        }
        // Kiểm trước khi đụng git: lead có, hội thoại rảnh, để không gộp xong mới phát hiện không mở được lượt.
        let turn = self.prepare_lead_turn(&ws).await?;

        match sw::sync_from_base(worktree, &ws.base_branch).await? {
            sw::SyncOutcome::UpToDate => Ok(SyncResult { state: "up_to_date".into(), files: Vec::new(), run_id: None }),
            sw::SyncOutcome::Merged => {
                let base = sw::merge_base(worktree, &ws.base_branch).await?;
                sqlx::query(
                    "UPDATE workspaces SET base_commit = ?, status = 'open', conflict_files = NULL, \
                     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
                )
                .bind(&base)
                .bind(id)
                .execute(&self.pool)
                .await?;
                self.emit_workspace(id).await;
                let ws = self.workspace(id).await?.context("không đọc lại được việc")?;
                let detail = format!(
                    "- Việc vừa được cập nhật từ nhánh gốc {}: gộp sạch, không xung đột. Mã đã đổi nên mọi kết quả test và review cũ hết hiệu lực.\n\
                     - Giao vai kiểm thử và vai review kiểm lại bản code hiện tại (kèm workspace '{}'); lỗi thì giao vai viết code sửa. \
                     Xong thì request_merge. Đừng sửa phạm vi so với kế hoạch.",
                    ws.base_branch, ws.name
                );
                let started = self
                    .start_lead_turn(&ws, turn, "KIỂM LẠI SAU CẬP NHẬT", &format!("Kiểm lại việc '{}' sau khi cập nhật từ {}", ws.name, ws.base_branch), &detail)
                    .await
                    .map_err(|e| anyhow::anyhow!("đã cập nhật việc từ {} nhưng chưa mở được lượt kiểm lại: {e:#}", ws.base_branch))?;
                Ok(SyncResult { state: "merged".into(), files: Vec::new(), run_id: Some(started.id) })
            }
            sw::SyncOutcome::Conflict(files) => {
                sqlx::query(
                    "UPDATE workspaces SET conflict_files = ?, status = 'open', updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
                )
                .bind(Json(&files))
                .bind(id)
                .execute(&self.pool)
                .await?;
                self.emit_workspace(id).await;
                let ws = self.workspace(id).await?.context("không đọc lại được việc")?;
                let detail = format!(
                    "- Cập nhật việc từ nhánh gốc {} bị XUNG ĐỘT; dấu xung đột (<<<<<<<, =======, >>>>>>>) đang nằm trong các file:\n{}\n\
                     - Giao vai viết code (kèm workspace '{}') gỡ xung đột: mở từng file trên, giữ ý định của CẢ HAI bên, xoá hết dấu xung đột, \
                     không chạy git. Studio tự kết thúc lần merge khi không còn dấu.\n\
                     - Sau đó giao vai kiểm thử và vai review kiểm lại, rồi request_merge.",
                    ws.base_branch,
                    files.iter().map(|f| format!("  - {f}")).collect::<Vec<_>>().join("\n"),
                    ws.name
                );
                let started = self
                    .start_lead_turn(&ws, turn, "GỠ XUNG ĐỘT", &format!("Gỡ xung đột của việc '{}' với {}", ws.name, ws.base_branch), &detail)
                    .await
                    .map_err(|e| anyhow::anyhow!("việc xung đột với {} nhưng chưa mở được lượt gỡ xung đột: {e:#}", ws.base_branch))?;
                Ok(SyncResult { state: "conflict".into(), files, run_id: Some(started.id) })
            }
        }
    }

    /// Huỷ lần cập nhật đang xung đột: `git merge --abort`, bỏ danh sách file xung đột.
    pub async fn abort_sync(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.active_workspace(id).await?;
        ensure_worktree_mode(&ws)?;
        self.ensure_not_running(&ws).await?;
        let worktree = Path::new(&ws.path);
        if sw::merge_in_progress(worktree).await? {
            sw::abort_merge(worktree).await?;
        } else if ws.conflict_files.is_none() {
            bail!("việc '{}' không có lần cập nhật nào đang dở", ws.name);
        }
        sqlx::query("UPDATE workspaces SET conflict_files = NULL, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.emit_workspace(id).await;
        self.workspace(id).await?.context("không đọc lại được việc")
    }

    /// Sau commit của một lượt: nếu việc đang xung đột mà lần merge đã kết thúc (mọi dấu đã gỡ) thì bỏ danh sách
    /// file xung đột và đặt lại điểm tách ở commit gốc chung mới, để diff chỉ còn phần của việc.
    pub(crate) async fn after_commit(&self, workspace_id: &str) -> Result<()> {
        let Some(ws) = self.workspace(workspace_id).await? else {
            return Ok(());
        };
        let worktree = Path::new(&ws.path);
        if ws.conflict_files.is_none() || sw::merge_in_progress(worktree).await? {
            return Ok(());
        }
        let base = sw::merge_base(worktree, &ws.base_branch).await?;
        sqlx::query(
            "UPDATE workspaces SET conflict_files = NULL, base_commit = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(&base)
        .bind(workspace_id)
        .execute(&self.pool)
        .await?;
        self.emit_workspace(workspace_id).await;
        Ok(())
    }

    /// Làm tiếp một việc đang mở: mở lượt lead mới kèm kế hoạch đã duyệt và những gì cổng còn thiếu.
    pub async fn resume_workspace(self: &Arc<Self>, id: &str) -> Result<ResumeStarted> {
        let ws = self.active_workspace(id).await?;
        if ws.status != "open" {
            bail!("việc '{}' đang {}: chỉ làm tiếp được việc đang mở", ws.name, if ws.status == "ready" { "chờ merge" } else { &ws.status });
        }
        self.ensure_not_running(&ws).await?;
        if !Path::new(&ws.path).exists() {
            bail!("{} của việc '{}' không còn ở {}", if ws.mode == "direct" { "repo" } else { "worktree" }, ws.name, ws.path);
        }
        if ws.mode == "direct" {
            self.ensure_direct_on_base(&ws).await?;
        }
        let turn = self.prepare_lead_turn(&ws).await?;
        if turn.plan.is_none() {
            bail!("việc '{}' chưa có kế hoạch đã duyệt nên không làm tiếp được", ws.name);
        }
        let gate = self.gate(&ws, None).await?;
        let missing = if gate.missing.is_empty() {
            "  (cổng không còn thiếu gì: có thể request_merge nếu mọi tiêu chí nghiệm thu đã đạt)".to_string()
        } else {
            gate.missing.iter().map(|m| format!("  - {m}")).collect::<Vec<_>>().join("\n")
        };
        let detail = format!(
            "- Lượt trước dừng giữa chừng; làm tiếp từ hiện trạng. Xem workspace_diff trước khi giao việc.\n\
             - Cổng xin merge hiện còn thiếu:\n{missing}\n\
             - Giao việc cho đúng vai để lấp từng mục thiếu, chỉ làm phần còn lại của kế hoạch."
        );
        let started = self
            .start_lead_turn(&ws, turn, "LÀM TIẾP", &format!("Làm tiếp việc '{}'", ws.name), &detail)
            .await?;
        Ok(ResumeStarted { run_id: started.id })
    }

    /// Khi mở app: việc đã merge/huỷ mà thư mục worktree còn đó thì đánh dấu cần dọn (lần dọn trước bị ngắt).
    /// Chỉ chế độ worktree: ở chế độ sửa trực tiếp `path` là repo của người dùng, không bao giờ được xoá.
    pub(crate) async fn reconcile_workspaces(&self) -> Result<usize> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, path FROM workspaces WHERE status IN ('merged', 'discarded') AND cleanup_pending = 0 AND mode = 'worktree'",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut marked = 0;
        for (id, path) in rows {
            if Path::new(&path).exists() {
                sqlx::query("UPDATE workspaces SET cleanup_pending = 1 WHERE id = ?").bind(&id).execute(&self.pool).await?;
                marked += 1;
            }
        }
        Ok(marked)
    }
}
