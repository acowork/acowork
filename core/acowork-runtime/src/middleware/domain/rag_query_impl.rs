//! Thin [`RagQueryService`] over the late-bound RAG provider slot.

use std::sync::{Arc, RwLock};

use acowork_core::rag::RagProvider;

use crate::service::rag_query::{
    RagHit, RagQueryError, RagQueryReport, RagQueryService, RagStatus,
};

pub type SharedRagSlot = Arc<RwLock<Option<Arc<dyn RagProvider>>>>;

pub struct RuntimeRagQueryService {
    provider: SharedRagSlot,
}

impl RuntimeRagQueryService {
    pub fn new(provider: SharedRagSlot) -> Self {
        Self { provider }
    }
}

#[async_trait::async_trait]
impl RagQueryService for RuntimeRagQueryService {
    async fn status(&self) -> RagStatus {
        match self.provider.read().ok().and_then(|g| g.clone()) {
            Some(provider) => RagStatus {
                configured: true,
                provider_name: Some(provider.name().to_string()),
            },
            None => RagStatus {
                configured: false,
                provider_name: None,
            },
        }
    }

    async fn query(
        &self,
        query: &str,
        top_k: Option<u32>,
        score_threshold: Option<f32>,
        filters: Option<serde_json::Value>,
    ) -> Result<RagQueryReport, RagQueryError> {
        let rag = self
            .provider
            .read()
            .ok()
            .and_then(|g| g.clone())
            .ok_or(RagQueryError::NotConfigured)?;
        if query.trim().is_empty() {
            return Err(RagQueryError::EmptyQuery);
        }
        let results = rag
            .query_with_params(query, top_k, score_threshold, filters)
            .await;
        let hits = results
            .iter()
            .map(|r| RagHit {
                content: r.item.content.clone(),
                source_url: r.item.source_url.clone(),
                chunk_id: r.item.chunk_id.clone(),
                score: r.item.score,
                source_label: r.source_label.clone(),
            })
            .collect();
        Ok(RagQueryReport {
            query: query.to_string(),
            results: hits,
            provider_name: rag.name().to_string(),
        })
    }
}
