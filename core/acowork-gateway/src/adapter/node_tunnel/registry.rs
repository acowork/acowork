//! Per-node reverse-tunnel table (ADR-134 §4 / §5.1).
//!
//! A node's tunnel is a **session**: one yamux connection plus the tasks that
//! keep it alive. Sessions are numbered by a monotonic [`epoch`]; every
//! session-scoped mutation (`touch`, teardown) carries its epoch, so a dying
//! session can never tear down, or keep alive, the session that replaced it.
//!
//! "Online" for `link_mode = tunnel` means the session is the current one and
//! its control stream saw a Pong inside
//! [`acowork_core::relay::PIPE_IDLE_TIMEOUT`]. At most one live tunnel per
//! `node_id` — a newer handshake supersedes the old one immediately.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use acowork_core::relay::PIPE_IDLE_TIMEOUT;
use acowork_core::relay::driver::YamuxDriverHandle;
use parking_lot::Mutex;
use tokio::task::JoinHandle;

use super::http_pool::HttpPool;
use super::stats::{CountersSnapshot, TunnelCounters, TunnelStats};

/// How the Gateway should reach a node's data plane for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkMode {
    Local,
    Tunnel,
    Direct,
    Unavailable,
}

impl LinkMode {
    /// Wire/UI string for `/api/nodes`.
    pub fn as_str(self) -> &'static str {
        match self {
            LinkMode::Local => "local",
            LinkMode::Tunnel => "tunnel",
            LinkMode::Direct => "direct",
            LinkMode::Unavailable => "unavailable",
        }
    }
}

/// One live tunnel session for a node.
pub struct TunnelSession {
    node_id: String,
    epoch: u64,
    handle: YamuxDriverHandle,
    /// Last time a Pong (or the successful handshake) was observed.
    last_pong: Mutex<Instant>,
    /// Keep-alive HTTP/1.1 connections carried by this session's streams.
    /// Shared (`Arc`) because a pooled connection hands the pool to the
    /// streaming response body that recycles it.
    http: Arc<HttpPool>,
    /// Where this session reports its numbers: its own counters **and** the
    /// Gateway totals, paired once at insert so a bump can never land in only
    /// one of them.
    stats: TunnelStats,
}

impl TunnelSession {
    /// The node this session belongs to.
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// Monotonic id of this session; see the module docs.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Keep-alive HTTP client bound to this session's streams.
    pub fn http(&self) -> &Arc<HttpPool> {
        &self.http
    }

    /// Counter handle for this session (bumps the Gateway totals too).
    pub fn stats(&self) -> TunnelStats {
        self.stats.clone()
    }

    /// Open a tagged outbound stream (`Gateway → Node` direction).
    pub async fn open_stream(&self, tag: u8) -> anyhow::Result<yamux::Stream> {
        self.handle.open_stream(Some(tag)).await
    }

    /// Record a fresh Pong for liveness.
    fn touch(&self) {
        *self.last_pong.lock() = Instant::now();
    }

    /// Whether this session's control stream is still inside the idle window.
    fn is_alive(&self) -> bool {
        self.last_pong.lock().elapsed() < PIPE_IDLE_TIMEOUT
    }
}

struct TunnelEntry {
    session: Arc<TunnelSession>,
    /// Driver + control + inbound-dispatch tasks; aborted on supersede.
    tasks: Vec<JoinHandle<()>>,
}

/// Shared registry of accepted node tunnels.
#[derive(Default)]
pub struct NodeTunnelRegistry {
    inner: Arc<Mutex<HashMap<String, TunnelEntry>>>,
    /// Session ids. Never reused, never reset — an epoch comparison is the
    /// only identity check a session needs.
    epochs: Arc<AtomicU64>,
    /// Gateway-wide tunnel counters (ADR-134 §7 P3).
    counters: Arc<TunnelCounters>,
}

pub type SharedNodeTunnelRegistry = Arc<NodeTunnelRegistry>;

impl NodeTunnelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocate the epoch for a session that is about to be inserted.
    ///
    /// Separated from [`Self::insert`] because the session's own tasks need
    /// their epoch to report liveness and teardown.
    pub fn next_epoch(&self) -> u64 {
        self.epochs.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Insert (or supersede) the session for `node_id`.
    ///
    /// Any previous session's tasks are aborted immediately (newest wins).
    /// Returns the session handle the caller keeps for its local use.
    pub fn insert(
        &self,
        node_id: String,
        epoch: u64,
        handle: YamuxDriverHandle,
        tasks: Vec<JoinHandle<()>>,
    ) -> Arc<TunnelSession> {
        let session = Arc::new(TunnelSession {
            node_id: node_id.clone(),
            epoch,
            handle,
            last_pong: Mutex::new(Instant::now()),
            http: Arc::new(HttpPool::new()),
            stats: TunnelStats::new(
                Arc::new(TunnelCounters::default()),
                self.counters.clone(),
            ),
        });
        let mut map = self.inner.lock();
        if let Some(old) = map.remove(&node_id) {
            for t in old.tasks {
                t.abort();
            }
            tracing::info!(
                %node_id,
                old_epoch = old.session.epoch(),
                new_epoch = epoch,
                "node-tunnel superseded; old session closed"
            );
        }
        map.insert(
            node_id,
            TunnelEntry {
                session: session.clone(),
                tasks,
            },
        );
        session
    }

    /// Hand a task to a session that is already published, so supersede and
    /// teardown own it. A task that arrives after its session was replaced is
    /// aborted on the spot — attaching late must never resurrect it.
    pub fn attach(&self, node_id: &str, epoch: u64, task: JoinHandle<()>) {
        let mut map = self.inner.lock();
        match map.get_mut(node_id) {
            Some(entry) if entry.session.epoch() == epoch => entry.tasks.push(task),
            _ => task.abort(),
        }
    }

    /// Record a fresh Pong for this node — **only** if `epoch` is still the
    /// current session. A stale control loop must not extend a newer
    /// session's liveness.
    pub fn touch(&self, node_id: &str, epoch: u64) {
        let map = self.inner.lock();
        if let Some(entry) = map.get(node_id)
            && entry.session.epoch() == epoch
        {
            entry.session.touch();
        }
    }

    /// Drop the session **if** it is still `epoch`'s. Unconditional removal
    /// is [`Self::remove`]; this is the only teardown a session may perform
    /// on itself.
    pub fn remove_if_current(&self, node_id: &str, epoch: u64) -> bool {
        let mut map = self.inner.lock();
        match map.get(node_id) {
            Some(entry) if entry.session.epoch() == epoch => {}
            _ => return false,
        }
        if let Some(old) = map.remove(node_id) {
            for t in old.tasks {
                t.abort();
            }
        }
        true
    }

    /// Drop the tunnel for `node_id` regardless of epoch (shutdown / tests).
    pub fn remove(&self, node_id: &str) {
        let mut map = self.inner.lock();
        if let Some(old) = map.remove(node_id) {
            for t in old.tasks {
                t.abort();
            }
        }
    }

    /// The current online session for `node_id`, if any.
    pub fn session(&self, node_id: &str) -> Option<Arc<TunnelSession>> {
        let map = self.inner.lock();
        map.get(node_id)
            .map(|e| e.session.clone())
            .filter(|s| s.is_alive())
    }

    /// Whether this node has a live tunnel within the idle window.
    pub fn is_online(&self, node_id: &str) -> bool {
        self.session(node_id).is_some()
    }

    /// Number of sessions held (online or about to be reaped) — the
    /// admission gate for [`super::accept::MAX_TUNNELS`].
    pub fn len(&self) -> usize {
        self.inner.lock().len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Open a tagged outbound stream to the node, if online.
    pub async fn open_stream(&self, node_id: &str, tag: u8) -> anyhow::Result<yamux::Stream> {
        let Some(session) = self.session(node_id) else {
            anyhow::bail!("node-tunnel: no live session for {node_id}");
        };
        session.open_stream(tag).await
    }

    /// Snapshot of currently online node ids (for `/api/nodes` / tests).
    pub fn online_nodes(&self) -> Vec<String> {
        let map = self.inner.lock();
        map.iter()
            .filter(|(_, e)| e.session.is_alive())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Idle window used for "online" (exposed for tests / docs).
    pub fn idle_timeout() -> Duration {
        PIPE_IDLE_TIMEOUT
    }

    /// Gateway-wide tunnel totals (the observability surface: a debug route
    /// or a log line reads this, nothing resets it).
    pub fn totals(&self) -> CountersSnapshot {
        self.counters.snapshot()
    }

    /// The Gateway totals, for events that happen before there is a session
    /// (a refused handshake has no [`TunnelStats`] to bump).
    pub fn counters(&self) -> Arc<TunnelCounters> {
        self.counters.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_registry_is_offline() {
        let reg = NodeTunnelRegistry::new();
        assert!(!reg.is_online("n1"));
        assert!(reg.online_nodes().is_empty());
        assert!(reg.is_empty());
    }

    #[test]
    fn epochs_are_unique_and_monotonic() {
        let reg = NodeTunnelRegistry::new();
        let a = reg.next_epoch();
        let b = reg.next_epoch();
        assert!(b > a);
    }
}
