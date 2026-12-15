//! `GET /search` — single-agent aggregate search (ADR-081 §4.1).
//!
//! Parses the query, snaps the late-bind slots, and calls
//! [`crate::service::GlobalSearchService::aggregate`]. Conversation, file,
//! and git run together inside that call.
//!
//! ADR-101: the `memory` scope is **retired** here — memory nodes moved to the
//! standalone memory service, and the Desktop's memory tab queries
//! `/api/memory/search?instance_id=` directly. A request that still asks for
//! `memory` gets an honest `{"status":"not_available"}` instead of an empty
//! result that would look like "no matches".
//!
//! The Gateway reverse-proxies `/api/agents/{id}/search` to this route
//! (ADR-009: agent-private data stays inside the Runtime; the Gateway
//! never touches the filesystem and holds no search business logic —
//! ADR-064/070).

#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::adapter::http::server::HttpState;

/// Query parameters for `GET /search` (ADR-081 §4.1).
#[derive(Debug, Deserialize)]
pub struct GlobalSearchParams {
    #[serde(default)]
    pub q: String,
    /// Comma-separated scope names: `conversation,memory,file,git`.
    #[serde(default)]
    pub scopes: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// Workspace id for the file / git scopes. When omitted those scopes
    /// are skipped (reported as `{"status":"skipped"}`) — the Desktop
    /// file/git tabs use their dedicated endpoints anyway.
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// ADR-081: `all` accepted for future cross-agent search; a
    /// single-agent Runtime has no cross-agent scope, so it is ignored.
    #[serde(default)]
    pub agent: Option<String>,
}

fn default_limit() -> usize {
    20
}

pub use crate::service::global_search::SearchHit;

/// Response body for `GET /search`.
#[derive(Debug, serde::Serialize)]
pub struct GlobalSearchResponse {
    pub hits: Vec<SearchHit>,
    /// Per-scope metadata: `{"conversation": {"status","count"}, ...}`, plus a
    /// `search_meta` block describing how the query was processed (analyzer
    /// mode, term count, embedding availability) — the observability half of
    /// ADR-095 D2/D6: without it, a retrieval regression is invisible.
    pub scopes: Value,
    /// True while the (P1-2) conversation index is still being built.
    pub indexing: bool,
}

#[cfg(test)]
pub(crate) use crate::middleware::domain::search::global_search_impl::{
    conversation_hits_to_search_hits, embed_within_budget, git_scope_hits, within_scope_budget,
    CONVERSATION_SCOPE_BUDGET, QUERY_EMBED_BUDGET,
};


/// `GET /search` handler.
pub(crate) async fn global_search(
    State(state): State<HttpState>,
    Query(params): Query<GlobalSearchParams>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let q = params.q.trim().to_string();
    let limit = params.limit.clamp(1, 50);
    let scopes: Vec<String> = params
        .scopes
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let empty = || {
        Json(json!({
            "hits": [],
            "scopes": {},
            "indexing": false,
        }))
    };
    if q.is_empty() || scopes.is_empty() {
        return Ok(empty());
    }

    let want_memory = scopes.iter().any(|s| s == "memory");
    let want_file = scopes.iter().any(|s| s == "file");
    let want_git = scopes.iter().any(|s| s == "git");
    let want_conversation = scopes.iter().any(|s| s == "conversation");

    // Clone service handles out of their slots so the guards are dropped
    // before the parallel await points below (also makes the futures Send).
    let file_svc = if want_file {
        state.workspace_query.lock().await.clone()
    } else {
        None
    };
    let git_svc = if want_git {
        state.git_query.lock().await.clone()
    } else {
        None
    };
    let conversation_index = if want_conversation {
        state.conversation_index.read().ok().and_then(|g| g.clone())
    } else {
        None
    };
    use crate::service::global_search::GlobalSearchRequest;
    use crate::service::GlobalSearchService;
    let report = crate::middleware::domain::RuntimeGlobalSearchService
        .aggregate(GlobalSearchRequest {
            agent_config: state.agent_config.clone(),
            agent_id: state.agent_id.clone(),
            agent_core: state.agent_core.clone(),
            conversation_index,
            file_svc,
            git_svc,
            q,
            limit,
            workspace_id: params.workspace_id.clone(),
            want_conversation,
            want_memory,
            want_file,
            want_git,
        })
        .await;

    Ok(Json(json!({
        "hits": report.hits,
        "scopes": report.scopes,
        "indexing": report.indexing,
        "search_meta": report.search_meta,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::middleware::domain::conversation::conversation_index::ConversationHit;

    use crate::service::git_query::GitCommitDto;

    use super::{conversation_hits_to_search_hits, git_scope_hits};

    /// Fixed-dimension embedding provider, so a test can tell *which* provider
    /// answered by the width of the vector it returned.
    struct SizedEmbed(usize);

    #[async_trait::async_trait]
    impl crate::middleware::domain::embedding::EmbeddingProvider for SizedEmbed {
        fn name(&self) -> &str {
            "sized-test"
        }
        async fn embed(
            &self,
            _t: &str,
        ) -> std::result::Result<Vec<f32>, acowork_core::embedding::EmbeddingError> {
            Ok(vec![0.0; self.0])
        }
        async fn embed_batch(
            &self,
            ts: &[&str],
        ) -> std::result::Result<Vec<Vec<f32>>, acowork_core::embedding::EmbeddingError> {
            Ok(ts.iter().map(|_| vec![0.0; self.0]).collect())
        }
        fn dimension(&self) -> usize {
            self.0
        }
        async fn is_available(&self) -> bool {
            true
        }
    }

    /// A provider that never answers — a retired remote endpoint, or one that
    /// has simply stopped responding.
    struct HangingEmbed;

    #[async_trait::async_trait]
    impl crate::middleware::domain::embedding::EmbeddingProvider for HangingEmbed {
        fn name(&self) -> &str {
            "hanging-test"
        }
        async fn embed(
            &self,
            _t: &str,
        ) -> std::result::Result<Vec<f32>, acowork_core::embedding::EmbeddingError> {
            std::future::pending::<()>().await;
            unreachable!()
        }
        async fn embed_batch(
            &self,
            ts: &[&str],
        ) -> std::result::Result<Vec<Vec<f32>>, acowork_core::embedding::EmbeddingError> {
            let mut out = Vec::with_capacity(ts.len());
            for _ in ts {
                out.push(self.embed("x").await?);
            }
            Ok(out)
        }
        fn dimension(&self) -> usize {
            1024
        }
        async fn is_available(&self) -> bool {
            true
        }
    }

    fn minimal_core() -> crate::middleware::domain::agent::agent_core::AgentCore {
        let config = crate::model::config::RuntimeConfig {
            history_max_tokens: 8000,
            ..Default::default()
        };
        let manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.search"
            version = "1.0.0"
            name = "Search test"
            description = "global-search regression tests"
            author = "test"
            runtime_version = "0.1.0"

            [llm]
            provider = "mock"
            model = "test-model"
            "#,
        )
        .unwrap();
        crate::middleware::domain::agent::agent_core::AgentCore::new(
            config,
            manifest,
            Arc::new(acowork_core::providers::mock::MockProvider::single_text("test")),
            vec![],
        )
    }

    /// Regression: the conversation scope embedded the query with a **retired**
    /// provider after a model switch.
    ///
    /// The published `Arc<AgentCore>` snapshot is immutable, so its
    /// `embedding_provider` field froze at publish time while the session went
    /// on to adopt a new model through the shared cell. The search path read the
    /// field, so it embedded at the old width against an index already
    /// re-embedded at the new one — and when the retired provider was a remote
    /// endpoint that had been torn down, the query blocked on it for the full
    /// concurrency-inflated fallback budget (up to 60 s) against an 8 s client
    /// deadline. The tab reported that as "search failed".
    ///
    /// `ConversationIndexer::sweep` had already been moved to the cell for the
    /// same reason; this asserts the search path did the same.
    #[test]
    fn query_provider_follows_a_model_switch_after_the_snapshot_is_published() {
        let mut core = minimal_core();
        core.update_embedding_provider(Arc::new(SizedEmbed(1024)));

        // The snapshot the HTTP layer holds, published with the old provider.
        let published = Arc::new(core.clone());
        let slot: crate::adapter::http::SharedAgentCore =
            Arc::new(std::sync::RwLock::new(Some(published.clone())));

        // A session adopts a different model afterwards. `update_embedding_
        // provider` takes `&mut self`, so it runs on the session's own clone.
        let mut session = core.clone();
        session.update_embedding_provider(Arc::new(SizedEmbed(768)));

        assert_eq!(
            crate::adapter::http::server::live_embedding_provider(&slot).map(|p| p.dimension()),
            Some(768),
            "the search path must embed with the provider the agent uses now"
        );

        // The trap, pinned: the field still reports the retired provider. Were
        // the accessor to read it, this assertion is what would fail.
        assert_eq!(
            published.embedding_provider.as_ref().map(|p| p.dimension()),
            Some(1024),
            "the per-clone field is stale by construction; if this ever reads \
             768 the cell is no longer the only shared path and the guard above \
             can be simplified"
        );
    }

    #[test]
    fn query_provider_is_none_without_a_published_core() {
        let slot: crate::adapter::http::SharedAgentCore = Arc::new(std::sync::RwLock::new(None));
        assert!(crate::adapter::http::server::live_embedding_provider(&slot).is_none());
    }

    /// Regression: a provider that never answers used to own the request.
    ///
    /// The fallback chain's per-attempt budget scales with in-flight attempts
    /// (capped at 60 s) because a background sweep must not lose vectors to
    /// queueing. That is the wrong budget for an interactive search, so the
    /// search path bounds the call and degrades to BM25 instead.
    #[tokio::test(start_paused = true)]
    async fn hanging_provider_degrades_to_bm25_instead_of_owning_the_request() {
        let provider = Arc::new(HangingEmbed);
        let attempt = tokio::spawn(embed_within_budget(provider, "q"));

        // Past the budget, still inside the Desktop's 8 s deadline.
        tokio::time::advance(QUERY_EMBED_BUDGET + Duration::from_millis(100)).await;

        assert_eq!(
            attempt.await.unwrap(),
            None,
            "a dead embedding backend must cost the vector source, not the tab"
        );
    }

    /// The budget ladder, pinned.
    ///
    /// `SEARCH_DEADLINE_MS` = 8000 lives in
    /// `apps/acowork-desktop/src/lib/searchRun.ts`. Rust cannot import it, so the
    /// coupling is held here by assertion rather than by the compiler: if the
    /// Desktop deadline ever drops below the scope budget, this is where it
    /// surfaces instead of in a user report.
    #[test]
    fn scope_budget_outfits_the_client_deadline() {
        const DESKTOP_SEARCH_DEADLINE_MS: u64 = 8_000;
        assert!(
            (CONVERSATION_SCOPE_BUDGET.as_millis() as u64) < DESKTOP_SEARCH_DEADLINE_MS,
            "the scope must answer before the Desktop stops listening"
        );
        assert!(
            QUERY_EMBED_BUDGET < CONVERSATION_SCOPE_BUDGET,
            "the embed step must not be able to spend the whole scope budget before the search runs"
        );
    }

    /// Regression: the budget covers the scope, not merely its first step.
    ///
    /// Embedding is one of three sequential calls; the hybrid search and the
    /// title reads are synchronous SQLite on a store whose connection is a
    /// single mutex shared with the indexer sweep. A hang in either of those
    /// owns the request exactly as a dead embedding backend did, and no budget
    /// on the embed step would have covered it. This drives the guard with a
    /// future that never completes — the shape of a post-embed stall.
    #[tokio::test(start_paused = true)]
    async fn a_hang_after_the_embed_still_degrades_the_scope_not_the_request() {
        let hung = tokio::spawn(within_scope_budget(std::future::pending::<(
            serde_json::Value,
            Vec<SearchHit>,
            bool,
        )>()));

        tokio::time::advance(CONVERSATION_SCOPE_BUDGET + Duration::from_millis(10)).await;

        let (meta, hits, embedded) = hung.await.unwrap();
        // Reported as its own status, not as `ok` with no hits: "nothing
        // matched" and "we could not finish" are different facts, and collapsing
        // them is what made this bug unreadable from the UI.
        assert_eq!(meta["status"], "timeout");
        assert!(hits.is_empty(), "a degraded scope returns nothing rather than hanging");
        assert!(!embedded, "the vector source cannot claim to have run");
    }

    #[tokio::test]
    async fn responsive_provider_still_returns_its_vector() {
        let provider = Arc::new(SizedEmbed(1024));
        assert_eq!(embed_within_budget(provider, "q").await.map(|v| v.len()), Some(1024), "the bound must not reject a provider that answers in time");
    }

    /// A conversation hit from the legacy single-path `search()`: no fusion, so
    /// no per-source signals at all.
    fn legacy_hit(
        session_id: &str,
        message_index: usize,
        role: &str,
        content: &str,
        score: f64,
    ) -> ConversationHit {
        ConversationHit {
            session_id: session_id.to_string(),
            message_index,
            role: role.to_string(),
            content: content.to_string(),
            score,
            matched_by: None,
            vector_rank: None,
            text_rank: None,
            cosine: None,
            fused_rank: None,
        }
    }

    /// A hit straight out of `search_detailed`, carrying its evidence.
    fn detailed_hit(
        session_id: &str,
        message_index: usize,
        score: f64,
        matched_by: acowork_core::retrieval::MatchedBy,
        vector_rank: Option<usize>,
        text_rank: Option<usize>,
        fused_rank: usize,
    ) -> ConversationHit {
        ConversationHit {
            session_id: session_id.to_string(),
            message_index,
            role: "user".to_string(),
            content: "x".to_string(),
            score,
            matched_by: Some(matched_by),
            vector_rank,
            text_rank,
            cosine: vector_rank.map(|_| 0.42),
            fused_rank: Some(fused_rank),
        }
    }

    fn commit(subject: &str, author: &str, short: &str, hash: &str) -> GitCommitDto {
        GitCommitDto {
            hash: hash.to_string(),
            short_hash: short.to_string(),
            author: author.to_string(),
            date: "2025-01-01T00:00:00Z".to_string(),
            subject: subject.to_string(),
        }
    }

    #[test]
    fn git_scope_matches_any_of_four_fields_case_insensitively() {
        let commits = vec![
            commit("feat: add global search", "Alice", "a1b2c3", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            commit("fix: dark mode toggle", "Bob", "d4e5f6", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            commit("refactor: pm search", "Carol", "g7h8i9", "cccccccccccccccccccccccccccccccccccccccc"),
        ];
        // subject substring (case-insensitive)
        let hits = git_scope_hits(commits.clone(), "GLOBAL SEARCH", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].payload["short_hash"], "a1b2c3");
        // author substring
        assert_eq!(git_scope_hits(commits.clone(), "carol", 10).len(), 1);
        // short-hash substring
        assert_eq!(git_scope_hits(commits.clone(), "b2c", 10).len(), 1);
        // hash substring
        assert_eq!(git_scope_hits(commits.clone(), "bbbb", 10).len(), 1);
        // no match
        assert!(git_scope_hits(commits, "zebra", 10).is_empty());
    }

    #[test]
    fn git_scope_respects_limit() {
        let commits: Vec<GitCommitDto> = (0..5)
            .map(|i| commit(&format!("commit {i}"), "Alice", &format!("h{i}"), &format!("f{i}")))
            .collect();
        let hits = git_scope_hits(commits, "commit", 3);
        assert_eq!(hits.len(), 3);
        // Newest first preserved (commit 0 first in the seeded order).
        assert_eq!(hits[0].title, "commit 0");
    }

    #[test]
    fn conversation_hits_carry_session_locate_payload() {
        let mut titles = std::collections::HashMap::new();
        titles.insert("s-abc".to_string(), Some("rust borrow deep-dive".to_string()));
        let hits = conversation_hits_to_search_hits(
            vec![
                legacy_hit("s-abc", 42, "assistant", "borrow checker rules", 0.91),
                legacy_hit("s-abc", 41, "user", "what is lifetime elision", 0.8),
                legacy_hit("s-unknown", 3, "user", "no meta file", 0.5),
            ],
            &titles,
        );
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].scope, "conversation");
        // Session title wins for display; raw id stays in the payload.
        assert_eq!(hits[0].title, "rust borrow deep-dive");
        assert_eq!(hits[0].snippet, "borrow checker rules");
        assert_eq!(hits[0].score, 0.91);
        assert_eq!(hits[0].payload["session_id"], "s-abc");
        assert_eq!(hits[0].payload["message_index"], 42);
        assert_eq!(hits[0].payload["role"], "assistant");
        assert_eq!(hits[1].payload["message_index"], 41);
        // Missing meta falls back to the raw session id.
        assert_eq!(hits[2].title, "s-unknown");
        // Legacy path: no evidence keys at all — not `null`, not a guess.
        assert!(hits[0].payload.get("matched_by").is_none());
        assert!(hits[0].payload.get("fused_rank").is_none());
    }

    #[test]
    fn conversation_hits_carry_retrieval_evidence_in_returned_order() {
        use acowork_core::retrieval::MatchedBy;
        let mut titles = std::collections::HashMap::new();
        titles.insert("s-1".to_string(), Some("first".to_string()));
        let hits = conversation_hits_to_search_hits(
            vec![
                detailed_hit(
                    "s-1",
                    7,
                    0.0163,
                    MatchedBy::Both,
                    Some(2),
                    Some(1),
                    0,
                ),
                detailed_hit("s-1", 9, 0.0161, MatchedBy::Vector, Some(5), None, 1),
            ],
            &titles,
        );
        // matched_by is the snake_case wire name the Desktop DTO reads.
        assert_eq!(hits[0].payload["matched_by"], "both");
        assert_eq!(hits[0].payload["vector_rank"], 2);
        assert_eq!(hits[0].payload["text_rank"], 1);
        assert_eq!(hits[0].payload["fused_rank"], 0);
        // A source-only hit omits the rank it does not have.
        assert_eq!(hits[1].payload["matched_by"], "vector");
        assert!(hits[1].payload.get("text_rank").is_none());
    }

    #[test]
    fn retrieval_payload_never_leaks_cosine_or_raw_score() {
        use acowork_core::retrieval::{MatchedBy, RetrievalEvidence};
        // Design 28 §4.2 keeps cosine out of the list payload: an uncalibrated
        // cosine rendered as a confidence percentage is a false claim. This
        // asserts the whitelist rather than the field list, so adding a field
        // to RetrievalEvidence cannot publish it by accident.
        let ev = RetrievalEvidence {
            matched_by: MatchedBy::Vector,
            vector_rank: Some(3),
            text_rank: None,
            cosine: Some(0.87),
            fused_score: 0.0123,
            fused_rank: Some(1),
        };
        let payload = ev.to_payload();
        assert_eq!(payload["matched_by"], "vector");
        assert_eq!(payload["fused_rank"], 1);
        assert!(payload.get("cosine").is_none());
        assert!(payload.get("fused_score").is_none());
    }
}

