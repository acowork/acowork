//! RAG status and direct query (`GET|POST /agents/{id}/rag/*`).
//!
//! Protocol mapping stays in the HTTP adapter. This trait only talks to the
//! bound [`acowork_core::rag::RagProvider`].

use serde_json::Value;

#[derive(Debug)]
pub struct RagStatus {
    pub configured: bool,
    pub provider_name: Option<String>,
}

#[derive(Debug)]
pub struct RagHit {
    pub content: String,
    pub source_url: Option<String>,
    pub chunk_id: Option<String>,
    pub score: f32,
    pub source_label: String,
}

#[derive(Debug)]
pub struct RagQueryReport {
    pub query: String,
    pub results: Vec<RagHit>,
    pub provider_name: String,
}

#[derive(Debug)]
pub enum RagQueryError {
    NotConfigured,
    EmptyQuery,
}

#[async_trait::async_trait]
pub trait RagQueryService: Send + Sync {
    async fn status(&self) -> RagStatus;

    async fn query(
        &self,
        query: &str,
        top_k: Option<u32>,
        score_threshold: Option<f32>,
        filters: Option<Value>,
    ) -> Result<RagQueryReport, RagQueryError>;
}
