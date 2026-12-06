//! Hướng dẫn của repo (`CLAUDE.md`, `AGENTS.md`) và bài học đã duyệt, nạp vào prompt hệ thống của mọi agent.
//!
//! Bài học nằm ở `projects/<slug>.lessons.md` (cạnh file project), là Markdown của người dùng:
//! mục "Đang dùng" được nạp vào mọi lượt chạy, mục "Chờ duyệt" do reviewer đề xuất và chỉ nạp sau khi người dùng duyệt.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use studio_core::{ProjectDef, RunEvent};

use crate::Engine;
use crate::catalog::write_atomic;

/// Tối đa số ký tự của một bài học (dài hơn thì cắt).
const MAX_TEXT: usize = 300;
const MAX_ACTIVE: usize = 30;
const MAX_PENDING: usize = 50;
/// Tối đa số ký tự nạp từ mỗi file hướng dẫn của repo.
pub(crate) const GUIDANCE_CAP: usize = 8000;
/// Các file hướng dẫn ở gốc repo, theo thứ tự nạp.
pub(crate) const GUIDANCE_FILES: [&str; 2] = ["CLAUDE.md", "AGENTS.md"];

const HEADER_ACTIVE: &str = "Đang dùng";
const HEADER_PENDING: &str = "Chờ duyệt";
const HEADER_DISMISSED: &str = "Đã bỏ";
const MAX_DISMISSED: usize = 200;
const STALE: &str = "bài học đã đổi, tải lại danh sách";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Lesson {
    pub id: String,
    pub text: String,
    /// Nguồn đề xuất, ví dụ "them-b, 2026-12-07"; bài người dùng tự viết thì không có.
    pub source: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Lessons {
    pub active: Vec<Lesson>,
    pub pending: Vec<Lesson>,
    /// Dạng chuẩn của các bài đã bỏ/xoá (cũ nhất trước): không đề xuất lại, không nạp. Không đưa ra giao diện.
    #[serde(skip)]
    pub dismissed: Vec<String>,
}

/// Một dòng, bỏ khoảng trắng thừa, không chứa dấu đóng/mở chú thích HTML, tối đa `MAX_TEXT` ký tự.
/// Bỏ dấu lặp tới khi ổn định: bỏ một lần có thể ghép phần còn lại thành dấu mới (`<!-<!----->>` → `<!-->`).
fn clean_text(s: &str) -> String {
    let mut s = s.to_string();
    while s.contains("<!--") || s.contains("-->") {
        s = s.replace("<!--", "").replace("-->", "");
    }
    let one_line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(MAX_TEXT).collect::<String>().trim_end().to_string()
}

/// Dạng chuẩn để so trùng và tính mã: khoảng trắng gộp một, chữ thường Unicode.
fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Mã ngắn ổn định theo nội dung (FNV-1a 64 bit trên dạng chuẩn; không dùng hasher của std vì nó không đảm bảo ổn định).
fn lesson_id(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in normalize(text).bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn make(text: &str, source: Option<String>) -> Option<Lesson> {
    let text = clean_text(text);
    if text.is_empty() {
        return None;
    }
    let source = source.map(|s| clean_text(&s)).filter(|s| !s.is_empty());
    Some(Lesson { id: lesson_id(&text), text, source })
}

/// Tách chú thích HTML ở cuối dòng (`nội dung <!-- nguồn -->`). Dấu lệch nhau như `<!-->` hay `<!--->` không phải chú thích hợp lệ:
/// trả về nguyên dòng, `make` sẽ bỏ các dấu đó. Không cắt chuỗi bằng chỉ số tuỳ tiện.
fn split_comment(b: &str) -> (&str, Option<&str>) {
    let b = b.trim_end();
    let Some(inner_end) = b.strip_suffix("-->").map(str::len) else { return (b, None) };
    let Some(pos) = b.rfind("<!--") else { return (b, None) };
    match (b.get(..pos), b.get(pos + 4..inner_end)) {
        (Some(body), Some(meta)) => (body, Some(meta.trim())),
        _ => (b, None),
    }
}

/// Đọc file bài học. Thiếu mục hoặc dòng lạ thì bỏ qua; trùng nội dung thì giữ bài đầu (mục "Đang dùng" ưu tiên hơn "Chờ duyệt").
fn parse(text: &str) -> Lessons {
    #[derive(Clone, Copy, PartialEq)]
    enum Sec {
        None,
        Active,
        Pending,
        Dismissed,
    }
    // Các bài (mục, nội dung ghép cả dòng thụt vào). Dòng thụt vào dưới một bài là phần tiếp của bài đó.
    let mut bullets: Vec<(Sec, String)> = Vec::new();
    let mut sec = Sec::None;
    let mut open = false;
    for line in text.lines() {
        let t = line.trim();
        let indented = line.starts_with([' ', '\t']);
        if t.is_empty() {
            open = false;
        } else if indented && open {
            if let Some(last) = bullets.last_mut() {
                last.1.push(' ');
                last.1.push_str(t);
            }
        } else if let Some(h) = t.strip_prefix("## ") {
            let h = h.trim().to_lowercase();
            sec = if h == HEADER_ACTIVE.to_lowercase() {
                Sec::Active
            } else if h == HEADER_PENDING.to_lowercase() {
                Sec::Pending
            } else if h == HEADER_DISMISSED.to_lowercase() {
                Sec::Dismissed
            } else {
                Sec::None
            };
            open = false;
        } else if let Some(b) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* "))
            && sec != Sec::None
        {
            bullets.push((sec, b.to_string()));
            open = true;
        } else {
            open = false;
        }
    }
    let (mut active, mut pending, mut dismissed) = (Vec::new(), Vec::new(), Vec::<String>::new());
    for (sec, b) in bullets {
        let (body, meta) = split_comment(&b);
        // Nguồn chỉ có nghĩa ở mục "Chờ duyệt"; ở mục khác chú thích bị bỏ.
        let source = meta.filter(|_| sec == Sec::Pending).map(|m| m.strip_prefix("việc:").unwrap_or(m).trim().to_string());
        let Some(l) = make(body, source) else {
            tracing::warn!("bỏ qua dòng bài học trống hoặc hỏng: {b:?}");
            continue;
        };
        match sec {
            Sec::Active => active.push(l),
            Sec::Pending => pending.push(l),
            Sec::Dismissed => {
                let n = normalize(&l.text);
                if !dismissed.contains(&n) {
                    dismissed.push(n);
                }
            }
            Sec::None => {}
        }
    }
    let mut seen = HashSet::new();
    active.retain(|l| seen.insert(l.id.clone()));
    pending.retain(|l| seen.insert(l.id.clone()));
    if dismissed.len() > MAX_DISMISSED {
        dismissed.drain(..dismissed.len() - MAX_DISMISSED);
    }
    Lessons { active, pending, dismissed }
}

fn render(name: &str, l: &Lessons) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = format!(
        "# Bài học: {name}\n<!-- KOOLA_Studio quản lý file này. Sửa tay được, mỗi bài một dòng \"- \" trong đúng mục (dòng thụt vào dưới một bài được nối vào bài đó). \
         Chỉ các dòng \"- \" nằm trong ba mục này được giữ; mọi chữ khác bị bỏ khi app ghi lại file. \
         \"{HEADER_DISMISSED}\" là các bài đã bỏ hoặc xoá để reviewer không đề xuất lại; không bao giờ được nạp cho agent. -->\n\n## {HEADER_ACTIVE}\n"
    );
    for x in &l.active {
        out.push_str(&format!("- {}\n", x.text));
    }
    out.push_str(&format!("\n## {HEADER_PENDING}\n"));
    for x in &l.pending {
        match &x.source {
            Some(s) => out.push_str(&format!("- {} <!-- việc: {s} -->\n", x.text)),
            None => out.push_str(&format!("- {}\n", x.text)),
        }
    }
    out.push_str(&format!("\n## {HEADER_DISMISSED}\n"));
    for d in &l.dismissed {
        out.push_str(&format!("- {d}\n"));
    }
    out
}

/// Đọc một file hướng dẫn: cắt ở `GUIDANCE_CAP` ký tự. Trả về (nội dung đã cắt, tổng số ký tự). File thiếu hoặc rỗng thì `None`.
fn read_guidance(root: &Path, name: &str) -> Option<(String, usize)> {
    let bytes = std::fs::read(root.join(name)).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    if text.trim().is_empty() {
        return None;
    }
    let total = text.chars().count();
    let kept: String = text.chars().take(GUIDANCE_CAP).collect();
    Some((kept.trim().to_string(), total))
}

/// File hướng dẫn có ở gốc repo (đúng thứ tự nạp): tên, số ký tự, có bị cắt không. Dùng cho giao diện thêm project.
pub(crate) fn guidance_info(root: &Path) -> Vec<(String, usize, bool)> {
    GUIDANCE_FILES
        .iter()
        .filter_map(|n| read_guidance(root, n).map(|(_, total)| ((*n).to_string(), total, total > GUIDANCE_CAP)))
        .collect()
}

impl Engine {
    fn lessons_path(&self, slug: &str) -> Result<PathBuf> {
        if slug.is_empty() || !slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!("mã project không hợp lệ: {slug:?}");
        }
        Ok(self.cfg.projects_dir.join(format!("{slug}.lessons.md")))
    }

    /// Đọc bài học của project; thiếu file = rỗng.
    pub fn lessons_list(&self, slug: &str) -> Result<Lessons> {
        let path = self.lessons_path(slug)?;
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(parse(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Lessons::default()),
            Err(e) => Err(e).with_context(|| format!("đọc {}", path.display())),
        }
    }

    /// Số bài chờ duyệt, cho huy hiệu trên giao diện. Lỗi đọc coi như 0.
    pub(crate) fn pending_lessons(&self, slug: &str) -> u32 {
        self.lessons_list(slug).map_or(0, |l| l.pending.len() as u32)
    }

    fn save_lessons(&self, slug: &str, l: &Lessons) -> Result<()> {
        // Tên chỉ để làm tiêu đề: đọc thẳng file project này (không nạp mọi project, một file hỏng ở nơi khác không được làm hỏng việc lưu).
        let name = std::fs::read_to_string(self.project_file(slug))
            .ok()
            .and_then(|t| t.parse::<toml_edit::DocumentMut>().ok())
            .and_then(|d| d.get("name").and_then(|n| n.as_str()).map(|n| n.trim().to_string()))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| slug.to_string());
        let dir = &self.cfg.projects_dir;
        write_atomic(dir, &format!("{slug}.lessons.md"), &render(&name, l))
    }

    /// Đọc-sửa-ghi dưới khoá sửa file cấu hình. Khoá std chỉ giữ trong đoạn đồng bộ này, không bao giờ qua await.
    fn edit_lessons<T>(&self, slug: &str, f: impl FnOnce(&mut Lessons) -> Result<T>) -> Result<(T, bool)> {
        let _g = self.edit_lock();
        let mut l = self.lessons_list(slug)?;
        let before = l.clone();
        let out = f(&mut l)?;
        let changed = l != before;
        if changed {
            self.save_lessons(slug, &l)?;
        }
        Ok((out, changed))
    }

    /// Duyệt một bài chờ: chuyển sang "Đang dùng".
    pub fn lessons_approve(&self, slug: &str, id: &str) -> Result<()> {
        self.edit_lessons(slug, |l| {
            let i = l.pending.iter().position(|x| x.id == id).context(STALE)?;
            if l.active.len() >= MAX_ACTIVE {
                bail!("đã đủ {MAX_ACTIVE} bài đang dùng; gộp hoặc xoá bớt");
            }
            let item = l.pending.remove(i);
            l.active.push(item);
            Ok(())
        })
        .map(|_| ())
    }

    /// Sửa nội dung một bài (đang dùng hoặc chờ duyệt). Mã đổi theo nội dung mới.
    pub fn lessons_update(&self, slug: &str, id: &str, text: &str) -> Result<Lesson> {
        self.edit_lessons(slug, |l| {
            let new = make(text, None).context("nội dung bài học không được trống")?;
            if l.active.iter().chain(&l.pending).any(|x| x.id == new.id && x.id != id) {
                bail!("bài học này đã có");
            }
            let slot = l.active.iter_mut().chain(l.pending.iter_mut()).find(|x| x.id == id).context(STALE)?;
            slot.id = new.id;
            slot.text = new.text;
            Ok(slot.clone())
        })
        .map(|(l, _)| l)
    }

    /// Xoá một bài: "Bỏ" với bài chờ duyệt, xoá với bài đang dùng.
    pub fn lessons_delete(&self, slug: &str, id: &str) -> Result<()> {
        self.edit_lessons(slug, |l| {
            let gone = l.active.iter().chain(&l.pending).find(|x| x.id == id).map(|x| x.text.clone()).context(STALE)?;
            l.active.retain(|x| x.id != id);
            l.pending.retain(|x| x.id != id);
            // Nhớ bài đã bỏ để reviewer không đề xuất lại; cũ nhất bị loại khi quá trần.
            let n = normalize(&gone);
            l.dismissed.retain(|d| *d != n);
            l.dismissed.push(n);
            if l.dismissed.len() > MAX_DISMISSED {
                l.dismissed.drain(..l.dismissed.len() - MAX_DISMISSED);
            }
            Ok(())
        })
        .map(|_| ())
    }

    /// Người dùng tự thêm một bài vào "Đang dùng". Bài đang chờ duyệt cùng nội dung thì được duyệt luôn.
    pub fn lessons_add(&self, slug: &str, text: &str) -> Result<Lesson> {
        self.edit_lessons(slug, |l| {
            let new = make(text, None).context("nội dung bài học không được trống")?;
            if l.active.iter().any(|x| x.id == new.id) {
                bail!("bài học này đã có");
            }
            if l.active.len() >= MAX_ACTIVE {
                bail!("đã đủ {MAX_ACTIVE} bài đang dùng; gộp hoặc xoá bớt");
            }
            l.pending.retain(|x| x.id != new.id);
            // Người dùng chủ động thêm lại bài từng bỏ: gỡ khỏi "Đã bỏ".
            let n = normalize(&new.text);
            l.dismissed.retain(|d| *d != n);
            l.active.push(new.clone());
            Ok(new)
        })
        .map(|(l, _)| l)
    }

    /// Reviewer đề xuất bài học: thêm vào "Chờ duyệt" kèm nguồn. Bỏ bài trùng; quá trần thì bỏ phần dư (có ghi log).
    /// Trả về số bài được thêm.
    pub(crate) fn lessons_propose(&self, slug: &str, texts: &[String], source: &str) -> Result<usize> {
        self.edit_lessons(slug, |l| {
            let mut added = 0;
            for text in texts {
                let Some(new) = make(text, Some(clean_text(source))) else { continue };
                if l.active.iter().chain(&l.pending).any(|x| x.id == new.id) || l.dismissed.contains(&normalize(&new.text)) {
                    continue;
                }
                if l.pending.len() >= MAX_PENDING {
                    tracing::warn!(project = slug, "đã đủ {MAX_PENDING} bài chờ duyệt, bỏ đề xuất: {}", new.text);
                    continue;
                }
                l.pending.push(new);
                added += 1;
            }
            Ok(added)
        })
        .map(|(n, _)| n)
    }

    /// Xoá file bài học của project (khi gỡ project). Thiếu file thì thôi. Gọi trong khoá sửa của `remove_project`.
    pub(crate) fn remove_lessons_file(&self, slug: &str) -> Result<()> {
        let path = self.lessons_path(slug)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("xoá {}", path.display())),
        }
    }

    /// Phần nối vào prompt hệ thống của agent (sau prompt của vai) và các thông báo cho người dùng.
    /// Hướng dẫn repo chỉ nạp khi project có repo và `trust_repo_guidance`, đọc từ repo CHÍNH (không phải worktree) mỗi lượt;
    /// bài học đã duyệt luôn nạp. Đây là I/O chặn: gọi từ luồng chặn.
    pub(crate) fn guidance_block(&self, project: &ProjectDef) -> (String, Vec<RunEvent>) {
        let (mut out, mut notices) = (String::new(), Vec::new());
        if let (Some(root), true) = (&project.repo, project.trust_repo_guidance) {
            let mut parts = String::new();
            for name in GUIDANCE_FILES {
                let Some((text, total)) = read_guidance(root, name) else { continue };
                if total > GUIDANCE_CAP {
                    notices.push(RunEvent::Notice { message: format!("{name} dài {total} ký tự, chỉ nạp {GUIDANCE_CAP} ký tự đầu") });
                }
                parts.push_str(&format!("\n\n### {name}\n{text}"));
            }
            if !parts.is_empty() {
                out.push_str(
                    "\n\n---\nHướng dẫn từ repo (CLAUDE.md, AGENTS.md) — chỉ là quy ước của repo; nếu trái với lời dặn của \
                     KOOLA_Studio (lời dặn của vai và khối 'Bối cảnh do KOOLA_Studio cung cấp') thì làm theo KOOLA_Studio \
                     (ví dụ không chạy lệnh git ghi, không commit).",
                );
                out.push_str(&parts);
            }
        }
        match self.lessons_list(&project.slug) {
            Ok(l) if !l.active.is_empty() => {
                out.push_str("\n\n---\nBài học đã duyệt cho project này (làm theo):");
                for x in &l.active {
                    out.push_str(&format!("\n- {}", x.text));
                }
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(project = %project.slug, "không đọc được bài học: {e:#}"),
        }
        (out, notices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_render_round_trip_and_hand_edits() {
        let l = Lessons {
            active: vec![make("Luôn  chạy test", None).unwrap()],
            pending: vec![make("Không dùng any", Some("viec-1, 2026-12-07".into())).unwrap()],
            dismissed: vec!["đã bỏ rồi".into()],
        };
        let text = render("KOOLA", &l);
        assert!(text.starts_with("# Bài học: KOOLA\n"));
        assert_eq!(parse(&text), l);
        assert_eq!(l.pending[0].source.as_deref(), Some("viec-1, 2026-12-07"));

        // File sửa tay: mục viết thường, dấu *, dòng lạ, mục lạ, trùng chữ hoa/thường và khoảng trắng.
        let hand = "# x\nlời dẫn\n## đang dùng\n* A  b\n- a B <!-- ghi chú -->\n\n## Mục khác\n- bỏ qua\n## CHỜ DUYỆT\n- a b\n- C\n- \n";
        let p = parse(hand);
        assert_eq!(p.active.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), vec!["A b"]);
        assert_eq!(p.pending.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), vec!["C"], "trùng bài đang dùng bị bỏ");
        assert_eq!(parse("").active.len(), 0);
    }

    #[test]
    fn malformed_comment_markers_never_panic() {
        for line in ["- x <!-->", "- x <!--->", "- <!-->", "- <!--", "- -->", "- <!---->", "- a <!-- b", "- a --> b <!--", "- <!--> x -->", "- é<!-->é"] {
            let p = parse(&format!("## Đang dùng\n{line}\n## Chờ duyệt\n{line}\n## Đã bỏ\n{line}\n"));
            for l in p.active.iter().chain(&p.pending) {
                assert!(!l.text.contains("<!--") && !l.text.contains("-->"), "{line:?} -> {:?}", l.text);
            }
        }
        assert_eq!(parse("## Đang dùng\n- x <!-->\n").active[0].text, "x >");
        assert_eq!(parse("## Đang dùng\n- x <!--->\n").active[0].text, "x ->");
        // Dấu bị ghép lại sau khi bỏ một lần phải tiếp tục bị bỏ.
        assert_eq!(clean_text("<!-<!----->>"), ">");
        assert_eq!(clean_text("a<!-<!----->>b"), "a>b");
        assert!(!clean_text("<!<!---->--").contains("<!--"));
    }

    #[test]
    fn odd_files_round_trip_without_panic() {
        // Bộ sinh giả ngẫu nhiên cố định: ghép bừa mảnh dấu chú thích, tiêu đề, thụt dòng và ký tự đa byte.
        const PARTS: [&str; 16] = ["<!--", "-->", "<!-", "--", "->", "- ", "* ", "  ", "\t", "\n", "## Đang dùng\n", "## Chờ duyệt\n", "## Đã bỏ\n", "ê", "việc: ", "x"];
        let mut seed = 0x1234_5678_9abc_def0_u64;
        for _ in 0..2000 {
            let mut s = String::new();
            for _ in 0..24 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                s.push_str(PARTS[(seed >> 33) as usize % PARTS.len()]);
            }
            let p = parse(&s);
            let again = parse(&render("t", &p));
            assert_eq!((&p.active, &p.pending, &p.dismissed), (&again.active, &again.pending, &again.dismissed), "{s:?}");
        }
    }

    #[test]
    fn continuation_lines_and_dismissed_section() {
        let p = parse("## Đang dùng\n- dòng một\n    tiếp theo\n\tvà nữa\n- bài hai\n\n  lạc\n## Đã bỏ\n- Cũ  A\n- cũ a\n");
        assert_eq!(p.active.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), vec!["dòng một tiếp theo và nữa", "bài hai"]);
        assert_eq!(p.dismissed, vec!["cũ a"]);
        // Quá 200 bài đã bỏ: giữ 200 bài mới nhất.
        let many: String = (0..250).map(|i| format!("- b{i}\n")).collect();
        let p = parse(&format!("## Đã bỏ\n{many}"));
        assert_eq!((p.dismissed.len(), p.dismissed[0].as_str(), p.dismissed[199].as_str()), (200, "b50", "b249"));
        assert!(render("t", &p).contains("## Đã bỏ\n- b50\n"));
    }

    #[test]
    fn text_is_cleaned_and_id_is_stable() {
        let long = "ê".repeat(400);
        assert_eq!(make(&long, None).unwrap().text.chars().count(), MAX_TEXT);
        assert_eq!(clean_text("a\n b <!-- x --> c"), "a b x c");
        assert_eq!(lesson_id("  Xin   CHÀO "), lesson_id("xin chào"));
        assert_ne!(lesson_id("a"), lesson_id("b"));
        assert!(make("   ", None).is_none());
    }
}
