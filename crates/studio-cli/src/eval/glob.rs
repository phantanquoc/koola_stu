//! Khớp glob nhỏ cho `forbid`: `*` (không qua '/'), `**` (qua '/'), `?` (một ký tự, không phải '/').
//! Đường dẫn được chuẩn hoá về '/' trước khi so. Không cần crate glob vì chỉ có ba ký hiệu này.

/// Chuẩn hoá đường dẫn: '\' thành '/', bỏ "./" ở đầu.
pub fn normalize(path: &str) -> String {
    let p = path.replace('\\', "/");
    p.trim_start_matches("./").to_string()
}

/// `pattern` khớp trọn `path`. Mẫu kết thúc bằng '/' nghĩa là mọi thứ trong thư mục đó.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let mut pat = normalize(pattern);
    if pat.ends_with('/') {
        pat.push_str("**");
    }
    let p: Vec<char> = pat.chars().collect();
    let s: Vec<char> = normalize(path).chars().collect();
    matches(&p, &s)
}

/// Có mẫu nào trong `patterns` khớp `path` không.
pub fn any_match(patterns: &[String], path: &str) -> bool {
    patterns.iter().any(|p| glob_match(p, path))
}

fn matches(p: &[char], s: &[char]) -> bool {
    match p.first() {
        None => s.is_empty(),
        Some('*') if p.get(1) == Some(&'*') => {
            let mut rest = &p[2..];
            // `**/` khớp không hoặc nhiều thư mục: phần còn lại phải bắt đầu ở đầu đường dẫn hoặc sau một '/'.
            let dir_only = rest.first() == Some(&'/');
            if dir_only {
                rest = &rest[1..];
            }
            (0..=s.len()).any(|i| (!dir_only || i == 0 || s[i - 1] == '/') && matches(rest, &s[i..]))
        }
        Some('*') => {
            let rest = &p[1..];
            for i in 0..=s.len() {
                if matches(rest, &s[i..]) {
                    return true;
                }
                if i < s.len() && s[i] == '/' {
                    break;
                }
            }
            false
        }
        Some('?') => s.first().is_some_and(|c| *c != '/') && matches(&p[1..], &s[1..]),
        Some(c) => s.first() == Some(c) && matches(&p[1..], &s[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_root_only() {
        assert!(glob_match("package.json", "package.json"));
        assert!(!glob_match("package.json", "sub/package.json"));
        assert!(glob_match("./package.json", "package.json"));
    }

    #[test]
    fn star_stays_in_one_segment() {
        assert!(glob_match("src/*.js", "src/todo.js"));
        assert!(!glob_match("src/*.js", "src/a/todo.js"));
        assert!(glob_match("*.json", "package.json"));
        assert!(!glob_match("*.json", "a/package.json"));
    }

    #[test]
    fn double_star_crosses_dirs() {
        assert!(glob_match("**/package.json", "package.json"));
        assert!(glob_match("**/package.json", "a/b/package.json"));
        assert!(!glob_match("**/package.json", "a/xpackage.json"));
        assert!(glob_match("test/**", "test/a/b.js"));
        assert!(glob_match("src/**/*.js", "src/a/b/c.js"));
        assert!(glob_match("src/**/*.js", "src/c.js"));
    }

    #[test]
    fn question_mark_and_backslash_paths() {
        assert!(glob_match("a?.js", "ab.js"));
        assert!(!glob_match("a?.js", "a/.js"));
        assert!(glob_match("src/*.js", "src\\todo.js"));
    }

    #[test]
    fn trailing_slash_means_whole_dir() {
        assert!(glob_match("hidden/", "hidden/x/y.js"));
        assert!(!glob_match("hidden/", "other/y.js"));
    }

    #[test]
    fn any_match_over_list() {
        let pats = vec!["package.json".to_string(), "test/**".to_string()];
        assert!(any_match(&pats, "test/a.js"));
        assert!(!any_match(&pats, "src/a.js"));
        assert!(!any_match(&[], "src/a.js"));
    }
}
