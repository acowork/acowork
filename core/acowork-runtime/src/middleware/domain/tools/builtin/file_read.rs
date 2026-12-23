//! File read tool — page through a workspace text file with offset/limit.
//!
//! Industry-standard shape (Claude Code / Cursor / Cline / swe-agent):
//! required `path`, optional 1-based `offset`, optional `limit`. Defaults
//! read the first [`super::MAX_LINES_PER_CALL`] lines. Oversized `limit`
//! is clamped — never rejected — and a next-page hint trains pagination.

use acowork_core::tools::traits::{Tool, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;

const MAX_FILE_SIZE_BYTES: u64 = 10 * 1024 * 1024; // 10 MB

/// File read tool — fragment reader with offset/limit paging
pub struct FileReadTool;

impl Default for FileReadTool {
    fn default() -> Self {
        Self::new()
    }
}

impl FileReadTool {
    pub fn new() -> Self {
        Self
    }

    pub fn spec_value() -> ToolSpec {
        let max = super::MAX_LINES_PER_CALL;
        ToolSpec {
            name: "file_read".to_string(),
            description: format!(
                "Read a text file and return numbered lines (`N: …`). \
                 By default reads the first {max} lines from the start. \
                 For large files, pass offset (1-based start line) and optionally limit \
                 (lines to return, max {max}; larger values are clamped). \
                 When more content remains, the response includes \
                 `[Next page: offset=…]`. Use content_search to locate a section \
                 before paging deep into a file. Not for raster images — use image_read."
            ),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File path — absolute, or relative to the workspace named by work_dir_name (defaults to the current workspace)."
                    },
                    "work_dir_name": {
                        "type": "string",
                        "description": "Workspace a relative path resolves against, by name as listed in Available Workspaces. Defaults to the current workspace."
                    },
                    "offset": {
                        "type": "integer",
                        "description": "1-based line to start reading from. Defaults to 1. \
                             Only needed for large files or pagination."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": max,
                        "description": format!(
                            "Number of lines to return. Defaults to {max}. \
                             Values above {max} are clamped to {max}."
                        )
                    }
                },
                "required": ["path"]
            }),
        }
    }
}

#[async_trait]
impl Tool for FileReadTool {
    /// How to re-issue this call after the output was cut (see
    /// [`acowork_core::tools::traits::Tool::truncation_recovery_hint`]).
    /// This tool pages, so a tighter window is a cheap, exact re-query —
    /// that is what makes dropping the tail acceptable here.
    fn truncation_recovery_hint(&self) -> Option<&'static str> {
        Some("Use a smaller `limit`, or continue from a larger `offset`.")
    }

    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(
        &self,
        params: Value,
        work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        let path = params["path"].as_str().unwrap_or("");
        if path.is_empty() {
            return Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some("Missing 'path' parameter".to_string()),
                token_usage: None,
            });
        }

        // offset: optional, 1-based. Models sometimes pass 0 (0-based
        // prior) — clamp to 1 instead of rejecting.
        let offset = match params.get("offset") {
            None | Some(Value::Null) => 1u64,
            Some(v) => match v.as_u64().or_else(|| v.as_i64().map(|n| n.max(0) as u64)) {
                Some(n) => n.max(1),
                None => {
                    return Ok(ToolResult {
                        content_parts: None,
                        ok: false,
                        content: String::new(),
                        error: Some(
                            "Invalid 'offset': expected a positive integer (1-based line number)"
                                .to_string(),
                        ),
                        token_usage: None,
                    });
                }
            },
        };

        // limit: optional, default MAX. Soft-clamp above the cap — never
        // reject. Rejecting oversized ranges burned a round-trip and the
        // old paginate error even suggested a still-illegal next window.
        let max = super::MAX_LINES_PER_CALL as u64;
        let limit = match params.get("limit") {
            None | Some(Value::Null) => max,
            Some(v) => match v.as_u64().or_else(|| v.as_i64().map(|n| n.max(0) as u64)) {
                Some(0) => max, // treat 0 as "use default"
                Some(n) => n.min(max).max(1),
                None => {
                    return Ok(ToolResult {
                        content_parts: None,
                        ok: false,
                        content: String::new(),
                        error: Some(
                            "Invalid 'limit': expected a positive integer (lines to return)"
                                .to_string(),
                        ),
                        token_usage: None,
                    });
                }
            },
        };

        let full_path = acowork_core::path_utils::resolve(path, work_dir);
        tracing::debug!(
            work_dir = ?work_dir,
            input_path = %path,
            full_path = %full_path.display(),
            exists = full_path.exists(),
            "file_read: resolving path"
        );

        // Check file size before reading to avoid loading huge files into memory
        match tokio::fs::metadata(&full_path).await {
            Ok(meta) => {
                if meta.len() > MAX_FILE_SIZE_BYTES {
                    return Ok(ToolResult {
                        content_parts: None,
                        ok: false,
                        content: String::new(),
                        error: Some(format!(
                            "File too large: {} bytes (limit: {MAX_FILE_SIZE_BYTES} bytes)",
                            meta.len()
                        )),
                        token_usage: None,
                    });
                }
            }
            Err(e) => {
                return Ok(ToolResult {
                    content_parts: None,
                    ok: false,
                    content: String::new(),
                    error: Some(format!("Failed to read file metadata: {e}")),
                    token_usage: None,
                });
            }
        }

        match tokio::fs::read_to_string(&full_path).await {
            Ok(content) => {
                let lines: Vec<&str> = content.lines().collect();
                let total = lines.len();

                if total == 0 {
                    return Ok(ToolResult {
                        content_parts: None,
                        ok: true,
                        content: "[File is empty]".to_string(),
                        error: None,
                        token_usage: None,
                    });
                }

                let start_idx = (offset as usize).saturating_sub(1).min(total);
                let end_idx = (start_idx + limit as usize).min(total);

                if start_idx >= end_idx {
                    return Ok(ToolResult {
                        content_parts: None,
                        ok: true,
                        content: format!("[No lines in range, file has {total} lines]"),
                        error: None,
                        token_usage: None,
                    });
                }

                let numbered: String = lines[start_idx..end_idx]
                    .iter()
                    .enumerate()
                    .map(|(i, line)| format!("{}: {}", start_idx + i + 1, line))
                    .collect::<Vec<_>>()
                    .join("\n");

                // Next-page hint when the returned window is full AND
                // more lines remain. Positive-feedback pagination —
                // give the exact next offset so the model does not
                // invent an end_line / oversized limit.
                let returned = end_idx - start_idx;
                let next_page_hint = if returned == limit as usize && end_idx < total {
                    format!("\n[Next page: offset={}]", end_idx + 1)
                } else {
                    String::new()
                };

                let summary = format!(
                    "\n[Lines {}-{} of {total}]{next_page_hint}",
                    start_idx + 1,
                    end_idx
                );

                let content = format!("{numbered}{summary}");
                // No truncate_output here: the OutputBoundedTool wrapper
                // is the single source of truth for the 32 KB cap.

                Ok(ToolResult {
                    content_parts: None,
                    ok: true,
                    content,
                    error: None,
                    token_usage: None,
                })
            }
            Err(e) => {
                tracing::warn!(
                    work_dir = ?work_dir,
                    input_path = %path,
                    full_path = %full_path.display(),
                    error = %e,
                    "file_read: failed to read file"
                );
                Ok(ToolResult {
                    content_parts: None,
                    ok: false,
                    content: String::new(),
                    error: Some(format!("Failed to read file: {e}")),
                    token_usage: None,
                })
            }
        }
    }
}

// ── E2E ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::super::MAX_LINES_PER_CALL;
    use super::*;
    use std::io::Write;

    fn with_temp_file(bytes: &[u8], name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("create temp dir");
        let path = dir.path().join(name);
        let mut f = std::fs::File::create(&path).expect("create temp file");
        f.write_all(bytes).expect("write temp file");
        (dir, path)
    }

    fn build_lines_file(n: usize) -> (tempfile::TempDir, std::path::PathBuf) {
        let mut buf = Vec::new();
        for i in 1..=n {
            buf.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        with_temp_file(&buf, "lines.txt")
    }

    // ── Happy path ─────────────────────────────────────────────

    #[tokio::test]
    async fn e2e_default_reads_first_max_lines() {
        let (_dir, p) = build_lines_file(250);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({ "path": p.to_string_lossy() }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains("1: line 1"));
        assert!(result.content.contains(&format!("{MAX_LINES_PER_CALL}: line {MAX_LINES_PER_CALL}")));
        assert!(!result.content.contains(&format!("{}: line {}", MAX_LINES_PER_CALL + 1, MAX_LINES_PER_CALL + 1)));
        assert!(
            result.content.contains(&format!("[Lines 1-{MAX_LINES_PER_CALL} of 250]")),
            "got: {}",
            result.content
        );
        assert!(
            result
                .content
                .contains(&format!("[Next page: offset={}]", MAX_LINES_PER_CALL + 1)),
            "got: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn e2e_reads_middle_window_with_offset_and_limit() {
        let (_dir, p) = build_lines_file(100);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 10,
                    "limit": 11
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains("10: line 10"));
        assert!(result.content.contains("20: line 20"));
        assert!(!result.content.contains("9: line 9"));
        assert!(!result.content.contains("21: line 21"));
        assert!(
            result.content.contains("[Lines 10-20 of 100]"),
            "got: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn e2e_single_line_with_limit_one() {
        let (_dir, p) = build_lines_file(10);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 5,
                    "limit": 1
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert!(result.content.contains("5: line 5"));
        assert!(!result.content.contains("4: line 4"));
        assert!(!result.content.contains("6: line 6"));
        assert!(result.content.contains("[Lines 5-5 of 10]"));
    }

    // ── Required-parameter errors ──────────────────────────────

    #[tokio::test]
    async fn e2e_missing_path_errors() {
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "offset": 1,
                    "limit": 5
                }),
                None,
            )
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(result.error.as_deref().unwrap().contains("path"));
    }

    #[tokio::test]
    async fn e2e_offset_and_limit_are_optional() {
        let (_dir, p) = build_lines_file(10);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({ "path": p.to_string_lossy() }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains("1: line 1"));
        assert!(result.content.contains("10: line 10"));
        assert!(result.content.contains("[Lines 1-10 of 10]"));
        assert!(
            !result.content.contains("Next page"),
            "short file must not hint: {}",
            result.content
        );
    }

    // ── Parameter validation / clamping ────────────────────────

    #[tokio::test]
    async fn e2e_offset_zero_is_clamped_to_one_based() {
        let (_dir, p) = build_lines_file(10);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 0,
                    "limit": 5
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains("1: "), "got: {}", result.content);
        assert!(result.content.contains("5: "), "got: {}", result.content);
    }

    #[tokio::test]
    async fn e2e_oversized_limit_is_clamped_not_rejected() {
        // Asking for 500 lines must succeed with the first MAX window —
        // never burn a round-trip on a range error.
        let (_dir, p) = build_lines_file(1000);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 1,
                    "limit": 500
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains("1: line 1"));
        assert!(result.content.contains(&format!("{MAX_LINES_PER_CALL}: line {MAX_LINES_PER_CALL}")));
        assert!(!result.content.contains(&format!("{}: line {}", MAX_LINES_PER_CALL + 1, MAX_LINES_PER_CALL + 1)));
        assert!(
            result
                .content
                .contains(&format!("[Next page: offset={}]", MAX_LINES_PER_CALL + 1)),
            "got: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn e2e_limit_exactly_at_max_succeeds() {
        let (_dir, p) = build_lines_file(MAX_LINES_PER_CALL);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 1,
                    "limit": MAX_LINES_PER_CALL
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(!result.content.contains("Next page"));
    }

    #[tokio::test]
    async fn e2e_limit_zero_uses_default_max() {
        let (_dir, p) = build_lines_file(50);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "limit": 0
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains("1: line 1"));
        assert!(result.content.contains("50: line 50"));
    }

    // ── Out-of-range handling ───────────────────────────────────

    #[tokio::test]
    async fn e2e_offset_beyond_file_length_returns_informative_marker() {
        let (_dir, p) = build_lines_file(5);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 100,
                    "limit": 5
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            result.content.contains("No lines in range"),
            "got: {}",
            result.content
        );
        assert!(
            result.content.contains("5 lines"),
            "must report actual line count: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn e2e_limit_past_eof_returns_through_end() {
        let (_dir, p) = build_lines_file(10);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 8,
                    "limit": 20
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains("8: line 8"));
        assert!(result.content.contains("10: line 10"));
        assert!(result.content.contains("[Lines 8-10 of 10]"));
        assert!(!result.content.contains("11: "));
        assert!(!result.content.contains("Next page"));
    }

    // ── I/O errors ──────────────────────────────────────────────

    #[tokio::test]
    async fn e2e_nonexistent_file_errors_with_clear_message() {
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": "/this/path/should/never/exist/in/the/test/xyz123.txt",
                    "offset": 1,
                    "limit": 5
                }),
                None,
            )
            .await
            .unwrap();
        assert!(!result.ok);
        let err = result.error.as_deref().unwrap();
        assert!(err.contains("Failed to read file"), "got: {err}");
    }

    #[tokio::test]
    async fn e2e_empty_file_returns_special_marker() {
        let (_dir, p) = with_temp_file(b"", "empty.txt");
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({ "path": p.to_string_lossy() }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.content, "[File is empty]");
    }

    // ── UTF-8 content ───────────────────────────────────────────

    #[tokio::test]
    async fn e2e_utf8_cjk_content_preserved_byte_intact() {
        let lines = ["中文第一行", "中文第二行", "中文第三行", "中文第四行"];
        let mut buf = Vec::new();
        for l in &lines {
            buf.extend_from_slice(l.as_bytes());
            buf.push(b'\n');
        }
        let (_dir, p) = with_temp_file(&buf, "cjk.txt");
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 2,
                    "limit": 2
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            result.content.contains("中文第二行"),
            "got: {}",
            result.content
        );
        assert!(result.content.contains("中文第三行"));
        assert!(!result.content.contains("中文第一行"));
        assert!(!result.content.contains("中文第四行"));
    }

    // ── Spec exposure ───────────────────────────────────────────

    #[test]
    fn e2e_spec_requires_only_path() {
        let spec = FileReadTool::spec_value();
        let required: Vec<&str> = spec.input_schema["required"]
            .as_array()
            .expect("required array present")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(required, vec!["path"], "required: {required:?}");
        let props = spec.input_schema["properties"].as_object().unwrap();
        assert!(props.contains_key("offset"), "missing offset");
        assert!(props.contains_key("limit"), "missing limit");
        assert_eq!(props["limit"]["maximum"], MAX_LINES_PER_CALL);
        assert!(!props.contains_key("start_line"));
        assert!(!props.contains_key("end_line"));
    }

    #[test]
    fn e2e_spec_description_advertises_default_and_max() {
        let desc = FileReadTool::spec_value().description;
        assert!(
            desc.contains(&MAX_LINES_PER_CALL.to_string()),
            "must mention the line cap: {desc}"
        );
        assert!(
            desc.contains("offset") && desc.contains("limit"),
            "must name offset/limit: {desc}"
        );
        assert!(
            !desc.contains("start_line") && !desc.contains("end_line"),
            "legacy params must be gone: {desc}"
        );
        assert!(
            !desc.contains("REJECTED") && !desc.contains("Hard limit"),
            "must not threaten hard rejection: {desc}"
        );
    }

    #[test]
    fn e2e_spec_description_opens_with_read_capability() {
        // Lead with what the tool does; paging details follow. Models
        // skim tool catalogs — a soft default is clearer than a hard ban.
        let desc = FileReadTool::spec_value().description;
        let first_sentence = desc.split('.').next().unwrap_or("");
        assert!(
            first_sentence.to_ascii_lowercase().contains("read"),
            "first sentence must lead with the capability: {desc}"
        );
    }

    // ── Next-page hint ──────────────────────────────────────────

    #[tokio::test]
    async fn e2e_full_window_with_more_after_emits_next_page_hint() {
        let (_dir, p) = build_lines_file(250);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 1,
                    "limit": MAX_LINES_PER_CALL
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            result
                .content
                .contains(&format!("[Next page: offset={}]", MAX_LINES_PER_CALL + 1)),
            "must hint the exact next offset: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn e2e_full_window_at_eof_omits_next_page_hint() {
        let (_dir, p) = build_lines_file(MAX_LINES_PER_CALL);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 1,
                    "limit": MAX_LINES_PER_CALL
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            !result.content.contains("Next page"),
            "must not hint past EOF: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn e2e_requested_window_full_with_more_after_emits_next_page_hint() {
        // limit=10 on a 100-line file: the returned window is full and
        // more remains → hint the next offset (Cline/Claude-style
        // continuation), not only when hitting MAX_LINES_PER_CALL.
        let (_dir, p) = build_lines_file(100);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": 1,
                    "limit": 10
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            result.content.contains("[Next page: offset=11]"),
            "full requested window with more after must hint: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn e2e_paginated_second_page_continues_cleanly() {
        let (_dir, p) = build_lines_file(150);
        let result = FileReadTool::new()
            .execute(
                serde_json::json!({
                    "path": p.to_string_lossy(),
                    "offset": MAX_LINES_PER_CALL + 1
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains(&format!("{}: line {}", MAX_LINES_PER_CALL + 1, MAX_LINES_PER_CALL + 1)));
        assert!(result.content.contains("150: line 150"));
        assert!(
            result.content.contains(&format!(
                "[Lines {}-150 of 150]",
                MAX_LINES_PER_CALL + 1
            )),
            "got: {}",
            result.content
        );
        assert!(!result.content.contains("Next page"));
    }
}
