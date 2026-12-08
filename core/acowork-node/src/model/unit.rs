//! The node's authoritative per-instance Runtime unit table.
//!
//! # Layer
//!
//! This is **data model**, not business logic: it holds the units, their
//! phases and their transitions, and enforces the invariants on them. It
//! spawns nothing and knows no MQTT, no HTTP and no filesystem — the
//! business layer ([`crate::middleware::domain::agent_lifecycle`]) drives it: `begin_start` → spawn →
//! `commit_running`/`abort_start`, and [`crate::middleware::domain::agent_lifecycle::spawn`]
//! → [`UnitTable::fence_reap`]. It lives under `model/` for exactly that
//! reason: the previous placement in `process/` made the state container
//! (data side) depend on `process` (business), i.e. the dependency pointed
//! outward.
//!
//! # Why this module exists
//!
//! The invariant "at most one live Runtime process per `instance_id`" is
//! owned HERE and nowhere else. Before this table existed the invariant
//! had no owner: the Gateway judged liveness from an eventually-consistent
//! MQTT projection, and the node recorded a process *after* it was already
//! running, so two `start` commands could both observe "not running",
//! both spawn, and both record — the loser's exit then deleted the
//! winner's entry (the reaper keys on `instance_id`), which invited a
//! third spawn. Two processes sharing one instance identity share one MQTT
//! client id, so the broker kicks them alternately and the whole control
//! plane flaps.
//!
//! The fix is a state machine with a commit point, not a check:
//!
//! * [`UnitTable::begin_start`] writes `Starting` **before** the process
//!   exists, so "a start is in flight" is observable state and a second
//!   start is refused by construction rather than by timing.
//! * [`UnitTable::commit_running`] / [`UnitTable::abort_start`] fence on
//!   the generation the start was granted, so a late commit from a start
//!   that has since been superseded cannot resurrect a dead unit.
//! * [`UnitTable::fence_reap`] removes a unit only when the exiting pid and
//!   generation still match the slot — a duplicate process that is not the
//!   recorded one can never delete the live entry.
//! * [`UnitTable::exclusive`] is the single-flight gate around the whole
//!   check → spawn → commit sequence (spawn is async and slow; the state
//!   machine alone cannot hold a lock across it without serialising all
//!   instances).
//!
//! The table is the single writer. `NodeState` keeps no second process
//! map: it exposes [`AgentSlot`](crate::model::agent::AgentSlot) views derived
//! from the `Running` phase, which is what the reverse proxy, the health
//! check and the CLI snapshot read.
//!
//! # Liveness assumption behind `Starting`
//!
//! A `Starting` unit is released by whoever holds the [`StartGrant`]: it
//! either [`commit_running`](UnitTable::commit_running)s or
//! [`abort_start`](UnitTable::abort_start)s. That is enough because the
//! holder is not cancellable in the paths that exist today — control
//! commands are dispatched inline in the MQTT task with no `timeout`, and
//! node shutdown clears the table wholesale. It is NOT enough if a caller
//! starts wrapping `start_agent` in a timeout, a `select!`, or a `spawn`
//! it later aborts: a future dropped mid-spawn leaves the unit `Starting`
//! for the rest of the process's life, and every later start of that
//! instance is refused with `in_flight`. Whoever adds such a caller owes
//! this module a drop-guard (or a staleness takeover) first.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// Where an instance is in its process lifecycle.
///
/// `Stopped` is represented by the *absence* of a [`AgentUnit`] — a unit
/// exists only while something is happening to it or while it is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentPhase {
    /// `begin_start` succeeded; the process is being created. No pid yet.
    Starting,
    /// The process exists and has been committed with its pid and ports.
    Running,
    /// A stop is in flight; a start must wait for it to finish.
    Stopping,
}

/// The committed facts about one live Runtime process.
#[derive(Debug, Clone)]
pub struct StartedRuntime {
    pub pid: u32,
    pub http_port: u16,
    pub debug_port: Option<u16>,
    pub workspace: String,
    pub dev_mode: bool,
}

/// One instance's unit — the row the state machine transitions.
#[derive(Debug, Clone)]
pub struct AgentUnit {
    pub instance_id: String,
    pub agent_id: String,
    /// Monotonic fencing token, unique across the whole table. Bumped on
    /// every transition; a caller that acts on a stale token is ignored.
    pub generation: u64,
    pub phase: AgentPhase,
    pub pid: Option<u32>,
    pub http_port: Option<u16>,
    pub debug_port: Option<u16>,
    pub workspace: String,
    pub started_at: DateTime<Utc>,
    pub dev_mode: bool,
}

impl AgentUnit {
    /// The `Running`-only projection the rest of the node reads.
    ///
    /// `None` while starting or stopping: a half-born process must not be
    /// routable through the reverse proxy and must not count as healthy.
    pub fn as_slot(&self) -> Option<crate::model::agent::AgentSlot> {
        if self.phase != AgentPhase::Running {
            return None;
        }
        Some(crate::model::agent::AgentSlot {
            instance_id: self.instance_id.clone(),
            agent_id: self.agent_id.clone(),
            pid: self.pid?,
            started_at: self.started_at,
            workspace: self.workspace.clone(),
            dev_mode: self.dev_mode,
            debug_port: self.debug_port,
            http_port: self.http_port?,
        })
    }
}

/// Why a start was refused — the caller answers the command with this,
/// never with a silent second spawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRefusal {
    /// A process for this instance is already committed. Idempotent ok.
    Running,
    /// Another start is between `begin_start` and its commit.
    Starting,
    /// A stop is in flight; starting now would race the kill.
    Stopping,
}

/// Why a stop was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopRefusal {
    /// Nothing is running (or starting) for this instance.
    NotRunning,
    /// Another stop already owns the transition.
    Stopping,
}

/// Handle issued by [`UnitTable::begin_start`] — the only thing that can
/// commit the unit it reserved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartGrant {
    pub instance_id: String,
    pub generation: u64,
}

/// Handle issued by [`UnitTable::begin_stop`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopGrant {
    pub instance_id: String,
    pub generation: u64,
    /// The pid that was running when the stop was granted.
    pub pid: u32,
}

/// The single writer of the Runtime unit state machine.
#[derive(Debug)]
pub struct UnitTable {
    units: Mutex<HashMap<String, AgentUnit>>,
    /// Per-instance async gates. Held across check → spawn → commit, which
    /// is why they are async mutexes and why they are per instance: two
    /// different agents start in parallel, the same agent never does.
    gates: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    next_generation: AtomicU64,
}

impl Default for UnitTable {
    fn default() -> Self {
        Self::new()
    }
}

impl UnitTable {
    pub fn new() -> Self {
        Self {
            units: Mutex::new(HashMap::new()),
            gates: Mutex::new(HashMap::new()),
            next_generation: AtomicU64::new(1),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, AgentUnit>> {
        self.units.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bump(&self) -> u64 {
        self.next_generation.fetch_add(1, Ordering::SeqCst)
    }

    /// The single-flight gate for `instance_id`.
    ///
    /// Both `start` and `stop` take it, so the two transitions can never
    /// interleave on the same instance. The guard is owned (not borrowed)
    /// so the caller can hold it across an `.await` that spawns a process.
    pub async fn exclusive(&self, instance_id: &str) -> OwnedMutexGuard<()> {
        let gate = {
            let mut gates = self.gates.lock().unwrap_or_else(|e| e.into_inner());
            gates
                .entry(instance_id.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        gate.lock_owned().await
    }

    /// Reserve the instance for a start. Returns the generation to commit
    /// with, or the reason the start cannot proceed.
    ///
    /// This is the commit point the old code lacked: after it returns
    /// `Ok`, a concurrent start sees `Starting` — not "not running".
    pub fn begin_start(
        &self,
        instance_id: &str,
        agent_id: &str,
    ) -> std::result::Result<StartGrant, StartRefusal> {
        let mut units = self.lock();
        if let Some(current) = units.get(instance_id) {
            return Err(match current.phase {
                AgentPhase::Running => StartRefusal::Running,
                AgentPhase::Starting => StartRefusal::Starting,
                AgentPhase::Stopping => StartRefusal::Stopping,
            });
        }
        let generation = self.bump();
        units.insert(
            instance_id.to_string(),
            AgentUnit {
                instance_id: instance_id.to_string(),
                agent_id: agent_id.to_string(),
                generation,
                phase: AgentPhase::Starting,
                pid: None,
                http_port: None,
                debug_port: None,
                workspace: String::new(),
                started_at: Utc::now(),
                dev_mode: false,
            },
        );
        Ok(StartGrant {
            instance_id: instance_id.to_string(),
            generation,
        })
    }

    /// Commit the started process. `false` means the grant was superseded
    /// (a stop landed in between) — the caller must kill the process it
    /// just created, because the table no longer claims it.
    pub fn commit_running(&self, grant: &StartGrant, started: StartedRuntime) -> bool {
        let mut units = self.lock();
        match units.get_mut(&grant.instance_id) {
            Some(unit)
                if unit.generation == grant.generation && unit.phase == AgentPhase::Starting =>
            {
                unit.phase = AgentPhase::Running;
                unit.pid = Some(started.pid);
                unit.http_port = Some(started.http_port);
                unit.debug_port = started.debug_port;
                unit.workspace = started.workspace;
                unit.dev_mode = started.dev_mode;
                true
            }
            _ => false,
        }
    }

    /// Drop a `Starting` unit whose spawn failed. No-op if the generation
    /// was already superseded.
    pub fn abort_start(&self, grant: &StartGrant) {
        let mut units = self.lock();
        if let Some(unit) = units.get(&grant.instance_id)
            && unit.generation == grant.generation
            && unit.phase == AgentPhase::Starting
        {
            units.remove(&grant.instance_id);
        }
    }

    /// Reservation-first adoption of a process this node did not spawn
    /// (post-restart orphan adoption). Same commit point as a start, so an
    /// adoption cannot double-book an instance that is already running.
    pub fn adopt(
        &self,
        instance_id: &str,
        agent_id: &str,
        started: StartedRuntime,
    ) -> std::result::Result<u64, StartRefusal> {
        let mut units = self.lock();
        if units.contains_key(instance_id) {
            return Err(StartRefusal::Running);
        }
        let generation = self.bump();
        units.insert(
            instance_id.to_string(),
            AgentUnit {
                instance_id: instance_id.to_string(),
                agent_id: agent_id.to_string(),
                generation,
                phase: AgentPhase::Running,
                pid: Some(started.pid),
                http_port: Some(started.http_port),
                debug_port: started.debug_port,
                workspace: started.workspace,
                started_at: Utc::now(),
                dev_mode: started.dev_mode,
            },
        );
        Ok(generation)
    }

    /// Move a running unit to `Stopping`.
    pub fn begin_stop(&self, instance_id: &str) -> std::result::Result<StopGrant, StopRefusal> {
        let mut units = self.lock();
        let Some(unit) = units.get_mut(instance_id) else {
            return Err(StopRefusal::NotRunning);
        };
        match unit.phase {
            AgentPhase::Stopping => Err(StopRefusal::Stopping),
            AgentPhase::Starting => Err(StopRefusal::NotRunning),
            AgentPhase::Running => {
                let Some(pid) = unit.pid else {
                    return Err(StopRefusal::NotRunning);
                };
                let generation = self.bump();
                unit.generation = generation;
                unit.phase = AgentPhase::Stopping;
                Ok(StopGrant {
                    instance_id: instance_id.to_string(),
                    generation,
                    pid,
                })
            }
        }
    }

    /// Finish a stop: remove the unit and hand back the slot it described
    /// so the caller can release the ports it held.
    pub fn commit_stopped(&self, grant: &StopGrant) -> Option<crate::model::agent::AgentSlot> {
        let mut units = self.lock();
        let current = units.get(&grant.instance_id)?;
        if current.generation != grant.generation {
            return None;
        }
        let slot = crate::model::agent::AgentSlot {
            instance_id: current.instance_id.clone(),
            agent_id: current.agent_id.clone(),
            pid: current.pid.unwrap_or(grant.pid),
            started_at: current.started_at,
            workspace: current.workspace.clone(),
            dev_mode: current.dev_mode,
            debug_port: current.debug_port,
            http_port: current.http_port?,
        };
        units.remove(&grant.instance_id);
        Some(slot)
    }

    /// Remove the unit whose process just exited — **only** if the exiting
    /// pid is still the recorded one and (when given) the generation
    /// matches.
    ///
    /// This is the fence that makes a duplicate process harmless: its death
    /// cannot delete the live slot, because it never inherited the slot in
    /// the first place, and even a same-pid race is caught by generation.
    pub fn fence_reap(
        &self,
        instance_id: &str,
        generation: Option<u64>,
        pid: u32,
    ) -> Option<crate::model::agent::AgentSlot> {
        let mut units = self.lock();
        let current = units.get(instance_id)?;
        if current.pid != Some(pid) {
            return None;
        }
        if let Some(generation) = generation
            && current.generation != generation
        {
            return None;
        }
        let slot = current.as_slot().or_else(|| {
            Some(crate::model::agent::AgentSlot {
                instance_id: current.instance_id.clone(),
                agent_id: current.agent_id.clone(),
                pid,
                started_at: current.started_at,
                workspace: current.workspace.clone(),
                dev_mode: current.dev_mode,
                debug_port: current.debug_port,
                http_port: current.http_port?,
            })
        });
        units.remove(instance_id);
        slot
    }

    /// The running slot for `instance_id`, if it is committed and alive.
    pub fn running(&self, instance_id: &str) -> Option<crate::model::agent::AgentSlot> {
        self.lock().get(instance_id).and_then(AgentUnit::as_slot)
    }

    /// Every committed, running slot.
    pub fn running_all(&self) -> Vec<crate::model::agent::AgentSlot> {
        self.lock().values().filter_map(AgentUnit::as_slot).collect()
    }

    pub fn is_running(&self, instance_id: &str) -> bool {
        self.lock().contains_key(instance_id)
    }

    /// Number of instances with a unit (starting, running or stopping).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Phase of an instance, for diagnostics and tests.
    pub fn phase(&self, instance_id: &str) -> Option<AgentPhase> {
        self.lock().get(instance_id).map(|u| u.phase)
    }

    /// Drop every unit (shutdown). Ports are the caller's to release.
    pub fn clear(&self) -> Vec<crate::model::agent::AgentSlot> {
        let mut units = self.lock();
        let slots = units.values().filter_map(AgentUnit::as_slot).collect();
        units.clear();
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(pid: u32, port: u16) -> StartedRuntime {
        StartedRuntime {
            pid,
            http_port: port,
            debug_port: None,
            workspace: "/tmp/ws".to_string(),
            dev_mode: false,
        }
    }

    /// The regression this module was written for: two starts racing the
    /// same instance must yield exactly one committed process.
    #[tokio::test]
    async fn concurrent_starts_commit_exactly_once() {
        let table = Arc::new(UnitTable::new());
        let mut handles = Vec::new();
        for pid in 1..=8u32 {
            let table = table.clone();
            handles.push(tokio::spawn(async move {
                let _gate = table.exclusive("inst-1").await;
                let grant = match table.begin_start("inst-1", "pkg.a") {
                    Ok(grant) => grant,
                    Err(_) => return None,
                };
                table.commit_running(&grant, started(pid, 19_900 + pid as u16));
                Some(pid)
            }));
        }
        let mut winners = Vec::new();
        for handle in handles {
            if let Some(pid) = handle.await.unwrap() {
                winners.push(pid);
            }
        }
        assert_eq!(winners.len(), 1, "exactly one start may win: {winners:?}");
        let slots = table.running_all();
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].pid, winners[0]);
    }

    /// Without the gate the state machine still refuses the second start —
    /// `Starting` is visible before any process exists.
    #[tokio::test]
    async fn second_start_is_refused_while_starting() {
        let table = UnitTable::new();
        let first = table.begin_start("inst-1", "pkg.a").unwrap();
        assert_eq!(
            table.begin_start("inst-1", "pkg.a"),
            Err(StartRefusal::Starting)
        );
        table.commit_running(&first, started(4242, 19_901));
        assert_eq!(
            table.begin_start("inst-1", "pkg.a"),
            Err(StartRefusal::Running)
        );
        assert!(table.is_running("inst-1"));
    }

    /// A start granted before a stop landed cannot resurrect the unit.
    #[tokio::test]
    async fn stale_grant_cannot_commit() {
        let table = UnitTable::new();
        let grant = table.begin_start("inst-1", "pkg.a").unwrap();
        assert!(table.commit_running(&grant, started(100, 19_900)));
        let stop = table.begin_stop("inst-1").unwrap();
        table.commit_stopped(&stop);
        // The late commit carries the generation of a unit that no longer
        // exists — it must be rejected, so the caller kills its process.
        assert!(!table.commit_running(&grant, started(101, 19_902)));
        assert!(!table.is_running("inst-1"));
    }

    /// A duplicate process exiting must not delete the live slot.
    #[tokio::test]
    async fn reaper_fences_on_pid() {
        let table = UnitTable::new();
        let grant = table.begin_start("inst-1", "pkg.a").unwrap();
        table.commit_running(&grant, started(100, 19_900));
        // pid 999 is the duplicate nobody tracked — its exit is noise.
        assert!(table.fence_reap("inst-1", None, 999).is_none());
        assert!(table.is_running("inst-1"));
        // The recorded pid's exit does remove the slot.
        let slot = table.fence_reap("inst-1", Some(grant.generation), 100).unwrap();
        assert_eq!(slot.pid, 100);
        assert!(!table.is_running("inst-1"));
    }

    /// A stale generation cannot reap a slot that was re-created under a
    /// new generation with the same pid (pid reuse after a fast restart).
    #[tokio::test]
    async fn reaper_fences_on_generation() {
        let table = UnitTable::new();
        let first = table.begin_start("inst-1", "pkg.a").unwrap();
        table.commit_running(&first, started(100, 19_900));
        let stop = table.begin_stop("inst-1").unwrap();
        table.commit_stopped(&stop);
        let second = table.begin_start("inst-1", "pkg.a").unwrap();
        table.commit_running(&second, started(100, 19_900));
        assert!(table.fence_reap("inst-1", Some(first.generation), 100).is_none());
        assert!(table.is_running("inst-1"));
        assert!(table.fence_reap("inst-1", Some(second.generation), 100).is_some());
    }

    /// Stop semantics: idempotent refusal on an absent unit, and a start
    /// cannot slip in while a stop is in flight.
    #[tokio::test]
    async fn stop_blocks_start_until_it_commits() {
        let table = UnitTable::new();
        assert_eq!(table.begin_stop("inst-1"), Err(StopRefusal::NotRunning));
        let grant = table.begin_start("inst-1", "pkg.a").unwrap();
        table.commit_running(&grant, started(100, 19_900));
        let stop = table.begin_stop("inst-1").unwrap();
        assert_eq!(
            table.begin_start("inst-1", "pkg.a"),
            Err(StartRefusal::Stopping)
        );
        let slot = table.commit_stopped(&stop).unwrap();
        assert_eq!(slot.http_port, 19_900);
        assert!(table.begin_start("inst-1", "pkg.a").is_ok());
    }

    /// A failed spawn must not leave the instance blocked forever.
    #[tokio::test]
    async fn abort_start_frees_the_instance() {
        let table = UnitTable::new();
        let grant = table.begin_start("inst-1", "pkg.a").unwrap();
        table.abort_start(&grant);
        assert!(!table.is_running("inst-1"));
        assert!(table.begin_start("inst-1", "pkg.a").is_ok());
    }

    /// Adoption is reservation-first too: an already-tracked instance is
    /// never double-booked by the orphan scan.
    #[tokio::test]
    async fn adopt_refuses_a_tracked_instance() {
        let table = UnitTable::new();
        table.adopt("inst-1", "pkg.a", started(100, 19_900)).unwrap();
        assert_eq!(
            table.adopt("inst-1", "pkg.a", started(101, 19_901)),
            Err(StartRefusal::Running)
        );
        assert_eq!(table.running_all().len(), 1);
    }
}