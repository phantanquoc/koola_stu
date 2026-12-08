//! Cây tệp của giao diện: chỉ đọc, chỉ trong các "gốc" do engine tự xác định.
//!
//! Giao diện không bao giờ gửi đường dẫn tuyệt đối. Nó gửi `FileRootRef` (project + loại gốc [+ việc])
//! và đường dẫn tương đối; engine tự tìm gốc thật rồi nhờ `studio_workspace::files` kiểm từng
//! đường dẫn (không thoát gốc, không chạm `.git`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use studio_core::TeamKind;
use studio_workspace::files::{self, DirListing, FileContent, FileDiff, FileStat, FileStatus, TreeStatus};

use crate::Engine;
use crate::workspaces::WorkspaceRow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RootKind {
    Repo,
    Task,
    Report,
}

/// Gốc do giao diện chọn. `task` là id của việc, bắt buộc khi `kind == task`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRootRef {
    pub project: String,
    pub kind: RootKind,
    #[serde(default)]
    pub task: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileRoot {
    pub kind: RootKind,
    pub task: Option<String>,
    pub label: String,
    /// Tên thư mục gốc (thành phần cuối của đường dẫn).
    pub name: String,
    /// Thư mục cha, dấu `/`.
    pub parent: String,
    /// Đường dẫn tuyệt đối, dấu phân cách của hệ điều hành.
    pub path: String,
    pub has_base: bool,
    pub exists: bool,
}

/// Gốc đã xác định: thư mục thật và mốc so sánh (`None` với repo: dùng HEAD).
struct ResolvedRoot {
    kind: RootKind,
    path: PathBuf,
    base: Option<String>,
}

fn name_and_parent(path: &Path) -> (String, String) {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let parent = path.parent().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    (name, parent)
}

fn make_root(kind: RootKind, task: Option<String>, label: String, path: PathBuf) -> FileRoot {
    let (name, parent) = name_and_parent(&path);
    FileRoot {
        kind,
        task,
        label,
        name,
        parent,
        exists: path.is_dir(),
        path: path.to_string_lossy().into_owned(),
        has_base: kind != RootKind::Report,
    }
}

impl Engine {
    /// Các gốc xem được của project: repo, mỗi việc đang mở/chờ merge, thư mục báo cáo.
    pub async fn list_file_roots(&self, project: &str) -> Result<Vec<FileRoot>> {
        let def = self.project(project)?.with_context(|| format!("Không có project '{project}'"))?;
        let templates = self.team_templates()?;
        let mut roots = Vec::new();

        if let Some(repo) = &def.repo {
            let path = std::path::absolute(repo)?;
            let folder = name_and_parent(&path).0;
            roots.push(make_root(RootKind::Repo, None, format!("Repo · {folder}"), path));
        }

        let tasks: Vec<WorkspaceRow> =
            sqlx::query_as("SELECT * FROM workspaces WHERE team = ? AND status IN ('open', 'ready') AND mode <> 'direct' ORDER BY created_at, rowid")
                .bind(project)
                .fetch_all(self.pool())
                .await?;
        for ws in tasks {
            let slug = ws.team_template.clone().unwrap_or_else(|| def.default_team().to_string());
            let team_name = templates.iter().find(|t| t.slug == slug).map_or(slug.as_str(), |t| t.name.as_str());
            let label = format!("Việc · {} ({team_name})", ws.name);
            roots.push(make_root(RootKind::Task, Some(ws.id.clone()), label, std::path::absolute(&ws.path)?));
        }

        if self.has_report_team(&def, &templates) {
            roots.push(make_root(
                RootKind::Report,
                None,
                format!("Báo cáo · work/{project}"),
                std::path::absolute(self.report_dir(project))?,
            ));
        }
        Ok(roots)
    }

    fn has_report_team(&self, def: &studio_core::ProjectDef, templates: &[studio_core::TeamTemplate]) -> bool {
        def.teams.iter().any(|slug| templates.iter().any(|t| &t.slug == slug && t.kind == TeamKind::Report))
    }

    /// Tìm gốc thật từ tham chiếu của giao diện. Mọi kiểm tra quyền truy cập nằm ở đây.
    async fn resolve_file_root(&self, r: &FileRootRef) -> Result<ResolvedRoot> {
        let def = self.project(&r.project)?.with_context(|| format!("Không có project '{}'", r.project))?;
        match r.kind {
            RootKind::Repo => {
                let repo = def.repo.as_ref().with_context(|| format!("Project '{}' không có repo", def.slug))?;
                Ok(ResolvedRoot { kind: r.kind, path: std::path::absolute(repo)?, base: None })
            }
            RootKind::Task => {
                let id = r.task.as_deref().filter(|t| !t.is_empty()).context("Thiếu mã việc")?;
                let ws = self.workspace(id).await?.filter(|w| w.team == def.slug && matches!(w.status.as_str(), "open" | "ready") && w.mode != "direct");
                let ws = ws.context("Việc không còn mở")?;
                Ok(ResolvedRoot { kind: r.kind, path: std::path::absolute(&ws.path)?, base: Some(ws.base_commit) })
            }
            RootKind::Report => {
                if !self.has_report_team(&def, &self.team_templates()?) {
                    bail!("Project '{}' không có team báo cáo", def.slug);
                }
                Ok(ResolvedRoot { kind: r.kind, path: std::path::absolute(self.report_dir(&def.slug))?, base: None })
            }
        }
    }

    pub async fn list_dir(&self, root: &FileRootRef, rel: &str) -> Result<DirListing> {
        let r = self.resolve_file_root(root).await?;
        let rel = rel.to_string();
        tokio::task::spawn_blocking(move || files::list_dir(&r.path, &rel)).await?
    }

    pub async fn tree_status(&self, root: &FileRootRef) -> Result<TreeStatus> {
        let r = self.resolve_file_root(root).await?;
        if r.kind == RootKind::Report {
            return Ok(TreeStatus::default());
        }
        files::tree_status(&r.path, r.base.as_deref(), &self.line_cache).await
    }

    /// Trạng thái của một đường dẫn (rẻ hơn `tree_status`). Gốc báo cáo không có git.
    pub async fn file_status(&self, root: &FileRootRef, rel: &str) -> Result<FileStatus> {
        let r = self.resolve_file_root(root).await?;
        if r.kind == RootKind::Report {
            files::validate_rel(rel)?;
            return Ok(FileStatus::default());
        }
        files::file_status(&r.path, rel, r.base.as_deref(), &self.line_cache).await
    }

    pub async fn stat_file(&self, root: &FileRootRef, rel: &str) -> Result<FileStat> {
        let r = self.resolve_file_root(root).await?;
        let rel = rel.to_string();
        tokio::task::spawn_blocking(move || files::stat_file(&r.path, &rel)).await?
    }

    pub async fn read_file(&self, root: &FileRootRef, rel: &str) -> Result<FileContent> {
        let r = self.resolve_file_root(root).await?;
        let rel = rel.to_string();
        tokio::task::spawn_blocking(move || files::read_file(&r.path, &rel)).await?
    }

    pub async fn file_diff(&self, root: &FileRootRef, rel: &str) -> Result<FileDiff> {
        let r = self.resolve_file_root(root).await?;
        if r.kind == RootKind::Report {
            bail!("Gốc này không có mốc so sánh");
        }
        files::file_diff(&r.path, rel, r.base.as_deref()).await
    }

    pub async fn reveal_file(&self, root: &FileRootRef, rel: &str) -> Result<()> {
        let r = self.resolve_file_root(root).await?;
        let target = files::resolve_inside(&r.path, rel)?;
        files::reveal(&target)
    }
}
