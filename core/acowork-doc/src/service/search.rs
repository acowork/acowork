//! `SearchService` trait — cross-directory keyword / vector search (design §4
//! `GET /api/search?keyword=`).
//!
//! The library has no global inverted index (design §3 "不维护全局树索
//! 引"), so keyword search is a linear scan over every `library.json` + body
//! file. That is the correct trade-off at doc-library scale (thousands
//! of `.md` files); an index only becomes worth building when Desktop
//! search latency measurably hurts (rule-of-three / YAGNI).
//!
//! Vector mode (ADR-081 P2) is optional: search never triggers indexing.
//! When the corpus is empty or the embed sidecar is unreachable, vector
//! mode degrades to content keyword search (memory-style fallback).

use async_trait::async_trait;
use serde::Deserialize;

use crate::error::Result;
use crate::types::SearchHit;

/// Which facet of a document to match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    /// Title (file name) only — workspace "files" parity.
    Title,
    /// Body only, one hit per matching line — workspace "content" parity.
    Content,
    /// Title + body, one hit per document (legacy default).
    #[default]
    Both,
    /// Semantic retrieval over embedded chunks (ADR-081 P2).
    Vector,
}

impl SearchMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("title") | Some("files") | Some("name") => Self::Title,
            Some("content") | Some("body") => Self::Content,
            Some("vector") | Some("semantic") => Self::Vector,
            _ => Self::Both,
        }
    }
}

/// Parameters for one search call.
#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub keyword: String,
    pub limit: usize,
    /// When set, only documents under this library (top-level dir) are scanned.
    pub library_id: Option<String>,
    pub mode: SearchMode,
    pub case_sensitive: bool,
    pub whole_word: bool,
}

impl SearchQuery {
    pub fn keyword(keyword: impl Into<String>, limit: usize) -> Self {
        Self {
            keyword: keyword.into(),
            limit,
            library_id: None,
            mode: SearchMode::Both,
            case_sensitive: false,
            whole_word: false,
        }
    }
}

#[async_trait]
pub trait SearchService: Send + Sync {
    /// Ranked search. Empty keyword → empty result.
    ///
    /// Ranking: title match weights higher than content matches; results
    /// are sorted by descending score, then by name for determinism.
    /// Vector mode sorts by cosine similarity.
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SearchHit>>;
}
