//! Built-in tools module
//!
//! Phase 1: 13 built-in tools per design doc (12-tool-system.md)
//! Phase 4 (S4.4): +1 RAG tool (rag_query, registered in agent_init.rs when
//!                   manifest declares a RAG tool entry)
//!
//! | Tool | Permission |
//! |------|------------|
//! | http_request | network:<url> |
//! | web_fetch | network:<url> |
//! | shell | filesystem:exec |
//! | file_read | filesystem:read:<path> |
//! | file_write | filesystem:write:<path> |
//! | file_edit | filesystem:write:<path> |
//! | doc_reader | filesystem:read:<path> |
//! | image_read | filesystem:read:<path> |
//! | glob_search | filesystem:read:<path> |
//! | content_search | filesystem:read:<path> |
//! | intent_send | intent:send:<target> |
//! | chat_history_read | (no permission table entry) — participation is enforced server-side (design 27 §5.6) |
//! | rag_query | rag:query + network:<rag_url> (registered in agent_init.rs) |
//! | context_abandon | context:write - RETIRED (dead code, not registered) |
//! | ask_user_question | (no permission — LLM-initiated, always allowed) |
//! | self_evolve | (no permission table entry) — writes this agent's **instance layer**
//!   only (`config/agent_mcp.json`, `config/agent_config.json`, `skills/`); every
//!   write action asks a human through the approval chain first (ADR-124 §5) |
//! | codebase | (no permission table entry) - TEMPORARILY UNREGISTERED |
//!
//! ponytail: the `codebase` tool is temporarily out of the builtin
//! registry — it is neither registered at startup nor pushed
//! dynamically by `SessionManager::handle_lsp_relay_update`, and it is
//! absent from the wizard catalog (`acowork_core::tools::BUILTIN_TOOLS`).
//! The source stays (`tools/builtin/codebase.rs`) with its unit tests
//! live. To bring it back: re-add the `if let Some(endpoint)` push in
//! `all_builtin_tools`, the `Some(_) =>` arm of
//! `handle_lsp_relay_update`, `"codebase"` in
//! `CONDITIONALLY_REGISTERED_TOOL_NAMES`, and its `BUILTIN_TOOLS`
//! entry.

pub mod ask_user_question;
pub mod chat_history_read;
pub mod codebase;
pub mod content_search;
pub mod context_abandon;
pub mod doc_reader;
pub mod file_edit;
pub mod file_read;
pub mod file_write;
pub mod glob_search;
pub mod http_request;
pub mod image_read;
pub mod intent_send;
pub mod load_skill;
pub mod rag_query;
pub mod self_evolve;
pub mod shell;
pub mod todo_write;
pub mod web_fetch;

/// Names of builtin tools that may be **conditionally registered** —
/// present in the codebase and fully valid, but only constructed when a
/// runtime dependency is available at the moment of registration:
///
/// - `rag_query` — requires a manifest `[[tools]]` entry of `type = "rag"`
///
/// At startup (`agent_init.rs`) these tools can be absent from the code
/// registry even though the user has a persisted entry for them in
/// `agent_tools.json`. The persistence layer
/// ([`crate::agent_config::merge_tools_config`]) must NOT treat such an
/// entry as "removed by a Runtime upgrade" and drop it — dropping (and
/// then writing the merge result back to disk) would erase the user's
/// enable/disable preference. This constant is the single source of
/// truth for that distinction.
///
/// ponytail: `codebase` was removed from this list together with its
/// registration (temporarily unregistered — see the module header).
/// That is deliberate: a persisted `codebase` entry must now be dropped
/// by the startup merge and written back, so the stale row disappears
/// from the Tools panel instead of lingering as an unrenderable ghost.
pub const CONDITIONALLY_REGISTERED_TOOL_NAMES: &[&str] = &["rag_query"];

// ── Shared limits ──────────────────────────────────────────────────────

/// Maximum number of lines any single fragment-reader call may return.
///
/// Shared by [`file_read`] (optional `offset` / `limit`, default =
/// this cap) and [`doc_reader`] plain-text fallback (optional
/// `start_line` / `end_line`). The cap prevents one tool call from
/// dumping megabytes of source text into the LLM context — when more
/// is needed, paginate (`file_read` soft-clamps oversized `limit` and
/// emits a `[Next page: offset=…]` hint).
///
/// Set high enough (100 lines ≈ 2-4 KB of typical source) to keep most
/// real-world reads in one round-trip, low enough that two concurrent
/// near-cap results still fit well under [`crate::tools::output::MAX_OUTPUT_BYTES`]
/// (32 KB).
///
/// History: was 400, lowered to 100 to cut per-call token cost (most reads
/// never approached 400 lines; truncation by the 32 KB wrapper rarely fired).
pub const MAX_LINES_PER_CALL: usize = 100;

use acowork_core::tools::traits::Tool;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::tools::workspace_resolver::SharedResolver;

/// Create the standard built-in tools (without RAG).
///
/// Shell tools are registered dynamically based on platform detection:
/// - Windows: Git Bash (bash) + PowerShell, or just PowerShell if Git not found
/// - Linux/macOS: Single "shell" tool using system shell
///
/// # Arguments
/// * `resolver` - Workspace directory resolver (single source of truth)
/// * `tool_http_timeout_ms` - Default HTTP timeout in milliseconds for built-in tools
/// * `agent_home` - Agent home directory (from `config().work_dir`). Required by
///   `self_evolve` for instance-layer persistence — MCP configs and self-installed
///   skills are per-agent, stored under `{agent_home}/config|skills`, not
///   per-project. No fallback: must always be set explicitly.
/// * `self_evolve` - what the one self-change tool needs beyond paths: the
///   notifier (MCP reconnect), the agent-level dispatch channel (skill summary)
///   and the live-core slot (rename), so a change takes effect without a
///   restart (ADR-124 D9). Grouped in one struct so this facade does not grow a
///   parameter per dependency — the existing `IntentSendConfig` precedent.
///
/// ADR-094 / ADR-124 D5: `package_dir` is the agent's `.bot` package root and
/// `agent_home` is the same instance's `work_dir`. The `load_skill` tool needs
/// **both** — skills resolve across `<package_dir>/skills` (shipped layer) and
/// `<agent_home>/skills` (the instance's own writable layer).
/// The background-job registries the builtin tools need.
///
/// One `Arc` each, shared with `AgentCore`: the tools push jobs in, the agent
/// loop reads notices out, and the shell job manager also owns process
/// lifetime. They are deliberately kept together so "which registries does a
/// tool need" is one answer rather than a growing parameter list.
pub struct BackgroundJobs {
    /// ADR-126: shell soft-yield job registry.
    pub shell: Arc<crate::tools::shell_jobs::ShellJobManager>,
    /// Subagents: spawn / status / result plus completion notices.
    pub subagent: Arc<crate::tools::subagent::jobs::SubagentJobManager>,
    /// ADR-129: per-session branch hosts + pending trunk commits, shared by the
    /// three `context_*` tools and by `AgentCore` (the loop drains commits).
    pub branches: Arc<crate::tools::context_branch::ContextBranchRegistry>,
}

pub fn all_builtin_tools(
    resolver: &SharedResolver,
    tool_http_timeout_ms: u64,
    agent_home: String,
    intent_send_config: crate::tools::builtin::intent_send::IntentSendConfig,
    package_dir: PathBuf,
    self_evolve: self_evolve::SelfEvolveDeps,
    // Background-job registries (ADR-126 shells + subagents). Grouped in one
    // struct because both are "the same kind of thing" — a registry the loop
    // and the tools share — and because a parameter per registry would push
    // this facade past the argument count clippy tolerates.
    jobs: BackgroundJobs,
) -> Vec<Arc<dyn Tool>> {
    // Register shell tools based on platform detection
    let shell_tools: Vec<Arc<dyn Tool>> = crate::platform::detected_shells()
        .into_iter()
        .map(|s| {
            Arc::new(shell::ShellTool::new(
                &s.tool_name,
                &s.display_name,
                &s.binary,
                &s.path,
                &s.arg,
                Arc::clone(&jobs.shell),
            )) as Arc<dyn Tool>
        })
        .collect();

    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(http_request::HttpRequestTool::new()),
        Arc::new(web_fetch::WebFetchTool::with_timeout(
            Duration::from_millis(tool_http_timeout_ms),
        )),
        Arc::new(file_read::FileReadTool::new()),
        Arc::new(file_write::FileWriteTool::new()),
        Arc::new(file_edit::FileEditTool::new()),
        Arc::new(doc_reader::DocReaderTool::new()),
        Arc::new(image_read::ImageReadTool::new()),
        Arc::new(glob_search::GlobSearchTool::new(resolver)),
        Arc::new(content_search::ContentSearchTool::new(resolver)),
        Arc::new(intent_send::IntentSendTool::new(intent_send_config.clone())),
        Arc::new(chat_history_read::ChatHistoryReadTool::new(intent_send_config)),
        Arc::new(ask_user_question::AskUserQuestionTool::new()),
        Arc::new(todo_write::TodoWriteTool::new()),
        Arc::new(load_skill::LoadSkillTool::new(
            package_dir.clone(),
            PathBuf::from(&agent_home),
        )),
        Arc::new(self_evolve::SelfEvolveTool::new(
            agent_home,
            package_dir,
            self_evolve,
        )),
        // Subagent background jobs: one spawn, one control tool (design
        // `子代理异步任务工具-技术方案` §3).
        Arc::new(crate::tools::subagent::tools::SubagentSpawnTool::new(
            Arc::clone(&jobs.subagent),
        )),
        Arc::new(crate::tools::subagent::tools::SubagentControlTool::new(
            Arc::clone(&jobs.subagent),
        )),
    ];
    // ADR-129: archive / catalog / recall. Registered from the job registries
    // above so the tool instances and the loop share one per-session ledger.
    tools.extend(crate::tools::context_branch::tools::all_tools(
        Arc::clone(&jobs.branches),
    ));

    // Append platform-specific shell tools
    tools.extend(shell_tools);
    tools
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::workspace_resolver::WorkspaceResolver;

    /// Build a minimal set of dependencies for `all_builtin_tools` testing.
    /// Most dependencies are empty/default so the test focuses on the
    /// builtin tool registration surface.
    ///
    /// The full builtin registry, assembled with default dependencies.
    fn test_tools() -> Vec<Arc<dyn Tool>> {
        let dir = tempfile::tempdir().unwrap();
        let resolver = Arc::new(std::sync::RwLock::new(WorkspaceResolver::new(
            dir.path().to_str().unwrap(),
        )));
        all_builtin_tools(
            &resolver,
            30_000,
            "/tmp/test-agent".to_string(),
            crate::tools::builtin::intent_send::IntentSendConfig {
                instance_id: "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c".to_string(),
                gateway_host: "127.0.0.1".to_string(),
                node_token: String::new(),
            },
            // ADR-094: the `load_skill` tool is constructed with a package
            // dir; in tests we point it at an empty tempdir (no skills/
            // subdir) so it returns an empty registry.
            dir.path().to_path_buf(),
            // ADR-124 D9: no live dispatch channel / core in a unit test —
            // `self_evolve` degrades to "on-disk file is authoritative",
            // which is exactly the path a rejected dispatch takes.
            self_evolve::SelfEvolveDeps {
                agent_id: "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c".to_string(),
                notifier: None,
                changes: None,
                dispatch: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
                core_slot: std::sync::Arc::new(std::sync::RwLock::new(None)),
            },
            BackgroundJobs {
                shell: Arc::new(crate::tools::shell_jobs::ShellJobManager::new(dir.path())),
                subagent: Arc::new(crate::tools::subagent::jobs::SubagentJobManager::new()),
                branches: Arc::new(
                    crate::tools::context_branch::ContextBranchRegistry::new(),
                ),
            },
        )
    }

    /// Collect tool names from a `Vec<Arc<dyn Tool>>`.
    fn tool_names(tools: &[Arc<dyn Tool>]) -> Vec<String> {
        let mut names: Vec<String> = tools.iter().map(|t| t.spec().name).collect();
        names.sort();
        names
    }

    #[test]
    fn test_all_builtin_tools_does_not_register_codebase() {
        // `codebase` is temporarily unregistered (module header): it must
        // not reach the LLM tool surface. This is the smallest check that
        // fails if someone re-adds the registration without also restoring
        // the `codebase` branch in `handle_lsp_relay_update` and the
        // `BUILTIN_TOOLS` catalog entry.
        let tools = test_tools();

        let names = tool_names(&tools);
        assert!(
            !names.contains(&"codebase".to_string()),
            "codebase must NOT be registered (temporarily out of the registry); got: {:?}",
            names
        );
    }

    #[test]
    fn test_all_builtin_tools_does_not_register_compression_tools() {
        // Tool compression (ADR-052) has been retired from the LLM-facing
        // tool surface (ADR-061 §10). `context_retrieve` was deleted
        // outright once it turned out to scan every session file instead of
        // the current one; `context_abandon` survives as dead code.
        let tools = test_tools();

        let names = tool_names(&tools);
        assert!(
            !names.contains(&"context_abandon".to_string()),
            "context_abandon must NOT be registered (compression retired); got: {:?}",
            names
        );
    }

    #[test]
    fn test_all_builtin_tools_default_includes_core_tools() {
        // Regression: platform-tool changes only affect the compression
        // tools; all other core tools are always present.
        let tools = test_tools();

        let names = tool_names(&tools);
        // Core tools that must always be present (sanity check)
        for required in [
            "http_request",
            "web_fetch",
            "file_read",
            "file_write",
            "file_edit",
            "doc_reader",
            "image_read",
            "glob_search",
            "content_search",
            "intent_send",
            "ask_user_question",
            "todo_write",
            // ADR-124 §9 S4: one self-evolve tool replaces `mcp_install` +
            // `mcp_uninstall`; those two must not come back.
            "self_evolve",
            // ADR-094: load_skill is unconditionally registered
            // (it's a builtin tool, not a conditionally-registered
            // one like `rag_query` which needs a manifest RAG entry).
            "load_skill",
        ] {
            assert!(
                names.contains(&required.to_string()),
                "Core tool {required} should always be registered; got: {:?}",
                names
            );
        }
    }

    /// ADR-124 §9 S4 — the registry and the wizard catalog swap together.
    ///
    /// Two halves in one test because either one alone can be "fixed" while
    /// the other still lists a tool that no longer exists (or hides one that
    /// does): the registry is what the model can call, `BUILTIN_TOOLS` is what
    /// the panel renders.
    #[test]
    fn test_self_evolve_swap_is_complete_in_registry_and_catalog() {
        let tools = test_tools();
        let names = tool_names(&tools);

        assert!(
            names.contains(&"self_evolve".to_string()),
            "self_evolve must be registered; got: {:?}",
            names
        );

        for gone in ["mcp_install", "mcp_uninstall"] {
            assert!(
                !names.contains(&gone.to_string()),
                "{gone} was replaced by self_evolve and must not be registered; got: {:?}",
                names
            );
            assert!(
                !acowork_core::tools::BUILTIN_TOOLS
                    .iter()
                    .any(|t| t.name == gone),
                "{gone} must be gone from BUILTIN_TOOLS too"
            );
        }

        let entry = acowork_core::tools::BUILTIN_TOOLS
            .iter()
            .find(|t| t.name == "self_evolve")
            .expect("self_evolve must be a catalog entry (the panel reads this)");
        assert_eq!(entry.group, Some("Self"));
        assert!(
            !entry.default_enabled,
            "self_evolve is opt-in: who wants it enables it"
        );
    }

    // ── Cross-constraint invariants ────────────────────────────────
    //
    // These constants are referenced from multiple tools. Drift between
    // them would silently break contracts. The static checks below catch
    // obvious misconfigurations at compile time / test time rather than
    // at runtime when an LLM session mysteriously fails.

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn max_lines_per_call_leaves_headroom_for_other_context() {
        // 100 lines × ~80 bytes (typical source) ≈ 8 KB. Two concurrent
        // fragment-reader results at the upper bound would saturate
        // the per-tool cap, leaving no room for history / system prompt.
        // The realistic guarantee is enforced by `output::truncate_output`
        // as a final safety net in both `file_read` and `doc_reader`,
        // but we still want the *nominal* case to fit comfortably.
        //
        // Bound: MAX_LINES_PER_CALL × 100 bytes (pathological source) <
        // 2 × MAX_OUTPUT_BYTES. Anything tighter would force truncation
        // on every call.
        let nominal = MAX_LINES_PER_CALL * 100;
        assert!(
            nominal <= crate::tools::output::MAX_OUTPUT_BYTES * 2,
            "MAX_LINES_PER_CALL ({}) × 100 bytes = {} must fit under 2 × MAX_OUTPUT_BYTES ({} bytes); \
             otherwise every paged fragment-read needs truncation",
            MAX_LINES_PER_CALL,
            nominal,
            crate::tools::output::MAX_OUTPUT_BYTES * 2
        );
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn max_lines_per_call_is_a_positive_value() {
        // These are constant comparisons today, but kept as runtime
        // asserts so future constant changes produce a clear test
        // failure with the actual values, rather than a confusing
        // compile-time panic.
        assert!(MAX_LINES_PER_CALL > 0);
        // And not absurdly large either — if it's > MAX_OUTPUT_BYTES
        // then file_read's per-line summary format alone blows the cap.
        assert!(
            MAX_LINES_PER_CALL * 20 < crate::tools::output::MAX_OUTPUT_BYTES,
            "MAX_LINES_PER_CALL ({}) must be small enough that 20-char lines \
             fit under MAX_OUTPUT_BYTES ({} bytes)",
            MAX_LINES_PER_CALL,
            crate::tools::output::MAX_OUTPUT_BYTES
        );
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn shell_budget_is_a_strict_subset_of_global_cap() {
        // Cross-file invariant: the shell tool's head+tail budget must
        // stay well under the global cap so a single shell call never
        // single-handedly blows context.
        let shell_budget =
            crate::tools::output::MAX_SHELL_HEAD_BYTES + crate::tools::output::MAX_SHELL_TAIL_BYTES;
        assert!(
            shell_budget < crate::tools::output::MAX_OUTPUT_BYTES,
            "shell head+tail budget ({} bytes) must be < MAX_OUTPUT_BYTES ({} bytes)",
            shell_budget,
            crate::tools::output::MAX_OUTPUT_BYTES
        );
    }
}
