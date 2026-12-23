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

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
        let ttl = if version.is_empty() {
            CHANNEL_RETRY
        } else {
            CHANNEL_TTL
        };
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

/// Where the running apply is. Same vocabulary as an app-install job
/// (`middleware::domain::hosted_app::install_jobs`) so the Desktop draws one
/// kind of progress bar for both: only `Download` can carry a percentage, the
/// steps behind it take however long the disk needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Download,
    Install,
    Done,
    Failed,
}

/// The apply this process is running, or ran last — what the Desktop polls.
///
/// A synchronous request was the whole problem: an ~80 MB download from GitHub
/// inside the POST left the settings row saying "Updating…" for minutes with
/// nothing behind it, and no way to tell a slow download from a hung one.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CoreUpdateJob {
    pub phase: UpdatePhase,
    pub version: String,
    pub received_bytes: u64,
    /// 0 when the server sent no `Content-Length`.
    pub total_bytes: u64,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub error: Option<String>,
}

impl CoreUpdateJob {
    /// Whether the job is over (no further transitions).
    pub fn is_terminal(&self) -> bool {
        matches!(self.phase, UpdatePhase::Done | UpdatePhase::Failed)
    }
}

/// One process serves one Gateway host, so the job is a process-global rather
/// than a field on `AppState` — the same shape `CHANNEL_CACHE` already uses.
// TODO(ponytail): a single slot, not a history — a second host in one process
// has nowhere to put its job. Upgrade: key it by host when that happens.
static APPLY_JOB: Mutex<Option<CoreUpdateJob>> = Mutex::new(None);

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A fresh record for an apply of `version`, at its first phase.
fn new_job(version: &str) -> CoreUpdateJob {
    CoreUpdateJob {
        phase: UpdatePhase::Download,
        version: version.trim().trim_start_matches(['v', 'V']).to_string(),
        received_bytes: 0,
        total_bytes: 0,
        started_at: now_secs(),
        finished_at: None,
        error: None,
    }
}

/// Record the start of an apply and return the job the caller polls.
fn job_begin(version: &str) -> CoreUpdateJob {
    let job = new_job(version);
    if let Ok(mut guard) = APPLY_JOB.lock() {
        *guard = Some(job.clone());
    }
    job
}

/// Apply `edit` to the job. No-op once it is over: a late progress tick must
/// never resurrect a finished apply (the same rule as an install job).
fn job_edit(edit: impl FnOnce(&mut CoreUpdateJob)) {
    if let Ok(mut guard) = APPLY_JOB.lock()
        && let Some(job) = guard.as_mut()
        && !job.is_terminal()
    {
        edit(job);
    }
}

/// The apply in flight (or the last one that ran); `None` before any attempt.
pub fn current_job() -> Option<CoreUpdateJob> {
    APPLY_JOB.lock().ok().and_then(|guard| guard.clone())
}

/// Record how an apply ended — the one place both entry points report it.
fn job_finish(result: &Result<CoreUpdateOutcome, String>) {
    job_edit(|job| {
        job.finished_at = Some(now_secs());
        match result {
            Ok(_) => job.phase = UpdatePhase::Done,
            Err(message) => {
                job.phase = UpdatePhase::Failed;
                job.error = Some(message.clone());
            }
        }
    });
    // The Gateway log is where "it hung" gets diagnosed; the panel only ever
    // shows the last reason.
    match result {
        Ok(outcome) => {
            tracing::info!(
                "core update {} applied: {} file(s) replaced",
                outcome.version,
                outcome.replaced.len()
            )
        }
        Err(message) => tracing::warn!("core update failed: {message}"),
    }
}

/// Accept an apply and run it on a background task, returning the job at once.
///
/// The HTTP layer only ACCEPTS the work — the same shape as an app install
/// (ADR-116) — because the alternative is a request that blocks for the whole
/// download and reports nothing while it does.
///
/// Single-flight under the registry's own lock: a second caller gets the job
/// already running instead of a second 80 MB download. Checking outside the
/// lock would let two requests in the same millisecond both start one.
pub fn spawn_apply(version: &str, base_url: Option<String>) -> CoreUpdateJob {
    let mut guard = match APPLY_JOB.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(running) = guard.as_ref().filter(|job| !job.is_terminal()) {
        return running.clone();
    }
    let job = new_job(version);
    *guard = Some(job.clone());
    drop(guard);

    let version = version.to_string();
    tokio::spawn(async move {
        let result = run_apply(&version, base_url.as_deref()).await;
        job_finish(&result);
    });
    job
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
    job_begin(version);
    let result = run_apply(version, base_url).await;
    job_finish(&result);
    result
}

/// The apply itself: download, verify, unpack. Records its own phase and byte
/// progress on the job, so both the HTTP route and the CLI drive one state
/// machine.
async fn run_apply(version: &str, base_url: Option<&str>) -> Result<CoreUpdateOutcome, String> {
    let version = version.trim().trim_start_matches(['v', 'V']);
    if version.is_empty() {
        return Err(
            "no target version: the release channel could not be read — set [update].target_version in gateway.toml or pass --version"
                .to_string(),
        );
    }
    let platform = bundle::platform_key().ok_or_else(|| {
        format!(
            "no release bundle for {}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let asset = bundle::bundle_asset(&platform);
    let base = base_url.unwrap_or(bundle::RELEASE_BASE);
    let url = bundle::asset_url(base, version, &asset);

    // The signature first: it is a few hundred bytes, so the byte bar the
    // Desktop draws belongs to the bundle alone — one 0 → 100 % run instead of
    // a bar that jumps back to nothing when the `.sig` is fetched after it.
    let signature = String::from_utf8(download(&format!("{url}.sig"), false).await?)
        .map_err(|e| format!("update signature is not UTF-8: {e}"))?;
    let bundle_bytes = download(&url, true).await?;

    // Verify + unpack: past the download, no honest percentage exists.
    job_edit(|job| job.phase = UpdatePhase::Install);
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

/// How long a stalled connection is tolerated before the download is failed.
/// Without it the old `reqwest::get` sat on a dead socket for ever, which is
/// what a "stuck at Updating…" report actually was.
const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// A TCP/TLS handshake that never completes must not pin the job either.
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Fetch a release asset, refusing anything larger than the bundle cap before
/// and after the body arrives (a hostile or broken endpoint must not be able to
/// fill the disk).
///
/// `report` puts the byte counts on the job: the bundle is ~80 MB and is the
/// only thing whose progress means anything to the user.
async fn download(url: &str, report: bool) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .read_timeout(DOWNLOAD_IDLE_TIMEOUT)
        .build()
        .map_err(|e| format!("update http client: {e}"))?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("GET {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GET {url}: HTTP {}", resp.status()));
    }
    if let Some(total) = resp.content_length() {
        if total > bundle::MAX_BUNDLE_BYTES {
            return Err(format!("GET {url}: larger than the bundle cap"));
        }
        if report {
            job_edit(|job| {
                job.total_bytes = total;
                job.received_bytes = 0;
            });
        }
    }
    // Chunk by chunk rather than `resp.bytes()`: the byte count *is* the
    // progress bar, and the body is held in memory either way.
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("GET {url}: {e}"))? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > bundle::MAX_BUNDLE_BYTES {
            return Err(format!("GET {url}: larger than the bundle cap"));
        }
        if report {
            let received = bytes.len() as u64;
            job_edit(|job| job.received_bytes = received);
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::version_from_manifest;

    #[tokio::test]
    async fn an_apply_job_records_its_failure_and_never_runs_twice() {
        // A port nothing listens on: the download fails immediately — the
        // smallest stand-in for the dead connection that used to hang.
        let result = super::apply_core_update("0.1.5", Some("http://127.0.0.1:1")).await;
        assert!(result.is_err());

        let job = super::current_job().expect("the attempt is on the record");
        assert!(job.is_terminal());
        assert_eq!(job.version, "0.1.5");
        assert!(job.error.unwrap_or_default().contains("127.0.0.1:1"));
        assert!(job.finished_at.is_some());

        // A finished job is history: the next request starts a real one, and a
        // request that arrives while it runs joins it instead of downloading
        // the same 80 MB a second time. (No await between the two: the spawned
        // task cannot have finished and made the first job terminal.)
        let first = super::spawn_apply("0.1.5", Some("http://127.0.0.1:1".to_string()));
        let second = super::spawn_apply("0.1.6", Some("http://127.0.0.1:1".to_string()));
        assert_eq!(
            second.version, "0.1.5",
            "the second caller joined the first"
        );
        assert_eq!(second.started_at, first.started_at);
    }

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
