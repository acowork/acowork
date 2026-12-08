//! [`FsBrowseService`] against this machine's filesystem (ADR-055 L7-1).
//!
//! Directory listing only. The enumeration is synchronous `std::fs`, as
//! it was in the handler it replaces — a slow or network drive blocks the
//! calling task. Moving it to `spawn_blocking` is a behaviour change and
//! is deliberately left out of the structural split.

use std::path::Path;

use async_trait::async_trait;

use crate::middleware::common::path_guard::has_parent_traversal;
use crate::model::fs_browse::{
    ENTRY_DIRECTORY, ENTRY_FILE, FsBrowseEntry, FsBrowseResponse, is_hidden, normalize_path,
};
use crate::service::fs_browse::{BrowseRequest, FsBrowseError, FsBrowseService};

/// The node's browsing capability. Stateless: every answer is read from
/// the filesystem at request time.
#[derive(Debug, Default, Clone, Copy)]
pub struct NodeFsBrowseService;

impl NodeFsBrowseService {
    pub fn new() -> Self {
        Self
    }

    /// Count direct children of a directory (excluding hidden ones unless
    /// `show_hidden`); 0 on any error.
    fn count_visible_children(path: &Path, show_hidden: bool) -> usize {
        std::fs::read_dir(path)
            .ok()
            .map(|rd| {
                rd.filter(|e| {
                    e.as_ref()
                        .map(|e| show_hidden || !is_hidden(&e.file_name().to_string_lossy()))
                        .unwrap_or(false)
                })
                .count()
            })
            .unwrap_or(0)
    }

    /// Common root directories shown when browsing "" or "/".
    /// `show_hidden` mirrors the caller's listing flag so the per-row
    /// `childrenCount` stays consistent with what expanding a row shows.
    fn root_entries(show_hidden: bool) -> Vec<FsBrowseEntry> {
        let mut entries = Vec::new();

        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .or_else(|_| {
                std::env::var("HOMEDRIVE")
                    .and_then(|d| std::env::var("HOMEPATH").map(|p| format!("{}{}", d, p)))
            })
            .ok();

        if let Some(home_str) = &home {
            let home_path = Path::new(home_str);
            let name = home_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Home".to_string());
            entries.push(FsBrowseEntry {
                name,
                entry_type: ENTRY_DIRECTORY.to_string(),
                path: normalize_path(home_str),
                size: None,
                children_count: Some(Self::count_visible_children(home_path, show_hidden)),
            });
        }

        #[cfg(unix)]
        {
            let tmp = "/tmp";
            let tmp_path = Path::new(tmp);
            if tmp_path.is_dir() {
                entries.push(FsBrowseEntry {
                    name: "tmp".to_string(),
                    entry_type: ENTRY_DIRECTORY.to_string(),
                    path: tmp.to_string(),
                    size: None,
                    children_count: Some(Self::count_visible_children(tmp_path, show_hidden)),
                });
            }
        }

        // Don't list `/` itself: this is the listing FOR `/`, so `/` is
        // the current path, not a child. Including it made the Desktop
        // `RemoteFolderPicker`'s tree-flatten walker infinite-loop.
        //
        // `/tmp` is already added above; listing it again would emit two
        // entries with the same `path`, which the frontend rejects as a
        // duplicate React key.
        #[cfg(unix)]
        {
            for (label, path) in [("/var", "/var"), ("/opt", "/opt")] {
                let p = Path::new(path);
                if p.is_dir() {
                    entries.push(FsBrowseEntry {
                        name: label.to_string(),
                        entry_type: ENTRY_DIRECTORY.to_string(),
                        path: path.to_string(),
                        size: None,
                        children_count: Some(Self::count_visible_children(p, show_hidden)),
                    });
                }
            }
        }

        #[cfg(windows)]
        {
            for letter in 'A'..='Z' {
                let drive = format!("{}:/", letter);
                let drive_path = Path::new(&drive);
                if drive_path.is_dir() {
                    let children_count = Self::count_visible_children(drive_path, show_hidden);
                    entries.push(FsBrowseEntry {
                        name: format!("{}:", letter),
                        entry_type: ENTRY_DIRECTORY.to_string(),
                        path: drive,
                        size: None,
                        children_count: Some(children_count),
                    });
                }
            }
        }

        entries
    }

    fn list_dir(dir_path: &Path, show_hidden: bool) -> Result<Vec<FsBrowseEntry>, FsBrowseError> {
        let read_dir = std::fs::read_dir(dir_path)
            .map_err(|e| FsBrowseError::ReadFailed(e.to_string()))?;

        let mut dirs: Vec<FsBrowseEntry> = Vec::new();
        let mut files: Vec<FsBrowseEntry> = Vec::new();

        for entry in read_dir {
            let Ok(entry) = entry else { continue };
            let name = entry.file_name().to_string_lossy().to_string();
            if !show_hidden && is_hidden(&name) {
                continue;
            }

            let metadata = entry.metadata().ok();
            let is_dir = metadata.as_ref().is_some_and(|m| m.is_dir());
            let abs_path = normalize_path(&entry.path().to_string_lossy());

            if is_dir {
                dirs.push(FsBrowseEntry {
                    name,
                    entry_type: ENTRY_DIRECTORY.to_string(),
                    path: abs_path,
                    size: None,
                    children_count: Some(Self::count_visible_children(&entry.path(), show_hidden)),
                });
            } else {
                files.push(FsBrowseEntry {
                    name,
                    entry_type: ENTRY_FILE.to_string(),
                    path: abs_path,
                    size: metadata.as_ref().map(|m| m.len()),
                    children_count: None,
                });
            }
        }

        dirs.sort_by_key(|a| a.name.to_lowercase());
        files.sort_by_key(|a| a.name.to_lowercase());
        dirs.append(&mut files);
        Ok(dirs)
    }
}

#[async_trait]
impl FsBrowseService for NodeFsBrowseService {
    async fn browse(&self, req: BrowseRequest) -> Result<FsBrowseResponse, FsBrowseError> {
        let requested_path = req.path.trim();

        if requested_path.is_empty() || requested_path == "/" {
            return Ok(FsBrowseResponse {
                path: requested_path.to_string(),
                entries: Self::root_entries(req.show_hidden),
            });
        }

        if has_parent_traversal(requested_path) {
            return Err(FsBrowseError::Traversal);
        }

        let dir_path = Path::new(requested_path);
        if !dir_path.is_dir() {
            return Err(FsBrowseError::NotADirectory(requested_path.to_string()));
        }

        let entries = Self::list_dir(dir_path, req.show_hidden)?;
        Ok(FsBrowseResponse {
            path: normalize_path(&dir_path.to_string_lossy()),
            entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn fresh_dir(label: &str) -> std::path::PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut p = std::env::temp_dir();
        p.push(format!(
            "acowork-node-fsbrowse-{}-{}-{}-{}",
            label,
            std::process::id(),
            n,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn count_visible_children_excludes_hidden() {
        let dir = fresh_dir("hidden");
        fs::write(dir.join("a.txt"), "x").unwrap();
        fs::write(dir.join("b.txt"), "x").unwrap();
        fs::write(dir.join(".hidden"), "x").unwrap();
        fs::create_dir(dir.join("subdir")).unwrap();

        assert_eq!(
            NodeFsBrowseService::count_visible_children(&dir, false),
            3,
            "expected 3 visible entries"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn count_visible_children_missing_dir_is_zero() {
        let p = fresh_dir("missing");
        let _ = fs::remove_dir_all(&p);
        assert_eq!(NodeFsBrowseService::count_visible_children(&p, false), 0);
    }

    #[test]
    fn count_visible_children_includes_hidden_when_opted_in() {
        // Regression for the `?show_hidden=true` plumbing: default keeps
        // the `.`-prefixed entry out, the opt-in flag brings it back in.
        let dir = fresh_dir("show_hidden");
        fs::write(dir.join("a.txt"), "x").unwrap();
        fs::write(dir.join(".hidden"), "x").unwrap();

        assert_eq!(NodeFsBrowseService::count_visible_children(&dir, false), 1);
        assert_eq!(NodeFsBrowseService::count_visible_children(&dir, true), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_entries_paths_are_unique() {
        // Regression for the macOS crash: `/tmp` was pushed twice, so the
        // Desktop frontend saw two entries with the same `path` and
        // crashed on a duplicate React key.
        let entries = NodeFsBrowseService::root_entries(false);
        let mut seen = std::collections::HashSet::new();
        for entry in &entries {
            assert!(
                seen.insert(entry.path.as_str()),
                "duplicate path in root_entries: {}",
                entry.path
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn root_entries_excludes_self_path() {
        // Regression for the macOS stack overflow: `/` listed as one of
        // its own children made the Desktop tree walker recurse forever.
        for entry in NodeFsBrowseService::root_entries(false) {
            assert_ne!(
                entry.path, "/",
                "root_entries() must not list `/` as its own child"
            );
        }
    }

    fn request(path: &str, show_hidden: bool) -> BrowseRequest {
        BrowseRequest { path: path.to_string(), show_hidden }
    }

    #[tokio::test]
    async fn directories_come_first_and_hidden_entries_stay_out() {
        let dir = fresh_dir("listing");
        fs::create_dir(dir.join("zdir")).unwrap();
        fs::write(dir.join("afile.txt"), "xx").unwrap();
        fs::write(dir.join(".secret"), "x").unwrap();

        let listing = NodeFsBrowseService::new()
            .browse(request(&dir.to_string_lossy(), false))
            .await
            .unwrap();
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["zdir", "afile.txt"]);
        assert_eq!(listing.entries[1].size, Some(2));

        let with_hidden = NodeFsBrowseService::new()
            .browse(request(&dir.to_string_lossy(), true))
            .await
            .unwrap();
        assert_eq!(with_hidden.entries.len(), 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn traversal_and_non_directories_are_refused() {
        let svc = NodeFsBrowseService::new();
        assert_eq!(
            svc.browse(request("/tmp/../etc", false)).await.unwrap_err(),
            FsBrowseError::Traversal
        );
        let dir = fresh_dir("notadir");
        let file = dir.join("f.txt");
        fs::write(&file, "x").unwrap();
        assert!(matches!(
            svc.browse(request(&file.to_string_lossy(), false)).await,
            Err(FsBrowseError::NotADirectory(_))
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_empty_path_returns_the_root_listing() {
        let listing = NodeFsBrowseService::new()
            .browse(request("  ", false))
            .await
            .unwrap();
        assert_eq!(listing.path, "");
        assert!(!listing.entries.is_empty(), "home is always offered");
    }
}
