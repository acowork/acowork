//! Upgrading this Gateway host's core binaries from a published release
//! (RELEASING.md §4).
//!
//! The Desktop installs its own shell *and* the nine sidecars beside it; a
//! machine that runs `acowork-gateway` on its own has no installer, so it pulls
//! `acowork-core-<platform>.tar.gz` from the release and unpacks it over itself
//! (`acowork_core::update::bundle`). The bundle is trusted only because the
//! signature verifies against the key the shell updater pins — no HTTP origin
//! takes part in the decision, so a mirror may stand in for GitHub.
//!
//! Nothing here restarts anything: the running processes keep their old image
//! until they are restarted, and on a host with no supervisor an exit is an
//! outage, not an upgrade.

use acowork_core::update::bundle;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The release channel's manifest — the very document the Desktop shell's
/// updater reads (`tauri_plugin_updater`), so the shell and the Gateway can
/// never be told about two different releases. Its `version` field is the
/// target every `GET /api/updates` row is judged against.
const CHANNEL_MANIFEST_URL: &str =
    "https://github.com/acowork/ACowork/releases/latest/download/latest.json";

/// `ACOWORK_UPDATE_CHANNEL_URL` stands in for the published manifest — a
/// mirror, or a fixture server in a network that cannot reach GitHub. Same
/// idea as `ACOWORK_UPDATE_BASE_URL` for the bundle itself.
const CHANNEL_URL_ENV: &str = "ACOWORK_UPDATE_CHANNEL_URL";

/// How long a successful channel answer is reused. A release is published in
/// days, not seconds; the panel asks far more often than that.
const CHANNEL_TTL: Duration = Duration::from_secs(30 * 60);

/// A *failed* lookup is retried far sooner: GitHub is unreachable often enough
/// that "unknown" must be a transient state, not a 30-minute one.
const CHANNEL_RETRY: Duration = Duration::from_secs(60);

/// The lookup runs on its own task, never inside `GET /api/updates` (the
/// Desktop gives the whole endpoint 3 s). This only bounds how long that task
/// lives — a reset TLS handshake can take 20 s to give up.
const CHANNEL_TIMEOUT: Duration = Duration::from_secs(25);

// TODO(ponytail): one process-global cache with a TTL, not a per-Gateway
// field — the answer is the same for every deployment and one process serves
// one Gateway. Upgrade: hang it off `AppState` if that ever stops being true.
static CHANNEL_CACHE: Mutex<Option<(Instant, String)>> = Mutex::new(None);
static CHANNEL_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// What version the release channel publishes. Never waits for the network:
/// the last known answer is returned and a stale or missing one kicks a
/// background refresh. `""` means unknown (no answer yet, or the last attempt
/// failed) and every row then reports "no update" rather than a guess.
pub async fn channel_target() -> String {
    let (value, fresh) = cached_channel();
    if !fresh {
        refresh_channel_in_background();
    }
    value
}

/// Same answer, but waits for the network — the CLI is about to exit and can
/// afford it, whereas the HTTP panel cannot.
pub async fn resolve_channel_target() -> String {
    let (value, fresh) = cached_channel();
    if fresh {
        return value;
    }
    fetch_channel_version().await.unwrap_or_default()
}

/// The cached answer and whether it is still fresh. A stale-but-known version
/// is still the best answer we have, so it is returned rather than blanked.
fn cached_channel() -> (String, bool) {
    if let Ok(guard) = CHANNEL_CACHE.lock()
        && let Some((at, version)) = guard.as_ref()
    {
        let ttl = if version.is_empty() { CHANNEL_RETRY } else { CHANNEL_TTL };
        return (version.clone(), at.elapsed() < ttl);
    }
    (String::new(), false)
}

/// Refresh the cache off the request path. One refresh at a time.
pub fn refresh_channel_in_background() {
    if CHANNEL_IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async {
        // Cleared on the way out even if the lookup panics: a flag left set
        // would pin the cache at "unknown" for the life of the process.
        struct InFlight;
        impl Drop for InFlight {
            fn drop(&mut self) {
                CHANNEL_IN_FLIGHT.store(false, Ordering::SeqCst);
            }
        }
        let _in_flight = InFlight;
        let fetched = fetch_channel_version().await.unwrap_or_default();
        if let Ok(mut guard) = CHANNEL_CACHE.lock() {
            *guard = Some((Instant::now(), fetched));
        }
    });
}

async fn fetch_channel_version() -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(CHANNEL_TIMEOUT)
        .build()
        .ok()?;
    let url = std::env::var(CHANNEL_URL_ENV).unwrap_or_else(|_| CHANNEL_MANIFEST_URL.to_string());
    let resp = match client.get(&url).send().await {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!("release channel {url} unreachable: {err}");
            return None;
        }
    };
    if !resp.status().is_success() {
        tracing::warn!("release channel {url} answered {}", resp.status());
        return None;
    }
    version_from_manifest(&resp.text().await.ok()?)
}

/// The `version` field of the updater manifest. Split out so the shape guard
/// is testable without a network: an unrelated 200 (a proxy's error page, a
/// renamed manifest) must read as "unknown", never as a version target.
fn version_from_manifest(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let version = value.get("version")?.as_str()?.trim().to_string();
    if version.is_empty() {
        None
    } else {
        Some(version)
    }
}

/// What an apply replaced, for the caller to report.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CoreUpdateOutcome {
    /// Version tag the bundle was fetched for (`0.2.0`).
    pub version: String,
    /// Every file name written into the install dir.
    pub replaced: Vec<String>,
}

/// Download, verify and unpack the core bundle for `version` into this
/// executable's directory.
///
/// `base_url` is the release download prefix; `None` uses the published
/// GitHub release. It is a parameter rather than a constant so a mirror — and
/// the fixture server the tests point at — can stand in without touching the
/// trust anchor.
pub async fn apply_core_update(
    version: &str,
    base_url: Option<&str>,
) -> Result<CoreUpdateOutcome, String> {
    let version = version.trim().trim_start_matches(['v', 'V']);
    if version.is_empty() {
        return Err(
            "no target version: the release channel could not be read — set [update].target_version in gateway.toml or pass --version"
                .to_string(),
        );
    }
    let platform = bundle::platform_key()
        .ok_or_else(|| format!("no release bundle for {}/{}", std::env::consts::OS, std::env::consts::ARCH))?;
    let asset = bundle::bundle_asset(&platform);
    let base = base_url.unwrap_or(bundle::RELEASE_BASE);
    let url = bundle::asset_url(base, version, &asset);

    let bundle_bytes = download(&url).await?;
    let signature = String::from_utf8(download(&format!("{url}.sig")).await?)
        .map_err(|e| format!("update signature is not UTF-8: {e}"))?;

    let install_dir =
        bundle::install_dir().ok_or_else(|| "cannot locate the running executable".to_string())?;
    let replaced = bundle::apply(
        bundle::UPDATE_PUBKEY,
        &bundle_bytes,
        &signature,
        &install_dir,
    )?;

    Ok(CoreUpdateOutcome {
        version: version.to_string(),
        replaced,
    })
}

/// Fetch a release asset, refusing anything larger than the bundle cap before
/// and after the body arrives (a hostile or broken endpoint must not be able to
/// fill the disk).
// TODO(ponytail): the post-check happens after buffering — a streaming cap
// would bound memory too; the size ceiling is the same either way.
async fn download(url: &str) -> Result<Vec<u8>, String> {
    let resp = reqwest::get(url)
        .await
        .map_err(|e| format!("GET {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GET {url}: HTTP {}", resp.status()));
    }
    if resp
        .content_length()
        .is_some_and(|n| n > bundle::MAX_BUNDLE_BYTES)
    {
        return Err(format!("GET {url}: larger than the bundle cap"));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("GET {url}: {e}"))?;
    if bytes.len() as u64 > bundle::MAX_BUNDLE_BYTES {
        return Err(format!("GET {url}: larger than the bundle cap"));
    }
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::version_from_manifest;

    #[test]
    fn reads_the_version_out_of_the_updater_manifest() {
        // The shape `tauri_plugin_updater` publishes (and the desktop fixture
        // holds): top-level `version`, plus the per-platform asset table.
        let body = r#"{"version":"0.1.4","notes":"","platforms":{"windows-x86_64":{"signature":"x","url":"u"}}}"#;
        assert_eq!(version_from_manifest(body).as_deref(), Some("0.1.4"));
    }

    #[test]
    fn an_unrelated_or_empty_manifest_is_unknown_not_a_target() {
        assert_eq!(version_from_manifest("<!DOCTYPE html>"), None);
        assert_eq!(version_from_manifest("{}"), None);
        assert_eq!(version_from_manifest(r#"{"version":""}"#), None);
        assert_eq!(version_from_manifest(r#"{"version":42}"#), None);
    }
}
