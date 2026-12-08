//! The shared HTTP client for talking to a node-local sidecar.
//!
//! One client per process: connection reuse matters for the probe path,
//! which runs on every registry read.


/// Shared HTTP client for LSP Relay REST calls.
///
/// Single static `reqwest::Client` reused across the sidecar module to
/// take advantage of connection pooling — mirrors the pattern the
/// Gateway used (`http/proxy.rs::runtime_http_client`).
pub(crate) fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(5))
            .build()
            .expect("Failed to build LSP Relay HTTP client")
    })
}
