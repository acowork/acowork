//! Directory-listing data model (ADR-055 L7-1).
//!
//! The wire shape mirrors the Gateway's `FsBrowseResponse` exactly
//! (camelCase JSON) so the Desktop picker is agnostic to whether the
//! listing came from the Gateway machine or a remote node. Pure data:
//! reading the directory is somebody else's job.

use serde::Serialize;

/// A single entry in a directory listing.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsBrowseEntry {
    pub name: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children_count: Option<usize>,
}

/// Response for filesystem browsing.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsBrowseResponse {
    pub path: String,
    pub entries: Vec<FsBrowseEntry>,
}

/// The `type` discriminator of a directory row.
pub const ENTRY_DIRECTORY: &str = "directory";
/// The `type` discriminator of a file row.
pub const ENTRY_FILE: &str = "file";

/// Whether a listing row is hidden by default: a dot-prefixed name.
pub fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// Normalize a path for the wire: forward slashes, and no Windows
/// extended-length prefix (the Desktop picker compares path strings).
pub fn normalize_path(path: &str) -> String {
    path.strip_prefix(r"\\?\").unwrap_or(path).replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_is_a_dot_prefix() {
        assert!(is_hidden(".git"));
        assert!(!is_hidden("git"));
        assert!(!is_hidden("a.hidden"));
    }

    #[test]
    fn normalization_strips_the_extended_prefix_and_flips_separators() {
        assert_eq!(normalize_path(r"\\?\C:\Users\a"), "C:/Users/a");
        assert_eq!(normalize_path(r"C:\Users\a"), "C:/Users/a");
        assert_eq!(normalize_path("/tmp/a"), "/tmp/a");
    }

    /// The camelCase field names are the Desktop contract.
    #[test]
    fn entry_serializes_to_the_gateway_shape() {
        let entry = FsBrowseEntry {
            name: "sub".to_string(),
            entry_type: ENTRY_DIRECTORY.to_string(),
            path: "/tmp/sub".to_string(),
            size: None,
            children_count: Some(2),
        };
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json["type"], "directory");
        assert_eq!(json["childrenCount"], 2);
        assert!(json.get("size").is_none(), "None size stays absent");
    }
}
