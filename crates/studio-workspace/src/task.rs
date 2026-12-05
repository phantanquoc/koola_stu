//! Git cho vòng đời một việc: commit điểm kiểm sau lượt chạy, dấu vân tay mã, kiểm merge trước,
//! cập nhật việc từ nhánh gốc.
//!
//! Mọi hàm ở đây chỉ gọi `git` CLI trong worktree (hoặc repo chính khi chỉ đọc). Không hàm nào push.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use super::{fallback_identity_args, git, hide_console};

/// Thư mục sinh ra khi build hoặc cài đặt: file MỚI nằm trong đó không bao giờ được commit tự động.
pub const JUNK_SEGMENTS: &[&str] = &["node_modules", "dist", "build", "target", "coverage", ".next", ".turbo", ".cache", "out"];

/// File MỚI lớn hơn mức này không được commit tự động.
pub const MAX_NEW_FILE_BYTES: u64 = 5 * 1024 * 1024;

/// Đường dẫn có một đoạn thuộc `JUNK_SEGMENTS`.
pub fn is_junk_path(path: &str) -> bool {
    path.split(['/', '\\']).any(|seg| JUNK_SEGMENTS.contains(&seg))
}

pub(crate) struct GitOut {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl GitOut {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

/// Chạy git, giữ nguyên đầu ra và mã thoát. `index` đặt `GIT_INDEX_FILE` (index tạm không đụng index thật).
pub(crate) async fn git_raw(dir: &Path, args: &[&str], index: Option<&Path>, stdin: Option<Vec<u8>>) -> Result<GitOut> {
    let mut cmd = Command::new("git");
    hide_console(&mut cmd).arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0");
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().context("không chạy được git")?;
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(&data).await.context("không ghi được vào stdin của git")?;
        drop(pipe);
    }
    let out = child.wait_with_output().await.context("không chờ được git")?;
    Ok(GitOut {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Như `git_raw` nhưng thoát khác 0 là lỗi; đầu ra không bị cắt khoảng trắng (cần cho `-z`).
pub(crate) async fn git_ok(dir: &Path, args: &[&str], index: Option<&Path>, stdin: Option<Vec<u8>>) -> Result<String> {
    let out = git_raw(dir, args, index, stdin).await?;
    if !out.ok() {
        bail!("git {} thất bại: {}", args.join(" "), out.stderr.trim());
    }
    Ok(out.stdout)
}

pub(crate) fn nul_list(s: &str) -> Vec<String> {
    s.split('\0').filter(|p| !p.is_empty()).map(String::from).collect()
}

/// Danh sách đường dẫn cách nhau bằng NUL, dùng làm stdin cho `--pathspec-from-file=- --pathspec-file-nul`.
pub(crate) fn nul_bytes(paths: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in paths {
        out.extend_from_slice(p.as_bytes());
        out.push(0);
    }
    out
}

/// Đang giữa một lần merge chưa kết thúc (có `MERGE_HEAD`), ví dụ sau khi cập nhật từ nhánh gốc bị xung đột.
pub async fn merge_in_progress(worktree: &Path) -> Result<bool> {
    Ok(git_raw(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"], None, None).await?.ok())
}

/// Các đường dẫn đang xung đột (index còn mục chưa gộp).
pub async fn unmerged_files(worktree: &Path) -> Result<Vec<String>> {
    let mut files = nul_list(&git_ok(worktree, &["diff", "--name-only", "--diff-filter=U", "-z"], None, None).await?);
    files.sort();
    files.dedup();
    Ok(files)
}

/// File xung đột còn dấu `<<<<<<<` hoặc `>>>>>>>` ở đầu dòng. Quét cả file còn chưa gộp trong index LẪN mọi file trong
/// `conflict_files` (danh sách lúc cập nhật bị xung đột): agent có thể `git add` file còn dấu, khi đó index không còn
/// báo file đó chưa gộp. Giới hạn: file nhị phân không kiểm được dấu.
pub async fn conflict_marker_files(worktree: &Path, conflict_files: &[String]) -> Result<Vec<String>> {
    let mut candidates = unmerged_files(worktree).await?;
    candidates.extend(conflict_files.iter().cloned());
    candidates.sort();
    candidates.dedup();
    let mut marked = Vec::new();
    for rel in candidates {
        let Ok(bytes) = tokio::fs::read(worktree.join(&rel)).await else {
            continue; // file đã xoá: xung đột kiểu sửa/xoá được giải bằng việc xoá
        };
        if String::from_utf8_lossy(&bytes).lines().any(|l| l.starts_with("<<<<<<<") || l.starts_with(">>>>>>>")) {
            marked.push(rel);
        }
    }
    Ok(marked)
}

fn too_big(worktree: &Path, rel: &str) -> bool {
    std::fs::metadata(worktree.join(rel)).is_ok_and(|m| m.len() > MAX_NEW_FILE_BYTES)
}

/// Đưa mọi thay đổi vào index (`index` = None là index thật), trừ `keep_out` và file MỚI là rác
/// (thư mục build, file quá lớn). File đã được theo dõi không bao giờ bị bỏ qua. Trả về các đường dẫn đã bỏ.
///
/// `exact_out`: file riêng lẻ cũng bị bỏ khỏi index (chế độ sửa trực tiếp: file chưa theo dõi có sẵn của người dùng).
/// Danh sách có thể rất dài nên truyền qua stdin chứ không qua dòng lệnh.
async fn stage_filtered(worktree: &Path, keep_out: &[String], exact_out: &[String], index: Option<&Path>) -> Result<Vec<String>> {
    git_ok(worktree, &["add", "-A"], index, None).await?;
    if !keep_out.is_empty() {
        let mut args = vec!["reset", "-q", "--"];
        args.extend(keep_out.iter().map(String::as_str));
        git_ok(worktree, &args, index, None).await?;
    }
    if !exact_out.is_empty() {
        let args = ["--literal-pathspecs", "reset", "-q", "--pathspec-from-file=-", "--pathspec-file-nul"];
        git_ok(worktree, &args, index, Some(nul_bytes(exact_out))).await?;
    }
    let added = nul_list(&git_ok(worktree, &["diff", "--cached", "--name-only", "--no-renames", "--diff-filter=A", "-z"], index, None).await?);
    let merging = merge_in_progress(worktree).await?;
    let mut skipped = Vec::new();
    for path in added {
        if !is_junk_path(&path) && !too_big(worktree, &path) {
            continue;
        }
        // Đang gộp nhánh gốc: file mới do nhánh gốc mang tới là file đã theo dõi của nhánh kia.
        if merging && git_raw(worktree, &["cat-file", "-e", &format!("MERGE_HEAD:{path}")], None, None).await?.ok() {
            continue;
        }
        skipped.push(path);
    }
    if !skipped.is_empty() {
        git_ok(worktree, &["--literal-pathspecs", "reset", "-q", "--pathspec-from-file=-", "--pathspec-file-nul"], index, Some(nul_bytes(&skipped))).await?;
    }
    Ok(skipped)
}

#[derive(Debug, Clone, Default)]
pub struct CommitOutcome {
    /// Mã commit ngắn; `None` nếu không có gì để commit.
    pub sha: Option<String>,
    /// File mới bị bỏ qua vì là rác (thư mục build, file quá lớn).
    pub skipped: Vec<String>,
}

/// Commit điểm kiểm cho mọi thay đổi trong worktree. Dùng `--no-verify` (không phải commit của người)
/// và danh tính dự phòng.
///
/// - `keep_out`: file chỉ để trên máy như `.env`, không bao giờ vào commit.
/// - File mới là rác bị bỏ qua (xem `stage_filtered`).
/// - Đang giữa lần merge (sau khi cập nhật từ nhánh gốc): commit kết thúc lần merge. Còn dấu xung đột
///   trong file xung đột thì từ chối, không commit gì.
pub async fn commit_checkpoint(worktree: &Path, message: &str, keep_out: &[String]) -> Result<CommitOutcome> {
    commit_checkpoint_concluding(worktree, message, keep_out, &MergeConclusion::default()).await
}

/// Thông tin cho commit điểm kiểm khi nó có thể kết thúc lần cập nhật từ nhánh gốc.
#[derive(Debug, Clone, Default)]
pub struct MergeConclusion<'a> {
    /// File từng xung đột (từ DB): đều được quét dấu xung đột, kể cả khi đã `git add`.
    pub conflict_files: &'a [String],
    /// (tiêu đề, nội dung) thay cho `message` khi commit này kết thúc một lần merge.
    pub message: Option<(&'a str, &'a str)>,
}

/// Như `commit_checkpoint`; đang giữa lần merge thì quét thêm `conclusion.conflict_files` và dùng `conclusion.message`
/// (nếu có) làm tiêu đề và nội dung commit.
pub async fn commit_checkpoint_concluding(
    worktree: &Path,
    message: &str,
    keep_out: &[String],
    conclusion: &MergeConclusion<'_>,
) -> Result<CommitOutcome> {
    let merging = merge_in_progress(worktree).await?;
    if merging {
        let marked = conflict_marker_files(worktree, conclusion.conflict_files).await?;
        if !marked.is_empty() {
            bail!("còn dấu xung đột trong: {}", marked.join(", "));
        }
    }
    let skipped = stage_filtered(worktree, keep_out, &[], None).await?;
    if !merging && git_ok(worktree, &["diff", "--cached", "--name-only"], None, None).await?.trim().is_empty() {
        return Ok(CommitOutcome { sha: None, skipped });
    }
    let [c1, n, c2, e] = fallback_identity_args();
    let mut args: Vec<&str> = vec![&c1, &n, &c2, &e, "commit", "--no-verify", "-m"];
    match conclusion.message.filter(|_| merging) {
        Some((subject, body)) => args.extend([subject, "-m", body]),
        None => args.push(message),
    }
    git_ok(worktree, &args, None, None).await?;
    Ok(CommitOutcome { sha: Some(git(worktree, &["rev-parse", "--short", "HEAD"]).await?), skipped })
}

static TEMP_INDEX_SEQ: AtomicU64 = AtomicU64::new(0);

/// Index tạm bị bỏ lại (app bị tắt giữa chừng, hoặc phần mềm khác giữ file lúc xoá) quá lâu thì dọn.
const STALE_TEMP_INDEX: Duration = Duration::from_secs(600);

fn sweep_stale_temp_indexes(git_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(git_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("studio-fp-") {
            continue;
        }
        let stale = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STALE_TEMP_INDEX);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Xoá file tạm; thử lại vài lần vì trình diệt virus hay chỉ mục tìm kiếm có thể giữ file ngắn hạn trên Windows.
/// Vẫn không xoá được thì để lại: lần tính sau `sweep_stale_temp_indexes` sẽ dọn.
async fn remove_temp_index(path: &Path) {
    for _ in 0..5 {
        match std::fs::remove_file(path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

/// Index tạm (`GIT_INDEX_FILE`) dựng từ index thật: dựng cây hoặc diff thử mà không đụng index thật.
/// Phải gọi `dispose` khi xong (file nằm trong thư mục git; sót lại thì lần sau `create` dọn).
pub(crate) struct TempIndex {
    path: PathBuf,
}

impl TempIndex {
    pub(crate) async fn create(worktree: &Path) -> Result<Self> {
        let git_dir = PathBuf::from(git(worktree, &["rev-parse", "--absolute-git-dir"]).await?);
        sweep_stale_temp_indexes(&git_dir);
        let tmp = git_dir.join(format!("studio-fp-{}-{}.idx", std::process::id(), TEMP_INDEX_SEQ.fetch_add(1, Ordering::Relaxed)));
        // Chép nội dung index thật để giữ thông tin stat (nhanh; ghi mới nên mtime là bây giờ); không đọc được thì dựng từ HEAD.
        let copied = match tokio::fs::read(git_dir.join("index")).await {
            Ok(bytes) => tokio::fs::write(&tmp, bytes).await.is_ok(),
            Err(_) => false,
        };
        let this = Self { path: tmp };
        if !copied
            && let Err(e) = git_ok(worktree, &["read-tree", "HEAD"], Some(&this.path), None).await
        {
            this.dispose().await;
            return Err(e);
        }
        Ok(this)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) async fn dispose(self) {
        remove_temp_index(&self.path).await;
        remove_temp_index(&self.path.with_extension("idx.lock")).await;
    }
}

/// Dấu vân tay của mã trong worktree: mã băm cây (tree) của nội dung hiện có (file đã theo dõi và file
/// mới chưa bị ignore, trừ `keep_out` và rác như `commit_checkpoint` bỏ qua). Tính bằng index tạm
/// (`GIT_INDEX_FILE`) nên index thật không bị đụng; worktree sạch thì bằng `HEAD^{tree}`.
pub async fn fingerprint(worktree: &Path, keep_out: &[String]) -> Result<String> {
    fingerprint_excluding(worktree, keep_out, &[]).await
}

/// Như `fingerprint`, và bỏ thêm các file riêng lẻ `exclude` (chế độ sửa trực tiếp: file chưa theo dõi có sẵn của người dùng).
pub async fn fingerprint_excluding(worktree: &Path, keep_out: &[String], exclude: &[String]) -> Result<String> {
    let tmp = TempIndex::create(worktree).await?;
    let result = async {
        stage_filtered(worktree, keep_out, exclude, Some(tmp.path())).await?;
        Ok(git_ok(worktree, &["write-tree"], Some(tmp.path()), None).await?.trim().to_string())
    }
    .await;
    tmp.dispose().await;
    result
}

/// `HEAD^{tree}`: dấu vân tay của bản đã commit.
pub async fn head_tree(worktree: &Path) -> Result<String> {
    git(worktree, &["rev-parse", "HEAD^{tree}"]).await
}

/// Các file khác nhau giữa `base_commit` và `HEAD` (phần đã commit của việc).
pub async fn committed_changes(worktree: &Path, base_commit: &str) -> Result<Vec<String>> {
    Ok(nul_list(&git_ok(worktree, &["diff", "--name-only", "-z", base_commit, "HEAD"], None, None).await?))
}

/// Commit gốc chung của `HEAD` và `branch`.
pub async fn merge_base(worktree: &Path, branch: &str) -> Result<String> {
    if branch.starts_with('-') {
        bail!("tên nhánh không hợp lệ: {branch:?}");
    }
    git(worktree, &["merge-base", branch, "HEAD"]).await
}

/// `ancestor` đã nằm trong lịch sử của `descendant` (cả hai là tên nhánh hoặc mã commit).
pub async fn is_ancestor(dir: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    if ancestor.starts_with('-') || descendant.starts_with('-') {
        bail!("tên nhánh không hợp lệ");
    }
    let out = git_raw(dir, &["merge-base", "--is-ancestor", ancestor, descendant], None, None).await?;
    match out.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("git merge-base --is-ancestor thất bại: {}", out.stderr.trim()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeState {
    Clean,
    Conflict,
    Unknown,
    NotApplicable,
}

#[derive(Debug, Clone, Serialize)]
pub struct MergeCheck {
    pub state: MergeState,
    pub files: Vec<String>,
    pub error: Option<String>,
}

impl MergeCheck {
    pub fn not_applicable() -> Self {
        Self { state: MergeState::NotApplicable, files: Vec::new(), error: None }
    }

    pub fn unknown(error: impl Into<String>) -> Self {
        Self { state: MergeState::Unknown, files: Vec::new(), error: Some(error.into()) }
    }
}

/// Thử merge `branch` vào `base_branch` mà không đụng repo: `git merge-tree --write-tree`.
pub async fn check_merge(repo: &Path, base_branch: &str, branch: &str) -> MergeCheck {
    if base_branch.starts_with('-') || branch.starts_with('-') {
        return MergeCheck::unknown("tên nhánh không hợp lệ");
    }
    let args = ["merge-tree", "--write-tree", "--name-only", "--no-messages", base_branch, branch];
    match git_raw(repo, &args, None, None).await {
        Err(e) => MergeCheck::unknown(format!("{e:#}")),
        Ok(out) => match out.code {
            Some(0) => MergeCheck { state: MergeState::Clean, files: Vec::new(), error: None },
            // Nhánh không có thì git cũng thoát 1 nhưng không in mã cây: chỉ đầu ra có mã cây mới là xung đột thật.
            Some(1) if out.stdout.lines().next().is_some_and(|l| l.len() >= 40 && l.chars().all(|c| c.is_ascii_hexdigit())) => {
                // Dòng đầu là mã cây kết quả, các dòng sau là file xung đột (một dòng trống rồi tới thông điệp, đã tắt).
                let mut files: Vec<String> =
                    out.stdout.lines().skip(1).take_while(|l| !l.trim().is_empty()).map(|l| l.trim().to_string()).collect();
                files.sort();
                files.dedup();
                MergeCheck { state: MergeState::Conflict, files, error: None }
            }
            _ => MergeCheck::unknown(out.stderr.trim().to_string()),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    /// Nhánh việc đã chứa nhánh gốc.
    UpToDate,
    /// Gộp sạch nhánh gốc vào nhánh việc.
    Merged,
    /// Gộp bị xung đột: dấu xung đột nằm lại trong worktree, merge chưa kết thúc.
    Conflict(Vec<String>),
}

/// Gộp nhánh gốc vào nhánh việc (trong worktree): `git merge --no-edit --no-verify <base>` với danh tính dự phòng.
/// Xung đột thì KHÔNG huỷ: để lại dấu xung đột cho agent gỡ.
pub async fn sync_from_base(worktree: &Path, base_branch: &str) -> Result<SyncOutcome> {
    if base_branch.starts_with('-') {
        bail!("tên nhánh gốc không hợp lệ: {base_branch:?}");
    }
    if merge_in_progress(worktree).await? {
        bail!("đang có lần merge dở trong worktree");
    }
    if is_ancestor(worktree, base_branch, "HEAD").await? {
        return Ok(SyncOutcome::UpToDate);
    }
    let [c1, n, c2, e] = fallback_identity_args();
    let out = git_raw(worktree, &[&c1, &n, &c2, &e, "merge", "--no-edit", "--no-verify", base_branch], None, None).await?;
    if out.ok() {
        return Ok(SyncOutcome::Merged);
    }
    if merge_in_progress(worktree).await? {
        return Ok(SyncOutcome::Conflict(unmerged_files(worktree).await?));
    }
    bail!("git merge {base_branch} thất bại: {}", format!("{}{}", out.stderr, out.stdout).trim())
}

/// Huỷ lần merge dở (`git merge --abort`), trả worktree về trước khi cập nhật.
pub async fn abort_merge(worktree: &Path) -> Result<()> {
    git(worktree, &["merge", "--abort"]).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TeamRepo;

    async fn user_repo(dir: &Path) -> TeamRepo {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-b", "main"]).await.unwrap();
        git(dir, &["config", "user.email", "dev@example.com"]).await.unwrap();
        git(dir, &["config", "user.name", "Dev"]).await.unwrap();
        std::fs::write(dir.join("a.txt"), "một\n").unwrap();
        git(dir, &["add", "-A"]).await.unwrap();
        git(dir, &["commit", "-m", "init"]).await.unwrap();
        TeamRepo::open_existing(dir).await.unwrap()
    }

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("studio-task-{tag}-{}", std::process::id()))
    }

    async fn commit_in(dir: &Path, file: &str, content: &str, msg: &str) {
        std::fs::write(dir.join(file), content).unwrap();
        git(dir, &["add", "-A"]).await.unwrap();
        git(dir, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-m", msg]).await.unwrap();
    }

    #[test]
    fn junk_segments() {
        for junk in ["node_modules/x.js", "a/dist/b.js", "build", "web/.next/cache", "target/debug/x", "out/y", "coverage/lcov"] {
            assert!(is_junk_path(junk), "{junk}");
        }
        for fine in ["src/main.rs", "distance.txt", "builder/x.rs", "outer/y", "a/b.txt"] {
            assert!(!is_junk_path(fine), "{fine}");
        }
    }

    #[tokio::test]
    async fn checkpoint_skips_new_junk_but_keeps_tracked_files() {
        let base = tmp("junk");
        let repo = user_repo(&base.join("repo")).await;
        std::fs::create_dir_all(repo.root.join("dist")).unwrap();
        commit_in(&repo.root, "dist/old.js", "cũ\n", "có dist đã theo dõi").await;

        std::fs::write(repo.root.join("dist/old.js"), "mới\n").unwrap(); // đã theo dõi: phải được commit
        std::fs::create_dir_all(repo.root.join("node_modules/p")).unwrap();
        std::fs::write(repo.root.join("node_modules/p/i.js"), "x").unwrap();
        std::fs::create_dir_all(repo.root.join("pkg/build")).unwrap();
        std::fs::write(repo.root.join("pkg/build/o.bin"), "x").unwrap();
        std::fs::write(repo.root.join("lon.bin"), vec![0u8; (MAX_NEW_FILE_BYTES + 1) as usize]).unwrap();
        std::fs::write(repo.root.join("vua.bin"), vec![0u8; 1024]).unwrap();
        std::fs::write(repo.root.join("ok.txt"), "tốt\n").unwrap();

        let out = commit_checkpoint(&repo.root, "điểm kiểm", &[]).await.unwrap();
        assert!(out.sha.is_some());
        let mut skipped = out.skipped.clone();
        skipped.sort();
        assert_eq!(skipped, vec!["lon.bin", "node_modules/p/i.js", "pkg/build/o.bin"]);
        let files = git(&repo.root, &["ls-tree", "-r", "--name-only", "HEAD"]).await.unwrap();
        assert_eq!(files.lines().collect::<Vec<_>>(), vec!["a.txt", "dist/old.js", "ok.txt", "vua.bin"]);
        assert_eq!(git(&repo.root, &["show", "HEAD:dist/old.js"]).await.unwrap(), "mới");
        assert!(repo.root.join("node_modules/p/i.js").exists(), "rác ở lại trên đĩa");
        // Không có gì mới ngoài rác: không tạo commit trống.
        let again = commit_checkpoint(&repo.root, "lại", &[]).await.unwrap();
        assert!(again.sha.is_none());
        assert_eq!(again.skipped.len(), 3);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn checkpoint_ignores_hooks_and_uses_fallback_identity() {
        let base = tmp("hook");
        let repo = user_repo(&base.join("repo")).await;
        for hook in ["pre-commit", "commit-msg"] {
            std::fs::write(repo.root.join(".git/hooks").join(hook), "#!/bin/sh\necho hook chặn >&2\nexit 1\n").unwrap();
        }
        std::fs::write(repo.root.join("b.txt"), "hai\n").unwrap();
        let out = commit_checkpoint(&repo.root, "điểm kiểm", &[]).await.unwrap();
        assert!(out.sha.is_some(), "--no-verify bỏ qua hook của người dùng");
        assert_eq!(git(&repo.root, &["log", "-1", "--format=%an <%ae>"]).await.unwrap(), format!("{} <{}>", crate::FALLBACK_GIT_NAME, crate::FALLBACK_GIT_EMAIL));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn fingerprint_is_content_based_and_leaves_index_alone() {
        let base = tmp("fp");
        let repo = user_repo(&base.join("repo")).await;
        let wt = &repo.root;
        let keep = vec![".env".to_string()];
        let clean = fingerprint(wt, &keep).await.unwrap();
        assert_eq!(clean, head_tree(wt).await.unwrap(), "worktree sạch: bằng cây của HEAD");

        std::fs::write(wt.join("b.txt"), "hai\n").unwrap();
        let dirty = fingerprint(wt, &keep).await.unwrap();
        assert_ne!(dirty, clean);
        // Rác và file chỉ để trên máy không đổi dấu vân tay.
        std::fs::write(wt.join(".env"), "SECRET=1\n").unwrap();
        std::fs::create_dir_all(wt.join("node_modules")).unwrap();
        std::fs::write(wt.join("node_modules/x.js"), "x").unwrap();
        assert_eq!(fingerprint(wt, &keep).await.unwrap(), dirty);
        // Index thật không bị đụng, không để lại file tạm.
        assert_eq!(git(wt, &["diff", "--cached", "--name-only"]).await.unwrap(), "");
        let leftovers: Vec<_> = std::fs::read_dir(wt.join(".git")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("studio-fp")).collect();
        assert!(leftovers.is_empty());

        // Commit không đổi dấu vân tay: nó mô tả nội dung, không phải lịch sử.
        commit_checkpoint(wt, "b", &keep).await.unwrap();
        assert_eq!(fingerprint(wt, &keep).await.unwrap(), dirty);
        assert_eq!(head_tree(wt).await.unwrap(), dirty);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn sync_clean_then_conflict_then_abort() {
        let base = tmp("sync");
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("viec", "main", &base.join("wt")).await.unwrap();
        let wt = &task.path;
        commit_in(wt, "b.txt", "của việc\n", "việc thêm b").await;

        assert_eq!(sync_from_base(wt, "main").await.unwrap(), SyncOutcome::UpToDate);

        // Nhánh gốc đi tiếp ở file khác: gộp sạch.
        commit_in(&repo.root, "c.txt", "của gốc\n", "gốc thêm c").await;
        assert_eq!(sync_from_base(wt, "main").await.unwrap(), SyncOutcome::Merged);
        assert!(wt.join("c.txt").exists());
        assert_eq!(merge_base(wt, "main").await.unwrap(), git(&repo.root, &["rev-parse", "main"]).await.unwrap());
        assert!(!merge_in_progress(wt).await.unwrap());
        assert_eq!(committed_changes(wt, &merge_base(wt, "main").await.unwrap()).await.unwrap(), vec!["b.txt"]);

        // Cả hai sửa a.txt: xung đột, dấu xung đột nằm lại.
        commit_in(wt, "a.txt", "của việc\n", "việc sửa a").await;
        commit_in(&repo.root, "a.txt", "của gốc\n", "gốc sửa a").await;
        let check = check_merge(&repo.root, "main", &task.branch).await;
        assert_eq!((check.state, check.files.clone()), (MergeState::Conflict, vec!["a.txt".to_string()]));
        match sync_from_base(wt, "main").await.unwrap() {
            SyncOutcome::Conflict(files) => assert_eq!(files, vec!["a.txt"]),
            other => panic!("mong xung đột, được {other:?}"),
        }
        assert!(merge_in_progress(wt).await.unwrap());
        assert!(std::fs::read_to_string(wt.join("a.txt")).unwrap().contains("<<<<<<<"));
        assert!(sync_from_base(wt, "main").await.is_err(), "không cập nhật chồng lên merge dở");

        abort_merge(wt).await.unwrap();
        assert!(!merge_in_progress(wt).await.unwrap());
        assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap().replace("\r\n", "\n"), "của việc\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn merge_commit_refuses_markers_then_concludes_when_resolved() {
        let base = tmp("conclude");
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("viec", "main", &base.join("wt")).await.unwrap();
        let wt = &task.path;
        commit_in(wt, "a.txt", "của việc\n", "việc sửa a").await;
        commit_in(&repo.root, "a.txt", "của gốc\n", "gốc sửa a").await;
        assert!(matches!(sync_from_base(wt, "main").await.unwrap(), SyncOutcome::Conflict(_)));
        let before = git(wt, &["rev-parse", "HEAD"]).await.unwrap();

        let err = commit_checkpoint(wt, "chưa gỡ", &[]).await.unwrap_err().to_string();
        assert!(err.contains("còn dấu xung đột trong: a.txt"), "{err}");
        assert_eq!(git(wt, &["rev-parse", "HEAD"]).await.unwrap(), before, "không commit gì");
        assert!(merge_in_progress(wt).await.unwrap());

        std::fs::write(wt.join("a.txt"), "của việc và của gốc\n").unwrap();
        let out = commit_checkpoint(wt, "đã gỡ", &[]).await.unwrap();
        assert!(out.sha.is_some());
        assert!(!merge_in_progress(wt).await.unwrap());
        let parents = git(wt, &["rev-list", "--parents", "-n", "1", "HEAD"]).await.unwrap();
        assert_eq!(parents.split_whitespace().count(), 3, "commit merge có hai cha: {parents}");
        assert_eq!(merge_base(wt, "main").await.unwrap(), git(&repo.root, &["rev-parse", "main"]).await.unwrap());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn check_merge_cases_and_is_ancestor() {
        let base = tmp("check");
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("viec", "main", &base.join("wt")).await.unwrap();
        commit_in(&task.path, "b.txt", "hai\n", "thêm b").await;
        let clean = check_merge(&repo.root, "main", &task.branch).await;
        assert_eq!((clean.state, clean.files.is_empty(), clean.error.is_none()), (MergeState::Clean, true, true));
        assert!(!is_ancestor(&repo.root, &task.branch, "main").await.unwrap());
        assert!(is_ancestor(&repo.root, "main", &task.branch).await.unwrap());

        let unknown = check_merge(&repo.root, "main", "khong-co-nhanh").await;
        assert_eq!(unknown.state, MergeState::Unknown);
        assert!(unknown.error.is_some());
        assert_eq!(check_merge(&repo.root, "-x", "main").await.state, MergeState::Unknown);

        repo.merge_task(&task.branch, "main", "merge").await.unwrap();
        assert!(is_ancestor(&repo.root, &task.branch, "main").await.unwrap());
        assert_eq!(MergeCheck::not_applicable().state, MergeState::NotApplicable);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn remove_task_can_be_retried() {
        let base = tmp("retry");
        let repo = user_repo(&base.join("repo")).await;
        let task = repo.create_task("viec", "main", &base.join("wt")).await.unwrap();
        // Nhánh còn được một worktree khác giữ: xoá nhánh lỗi sau khi worktree đã đi.
        let other = base.join("khac");
        git(&repo.root, &["worktree", "add", "-f", &other.to_string_lossy(), &task.branch]).await.unwrap();
        assert!(repo.remove_task(&task.path, &task.branch, true).await.is_err());
        assert!(!task.path.exists());
        git(&repo.root, &["worktree", "remove", "--force", &other.to_string_lossy()]).await.unwrap();
        repo.remove_task(&task.path, &task.branch, true).await.unwrap();
        assert!(!repo.has_branch(&task.branch).await);
        repo.remove_task(&task.path, &task.branch, true).await.unwrap(); // gọi lại khi đã sạch vẫn ổn
        let _ = std::fs::remove_dir_all(&base);
    }
}
