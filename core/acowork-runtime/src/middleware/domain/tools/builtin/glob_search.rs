//! Glob search tool — search files by pattern using globset for matching

use acowork_core::tools::traits::{Tool, ToolResult, ToolSpec};
use async_trait::async_trait;
use ignore::WalkBuilder;
use serde_json::Value;
use std::path::Path;

use crate::middleware::domain::tools::output;
use crate::middleware::domain::tools::path_utils;
use crate::middleware::domain::tools::workspace_resolver::SharedResolver;

pub struct GlobSearchTool {
    resolver: SharedResolver,
}

impl GlobSearchTool {
    pub fn new(resolver: &SharedResolver) -> Self {
        Self {
            resolver: resolver.clone(),
        }
    }

    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: "glob_search".to_string(),
            description: "Find files by glob pattern (e.g. **/*.rs). Optional path scopes the search to a subdirectory. Respects .gitignore; results are capped.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob pattern, e.g. **/*.rs or src/**/*.ts" },
                    "path": {
                        "type": "string",
                        "description": "Optional directory to search in — absolute, or relative to the workspace named by work_dir_name. Defaults to the current workspace root."
                    },
                    "work_dir_name": {
                        "type": "string",
                        "description": "Workspace a relative path resolves against, by name as listed in Available Workspaces. Defaults to the current workspace."
                    }
                },
                "required": ["pattern"]
            }),
        }
    }
}

#[async_trait]
impl Tool for GlobSearchTool {
    /// How to re-issue this call after the output was cut (see
    /// [`acowork_core::tools::traits::Tool::truncation_recovery_hint`]).
    /// This tool pages, so a tighter window is a cheap, exact re-query —
    /// that is what makes dropping the tail acceptable here.
    fn truncation_recovery_hint(&self) -> Option<&'static str> {
        Some("Narrow the glob pattern, or reduce the directory depth.")
    }

    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(
        &self,
        params: Value,
        work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        let pattern = params["pattern"]
            .as_str()
            .unwrap_or("")
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();

        if pattern.is_empty() {
            return Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some("Missing 'pattern'".to_string()),
                token_usage: None,
            });
        }

        let glob_set = match path_utils::build_glob_set(&pattern, false) {
            Ok(gs) => gs,
            Err(e) => {
                return Ok(ToolResult {
                    content_parts: None,
                    ok: false,
                    content: String::new(),
                    error: Some(format!("Invalid glob pattern: {e}")),
                    token_usage: None,
                });
            }
        };

        let mut results = Vec::new();
        let mut truncated = false;

        // Search current workspace (or an optional subdirectory).
        let resolver_ref = self.resolver.read().unwrap();
        let workspace_root = Path::new(work_dir.unwrap_or(resolver_ref.agent_home()));
        let user_path = params["path"].as_str().filter(|p| !p.is_empty());
        let search_base = if let Some(p) = user_path {
            let resolved = workspace_root.join(p);
            if !resolved.exists() {
                return Ok(ToolResult {
                    content_parts: None,
                    ok: true,
                    content: "No files matched the pattern".to_string(),
                    error: None,
                    token_usage: None,
                });
            }
            resolved
        } else {
            workspace_root.to_path_buf()
        };

        if !search_base.exists() {
            return Ok(ToolResult {
                content_parts: None,
                ok: true,
                content: "No files matched the pattern".to_string(),
                error: None,
                token_usage: None,
            });
        }

        // Paths in the result are relative to the workspace root when possible,
        // so a scoped search still returns usable workspace-relative paths.
        let report_root = workspace_root;

        let walker = WalkBuilder::new(&search_base)
            .hidden(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .build();

        for entry in walker {
            match entry {
                Ok(e) => {
                    if e.file_type().is_some_and(|ft| ft.is_file()) {
                        let path = e.path();
                        // Match relative to the search root so `path=src` +
                        // `pattern=*.rs` still works (basename-level globs).
                        let match_rel = path_utils::normalize_separators(
                            &path_utils::relative_path(path, &search_base),
                        );
                        if !glob_set.is_match(&match_rel) {
                            continue;
                        }
                        // Report workspace-relative paths for callers.
                        let report_rel = path_utils::normalize_separators(
                            &path_utils::relative_path(path, report_root),
                        );
                        if results.len() >= output::MAX_RESULT_COUNT {
                            truncated = true;
                            break;
                        }
                        if !results
                            .iter()
                            .any(|r: &String| r.eq_ignore_ascii_case(&report_rel))
                        {
                            results.push(report_rel);
                        }
                    }
                }
                Err(_) => continue,
            }
            if truncated {
                break;
            }
        }

        if results.is_empty() {
            Ok(ToolResult {
                content_parts: None,
                ok: true,
                content: "No files matched the pattern".to_string(),
                error: None,
                token_usage: None,
            })
        } else {
            let content = results.join("\n");
            let mut content = if truncated {
                format!(
                    "{content}\n\n[Results truncated: showing first {} results]",
                    output::MAX_RESULT_COUNT
                )
            } else {
                content
            };
            content.push_str(&format!("\n\nTotal: {} files", results.len()));

            // Semantic truncation: MAX_RESULT_COUNT caps the array.
            // The byte-level 32 KB hard cap is enforced by the
            // OutputBoundedTool wrapper around the whole tool stack.
            Ok(ToolResult {
                content_parts: None,
                ok: true,
                content,
                error: None,
                token_usage: None,
            })
        }
    }
}
