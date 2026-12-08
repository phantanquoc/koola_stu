//! Vòng đời một việc sau khi agent làm xong: merge, huỷ, dọn dẹp, kiểm merge trước, cập nhật từ nhánh gốc
//! và làm tiếp. Chỉ người dùng (qua app) gọi được; agent không có đường nào tới các hàm này.
//!
//! Mọi việc đều là nhánh + worktree riêng. Việc cũ chế độ sửa trực tiếp (`mode = 'direct'`) chỉ còn là lịch sử: mọi hàm ở đây
//! từ chối nó (xem `ensure_not_legacy_direct`) và không bao giờ chạy git hay xoá gì ở `path` của nó (là repo của người dùng).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use sqlx::types::Json;
use studio_workspace as sw;

use crate::gate::Gate;
use crate::workspaces::{RemovedTest, ensure_not_legacy_direct};
use crate::{Engine, StudioEvent, WorkspaceRow};

/// Chờ tối đa bấy nhiêu để các lượt đang chạy của một việc dừng hẳn khi huỷ việc.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Số lần thử dừng lượt rồi lấy khoá khi huỷ việc, phòng lượt mới bắt đầu giữa hai bước.
const DISCARD_ATTEMPTS: usize = 3;

/// Lời nhắn của commit gộp: `(tiêu đề, nội dung)`. Tiêu đề = `commit_title` của việc, không có thì tiêu đề kế hoạch đã duyệt, không có
/// nữa thì `Việc '<tên>'`. Nội dung = tóm tắt, rồi "Tiêu chí nghiệm thu:" (khi có kế hoạch), rồi "Test bị xoá/đổi tên:" (khi `removed` không
/// rỗng: chỉ truyền khai báo đang có hiệu lực ở HEAD được merge), rồi dòng cuối `KOOLA-Task: <mã việc>`: dòng cuối là dấu để nhận ra việc
/// đã merge dù trạng thái chưa kịp ghi (xem `merge_workspace`).
pub(crate) fn squash_message(ws: &WorkspaceRow, plan: Option<&crate::conversations::PlanBody>, removed: &[RemovedTest]) -> (String, String) {
    squash_message_of(&ws.id, &ws.name, ws.commit_title.as_deref(), ws.summary.as_deref(), plan, removed)
}

/// Phần thuần của `squash_message` (không cần dòng `workspaces`, để kiểm riêng).
pub(crate) fn squash_message_of(
    id: &str,
    name: &str,
    commit_title: Option<&str>,
    summary: Option<&str>,
    plan: Option<&crate::conversations::PlanBody>,
    removed: &[RemovedTest],
) -> (String, String) {
    let one_line = |s: &str| s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_string();
    let subject = Some(commit_title.map(one_line).unwrap_or_default())
        .filter(|s| !s.is_empty())
        .or_else(|| plan.map(|p| one_line(&p.title)).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| format!("Việc '{name}'"));
    let mut subject = subject;
    if subject.chars().count() > crate::workspaces::MAX_COMMIT_TITLE {
        subject = subject.chars().take(crate::workspaces::MAX_COMMIT_TITLE - 1).collect::<String>() + "…";
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(summary) = summary.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(summary.to_string());
    }
    if let Some(p) = plan {
        let criteria: Vec<String> =
            p.acceptance_criteria.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).map(|c| format!("- {}", c.replace('\n', " "))).collect();
        if !criteria.is_empty() {
            parts.push(format!("Tiêu chí nghiệm thu:\n{}", criteria.join("\n")));
        }
    }
    if !removed.is_empty() {
        let lines: Vec<String> = removed.iter().map(|r| format!("- {} — {}", r.test.replace(['\n', '\r'], " "), r.reason)).collect();
        parts.push(format!("Test bị xoá/đổi tên:\n{}", lines.join("\n")));
    }
    parts.push(format!("{}: {id}", sw::TASK_TRAILER));
    (subject, parts.join("\n\n"))
}

/// Việc kèm cổng, khả năng làm tiếp và trạng thái đang chạy: thứ giao diện hiển thị.
#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceView {
    #[serde(flatten)]
    pub row: WorkspaceRow,
    pub gate: Gate,
    pub can_resume: bool,
    pub running: bool,
    /// Worktree đang giữa một lần merge chưa kết thúc (có `MERGE_HEAD`): chỉ khi đó "Huỷ cập nhật" mới huỷ được.
    pub merge_in_progress: bool,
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

impl Engine {
    pub(crate) async fn emit_workspace(&self, id: &str) {
        if let Ok(Some(ws)) = self.workspace(id).await {
            (self.sink)(StudioEvent::Workspace(ws));
        }
    }

    /// Việc còn hoạt động (chưa merge, chưa huỷ), và không phải việc cũ chế độ sửa trực tiếp.
    pub(crate) async fn active_workspace(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        ensure_not_legacy_direct(&ws)?;
        if ws.status == "merged" || ws.status == "discarded" {
            bail!("việc '{}' đã {}", ws.name, if ws.status == "merged" { "được merge" } else { "bị huỷ" });
        }
        Ok(ws)
    }

    /// Lấy khoá của project chứa việc `id` (xem `Engine::project_lock`). Việc không có thì lỗi. Người gọi đọc lại việc SAU khi có khoá.
    async fn lock_project_of(&self, id: &str) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        Ok(self.project_lock(&ws.team).await)
    }

    /// Mọi thao tác ở đây ĐỤNG worktree của việc (cập nhật, huỷ cập nhật, merge, huỷ, dọn): lấy khoá của project VÀ tắt việc nền chạy
    /// test của việc rồi mới làm (xem `lock_and_quiesce`). Người gọi đọc lại việc SAU khi có khoá.
    async fn lock_and_quiesce_of(&self, id: &str) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let ws = self.workspace(id).await?.context("không có việc này")?;
        self.lock_and_quiesce(&ws.team, &ws.id).await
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
        // Việc cũ chế độ sửa trực tiếp chỉ là lịch sử: không có cổng để tính (và không được chạm vào repo của người dùng).
        let gate = if ws.mode == "direct" {
            Gate { ok: false, missing: Vec::new(), test_run: None, review: None, test_required: false, removed_tests: Vec::new(), head: None }
        } else {
            match self.gate(&ws, None).await {
                Ok(g) => g,
                Err(e) => Gate { ok: false, missing: vec![format!("không tính được cổng merge: {e:#}")], test_run: None, review: None, test_required: false, removed_tests: Vec::new(), head: None },
            }
        };
        let running = self.workspace_running(&ws.id, None).await? > 0;
        let can_resume = self.can_resume(&ws, running).await?;
        let merge_in_progress = ws.mode == "worktree"
            && (ws.status == "open" || ws.status == "ready")
            && Path::new(&ws.path).exists()
            && sw::merge_in_progress(Path::new(&ws.path)).await.unwrap_or(false);
        Ok(WorkspaceView { row: ws, gate, can_resume, running, merge_in_progress })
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
        ensure_not_legacy_direct(ws)?;
        // Gỡ worktree là đụng worktree: tắt việc nền chạy test trước. Người gọi không được giữ khoá project (khoá không tái nhập).
        // Việc đã `merged`/`discarded` thì không lần chạy test nào đăng ký được nữa (`start_head_run` và baseline từ chối việc đã đóng
        // ngay dưới khoá), cũng không có lượt sửa nào mở được. Nên chỉ cần khoá + tắt để chắc chắn KHÔNG còn việc nền nào, rồi nhả
        // khoá TRƯỚC `git worktree remove --force` (có thể mất nhiều phút): các việc khác của project không phải chờ.
        drop(self.lock_and_quiesce(&ws.team, &ws.id).await?);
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

    /// Người dùng duyệt: gộp nhánh việc vào nhánh gốc thành MỘT commit (squash, chạy hook của repo, dòng cuối `KOOLA-Task: <mã>`) rồi
    /// dọn worktree và nhánh việc.
    ///
    /// Cổng (xem `gate`) phải qua, trừ khi `force`. Merge xong thì ghi `merged` NGAY, rồi mới dọn: dọn lỗi
    /// không làm mất việc đã merge, chỉ để lại `cleanup_pending`. Đã có commit mang dấu `KOOLA-Task` của việc trong nhánh gốc, hoặc nhánh
    /// việc đã là tổ tiên của nhánh gốc (merge `--no-ff` kiểu cũ), thì chỉ ghi trạng thái, không tạo commit nữa. Hook từ chối hay xung đột
    /// thì checkout được khôi phục, việc giữ nguyên trạng thái và lỗi mang đầu ra của git/hook.
    pub async fn merge_workspace(self: &Arc<Self>, id: &str, force: bool) -> Result<WorkspaceRow> {
        let merged = self.merge_workspace_inner(id, force).await;
        // Merge đã tắt lần chạy test đang dở để lấy khoá; nếu rồi không merge được (cổng, xung đột, hook từ chối...) thì việc vẫn mở và
        // mã không đổi: chạy lại test, kẻo cổng kẹt ở "chưa có kết quả test" tới lượt sửa sau. Merge được thì việc đã đóng, không có gì chạy.
        if merged.is_err() {
            self.spawn_head_trigger(id);
        }
        merged
    }

    async fn merge_workspace_inner(&self, id: &str, force: bool) -> Result<WorkspaceRow> {
        // Khoá TRƯỚC mọi điều kiện: chờ khoá xong mới kiểm (trạng thái, lượt đang chạy, xung đột, cổng), nên không
        // điều kiện nào cũ đi trong lúc chờ. Mọi đường bắt đầu lượt chạy (xem `open_for_run`) cũng lấy khoá này, nên không lượt nào chen
        // vào giữa lúc kiểm và lúc ghi `merged`. Nhả khoá trước khi dọn worktree. Lần chạy test đang dở (nếu có) bị tắt cùng lúc có khoá:
        // sắp đụng nhánh gốc nên nó không còn ý nghĩa, và không lần chạy mới nào đăng ký được chen vào trong lúc ta giữ khoá.
        let _guard = self.lock_and_quiesce_of(id).await?;
        let ws = self.active_workspace(id).await?;
        ensure_not_legacy_direct(&ws)?;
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
        // Đã merge từ trước mà chưa kịp ghi trạng thái? (1) commit gộp mang dòng `KOOLA-Task: <mã>` (lần merge squash gặp sự cố giữa chừng);
        // (2) nhánh việc đã là tổ tiên của nhánh gốc (merge `--no-ff` kiểu cũ). Cả hai thì chỉ ghi trạng thái, không commit lần nữa.
        let found = repo
            .find_task_commit(&ws.base_branch, &ws.id)
            .await
            .with_context(|| format!("không kiểm được việc '{}' đã có commit gộp trong {} chưa", ws.name, ws.base_branch))?;
        let merge_commit = if let Some(sha) = found {
            Some(sha)
        } else if sw::is_ancestor(&repo.root, &ws.branch, &ws.base_branch)
            .await
            .with_context(|| format!("không kiểm được nhánh {} đã vào {} chưa", ws.branch, ws.base_branch))?
        {
            None
        } else {
            let plan = self.approved_plan_of(&ws.id).await?;
            // Khai báo test bị xoá/đổi tên chỉ ghi vào commit khi đúng HEAD đang được merge (commit mới thì khai báo hết hiệu lực).
            let removed = ws.declared_at(gate.head.as_deref());
            let (subject, body) = squash_message(&ws, plan.as_ref().map(|p| &p.body.0), &removed);
            Some(repo.squash_task(&ws.branch, &ws.base_branch, &subject, &body).await?)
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
        // Việc đã `merged` nên không có gì đăng ký chạy test hay mở lượt được nữa: nhả khoá, rồi dọn. `try_cleanup` chỉ lấy lại khoá rất ngắn
        // (chắc chắn không còn việc nền) và nhả TRƯỚC khi gỡ worktree.
        drop(_guard);
        self.cleanup_best_effort(&ws).await
    }

    /// Người dùng huỷ việc: dừng mọi lượt đang chạy của việc, xoá worktree và nhánh việc; nhánh gốc không đổi.
    pub async fn discard_workspace(&self, id: &str) -> Result<WorkspaceRow> {
        let ws = self.active_workspace(id).await?;
        ensure_not_legacy_direct(&ws)?;
        // Dừng lượt chạy KHÔNG giữ khoá project: lead đang chạy có thể đang chờ khoá để giao việc, giữ khoá mà chờ nó dừng là khoá chết.
        // Có khoá rồi thì kiểm lại: lượt mới chen vào giữa thì nhả khoá, dừng tiếp (tối đa vài vòng).
        let mut guard = None;
        for _ in 0..DISCARD_ATTEMPTS {
            self.stop_workspace_runs(&ws.id).await?;
            let g = self.lock_and_quiesce(&ws.team, &ws.id).await?;
            if self.workspace_running(&ws.id, None).await? == 0 {
                guard = Some(g);
                break;
            }
        }
        let Some(guard) = guard else {
            bail!("việc '{}' liên tục có lượt mới bắt đầu; thử lại sau", ws.name);
        };
        // Đọc lại dưới khoá: trong lúc chờ, Merge hoặc một lần Huỷ khác có thể đã chốt việc.
        let ws = self.active_workspace(id).await?;
        sqlx::query(
            "UPDATE workspaces SET status = 'discarded', cleanup_pending = 1, conflict_files = NULL, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.emit_workspace(id).await;
        // Việc đã `discarded` nên không lần chạy test mới nào đăng ký được nữa (xem `start_head_run`); nhả khoá rồi dọn (dọn tự lấy khoá
        // chỉ để chắc không còn việc nền, rồi nhả lại trước khi gỡ worktree).
        drop(guard);
        self.cleanup_best_effort(&ws).await
    }

    /// Người dùng bấm Dừng: dừng mọi lượt đang chạy của việc (lead và lượt con) và chờ chúng dừng hẳn. Trạng thái việc,
    /// worktree và thay đổi giữ nguyên; làm tiếp được bằng "Làm tiếp". Không có lượt nào đang chạy thì báo lỗi.
    pub async fn stop_workspace(&self, id: &str) -> Result<WorkspaceView> {
        let ws = self.active_workspace(id).await?;
        if self.workspace_running(&ws.id, None).await? == 0 {
            bail!("việc '{}' không có lượt nào đang chạy", ws.name);
        }
        self.stop_workspace_runs(&ws.id).await?;
        self.emit_workspace(&ws.id).await;
        let ws = self.workspace(&ws.id).await?.context("không đọc lại được việc")?;
        self.workspace_view(ws).await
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
        ensure_not_legacy_direct(&ws)?;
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
        let synced = self.sync_workspace_inner(id).await;
        // Cập nhật đã tắt lần chạy test đang dở. Lỗi trước khi đổi gì (đang xung đột, còn lượt chạy, git lỗi...) thì mã không đổi: chạy
        // lại test cho HEAD hiện tại. (Các nhánh thành công tự đăng ký lại: `up_to_date`, `merged`; `conflict` thì chưa chạy được.)
        if synced.is_err() {
            self.spawn_head_trigger(id);
        }
        synced
    }

    async fn sync_workspace_inner(self: &Arc<Self>, id: &str) -> Result<SyncResult> {
        // Giữ khoá của project từ lúc kiểm tới lúc lượt lead mở xong (như Làm tiếp): Merge không chen vào giữa lúc gộp và lúc có lượt chạy.
        // Gộp đổi file trong worktree (kể cả file xung đột): lần chạy test đang dở phải tắt TRƯỚC, nếu không khi nó xong `restore_after_run`
        // sẽ khôi phục các file đó về HEAD và xoá dấu xung đột lẫn phần sạch của nhánh gốc, còn `MERGE_HEAD` thì vẫn ở.
        let _guard = self.lock_and_quiesce_of(id).await?;
        let ws = self.active_workspace(id).await?;
        ensure_not_legacy_direct(&ws)?;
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
            sw::SyncOutcome::UpToDate => {
                // Không đổi gì, nhưng ta đã tắt lần chạy test đang dở để lấy khoá: chạy lại cho HEAD hiện tại (đã có kết quả thì không chạy).
                self.spawn_head_trigger(id);
                Ok(SyncResult { state: "up_to_date".into(), files: Vec::new(), run_id: None })
            }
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
                // Mã đã đổi (commit gộp, có thể cả commit gốc mới): chạy test cho HEAD mới ở nền; nó chờ khoá của project mà ta đang giữ.
                self.spawn_head_trigger(id);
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
    pub async fn abort_sync(self: &Arc<Self>, id: &str) -> Result<WorkspaceRow> {
        let aborted = self.abort_sync_inner(id).await;
        // Thành công hay lỗi, HEAD của việc không đổi (huỷ gộp quay về đúng HEAD cũ) mà lần chạy test đã bị tắt: chạy lại cho HEAD
        // hiện tại. `start_head_run` bỏ qua nếu còn xung đột, việc đã đóng hay đã có kết quả.
        self.spawn_head_trigger(id);
        aborted
    }

    async fn abort_sync_inner(&self, id: &str) -> Result<WorkspaceRow> {
        // `merge --abort` và việc chốt sau đó đổi file trong worktree: cùng quy tắc khoá và tắt test như `sync_workspace`.
        let _guard = self.lock_and_quiesce_of(id).await?;
        let ws = self.active_workspace(id).await?;
        ensure_not_legacy_direct(&ws)?;
        self.ensure_not_running(&ws).await?;
        let worktree = Path::new(&ws.path);
        if sw::merge_in_progress(worktree).await? {
            sw::abort_merge(worktree).await?;
        } else if let Some(files) = ws.conflict_files.as_ref().map(|f| f.0.clone()) {
            // Không còn lần merge nào để huỷ: agent đã tự kết thúc nó (có thể mang theo dấu xung đột). Không được lặng lẽ bỏ
            // danh sách xung đột, nếu không cổng ngừng báo trong khi dấu còn nằm ở HEAD.
            let marked = sw::conflict_marker_files(worktree, &files).await?;
            if !marked.is_empty() {
                bail!("lần gộp đã được kết thúc, không huỷ được; còn dấu xung đột trong: {}; giao team gỡ tiếp (Làm tiếp)", marked.join(", "));
            }
            // Sạch dấu: chốt như sau một lượt (bỏ danh sách, đặt lại điểm tách).
            self.after_commit(id).await?;
            return self.workspace(id).await?.context("không đọc lại được việc");
        } else {
            bail!("việc '{}' không có lần cập nhật nào đang dở", ws.name);
        }
        sqlx::query("UPDATE workspaces SET conflict_files = NULL, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.emit_workspace(id).await;
        self.workspace(id).await?.context("không đọc lại được việc")
    }

    /// Sau mỗi lượt có quyền sửa trong việc (kể cả khi không có gì để commit, ví dụ agent tự commit kết thúc lần merge):
    /// nếu việc đang xung đột mà lần merge đã kết thúc thì quét MỌI file trong `conflict_files`. Hết dấu thì bỏ danh sách
    /// và đặt lại điểm tách ở commit gốc chung mới, để diff chỉ còn phần của việc; còn dấu thì giữ danh sách và trả
    /// `Some(lỗi)` để lượt báo lỗi, lead giao coder gỡ tiếp. Bất biến: `conflict_files` chỉ được xoá khi mọi file trong đó sạch dấu,
    /// bất kể ai đã commit.
    pub(crate) async fn after_commit(&self, workspace_id: &str) -> Result<Option<String>> {
        let Some(ws) = self.workspace(workspace_id).await? else {
            return Ok(None);
        };
        let worktree = Path::new(&ws.path);
        let Some(files) = ws.conflict_files.as_ref().map(|f| f.0.clone()) else {
            return Ok(None);
        };
        if sw::merge_in_progress(worktree).await? {
            return Ok(None);
        }
        let marked = sw::conflict_marker_files(worktree, &files).await?;
        if !marked.is_empty() {
            return Ok(Some(format!("lần gộp đã được kết thúc nhưng còn dấu xung đột trong: {}; cần gỡ tiếp", marked.join(", "))));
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
        Ok(None)
    }

    /// Làm tiếp một việc đang mở: mở lượt lead mới kèm kế hoạch đã duyệt và những gì cổng còn thiếu.
    pub async fn resume_workspace(self: &Arc<Self>, id: &str) -> Result<ResumeStarted> {
        // Giữ khoá của project từ lúc kiểm tới lúc lượt lead được tạo, để Merge không chen vào giữa (và ngược lại).
        // Lượt lead không tự lấy khoá này, nên không khoá chết.
        let _guard = self.lock_project_of(id).await?;
        self.ensure_not_preparing(id).await?;
        let ws = self.active_workspace(id).await?;
        if ws.status != "open" {
            bail!("việc '{}' đang {}: chỉ làm tiếp được việc đang mở", ws.name, if ws.status == "ready" { "chờ merge" } else { &ws.status });
        }
        self.ensure_not_running(&ws).await?;
        if !Path::new(&ws.path).exists() {
            bail!("worktree của việc '{}' không còn ở {}", ws.name, ws.path);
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
