//! File edit tool — precise string replacement in files.
//!
//! ## Matching
//!
//! The replacement rules — exact match first, whitespace-flexible line match as
//! the fallback, CRLF normalization, "must match exactly once unless
//! `replace_all`" — live in [`acowork_core::textedit`] and are shared with the
//! document library's `doc_edit` tool. What is left here is the part that is
//! specific to editing a **workspace file**: per-path serialization.
//!
//! ## Concurrency
//!
//! The read–match–write sequence is non-atomic at the OS level. Without
//! per-path serialization, N concurrent edits to the same file all read the
//! original content, each builds `new_content` with only its own delta, and
//! the last `tokio::fs::write` wins — silently dropping every earlier edit
//! even though each call returns `ok: true`. We hold a per-path async mutex
//! across the entire read → match → write window to prevent this. Locks are
//! scoped per path, so edits to *different* files still parallelize. The
//! path → lock map is bounded: idle entries (no live holder) are swept once
//! it exceeds `MAX_IDLE_LOCKS`, so long-lived sessions that touch many
//! distinct paths do not leak memory.

use acowork_core::tools::traits::{Tool, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::Mutex;

/// Per-file mutex guarding one critical section.
type FileLock = Arc<Mutex<()>>;

/// Max entries kept in `PathLockMap` before idle entries are swept.
///
/// Entries whose `Arc` handle has been dropped (`Weak::strong_count() == 0`)
/// can never be acquired again — the next request rebuilds them — so they are
/// pure cache. A dead entry costs ~200 bytes; 256 ≈ 40KB worst case, which
/// covers typical sessions (dozens of distinct edited paths) while keeping
/// memory bounded. Entries with a live holder (an in-flight edit) are never
/// removed — that would break mutual exclusion between concurrent edits.
const MAX_IDLE_LOCKS: usize = 256;

/// Map from resolved path to a weak reference of its `FileLock`. Guarded by
/// an outer mutex. Weak refs let entries be swept once their lock is idle,
/// bounding the map for long-lived sessions that touch many distinct paths.
type PathLockMap = Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>;

pub struct FileEditTool {
    /// Per-path serialization lock. Maps full resolved path → mutex held
    /// across the read→match→write critical section.
    locks: Arc<PathLockMap>,
}

impl Default for FileEditTool {
    fn default() -> Self {
        Self {
            locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl FileEditTool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: "file_edit".to_string(),
            description: "Replace text in a file (old_string → new_string). old_string must uniquely match unless replace_all=true. Prefer file_read on the target first. Use file_write to create or overwrite whole files.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path — absolute, or relative to the workspace named by work_dir_name (defaults to the current workspace)." },
                    "work_dir_name": { "type": "string", "description": "Workspace a relative path resolves against, by name as listed in Available Workspaces. Defaults to the current workspace." },
                    "old_string": { "type": "string", "description": "Exact text to find" },
                    "new_string": { "type": "string", "description": "Replacement text" },
                    "replace_all": {
                        "type": "boolean",
                        "default": false,
                        "description": "Replace every occurrence of old_string (default false; requires a unique match when false)"
                    }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        }
    }
}

/// Read a string param under the mainstream name, falling back to a legacy alias.
fn param_str<'a>(params: &'a Value, primary: &str, legacy: &str) -> &'a str {
    params
        .get(primary)
        .and_then(|v| v.as_str())
        .or_else(|| params.get(legacy).and_then(|v| v.as_str()))
        .unwrap_or("")
}

/// Get (or lazily create) the per-path mutex for `full_path`.
/// The outer map lock is held only long enough to look up / insert an entry;
/// the returned `FileLock` is what callers lock for the critical section.
///
/// When the map exceeds `MAX_IDLE_LOCKS`, entries with no live `Arc` holder
/// are swept first, so the map stays bounded for sessions that touch many
/// distinct paths. Sweeping only drops entries that cannot be re-acquired —
/// any lock still held by an in-flight edit is retained.
async fn path_lock_for(map: &Arc<PathLockMap>, path: &Path) -> FileLock {
    let mut guard = map.lock().await;
    if guard.len() > MAX_IDLE_LOCKS {
        guard.retain(|_, lock| lock.strong_count() > 0);
    }
    if let Some(lock) = guard.get(path).and_then(|lock| lock.upgrade()) {
        return lock;
    }
    let lock: FileLock = Arc::new(Mutex::new(()));
    guard.insert(path.to_path_buf(), Arc::downgrade(&lock));
    lock
}

#[async_trait]
impl Tool for FileEditTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(
        &self,
        params: Value,
        work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        let path = params["path"].as_str().unwrap_or("");
        // Mainstream names (Claude Code / Cursor); legacy old_text/new_text still accepted.
        let old_string = param_str(&params, "old_string", "old_text");
        let new_string = param_str(&params, "new_string", "new_text");
        let replace_all = params
            .get("replace_all")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if path.is_empty() || old_string.is_empty() {
            return Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some("Missing required parameters (path, old_string)".to_string()),
                token_usage: None,
            });
        }

        let full_path = acowork_core::path_utils::resolve(path, work_dir);
        tracing::debug!(
            work_dir = ?work_dir,
            input_path = %path,
            full_path = %full_path.display(),
            exists = full_path.exists(),
            replace_all,
            "file_edit: resolving path"
        );

        // Acquire the per-path lock BEFORE reading. Holds across the entire
        // read→match→write window so concurrent edits to the same path are
        // serialized. See module-level docs for the failure mode this prevents.
        let path_lock = path_lock_for(&self.locks, &full_path).await;
        let _path_guard = path_lock.lock().await;

        let content = match tokio::fs::read_to_string(&full_path).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    work_dir = ?work_dir,
                    input_path = %path,
                    full_path = %full_path.display(),
                    error = %e,
                    "file_edit: failed to read file"
                );
                return Ok(ToolResult {
                    content_parts: None,
                    ok: false,
                    content: String::new(),
                    error: Some(format!("Failed to read file: {e}")),
                    token_usage: None,
                });
            }
        };

        // Matching rules (exact → whitespace-flexible fallback, CRLF
        // normalization) live in `acowork_core::textedit`, shared with the
        // document library's `doc_edit`. One engine, so the two tools cannot
        // drift apart on what a legal `old_string` is.
        let outcome = match acowork_core::textedit::apply(
            &content,
            acowork_core::textedit::TextEdit {
                old: old_string,
                new: new_string,
                replace_all,
            },
        ) {
            Ok(outcome) => outcome,
            Err(error) => {
                return Ok(ToolResult {
                    content_parts: None,
                    ok: false,
                    content: String::new(),
                    error: Some(error.message()),
                    token_usage: None,
                });
            }
        };
        let new_content = outcome.content;
        let replaced_count = outcome.replaced;
        let flex_note = if outcome.whitespace_flex {
            " (matched with whitespace flexibility)"
        } else {
            ""
        };

        match tokio::fs::write(&full_path, &new_content).await {
            Ok(()) => Ok(ToolResult {
                content_parts: None,
                ok: true,
                content: format!(
                    "Edited {path}: replaced {replaced_count} occurrence{} ({} bytes){flex_note}",
                    if replaced_count == 1 { "" } else { "s" },
                    new_content.len(),
                ),
                error: None,
                token_usage: None,
            }),
            Err(e) => {
                tracing::warn!(
                    work_dir = ?work_dir,
                    input_path = %path,
                    full_path = %full_path.display(),
                    error = %e,
                    "file_edit: failed to write file"
                );
                Ok(ToolResult {
                    content_parts: None,
                    ok: false,
                    content: String::new(),
                    error: Some(format!("Failed to write file: {e}")),
                    token_usage: None,
                })
            }
        }
        // _path_guard drops here, releasing the per-path lock.
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Build a unique temp path so parallel test runs don't collide.
    fn unique_tmp(suffix: &str) -> PathBuf {
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("acowork_file_edit_{suffix}_{pid}_{nanos}.txt"))
    }

    /// Regression: N concurrent edits on disjoint targets in the same file
    /// must all apply. Without the per-path lock, all N readers see the same
    /// pre-edit content, each builds `new_content` with only its own delta,
    /// and the last write wins — earlier edits vanish silently even though
    /// every call returns `ok: true`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_edits_same_file_all_apply() {
        let path = unique_tmp("concurrent");
        let initial = "AAA\nBBB\nCCC\nDDD\nEEE\n";
        tokio::fs::write(&path, initial).await.unwrap();

        let tool = Arc::new(FileEditTool::new());
        let applied = Arc::new(AtomicUsize::new(0));

        let targets = ["AAA", "BBB", "CCC", "DDD", "EEE"];
        let mut handles = Vec::new();
        for target in targets {
            let tool = tool.clone();
            let path = path.clone();
            let applied = applied.clone();
            handles.push(tokio::spawn(async move {
                let result = tool
                    .execute(
                        serde_json::json!({
                            "path": path.to_str().unwrap(),
                            "old_string": target,
                            "new_string": format!("{target}_x"),
                        }),
                        None,
                    )
                    .await
                    .expect("execute returned inner Err");
                if result.ok {
                    applied.fetch_add(1, Ordering::SeqCst);
                } else {
                    eprintln!("edit {target} failed: {:?}", result.error);
                }
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let final_content = tokio::fs::read_to_string(&path).await.unwrap();
        let _ = tokio::fs::remove_file(&path).await;

        assert_eq!(applied.load(Ordering::SeqCst), targets.len());
        let expected = "AAA_x\nBBB_x\nCCC_x\nDDD_x\nEEE_x\n";
        assert_eq!(final_content, expected);
    }

    /// Multiple concurrent edits on the SAME `old_string`: serialization means
    /// exactly one wins; the others see the already-transformed content and
    /// correctly report `old_string not found`. This pins down the serializable
    /// contract that the lock provides.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_edits_same_target_only_one_succeeds() {
        let path = unique_tmp("same_target");
        tokio::fs::write(&path, "X\nY\nZ\n").await.unwrap();

        let tool = Arc::new(FileEditTool::new());
        let mut handles = Vec::new();
        for _ in 0..3 {
            let tool = tool.clone();
            let path = path.clone();
            handles.push(tokio::spawn(async move {
                tool.execute(
                    serde_json::json!({
                        "path": path.to_str().unwrap(),
                        "old_string": "Y\n",
                        "new_string": "Y_replaced\n",
                    }),
                    None,
                )
                .await
                .expect("execute returned inner Err")
            }));
        }

        let mut ok_count = 0;
        let mut not_found_count = 0;
        for h in handles {
            let r = h.await.unwrap();
            if r.ok {
                ok_count += 1;
            } else if r.error.as_deref().unwrap_or("").contains("not found") {
                not_found_count += 1;
            }
        }
        let _ = tokio::fs::remove_file(&path).await;

        assert_eq!(ok_count, 1, "exactly one edit should succeed");
        assert_eq!(not_found_count, 2, "the other two should report not found");
    }

    /// Edits to *different* paths must NOT serialize against each other.
    /// We start two edits on two different files at the same time and check
    /// both finish quickly and correctly. This guards against accidental
    /// global locking.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn edits_on_different_paths_parallel() {
        let path_a = unique_tmp("diff_a");
        let path_b = unique_tmp("diff_b");
        tokio::fs::write(&path_a, "alpha\n").await.unwrap();
        tokio::fs::write(&path_b, "beta\n").await.unwrap();

        let tool = Arc::new(FileEditTool::new());
        let t = tool.clone();
        let pa = path_a.clone();
        let pb = path_b.clone();
        let h_a = tokio::spawn(async move {
            t.execute(
                serde_json::json!({
                    "path": pa.to_str().unwrap(),
                    "old_string": "alpha",
                    "new_string": "ALPHA",
                }),
                None,
            )
            .await
            .unwrap()
        });
        let t = tool.clone();
        let h_b = tokio::spawn(async move {
            t.execute(
                serde_json::json!({
                    "path": pb.to_str().unwrap(),
                    "old_string": "beta",
                    "new_string": "BETA",
                }),
                None,
            )
            .await
            .unwrap()
        });

        let r_a = h_a.await.unwrap();
        let r_b = h_b.await.unwrap();
        let ca = tokio::fs::read_to_string(&path_a).await.unwrap();
        let cb = tokio::fs::read_to_string(&path_b).await.unwrap();
        let _ = tokio::fs::remove_file(&path_a).await;
        let _ = tokio::fs::remove_file(&path_b).await;

        assert!(r_a.ok && r_b.ok, "both edits must succeed");
        assert_eq!(ca, "ALPHA\n");
        assert_eq!(cb, "BETA\n");
    }

    /// The lock map must stay bounded: after touching far more distinct paths
    /// than `MAX_IDLE_LOCKS`, the map must have swept the dead entries instead
    /// of growing unboundedly. (No filesystem access — pure lock-map behavior.)
    #[tokio::test]
    async fn path_lock_map_is_bounded() {
        let map: Arc<PathLockMap> = Arc::new(Mutex::new(HashMap::new()));

        // Acquire and immediately release a lock for each distinct path.
        for i in 0..(MAX_IDLE_LOCKS + 64) {
            let p = PathBuf::from(format!("/tmp/acowork_lock_map_{i}"));
            drop(path_lock_for(&map, &p).await);
        }

        // The sweep runs on the first call past the threshold; afterwards the
        // map holds only live entries (here: none, since every lock was
        // dropped). The exact residual size is an implementation detail — the
        // invariant is that the map is bounded.
        let guard = map.lock().await;
        assert!(
            guard.len() <= MAX_IDLE_LOCKS,
            "lock map grew unbounded: {} entries",
            guard.len()
        );
        drop(guard);
    }

    /// CRLF round-trip: an LF-only `old_string` must replace correctly in a
    /// CRLF file without losing any `\r` on the trailing line terminator.
    /// Exercises the whitespace-flexible fallback path with CRLF content.
    /// CRLF round-trip: when editing a CRLF file, callers MUST supply CRLF
    /// line terminators in both `old_string` and `new_string`. Otherwise the
    /// replacement range (computed from `compute_line_spans`) consumes the
    /// `\r` and the user's LF-only `new_string` drops it — producing a mixed
    /// LF/CRLF file. This test pins down the supported (CRLF-explicit) usage.
    /// See module-level docs "Line endings" for the full contract.
    #[tokio::test]
    async fn crlf_file_crlf_old_string_round_trip() {
        let path = unique_tmp("crlf");
        let initial = "AAA\r\nBBB\r\nCCC\r\n";
        tokio::fs::write(&path, initial).await.unwrap();

        let tool = FileEditTool::new();
        let r = tool
            .execute(
                serde_json::json!({
                    "path": path.to_str().unwrap(),
                    "old_string": "AAA\r\nBBB",
                    "new_string": "AAA_replaced\r\nBBB_replaced",
                }),
                None,
            )
            .await
            .unwrap();
        assert!(r.ok, "edit failed: {:?}", r.error);

        let final_content = tokio::fs::read_to_string(&path).await.unwrap();
        let _ = tokio::fs::remove_file(&path).await;

        // CRLF preserved on every line, including the two we replaced.
        assert_eq!(final_content, "AAA_replaced\r\nBBB_replaced\r\nCCC\r\n");
    }

    /// LF-only `old_string` against a CRLF file must match AND the file must
    /// remain CRLF end-to-end. This is the regression that motivated the
    /// auto-upgrade: prior to this change, matching worked via the
    /// whitespace-flexible fallback but the spliced `new_string` (LF) caused
    /// the replaced lines to lose their `\r`, producing a mixed file.
    #[tokio::test]
    async fn crlf_file_lf_old_string_upgraded() {
        let path = unique_tmp("lf_old");
        let initial = "AAA\r\nBBB\r\nCCC\r\n";
        tokio::fs::write(&path, initial).await.unwrap();

        let tool = FileEditTool::new();
        let r = tool
            .execute(
                serde_json::json!({
                    "path": path.to_str().unwrap(),
                    "old_string": "AAA\nBBB",
                    "new_string": "AAA_replaced\nBBB_replaced",
                }),
                None,
            )
            .await
            .unwrap();
        assert!(r.ok, "edit failed: {:?}", r.error);

        let final_content = tokio::fs::read_to_string(&path).await.unwrap();
        let _ = tokio::fs::remove_file(&path).await;

        // Every line in the result must be CRLF, including the replaced
        // ones — no mixed line endings.
        assert_eq!(final_content, "AAA_replaced\r\nBBB_replaced\r\nCCC\r\n");
        assert!(!final_content.contains("\r\n\r\n"), "no double CRLF");
        // Sanity: zero bare LF left.
        let crlf_count = final_content.matches("\r\n").count();
        let lf_only_count = final_content.matches('\n').count() - crlf_count;
        assert_eq!(
            lf_only_count, 0,
            "replaced lines leaked LF: {final_content:?}"
        );
    }

    /// Trailing-newline variant: `old_string` ends with `\n`. CRLF upgrade
    /// must still cover the trailing `\n`.
    #[tokio::test]
    async fn crlf_file_lf_old_string_with_trailing_newline() {
        let path = unique_tmp("lf_old_trail");
        let initial = "AAA\r\nBBB\r\nCCC\r\n";
        tokio::fs::write(&path, initial).await.unwrap();

        let tool = FileEditTool::new();
        let r = tool
            .execute(
                serde_json::json!({
                    "path": path.to_str().unwrap(),
                    "old_string": "AAA\nBBB\n",
                    "new_string": "AAA_replaced\nBBB_replaced\n",
                }),
                None,
            )
            .await
            .unwrap();
        assert!(r.ok, "edit failed: {:?}", r.error);

        let final_content = tokio::fs::read_to_string(&path).await.unwrap();
        let _ = tokio::fs::remove_file(&path).await;

        assert_eq!(final_content, "AAA_replaced\r\nBBB_replaced\r\nCCC\r\n");
    }

    /// LF files must NOT be upgraded. Passing CRLF `old_string` against an LF
    /// file should error out clearly (rather than silently creating a mixed
    /// file via the whitespace-flexible fallback).
    #[tokio::test]
    async fn lf_file_crlf_old_string_does_not_upgrade() {
        let path = unique_tmp("lf_file");
        let initial = "AAA\nBBB\nCCC\n";
        tokio::fs::write(&path, initial).await.unwrap();

        let tool = FileEditTool::new();
        let r = tool
            .execute(
                serde_json::json!({
                    "path": path.to_str().unwrap(),
                    "old_string": "AAA\r\nBBB",
                    "new_string": "AAA_replaced\r\nBBB_replaced",
                }),
                None,
            )
            .await
            .unwrap();
        assert!(
            !r.ok,
            "should not have matched CRLF old_string against LF file"
        );
        let err = r.error.as_deref().unwrap_or("");
        assert!(
            err.contains("line ending"),
            "expected line-ending mismatch error, got: {err:?}"
        );

        let final_content = tokio::fs::read_to_string(&path).await.unwrap();
        let _ = tokio::fs::remove_file(&path).await;
        // File must be unchanged — no partial write, no mixed line endings.
        assert_eq!(final_content, initial);
    }

    #[tokio::test]
    async fn replace_all_replaces_every_exact_occurrence() {
        let path = unique_tmp("replace_all");
        tokio::fs::write(&path, "foo bar foo baz foo\n").await.unwrap();
        let tool = FileEditTool::new();
        let result = tool
            .execute(
                serde_json::json!({
                    "path": path.to_string_lossy(),
                    "old_string": "foo",
                    "new_string": "qux",
                    "replace_all": true
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(
            result.content.contains("replaced 3 occurrences"),
            "got: {}",
            result.content
        );
        let final_content = tokio::fs::read_to_string(&path).await.unwrap();
        let _ = tokio::fs::remove_file(&path).await;
        assert_eq!(final_content, "qux bar qux baz qux\n");
    }

    #[tokio::test]
    async fn legacy_old_text_new_text_aliases_still_work() {
        let path = unique_tmp("legacy_alias");
        tokio::fs::write(&path, "hello world\n").await.unwrap();
        let tool = FileEditTool::new();
        let result = tool
            .execute(
                serde_json::json!({
                    "path": path.to_string_lossy(),
                    "old_text": "world",
                    "new_text": "acowork"
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        let final_content = tokio::fs::read_to_string(&path).await.unwrap();
        let _ = tokio::fs::remove_file(&path).await;
        assert_eq!(final_content, "hello acowork\n");
    }

    #[test]
    fn spec_exposes_mainstream_edit_params() {
        let spec = FileEditTool::spec_value();
        let props = spec.input_schema["properties"].as_object().unwrap();
        assert!(props.contains_key("old_string"));
        assert!(props.contains_key("new_string"));
        assert!(props.contains_key("replace_all"));
        assert!(!props.contains_key("old_text"));
        assert!(!props.contains_key("new_text"));
        let required: Vec<&str> = spec.input_schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(required.contains(&"old_string"));
        assert!(required.contains(&"new_string"));
    }

}
