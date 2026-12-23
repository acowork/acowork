//! Fetch a `.bot` package from the Gateway registry (ADR-055 §3.2).
//!
//! A reusable capability: the caller owns the destination path and its
//! cleanup. The node token, when the node holds one, is attached as
//! `X-ACowork-Node-Token` — the Gateway gates its package channel on that
//! header when `mqtt.auth_enabled` is on.
//!
//! **Relative URLs** (ADR-134): the Gateway hands a tunnel-connected node a
//! bridge-relative path (`/api/packages/{id}/download`) instead of an
//! absolute URL, because the Gateway's advertised address is not dialable
//! from behind the tunnel. The path is resolved against `base` — the node's
//! own Gateway HTTP base, which in tunnel mode is the local bridge
//! (`127.0.0.1:<bridge port>`) and in direct mode is the Gateway's HTTP
//! address.

use crate::model::error::NodeError;

/// Download a package from the Gateway registry URL to a local temp
/// path (ADR-055 §3.2). The caller owns cleanup of `dest`.
///
/// ADR-055 Phase 5a: when the node holds a node_token it is attached
/// as `X-ACowork-Node-Token` — the Gateway's package channel is
/// gated on that header when `mqtt.auth_enabled` is on.
///
/// `base` resolves a relative `url` (see the module docs); an absolute
/// `url` ignores it.
pub async fn download_package(
    base: Option<&str>,
    url: &str,
    dest: &std::path::Path,
    node_token: Option<&str>,
) -> Result<(), NodeError> {
    let url = resolve_url(base, url);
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

/// Join a bridge-relative URL to the node's Gateway HTTP base.
fn resolve_url(base: Option<&str>, url: &str) -> String {
    if !url.starts_with('/') {
        return url.to_string();
    }
    match base {
        Some(base) => format!("{}{}", base.trim_end_matches('/'), url),
        None => url.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_url;

    #[test]
    fn absolute_urls_are_left_alone() {
        assert_eq!(
            resolve_url(Some("http://127.0.0.1:41743"), "http://gw:19876/x"),
            "http://gw:19876/x"
        );
    }

    #[test]
    fn relative_urls_resolve_against_the_base() {
        assert_eq!(
            resolve_url(Some("http://127.0.0.1:41743"), "/api/packages/a/download"),
            "http://127.0.0.1:41743/api/packages/a/download"
        );
        // A base with a trailing slash must not double it.
        assert_eq!(
            resolve_url(Some("http://127.0.0.1:41743/"), "/api/packages/a/download"),
            "http://127.0.0.1:41743/api/packages/a/download"
        );
    }

    #[test]
    fn relative_urls_without_a_base_stay_relative() {
        assert_eq!(resolve_url(None, "/api/packages/a/download"), "/api/packages/a/download");
    }
}
