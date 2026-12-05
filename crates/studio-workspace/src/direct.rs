//! Git cho chế độ sửa trực tiếp: agent sửa thẳng trong repo của người dùng, không nhánh riêng, không commit tự động.
//!
//! Tập thay đổi của một việc là phần repo khác `base_commit` (HEAD lúc duyệt kế hoạch), TRỪ những gì thuộc về người dùng:
//! các file chưa theo dõi đã có sẵn lúc duyệt (`DirectScope::snapshot`), file chỉ để trên máy (`keep_out`), và rác mới
//! (thư mục build, file quá lớn) theo cùng luật với chế độ worktree. Mọi hàm ở đây đều chỉ đụng đúng tập đó:
//! chỉ stage đúng danh sách file của việc, không `git checkout .`, không `git clean`.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, bail};
use serde::Serialize;

use super::{fallback_identity_args, git, task};
use task::{MAX_NEW_FILE_BYTES, TempIndex, git_ok, git_raw, is_junk_path, nul_bytes, nul_list};

/// Phạm vi của việc sửa trực tiếp: những gì KHÔNG thuộc về việc dù nằm trong repo.
#[derive(Debug, Clone, Default)]
pub struct DirectScope {
    /// File hoặc thư mục chỉ để trên máy (`copy_files` của project), không bao giờ vào commit.
    pub keep_out: Vec<String>,
    /// File chưa theo dõi, không bị ignore, đã có sẵn lúc duyệt kế hoạch: của người dùng.
    pub snapshot: Vec<String>,
}

fn under(path: &str, entry: &str) -> bool {
    let entry = entry.trim_end_matches('/');
    path == entry || path.strip_prefix(entry).is_some_and(|rest| rest.starts_with('/'))
}

/// Tập mục snapshot đã bỏ dấu '/' cuối, tra cứu O(độ sâu đường dẫn) thay vì quét cả snapshot cho mỗi đường dẫn.
/// Mục "a" khớp đúng "a" và mọi thứ dưới "a/", không khớp "ab.txt"; mục thư mục "vendor/lib/" khớp "vendor/lib" và mọi thứ dưới nó.
#[derive(Debug, Clone, Default)]
pub struct SnapshotSet(HashSet<String>);

impl SnapshotSet {
    pub fn new(entries: &[String]) -> Self {
        Self(entries.iter().map(|e| e.trim_end_matches('/').to_string()).collect())
    }

    /// `path` hoặc một thư mục cha của nó nằm trong snapshot.
    pub fn contains(&self, path: &str) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let mut cur = path.trim_end_matches('/');
        loop {
            if self.0.contains(cur) {
                return true;
            }
            match cur.rfind('/') {
                Some(i) => cur = &cur[..i],
                None => return false,
            }
        }
    }
}

impl DirectScope {
    fn kept_out(&self, path: &str) -> bool {
        self.keep_out.iter().any(|k| under(path, k))
    }

    /// Tập tra cứu snapshot dựng một lần cho mỗi lần tính (xem `SnapshotSet`): file của người dùng có sẵn lúc duyệt không
    /// bao giờ thuộc tập thay đổi dù sau đó đã `git add` hay sửa tiếp.
    pub fn snapshot_set(&self) -> SnapshotSet {
        SnapshotSet::new(&self.snapshot)
    }

    /// Phần `keep_out` dạng pathspec loại trừ cho `git diff`. Snapshot có thể rất dài (hàng nghìn file) nên KHÔNG đưa vào
    /// dòng lệnh: `direct_diff` gỡ chúng khỏi index tạm qua stdin.
    fn exclude_pathspecs(&self) -> Vec<String> {
        self.keep_out.iter().map(|k| format!(":(exclude,literal){}", k.trim_end_matches('/'))).collect()
    }
}

/// Thay đổi của việc, đường dẫn tương đối từ gốc repo, dấu `/`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DirectChanges {
    /// File đã theo dõi có nội dung khác `base_commit`.
    pub modified: Vec<String>,
    /// File mới do việc tạo ra (chưa theo dõi và không có trong snapshot, hoặc đã được `git add` mà `base_commit` chưa có).
    pub created: Vec<String>,
    /// File đã theo dõi bị xoá.
    pub deleted: Vec<String>,
}

impl DirectChanges {
    pub fn is_empty(&self) -> bool {
        self.modified.is_empty() && self.created.is_empty() && self.deleted.is_empty()
    }

    /// Mọi đường dẫn thuộc việc.
    pub fn all(&self) -> Vec<String> {
        let mut v: Vec<String> = self.modified.iter().chain(&self.created).chain(&self.deleted).cloned().collect();
        v.sort();
        v.dedup();
        v
    }
}

/// Nhánh đang checkout; `None` khi HEAD tách rời.
pub async fn current_branch(repo: &Path) -> Result<Option<String>> {
    Ok(git_raw(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"], None, None)
        .await?
        .ok_stdout()
        .filter(|b| !b.is_empty()))
}

/// Mã commit đầy đủ của HEAD.
pub async fn head_commit(repo: &Path) -> Result<String> {
    git(repo, &["rev-parse", "--verify", "HEAD^{commit}"]).await
}

/// Các dòng `git status --porcelain` của file ĐÃ THEO DÕI có thay đổi chưa commit (file mới chưa theo dõi không tính).
pub async fn tracked_changes(repo: &Path) -> Result<Vec<String>> {
    let out = git_ok(repo, &["status", "--porcelain", "--untracked-files=no"], None, None).await?;
    Ok(out.lines().map(str::trim_end).filter(|l| !l.is_empty()).map(String::from).collect())
}

/// File chưa theo dõi và không bị ignore, đã sắp xếp.
pub async fn untracked_files(repo: &Path) -> Result<Vec<String>> {
    let mut files = nul_list(&git_ok(repo, &["ls-files", "--others", "--exclude-standard", "-z"], None, None).await?);
    files.sort();
    files.dedup();
    Ok(files)
}

fn too_big(repo: &Path, rel: &str) -> bool {
    std::fs::metadata(repo.join(rel)).is_ok_and(|m| m.len() > MAX_NEW_FILE_BYTES)
}

/// File mới do việc tạo ra mà còn chưa theo dõi: chưa theo dõi, không ignore, ngoài snapshot, không rác, không `keep_out`.
async fn created_untracked(repo: &Path, scope: &DirectScope, snapshot: &SnapshotSet) -> Result<Vec<String>> {
    Ok(untracked_files(repo)
        .await?
        .into_iter()
        .filter(|p| !is_junk_path(p) && !snapshot.contains(p) && !scope.kept_out(p) && !too_big(repo, p))
        .collect())
}

/// Thay đổi của việc so với `base_commit`.
pub async fn direct_changes(repo: &Path, base_commit: &str, scope: &DirectScope) -> Result<DirectChanges> {
    if base_commit.starts_with('-') {
        bail!("mã commit gốc không hợp lệ: {base_commit:?}");
    }
    let raw = git_ok(repo, &["diff", "--name-status", "--no-renames", "-z", base_commit], None, None).await?;
    let mut changes = DirectChanges::default();
    let snapshot = scope.snapshot_set();
    let mut parts = raw.split('\0').filter(|p| !p.is_empty());
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        if scope.kept_out(path) || snapshot.contains(path) {
            continue;
        }
        match status.chars().next() {
            Some('D') => changes.deleted.push(path.to_string()),
            Some('A') => changes.created.push(path.to_string()),
            _ => changes.modified.push(path.to_string()),
        }
    }
    changes.created.extend(created_untracked(repo, scope, &snapshot).await?);
    for list in [&mut changes.modified, &mut changes.created, &mut changes.deleted] {
        list.sort();
        list.dedup();
    }
    Ok(changes)
}

/// Dấu vân tay của mã trong repo: như `fingerprint` của worktree nhưng bỏ file chưa theo dõi của người dùng (snapshot).
pub async fn direct_fingerprint(repo: &Path, scope: &DirectScope) -> Result<String> {
    task::fingerprint_excluding(repo, &scope.keep_out, &scope.snapshot).await
}

/// Diff của việc so với `base_commit`: file đã theo dõi (cả thay đổi chưa commit) và file mới như file thêm.
/// Trả về (thống kê, bản vá).
pub async fn direct_diff(repo: &Path, base_commit: &str, scope: &DirectScope) -> Result<(String, String)> {
    if base_commit.starts_with('-') {
        bail!("mã commit gốc không hợp lệ: {base_commit:?}");
    }
    // Repo lồng nhau (mục kết thúc bằng '/') không có nội dung để diff: bỏ qua.
    let created: Vec<String> = created_untracked(repo, scope, &scope.snapshot_set()).await?.into_iter().filter(|p| !p.ends_with('/')).collect();
    let tmp = TempIndex::create(repo).await?;
    let result = async {
        if !scope.snapshot.is_empty() {
            // File của người dùng có sẵn lúc duyệt (kể cả khi họ đã `git add` hay commit sau đó) không bao giờ có trong
            // `base_commit`: gỡ khỏi index tạm (qua stdin, không qua dòng lệnh) để diff không coi là file thêm. Index thật không đổi.
            let snap: Vec<String> = scope.snapshot.iter().map(|s| s.trim_end_matches('/').to_string()).collect();
            git_ok(
                repo,
                &["--literal-pathspecs", "rm", "-q", "-r", "-f", "--cached", "--ignore-unmatch", "--pathspec-from-file=-", "--pathspec-file-nul"],
                Some(tmp.path()),
                Some(nul_bytes(&snap)),
            )
            .await?;
        }
        if !created.is_empty() {
            // Đánh dấu "sẽ thêm" trong index tạm để git diff in chúng như file mới; index thật không đổi.
            git_ok(repo, &["--literal-pathspecs", "add", "-N", "--pathspec-from-file=-", "--pathspec-file-nul"], Some(tmp.path()), Some(nul_bytes(&created))).await?;
        }
        let exclude = scope.exclude_pathspecs();
        let build = |stat: bool| -> Vec<String> {
            let mut args: Vec<String> = ["diff", "--no-color", "--no-ext-diff", "--no-textconv"].map(String::from).into();
            if stat {
                args.push("--stat".into());
            }
            args.push(base_commit.to_string());
            if !exclude.is_empty() {
                args.push("--".into());
                args.push(".".into());
                args.extend(exclude.iter().cloned());
            }
            args
        };
        let mut outs = Vec::new();
        for stat in [true, false] {
            let args = build(stat);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            outs.push(git_ok(repo, &refs, Some(tmp.path()), None).await?.trim().to_string());
        }
        let patch = outs.pop().unwrap_or_default();
        let stat = outs.pop().unwrap_or_default();
        Ok((stat, patch))
    }
    .await;
    tmp.dispose().await;
    result
}

/// Commit đúng tập thay đổi `changes` (chỉ stage đúng danh sách file của việc; file chưa theo dõi có sẵn của người dùng,
/// `keep_out` và rác không có trong tập) lên nhánh hiện tại. KHÔNG `--no-verify`: đây là commit thật của người dùng nên hook của repo chạy.
/// Hook hay git từ chối thì trả lỗi kèm đầu ra và bỏ phần đã đưa vào index; file trong thư mục làm việc giữ nguyên.
/// Danh tính: cấu hình git của người dùng, thiếu thì danh tính dự phòng. Trả về mã commit ngắn.
pub async fn commit_changes(repo: &Path, changes: &DirectChanges, title: &str, body: Option<&str>) -> Result<String> {
    let paths = changes.all();
    if paths.is_empty() {
        bail!("không có thay đổi nào để commit");
    }
    let literal = ["--literal-pathspecs"];
    let stdin = || Some(nul_bytes(&paths));
    git_ok(repo, &[literal[0], "add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"], None, stdin()).await?;

    let has_identity = git_raw(repo, &["config", "user.email"], None, None).await?.ok_stdout().is_some_and(|s| !s.is_empty());
    let identity = fallback_identity_args();
    let mut args: Vec<&str> = Vec::new();
    if !has_identity {
        args.extend(identity.iter().map(String::as_str));
    }
    args.push(literal[0]);
    args.extend(["commit", "--only", "-m", title]);
    if let Some(body) = body.filter(|b| !b.trim().is_empty()) {
        args.extend(["-m", body.trim()]);
    }
    args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    let out = git_raw(repo, &args, None, stdin()).await?;
    if !out.ok() {
        // Trả index về như cũ cho các file này: thất bại không để lại gì đã staged.
        let _ = git_raw(repo, &[literal[0], "reset", "-q", "--pathspec-from-file=-", "--pathspec-file-nul"], None, stdin()).await;
        let detail = format!("{}{}", out.stdout, out.stderr);
        bail!("git commit thất bại (hook của repo hoặc git từ chối):\n{}", detail.trim());
    }
    git(repo, &["rev-parse", "--short", "HEAD"]).await
}

/// Kết quả bỏ thay đổi.
#[derive(Debug, Clone, Default)]
pub struct RevertOutcome {
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
}

/// Xoá thư mục rỗng từ `rel` đi lên tới gốc repo (không bao giờ xoá gốc hay `.git`); gặp thư mục còn gì thì dừng.
fn prune_empty_dirs(repo: &Path, rel: &str) {
    let mut cur = Path::new(rel).parent();
    while let Some(dir) = cur {
        if dir.as_os_str().is_empty() || dir.components().any(|c| c.as_os_str() == ".git") {
            break;
        }
        if std::fs::remove_dir(repo.join(dir)).is_err() {
            break; // còn file (của người dùng, file ignore...) hoặc không xoá được
        }
        cur = dir.parent();
    }
}

/// Bỏ thay đổi của việc, chỉ đụng đúng tập `changes`:
/// - file đã theo dõi (sửa, xoá) được khôi phục về commit hiện tại của repo, trong thực tế chính là `base_commit`. Nếu
///   người dùng đã tự commit thêm thì khôi phục về HEAD, không bao giờ lùi lại phần người dùng đã commit;
/// - file mới (chưa theo dõi) bị xoá, rồi các thư mục rỗng sinh ra từ chúng. Snapshot, file ignore và `keep_out` không bao giờ bị xoá.
///
/// Có phần nào không làm được thì trả lỗi kể rõ phần nào đã làm, phần nào chưa; việc vẫn mở để thử lại.
pub async fn revert_changes(repo: &Path, scope: &DirectScope, changes: &DirectChanges) -> Result<RevertOutcome> {
    let mut outcome = RevertOutcome::default();
    let mut failures: Vec<String> = Vec::new();

    // Khôi phục file đã theo dõi: chỉ những file thật sự khác HEAD (đã commit rồi thì giữ).
    let dirty: HashSet<String> =
        nul_list(&git_ok(repo, &["diff", "--name-only", "--no-renames", "--diff-filter=MDTU", "-z", "HEAD"], None, None).await?).into_iter().collect();
    let head = head_commit(repo).await?;
    let snapshot = scope.snapshot_set();
    let to_restore: Vec<String> =
        changes.modified.iter().chain(&changes.deleted).filter(|p| dirty.contains(*p) && !snapshot.contains(p)).cloned().collect();
    if !to_restore.is_empty() {
        let source = format!("--source={head}");
        let args = ["--literal-pathspecs", "restore", source.as_str(), "--worktree", "--staged", "--pathspec-from-file=-", "--pathspec-file-nul"];
        match git_raw(repo, &args, None, Some(nul_bytes(&to_restore))).await {
            Ok(out) if out.ok() => outcome.restored = to_restore,
            Ok(out) => failures.push(format!("không khôi phục được {} file đã theo dõi: {}", to_restore.len(), out.stderr.trim())),
            Err(e) => failures.push(format!("không khôi phục được {} file đã theo dõi: {e:#}", to_restore.len())),
        }
    }

    // Xoá file mới. Danh sách "chưa theo dõi" lấy lại lúc này để không xoá nhầm file người dùng đã commit hay thêm vào snapshot.
    let untracked: HashSet<String> = created_untracked(repo, scope, &snapshot).await?.into_iter().collect();
    for rel in changes.created.iter().filter(|p| !snapshot.contains(p)) {
        let target = repo.join(rel);
        if !untracked.contains(rel) {
            // Đã `git add` mà chưa commit (không có trong HEAD): bỏ khỏi index rồi xoá. Đã có trong HEAD: của người dùng, giữ nguyên.
            let in_head = git_raw(repo, &["cat-file", "-e", &format!("HEAD:{rel}")], None, None).await.is_ok_and(|o| o.ok());
            if in_head || !target.exists() {
                continue;
            }
            let rm = git_raw(repo, &["--literal-pathspecs", "rm", "-q", "--cached", "-f", "--", rel], None, None).await;
            if !rm.as_ref().is_ok_and(|o| o.ok()) {
                failures.push(format!("{rel}: không bỏ được khỏi index"));
                continue;
            }
        }
        match std::fs::symlink_metadata(&target) {
            Ok(m) if m.is_dir() => failures.push(format!("{rel}: là thư mục (repo lồng nhau?), không tự xoá")),
            Ok(_) => match std::fs::remove_file(&target) {
                Ok(()) => {
                    outcome.deleted.push(rel.clone());
                    prune_empty_dirs(repo, rel);
                }
                Err(e) => failures.push(format!("{rel}: không xoá được ({e})")),
            },
            Err(_) => {} // đã không còn
        }
    }

    if !failures.is_empty() {
        let done = if outcome.restored.is_empty() && outcome.deleted.is_empty() {
            "chưa làm được gì".to_string()
        } else {
            format!("đã khôi phục {} file và xoá {} file", outcome.restored.len(), outcome.deleted.len())
        };
        bail!("chưa bỏ hết thay đổi ({done}); còn lại:\n- {}", failures.join("\n- "));
    }
    Ok(outcome)
}

trait OkStdout {
    /// Đầu ra đã cắt khoảng trắng khi git thoát 0.
    fn ok_stdout(self) -> Option<String>;
}

impl OkStdout for task::GitOut {
    fn ok_stdout(self) -> Option<String> {
        self.ok().then(|| self.stdout.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::{TeamRepo, head_tree};

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("studio-direct-{tag}-{}", std::process::id()))
    }

    /// Repo của người dùng: a.txt, sub/s.txt đã commit; `deps/` bị ignore; `.env` chưa theo dõi (file có sẵn của người dùng).
    async fn user_repo(dir: &Path) -> TeamRepo {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        git(dir, &["init", "-b", "main"]).await.unwrap();
        git(dir, &["config", "user.email", "dev@example.com"]).await.unwrap();
        git(dir, &["config", "user.name", "Dev"]).await.unwrap();
        std::fs::write(dir.join("a.txt"), "một\n").unwrap();
        std::fs::write(dir.join("sub/s.txt"), "sub\n").unwrap();
        std::fs::write(dir.join(".gitignore"), "deps/\n").unwrap();
        git(dir, &["add", "-A"]).await.unwrap();
        git(dir, &["commit", "-m", "init"]).await.unwrap();
        TeamRepo::open_existing(dir).await.unwrap()
    }

    async fn scope_of(repo: &Path, keep: &[&str]) -> DirectScope {
        DirectScope { keep_out: keep.iter().map(|s| s.to_string()).collect(), snapshot: untracked_files(repo).await.unwrap() }
    }

    #[tokio::test]
    async fn changes_exclude_the_users_own_untracked_files_and_junk() {
        let base = tmp("changes");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        std::fs::write(r.join("ghi-chu.txt"), "của người dùng\n").unwrap(); // có sẵn lúc duyệt
        std::fs::write(r.join(".env"), "SECRET=1\n").unwrap();
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[".env"]).await;
        assert_eq!(scope.snapshot, vec![".env", "ghi-chu.txt"]);
        assert!(direct_changes(r, &base_commit, &scope).await.unwrap().is_empty());

        // Agent: sửa a.txt, xoá sub/s.txt, tạo file mới (cả trong thư mục mới), làm rơi rác; người dùng sửa thêm file của mình.
        std::fs::write(r.join("a.txt"), "hai\n").unwrap();
        std::fs::remove_file(r.join("sub/s.txt")).unwrap();
        std::fs::create_dir_all(r.join("moi/sau")).unwrap();
        std::fs::write(r.join("moi/sau/b.txt"), "b\n").unwrap();
        std::fs::write(r.join("c.txt"), "c\n").unwrap();
        std::fs::create_dir_all(r.join("node_modules/p")).unwrap();
        std::fs::write(r.join("node_modules/p/i.js"), "x").unwrap();
        std::fs::create_dir_all(r.join("deps")).unwrap();
        std::fs::write(r.join("deps/x"), "x").unwrap();
        std::fs::write(r.join("ghi-chu.txt"), "người dùng sửa tiếp\n").unwrap();
        std::fs::write(r.join(".env"), "SECRET=2\n").unwrap();

        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        assert_eq!(ch.modified, vec!["a.txt"]);
        assert_eq!(ch.deleted, vec!["sub/s.txt"]);
        assert_eq!(ch.created, vec!["c.txt", "moi/sau/b.txt"]);

        let (stat, patch) = direct_diff(r, &base_commit, &scope).await.unwrap();
        for want in ["a.txt", "sub/s.txt", "c.txt", "moi/sau/b.txt"] {
            assert!(stat.contains(want), "{want} trong {stat}");
        }
        assert!(patch.contains("+hai") && patch.contains("-sub") && patch.contains("new file mode") && patch.contains("+b"), "{patch}");
        assert!(!patch.contains("ghi-chu") && !patch.contains("SECRET") && !patch.contains("node_modules") && !patch.contains("deps"), "{patch}");
        // Index thật không bị đụng, không để file tạm.
        assert_eq!(git(r, &["diff", "--cached", "--name-only"]).await.unwrap(), "");
        let leftovers: Vec<_> = std::fs::read_dir(r.join(".git")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("studio-fp")).collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn fingerprint_ignores_snapshot_files_and_tracks_real_changes() {
        let base = tmp("fp");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        std::fs::write(r.join("ghi-chu.txt"), "của người dùng\n").unwrap();
        let scope = scope_of(r, &[]).await;
        let clean = direct_fingerprint(r, &scope).await.unwrap();
        assert_eq!(clean, head_tree(r).await.unwrap(), "chưa đổi gì: bằng cây của HEAD dù có file chưa theo dõi của người dùng");

        std::fs::write(r.join("ghi-chu.txt"), "đổi\n").unwrap();
        std::fs::create_dir_all(r.join("node_modules")).unwrap();
        std::fs::write(r.join("node_modules/x.js"), "x").unwrap();
        assert_eq!(direct_fingerprint(r, &scope).await.unwrap(), clean);

        std::fs::write(r.join("b.txt"), "hai\n").unwrap();
        let with_b = direct_fingerprint(r, &scope).await.unwrap();
        assert_ne!(with_b, clean);
        std::fs::write(r.join("a.txt"), "đổi a\n").unwrap();
        assert_ne!(direct_fingerprint(r, &scope).await.unwrap(), with_b);
        assert_eq!(git(r, &["diff", "--cached", "--name-only"]).await.unwrap(), "");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn commit_stages_exactly_the_change_set_and_runs_hooks() {
        let base = tmp("commit");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        std::fs::write(r.join("ghi-chu.txt"), "của người dùng\n").unwrap();
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;
        std::fs::write(r.join("a.txt"), "hai\n").unwrap();
        std::fs::remove_file(r.join("sub/s.txt")).unwrap();
        std::fs::write(r.join("b.txt"), "b\n").unwrap();
        std::fs::create_dir_all(r.join("dist")).unwrap();
        std::fs::write(r.join("dist/o.js"), "x").unwrap();
        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();

        // Hook từ chối: lỗi mang đầu ra của hook, không để gì staged, file vẫn nguyên.
        std::fs::write(r.join(".git/hooks/pre-commit"), "#!/bin/sh\necho hook chặn >&2\nexit 1\n").unwrap();
        let err = commit_changes(r, &ch, "Sửa (KOOLA_Studio)", Some("tóm tắt")).await.unwrap_err().to_string();
        assert!(err.contains("hook chặn"), "{err}");
        assert_eq!(git(r, &["diff", "--cached", "--name-only"]).await.unwrap(), "");
        assert_eq!(head_commit(r).await.unwrap(), base_commit);
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap().replace("\r\n", "\n"), "hai\n");
        assert!(!r.join("sub/s.txt").exists() && r.join("b.txt").exists());

        // Hook qua (và chạy thật): commit đúng tập, đúng danh tính của người dùng.
        std::fs::write(r.join(".git/hooks/pre-commit"), "#!/bin/sh\necho x > hook-da-chay.marker\nexit 0\n").unwrap();
        let sha = commit_changes(r, &ch, "Sửa (KOOLA_Studio)", Some("tóm tắt")).await.unwrap();
        assert!(!sha.is_empty());
        assert!(r.join("hook-da-chay.marker").exists(), "hook phải được chạy (không --no-verify)");
        let files = git(r, &["show", "--name-status", "--format=", "HEAD"]).await.unwrap();
        let files: Vec<&str> = files.lines().map(|l| l.trim()).collect();
        assert_eq!(files, vec!["M\ta.txt", "A\tb.txt", "D\tsub/s.txt"], "{files:?}");
        assert_eq!(git(r, &["log", "-1", "--format=%an <%ae>"]).await.unwrap(), "Dev <dev@example.com>");
        assert_eq!(git(r, &["log", "-1", "--format=%B"]).await.unwrap(), "Sửa (KOOLA_Studio)\n\ntóm tắt");
        // Còn lại: file của người dùng, rác và marker của hook vẫn chưa theo dõi.
        let left = untracked_files(r).await.unwrap();
        assert_eq!(left, vec!["dist/o.js", "ghi-chu.txt", "hook-da-chay.marker"]);
        assert!(commit_changes(r, &DirectChanges::default(), "x", None).await.is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn commit_without_user_identity_uses_the_fallback() {
        let base = tmp("identity");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        git(r, &["config", "--unset", "user.email"]).await.unwrap();
        git(r, &["config", "--unset", "user.name"]).await.unwrap();
        // Máy có cấu hình toàn cục thì không thử được nhánh dự phòng: bỏ qua.
        if git(r, &["config", "user.email"]).await.is_ok() {
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let base_commit = head_commit(r).await.unwrap();
        std::fs::write(r.join("a.txt"), "hai\n").unwrap();
        let ch = direct_changes(r, &base_commit, &DirectScope::default()).await.unwrap();
        commit_changes(r, &ch, "Sửa", None).await.unwrap();
        assert_eq!(git(r, &["log", "-1", "--format=%an <%ae>"]).await.unwrap(), format!("{} <{}>", crate::FALLBACK_GIT_NAME, crate::FALLBACK_GIT_EMAIL));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn revert_restores_tracked_deletes_created_and_keeps_the_users_files() {
        let base = tmp("revert");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        std::fs::write(r.join("ghi-chu.txt"), "của người dùng\n").unwrap();
        std::fs::create_dir_all(r.join("deps")).unwrap();
        std::fs::write(r.join("deps/giu.txt"), "ignore\n").unwrap();
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;

        std::fs::write(r.join("a.txt"), "hai\n").unwrap();
        std::fs::remove_file(r.join("sub/s.txt")).unwrap();
        std::fs::create_dir_all(r.join("moi/sau")).unwrap();
        std::fs::write(r.join("moi/sau/b.txt"), "b\n").unwrap();
        std::fs::write(r.join("c.txt"), "c\n").unwrap();
        // Thư mục mới nhưng có file ignore của người dùng: thư mục phải ở lại.
        std::fs::create_dir_all(r.join("gom/deps")).unwrap();
        std::fs::write(r.join("gom/d.txt"), "d\n").unwrap();
        std::fs::write(r.join("gom/deps/x"), "x").unwrap();
        std::fs::write(r.join(".gitignore"), "deps/\n").unwrap(); // không đổi nội dung
        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        assert_eq!(ch.created, vec!["c.txt", "gom/d.txt", "moi/sau/b.txt"]);

        let out = revert_changes(r, &scope, &ch).await.unwrap();
        assert_eq!(out.restored, vec!["a.txt", "sub/s.txt"]);
        assert_eq!(out.deleted, vec!["c.txt", "gom/d.txt", "moi/sau/b.txt"]);
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n");
        assert!(r.join("sub/s.txt").exists());
        assert!(!r.join("moi").exists(), "thư mục do việc tạo và đã rỗng bị xoá cả chuỗi");
        assert!(r.join("gom/deps/x").exists(), "thư mục còn file ignore thì ở lại");
        assert!(r.join("ghi-chu.txt").exists() && r.join("deps/giu.txt").exists());
        assert_eq!(git(r, &["status", "--porcelain"]).await.unwrap(), "?? ghi-chu.txt");
        assert!(direct_changes(r, &base_commit, &scope).await.unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn revert_after_the_user_committed_never_undoes_their_commit() {
        let base = tmp("revert-moved");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;
        std::fs::write(r.join("a.txt"), "người dùng commit\n").unwrap();
        git(r, &["commit", "-am", "tự commit"]).await.unwrap();
        std::fs::write(r.join("sub/s.txt"), "agent sửa tiếp\n").unwrap();
        std::fs::write(r.join("moi.txt"), "mới\n").unwrap();
        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        assert_eq!((ch.modified.as_slice(), ch.created.as_slice()), (&["a.txt".to_string(), "sub/s.txt".to_string()][..], &["moi.txt".to_string()][..]));

        let out = revert_changes(r, &scope, &ch).await.unwrap();
        assert_eq!(out.restored, vec!["sub/s.txt"], "a.txt đã được người dùng commit: giữ nguyên");
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap().replace("\r\n", "\n"), "người dùng commit\n");
        assert_eq!(std::fs::read_to_string(r.join("sub/s.txt")).unwrap().replace("\r\n", "\n"), "sub\n");
        assert!(!r.join("moi.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn revert_reports_what_it_could_not_do() {
        let base = tmp("revert-fail");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;
        std::fs::write(r.join("c.txt"), "c\n").unwrap();
        std::fs::write(r.join("d.txt"), "d\n").unwrap();
        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        // Một file mới bị giữ mở (Windows) hoặc là thư mục lồng nhau: không xoá được thì phải kể ra, phần còn lại vẫn làm.
        std::fs::remove_file(r.join("d.txt")).unwrap();
        std::fs::create_dir_all(r.join("d.txt")).unwrap();
        let err = revert_changes(r, &scope, &ch).await.unwrap_err().to_string();
        assert!(err.contains("d.txt") && err.contains("đã khôi phục 0 file và xoá 1 file"), "{err}");
        assert!(!r.join("c.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn staged_snapshot_file_is_not_in_changes_diff_commit_or_revert() {
        let base = tmp("snapshot-staged");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        std::fs::write(r.join("notes.md"), "v1\n").unwrap();
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;
        assert_eq!(scope.snapshot, vec!["notes.md"]);
        // Người dùng `git add` rồi sửa tiếp; agent sửa a.txt và tạo c.txt.
        git(r, &["add", "notes.md"]).await.unwrap();
        std::fs::write(r.join("notes.md"), "v2\n").unwrap();
        std::fs::write(r.join("a.txt"), "hai\n").unwrap();
        std::fs::write(r.join("c.txt"), "c\n").unwrap();

        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        assert_eq!((ch.modified.as_slice(), ch.created.as_slice(), ch.deleted.len()), (&["a.txt".to_string()][..], &["c.txt".to_string()][..], 0));
        let (stat, patch) = direct_diff(r, &base_commit, &scope).await.unwrap();
        assert!(stat.contains("a.txt") && stat.contains("c.txt") && !stat.contains("notes"), "{stat}");
        assert!(!patch.contains("notes") && !patch.contains("v2"), "{patch}");

        commit_changes(r, &ch, "Sửa", None).await.unwrap();
        let files = git(r, &["show", "--name-status", "--format=", "HEAD"]).await.unwrap();
        assert!(!files.contains("notes"), "{files}");
        assert_eq!(std::fs::read_to_string(r.join("notes.md")).unwrap().replace("\r\n", "\n"), "v2\n");
        assert_eq!(git(r, &["status", "--porcelain"]).await.unwrap(), "AM notes.md");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn revert_guard_skips_a_snapshot_file_the_user_committed_then_modified() {
        let base = tmp("snapshot-revert");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        std::fs::write(r.join("notes.md"), "v1\n").unwrap();
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;
        // Sau khi duyệt, người dùng commit notes.md rồi sửa tiếp: so với HEAD là `M`, nên chỉ guard snapshot giữ nó lại.
        git(r, &["add", "notes.md"]).await.unwrap();
        git(r, &["commit", "-m", "notes"]).await.unwrap();
        std::fs::write(r.join("notes.md"), "v2\n").unwrap();
        std::fs::write(r.join("a.txt"), "hai\n").unwrap();
        std::fs::write(r.join("c.txt"), "c\n").unwrap();
        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        assert_eq!((ch.modified.as_slice(), ch.created.as_slice()), (&["a.txt".to_string()][..], &["c.txt".to_string()][..]));
        // Dù ai đó đưa nhầm notes.md vào tập (ở bất kỳ nhóm nào), revert vẫn không đụng tới nó.
        let mut polluted = ch.clone();
        polluted.created.push("notes.md".into());
        polluted.modified.push("notes.md".into());
        polluted.deleted.push("notes.md".into());
        let out = revert_changes(r, &scope, &polluted).await.unwrap();
        assert_eq!(out.restored, vec!["a.txt"]);
        assert_eq!(std::fs::read_to_string(r.join("notes.md")).unwrap().replace("\r\n", "\n"), "v2\n");
        assert!(!r.join("c.txt").exists());
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n");
        assert_eq!(git(r, &["status", "--porcelain"]).await.unwrap(), "M notes.md");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Snapshot hàng nghìn file (dòng lệnh dài quá giới hạn Windows nếu đưa vào argv): diff vẫn chạy; file người dùng đã
    /// `git add` hay đã commit sau khi duyệt không xuất hiện trong diff, tập thay đổi và không bị revert đụng tới.
    #[tokio::test]
    async fn huge_snapshot_does_not_break_diff_and_stays_out_of_the_change_set() {
        let base = tmp("snapshot-huge");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        std::fs::create_dir_all(r.join("vendor-thu-muc-co-ten-kha-dai-de-vuot-gioi-han")).unwrap();
        for i in 0..1000 {
            std::fs::write(r.join(format!("vendor-thu-muc-co-ten-kha-dai-de-vuot-gioi-han/tep-so-{i:05}.txt")), format!("{i}\n")).unwrap();
        }
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;
        assert_eq!(scope.snapshot.len(), 1000);
        assert!(scope.snapshot.iter().map(|s| s.len() + 1).sum::<usize>() > 32_767);

        let staged = "vendor-thu-muc-co-ten-kha-dai-de-vuot-gioi-han/tep-so-00001.txt";
        let committed = "vendor-thu-muc-co-ten-kha-dai-de-vuot-gioi-han/tep-so-00002.txt";
        git(r, &["add", staged]).await.unwrap();
        git(r, &["add", committed]).await.unwrap();
        git(r, &["commit", "-m", "người dùng tự commit", "--", committed]).await.unwrap();
        std::fs::write(r.join(committed), "sửa sau commit\n").unwrap();
        std::fs::write(r.join(staged), "sửa sau add\n").unwrap();
        std::fs::write(r.join("a.txt"), "hai\n").unwrap();

        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        assert_eq!((ch.modified.as_slice(), ch.created.len(), ch.deleted.len()), (&["a.txt".to_string()][..], 0, 0), "{ch:?}");
        let (stat, patch) = direct_diff(r, &base_commit, &scope).await.unwrap();
        assert!(stat.contains("a.txt") && !stat.contains("vendor-thu-muc") && !patch.contains("vendor-thu-muc"), "{stat}");
        assert_eq!(git(r, &["diff", "--cached", "--name-only"]).await.unwrap(), staged, "index thật không bị đụng");

        let mut polluted = ch.clone();
        polluted.created.extend([staged.to_string(), committed.to_string()]);
        polluted.modified.extend([staged.to_string(), committed.to_string()]);
        revert_changes(r, &scope, &polluted).await.unwrap();
        assert_eq!(std::fs::read_to_string(r.join(committed)).unwrap().replace("\r\n", "\n"), "sửa sau commit\n");
        assert_eq!(std::fs::read_to_string(r.join(staged)).unwrap().replace("\r\n", "\n"), "sửa sau add\n");
        assert_eq!(git(r, &["diff", "--cached", "--name-only"]).await.unwrap(), staged);
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap().replace("\r\n", "\n"), "một\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Mục snapshot là thư mục (repo lồng nhau): xoá `.git` của nó thì file bên trong hiện ra như file chưa theo dõi nhưng vẫn của người dùng.
    #[tokio::test]
    async fn files_under_a_snapshot_directory_entry_are_not_created_by_the_task() {
        let base = tmp("snapshot-dir");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        let nested = r.join("vendor/lib");
        std::fs::create_dir_all(&nested).unwrap();
        git(&nested, &["init", "-b", "main"]).await.unwrap();
        std::fs::write(nested.join("a.js"), "x\n").unwrap();
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;
        assert_eq!(scope.snapshot, vec!["vendor/lib/"]);
        std::fs::remove_dir_all(nested.join(".git")).unwrap();
        std::fs::write(r.join("c.txt"), "c\n").unwrap();
        assert!(untracked_files(r).await.unwrap().contains(&"vendor/lib/a.js".to_string()));
        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        assert_eq!(ch.created, vec!["c.txt"]);
        let (stat, _) = direct_diff(r, &base_commit, &scope).await.unwrap();
        assert!(stat.contains("c.txt") && !stat.contains("vendor"), "{stat}");

        // Người dùng `git add` thư mục vừa hết là repo lồng nhau: index tạm phải gỡ cả cây (cờ `-r`), diff vẫn chạy và không nhắc tới nó.
        git(r, &["add", "vendor/lib"]).await.unwrap();
        let (stat, patch) = direct_diff(r, &base_commit, &scope).await.unwrap();
        assert!(stat.contains("c.txt") && !stat.contains("vendor") && !patch.contains("vendor"), "{stat}\n{patch}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn snapshot_set_matches_exact_entries_and_everything_below_directories() {
        let set = SnapshotSet::new(&["a".to_string(), "vendor/lib/".to_string(), "x/y.txt".to_string()]);
        assert!(set.contains("a") && set.contains("a/b/c.txt"));
        assert!(!set.contains("ab.txt") && !set.contains("b/a"));
        assert!(set.contains("vendor/lib") && set.contains("vendor/lib/") && set.contains("vendor/lib/src/a.js"));
        assert!(!set.contains("vendor") && !set.contains("vendor/lib2/a.js"));
        assert!(set.contains("x/y.txt") && !set.contains("x/y.txt2") && !set.contains("x"));
        assert!(!SnapshotSet::default().contains("a"));
    }

    /// 20.000 file chưa theo dõi đều có trong snapshot: lọc phải gần tuyến tính (trước đây bình phương, ~1,5 giây mỗi lần gọi).
    #[tokio::test]
    async fn created_untracked_scales_with_a_huge_snapshot() {
        let base = tmp("snapshot-scale");
        let repo = user_repo(&base.join("repo")).await;
        let r = &repo.root;
        for d in 0..200 {
            let dir = r.join(format!("du-lieu/nhom-{d:03}"));
            std::fs::create_dir_all(&dir).unwrap();
            for i in 0..100 {
                std::fs::write(dir.join(format!("f{i:03}.txt")), "x").unwrap();
            }
        }
        let base_commit = head_commit(r).await.unwrap();
        let scope = scope_of(r, &[]).await;
        assert_eq!(scope.snapshot.len(), 20_000);
        std::fs::write(r.join("moi.txt"), "m\n").unwrap();
        let started = std::time::Instant::now();
        let ch = direct_changes(r, &base_commit, &scope).await.unwrap();
        let elapsed = started.elapsed();
        assert_eq!(ch.created, vec!["moi.txt"]);
        // Phần lớn thời gian là `git ls-files` chạy trên 20.000 file; phần lọc snapshot chỉ còn vài chục mili giây.
        assert!(elapsed < std::time::Duration::from_secs(1), "direct_changes mất {elapsed:?} với snapshot 20.000 mục");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scope_matches_files_and_directories() {
        let scope = DirectScope { keep_out: vec![".env".into(), "certs/".into()], snapshot: Vec::new() };
        assert!(scope.kept_out(".env") && scope.kept_out("certs/dev/key.pem") && scope.kept_out("certs"));
        assert!(!scope.kept_out(".env.example") && !scope.kept_out("certs2/x") && !scope.kept_out("a/.env"));
    }
}
