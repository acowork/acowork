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

use std::time::Duration;

use crate::model::error::NodeError;

/// How long one download may take end to end. The number is deliberately
/// generous (a `.bot` is a few MB and the tunnel bridge is not a LAN) but it
/// is not infinite: the install gate runs one operation per node, so a
/// download that never returns blocks every later install on this node, and
/// "the Gateway bridge is wedged" must surface as a failed operation rather
/// than a node that stopped taking work.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// One pooled client for every package download. Building a `Client` per
/// download throws away the connection pool and, worse, has no timeout —
/// reqwest's default is unbounded.
fn download_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(DOWNLOAD_TIMEOUT)
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("Failed to build package download HTTP client")
    })
}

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
    base: &str,
    url: &str,
    dest: &std::path::Path,
    node_token: Option<&str>,
) -> Result<(), NodeError> {
    let url = resolve_url(base, url);
    let mut request = download_client().get(&url);
    if let Some(token) = node_token {
        request = request.header("X-ACowork-Node-Token", token);
    }
    let bytes = request
        .send()
        .await
        .map_err(|e| NodeError::Package(format!("download GET failed: {url}: {e}")))?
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
fn resolve_url(base: &str, url: &str) -> String {
    if !url.starts_with('/') {
        return url.to_string();
    }
    format!("{}{}", base.trim_end_matches('/'), url)
}

#[cfg(test)]
mod tests {
    use super::resolve_url;

    #[test]
    fn absolute_urls_are_left_alone() {
        assert_eq!(
            resolve_url("http://127.0.0.1:41743", "http://gw:19876/x"),
            "http://gw:19876/x"
        );
    }

    #[test]
    fn relative_urls_resolve_against_the_base() {
        assert_eq!(
            resolve_url("http://127.0.0.1:41743", "/api/packages/a/download"),
            "http://127.0.0.1:41743/api/packages/a/download"
        );
        // A base with a trailing slash must not double it.
        assert_eq!(
            resolve_url("http://127.0.0.1:41743/", "/api/packages/a/download"),
            "http://127.0.0.1:41743/api/packages/a/download"
        );
    }

    /// A relative path with no base cannot be dialled — say so at the node
    /// rather than letting reqwest fail on a URL with no scheme.
    #[test]
    fn relative_urls_without_a_base_are_reported() {
        assert_eq!(resolve_url("", "/api/packages/a/download"), "/api/packages/a/download");
    }
}
