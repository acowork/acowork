//! Conversation scope, analyzer prep, and the hit mappers `GET /search` used.

use std::sync::Arc;
use std::time::Duration;

use acowork_core::retrieval::{LexicalQuery, RetrievalEvidence};
use serde_json::{json, Map, Value};

use crate::middleware::domain::agent::level_config::SharedAgentCore;
use crate::middleware::domain::conversation::conversation_index::ConversationIndex;
use crate::middleware::domain::search::analyzer::AnalyzerMode;
use crate::service::git_query::{GitCommitDto, GitLogParams};
use crate::service::global_search::{
    GlobalSearchReport, GlobalSearchRequest, GlobalSearchService, SearchHit, SearchPrep,
};
use crate::service::workspace_query::SearchFilesParams;
use crate::service::AgentConfigService;

pub const CONVERSATION_SCOPE_BUDGET_SECS: u64 = 5;
pub const CONVERSATION_SCOPE_BUDGET: Duration = Duration::from_secs(CONVERSATION_SCOPE_BUDGET_SECS);
pub const QUERY_EMBED_BUDGET: Duration = Duration::from_secs(CONVERSATION_SCOPE_BUDGET_SECS / 2);

fn conversation_degraded() -> (Value, Vec<SearchHit>, bool) {
    (
        json!({
            "status": "timeout",
            "budget_ms": CONVERSATION_SCOPE_BUDGET.as_millis() as u64,
            "message": "conversation search exceeded its budget; results are empty for this query",
        }),
        Vec::new(),
        false,
    )
}

pub async fn within_scope_budget<F>(fut: F) -> (Value, Vec<SearchHit>, bool)
where
    F: std::future::Future<Output = (Value, Vec<SearchHit>, bool)>,
{
    match tokio::time::timeout(CONVERSATION_SCOPE_BUDGET, fut).await {
        Ok(outcome) => outcome,
        Err(_) => {
            tracing::warn!(
                budget_ms = CONVERSATION_SCOPE_BUDGET.as_millis() as u64,
                "global search: conversation scope exceeded its budget"
            );
            conversation_degraded()
        }
    }
}

pub async fn embed_within_budget(
    provider: Arc<dyn crate::middleware::domain::embedding::EmbeddingProvider>,
    q: &str,
) -> Option<Vec<f32>> {
    match tokio::time::timeout(QUERY_EMBED_BUDGET, provider.embed(q)).await {
        Ok(Ok(v)) => Some(v),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "global search: embedding failed, falling back to BM25");
            None
        }
        Err(_) => {
            tracing::warn!(
                budget_ms = QUERY_EMBED_BUDGET.as_millis() as u64,
                "global search: embedding exceeded the query budget, falling back to BM25"
            );
            None
        }
    }
}

async fn embed_query(core: &SharedAgentCore, q: &str) -> Option<Vec<f32>> {
    let provider = crate::adapter::http::server::live_embedding_provider(core)?;
    embed_within_budget(provider, q).await
}

pub fn git_scope_hits(commits: Vec<GitCommitDto>, q: &str, limit: usize) -> Vec<SearchHit> {
    let lower = q.to_lowercase();
    commits
        .into_iter()
        .filter(|c| {
            c.subject.to_lowercase().contains(&lower)
                || c.author.to_lowercase().contains(&lower)
                || c.short_hash.contains(q)
                || c.hash.contains(q)
        })
        .take(limit)
        .enumerate()
        .map(|(i, c)| SearchHit {
            scope: "git".to_string(),
            title: c.subject.clone(),
            snippet: format!("{} · {}", c.author, c.date),
            score: 1.0 - (i as f64) * 1e-4,
            payload: json!({
                "hash": c.hash,
                "short_hash": c.short_hash,
                "author": c.author,
                "date": c.date,
            }),
        })
        .collect()
}

pub fn conversation_hits_to_search_hits(
    hits: Vec<crate::middleware::domain::conversation::conversation_index::ConversationHit>,
    titles: &std::collections::HashMap<String, Option<String>>,
) -> Vec<SearchHit> {
    hits.into_iter()
        .map(|h| {
            let title = titles
                .get(&h.session_id)
                .and_then(|t| t.clone())
                .unwrap_or_else(|| h.session_id.clone());
            let mut payload = json!({
                "session_id": h.session_id,
                "message_index": h.message_index,
                "role": h.role,
            });
            let evidence = h.matched_by.map(|m| RetrievalEvidence {
                matched_by: m,
                vector_rank: h.vector_rank,
                text_rank: h.text_rank,
                cosine: h.cosine,
                fused_score: h.score,
                fused_rank: h.fused_rank,
            });
            if let (Some(map), Some(ev)) = (payload.as_object_mut(), evidence.as_ref()) {
                ev.merge_into(map);
            }
            SearchHit {
                scope: "conversation".to_string(),
                title,
                snippet: h.content.clone(),
                score: h.score,
                payload,
            }
        })
        .collect()
}

async fn resolve_session_titles(
    conversations_dir: &std::path::Path,
    session_ids: &[String],
) -> std::collections::HashMap<String, Option<String>> {
    if session_ids.is_empty() {
        return std::collections::HashMap::new();
    }
    let dir = conversations_dir.to_path_buf();
    let ids = session_ids.to_vec();
    tokio::task::spawn_blocking(move || {
        let mut titles = std::collections::HashMap::with_capacity(ids.len());
        for sid in ids {
            let title = crate::middleware::domain::conversation::read_session_meta(&dir, &sid)
                .ok()
                .and_then(|m| m.title);
            titles.insert(sid, title);
        }
        titles
    })
    .await
    .unwrap_or_default()
}

pub struct RuntimeGlobalSearchService;

#[async_trait::async_trait]
impl GlobalSearchService for RuntimeGlobalSearchService {
    async fn prepare(
        &self,
        agent_config: &Arc<tokio::sync::Mutex<Option<Arc<dyn AgentConfigService>>>>,
        agent_id: &str,
        q: &str,
    ) -> SearchPrep {
        let policy = {
            let svc = {
                let guard = agent_config.lock().await;
                guard.clone()
            };
            match svc {
                Some(svc) => {
                    let resp = svc.get_config(agent_id).await;
                    resp.config.and_then(|c| c.search).unwrap_or_default()
                }
                None => Default::default(),
            }
        };
        let analyzer_mode = policy.analyzer_mode();
        let dual = crate::middleware::domain::search::analyzer::analyze(q, &policy.analyzer_config());
        let production_terms = match analyzer_mode {
            AnalyzerMode::On => dual.lexical_terms.clone(),
            AnalyzerMode::Off | AnalyzerMode::Shadow => Vec::new(),
        };
        if analyzer_mode == AnalyzerMode::Shadow {
            tracing::debug!(
                analyzer_terms = dual.lexical_terms.len(),
                raw_len = q.chars().count(),
                "global search: shadow analyzer ran; production still uses the raw query"
            );
        }
        SearchPrep {
            analyzer_mode: analyzer_mode.as_str().to_string(),
            lexical_term_count: production_terms.len(),
            production_terms,
            policy,
        }
    }

    async fn conversation_scope(
        &self,
        index: Option<Arc<ConversationIndex>>,
        agent_core: SharedAgentCore,
        q: String,
        limit: usize,
        prep: SearchPrep,
    ) -> (Value, Vec<SearchHit>, bool) {
        let terms = prep.production_terms;
        let policy = prep.policy.conversation_policy();
        within_scope_budget(async move {
            let Some(index) = index else {
                return (json!({"status": "not_indexed"}), vec![], false);
            };
            let embedding = embed_query(&agent_core, &q).await;
            let embedded = embedding.is_some();
            let conversations_dir = index.conversations_dir().to_path_buf();
            let hits = {
                let index = index.clone();
                let raw = q.clone();
                let terms = terms.clone();
                let embedding = embedding.clone();
                tokio::task::spawn_blocking(move || {
                    let lexical = LexicalQuery {
                        raw: &raw,
                        terms: &terms,
                    };
                    index.search_detailed(&lexical, embedding.as_deref(), limit, &policy)
                })
                .await
                .inspect_err(|e| {
                    tracing::error!(error = %e, "global search: conversation search task failed")
                })
                .unwrap_or_else(|_| Vec::new())
            };
            let mut session_ids: Vec<String> = Vec::new();
            for h in &hits {
                if !session_ids.contains(&h.session_id) {
                    session_ids.push(h.session_id.clone());
                }
            }
            let titles = resolve_session_titles(&conversations_dir, &session_ids).await;
            let hits = conversation_hits_to_search_hits(hits, &titles);
            (json!({"status": "ok", "count": hits.len()}), hits, embedded)
        })
        .await
    }

    async fn aggregate(&self, req: GlobalSearchRequest) -> GlobalSearchReport {
        let prep = self
            .prepare(&req.agent_config, &req.agent_id, &req.q)
            .await;
        let analyzer_mode = prep.analyzer_mode.clone();
        let lexical_term_count = prep.lexical_term_count;

        let qq = req.q.clone();
        let workspace_id = req.workspace_id.clone();
        let limit = req.limit;
        let file_svc = req.file_svc;
        let file_fut = async {
            let Some(svc) = file_svc else {
                return (json!({"status": "unavailable"}), vec![]);
            };
            let Some(wid) = workspace_id.as_deref() else {
                return (json!({"status": "skipped", "message": "workspace_id required"}), vec![]);
            };
            let search_params = SearchFilesParams {
                q: Some(qq),
                workspace_id: Some(wid.to_string()),
                include: None,
                max_results: Some(limit),
                case_sensitive: false,
                whole_word: false,
                match_file_names: true,
            };
            match svc.search_files(&search_params).await {
                Ok(resp) => {
                    let hits: Vec<SearchHit> = resp
                        .matches
                        .into_iter()
                        .enumerate()
                        .map(|(i, m)| SearchHit {
                            scope: "file".to_string(),
                            title: m.file.clone(),
                            snippet: m.text.clone(),
                            score: 1.0 - (i as f64) * 1e-4,
                            payload: json!({
                                "file": m.file,
                                "line": m.line,
                                "column": m.column,
                                "kind": m.kind,
                            }),
                        })
                        .collect();
                    (
                        json!({"status": "ok", "count": resp.total_matches, "truncated": resp.truncated}),
                        hits,
                    )
                }
                Err(e) => (json!({"status": "error", "message": e.to_string()}), vec![]),
            }
        };

        let qq = req.q.clone();
        let workspace_id = req.workspace_id.clone();
        let git_svc = req.git_svc;
        let git_fut = async {
            let Some(svc) = git_svc else {
                return (json!({"status": "unavailable"}), vec![]);
            };
            let Some(wid) = workspace_id.as_deref() else {
                return (json!({"status": "skipped", "message": "workspace_id required"}), vec![]);
            };
            let log_params = GitLogParams {
                workspace_id: Some(wid.to_string()),
                path: None,
                limit: Some(100),
                skip: None,
            };
            match svc.log(&log_params).await {
                Ok(resp) => {
                    let hits = git_scope_hits(resp.commits, &qq, limit);
                    (json!({"status": "ok", "count": hits.len()}), hits)
                }
                Err(e) => (json!({"status": "error", "message": e.to_string()}), vec![]),
            }
        };

        let qq = req.q.clone();
        let conversation_index_c = req.conversation_index.clone();
        let core_slot = req.agent_core.clone();
        let conversation_guarded =
            self.conversation_scope(conversation_index_c, core_slot, qq, limit, prep);

        let (
            (file_meta, file_hits),
            (git_meta, git_hits),
            (conversation_meta, conversation_hits, conversation_embedded),
        ) = tokio::join!(file_fut, git_fut, conversation_guarded);

        // Presentation order stays conversation, file, git. Each scope keeps
        // its own engine order; the scopes are concatenated, not re-scored.
        let mut hits: Vec<SearchHit> = Vec::new();
        hits.extend(conversation_hits);
        hits.extend(file_hits);
        hits.extend(git_hits);

        let indexing = req
            .conversation_index
            .as_ref()
            .map(|i| i.is_indexing())
            .unwrap_or(false);

        let mut scopes = Map::new();
        if req.want_conversation {
            scopes.insert("conversation".to_string(), conversation_meta);
        }
        if req.want_memory {
            scopes.insert(
                "memory".to_string(),
                json!({
                    "status": "not_available",
                    "message": "memory search moved to the memory service (/api/memory/search)",
                }),
            );
        }
        if req.want_file {
            scopes.insert("file".to_string(), file_meta);
        }
        if req.want_git {
            scopes.insert("git".to_string(), git_meta);
        }

        let search_meta = json!({
            "analyzer_mode": analyzer_mode,
            "lexical_term_count": lexical_term_count,
            "conversation": { "embedded": conversation_embedded },
        });

        GlobalSearchReport {
            hits,
            scopes,
            indexing,
            search_meta,
        }
    }
}
