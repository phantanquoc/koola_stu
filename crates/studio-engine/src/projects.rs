//! Project = tên, repo git của người dùng (có thể không có) và danh sách team mẫu được gắn,
//! lưu ở `projects/<slug>.toml`. Người dùng thêm và sửa project trong app thay vì sửa tay file TOML.
//!
//! Team là mẫu dùng chung ở `teams/<slug>.toml`; project chỉ gắn team vào (team đầu là mặc định).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use studio_core::ProjectDef;
use studio_workspace::TeamRepo;
use toml_edit::{Array, DocumentMut, value};

use crate::Engine;

fn default_true() -> bool {
    true
}

/// Trần thời gian cho `git clone`.
const CLONE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// File mẫu cho project có repo. Mọi khoá đều có sẵn để chú thích không mất khi sửa trong app.
const TEMPLATE: &str = r#"# Project do KOOLA_Studio tạo. Sửa trong app (nút "Sửa" cạnh tên project) hoặc sửa tay file này.
name = ""
# Repo git của project. Mỗi việc của team code làm trên nhánh studio/<tên> và worktree riêng; chỉ bạn mới merge.
repo = ""
base_branch = "main"
# Lệnh chạy test, đưa vào bối cảnh của mọi agent trong team code.
test_command = ""
# Nấc tự động: 1 = bạn duyệt kế hoạch và bấm Merge; 2 = kế hoạch tự duyệt, bạn chỉ bấm Merge.
# Nấc 3 (tự merge việc rủi ro thấp) chỉ bật sau khi app qua bộ đánh giá.
autonomy = 1
# Lệnh chạy một lần trong worktree mới của mỗi việc (cmd trên Windows), tối đa 15 phút. Ví dụ: npm ci.
setup_command = ""
# File không nằm trong git (ví dụ .env), chép từ repo sang worktree của mỗi việc; không bao giờ được commit.
copy_files = []
# Nạp CLAUDE.md và AGENTS.md ở gốc repo vào prompt của mọi agent (chỉ là quy ước của repo; luật của KOOLA_Studio vẫn thắng).
trust_repo_guidance = true
# Team mẫu được gắn (tên file trong teams/). Team đầu tiên là team mặc định.
teams = []
"#;

/// File mẫu cho project không có repo: chỉ gắn được team báo cáo, nên bỏ các khoá chỉ dành cho repo.
const TEMPLATE_NO_REPO: &str = r#"# Project do KOOLA_Studio tạo (không có repo). Sửa trong app (nút "Sửa" cạnh tên project) hoặc sửa tay file này.
name = ""
# Nấc tự động: 1 = bạn duyệt kế hoạch; 2 = kế hoạch tự duyệt.
autonomy = 1
# Team mẫu được gắn (tên file trong teams/). Chỉ gắn được team báo cáo. Team đầu tiên là team mặc định.
teams = []
"#;

/// Project kèm thư mục báo cáo do app quản lý, để giao diện hiển thị và mở thư mục.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectView {
    #[serde(flatten)]
    pub project: ProjectDef,
    /// `work/<project>`: nơi team báo cáo ghi kết quả (tuyệt đối khi work_dir tuyệt đối).
    pub report_dir: String,
    /// Số bài học reviewer đề xuất đang chờ người dùng duyệt (cho huy hiệu).
    pub pending_lessons: u32,
}

/// File hướng dẫn (`CLAUDE.md`, `AGENTS.md`) có ở gốc repo.
#[derive(Debug, Clone, Serialize)]
pub struct GuidanceFile {
    pub name: String,
    pub chars: usize,
    /// Dài hơn mức nạp tối đa nên chỉ nạp phần đầu.
    pub truncated: bool,
}

/// Kết quả đọc một thư mục repo, để điền sẵn form thêm project.
#[derive(Debug, Clone, Serialize)]
pub struct RepoInspection {
    /// Gốc repo. Người dùng chọn thư mục con thì project vẫn dùng cả repo.
    pub root: String,
    pub picked_subdir: bool,
    pub branches: Vec<String>,
    pub current_branch: Option<String>,
    /// Nhánh gốc đề xuất.
    pub base_branch: Option<String>,
    pub dirty: bool,
    pub name: String,
    pub slug: String,
    /// Công nghệ nhận ra được, ví dụ "Node (pnpm)".
    pub stack: Vec<String>,
    pub test_command: Option<String>,
    pub setup_command: Option<String>,
    /// File `.env*` ở gốc repo mà git không theo dõi: nên chép sang worktree.
    pub local_files: Vec<String>,
    /// Project khác đã dùng repo này.
    pub used_by: Option<String>,
    /// Tên các MCP server khai báo trong `<repo>/.mcp.json` (rỗng nếu không có), để gợi ý nhập khi thêm project.
    pub mcp_json_servers: Vec<String>,
    /// `CLAUDE.md`/`AGENTS.md` ở gốc repo (theo thứ tự nạp), để người dùng quyết định có tin hướng dẫn của repo không.
    pub guidance_files: Vec<GuidanceFile>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectInput {
    pub slug: String,
    pub name: String,
    /// Chỉ dùng khi thêm; repo của project đã có không đổi được. Rỗng = project không có repo.
    #[serde(default)]
    pub repo: String,
    /// Bỏ qua với project không có repo.
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub test_command: Option<String>,
    #[serde(default)]
    pub setup_command: Option<String>,
    #[serde(default)]
    pub copy_files: Vec<String>,
    /// Nạp `CLAUDE.md`/`AGENTS.md` ở gốc repo vào prompt của agent. Thiếu = bật.
    #[serde(default = "default_true")]
    pub trust_repo_guidance: bool,
    pub autonomy: u8,
    /// Slug các team mẫu được gắn; phần tử đầu là team mặc định.
    #[serde(default)]
    pub teams: Vec<String>,
}

#[derive(Debug, Default, PartialEq)]
struct Detected {
    stack: Vec<String>,
    test: Option<String>,
    setup: Option<String>,
}

/// Một package Node: ở gốc repo hoặc ở thư mục con (monorepo kiểu backend/ + frontend/).
#[derive(Debug)]
struct NodePkg {
    pm: &'static str,
    locked: bool,
    has_deps: bool,
    has_test: bool,
    workspaces: bool,
}

fn read_node(dir: &Path) -> Option<NodePkg> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let pkg: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let has = |f: &str| dir.join(f).is_file();
    let declared = pkg["packageManager"].as_str().unwrap_or_default();
    let (pm, locked) = if declared.starts_with("pnpm") || has("pnpm-lock.yaml") {
        ("pnpm", has("pnpm-lock.yaml"))
    } else if declared.starts_with("yarn") || has("yarn.lock") {
        ("yarn", has("yarn.lock"))
    } else if declared.starts_with("bun") || has("bun.lock") || has("bun.lockb") {
        ("bun", has("bun.lock") || has("bun.lockb"))
    } else {
        ("npm", has("package-lock.json"))
    };
    Some(NodePkg {
        pm,
        locked,
        has_deps: ["dependencies", "devDependencies"].iter().any(|k| pkg[k].as_object().is_some_and(|o| !o.is_empty())),
        has_test: pkg["scripts"]["test"].as_str().is_some_and(|t| !t.contains("no test specified")),
        workspaces: !pkg["workspaces"].is_null(),
    })
}

/// Lệnh cài thư viện cho package ở gốc (`sub = None`) hoặc ở thư mục con.
fn node_install(p: &NodePkg, sub: Option<&str>) -> String {
    let frozen = if p.locked { " --frozen-lockfile" } else { "" };
    let npm = if p.locked { "ci" } else { "install" };
    match (p.pm, sub.map(quote_arg)) {
        ("npm", None) => format!("npm {npm}"),
        ("npm", Some(d)) => format!("npm --prefix {d} {npm}"),
        ("pnpm", None) => format!("pnpm install{frozen}"),
        ("pnpm", Some(d)) => format!("pnpm --dir {d} install{frozen}"),
        ("yarn", None) => format!("yarn install{frozen}"),
        ("yarn", Some(d)) => format!("yarn --cwd {d} install{frozen}"),
        (_, None) => format!("bun install{frozen}"),
        (_, Some(d)) => format!("bun install --cwd {d}{frozen}"),
    }
}

fn node_test(pm: &str, sub: Option<&str>) -> String {
    match (pm, sub.map(quote_arg)) {
        ("npm", None) => "npm test".into(),
        ("npm", Some(d)) => format!("npm --prefix {d} test"),
        ("pnpm", None) => "pnpm test".into(),
        ("pnpm", Some(d)) => format!("pnpm --dir {d} test"),
        ("yarn", None) => "yarn test".into(),
        ("yarn", Some(d)) => format!("yarn --cwd {d} test"),
        (_, None) => "bun run test".into(),
        (_, Some(d)) => format!("bun run --cwd {d} test"),
    }
}

fn quote_arg(s: &str) -> String {
    if s.contains(' ') { format!("\"{s}\"") } else { s.to_string() }
}

/// Đoán công nghệ, lệnh test và lệnh cài thư viện từ file ở gốc repo (và package Node ở thư mục
/// con cấp một). Chỉ là gợi ý để người dùng sửa.
fn detect_stack(root: &Path) -> Detected {
    let has = |f: &str| root.join(f).is_file();
    let mut d = Detected::default();
    let mut found = |stack: String, setup: Option<&str>, test: Option<&str>| {
        if d.stack.is_empty() {
            d.setup = setup.map(String::from);
            d.test = test.map(String::from);
        }
        d.stack.push(stack);
    };

    // Node: package ở gốc, cộng package ở thư mục con khi gốc không dùng workspaces (một lệnh
    // cài ở gốc đã lo hết workspaces).
    let root_pkg = read_node(root);
    let mut subs: Vec<(String, NodePkg)> = Vec::new();
    if !root_pkg.as_ref().is_some_and(|p| p.workspaces) {
        const SKIP: [&str; 6] = ["node_modules", "dist", "build", "target", "vendor", "out"];
        subs = std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .filter(|n| !n.starts_with('.') && !SKIP.contains(&n.as_str()))
            .filter_map(|n| read_node(&root.join(&n)).map(|p| (n, p)))
            .filter(|(_, p)| p.has_deps || p.has_test)
            .collect();
        subs.sort_by(|a, b| a.0.cmp(&b.0));
    }
    if root_pkg.is_some() || !subs.is_empty() {
        let pm = root_pkg.as_ref().or(subs.first().map(|s| &s.1)).map_or("npm", |p| p.pm);
        let mut installs: Vec<String> = root_pkg.iter().filter(|p| p.has_deps).map(|p| node_install(p, None)).collect();
        installs.extend(subs.iter().filter(|(_, p)| p.has_deps).map(|(d, p)| node_install(p, Some(d))));
        let test = if root_pkg.as_ref().is_some_and(|p| p.has_test) {
            Some(node_test(pm, None))
        } else {
            subs.iter().find(|(_, p)| p.has_test).map(|(d, p)| node_test(p.pm, Some(d)))
        };
        let label = if subs.is_empty() {
            format!("Node ({pm})")
        } else {
            format!("Node ({pm}; {})", subs.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(", "))
        };
        let setup = (!installs.is_empty()).then(|| installs.join(" && "));
        found(label, setup.as_deref(), test.as_deref());
    }
    if has("Cargo.toml") {
        found("Rust".into(), None, Some("cargo test"));
    }
    if has("go.mod") {
        found("Go".into(), Some("go mod download"), Some("go test ./..."));
    }
    if has("uv.lock") {
        found("Python (uv)".into(), Some("uv sync"), Some("uv run pytest"));
    } else if has("poetry.lock") {
        found("Python (poetry)".into(), Some("poetry install"), Some("poetry run pytest"));
    } else if has("pyproject.toml") || has("requirements.txt") {
        found("Python".into(), None, Some("python -m pytest"));
    }
    if has("pom.xml") {
        found("Java (Maven)".into(), None, Some(if has("mvnw.cmd") || has("mvnw") { "mvnw test" } else { "mvn test" }));
    } else if has("build.gradle") || has("build.gradle.kts") {
        found("Java/Kotlin (Gradle)".into(), None, Some(if has("gradlew.bat") || has("gradlew") { "gradlew test" } else { "gradle test" }));
    }
    let dotnet = std::fs::read_dir(root).into_iter().flatten().flatten().any(|e| {
        e.path().extension().is_some_and(|x| x == "sln" || x == "slnx" || x == "csproj" || x == "fsproj")
    });
    if dotnet {
        found(".NET".into(), Some("dotnet restore"), Some("dotnet test"));
    }
    if has("composer.json") {
        found("PHP".into(), Some("composer install"), None);
    }
    d
}

/// File `.env*` ở gốc repo (bỏ file mẫu thường được commit như `.env.example`).
fn env_candidates(root: &Path) -> Vec<String> {
    const SAMPLES: [&str; 5] = [".example", ".sample", ".template", ".dist", ".defaults"];
    let mut out: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .filter(|n| n.starts_with(".env") && !SAMPLES.iter().any(|s| n.ends_with(s)))
        .collect();
    out.sort();
    out
}

/// Bỏ dấu tiếng Việt để tên thư mục như "dự án" thành "du-an".
fn fold_vietnamese(c: char) -> char {
    const GROUPS: [(&str, char); 7] = [
        ("àáạảãâầấậẩẫăằắặẳẵ", 'a'),
        ("èéẹẻẽêềếệểễ", 'e'),
        ("ìíịỉĩ", 'i'),
        ("òóọỏõôồốộổỗơờớợởỡ", 'o'),
        ("ùúụủũưừứựửữ", 'u'),
        ("ỳýỵỷỹ", 'y'),
        ("đ", 'd'),
    ];
    let lower = c.to_lowercase().next().unwrap_or(c);
    GROUPS.iter().find(|(group, _)| group.contains(lower)).map_or(c, |(_, plain)| *plain)
}

/// Tên file project: chữ thường, số và '-'.
fn slugify(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars().map(fold_vietnamese) {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') {
            s.push('-');
        }
    }
    let s: String = s.trim_matches('-').chars().take(40).collect();
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() { "project".into() } else { s }
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty() && slug.len() <= 60 && slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// So hai đường dẫn thư mục sau khi chuẩn hoá (Windows không phân biệt hoa thường).
pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => {
            let norm = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
            norm(a) == norm(b)
        }
    }
}

fn clean(v: &Option<String>) -> String {
    v.as_deref().map(str::trim).unwrap_or_default().to_string()
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().replace('/', std::path::MAIN_SEPARATOR_STR)
}

impl ProjectInput {
    fn check(&self) -> Result<()> {
        if !valid_slug(&self.slug) {
            bail!("mã project chỉ gồm chữ, số, '-' và '_', tối đa 60 ký tự: {:?}", self.slug);
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            bail!("tên project không được trống và tối đa 80 ký tự");
        }
        if !matches!(self.autonomy, 1 | 2) {
            bail!("nấc tự động chỉ nhận 1 hoặc 2");
        }
        if self.teams.is_empty() {
            bail!("project phải gắn ít nhất một team");
        }
        Ok(())
    }

    /// Ghi các giá trị người dùng sửa được vào file TOML, giữ nguyên chú thích và các khoá khác.
    /// Project không có repo (`has_repo = false`) bỏ qua các khoá chỉ dành cho repo.
    fn apply(&self, doc: &mut DocumentMut, has_repo: bool) {
        doc["name"] = value(self.name.trim());
        doc["autonomy"] = value(i64::from(self.autonomy));
        let teams: Array = self.teams.iter().map(|t| t.trim()).collect();
        doc["teams"] = value(teams);
        if has_repo {
            doc["base_branch"] = value(self.base_branch.trim());
            doc["test_command"] = value(clean(&self.test_command));
            doc["setup_command"] = value(clean(&self.setup_command));
            let files: Array = self.copy_files.iter().map(|f| f.trim()).filter(|f| !f.is_empty()).collect();
            doc["copy_files"] = value(files);
            doc["trust_repo_guidance"] = value(self.trust_repo_guidance);
        }
    }
}

/// Thư mục cha phải có sẵn; tên thư mục mới phải hợp lệ trên Windows. Trả về đường dẫn đích.
fn repo_dest(parent_dir: &str, folder: &str) -> Result<PathBuf> {
    let parent = PathBuf::from(parent_dir.trim());
    if parent_dir.trim().is_empty() {
        bail!("chưa chọn thư mục chứa repo");
    }
    if !parent.is_dir() {
        bail!("không thấy thư mục {}", parent.display());
    }
    let folder = folder.trim();
    studio_workspace::valid_folder_name(folder)?;
    Ok(parent.join(folder))
}

impl Engine {
    pub(crate) fn project_file(&self, slug: &str) -> PathBuf {
        self.cfg.projects_dir.join(format!("{slug}.toml"))
    }

    /// Các project kèm thư mục báo cáo, để giao diện hiển thị.
    pub fn project_views(&self) -> Result<Vec<ProjectView>> {
        Ok(self
            .projects()?
            .into_iter()
            .map(|project| {
                let report_dir = path_text(&self.report_dir(&project.slug));
                let pending_lessons = self.pending_lessons(&project.slug);
                ProjectView { project, report_dir, pending_lessons }
            })
            .collect())
    }

    /// Đọc thư mục người dùng chọn: có phải repo git không, nhánh nào, công nghệ gì, gợi ý lệnh.
    pub async fn inspect_repo(&self, path: &str) -> Result<RepoInspection> {
        let picked = PathBuf::from(path.trim());
        if path.trim().is_empty() {
            bail!("chưa chọn thư mục repo");
        }
        if !picked.is_dir() {
            bail!("không thấy thư mục {}", picked.display());
        }
        let repo = TeamRepo::open_existing(&picked)
            .await
            .map_err(|_| anyhow::anyhow!("{} không phải repo git (chưa chạy git init)", picked.display()))?;
        let info = repo.info().await?;
        let root = info.root.clone();

        let detected = detect_stack(&root);
        let candidates = env_candidates(&root);
        let tracked = repo.tracked(&candidates).await.unwrap_or_default();
        let local_files = candidates.into_iter().filter(|f| !tracked.contains(f)).collect();

        let base_branch = [info.remote_default.as_deref(), Some("main"), Some("master"), info.current_branch.as_deref()]
            .into_iter()
            .flatten()
            .find(|b| info.branches.iter().any(|x| x == b))
            .map(String::from)
            .or_else(|| info.branches.first().cloned());

        let projects = self.load_projects()?;
        let used_by = projects.iter().find(|p| p.repo.as_deref().is_some_and(|r| same_dir(r, &root))).map(|p| p.slug.clone());
        let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("project").to_string();
        let mut slug = slugify(&name);
        let taken = |s: &str| projects.iter().any(|p| p.slug == s) || self.project_file(s).exists() || self.report_dir(s).exists();
        if taken(&slug) {
            let base = slug.clone();
            slug = (2..).map(|i| format!("{base}-{i}")).find(|s| !taken(s)).unwrap_or(base);
        }

        let root_text = path_text(&root);
        let mut warnings = Vec::new();
        let picked_subdir = !same_dir(&picked, &root);
        if picked_subdir {
            warnings.push(format!("Bạn chọn thư mục con; project dùng cả repo ở {root_text}."));
        }
        if !info.has_commits {
            warnings.push("Repo chưa có commit nào. Hãy commit ít nhất một lần rồi thêm lại.".into());
        }
        if info.dirty {
            warnings.push(
                "Repo đang có thay đổi chưa commit. Agent chỉ thấy code đã commit trên nhánh gốc, \
                 và app không merge được khi repo còn thay đổi chưa commit."
                    .into(),
            );
        }
        Ok(RepoInspection {
            root: root_text,
            picked_subdir,
            branches: info.branches,
            current_branch: info.current_branch,
            base_branch,
            dirty: info.dirty,
            name,
            slug,
            stack: detected.stack,
            test_command: detected.test,
            setup_command: detected.setup,
            local_files,
            used_by,
            mcp_json_servers: crate::mcp_servers::mcp_json_names(&root),
            guidance_files: crate::lessons::guidance_info(&root)
                .into_iter()
                .map(|(name, chars, truncated)| GuidanceFile { name, chars, truncated })
                .collect(),
            warnings,
        })
    }

    /// Clone một repo từ `url` vào `parent_dir/folder`. Trả về đường dẫn tuyệt đối của repo.
    pub async fn clone_repo(&self, url: &str, parent_dir: &str, folder: &str) -> Result<String> {
        let dest = repo_dest(parent_dir, folder)?;
        let root = studio_workspace::clone_repo(url, &dest, CLONE_TIMEOUT).await?;
        Ok(path_text(&root))
    }

    /// Tạo repo git mới (nhánh `main`, một commit rỗng) ở `parent_dir/folder`. Trả về đường dẫn tuyệt đối.
    pub async fn create_repo(&self, parent_dir: &str, folder: &str) -> Result<String> {
        let dest = repo_dest(parent_dir, folder)?;
        let root = studio_workspace::init_repo(&dest).await?;
        Ok(path_text(&root))
    }

    /// Thêm project: kiểm repo, nhánh gốc và team gắn vào, rồi ghi `projects/<slug>.toml`.
    /// `repo` rỗng = project không có repo (chỉ gắn được team báo cáo).
    pub async fn create_project(&self, input: ProjectInput) -> Result<ProjectDef> {
        input.check()?;
        let file = self.project_file(&input.slug);
        if file.exists() {
            bail!("đã có project mã '{}'; đặt mã khác", input.slug);
        }
        if self.report_dir(&input.slug).exists() {
            bail!("work/{} đã có; đặt mã khác", input.slug);
        }
        let templates = self.team_templates()?;
        let agents = self.agents()?;
        for t in input.teams.iter().filter_map(|t| templates.iter().find(|x| &x.slug == t)) {
            if let Some(missing) = t.agents().into_iter().find(|a| !agents.iter().any(|d| d.name == *a)) {
                bail!("thiếu agents/{missing}.md, cần cho team '{}'", t.slug);
            }
        }

        let mut doc: DocumentMut;
        if input.repo.trim().is_empty() {
            doc = TEMPLATE_NO_REPO.parse().context("file mẫu project hỏng")?;
            input.apply(&mut doc, false);
        } else {
            let repo = TeamRepo::open_existing(input.repo.trim())
                .await
                .map_err(|_| anyhow::anyhow!("{} không phải repo git", input.repo.trim()))?;
            if let Some(other) = self.load_projects()?.into_iter().find(|p| p.repo.as_deref().is_some_and(|r| same_dir(r, &repo.root))) {
                bail!("repo này đã thuộc project '{}' ({})", other.name, other.slug);
            }
            if !repo.has_branch(input.base_branch.trim()).await {
                bail!("repo không có nhánh '{}'", input.base_branch.trim());
            }
            doc = TEMPLATE.parse().context("file mẫu project hỏng")?;
            doc["repo"] = value(path_text(&repo.root));
            input.apply(&mut doc, true);
        }
        self.write_project(&input.slug, &doc.to_string())
    }

    /// Sửa project: đổi tên, nhánh gốc, lệnh, file cục bộ, nấc tự động, danh sách team (team đầu là mặc định).
    /// Không đổi repo; project không có repo bỏ qua các trường chỉ dành cho repo.
    pub async fn update_project(&self, input: ProjectInput) -> Result<ProjectDef> {
        input.check()?;
        let file = self.project_file(&input.slug);
        let current = self.project(&input.slug)?.with_context(|| format!("không có project '{}'", input.slug))?;
        for removed in current.teams.iter().filter(|t| !input.teams.contains(t)) {
            let running: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE team = ? AND team_template = ? AND status = 'running'")
                    .bind(&current.slug)
                    .bind(removed)
                    .fetch_one(&self.pool)
                    .await?;
            if running > 0 {
                bail!("team '{removed}' đang có {running} lượt chạy; dừng hoặc chờ xong rồi gỡ khỏi project");
            }
        }
        if let Some(root) = &current.repo {
            let repo = TeamRepo::open_existing(root).await?;
            if !repo.has_branch(input.base_branch.trim()).await {
                bail!("repo không có nhánh '{}'", input.base_branch.trim());
            }
        }
        // Đọc-sửa-ghi file project dưới khoá sửa MCP: việc sửa phần `mcp`/`mcp_off` cũng ghi file này nên không được chạy chen.
        // Khoá chỉ giữ ở đoạn đồng bộ này (không giữ qua await).
        let _g = self.edit_lock();
        let text = std::fs::read_to_string(&file).with_context(|| format!("đọc {}", file.display()))?;
        let mut doc: DocumentMut = text.parse().with_context(|| format!("{} không phải TOML hợp lệ", file.display()))?;
        input.apply(&mut doc, current.repo.is_some());
        self.write_project(&input.slug, &doc.to_string())
    }

    /// Gỡ project khỏi app: chỉ xoá `projects/<slug>.toml` và `<slug>.lessons.md`. Repo, nhánh, thư mục báo cáo và lịch sử chat vẫn giữ.
    pub async fn remove_project(self: &Arc<Self>, slug: &str) -> Result<()> {
        let file = self.project_file(slug);
        if !valid_slug(slug) || !file.is_file() {
            bail!("không có project '{slug}'");
        }
        let open: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workspaces WHERE team = ? AND status IN ('open', 'ready')")
            .bind(slug)
            .fetch_one(&self.pool)
            .await?;
        if open > 0 {
            bail!("project còn {open} việc chưa merge hoặc huỷ; xử lý trong tab Việc trước khi gỡ");
        }
        let running: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE team = ? AND status = 'running'")
            .bind(slug)
            .fetch_one(&self.pool)
            .await?;
        if running > 0 {
            bail!("project đang có {running} lượt chạy; dừng hoặc chờ xong rồi gỡ");
        }
        // Đọc file -> xoá file -> xoá bí mật là một khối dưới khoá sửa MCP, để việc sửa MCP của project này không chạy chen
        // (sẽ ghi lại file vừa xoá hoặc tạo lại bí mật mồ côi). Khối này đọc/ghi file và keyring (I/O chặn) nên chạy trên
        // luồng chặn, và khoá std không bao giờ nằm qua một điểm await.
        let engine = self.clone();
        let slug = slug.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let _g = engine.edit_lock();
            let file = engine.project_file(&slug);
            // Đọc danh sách server trước khi xoá file để biết bí mật nào cần dọn.
            let dir = &engine.cfg.projects_dir;
            let def = std::fs::read_to_string(&file).ok().and_then(|t| ProjectDef::parse(&slug, &t, dir.parent().unwrap_or(dir)).ok());
            std::fs::remove_file(&file).with_context(|| format!("xoá {}", file.display()))?;
            if let Err(e) = engine.remove_lessons_file(&slug) {
                tracing::warn!(project = %slug, "project đã gỡ nhưng chưa xoá được file bài học: {e:#}");
            }
            if let Some(def) = def {
                engine.delete_project_secrets(&def);
            }
            Ok(())
        })
        .await
        .context("luồng gỡ project bị lỗi")?
    }
    /// Kiểm nội dung bằng chính bộ đọc project và team mẫu, rồi ghi qua file tạm để không để lại file dở.
    pub(crate) fn write_project(&self, slug: &str, text: &str) -> Result<ProjectDef> {
        let dir = &self.cfg.projects_dir;
        let def = ProjectDef::parse(slug, text, dir.parent().unwrap_or(dir))?;
        def.check_teams(&self.team_templates()?)?;
        std::fs::create_dir_all(dir).with_context(|| format!("tạo {}", dir.display()))?;
        let tmp = dir.join(format!(".{slug}.toml.tmp"));
        std::fs::write(&tmp, text).with_context(|| format!("ghi {}", tmp.display()))?;
        std::fs::rename(&tmp, self.project_file(slug)).with_context(|| format!("ghi projects/{slug}.toml"))?;
        Ok(def)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("studio-detect-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for (name, body) in files {
            let path = d.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        d
    }

    #[test]
    fn detects_common_stacks() {
        let node = dir("node", &[
            ("package.json", r#"{"scripts":{"test":"vitest"},"devDependencies":{"vitest":"1"}}"#),
            ("pnpm-lock.yaml", ""),
            (".env", "A=1"),
            (".env.local", "B=2"),
            (".env.example", "A="),
        ]);
        let d = detect_stack(&node);
        assert_eq!(d.stack, vec!["Node (pnpm)"]);
        assert_eq!(d.setup.as_deref(), Some("pnpm install --frozen-lockfile"));
        assert_eq!(d.test.as_deref(), Some("pnpm test"));
        assert_eq!(env_candidates(&node), vec![".env", ".env.local"]);

        // Không có thư viện thì không cần setup; test mặc định của npm init không tính.
        let bare = dir("bare", &[("package.json", r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#)]);
        assert_eq!(detect_stack(&bare), Detected { stack: vec!["Node (npm)".into()], test: None, setup: None });

        // Monorepo không dùng workspaces: mỗi package con một lệnh cài; node_modules bị bỏ qua.
        let mono = dir("mono", &[
            ("package.json", r#"{"scripts":{"test":"node --test"}}"#),
            ("backend/package.json", r#"{"dependencies":{"express":"5"}}"#),
            ("backend/package-lock.json", "{}"),
            ("web app/package.json", r#"{"devDependencies":{"vite":"8"},"scripts":{"test":"vitest"}}"#),
            ("node_modules/x/package.json", r#"{"dependencies":{"y":"1"}}"#),
            ("docs/package.json", r#"{"name":"docs"}"#),
        ]);
        let d = detect_stack(&mono);
        assert_eq!(d.stack, vec!["Node (npm; backend, web app)"]);
        assert_eq!(d.setup.as_deref(), Some(r#"npm --prefix backend ci && npm --prefix "web app" install"#));
        assert_eq!(d.test.as_deref(), Some("npm test"));
        // Có workspaces thì một lệnh cài ở gốc là đủ.
        let ws = dir("ws", &[
            ("package.json", r#"{"workspaces":["apps/*"],"devDependencies":{"turbo":"2"}}"#),
            ("pnpm-lock.yaml", ""),
            ("apps/package.json", r#"{"dependencies":{"x":"1"}}"#),
        ]);
        assert_eq!(detect_stack(&ws).setup.as_deref(), Some("pnpm install --frozen-lockfile"));
        // Chỉ có package ở thư mục con, gốc không có package.json.
        let only_sub = dir("onlysub", &[("api/package.json", r#"{"dependencies":{"x":"1"},"scripts":{"test":"jest"}}"#), ("api/yarn.lock", "")]);
        let d = detect_stack(&only_sub);
        assert_eq!((d.setup.as_deref(), d.test.as_deref()), (Some("yarn --cwd api install --frozen-lockfile"), Some("yarn --cwd api test")));

        let mixed = dir("mixed", &[("Cargo.toml", ""), ("go.mod", "")]);
        let d = detect_stack(&mixed);
        assert_eq!(d.stack, vec!["Rust", "Go"]);
        assert_eq!(d.test.as_deref(), Some("cargo test"), "lệnh lấy từ công nghệ đầu tiên");
        assert_eq!(d.setup, None);

        let py = dir("py", &[("pyproject.toml", ""), ("uv.lock", "")]);
        assert_eq!(detect_stack(&py).test.as_deref(), Some("uv run pytest"));
        let net = dir("net", &[("App.sln", "")]);
        assert_eq!(detect_stack(&net).setup.as_deref(), Some("dotnet restore"));

        for d in [node, bare, mono, ws, only_sub, mixed, py, net] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("KOOLA Web App"), "koola-web-app");
        assert_eq!(slugify("Dự_án Mới!"), "du-an-moi");
        assert_eq!(slugify("···"), "project");
        assert!(valid_slug("koola-web_2"));
        assert!(!valid_slug("../x"));
    }

    fn input(teams: &[&str]) -> ProjectInput {
        ProjectInput {
            slug: "koola".into(),
            name: " KOOLA ".into(),
            repo: String::new(),
            base_branch: "develop".into(),
            test_command: Some("pnpm test".into()),
            setup_command: None,
            copy_files: vec![".env".into(), " ".into()],
            trust_repo_guidance: false,
            autonomy: 2,
            teams: teams.iter().map(|t| t.to_string()).collect(),
        }
    }

    #[test]
    fn template_round_trips() {
        let mut doc: DocumentMut = TEMPLATE.parse().unwrap();
        doc["repo"] = value(r"D:\code\koola");
        input(&["coding", "bao-cao"]).apply(&mut doc, true);
        let text = doc.to_string();
        assert!(text.contains("# Nấc tự động"), "giữ chú thích:\n{text}");
        let def = ProjectDef::parse("koola", &text, Path::new("/")).unwrap();
        assert_eq!(def.name, "KOOLA");
        assert_eq!(def.repo.as_deref(), Some(Path::new(r"D:\code\koola")));
        assert_eq!(def.base_branch, "develop");
        assert_eq!(def.test_command.as_deref(), Some("pnpm test"));
        assert_eq!(def.setup_command, None);
        assert_eq!(def.copy_files, vec![".env"]);
        assert_eq!(def.autonomy, 2);
        assert!(!def.trust_repo_guidance, "khoá trust_repo_guidance được ghi vào TOML");
        assert_eq!(def.teams, vec!["coding", "bao-cao"]);
        assert_eq!(def.default_team(), "coding");
    }

    #[test]
    fn repo_less_template_skips_repo_keys() {
        let mut doc: DocumentMut = TEMPLATE_NO_REPO.parse().unwrap();
        input(&["bao-cao"]).apply(&mut doc, false);
        let text = doc.to_string();
        assert!(!text.contains("base_branch") && !text.contains("copy_files"), "{text}");
        let def = ProjectDef::parse("koola", &text, Path::new("/")).unwrap();
        assert!(def.repo.is_none() && def.copy_files.is_empty());
        assert_eq!(def.teams, vec!["bao-cao"]);
    }
}
