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
            "no target version: set [update].target_version in gateway.toml or pass --version"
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
