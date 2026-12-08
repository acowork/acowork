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

    // ── read side: a regression here is a file-disclosure bug ──────────

    #[test]
    fn read_guard_allows_a_file_inside_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("assets/nested")).unwrap();
        std::fs::write(tmp.path().join("assets/nested/logo.png"), b"x").unwrap();

        let resolved = resolve_within(tmp.path(), "assets/nested/logo.png").unwrap();
        assert!(resolved.ends_with("logo.png"));
        assert!(resolved.starts_with(std::fs::canonicalize(tmp.path()).unwrap()));
    }

    #[test]
    fn read_guard_refuses_traversal_out_of_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("inside.txt"), b"x").unwrap();
        // The file exists, but it is the sibling of the root.
        let outside = tmp.path().parent().unwrap().join("outside.txt");
        let _ = std::fs::write(&outside, b"secret");
        let err = resolve_within(tmp.path(), "../outside.txt").unwrap_err();
        assert!(
            err.contains("escapes") || err.contains("not found"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn read_guard_refuses_an_absolute_path_and_an_empty_one() {
        let tmp = tempfile::tempdir().unwrap();
        // Built from the tempdir so it is absolute on every platform
        // (`/etc/passwd` is NOT absolute to `Path` on Windows).
        let absolute = tmp.path().join("inside.txt");
        std::fs::write(&absolute, b"x").unwrap();
        assert!(
            resolve_within(tmp.path(), &absolute.to_string_lossy())
                .unwrap_err()
                .contains("relative"),
            "an absolute path must be refused by name, not resolved"
        );
        assert!(
            resolve_within(tmp.path(), "   ")
                .unwrap_err()
                .contains("Missing")
        );
    }

    #[test]
    fn read_guard_reports_a_missing_file_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let err = resolve_within(tmp.path(), "nope.txt").unwrap_err();
        assert!(err.contains("nope.txt"), "{err}");
    }

    /// A symlink is the one traversal a component check cannot see: it
    /// names an innocent path and points elsewhere. Canonicalization is
    /// what catches it, so this is the assertion that keeps that true.
    #[cfg(unix)]
    #[test]
    fn read_guard_refuses_a_symlink_pointing_outside_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("pkg");
        std::fs::create_dir_all(&root).unwrap();
        let outside = tmp.path().join("secret.txt");
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link.txt")).unwrap();

        let err = resolve_within(&root, "link.txt").unwrap_err();
        assert!(err.contains("escapes"), "{err}");
    }

    // ── write side: the target need not exist yet ─────────────────────

    #[test]
    fn write_guard_creates_the_parent_and_resolves_a_new_file() {
        let tmp = tempfile::tempdir().unwrap();
        let resolved = resolve_for_write(tmp.path(), "avatars/new/deep/logo.png").unwrap();
        assert!(resolved.ends_with("logo.png"));
        assert!(resolved.parent().unwrap().is_dir(), "parent created");
    }

    #[test]
    fn write_guard_refuses_a_parent_component_up_front() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("assets")).unwrap();
        // Harmless in effect, but it hides intent — refused by name.
        let err = resolve_for_write(tmp.path(), "assets/../assets/x.png").unwrap_err();
        assert!(err.contains("'..'"), "{err}");
    }

    #[test]
    fn write_guard_refuses_an_absolute_path_and_an_empty_one() {
        let tmp = tempfile::tempdir().unwrap();
        let absolute = tmp.path().join("x.png");
        assert!(
            resolve_for_write(tmp.path(), &absolute.to_string_lossy())
                .unwrap_err()
                .contains("relative")
        );
        assert!(
            resolve_for_write(tmp.path(), "")
                .unwrap_err()
                .contains("Missing")
        );
    }

    #[test]
    fn write_guard_fails_when_the_root_does_not_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("not-there");
        let err = resolve_for_write(&missing, "x.png").unwrap_err();
        assert!(err.contains("unavailable"), "{err}");
    }
}
