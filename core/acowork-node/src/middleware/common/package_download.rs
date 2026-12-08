//! Fetch a `.bot` package from the Gateway registry (ADR-055 §3.2).
//!
//! A reusable capability: the caller owns the destination path and its
//! cleanup. The node token, when the node holds one, is attached as
//! `X-ACowork-Node-Token` — the Gateway gates its package channel on that
//! header when `mqtt.auth_enabled` is on.

use crate::model::error::NodeError;

/// Download a package from the Gateway registry URL to a local temp
/// path (ADR-055 §3.2). The caller owns cleanup of `dest`.
///
/// ADR-055 Phase 5a: when the node holds a node_token it is attached
/// as `X-ACowork-Node-Token` — the Gateway's package channel is
/// gated on that header when `mqtt.auth_enabled` is on.
pub async fn download_package(
    url: &str,
    dest: &std::path::Path,
    node_token: Option<&str>,
) -> Result<(), NodeError> {
    let mut request = reqwest::Client::new().get(url);
    if let Some(token) = node_token {
        request = request.header("X-ACowork-Node-Token", token);
    }
    let bytes = request
        .send()
        .await
        .map_err(|e| NodeError::Mqtt(format!("download GET failed: {e}")))?
        .error_for_status()
        .map_err(|e| NodeError::Package(format!("download HTTP error: {e}")))?
        .bytes()
        .await
        .map_err(|e| NodeError::Package(format!("download read failed: {e}")))?;
    std::fs::write(dest, &bytes)
        .map_err(|e| NodeError::Package(format!("download write failed: {e}")))?;
    Ok(())
}
