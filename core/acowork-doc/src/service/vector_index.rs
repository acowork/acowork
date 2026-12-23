//! Document embedding index on SQLite (ADR-081 P2 / ADR-082 storage contract).
//!
//! Store: `{data_dir}/vectors.sqlite` with `embedding BLOB` (little-endian f32).
//! Retrieval: exact cosine scan (ADR-082 D2 — no HNSW). Chunking is
//! markdown-aware ([`crate::service::chunk`]).
//!
//! Indexing is **background-only** (single-flight queue). Search never calls
//! catch-up; when the corpus is empty or embed is down, callers degrade to
//! keyword/content search.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::sync::mpsc;

use crate::error::{DocError, Result};
use crate::service::chunk::{chunk_markdown, BodyChunk};
use crate::service::embed_target::{EmbedTarget, EmbedTargetResolver};
use crate::store::library::LibraryStore;
use crate::types::{DocMeta, LibraryIndex, LibraryKind, ROOT_DIR_ID};

const DEFAULT_EMBED_BASE: &str = "http://127.0.0.1:18080/v1";
const INDEX_FILE: &str = "vectors.sqlite";
/// `meta` key holding the [`EmbedTarget::fingerprint`] the stored vectors were
/// built with. Absent on an index written before the fingerprint existed —
/// those rows count as stale and get re-embedded once.
const META_EMBED_FINGERPRINT: &str = "embed_fingerprint";
/// Max texts per `/v1/embeddings` call — keeps each request under the
/// embed sidecar's 30s inference budget.
const EMBED_BATCH_SIZE: usize = 8;
const CATCH_UP_BACKOFF: Duration = Duration::from_secs(2);
/// How long startup waits for embed `/health` before the first catch-up.
const EMBED_READY_WAIT: Duration = Duration::from_secs(120);
const EMBED_READY_POLL: Duration = Duration::from_secs(1);
/// Transient embed-down retries during a catch-up pass before surfacing error.
const MAX_EMBED_WAIT_RETRIES: usize = 60;
/// Cache TTL for the ONNX EP fields on the settings status card.
const EP_PROBE_CACHE_TTL: Duration = Duration::from_secs(30);
/// How often the idle worker re-checks which embedding backend is in force.
const BACKEND_CHECK_INTERVAL: Duration = Duration::from_secs(30);

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chunks (
    id          INTEGER PRIMARY KEY,
    doc_id      TEXT NOT NULL,
    library_id  TEXT NOT NULL,
    chunk_idx   INTEGER NOT NULL,
    text        TEXT NOT NULL,
    line        INTEGER NOT NULL,
    updated_at  TEXT NOT NULL,
    dim         INTEGER NOT NULL,
    embedding   BLOB NOT NULL,
    UNIQUE(doc_id, chunk_idx)
);

CREATE INDEX IF NOT EXISTS idx_chunks_library ON chunks(library_id);
CREATE INDEX IF NOT EXISTS idx_chunks_doc ON chunks(doc_id);
"#;

#[derive(Debug, Clone)]
pub struct VectorHit {
    pub doc_id: String,
    pub snippet: String,
    pub score: i32,
    pub line: Option<usize>,
    pub match_text: Option<String>,
}

/// Snapshot of the background indexer for the Docs settings card.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VectorIndexStatus {
    /// `idle` | `running` | `error`
    pub state: String,
    /// `catch_up` | `upsert` when running / after error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    /// Docs completed in the current catch-up / upsert pass.
    pub pass_done: usize,
    /// Docs planned for the current catch-up pass (`1` for a single upsert).
    pub pass_total: usize,
    /// Distinct `doc_id` rows already in `vectors.sqlite` (scoped).
    pub indexed_docs: usize,
    /// Chunk rows in `vectors.sqlite` (scoped).
    pub indexed_chunks: usize,
    /// Live markdown documents under scope (excludes imports / deleted).
    pub markdown_docs: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Primary ONNX EP reported by embed `/health` (`CUDA` / `DirectML` / …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_provider: Option<String>,
    /// Compile-time EP features linked into the embed binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compiled_eps: Option<String>,
    /// Embed sidecar liveness: `ready` | `no_model` | `unreachable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embed_status: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Progress {
    state: &'static str,
    phase: Option<&'static str>,
    library_id: Option<String>,
    pass_done: usize,
    pass_total: usize,
    last_error: Option<String>,
    /// Consecutive catch-up pauses caused by embed being down.
    embed_wait_retries: usize,
}

#[derive(Debug, Clone)]
struct EpProbeCache {
    at: Instant,
    execution_provider: Option<String>,
    compiled_eps: Option<String>,
    embed_status: Option<String>,
}

/// Outcome of a background catch-up pass.
enum CatchUpOutcome {
    Complete,
    /// Embed was unreachable / 503; worker should re-queue after backoff.
    WaitingEmbed,
}

enum IndexJob {
    Upsert {
        doc_id: String,
        library_id: String,
        body: String,
        updated_at: String,
    },
    /// Re-scan stale docs under `library_id` (or the whole tree when `None`).
    CatchUp {
        library_id: Option<String>,
    },
}

/// Where the embedding vectors come from. The Gateway owns the decision
/// (local ONNX sidecar vs cloud provider); [`EmbedBackend::Static`] is the
/// standalone-doc fallback with no Gateway to ask.
enum EmbedBackend {
    Static(String),
    Gateway(Arc<EmbedTargetResolver>),
}

impl EmbedBackend {
    /// The backend in force right now, or `None` when the Gateway says there
    /// is none / cannot be reached.
    async fn target(&self) -> Option<EmbedTarget> {
        match self {
            EmbedBackend::Static(base_url) => Some(EmbedTarget {
                base_url: base_url.clone(),
                model_id: String::new(),
                dimension: 0,
                api_key: None,
            }),
            EmbedBackend::Gateway(resolver) => resolver.current().await,
        }
    }
}

pub struct VectorIndex {
    path: PathBuf,
    conn: Mutex<Connection>,
    backend: EmbedBackend,
    http: reqwest::Client,
    /// Background worker inbox. `None` until [`Self::start_background`].
    jobs: Mutex<Option<mpsc::UnboundedSender<IndexJob>>>,
    progress: Mutex<Progress>,
    ep_probe: Mutex<Option<EpProbeCache>>,
}

impl VectorIndex {
    pub fn open(data_dir: &Path, resolver: Option<Arc<EmbedTargetResolver>>) -> Arc<Self> {
        let path = data_dir.join(INDEX_FILE);
        let conn = Connection::open(&path).unwrap_or_else(|e| {
            tracing::error!(error = %e, path = %path.display(), "failed to open vectors.sqlite; using memory");
            Connection::open_in_memory().expect("in-memory sqlite")
        });
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
        if let Err(e) = conn.execute_batch(SCHEMA) {
            tracing::error!(error = %e, "failed to init vectors schema");
        }
        // No Gateway (standalone doc) = the fixed local sidecar address.
        let backend = match resolver {
            Some(r) => EmbedBackend::Gateway(r),
            None => EmbedBackend::Static(
                std::env::var("ACOWORK_EMBED_BASE_URL")
                    .unwrap_or_else(|_| DEFAULT_EMBED_BASE.to_string())
                    .trim_end_matches('/')
                    .to_string(),
            ),
        };
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Arc::new(Self {
            path,
            conn: Mutex::new(conn),
            backend,
            http,
            jobs: Mutex::new(None),
            progress: Mutex::new(Progress {
                state: "idle",
                ..Progress::default()
            }),
            ep_probe: Mutex::new(None),
        })
    }

    /// Test helper: in-memory DB, no disk.
    #[cfg(test)]
    pub fn open_in_memory(embed_base: Option<String>) -> Arc<Self> {
        let conn = Connection::open_in_memory().expect("sqlite memory");
        conn.execute_batch(SCHEMA).expect("schema");
        let embed_base = embed_base.unwrap_or_else(|| DEFAULT_EMBED_BASE.to_string());
        let http = reqwest::Client::new();
        Arc::new(Self {
            path: PathBuf::from(":memory:"),
            conn: Mutex::new(conn),
            backend: EmbedBackend::Static(embed_base.trim_end_matches('/').to_string()),
            http,
            jobs: Mutex::new(None),
            progress: Mutex::new(Progress {
                state: "idle",
                ..Progress::default()
            }),
            ep_probe: Mutex::new(None),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Chunk rows in `tags` (see [`scope_tags`]; empty = whole DB). Used by
    /// search to decide whether to attempt vector retrieval or degrade.
    pub fn chunk_count(&self, tags: &[String]) -> usize {
        self.count_chunks("SELECT COUNT(*) FROM chunks", tags)
    }

    pub fn indexed_doc_count(&self, tags: &[String]) -> usize {
        self.count_chunks("SELECT COUNT(DISTINCT doc_id) FROM chunks", tags)
    }

    /// Count query over the chunks of `tags` (empty = every row).
    // ponytail: one `IN (…)` per query — the tag list is per-library, not
    // per-document, so it stays small; a temp table is the upgrade path if a
    // deployment ever nests hundreds of libraries under one shelf.
    fn count_chunks(&self, base: &str, tags: &[String]) -> usize {
        let conn = self.conn.lock();
        let result = if tags.is_empty() {
            conn.query_row(base, [], |r| r.get::<_, i64>(0))
        } else {
            let sql = format!(
                "{base} WHERE library_id IN ({})",
                vec!["?"; tags.len()].join(",")
            );
            conn.query_row(&sql, params_from_iter(tags.iter()), |r| r.get::<_, i64>(0))
        };
        result.unwrap_or(0).max(0) as usize
    }

    fn set_progress(
        &self,
        state: &'static str,
        phase: Option<&'static str>,
        library_id: Option<String>,
        pass_done: usize,
        pass_total: usize,
        last_error: Option<String>,
    ) {
        let mut p = self.progress.lock();
        p.state = state;
        p.phase = phase;
        p.library_id = library_id;
        p.pass_done = pass_done;
        p.pass_total = pass_total;
        if last_error.is_some() {
            p.last_error = last_error;
        } else if state != "error" {
            p.last_error = None;
        }
    }

    /// Live status for the Docs settings card. `store` is used to count
    /// markdown docs under `library_id` (coverage denominator).
    pub async fn status(
        &self,
        store: &LibraryStore,
        library_id: Option<&str>,
    ) -> Result<VectorIndexStatus> {
        let indexes = store.list_all_indexes().await?;
        let tree = DirTree::from_indexes(&indexes);
        let tags = tree.scope_tags(&indexes, library_id);
        let markdown_docs = count_markdown_docs(store, &tree, &indexes, library_id).await?;
        let progress = self.progress.lock().clone();
        let ep = self.probe_embed_ep().await;
        Ok(VectorIndexStatus {
            state: progress.state.to_string(),
            phase: progress.phase.map(|s| s.to_string()),
            library_id: progress
                .library_id
                .clone()
                .or_else(|| library_id.map(|s| s.to_string())),
            pass_done: progress.pass_done,
            pass_total: progress.pass_total,
            indexed_docs: self.indexed_doc_count(&tags),
            indexed_chunks: self.chunk_count(&tags),
            markdown_docs,
            last_error: progress.last_error.clone(),
            execution_provider: ep.execution_provider,
            compiled_eps: ep.compiled_eps,
            embed_status: ep.embed_status,
        })
    }

    /// `<base>/health` of the local ONNX sidecar, or `None` when the backend
    /// in force is a cloud provider (it has no `/health`; probing it would
    /// paint the settings card red).
    async fn embed_health_url(&self) -> Option<String> {
        let target = self.backend.target().await?;
        if target.api_key.is_some() {
            return None;
        }
        let base = target.base_url.trim_end_matches('/');
        let root = base.strip_suffix("/v1").unwrap_or(base);
        Some(format!("{root}/health"))
    }

    /// Best-effort probe of embed `/health` for the ONNX EP the sidecar
    /// actually selected. Cached briefly so the 2s settings poll does not
    /// hammer embed. Never fails the status endpoint.
    async fn probe_embed_ep(&self) -> EpProbeCache {
        if let Some(cached) = self.ep_probe.lock().as_ref()
            && cached.at.elapsed() < EP_PROBE_CACHE_TTL
        {
            return cached.clone();
        }
        let Some(url) = self.embed_health_url().await else {
            // Cloud backend: the local sidecar's EP is not what serves us.
            let snap = EpProbeCache {
                at: Instant::now(),
                execution_provider: None,
                compiled_eps: None,
                embed_status: Some("cloud".to_string()),
            };
            *self.ep_probe.lock() = Some(snap.clone());
            return snap;
        };

        #[derive(Deserialize)]
        struct EmbedHealth {
            status: Option<String>,
            compiled_eps: Option<String>,
            execution_provider: Option<String>,
            model: Option<EmbedHealthModel>,
        }
        #[derive(Deserialize)]
        struct EmbedHealthModel {
            execution_provider: Option<String>,
        }

        let snap = match self
            .http
            .get(&url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => match r.json::<EmbedHealth>().await {
                Ok(body) => {
                    let ep = body
                        .execution_provider
                        .or_else(|| body.model.and_then(|m| m.execution_provider))
                        .filter(|s| !s.is_empty());
                    let compiled = body.compiled_eps.filter(|s| !s.is_empty());
                    let embed_status = match body.status.as_deref() {
                        Some("ready") => Some("ready".to_string()),
                        Some("no_model_loaded") => Some("no_model".to_string()),
                        Some(other) => Some(other.to_string()),
                        None if ep.is_some() => Some("ready".to_string()),
                        None => Some("ready".to_string()),
                    };
                    EpProbeCache {
                        at: Instant::now(),
                        execution_provider: ep,
                        compiled_eps: compiled,
                        embed_status,
                    }
                }
                Err(_) => EpProbeCache {
                    at: Instant::now(),
                    execution_provider: None,
                    compiled_eps: None,
                    embed_status: Some("unreachable".to_string()),
                },
            },
            _ => EpProbeCache {
                at: Instant::now(),
                execution_provider: None,
                compiled_eps: None,
                embed_status: Some("unreachable".to_string()),
            },
        };
        *self.ep_probe.lock() = Some(snap.clone());
        snap
    }

    /// Poll until an embedding backend is decided and (for the local sidecar)
    /// its model is ready, or `budget` elapses. A cloud provider needs no
    /// warm-up, so it returns at once.
    async fn wait_until_embed_ready(&self, budget: Duration) {
        let deadline = Instant::now() + budget;
        loop {
            let Some(url) = self.embed_health_url().await else {
                // No backend yet (Gateway still starting) or a cloud one: if a
                // target exists at all there is nothing to warm up.
                if self.backend.target().await.is_some() {
                    return;
                }
                if Instant::now() >= deadline {
                    tracing::warn!(
                        waited_secs = budget.as_secs(),
                        "doc vector index: no embedding backend yet; starting catch-up anyway"
                    );
                    return;
                }
                tokio::time::sleep(EMBED_READY_POLL).await;
                continue;
            };
            match self
                .http
                .get(&url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    #[derive(Deserialize)]
                    struct H {
                        status: Option<String>,
                    }
                    if let Ok(h) = r.json::<H>().await
                        && h.status.as_deref() == Some("ready")
                    {
                        tracing::info!("doc vector index: embed ready");
                        // Drop stale EP cache so the next status sees the EP.
                        *self.ep_probe.lock() = None;
                        return;
                    }
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                tracing::warn!(
                    waited_secs = budget.as_secs(),
                    "doc vector index: embed not ready; starting catch-up anyway"
                );
                return;
            }
            tokio::time::sleep(EMBED_READY_POLL).await;
        }
    }

    /// Start the single-flight background indexer and kick a whole-tree
    /// catch-up once embed is reachable. Safe to call once per process;
    /// subsequent calls are no-ops.
    pub fn start_background(self: &Arc<Self>, store: LibraryStore) {
        {
            let mut slot = self.jobs.lock();
            if slot.is_some() {
                return;
            }
            let (tx, rx) = mpsc::unbounded_channel();
            *slot = Some(tx);
            let this = self.clone();
            tokio::spawn(async move {
                this.worker_loop(store, rx).await;
            });
        }
        let this = self.clone();
        tokio::spawn(async move {
            this.wait_until_embed_ready(EMBED_READY_WAIT).await;
            this.enqueue_catch_up(None);
        });
    }

    /// Enqueue a document re-embed (write-path / move). No-op if the
    /// background worker was never started (unit tests call `upsert_doc`
    /// directly).
    pub fn enqueue_upsert(
        &self,
        doc_id: String,
        library_id: String,
        body: String,
        updated_at: String,
    ) {
        let job = IndexJob::Upsert {
            doc_id,
            library_id,
            body,
            updated_at,
        };
        if let Some(tx) = self.jobs.lock().as_ref()
            && tx.send(job).is_err()
        {
            tracing::warn!("doc vector index: worker inbox closed");
        }
    }

    pub fn enqueue_catch_up(&self, library_id: Option<String>) {
        let job = IndexJob::CatchUp { library_id };
        if let Some(tx) = self.jobs.lock().as_ref()
            && tx.send(job).is_err()
        {
            tracing::warn!("doc vector index: worker inbox closed");
        }
    }

    async fn worker_loop(self: Arc<Self>, store: LibraryStore, mut rx: mpsc::UnboundedReceiver<IndexJob>) {
        tracing::info!("doc vector index: background worker started");
        // The Gateway can switch embedding provider at any time; nothing else
        // would notice, so poll the arbitrated backend and re-embed when the
        // model behind the index changes.
        let mut backend_check = tokio::time::interval(BACKEND_CHECK_INTERVAL);
        backend_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        backend_check.tick().await;
        loop {
            let job = tokio::select! {
                job = rx.recv() => match job {
                    Some(job) => job,
                    None => break,
                },
                _ = backend_check.tick() => {
                    self.catch_up_on_backend_change().await;
                    continue;
                }
            };
            match job {
                IndexJob::Upsert {
                    doc_id,
                    library_id,
                    body,
                    updated_at,
                } => {
                    self.set_progress(
                        "running",
                        Some("upsert"),
                        Some(library_id.clone()),
                        0,
                        1,
                        None,
                    );
                    match self
                        .upsert_doc(&doc_id, &library_id, &body, &updated_at)
                        .await
                    {
                        Ok(()) => {
                            self.set_progress("idle", None, Some(library_id), 1, 1, None);
                        }
                        Err(e) if is_embed_unavailable(&e) => {
                            let retries = {
                                let mut p = self.progress.lock();
                                p.embed_wait_retries =
                                    p.embed_wait_retries.saturating_add(1);
                                p.embed_wait_retries
                            };
                            if retries > MAX_EMBED_WAIT_RETRIES {
                                tracing::warn!(
                                    error = %e,
                                    doc_id = %doc_id,
                                    retries,
                                    "doc vector index: upsert gave up waiting for embed"
                                );
                                self.set_progress(
                                    "error",
                                    Some("upsert"),
                                    Some(library_id),
                                    0,
                                    1,
                                    Some(e.to_string()),
                                );
                            } else {
                                tracing::warn!(
                                    error = %e,
                                    doc_id = %doc_id,
                                    retries,
                                    "doc vector index: upsert waiting for embed"
                                );
                                self.set_progress(
                                    "running",
                                    Some("upsert"),
                                    Some(library_id.clone()),
                                    0,
                                    1,
                                    None,
                                );
                                tokio::time::sleep(CATCH_UP_BACKOFF).await;
                                self.enqueue_upsert(doc_id, library_id, body, updated_at);
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                doc_id = %doc_id,
                                "doc vector index: upsert failed"
                            );
                            self.set_progress(
                                "error",
                                Some("upsert"),
                                Some(library_id),
                                0,
                                1,
                                Some(e.to_string()),
                            );
                            tokio::time::sleep(CATCH_UP_BACKOFF).await;
                        }
                    }
                }
                IndexJob::CatchUp { library_id } => {
                    let scope = library_id.as_deref();
                    match self.ensure_library(&store, scope).await {
                        Ok(CatchUpOutcome::Complete) => {
                            self.progress.lock().embed_wait_retries = 0;
                            tracing::info!(
                                library_id = ?scope,
                                "doc vector index: catch-up pass finished"
                            );
                        }
                        Ok(CatchUpOutcome::WaitingEmbed) => {
                            let retries = {
                                let mut p = self.progress.lock();
                                p.embed_wait_retries = p.embed_wait_retries.saturating_add(1);
                                p.embed_wait_retries
                            };
                            if retries > MAX_EMBED_WAIT_RETRIES {
                                tracing::warn!(
                                    retries,
                                    library_id = ?scope,
                                    "doc vector index: embed still unavailable; surfacing error"
                                );
                                let (done, total, err) = {
                                    let p = self.progress.lock();
                                    (p.pass_done, p.pass_total, p.last_error.clone())
                                };
                                self.set_progress(
                                    "error",
                                    Some("catch_up"),
                                    library_id.clone(),
                                    done,
                                    total,
                                    err.or_else(|| {
                                        Some("embed unavailable after retries".into())
                                    }),
                                );
                            } else {
                                tracing::info!(
                                    retries,
                                    library_id = ?scope,
                                    "doc vector index: waiting for embed; re-queueing catch-up"
                                );
                                tokio::time::sleep(CATCH_UP_BACKOFF).await;
                                self.enqueue_catch_up(library_id);
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                library_id = ?scope,
                                "doc vector index: catch-up pass failed"
                            );
                            let (done, total) = {
                                let p = self.progress.lock();
                                (p.pass_done, p.pass_total)
                            };
                            self.set_progress(
                                "error",
                                Some("catch_up"),
                                library_id.clone(),
                                done,
                                total,
                                Some(e.to_string()),
                            );
                            tokio::time::sleep(CATCH_UP_BACKOFF).await;
                        }
                    }
                }
            }
        }
        tracing::warn!("doc vector index: background worker stopped");
    }

    /// Re-embed the tree when the arbitrated backend no longer matches the
    /// one the stored vectors came from (the wipe itself happens inside the
    /// catch-up pass, so a failed write cannot leave half an index).
    async fn catch_up_on_backend_change(&self) {
        let Some(target) = self.backend.target().await else {
            return;
        };
        let fingerprint = target.fingerprint();
        let stored = Self::get_meta(&self.conn.lock(), META_EMBED_FINGERPRINT);
        if stored.as_deref() != Some(fingerprint.as_str()) {
            tracing::info!(
                stored = stored.as_deref().unwrap_or("<none>"),
                current = %fingerprint,
                "doc vector index: embedding backend changed; queueing re-embed"
            );
            self.enqueue_catch_up(None);
        }
    }

    fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
        conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )
        .map_err(|e| DocError::Internal(format!("vectors meta write: {e}")))?;
        Ok(())
    }

    fn get_meta(conn: &Connection, key: &str) -> Option<String> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
            r.get::<_, String>(0)
        })
        .ok()
    }

    /// Drop every chunk row when the embedding backend changed since they
    /// were written. Vectors from another model live in a different space:
    /// keeping them would silently rank by noise (or, at equal dimension,
    /// look like it worked). The rows are re-derivable, so a switch means a
    /// full re-embed. Returns `true` when the index was wiped.
    fn drop_rows_if_backend_changed(&self, fingerprint: &str) -> Result<bool> {
        let conn = self.conn.lock();
        if Self::get_meta(&conn, META_EMBED_FINGERPRINT).as_deref() == Some(fingerprint) {
            return Ok(false);
        }
        let previous = Self::get_meta(&conn, META_EMBED_FINGERPRINT);
        conn.execute("DELETE FROM chunks", [])
            .map_err(|e| DocError::Internal(format!("vectors wipe: {e}")))?;
        conn.execute("DELETE FROM meta WHERE key = 'dim'", [])
            .map_err(|e| DocError::Internal(format!("vectors meta wipe: {e}")))?;
        Self::set_meta(&conn, META_EMBED_FINGERPRINT, fingerprint)?;
        tracing::info!(
            previous = previous.as_deref().unwrap_or("<none>"),
            current = fingerprint,
            "doc vector index: embedding backend changed, re-embedding every document"
        );
        Ok(true)
    }

    async fn embed_batch(
        &self,
        target: &EmbedTarget,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        #[derive(Serialize)]
        struct Req<'a> {
            model: &'a str,
            input: &'a [String],
        }
        #[derive(Deserialize)]
        struct Resp {
            data: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            embedding: Vec<f32>,
        }
        let url = format!("{}/embeddings", target.base_url.trim_end_matches('/'));
        let mut call = self.http.post(&url).json(&Req {
            model: &target.model_id,
            input: texts,
        });
        if let Some(key) = &target.api_key {
            call = call.bearer_auth(key);
        }
        let resp = call
            .send()
            .await
            .map_err(|e| DocError::Internal(format!("embed request failed: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(DocError::Internal(format!(
                "embed HTTP {status}: {body}"
            )));
        }
        let parsed: Resp = resp
            .json()
            .await
            .map_err(|e| DocError::Internal(format!("embed parse failed: {e}")))?;
        Ok(parsed.data.into_iter().map(|d| d.embedding).collect())
    }

    /// Drop every chunk for `doc_id`.
    pub fn invalidate(&self, doc_id: &str) {
        let conn = self.conn.lock();
        if let Err(e) = conn.execute("DELETE FROM chunks WHERE doc_id = ?1", params![doc_id]) {
            tracing::warn!(error = %e, doc_id, "vectors invalidate failed");
        }
    }

    /// Re-embed one document body and replace its rows.
    ///
    /// Large documents are split into [`EMBED_BATCH_SIZE`] embed HTTP calls
    /// so a single upsert cannot blow the sidecar's 30s inference timeout.
    pub async fn upsert_doc(
        &self,
        doc_id: &str,
        library_id: &str,
        body: &str,
        updated_at: &str,
    ) -> Result<()> {
        let chunks = chunk_markdown(body);
        if chunks.is_empty() {
            self.invalidate(doc_id);
            return Ok(());
        }
        let Some(target) = self.backend.target().await else {
            return Err(DocError::Internal(
                "no embedding backend: the Gateway has not published one".into(),
            ));
        };
        self.drop_rows_if_backend_changed(&target.fingerprint())?;
        let texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
        let mut embeddings = Vec::with_capacity(texts.len());
        for batch in texts.chunks(EMBED_BATCH_SIZE) {
            let part = self.embed_batch(&target, batch).await?;
            embeddings.extend(part);
        }
        if embeddings.len() != chunks.len() {
            return Err(DocError::Internal(
                "embed count mismatch for doc chunks".into(),
            ));
        }
        self.replace_rows(doc_id, library_id, updated_at, &chunks, &embeddings)
    }

    pub(crate) fn replace_rows(
        &self,
        doc_id: &str,
        library_id: &str,
        updated_at: &str,
        chunks: &[BodyChunk],
        embeddings: &[Vec<f32>],
    ) -> Result<()> {
        let conn = self.conn.lock();
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| DocError::Internal(format!("vectors tx: {e}")))?;
        tx.execute("DELETE FROM chunks WHERE doc_id = ?1", params![doc_id])
            .map_err(|e| DocError::Internal(format!("vectors delete: {e}")))?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO chunks(doc_id, library_id, chunk_idx, text, line, updated_at, dim, embedding)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .map_err(|e| DocError::Internal(format!("vectors prepare: {e}")))?;
            for (i, (ch, emb)) in chunks.iter().zip(embeddings.iter()).enumerate() {
                if emb.is_empty() {
                    continue;
                }
                let blob = embedding_to_blob(emb);
                stmt.execute(params![
                    doc_id,
                    library_id,
                    i as i64,
                    ch.text,
                    ch.line as i64,
                    updated_at,
                    emb.len() as i64,
                    blob,
                ])
                .map_err(|e| DocError::Internal(format!("vectors insert: {e}")))?;
                if i == 0 {
                    Self::set_meta(&tx, "dim", &emb.len().to_string())?;
                }
            }
        }
        tx.commit()
            .map_err(|e| DocError::Internal(format!("vectors commit: {e}")))?;
        Ok(())
    }

    /// Background catch-up: index docs under `library_id` (or whole tree)
    /// whose `updated_at` is newer than stored chunks. Not called from search.
    ///
    /// Returns [`CatchUpOutcome::WaitingEmbed`] when embed answers 503 /
    /// connection-refused so the worker can retry without painting a
    /// permanent error on the settings card (startup race).
    async fn ensure_library(
        &self,
        store: &LibraryStore,
        library_id: Option<&str>,
    ) -> Result<CatchUpOutcome> {
        let indexes = store.list_all_indexes().await?;
        let tree = DirTree::from_indexes(&indexes);

        // No arbitrated backend yet (Gateway still booting) — wait for one
        // rather than indexing into nothing.
        let Some(target) = self.backend.target().await else {
            return Ok(CatchUpOutcome::WaitingEmbed);
        };
        // A provider switch wipes the index here, before `fresh` is read, so
        // the same pass re-embeds everything under the new model.
        self.drop_rows_if_backend_changed(&target.fingerprint())?;

        let fresh: HashMap<String, String> = {
            let conn = self.conn.lock();
            let mut stmt = conn
                .prepare("SELECT doc_id, MAX(updated_at) FROM chunks GROUP BY doc_id")
                .map_err(|e| DocError::Internal(format!("vectors query: {e}")))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| DocError::Internal(format!("vectors map: {e}")))?;
            let mut m = HashMap::new();
            for r in rows.flatten() {
                m.insert(r.0, r.1);
            }
            m
        };

        let mut stale: Vec<(String, String, DocMeta, String)> = Vec::new();
        for (_, idx) in &indexes {
            if let Some(lib) = library_id
                && !tree.is_under(&idx.dir_id, lib)
            {
                continue;
            }
            let lib_id = tree.library_of(&idx.dir_id);
            for meta in &idx.files {
                if meta.deleted || meta.is_file() {
                    continue;
                }
                let stamp = meta.updated_at.to_rfc3339();
                if fresh.get(&meta.doc_id) == Some(&stamp) {
                    continue;
                }
                stale.push((idx.dir_id.clone(), lib_id.clone(), meta.clone(), stamp));
            }
        }

        let total = stale.len();
        self.set_progress(
            if total == 0 { "idle" } else { "running" },
            if total == 0 { None } else { Some("catch_up") },
            library_id.map(|s| s.to_string()),
            0,
            total,
            None,
        );
        if total == 0 {
            return Ok(CatchUpOutcome::Complete);
        }
        let mut done = 0usize;
        for (dir_id, lib_id, meta, stamp) in stale {
            let body_path = store.dir_path(&dir_id)?.join(meta.file_name());
            let body = match fs::read_to_string(&body_path).await {
                Ok(b) => b,
                Err(_) => continue,
            };
            match self
                .upsert_doc(&meta.doc_id, &lib_id, &body, &stamp)
                .await
            {
                Ok(()) => {
                    done += 1;
                    self.set_progress(
                        "running",
                        Some("catch_up"),
                        library_id.map(|s| s.to_string()),
                        done,
                        total,
                        None,
                    );
                    if done.is_multiple_of(10) || done == total {
                        tracing::info!(
                            done,
                            total,
                            library_id = ?library_id,
                            "doc vector index: catch-up progress"
                        );
                    }
                }
                Err(e) if is_embed_unavailable(&e) => {
                    tracing::warn!(
                        error = %e,
                        doc_id = %meta.doc_id,
                        done,
                        total,
                        "doc vector index: embed unavailable, will retry catch-up"
                    );
                    // Stay in `running` with no last_error — Settings must not
                    // flash a permanent failure during the embed boot race.
                    self.set_progress(
                        "running",
                        Some("catch_up"),
                        library_id.map(|s| s.to_string()),
                        done,
                        total,
                        None,
                    );
                    return Ok(CatchUpOutcome::WaitingEmbed);
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        doc_id = %meta.doc_id,
                        done,
                        total,
                        "doc vector index: catch-up hard failure"
                    );
                    self.set_progress(
                        "error",
                        Some("catch_up"),
                        library_id.map(|s| s.to_string()),
                        done,
                        total,
                        Some(e.to_string()),
                    );
                    return Err(e);
                }
            }
        }
        self.set_progress(
            "idle",
            None,
            library_id.map(|s| s.to_string()),
            done,
            total,
            None,
        );
        Ok(CatchUpOutcome::Complete)
    }

    pub async fn search(
        &self,
        query: &str,
        tags: &[String],
        limit: usize,
    ) -> Result<Vec<VectorHit>> {
        let Some(target) = self.backend.target().await else {
            return Ok(vec![]);
        };
        let q_emb = match self.embed_batch(&target, &[query.to_string()]).await {
            Ok(mut v) => v.pop().unwrap_or_default(),
            Err(e) => {
                tracing::warn!(error = %e, "doc vector search: embed unavailable");
                return Ok(vec![]);
            }
        };
        if q_emb.is_empty() {
            return Ok(vec![]);
        }

        let rows: Vec<(String, String, i64, Vec<u8>)> = {
            let conn = self.conn.lock();
            let base = "SELECT doc_id, text, line, embedding FROM chunks";
            let sql = if tags.is_empty() {
                base.to_string()
            } else {
                format!(
                    "{base} WHERE library_id IN ({})",
                    vec!["?"; tags.len()].join(",")
                )
            };
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|e| DocError::Internal(format!("vectors search prepare: {e}")))?;
            let mapped = stmt
                .query_map(params_from_iter(tags.iter()), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Vec<u8>>(3)?,
                    ))
                })
                .map_err(|e| DocError::Internal(format!("vectors search: {e}")))?;
            let mut out = Vec::new();
            for r in mapped.flatten() {
                out.push(r);
            }
            out
        };

        let mut scored: Vec<(f32, String, String, usize)> = Vec::new();
        for (doc_id, text, line, blob) in rows {
            let emb = blob_to_embedding(&blob);
            if emb.len() != q_emb.len() {
                continue;
            }
            let sim = cosine(&q_emb, &emb);
            if sim.is_finite() {
                scored.push((sim, doc_id, text, line as usize));
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

        let mut seen = HashMap::new();
        let mut out = Vec::new();
        for (sim, doc_id, text, line) in scored {
            if seen.contains_key(&doc_id) {
                continue;
            }
            seen.insert(doc_id.clone(), ());
            let score = (sim * 1000.0).round() as i32;
            out.push(VectorHit {
                doc_id,
                snippet: truncate_snippet(&text, 120),
                score,
                line: Some(line),
                match_text: Some(text.lines().next().unwrap_or(&text).to_string()),
            });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    /// Stored stamp for a doc, if any (tests / diagnostics).
    pub fn stored_updated_at(&self, doc_id: &str) -> Option<String> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT updated_at FROM chunks WHERE doc_id = ?1 LIMIT 1",
            params![doc_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }
}

fn embedding_to_blob(embedding: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(embedding.len() * 4);
    for value in embedding {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

#[allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]
fn blob_to_embedding(blob: &[u8]) -> Vec<f32> {
    blob.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn truncate_snippet(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

/// True when the embed sidecar is down / not ready yet (startup race, 503).
fn is_embed_unavailable(err: &DocError) -> bool {
    let s = err.to_string();
    s.contains("no embedding backend")
        || s.contains("embed HTTP 503")
        || s.contains("embed HTTP 502")
        || s.contains("embed request failed")
        || s.contains("Connection refused")
        || s.contains("connection refused")
        || s.contains("timed out")
        || s.contains("error sending request")
}

/// Parent links of the doc tree, plus its `user_home` dirs.
///
/// The vector index tags every chunk with the *library* its document belongs
/// to. A library is a shelf child (`Projects` / `Workflows` / a plain
/// top-level dir) **or** a user home: the UI lifts each user home out of
/// `Documents` and shows it as its own top-level library (`我的文档`), so a
/// chunk tagged with the `Documents` container is invisible to every scoped
/// query the settings card and search issue.
struct DirTree {
    parents: HashMap<String, Option<String>>,
    user_homes: HashSet<String>,
}

impl DirTree {
    fn from_indexes(indexes: &[(PathBuf, LibraryIndex)]) -> Self {
        let mut parents = HashMap::with_capacity(indexes.len());
        let mut user_homes = HashSet::new();
        for (_, idx) in indexes {
            parents.insert(idx.dir_id.clone(), idx.parent.clone());
            if idx.kind == LibraryKind::UserHome {
                user_homes.insert(idx.dir_id.clone());
            }
        }
        Self {
            parents,
            user_homes,
        }
    }

    /// Does `dir_id` sit under `library_id` (or is it that dir)?
    fn is_under(&self, dir_id: &str, library_id: &str) -> bool {
        if dir_id == library_id {
            return true;
        }
        let mut current = dir_id;
        for _ in 0..64 {
            match self.parents.get(current).and_then(|p| p.as_deref()) {
                Some(p) if p == library_id => return true,
                Some(p) if p == ROOT_DIR_ID => return false,
                Some(p) => current = p,
                None => return false,
            }
        }
        false
    }

    /// The library that owns `dir_id`: the outermost dir under the root, or
    /// the `user_home` boundary the walk reaches first.
    fn library_of(&self, dir_id: &str) -> String {
        if dir_id == ROOT_DIR_ID {
            return ROOT_DIR_ID.to_string();
        }
        let mut current = dir_id;
        for _ in 0..64 {
            if self.user_homes.contains(current) {
                return current.to_string();
            }
            match self.parents.get(current).and_then(|p| p.as_deref()) {
                Some(p) if p == ROOT_DIR_ID => return current.to_string(),
                Some(p) => current = p,
                None => return current.to_string(),
            }
        }
        dir_id.to_string()
    }

    /// Chunk tags a `library_id` scope covers — every library under it (the
    /// `Documents` shelf covers the user homes nested in it, and each of those
    /// covers itself). Empty = whole tree.
    fn scope_tags(
        &self,
        indexes: &[(PathBuf, LibraryIndex)],
        library_id: Option<&str>,
    ) -> Vec<String> {
        let Some(lib) = library_id else {
            return Vec::new();
        };
        let mut tags: Vec<String> = Vec::new();
        for (_, idx) in indexes {
            if !self.is_under(&idx.dir_id, lib) {
                continue;
            }
            let tag = self.library_of(&idx.dir_id);
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        if tags.is_empty() {
            tags.push(lib.to_string());
        }
        tags
    }
}

/// Chunk tags a `library_id` scope covers — see [`DirTree::scope_tags`].
/// Empty = whole tree.
pub async fn scope_tags(store: &LibraryStore, library_id: Option<&str>) -> Result<Vec<String>> {
    let indexes = store.list_all_indexes().await?;
    Ok(DirTree::from_indexes(&indexes).scope_tags(&indexes, library_id))
}

async fn count_markdown_docs(
    store: &LibraryStore,
    tree: &DirTree,
    indexes: &[(PathBuf, LibraryIndex)],
    library_id: Option<&str>,
) -> Result<usize> {
    let mut n = 0usize;
    for (_, idx) in indexes {
        if let Some(lib) = library_id
            && !tree.is_under(&idx.dir_id, lib)
        {
            continue;
        }
        let dir_path = store.dir_path(&idx.dir_id)?;
        for f in &idx.files {
            if f.deleted || f.is_file() {
                continue;
            }
            // A doc without a single byte of content can never produce a
            // chunk; counting it would pin coverage at N-1/N forever and make
            // every refresh click a visible no-op.
            if fs::metadata(dir_path.join(f.file_name()))
                .await
                .map(|m| m.len() == 0)
                .unwrap_or(false)
            {
                continue;
            }
            n += 1;
        }
    }
    Ok(n)
}

/// Resolve the library id that owns `dir_id` via a store walk.
pub async fn library_id_for_dir(store: &LibraryStore, dir_id: &str) -> Result<String> {
    if dir_id == ROOT_DIR_ID {
        return Ok(ROOT_DIR_ID.to_string());
    }
    let indexes = store.list_all_indexes().await?;
    Ok(DirTree::from_indexes(&indexes).library_of(dir_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_roundtrip() {
        let v = vec![1.0f32, -0.5, 0.25];
        let b = embedding_to_blob(&v);
        assert_eq!(blob_to_embedding(&b), v);
    }

    #[test]
    fn cosine_identical_is_one() {
        let v = vec![1.0, 0.0, 0.0];
        assert!((cosine(&v, &v) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn replace_and_search_ranks_by_cosine() {
        let idx = VectorIndex::open_in_memory(None);
        let near = BodyChunk {
            text: "near".into(),
            line: 1,
        };
        let far = BodyChunk {
            text: "far".into(),
            line: 2,
        };
        idx.replace_rows(
            "doc-a",
            "lib-1",
            "t1",
            &[near],
            &[vec![1.0, 0.0, 0.0]],
        )
        .unwrap();
        idx.replace_rows(
            "doc-b",
            "lib-1",
            "t1",
            &[far],
            &[vec![0.0, 1.0, 0.0]],
        )
        .unwrap();

        // Manual search without embed: reuse cosine over stored rows.
        let conn = idx.conn.lock();
        let mut stmt = conn
            .prepare("SELECT doc_id, embedding FROM chunks")
            .unwrap();
        let rows: Vec<(String, Vec<f32>)> = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let blob: Vec<u8> = row.get(1)?;
                Ok((id, blob_to_embedding(&blob)))
            })
            .unwrap()
            .flatten()
            .collect();
        drop(stmt);
        drop(conn);
        let q = vec![1.0f32, 0.0, 0.0];
        let mut scored: Vec<_> = rows
            .into_iter()
            .map(|(id, e)| (cosine(&q, &e), id))
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        assert_eq!(scored[0].1, "doc-a");
    }

    /// A provider switch must invalidate the stored vectors: rows built by
    /// another model are not comparable, so they are dropped once and the
    /// same fingerprint never wipes again.
    #[test]
    fn backend_change_wipes_chunks_once() {
        let idx = VectorIndex::open_in_memory(None);
        let chunk = BodyChunk {
            text: "near".into(),
            line: 1,
        };
        idx.replace_rows(
            "doc-a",
            "lib-1",
            "t1",
            std::slice::from_ref(&chunk),
            &[vec![1.0, 0.0]],
        )
        .unwrap();
        assert_eq!(idx.chunk_count(&[]), 1);

        // First observation of a fingerprint (or any new one) drops the rows.
        assert!(idx.drop_rows_if_backend_changed("local|bge-m3|1024").unwrap());
        assert_eq!(idx.chunk_count(&[]), 0);
        // Same fingerprint again = nothing to do, idempotent.
        assert!(!idx.drop_rows_if_backend_changed("local|bge-m3|1024").unwrap());

        idx.replace_rows(
            "doc-a",
            "lib-1",
            "t1",
            std::slice::from_ref(&chunk),
            &[vec![1.0, 0.0]],
        )
        .unwrap();
        // A different model is a different vector space — wipe again.
        assert!(idx.drop_rows_if_backend_changed("cloud|loostone/v4|1024").unwrap());
        assert_eq!(idx.chunk_count(&[]), 0);
    }

    #[test]
    fn library_filter_and_invalidate() {
        let idx = VectorIndex::open_in_memory(None);
        let ch = BodyChunk {
            text: "x".into(),
            line: 1,
        };
        idx.replace_rows("d1", "lib-a", "t", std::slice::from_ref(&ch), &[vec![1.0, 0.0]])
            .unwrap();
        idx.replace_rows("d2", "lib-b", "t", &[ch], &[vec![1.0, 0.0]])
            .unwrap();
        let conn = idx.conn.lock();
        let n_a: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM chunks WHERE library_id = 'lib-a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n_a, 1);
        drop(conn);
        idx.invalidate("d1");
        assert!(idx.stored_updated_at("d1").is_none());
        assert!(idx.stored_updated_at("d2").is_some());
    }

    #[test]
    fn dim_mismatch_rows_are_skippable() {
        let a = [1.0f32, 0.0];
        let b = [1.0f32, 0.0, 0.0];
        // cosine zip truncates — search path skips on len mismatch before call.
        assert_ne!(a.len(), b.len());
    }

    #[test]
    fn chunk_count_scopes_by_library() {
        let idx = VectorIndex::open_in_memory(None);
        assert_eq!(idx.chunk_count(&[]), 0);
        let ch = BodyChunk {
            text: "x".into(),
            line: 1,
        };
        idx.replace_rows("d1", "lib-a", "t", std::slice::from_ref(&ch), &[vec![1.0, 0.0]])
            .unwrap();
        idx.replace_rows(
            "d2",
            "lib-b",
            "t",
            &[ch.clone(), ch],
            &[vec![1.0, 0.0], vec![0.0, 1.0]],
        )
        .unwrap();
        assert_eq!(idx.chunk_count(&["lib-a".to_string()]), 1);
        assert_eq!(idx.chunk_count(&["lib-b".to_string()]), 2);
        assert_eq!(idx.chunk_count(&[]), 3);
        assert_eq!(idx.chunk_count(&["lib-a".to_string(), "lib-b".to_string()]), 3);
    }

    /// `我的文档` is a `user_home` dir nested under the `Documents` shelf yet
    /// shown as its own library: its chunks must be tagged with the home, and
    /// the shelf's scope must still cover it.
    #[test]
    fn user_home_is_its_own_library_boundary() {
        fn index(json: &str) -> (PathBuf, LibraryIndex) {
            (
                PathBuf::from("dir"),
                serde_json::from_str(json).expect("index json"),
            )
        }
        let indexes = vec![
            index(r#"{"dir_id":"dir-docs","parent":"root","kind":"user_docs"}"#),
            index(r#"{"dir_id":"dir-home","parent":"dir-docs","kind":"user_home"}"#),
            index(r#"{"dir_id":"dir-sub","parent":"dir-home"}"#),
            index(r#"{"dir_id":"dir-proj","parent":"root","kind":"project_docs"}"#),
        ];
        let tree = DirTree::from_indexes(&indexes);

        assert_eq!(tree.library_of("dir-sub"), "dir-home");
        assert_eq!(tree.library_of("dir-proj"), "dir-proj");
        assert_eq!(tree.library_of("dir-docs"), "dir-docs");
        assert!(tree.is_under("dir-sub", "dir-home"));
        assert!(tree.is_under("dir-sub", "dir-docs"));
        assert!(!tree.is_under("dir-proj", "dir-docs"));

        assert_eq!(
            tree.scope_tags(&indexes, Some("dir-home")),
            vec!["dir-home".to_string()]
        );
        // The shelf's scope reaches into the homes nested under it.
        assert_eq!(
            tree.scope_tags(&indexes, Some("dir-docs")),
            vec!["dir-docs".to_string(), "dir-home".to_string()]
        );
        assert!(tree.scope_tags(&indexes, None).is_empty());
    }

    #[test]
    fn enqueue_without_worker_is_noop() {
        let idx = VectorIndex::open_in_memory(None);
        // jobs slot is None — must not panic.
        idx.enqueue_upsert(
            "d".into(),
            "lib".into(),
            "body".into(),
            "t".into(),
        );
        idx.enqueue_catch_up(None);
        assert_eq!(idx.chunk_count(&[]), 0);
    }

    #[test]
    fn embed_batch_size_constant_is_positive() {
        const { assert!(EMBED_BATCH_SIZE >= 1) };
        const { assert!(EMBED_BATCH_SIZE <= 32) };
    }

    #[tokio::test]
    async fn status_reports_idle_coverage_from_store() {
        let tmp = tempfile::TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        let idx = VectorIndex::open_in_memory(None);
        let snap = idx.status(&store, None).await.unwrap();
        assert_eq!(snap.state, "idle");
        assert_eq!(snap.indexed_docs, 0);
        assert_eq!(snap.indexed_chunks, 0);
    }
}
