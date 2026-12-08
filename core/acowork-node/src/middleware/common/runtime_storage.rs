//! HTTP client for the Runtime's internal storage endpoints (ADR-123).
//!
//! Reusable middleware: it knows the loopback address shape and the
//! per-Runtime budget, and nothing about which capability asked. A
//! Runtime that is stalled, refused or unreachable degrades to "no
//! contribution this round" — the node's report must still render.

use std::time::Duration;

use acowork_core::storage::{CleanupRequest, CleanupResult, StorageReport};

/// Per-Runtime budget. A Runtime whose HTTP loop is stalled must not hang
/// the card; its bytes simply don't show up this round.
const RUNTIME_TIMEOUT: Duration = Duration::from_secs(3);

/// `GET /internal/storage-report` on one hosted Runtime.
pub async fn fetch_report(client: &reqwest::Client, port: u16) -> Option<StorageReport> {
    let url = format!("http://127.0.0.1:{port}/internal/storage-report");
    match client.get(&url).timeout(RUNTIME_TIMEOUT).send().await {
        Ok(resp) if resp.status().is_success() => resp.json::<StorageReport>().await.ok(),
        Ok(resp) => {
            tracing::warn!(port, status = %resp.status(), "runtime storage report refused");
            None
        }
        Err(e) => {
            tracing::warn!(port, error = %e, "runtime storage report unreachable");
            None
        }
    }
}

/// `POST /internal/storage-cleanup` on one hosted Runtime. Returns the
/// bytes it freed, or 0 when it did not answer.
pub async fn forward_cleanup(client: &reqwest::Client, port: u16, id: &str) -> u64 {
    let url = format!("http://127.0.0.1:{port}/internal/storage-cleanup");
    let body = CleanupRequest {
        ids: vec![id.to_string()],
    };
    match client
        .post(&url)
        .timeout(RUNTIME_TIMEOUT)
        .json(&body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => resp
            .json::<CleanupResult>()
            .await
            .map(|r| r.freed_bytes)
            .unwrap_or(0),
        Ok(resp) => {
            tracing::warn!(port, id, status = %resp.status(), "runtime cleanup refused");
            0
        }
        Err(e) => {
            tracing::warn!(port, id, error = %e, "runtime cleanup unreachable");
            0
        }
    }
}
