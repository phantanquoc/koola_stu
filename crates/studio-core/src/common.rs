//! Hàm dùng chung cho `project.rs` và `template.rs`.

use std::path::Path;

pub(crate) fn default_autonomy() -> u8 {
    1
}

pub(crate) fn default_base_branch() -> String {
    "main".into()
}

pub(crate) fn default_rounds() -> u32 {
    3
}

/// Slug hợp lệ: không rỗng, chỉ chữ, số, '-' và '_'.
pub(crate) fn valid_slug(slug: &str) -> bool {
    !slug.is_empty() && slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Đường dẫn tương đối, không rỗng, chỉ gồm tên thường (không `..`, không gốc ổ đĩa).
/// Từ chối cả `:` để `C:x` hay luồng phụ NTFS không lọt qua khi chạy trên Unix.
pub(crate) fn is_inside_relative(p: &str) -> bool {
    use std::path::Component;
    let path = Path::new(p);
    !p.is_empty()
        && !p.starts_with(['/', '\\'])
        && !p.contains(':')
        && path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        && path.components().any(|c| matches!(c, Component::Normal(_)))
}
