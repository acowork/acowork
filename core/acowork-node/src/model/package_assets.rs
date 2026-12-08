//! Package asset data model (ADR-009 §5, ADR-073).
//!
//! What counts as a package avatar asset, the order the picker shows them
//! in, and the two manifest avatar fields' value rules. Pure: reading the
//! directory and writing the manifest belong to the capability.

use std::path::Path;

use acowork_core::avatar::has_avatar_extension;

/// Whether a file name is one of the package's custom avatar images
/// (`avatar*.{png,jpg,jpeg,gif,webp,svg}`, case-insensitive).
pub fn is_avatar_asset(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("avatar") && has_avatar_extension(&lower)
}

/// Sort key of an avatar asset: `avatar.*` sorts before `avatar-NN.*`,
/// then numerically — the same order the picker showed when the Runtime
/// served this listing.
pub fn avatar_sort_key(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let stem = Path::new(&lower).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if stem == "avatar" {
        None
    } else {
        stem.strip_prefix("avatar-").and_then(|n| n.parse::<u32>().ok())
    }
}

/// Order two avatar assets by [`avatar_sort_key`].
pub fn compare_avatar_assets(a: Option<u32>, b: Option<u32>) -> std::cmp::Ordering {
    match (a, b) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(a_n), Some(b_n)) => a_n.cmp(&b_n),
    }
}

/// The MIME type an asset is served as, by extension.
pub fn image_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// A manifest field patch: `None` = leave the field alone, `Some(None)` =
/// clear it, `Some(Some(v))` = set it. Empty/whitespace counts as clear.
///
/// An absent field and an explicit JSON `null` are indistinguishable here,
/// and both mean "leave unchanged" — that is what the Desktop client sends.
pub fn clearable(value: &Option<String>) -> Option<Option<String>> {
    value.as_deref().map(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
    })
}

/// Sanity-check a builtin avatar id: `icon-NN` or a bare `1`..=`99`.
pub fn is_plausible_builtin_avatar_id(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let digits = lower.strip_prefix("icon-").unwrap_or(&lower);
    digits.parse::<u32>().is_ok_and(|n| (1..=99).contains(&n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_avatar_stems_with_image_extensions_qualify() {
        assert!(is_avatar_asset("avatar.png"));
        assert!(is_avatar_asset("Avatar-02.JPG"));
        assert!(!is_avatar_asset("avatar.txt"));
        assert!(!is_avatar_asset("icon.png"));
    }

    /// `avatar.*` first, then `avatar-NN.*` numerically — not lexically,
    /// or `avatar-10` would sort before `avatar-2`.
    #[test]
    fn the_base_avatar_sorts_first_and_the_rest_numerically() {
        let mut names = vec!["avatar-10.png", "avatar.png", "avatar-2.png"];
        names.sort_by(|a, b| compare_avatar_assets(avatar_sort_key(a), avatar_sort_key(b)));
        assert_eq!(names, vec!["avatar.png", "avatar-2.png", "avatar-10.png"]);
    }

    #[test]
    fn content_type_follows_the_extension() {
        assert_eq!(image_content_type(Path::new("a.PNG")), "image/png");
        assert_eq!(image_content_type(Path::new("a.jpeg")), "image/jpeg");
        assert_eq!(image_content_type(Path::new("a.svg")), "image/svg+xml");
        assert_eq!(image_content_type(Path::new("a.bin")), "application/octet-stream");
    }

    #[test]
    fn absent_keeps_empty_clears_and_a_value_is_trimmed() {
        assert_eq!(clearable(&None), None);
        assert_eq!(clearable(&Some("  ".into())), Some(None));
        assert_eq!(clearable(&Some(" x ".into())), Some(Some("x".into())));
    }

    #[test]
    fn builtin_ids_are_icon_nn_or_one_to_ninety_nine() {
        for ok in ["icon-01", "7", "99", "ICON-42"] {
            assert!(is_plausible_builtin_avatar_id(ok), "{ok}");
        }
        for bad in ["icon-0", "0", "100", "cat", ""] {
            assert!(!is_plausible_builtin_avatar_id(bad), "{bad}");
        }
    }
}
