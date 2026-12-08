//! Path guards shared by every capability that accepts a caller-supplied
//! path.
//!
//! Reusable middleware: it answers one structural question and owns no
//! policy about which roots are allowed — that belongs to the capability.

/// Whether a path contains a `..` component (traversal).
///
/// Component-based, not substring-based: a name like `a..b` is legal,
/// while `a/../b` is not.
pub fn has_parent_traversal(path: &str) -> bool {
    std::path::Path::new(path)
        .components()
        .any(|c| c == std::path::Component::ParentDir)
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
