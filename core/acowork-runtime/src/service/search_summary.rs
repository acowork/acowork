//! `POST /search/summary` model call.

use acowork_core::providers::traits::UsageInfo;

#[derive(Debug)]
pub struct SummaryCandidateInput {
    pub id: String,
    pub scope: String,
    pub title: String,
    pub snippet: String,
}

#[derive(Debug)]
pub struct SummaryJob {
    pub query: String,
    pub candidates: Vec<SummaryCandidateInput>,
    pub partial: bool,
    pub timed_out_scopes: Vec<String>,
    pub failed_scopes: Vec<String>,
}

#[derive(Debug)]
pub struct SummaryOutcome {
    pub text: String,
    pub model: String,
    pub usage: Option<UsageInfo>,
}

#[derive(Debug)]
pub enum SummaryError {
    CoreNotReady,
    Timeout,
    Unavailable,
    Empty,
}

#[async_trait::async_trait]
pub trait SearchSummaryService: Send + Sync {
    async fn summarize(
        &self,
        core: &crate::middleware::domain::agent::level_config::SharedAgentCore,
        sessions: &crate::adapter::http::server::SharedSessionManagerSlot,
        job: SummaryJob,
    ) -> Result<SummaryOutcome, SummaryError>;
}
