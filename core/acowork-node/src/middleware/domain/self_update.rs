//! Upgrading this Node's core binaries from a published release
//! (RELEASING.md §4).
//!
//! Same job as the Gateway's `startup::self_update` — and deliberately a copy
//! rather than a shared call: the Node must not depend on the Gateway crate
//! (ADR-055 §6.20), and the parts worth sharing (URL shape, signature check,
//! unpack + swap) already live in `acowork_core::update::bundle`. What is left
//! here is a small HTTP fetch, thirty lines, which is cheaper than a new crate
//! both binaries would have to link for it.
//!
//! Nothing is restarted: the running processes keep the old image until the
//! next start. A Node that exits on its own is an outage on a machine with no
//! service manager, and `acowork-node service install` is optional.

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
pub async fn apply_core_update(
    version: &str,
    base_url: Option<&str>,
) -> Result<CoreUpdateOutcome, String> {
    let version = version.trim().trim_start_matches(['v', 'V']);
    if version.is_empty() {
        return Err("no target version given".to_string());
    }
    let platform = bundle::platform_key().ok_or_else(|| {
        format!(
            "no release bundle for {}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let base = base_url.unwrap_or(bundle::RELEASE_BASE);
    let url = bundle::asset_url(base, version, &bundle::bundle_asset(&platform));

    let bytes = download(&url).await?;
    let signature = String::from_utf8(download(&format!("{url}.sig")).await?)
        .map_err(|e| format!("update signature is not UTF-8: {e}"))?;

    let install_dir =
        bundle::install_dir().ok_or_else(|| "cannot locate the running executable".to_string())?;
    let replaced = bundle::apply(bundle::UPDATE_PUBKEY, &bytes, &signature, &install_dir)?;

    Ok(CoreUpdateOutcome {
        version: version.to_string(),
        replaced,
    })
}

/// Fetch a release asset, refusing anything above the bundle cap. The cap is
/// checked on `Content-Length` and again on the body: a hostile or broken
/// endpoint must not be able to fill the disk.
// TODO(ponytail): the body check runs after buffering — a streaming cap would
// bound memory too. Same ceiling, one line more when it matters.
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
