//! Aggregate search the HTTP `GET /search` handler calls once the query
//! is parsed and the late-bind slots are snapped.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::middleware::domain::agent::level_config::SharedAgentCore;
use crate::middleware::domain::conversation::conversation_index::ConversationIndex;
use crate::middleware::domain::search::policy::SearchPolicyConfig;
use crate::service::{AgentConfigService, GitQueryService, WorkspaceQueryService};

/// One ranked hit. Field set matches the former HTTP struct so the JSON
/// envelope does not change.
#[derive(Debug, serde::Serialize)]
pub struct SearchHit {
    pub scope: String,
    pub title: String,
    pub snippet: String,
    pub score: f64,
    pub payload: Value,
}

/// Analyzer output for one query. The policy stays crate-visible so the
/// conversation scope can apply it without the HTTP handler naming it.
pub struct SearchPrep {
    pub analyzer_mode: String,
    pub lexical_term_count: usize,
    pub(crate) production_terms: Vec<String>,
    pub(crate) policy: SearchPolicyConfig,
}

#[async_trait::async_trait]
pub trait GlobalSearchService: Send + Sync {
    async fn prepare(
        &self,
        agent_config: &Arc<tokio::sync::Mutex<Option<Arc<dyn AgentConfigService>>>>,
        agent_id: &str,
        q: &str,
    ) -> SearchPrep;

    async fn conversation_scope(
        &self,
        index: Option<Arc<ConversationIndex>>,
        agent_core: SharedAgentCore,
        q: String,
        limit: usize,
        prep: SearchPrep,
    ) -> (Value, Vec<SearchHit>, bool);

    /// Run the requested scopes together and assemble the `GET /search` body.
    ///
    /// Hit order is conversation, then file, then git. A `memory` scope is
    /// reported `not_available`. File and git without a workspace id are
    /// `skipped`.
    async fn aggregate(&self, req: GlobalSearchRequest) -> GlobalSearchReport;
}

/// Inputs for [`GlobalSearchService::aggregate`]. Slots are already cloned
/// out of their locks by the handler.
pub struct GlobalSearchRequest {
    pub agent_config: Arc<tokio::sync::Mutex<Option<Arc<dyn AgentConfigService>>>>,
    pub agent_id: String,
    pub agent_core: SharedAgentCore,
    pub conversation_index: Option<Arc<ConversationIndex>>,
    pub file_svc: Option<Arc<dyn WorkspaceQueryService>>,
    pub git_svc: Option<Arc<dyn GitQueryService>>,
    pub q: String,
    pub limit: usize,
    pub workspace_id: Option<String>,
    pub want_conversation: bool,
    pub want_memory: bool,
    pub want_file: bool,
    pub want_git: bool,
}

/// Pieces the handler serializes. `scopes` keeps insertion order.
pub struct GlobalSearchReport {
    pub hits: Vec<SearchHit>,
    pub scopes: Map<String, Value>,
    pub indexing: bool,
    pub search_meta: Value,
}
