//! Host-side wiring for context branches — the **business layer** between the
//! agent loop and `crate::branch` / `crate::agent::archive`.
//!
//! Three jobs, all of them the loop's and none of them a tool's:
//!
//! - [`AgentLoop::register_branch_host`] — publish this session's provider,
//!   model, language and recall ledger so the three `context_*` tools can act
//!   on the same session the loop is running. Same shape as
//!   [`crate::agent::subagent_host`], same reason (tool instances are shared by
//!   every session of the agent).
//! - [`AgentLoop::begin_branch_turn`] — a new user turn: reset the per-turn
//!   recall/page allowances and re-render the catalog from `index.jsonl`.
//! - [`AgentLoop::apply_branch_commits`] — drain the archives a tool committed
//!   to disk and clear the live trunk to `[header] + [projection]`. The window
//!   moves **after the round closes**, never inside a tool round: the in-flight
//!   answer still needs the context it was generated from, and a mid-round
//!   rewrite is the one thing that could lose a message.
//!
// Nothing here calls a model. The automatic half of archiving is a *nudge*: at
// [`crate::agent::loop_context::ARCHIVE_NUDGE_PERCENT`] of the window the loop
// injects a user-voice message asking for a `context_archive` call
// ([`crate::agent::loop_context::AgentLoop::inject_archive_nudge`]). If the model
// ignores it, the old L1–L5 compression still fires at 90% — a fallback, not a
// conflict, because archiving reads the in-memory context rather than a
// compression artifact.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::agent::loop_::{AgentLoop, ChunkEvent};
use crate::branch::layout::{self, DEFAULT_INDEX_WINDOW};
use crate::branch::projection;
use crate::branch::recall::RecallBudget;
use crate::tools::context_branch::{begin_turn, catalog, BranchHost};

impl AgentLoop {
    /// `{work_dir}/conversations` for this session, when it has a writer.
    fn branch_conversations_dir(&self) -> Option<PathBuf> {
        self.session
            .conversation
            .as_ref()
            .map(|c| c.conversations_dir().to_path_buf())
    }

    /// Publish this round's branch host.
    ///
    /// Called once per tool round, next to `register_subagent_host`: the
    /// registry keeps the previous round's recall ledger so the session-level
    /// ceilings survive the round, and replaces everything else.
    pub(crate) fn register_branch_host(&self) {
        let Some(session_id) = self.session_core.session_id.clone() else {
            return;
        };
        let Some(conversations_dir) = self.branch_conversations_dir() else {
            return;
        };
        let model = self.resolve_current_model(None);
        // design §10: usable = (window − output reserve) × 0.85. The trim
        // budget is already the reserve-subtracted window, so only the 0.85
        // honesty factor is applied here.
        let usable = (self.context_trim_budget(&model) as f64 * 0.85) as u64;
        // The archive span is the in-memory trunk, serialized once per tool
        // round. Cheap enough (the trunk is window-bounded) and it keeps the
        // archive transaction off the disk entirely.
        let trunk = self
            .session
            .history
            .messages()
            .iter()
            .map(|m| serde_json::to_string(m).unwrap_or_default())
            .collect::<Vec<_>>();
        let session_dir = layout::session_dir(&conversations_dir, &session_id);
        let host = BranchHost {
            conversations_dir,
            session_id: session_id.clone(),
            // Read the catalog here, once per session load — not per turn and
            // not per request.
            index: Arc::new(Mutex::new(layout::read_index(&session_dir))),
            trunk: Arc::new(Mutex::new(trunk)),
            window: DEFAULT_INDEX_WINDOW,
            budget: Arc::new(Mutex::new(RecallBudget::new(usable))),
            pages: Arc::new(Mutex::new(0)),
        };
        self.core.context_branches.register_host(&session_id, host);
    }

    /// Start of a user turn: reset the per-turn allowances and re-render the
    /// catalog the model reads from the session's in-memory copy.
    ///
    /// No disk read: the catalog is loaded when the session loads and updated
    /// when an archive commits ([`Self::apply_branch_commits`]). A finished
    /// subagent job deliberately does not touch it — its row enters the catalog
    /// at the next archive, one appended batch, so the cached prompt prefix
    /// stays valid (ADR-129 §5.2).
    pub(crate) fn begin_branch_turn(&mut self) {
        let Some(session_id) = self.session_core.session_id.clone() else {
            return;
        };
        let Some(host) = self.core.context_branches.host(&session_id) else {
            return;
        };
        begin_turn(&host);
        let index = catalog(&host);
        if index.is_empty() {
            return;
        }
        self.session
            .history
            .set_branch_index(&projection::render(&index, DEFAULT_INDEX_WINDOW));
    }

    /// Apply the archives the tools committed during the round just finished.
    ///
    /// For each queued commit: persist the projection anchor (with the trunk's
    /// byte offset, so the next restore starts there instead of replaying the
    /// archived rows), drop the archived rounds from the in-memory history, and
    /// install the freshly rendered catalog as the first non-system message.
    ///
    /// Returns how many commits were applied.
    pub(crate) fn apply_branch_commits(&mut self) -> usize {
        let Some(session_id) = self.session_core.session_id.clone() else {
            return 0;
        };
        let commits = self.core.context_branches.take_commits(&session_id);
        if commits.is_empty() {
            return 0;
        }
        let mut applied = 0;
        for commit in commits {
            // The commit, in the only order that leaves one copy of the rows:
            // the branch artifacts are already durable (`archive::perform`), so
            // the log drops the span it just handed over. No anchor row, no
            // boundary inference — the log simply holds what is not archived.
            if let Some(conv) = &self.session.conversation {
                conv.truncate_front(commit.keep_from_offset);
            }
            // Memory is cleared to `[header] + [projection]`: the projection is
            // what the next request sees instead of the archived messages. The
            // log has already dropped them (above), so memory and disk agree on
            // what this session still holds.
            let dropped = self.session.history.clear_to_projection(&commit.projection);
            tracing::info!(
                branch = %commit.branch,
                dropped,
                keep_from_offset = commit.keep_from_offset,
                "context branch committed: trunk slid"
            );
            // The doorbell, and it has to ring here rather than in the tool: the
            // branch artifacts, the catalog row and the truncated log are all in
            // place by now, so a client that re-reads on this event cannot see a
            // half-applied archive.
            let _ = self.session_core.try_send_chunk(ChunkEvent::ArchiveComplete {
                branch_id: commit.branch.clone(),
            });
            applied += 1;
        }
        applied
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use acowork_core::providers::mock::MockProvider;
    use acowork_core::providers::traits::MessageRole;

    use super::*;
    use crate::agent::agent_core::BuiltinToolEntry;
    use crate::conversation::{ConversationSession, SessionConfig};
    use crate::tools::subagent::jobs::{SubagentLimits, SubagentNotice, SubagentState};

    const SID: &str = "sess-branch-host";

    fn manifest() -> acowork_core::AgentManifest {
        acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.branch"
            version = "1.0.0"
            name = "Branch Test"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"

            [llm]
            provider = "mock"
            model = "mock-model"
            "#,
        )
        .unwrap()
    }

    fn budget() -> acowork_core::Budget {
        acowork_core::Budget {
            daily_tokens: Some(10_000_000),
            monthly_tokens: None,
            daily_cost_usd: None,
            monthly_cost_usd: None,
            exceeded_action: "warn".to_string(),
        }
    }

    /// A real loop on a real temp work dir, with a real conversation writer.
    fn agent_loop() -> (AgentLoop, tempfile::TempDir) {
        agent_loop_answering("ok")
    }

    /// The same loop, with the provider answering `answer` to every call. Nothing
    /// in the archive path consumes it — the archive is a tool call — the fixture
    /// exists because a real loop needs *a* provider.
    fn agent_loop_answering(answer: &str) -> (AgentLoop, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let committed = Arc::new(AtomicUsize::new(0));
        let (conv, _config_rx, _state_rx) = ConversationSession::new(
            dir.path(),
            SID,
            SessionConfig {
                agent_id: "com.test.branch".to_string(),
                workspace_id: None,
                model: Some("mock-model".to_string()),
                provider: Some("mock".to_string()),
            },
            0,
            committed,
        )
        .expect("conversation session");
        let provider = Arc::new(MockProvider::single_text(answer));
        let (mut loop_, _inbound) = AgentLoop::new(
            crate::config::RuntimeConfig::default(),
            manifest(),
            provider,
            Vec::<BuiltinToolEntry>::new(),
            budget(),
            None,
            Some(Arc::new(conv)),
        );
        loop_.session_core.session_id = Some(SID.to_string());
        (loop_, dir)
    }

    fn seed_rounds(loop_: &mut AgentLoop, rounds: usize) {
        loop_
            .history_mut()
            .append(acowork_core::providers::traits::ChatMessage {
                role: MessageRole::System,
                content: "identity".to_string(),
                ..Default::default()
            });
        for i in 1..=rounds {
            loop_
                .history_mut()
                .append(acowork_core::providers::traits::ChatMessage::user(format!("q{i}")));
            loop_
                .history_mut()
                .append(acowork_core::providers::traits::ChatMessage {
                    role: MessageRole::Assistant,
                    content: format!("a{i}"),
                    ..Default::default()
                });
        }
    }

    /// Four rounds on disk *and* in memory, as a real turn leaves them.
    async fn seed_disk_and_memory(loop_: &mut AgentLoop, rounds: usize) {
        let conv = loop_.session.conversation.clone().unwrap();
        loop_
            .history_mut()
            .append(acowork_core::providers::traits::ChatMessage {
                role: MessageRole::System,
                content: "identity".to_string(),
                ..Default::default()
            });
        conv.append_message("system", "identity", None);
        for i in 1..=rounds {
            loop_
                .history_mut()
                .append(acowork_core::providers::traits::ChatMessage::user(format!("q{i}")));
            conv.append_message("user", &format!("q{i}"), None);
            loop_
                .history_mut()
                .append(acowork_core::providers::traits::ChatMessage {
                    role: MessageRole::Assistant,
                    content: format!("a{i}"),
                    ..Default::default()
                });
            conv.append_message("assistant", &format!("a{i}"), None);
        }
        conv.flush_pending().await.unwrap();
    }

    fn archive_args() -> serde_json::Value {
        serde_json::json!({
            "goal": "把移动端相机权限配上",
            "conclusion": "确定 CAMERA 权限走运行时申请，统一走 build_mobile.ps1",
            "evidence": [
                "dev/android/build_mobile.ps1:42 — 加了 CAMERA 权限",
                "`cargo test -p acowork-runtime branch::` 全绿"
            ]
        })
    }

    /// The whole chain, minus the provider's tool-call dispatch: the real
    /// `context_archive` tool commits the branch on disk, the loop — not the
    /// tool — clears the window after the round.
    #[tokio::test]
    async fn the_archive_tool_commits_on_disk_and_the_loop_slides_the_window() {
        let (mut loop_, _dir) = agent_loop();
        seed_disk_and_memory(&mut loop_, 4).await;
        loop_.register_branch_host();

        let registry = Arc::clone(&loop_.core.context_branches);
        let tool = crate::tools::context_branch::tools::all_tools(registry)
            .into_iter()
            .find(|t| t.spec().name == crate::tools::context_branch::TOOL_ARCHIVE)
            .expect("archive tool");
        let ctx = acowork_core::tools::traits::ToolContext {
            session_id: Some(SID.to_string()),
            ..Default::default()
        };

        let out = tool
            .execute_with_context(archive_args(), &ctx)
            .await
            .expect("tool runs");
        assert!(out.ok, "archive failed: {:?} {}", out.error, out.content);
        assert!(out.content.contains("B-00001"), "got {}", out.content);

        // The tool owns the disk transaction only: the in-memory trunk must not
        // move inside a tool round (the in-flight answer depends on it).
        assert!(
            loop_.history().messages().iter().any(|m| m.content == "q1"),
            "the window slid inside the tool round"
        );
        let dir = layout::session_dir(
            loop_.session.conversation.as_ref().unwrap().conversations_dir(),
            SID,
        );
        assert_eq!(layout::read_index(&dir).len(), 1, "the catalog is committed");

        // After the round the loop drains the queue and clears the window.
        assert_eq!(loop_.apply_branch_commits(), 1);
        assert_eq!(
            loop_.apply_branch_commits(),
            0,
            "a drained commit must not be applied twice"
        );
        let messages = loop_.history().messages();
        assert_eq!(messages[0].role, MessageRole::System);
        assert_eq!(messages[0].content, "identity", "the system head stays first");
        assert_eq!(
            messages[1].name.as_deref(),
            Some("branch_index"),
            "the catalog is the first non-system message"
        );
        assert!(
            messages[1].content.starts_with(projection::PROJECTION_FRAMING),
            "the model reads the catalog framed"
        );
        assert_eq!(messages.len(), 2, "nothing is held back: the archive is the boundary");
        assert!(messages[1].content.contains("B-00001"));

        // Archiving is a move, not a copy: the span left the log, which now holds
        // only what has not been archived. No anchor row, no boundary to infer.
        let conv = loop_.session.conversation.clone().unwrap();
        let path = conv.session_path().to_path_buf();
        let log = std::fs::read_to_string(&path).unwrap();
        assert!(
            !log.contains("\"content\":\"q1\""),
            "the archived rows are still in the log: {log}"
        );
        assert!(
            crate::branch::store::read_raw(conv.conversations_dir(), SID, "B-00001", 0, 100)
                .is_some_and(|(rows, _)| rows.iter().any(|r| r.contains("q1"))),
            "the audit copy holds what the log gave up"
        );
    }

    /// ADR-129 §5: the archive's own row is not a transcript row.
    ///
    /// A tool round writes the `tool_call` row before it runs the tool and the
    /// `tool_result` row after — so the cut point taken during execution falls
    /// *between* them, and before this rule the transcript kept a `tool_result`
    /// with no call beside the card that already folded it away.
    #[tokio::test]
    async fn a_committed_archive_leaves_no_tool_row_behind() {
        let (mut loop_, _dir) = agent_loop();
        seed_disk_and_memory(&mut loop_, 4).await;
        loop_.register_branch_host();
        let conv = loop_.session.conversation.clone().unwrap();
        let args = archive_args();

        // The dispatch half of the round: the call row is on disk before the
        // tool runs (flushed, so the cut point the archive takes is past it).
        conv.append_message_with_id(
            "tool_call",
            &args.to_string(),
            Some(serde_json::json!({
                "tool_name": crate::tools::context_branch::TOOL_ARCHIVE,
                "tool_call_id": "call-1",
            })),
            Some("call-1".to_string()),
        );
        conv.flush_pending().await.unwrap();

        let tool = crate::tools::context_branch::tools::all_tools(Arc::clone(
            &loop_.core.context_branches,
        ))
        .into_iter()
        .find(|t| t.spec().name == crate::tools::context_branch::TOOL_ARCHIVE)
        .expect("archive tool");
        let out = tool
            .execute_with_context(
                args.clone(),
                &acowork_core::tools::traits::ToolContext {
                    session_id: Some(SID.to_string()),
                    ..Default::default()
                },
            )
            .await
            .expect("tool runs");
        assert!(out.ok, "archive failed: {:?}", out.error);

        // The loop's order, in the loop's order: slide, then write the rows.
        let archived = loop_.apply_branch_commits() > 0;
        assert!(archived, "the commit must have been applied");
        let call = acowork_core::providers::traits::ToolCall {
            id: "call-1".to_string(),
            call_type: "function".to_string(),
            function: acowork_core::providers::traits::FunctionCall {
                name: crate::tools::context_branch::TOOL_ARCHIVE.to_string(),
                arguments: args.to_string(),
            },
        };
        let output = crate::agent::loop_tools::ToolOutput::from((out.content.clone(), false));
        loop_.persist_and_emit_tool_results(&[call], &[output], archived);
        conv.flush_pending().await.unwrap();

        let log = std::fs::read_to_string(conv.session_path()).unwrap();
        assert!(
            !log.contains(crate::tools::context_branch::TOOL_ARCHIVE),
            "the archive left a row behind: {log}"
        );

        // What the client reads is the card and nothing else: two synthesised
        // rows (`goal` / `conclusion`), no orphan tool_result between them.
        let page = crate::transcript::stream::read_page(
            conv.conversations_dir(),
            SID,
            0,
            50,
            false,
            crate::conversation::PageUnit::Rows,
        )
        .expect("timeline");
        let shape: Vec<(&str, Option<&str>)> = page
            .messages
            .iter()
            .map(|(_, e)| (e.role.as_str(), e.kind.as_deref()))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("user", Some(crate::transcript::stream::KIND_BRANCH)),
                ("assistant", Some(crate::transcript::stream::KIND_BRANCH)),
            ],
            "the transcript is the archive card, not the call that made it"
        );
    }

    fn notice(result: &str) -> SubagentNotice {
        SubagentNotice {
            job_id: "J-ephemeral".to_string(),
            state: SubagentState::Completed,
            label: "check the CI matrix".to_string(),
            prompt: "查清 CI 三平台构建矩阵".to_string(),
            result: result.to_string(),
            model: "mock-model".to_string(),
            provider: "mock".to_string(),
            spent_tokens: 4,
            turns: 2,
            limits: SubagentLimits::default(),
        }
    }

    /// A finished job writes its artifacts and **one trunk line** — the index is
    /// deliberately untouched, because it sits ahead of the conversation in the
    /// request and a mid-session write there would break the prompt cache.
    #[tokio::test]
    async fn a_finished_job_writes_its_files_and_one_trunk_line_but_no_index_row() {
        let (mut loop_, _dir) = agent_loop();
        seed_rounds(&mut loop_, 2);
        loop_.register_branch_host();

        let result = serde_json::json!({
            "goal": "查清 CI 三平台构建矩阵",
            "conclusion": "windows-latest / macos-14 / ubuntu-22.04",
            "evidence": ["`.github/workflows/ci.yml:12` — matrix 三平台"]
        })
        .to_string();
        let stored = loop_
            .store_job_notice(&notice(&result))
            .expect("the job artifacts are written");
        let text = &stored.text;
        assert!(text.contains("job_id=J-00001"), "got {text}");
        assert_eq!(stored.branch_id, "J-00001");
        assert_eq!(stored.goal, "查清 CI 三平台构建矩阵");
        assert_eq!(stored.conclusion, "windows-latest / macos-14 / ubuntu-22.04");
        assert!(
            !text.contains("matrix 三平台"),
            "the evidence is behind a recall, not in the trunk: {text}"
        );

        let session_dir = layout::session_dir(
            loop_.session.conversation.as_ref().unwrap().conversations_dir(),
            SID,
        );
        assert!(session_dir.join("jobs/J-00001.result.json").exists());
        assert!(session_dir.join("jobs/J-00001.result.md").exists());
        assert!(
            layout::read_index(&session_dir).is_empty(),
            "the job must not touch the catalog: that is the cache-prefix rule"
        );

        // The next archive folds it in, ahead of its own row.
        let tool = crate::tools::context_branch::tools::all_tools(Arc::clone(
            &loop_.core.context_branches,
        ))
        .into_iter()
        .find(|t| t.spec().name == crate::tools::context_branch::TOOL_ARCHIVE)
        .expect("archive tool");
        let ctx = acowork_core::tools::traits::ToolContext {
            session_id: Some(SID.to_string()),
            ..Default::default()
        };
        let out = tool
            .execute_with_context(archive_args(), &ctx)
            .await
            .expect("tool runs");
        assert!(out.ok, "{:?}", out.error);
        let ids: Vec<String> = layout::read_index(&session_dir)
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids, vec!["J-00001", "B-00001"]);
    }

    /// ADR-129 §5.1: the loop asks, in the user's voice, once per archive cycle.
    #[tokio::test]
    async fn the_archive_nudge_fires_once_per_cycle_and_only_near_the_line() {
        let (mut loop_, _dir) = agent_loop();
        seed_rounds(&mut loop_, 2);

        // Far from the line: nothing is injected.
        assert!(!loop_.should_nudge_archive(100_000, 50_000));
        assert!(loop_.should_nudge_archive(100_000, 80_000));
        assert!(loop_.should_nudge_archive(100_000, 95_000));

        assert!(loop_.inject_archive_nudge(), "first nudge goes in");
        let nudges = |loop_: &AgentLoop| {
            loop_
                .history()
                .messages()
                .iter()
                .filter(|m| {
                    m.content
                        .starts_with(crate::prompt::ARCHIVE_NUDGE_PREFIX)
                })
                .count()
        };
        assert_eq!(nudges(&loop_), 1);
        assert!(
            !loop_.inject_archive_nudge(),
            "a second nudge in the same cycle would just cost a round"
        );
        assert_eq!(nudges(&loop_), 1);

        // It is a system notice, not a user message: archiving must not count it
        // as one of the user's actual requests.
        let nudge = loop_
            .history()
            .messages()
            .iter()
            .find(|m| m.content.starts_with(crate::prompt::ARCHIVE_NUDGE_PREFIX))
            .expect("nudge")
            .clone();
        assert!(
            !nudge.is_user_authored(),
            "the nudge must not masquerade as the user"
        );

        // After an archive the cycle restarts: one more nudge is allowed.
        loop_.history_mut().append(
            acowork_core::providers::traits::ChatMessage {
                role: MessageRole::User,
                content: "B-00001 · 目录".to_string(),
                name: Some(acowork_core::message_origin::BRANCH_INDEX_NAME.to_string()),
                ..Default::default()
            },
        );
        assert!(loop_.inject_archive_nudge(), "a new cycle may nudge again");
    }
}
