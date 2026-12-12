//! MCP 工具 manifest（JSON 格式，对应 `/mcp/tools/list` 响应）。
//!
//! ## 设计原则：文件系统语义，而不是「用例动词」
//!
//! 文档库本质是一个文件系统。工具面因此按**资源 + 标准动作**定义，而不是
//! 为每个用例新造一个动词。治理（是否需要人工审批）是**正交维度**，不改变
//! 动词：同一个 `doc_write`，策略命中审批时返回 `status: "pending_review"`。
//!
//! ## 工具清单
//!
//! | 工具 | 等价 POSIX 操作 | 鉴权 |
//! |------|----------------|------|
//! | `doc_list` | `ls`（含 query 过滤 + 分页） | 只读 |
//! | `doc_read` | `read`（全文 + 元数据） | 只读 |
//! | `doc_stat` | `stat`（仅元数据，不读正文） | 只读 |
//! | `doc_grep` | `grep`（文档内定位：行号 + 命中行 + 字符偏移） | 只读 |
//! | `doc_write` | `open(O_CREAT\|O_TRUNC)` / `>>` / `O_EXCL` + `write` | 写 |
//! | `doc_edit` | `sed -i` / `patch(1)`（块替换，不传全文） | 写 |
//! | `doc_move` | `mv`（含 rename；temp+rename = 原子发布） | 写（需所有权；无主文档按 ACL） |
//! | `doc_remove` | `unlink`（进回收站，可恢复） | 写（需所有权；无主文档按 ACL） |
//! | `doc_mkdir` | `mkdir -p` | 写 |
//! | `doc_search` | `grep -r` | 只读 |
//! | `doc_check_request` | 查询 `pending_review` 的审核结果 | 只读 |
//!
//! 已删除的旧动词（设计 §6 的 add/submit_update/pull 三件套）：
//! - `doc_add` → `doc_write(mode="create")`
//! - `doc_submit_update` → `doc_write(mode="overwrite", if_version=N)`（审批由
//!   策略决定，不由动词决定）
//! - `doc_pull` → `doc_stat`（取 version 不再需要传回全文）
//!
//! ## 寻址约定
//!
//! 文档参数接受 **doc_id**（`doc-{hex}`）或 **path**（`项目A/纪要.md`，UTF-8
//! 相对路径，缺省根）；目录参数接受 path（`项目A/子组`，空串 = 根）。服务端
//! 把 path 解析为内部 `dir_id` + 文件名（库内同级唯一，见
//! `mcp::tools::resolve`）。
//!
//! ## 大文档写入（为什么 write 必须支持 append）
//!
//! 单次工具调用的载荷受调用方（LLM 单次响应长度）限制，与服务端上限无
//! 关。因此"一次写完一个大文档"在调用方侧不可行。正确用法是文件系统的
//! 经典 temp+rename：
//!
//! 1. `doc_write(ref="报告.md.tmp.md", mode="create", content=第1块)`
//! 2. `doc_write(ref="报告.md.tmp.md", mode="append", content=第2..N块)`
//! 3. `doc_move(from="报告.md.tmp.md", to="报告.md", overwrite=true)` ← 原子发布
//!
//! 这样读者永远看不到半成品，且不需要任何 draft/staging 状态。

/// MCP 工具 manifest（编译时常量，便于 LLM 直接 prompt-include）。
pub const DOC_TOOL_MANIFEST: &str = r#"{
  "schema_version": "2025-06-18",
  "tools": [
    {
      "name": "doc_list",
      "description": "List documents and sub-directories under a directory path (root when omitted). Returns id, name, kind and version for each entry, one page at a time: the envelope carries {total, offset, limit, returned, has_more, truncated?, notice?, items[]}, a page is at most 20 entries (10 by default), and `notice` names the offset to resume from when the directory has more. Requires `view` on the directory (a restricted one answers AclDenied), and individually restricted entries are filtered out of the page.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "path": {
            "type": "string",
            "description": "Directory path relative to the library root, e.g. \"研发/文档库\". Empty = root.",
            "default": ""
          },
          "query": {
            "type": "string",
            "description": "Optional case-insensitive substring filter on entry names.",
            "default": ""
          },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "doc_read",
      "description": "Read a shared document's Markdown content with its version and metadata. Accepts a doc_id or a path like \"研发/纪要.md\". The body comes back in a character window of at most 20000 characters (a document may be megabytes); `content_chars` is the document's total length, and when the window cut it short `truncated: true` plus a `notice` names the `offset` to continue from. Requires `view` on the document: a restricted one answers AclDenied — ask its owner for a grant instead of retrying.",
      "inputSchema": {
        "type": "object",
        "required": ["ref"],
        "properties": {
          "ref": {
            "type": "string",
            "description": "doc_id (doc-xxxx) or relative path ending in .md"
          },
          "offset": {
            "type": "integer",
            "minimum": 0,
            "default": 0,
            "description": "Start character offset (0-based): continue where a truncated read stopped."
          },
          "limit": {
            "type": "integer",
            "minimum": 1,
            "maximum": 20000,
            "default": 20000,
            "description": "Characters to return, capped at 20000."
          }
        }
      }
    },
    {
      "name": "doc_stat",
      "description": "Return a document's metadata WITHOUT its body: version, size_bytes, creator, timestamps and path. Use this to obtain the version for an optimistic `if_version` guard instead of reading the whole document. Requires `view` on the document.",
      "inputSchema": {
        "type": "object",
        "required": ["ref"],
        "properties": {
          "ref": {
            "type": "string",
            "description": "doc_id (doc-xxxx) or relative path ending in .md"
          }
        }
      }
    },
    {
      "name": "doc_write",
      "description": "Write a document's content. One tool for create / overwrite / append; whether the write takes effect immediately or becomes a human review request is decided by policy, not by this tool's name. Returns status \"applied\" with the new version, or status \"pending_review\" with a request_id to poll via doc_check_request. For content larger than one call: write chunk 1 with mode=\"create\" to a temporary name, append the rest with mode=\"append\", then publish atomically with doc_move. Every document lives INSIDE a library: a `ref` with no `/` sits on the library shelf (the root), which takes no new documents from an agent — such a create is rejected; write inside a library, e.g. \"研发/纪要.md\". Existing root-level documents can still be edited by path. For changing part of an EXISTING document, use doc_edit — it needs only the block you change, not the whole body.",
      "inputSchema": {
        "type": "object",
        "required": ["ref", "content"],
        "properties": {
          "ref": {
            "type": "string",
            "description": "Target document: doc_id (doc-xxxx) or relative path ending in .md, and that path always starts with a library name, e.g. \"研发/纪要.md\". For mode=\"create\" a path is required (it supplies the directory and the file name); a path with no `/` is a root-level document and is refused."
          },
          "content": {
            "type": "string",
            "description": "Markdown content to write. For mode=\"append\" it is appended verbatim to the existing body."
          },
          "mode": {
            "type": "string",
            "enum": ["overwrite", "create", "append"],
            "default": "overwrite",
            "description": "overwrite = create if absent, replace if present (like `>`); create = fail if the name is taken (like O_EXCL); append = append to an existing document (like `>>`)."
          },
          "if_version": {
            "type": "integer",
            "minimum": 0,
            "description": "Optimistic concurrency guard: fail with a version conflict unless the document is still at this version. Omit to write the current version."
          },
          "source_workspace": {
            "type": "string",
            "description": "Create-only provenance: workspace the content came from (recorded on the new document)."
          },
          "source_path": {
            "type": "string",
            "description": "Create-only provenance: original file path the content came from (recorded on the new document)."
          }
        }
      }
    },
    {
      "name": "doc_edit",
      "description": "Replace text in an existing document (old_string → new_string). old_string must uniquely match unless replace_all=true. Prefer doc_read on the target first, and doc_stat for its version. The whole body never travels: only the fragment you name, so editing a long document costs the same as editing a line. Matching is exact first, then whitespace-flexible per line, so indentation differences survive; a match that is absent or ambiguous is an error, never a silent no-op. Returns status \"applied\" with the new version, or status \"pending_review\" with a request_id when the document belongs to someone else. Use doc_write to create a new document or to replace one's entire body.",
      "inputSchema": {
        "type": "object",
        "required": ["ref", "old_string", "new_string"],
        "properties": {
          "ref": {
            "type": "string",
            "description": "Target document: doc_id (doc-xxxx) or relative path ending in .md, e.g. \"研发/纪要.md\"."
          },
          "old_string": {
            "type": "string",
            "description": "Exact text to find. Must match exactly once unless replace_all=true. Include the surrounding lines you need to disambiguate; include the trailing newline to replace whole lines."
          },
          "new_string": {
            "type": "string",
            "description": "Replacement text. Empty deletes old_string."
          },
          "replace_all": {
            "type": "boolean",
            "default": false,
            "description": "Replace every exact occurrence of old_string (default false; requires a unique match when false)"
          },
          "if_version": {
            "type": "integer",
            "minimum": 0,
            "description": "Optimistic concurrency guard: fail with a version conflict unless the document is still at this version. Omit to edit the current version."
          }
        }
      }
    },
    {
      "name": "doc_move",
      "description": "Move and/or rename a document. Atomic publish: write to a temporary name in the same directory, then doc_move it onto the final name with overwrite=true. Requires ownership of the source document (and of the target document when overwrite=true replaces an existing one); a document with no recorded creator is shared and only the node ACL applies. A replaced document is moved to the recycle bin, never unlinked. The destination must be inside a library: no new name may appear on the root shelf (the human client files and renames there), while moving a document OUT of the root into a library is allowed.",
      "inputSchema": {
        "type": "object",
        "required": ["from", "to"],
        "properties": {
          "from": {
            "type": "string",
            "description": "Source document: doc_id (doc-xxxx) or relative path ending in .md."
          },
          "to": {
            "type": "string",
            "description": "Destination path ending in .md, e.g. \"研发/纪要.md\". Its directory must already exist; a path with no `/` targets the root shelf and is refused."
          },
          "overwrite": {
            "type": "boolean",
            "default": false,
            "description": "Replace the destination document when the name is already taken."
          }
        }
      }
    },
    {
      "name": "doc_remove",
      "description": "Delete a document into the recycle bin (recoverable, not purged). Requires ownership of the document; a document with no recorded creator is shared and only the node ACL applies.",
      "inputSchema": {
        "type": "object",
        "required": ["ref"],
        "properties": {
          "ref": {
            "type": "string",
            "description": "doc_id (doc-xxxx) or relative path ending in .md"
          }
        }
      }
    },
    {
      "name": "doc_mkdir",
      "description": "Create a sub-directory INSIDE an existing library. The parent must already exist; create levels one at a time. A path with no `/` names a root-level directory, and every directory on the root IS a library — libraries belong to the human client (icon, description and members have no MCP path at all), so such a call is always rejected, including `Projects` / `Workflows` / `Documents`. Do not attempt any top-level name; ask the user or the platform to create the library, then work below it.",
      "inputSchema": {
        "type": "object",
        "required": ["path"],
        "properties": {
          "path": {
            "type": "string",
            "description": "Full relative path of the new directory, e.g. \"研发/文档库\". Must sit inside an existing library, so it always contains at least one `/`."
          }
        }
      }
    },
    {
      "name": "doc_grep",
      "description": "Find WHERE a text occurs inside ONE document: matching lines with their 1-based line number, column, the line verbatim, and the character offset to pass to doc_read. Literal match by default (like grep -F); set regex=true for a pattern (like grep -E). One hit per line; report the full matching-line count even when the page is capped. This is the step before doc_edit: grep to locate, read the hit's window, then edit with the exact text. Requires view on the document.",
      "inputSchema": {
        "type": "object",
        "required": ["ref", "pattern"],
        "properties": {
          "ref": {
            "type": "string",
            "description": "Target document: doc_id (doc-xxxx) or relative path ending in .md, e.g. \"研发/纪要.md\"."
          },
          "pattern": {
            "type": "string",
            "description": "Text to find. Matched literally unless regex=true."
          },
          "regex": {
            "type": "boolean",
            "default": false,
            "description": "Treat pattern as a regular expression instead of literal text."
          },
          "ignore_case": {
            "type": "boolean",
            "default": false,
            "description": "Case-insensitive matching."
          },
          "context": {
            "type": "integer",
            "minimum": 0,
            "maximum": 20,
            "default": 0,
            "description": "Lines of context to return around each hit (capped at 20)."
          },
          "offset": {
            "type": "integer",
            "minimum": 0,
            "default": 0,
            "description": "How many matching lines to skip first (paging over hits). `notice` names the offset to resume from."
          },
          "limit": {
            "type": "integer",
            "minimum": 1,
            "maximum": 20,
            "default": 10,
            "description": "Maximum hits to return. `match_lines` reports the true total, and `truncated` is set when the page cut it short."
          }
        }
      }
    },
    {
      "name": "doc_search",
      "description": "Cross-directory keyword search over document titles and bodies. Title matches rank above content matches. Returns at most 20 hits per page (10 by default; envelope: total is null — search cannot count its matches — with offset / limit / returned / has_more / truncated? / notice? / hits[]); page with `offset`, or narrow the keyword. Hits are filtered to documents the caller may view.",
      "inputSchema": {
        "type": "object",
        "required": ["keyword"],
        "properties": {
          "keyword": { "type": "string", "minLength": 1 },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "doc_check_request",
      "description": "Poll the review status of a write that returned status \"pending_review\": pending | approved | rejected | expired. Returns the review note when reviewed.",
      "inputSchema": {
        "type": "object",
        "required": ["request_id"],
        "properties": {
          "request_id": {
            "type": "string",
            "pattern": "^r-[a-f0-9]{12}$",
            "description": "Request id returned by doc_write."
          }
        }
      }
    },
    {
      "name": "doc_list_requests",
      "description": "List review requests — the answer to \"what did I submit that is still waiting?\". doc_check_request needs a request_id, and that id only exists in the write response; if your context was compacted the pending change would otherwise be unreachable and unrevertible. Defaults to the pending queue. Use this at the start of a session to find changes waiting on a human, and before re-submitting work you are unsure about. One page is at most 20 entries (10 by default); the envelope reports total / has_more / truncated? / notice?.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "status": {
            "type": "string",
            "enum": ["pending", "approved", "rejected", "expired", "all"],
            "default": "pending",
            "description": "Review state to list. `all` drops the filter."
          },
          "reference": {
            "type": "string",
            "description": "Restrict to one document: a doc_id (doc-xxxx) or a library path ending in .md."
          },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "doc_list_trash",
      "description": "List deleted documents that can still be restored, each with the trash_id needed by doc_restore. doc_remove only moves a document to the trash — use this and doc_restore to undo a deletion instead of rewriting the file. One page is at most 20 entries (10 by default); the envelope reports total / has_more / truncated? / notice?.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "doc_restore",
      "description": "Restore a document from the trash back into the directory it was deleted from. Undo for doc_remove. Needs the same edit right the deletion needed. There is no purge tool: an agent can undo a deletion, never make one irreversible.",
      "inputSchema": {
        "type": "object",
        "required": ["trash_id"],
        "properties": {
          "trash_id": {
            "type": "string",
            "pattern": "^tr-[a-f0-9]{12}$",
            "description": "Trash slot id from doc_list_trash."
          }
        }
      }
    },
    {
      "name": "doc_rmdir",
      "description": "Remove an EMPTY directory. Refuses when the directory still holds documents or sub-directories, and never cascades: deleting a whole subtree by naming one path is how an information architecture disappears by accident. Empty it first, bottom-up. A path with no `/` names a library on the root shelf, which only the human client can change — that call is always rejected, even for a directory you created yourself.",
      "inputSchema": {
        "type": "object",
        "required": ["path"],
        "properties": {
          "path": {
            "type": "string",
            "description": "Relative directory path inside a library, e.g. \"研发/草稿\". Always contains a `/`: the library root and the libraries on it cannot be removed."
          }
        }
      }
    }
  ]
}"#;

/// 解析 manifest 中的工具数组（`tools/list` 响应体）。
pub fn manifest_tools() -> Vec<serde_json::Value> {
    let v: serde_json::Value =
        serde_json::from_str(DOC_TOOL_MANIFEST).expect("DOC_TOOL_MANIFEST must be valid JSON");
    v["tools"].as_array().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 结构闸：声明了 `limit` 的工具必须是分页形状——同时声明 `offset`，
    /// 且上限不超过 `MAX_PAGE`（唯一的例外是 `doc_read`：它不是列表，
    /// 是正文窗口，上限是 `MAX_TEXT_CHUNK`）。
    ///
    /// 靠人记住"新工具要分页"必然漂移；钉在 manifest 上，漏了直接红。
    #[test]
    fn every_limited_tool_is_paginated_and_capped() {
        use acowork_core::mcp_page::{DEFAULT_PAGE, MAX_PAGE, MAX_TEXT_CHUNK};
        for tool in manifest_tools() {
            let name = tool["name"].as_str().unwrap();
            let props = tool["inputSchema"]["properties"].as_object().unwrap();
            let Some(limit) = props.get("limit") else {
                continue;
            };
            assert!(
                props.contains_key("offset"),
                "`{name}` takes a limit but cannot resume: declare `offset`"
            );
            let (cap, default) = if name == "doc_read" {
                (MAX_TEXT_CHUNK, MAX_TEXT_CHUNK)
            } else {
                (MAX_PAGE, DEFAULT_PAGE)
            };
            assert_eq!(
                limit["maximum"].as_u64(),
                Some(cap as u64),
                "`{name}` must cap at {cap} in its schema"
            );
            assert_eq!(
                limit["default"].as_u64(),
                Some(default as u64),
                "`{name}` default must stay in sync with the code default ({default})"
            );
        }
    }

    #[test]
    fn manifest_parses_to_expected_tool_count() {
        let tools = manifest_tools();
        assert_eq!(
            tools.len(),
            15,
            "11 filesystem/review tools (incl. doc_edit, doc_grep) + 4 P2 additions (requests, trash, restore, rmdir)"
        );
        for t in &tools {
            assert!(t["name"].as_str().unwrap().starts_with("doc_"));
            assert!(t["description"].as_str().unwrap().len() > 10);
            assert_eq!(t["inputSchema"]["type"], "object");
        }
    }

    /// **The manifest and the implementation must agree on field names**, in
    /// both directions (design 32 §7 D2). Either direction is a real defect: a
    /// field the implementation accepts but the schema omits is invisible to
    /// the caller, and a field the schema promises but the server ignores makes
    /// the caller's input vanish without an error.
    #[test]
    fn manifest_properties_equal_impl_fields() {
        use std::collections::BTreeSet;

        let tools = manifest_tools();
        for (name, fields) in crate::mcp::tools::MANIFEST_FIELDS {
            let tool = tools
                .iter()
                .find(|t| t["name"].as_str() == Some(name))
                .unwrap_or_else(|| panic!("`{name}` is implemented but missing from the manifest"));
            let declared: BTreeSet<&str> = tool["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .keys()
                .map(|k| k.as_str())
                .collect();
            let implemented: BTreeSet<&str> = fields.iter().copied().collect();
            assert_eq!(
                declared,
                implemented,
                "`{name}`: manifest and implementation disagree (only-in-manifest: {:?}, only-in-impl: {:?})",
                declared
                    .difference(&implemented)
                    .copied()
                    .collect::<Vec<_>>(),
                implemented
                    .difference(&declared)
                    .copied()
                    .collect::<Vec<_>>(),
            );
        }
    }

    /// Every tool the server lists must be on the reconciliation table —
    /// otherwise the table is opt-in, and opt-in is how a schema drifts with
    /// nobody noticing.
    #[test]
    fn manifest_fields_cover_every_tool() {
        use std::collections::BTreeSet;

        let tools = manifest_tools();
        let covered: BTreeSet<&str> = crate::mcp::tools::MANIFEST_FIELDS
            .iter()
            .map(|(name, _)| *name)
            .collect();
        let unguarded: Vec<&str> = tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .filter(|name| !covered.contains(name))
            .collect();
        assert!(
            unguarded.is_empty(),
            "tools missing from MANIFEST_FIELDS (their schema is unreconciled): {unguarded:?}"
        );
        for (name, _) in crate::mcp::tools::MANIFEST_FIELDS {
            assert!(
                tools.iter().any(|t| t["name"].as_str() == Some(*name)),
                "unknown tool in MANIFEST_FIELDS: {name}"
            );
        }
    }

    /// The whole point of the redesign: governance must not appear in a tool
    /// name, and the "each use case gets its own verb" trio must be gone.
    #[test]
    fn governance_is_not_encoded_in_tool_names() {
        let names: Vec<String> = manifest_tools()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for banned in [
            "doc_add",
            "doc_submit_update",
            "doc_pull",
            "doc_append",
            "doc_review",
        ] {
            assert!(
                !names.contains(&banned.to_string()),
                "`{banned}` encodes a use case or a gate in the verb; use doc_write + policy instead (tools: {names:?})"
            );
        }
        for required in ["doc_write", "doc_edit", "doc_stat", "doc_move", "doc_remove"] {
            assert!(
                names.contains(&required.to_string()),
                "missing filesystem primitive `{required}` (tools: {names:?})"
            );
        }
    }
}
