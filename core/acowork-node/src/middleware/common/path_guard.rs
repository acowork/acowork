//! Path guards shared by every capability that accepts a caller-supplied
//! path.
//!
//! Reusable middleware: it answers one structural question and owns no
//! policy about which roots are allowed — that belongs to the capability.

use std::path::{Path, PathBuf};

/// Whether a path contains a `..` component (traversal).
///
/// Component-based, not substring-based: a name like `a..b` is legal,
/// while `a/../b` is not.
pub fn has_parent_traversal(path: &str) -> bool {
    std::path::Path::new(path)
        .components()
        .any(|c| c == std::path::Component::ParentDir)
}

/// Canonicalize `{root}/{relative}` and refuse anything that escapes the
/// root (`../../etc/passwd`). Canonicalization also resolves symlinks, so
/// a link pointing outside is refused too. The target must exist.
///
/// This is the read-side guard: a regression here is a file-disclosure bug.
pub fn resolve_within(root: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.trim().is_empty() {
        return Err("Missing 'path' parameter".to_string());
    }
    if Path::new(relative).is_absolute() {
        return Err("Path must be relative to the package directory".to_string());
    }
    let canonical_root =
        std::fs::canonicalize(root).map_err(|e| format!("Package directory unavailable: {e}"))?;
    let canonical = std::fs::canonicalize(canonical_root.join(relative))
        .map_err(|_| format!("File not found: {relative}"))?;
    if !canonical.starts_with(&canonical_root) {
        return Err(format!("Path escapes the package directory: {relative}"));
    }
    Ok(canonical)
}

/// Resolve a *write* target: create the destination directory, then
/// canonicalize it and refuse anything outside the root.
///
/// Unlike [`resolve_within`] the target file need not exist yet, so the
/// guard canonicalizes the parent. A `..` component is rejected up front as
/// well: the canonicalize check alone would let `assets/../assets/x.png`
/// through, which is harmless but hides intent.
pub fn resolve_for_write(root: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.trim().is_empty() {
        return Err("Missing 'path' parameter".to_string());
    }
    if Path::new(relative).is_absolute() {
        return Err("Path must be relative to the package directory".to_string());
    }
    if has_parent_traversal(relative) {
        return Err("Path must not contain '..'".to_string());
    }

    let canonical_root =
        std::fs::canonicalize(root).map_err(|e| format!("Package directory unavailable: {e}"))?;
    let target = canonical_root.join(relative);
    let parent = target
        .parent()
        .ok_or_else(|| "Path has no parent directory".to_string())?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    let canonical_parent = std::fs::canonicalize(parent)
        .map_err(|e| format!("Failed to resolve {}: {e}", parent.display()))?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(format!("Path escapes the package directory: {relative}"));
    }
    let file_name = target
        .file_name()
        .ok_or_else(|| "Path has no file name".to_string())?;
    Ok(canonical_parent.join(file_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traversal_is_a_component_not_a_substring() {
        assert!(has_parent_traversal("/tmp/../etc"));
        assert!(has_parent_traversal(".."));
        assert!(!has_parent_traversal("/tmp/a..b"));
        assert!(!has_parent_traversal("/tmp/..."));
    }
}
