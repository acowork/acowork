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
//!   to disk and slide the live trunk over them. The window moves **between**
//!   tool rounds, never inside one, because the in-flight round's messages are
//!   what the next request depends on.
//!
// ponytail: nothing fires an archive at the compaction threshold yet (ADR-129
// §"已知边界"): the archive side call shares the distill call sequence, and the
// ADR-060 `e2e_prompt_cache` fixture scripts the provider by call order, so one
// extra call derails that suite. Today the model drives archiving through the
// `context_archive` tool; the upgrade path is a `try` at
// `compact_history_if_needed`'s entry plus fall-through to the L1-L5 plan.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::agent::loop_::AgentLoop;
use crate::branch::layout::{self, DEFAULT_INDEX_WINDOW};
use crate::branch::projection;
use crate::branch::recall::RecallBudget;
use crate::tools::context_branch::{begin_turn, BranchHost};

/// Complete round trips the trunk must keep after an archive (design §2.6 rule
/// 2). Same number as [`crate::branch::boundary`]'s "keep the last two rounds",
/// stated once here for the live path.
pub(crate) const TRUNK_ROUNDS: usize = 2;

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
        let host = BranchHost {
            provider: Arc::clone(&self.core.provider),
            model,
            provider_label: self.current_provider().unwrap_or("unknown").to_string(),
            conversations_dir,
            session_id: session_id.clone(),
            identity: self.session.identity_context().map(|s| s.to_string()),
            window: DEFAULT_INDEX_WINDOW,
            budget: Arc::new(Mutex::new(RecallBudget::new(usable))),
            pages: Arc::new(Mutex::new(0)),
        };
        self.core.context_branches.register_host(&session_id, host);
    }

    /// Start of a user turn: reset the per-turn allowances and refresh the
    /// catalog the model reads.
    ///
    /// The catalog is re-rendered rather than remembered: `index.jsonl` is the
    /// only truth, and a job branch may have landed since the last render (a
    /// subagent completing while the session was idle).
    pub(crate) fn begin_branch_turn(&mut self) {
        let Some(session_id) = self.session_core.session_id.clone() else {
            return;
        };
        if let Some(host) = self.core.context_branches.host(&session_id) {
            begin_turn(&host);
        }
        let Some(dir) = self.branch_conversations_dir() else {
            return;
        };
        let session_dir = layout::session_dir(&dir, &session_id);
        let index = layout::read_index(&session_dir);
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
            if let Some(conv) = &self.session.conversation {
                conv.append_branch_index(
                    &commit.projection,
                    commit.keep_from_offset,
                    &commit.branch,
                );
            }
            let dropped = self.session.history.drop_archived_rounds(TRUNK_ROUNDS);
            self.session.history.set_branch_index(&commit.projection);
            tracing::info!(
                branch = %commit.branch,
                dropped,
                keep_from_offset = commit.keep_from_offset,
                "context branch committed: trunk slid"
            );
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
    use crate::branch::layout::BranchKind;
    use crate::conversation::{ConversationSession, SessionConfig};
    use crate::tools::context_branch::PendingCommit;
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

    /// The same loop, with the provider answering `answer` to every call — the
    /// archive side call is the only model call these tests make.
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

    #[test]
    fn a_committed_archive_slides_the_trunk_and_writes_the_anchor() {
        let (mut loop_, _dir) = agent_loop();
        seed_rounds(&mut loop_, 4);

        loop_.core.context_branches.push_commit(
            SID,
            PendingCommit {
                branch: "B-00001".to_string(),
                keep_from_offset: 4_096,
                projection: "B-00001 · 定下物理归档按段搬迁\n".to_string(),
            },
        );
        assert_eq!(loop_.apply_branch_commits(), 1);
        assert_eq!(
            loop_.apply_branch_commits(),
            0,
            "a drained commit must not be applied twice"
        );

        let messages = loop_.history().messages();
        assert_eq!(messages[0].role, MessageRole::System);
        assert_eq!(
            messages[0].content, "identity",
            "the system head stays first"
        );
        assert_eq!(
            messages[1].name.as_deref(),
            Some("branch_index"),
            "the catalog is the first non-system message"
        );
        assert!(
            messages[1].content.starts_with(projection::PROJECTION_FRAMING),
            "the model reads the catalog framed"
        );
        let contents: Vec<&str> = messages.iter().map(|m| m.content.as_str()).collect();
        assert!(!contents.contains(&"q1") && !contents.contains(&"q2"));
        assert!(contents.contains(&"q3") && contents.contains(&"q4"));

        // The anchor is on disk, with the trunk offset the next restore seeks to.
        let conv = loop_.session.conversation.clone().unwrap();
        let path = conv.session_path().to_path_buf();
        assert_eq!(layout::last_branch_anchor_offset(&path), Some(4_096));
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

    /// The whole chain, minus the provider's tool-call dispatch: the real
    /// `context_archive` tool commits the branch on disk, the loop — not the
    /// tool — slides the window between rounds.
    #[tokio::test]
    async fn the_archive_tool_commits_on_disk_and_the_loop_slides_the_window() {
        let answer = serde_json::json!({
            "brief": "确认相机权限走运行时申请，统一在 build_mobile.ps1",
            "conclusion": "确定 CAMERA 权限走运行时申请，统一走 build_mobile.ps1",
            "details": "细节：apps/acowork-mobile/src/… 第 42 行",
            "intents": ["把移动端相机权限配上", "CI 矩阵确认一下"],
        })
        .to_string();
        let (mut loop_, _dir) = agent_loop_answering(&answer);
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
            .execute_with_context(serde_json::json!({}), &ctx)
            .await
            .expect("tool runs");
        assert!(out.ok, "archive failed: {}", out.content);
        assert!(out.content.contains("B-00001"), "got {}", out.content);

        // The tool owns the disk transaction only: the in-memory trunk must not
        // move inside a tool round (the next request depends on it).
        assert!(
            loop_.history().messages().iter().any(|m| m.content == "q1"),
            "the window slid inside the tool round"
        );
        let dir = layout::session_dir(
            loop_.session.conversation.as_ref().unwrap().conversations_dir(),
            SID,
        );
        assert_eq!(layout::read_index(&dir).len(), 1, "the catalog is committed");

        // Between rounds the loop drains the queue and slides.
        assert_eq!(loop_.apply_branch_commits(), 1);
        let messages = loop_.history().messages();
        assert_eq!(messages[0].content, "identity");
        assert_eq!(messages[1].name.as_deref(), Some("branch_index"));
        let contents: Vec<&str> = messages.iter().map(|m| m.content.as_str()).collect();
        assert!(
            !contents.contains(&"q1") && !contents.contains(&"q2"),
            "archived rounds left the window: {contents:?}"
        );
        assert!(contents.contains(&"q3") && contents.contains(&"q4"));
    }

    fn notice(result: &str) -> SubagentNotice {
        SubagentNotice {
            job_id: "J-ephemeral".to_string(),
            state: SubagentState::Completed,
            label: "check the CI matrix".to_string(),
            prompt: "查清 CI 三平台构建矩阵".to_string(),
            model: "mock-model".to_string(),
            provider: "mock".to_string(),
            spent_tokens: 4_200,
            turns: 6,
            limits: SubagentLimits::default(),
            result: result.to_string(),
        }
    }

    #[test]
    fn a_long_job_result_becomes_one_line_and_a_job_branch() {
        let (mut loop_, _dir) = agent_loop();
        seed_rounds(&mut loop_, 2);
        let long = format!(
            "CI 三平台矩阵已确认：windows-latest / macos-14 / ubuntu-22.04\n\n{}",
            "细节行\n".repeat(1_500)
        );
        let text = loop_.job_notice_text(&notice(&long));

        assert!(
            text.chars().count() < 400,
            "a long result must cost one line, got {} chars: {text}",
            text.chars().count()
        );
        assert!(text.contains("J-00001 · "), "got {text}");
        assert!(text.contains("context_recall"));

        let conv = loop_.session.conversation.clone().unwrap();
        let session_dir = layout::session_dir(conv.conversations_dir(), SID);
        let index = layout::read_index(&session_dir);
        assert_eq!(index.len(), 1);
        assert_eq!(index[0].kind, BranchKind::Job);
        assert!(index[0].brief.starts_with("CI 三平台矩阵已确认"));
        assert!(
            std::fs::read_to_string(index[0].detail_path(&session_dir))
                .unwrap()
                .contains("细节行"),
            "the full result is the detail — nothing is lost"
        );
        // The catalog now names the job, so the next request can find it.
        let messages = loop_.history().messages();
        assert!(messages
            .iter()
            .any(|m| m.name.as_deref() == Some("branch_index")
                && m.content.contains("J-00001 · CI 三平台矩阵已确认")));
    }

    #[test]
    fn a_short_job_result_is_inlined_instead_of_costing_a_recall() {
        let (mut loop_, _dir) = agent_loop();
        seed_rounds(&mut loop_, 2);
        let short = "CI 三平台矩阵已确认：windows-latest / macos-14 / ubuntu-22.04";
        let text = loop_.job_notice_text(&notice(short));
        assert!(text.contains("--- result ---"), "got {text}");
        assert!(text.contains(short), "the whole result is in the trunk");
    }
}