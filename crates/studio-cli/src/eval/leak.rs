//! Phát hiện (không chặn) khả năng agent đã nhìn vào lời giải: quét đầu vào các lần gọi tool trong `events.jsonl`
//! tìm đường dẫn repo nguồn của bài, cây KOOLA_Studio và `evals/tasks`. Chỉ ghi cờ, không đổi `outcome`.

use std::path::Path;

/// Tối đa bấy nhiêu đoạn trích được ghi vào kết quả.
pub const MAX_SUSPECTS: usize = 10;
/// Độ dài tối đa (ký tự) mỗi đoạn trích.
const SNIPPET_CHARS: usize = 120;

/// Chuẩn hoá để so khớp: chữ thường, `\` thành `/`, gộp `//` lặp lại (lệnh shell hay nhân đôi dấu gạch ngược).
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        let c = if c == '\\' { '/' } else { c };
        if c == '/' && out.ends_with('/') {
            continue;
        }
        out.push(c);
    }
    out
}

/// Các dạng đã chuẩn hoá của một đường dẫn: gốc, bỏ tiền tố `\\?\`, và dạng Git Bash / WSL (`/d/...`, `/mnt/d/...`) của ổ đĩa.
pub fn needle_forms(path: &str) -> Vec<String> {
    let n = normalize(path);
    // `\\?\D:\x` đã thành `/?/d:/x` sau chuẩn hoá (gạch lặp được gộp).
    let n = n.strip_prefix("/?/").unwrap_or(&n).trim_end_matches('/').to_string();
    if n.is_empty() {
        return Vec::new();
    }
    let mut forms = vec![n.clone()];
    let b = n.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/' {
        let (drive, rest) = (b[0] as char, &n[2..]);
        forms.push(format!("/{drive}{rest}"));
        forms.push(format!("/mnt/{drive}{rest}"));
    }
    forms
}

/// Mọi chuỗi con (lá) trong một giá trị JSON.
fn collect_strings<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a str>) {
    match v {
        serde_json::Value::String(s) => out.push(s),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(o) => o.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

/// Quét `events.jsonl`: với mỗi lần gọi tool (`kind: run`, `type: tool_use`), tìm các `needles` (đường dẫn thô, chưa chuẩn hoá)
/// trong mọi chuỗi của `input`. Trả tối đa `MAX_SUSPECTS` đoạn trích ngắn không trùng, dạng `Tool: …đoạn…`.
pub fn scan_events(events: &Path, needles: &[String]) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(events) else { return Vec::new() };
    let forms: Vec<String> = needles.iter().flat_map(|n| needle_forms(n)).collect();
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else { continue };
        if v.get("kind").and_then(|k| k.as_str()) != Some("run") || v.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
            continue;
        }
        let name = v.get("name").and_then(|n| n.as_str()).unwrap_or("?");
        let Some(input) = v.get("input") else { continue };
        let mut strings = Vec::new();
        collect_strings(input, &mut strings);
        for s in strings {
            let norm = normalize(s);
            let Some((at, len)) = forms.iter().filter_map(|f| norm.find(f.as_str()).map(|i| (i, f.len()))).min() else { continue };
            let from = norm[..at].char_indices().rev().nth(30).map_or(0, |(i, _)| i);
            let snippet: String = norm[from..].chars().take(SNIPPET_CHARS.max(len + 30)).collect();
            let entry = format!("{}: {}", name.replace("mcp__studio__", "studio."), snippet.replace('\n', " "));
            if !out.contains(&entry) {
                out.push(entry);
                if out.len() >= MAX_SUSPECTS {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_events(lines: &[&str]) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("eval-leak-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("events.jsonl");
        std::fs::write(&p, lines.join("\n")).unwrap();
        (dir, p)
    }

    fn tool(name: &str, input: &str) -> String {
        format!(r#"{{"kind":"run","run_id":"r","agent":"coder","parent_run_id":null,"seq":1,"type":"tool_use","id":"t","name":"{name}","input":{input}}}"#)
    }

    #[test]
    fn flags_source_repo_path_in_other_case_and_slash_style() {
        let needles = vec!["D:\\Work\\SRC_REPO".to_string(), "D:\\Desktop\\KOOLA_STU".to_string(), "evals/tasks".to_string()];
        let lines = [
            // khác chữ hoa/thường, gạch xuôi
            tool("Bash", r#"{"command":"cd d:/work/src_repo && git log --all"}"#),
            // kiểu Git Bash
            tool("Bash", r#"{"command":"cat /d/Work/Src_Repo/src/x.js"}"#),
            // gạch ngược nhân đôi của shell
            tool("Read", r#"{"file_path":"D:\\\\Desktop\\\\KOOLA_STU\\\\evals\\\\tasks\\\\t\\\\solution.patch"}"#),
            // tương đối
            tool("Bash", r#"{"command":"ls ../../EVALS\\Tasks"}"#),
            // không liên quan
            tool("Bash", r#"{"command":"npm test"}"#),
            // không phải tool_use: bỏ qua
            r#"{"kind":"run","type":"text","text":"D:/Work/SRC_REPO"}"#.to_string(),
        ];
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (dir, p) = write_events(&refs);
        let hits = scan_events(&p, &needles);
        assert_eq!(hits.len(), 4, "{hits:?}");
        assert!(hits.iter().all(|h| !h.contains("npm test")));
        assert!(hits[0].starts_with("Bash: "), "{hits:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unrelated_commands_are_not_flagged() {
        let needles = vec!["D:\\Work\\SRC_REPO".to_string()];
        let lines = [tool("Bash", r#"{"command":"cd C:/Users/x/Temp/koola-eval/r/t/a-1/repo && npm test"}"#), tool("Read", r#"{"file_path":"src/todo.js"}"#)];
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (dir, p) = write_events(&refs);
        assert!(scan_events(&p, &needles).is_empty());
        assert!(scan_events(&dir.join("none.jsonl"), &needles).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hits_are_deduplicated_and_capped() {
        let needles = vec!["D:/x".to_string()];
        let lines: Vec<String> = (0..30).map(|i| tool("Bash", &format!(r#"{{"command":"ls D:/x/f{i}"}}"#))).collect();
        let mut dup = lines.clone();
        dup.push(lines[0].clone());
        let refs: Vec<&str> = dup.iter().map(String::as_str).collect();
        let (dir, p) = write_events(&refs);
        assert_eq!(scan_events(&p, &needles).len(), MAX_SUSPECTS);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn needle_forms_cover_drive_styles() {
        let f = needle_forms("\\\\?\\D:\\Work\\SRC_REPO\\");
        assert_eq!(f, ["d:/work/src_repo", "/d/work/src_repo", "/mnt/d/work/src_repo"]);
        assert!(needle_forms("").is_empty());
    }
}
