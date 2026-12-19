//! Cron scheduler for time-based Intent triggers
//!
//! S4.5: Allows Agents to register cron schedules. When a schedule fires,
//! the Gateway pushes an IntentReceived to the registered Agent.
//!
//! Supports simplified 5-field cron expressions: `min hour day month weekday`
//!
//! Example schedules:
//! - `0 * * * *`     — every hour at minute 0
//! - `*/15 * * * *`  — every 15 minutes
//! - `0 9 * * 1-5`   — weekdays at 9:00 AM
//! - `0 0 1 * *`     — first day of every month at midnight

pub mod store;

use chrono::{Datelike, Timelike};
use std::collections::HashMap;
use std::sync::Arc;

use crate::mqtt::GatewayMqttClient;
pub use store::{CronStore, CronStoreError, StoredCronEntry};

/// A registered cron entry (S5.8 enhanced)
#[derive(Debug, Clone)]
pub struct CronEntry {
    /// Unique ID for this cron entry
    pub id: String,
    /// Agent that owns this cron entry
    pub agent_id: String,
    /// Cron schedule expression (5-field)
    pub schedule: String,
    /// Action to fire when the schedule triggers
    pub action: String,
    /// Params to include in the IntentReceived
    pub params: serde_json::Value,
    /// Timezone for schedule interpretation (None = UTC)
    pub timezone: Option<String>,
    /// Max retry count on failure (0 = no retry)
    pub retry_count: u32,
    /// Retry backoff interval in seconds (default 60)
    pub retry_interval_secs: u64,
    /// Max total executions (None = unlimited)
    pub max_runs: Option<u32>,
    /// Current execution count
    pub run_count: u32,
    /// Expiry timestamp in Unix millis (None = never expires)
    pub expires_at: Option<i64>,
    /// Whether the entry fires at all. A paused entry keeps its history and
    /// its schedule, so the UI can flip it back on without retyping the cron.
    pub enabled: bool,
    /// Last time the entry fired (None = never fired since it was created).
    pub last_run_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Parsed schedule fields
    parsed: CronFields,
}

/// Parsed cron fields (min, hour, day, month, weekday)
#[derive(Debug, Clone)]
struct CronFields {
    minutes: Vec<u8>,
    hours: Vec<u8>,
    days: Vec<u8>,
    months: Vec<u8>,
    weekdays: Vec<u8>,
}

/// The editable half of an entry (HTTP `PATCH` body).
///
/// `None` means "leave it alone" — an empty patch is a no-op, not a reset.
/// Accounting fields (`run_count`, `last_run_at`) are absent on purpose: they
/// belong to the scheduler, and a client that could write them could forge a
/// run history.
#[derive(Debug, Default, Clone)]
pub struct CronEntryPatch {
    pub schedule: Option<String>,
    pub action: Option<String>,
    pub params: Option<serde_json::Value>,
    pub enabled: Option<bool>,
}

/// The wall-clock fields a cron expression is matched against.
///
/// Interpretation rules (the `timezone` field was stored but never read
/// before this):
/// - `None` / `"utc"` → UTC, which is what legacy entries and manifest
///   triggers were always matched in;
/// - `"local"` → the Gateway host's own zone. This is what the Desktop sends:
///   the Gateway runs on the user's machine, and a user typing `0 9 * * *`
///   means *their* 9 a.m., not 09:00 UTC (which was 17:00 for them and read
///   as "the schedule is wrong");
/// - `"+08:00"` / `"-05:30"` → that fixed offset;
/// - anything else → UTC (an unresolvable IANA name must not silently shift
///   the schedule).
fn wall_clock(
    timezone: Option<&str>,
    time: &chrono::DateTime<chrono::Utc>,
) -> (u8, u8, u8, u8, u8) {
    let t: chrono::DateTime<chrono::FixedOffset> = match timezone {
        Some("local") => time.with_timezone(&chrono::Local).fixed_offset(),
        Some(zone) if zone != "utc" && zone != "UTC" => match zone.parse::<chrono::FixedOffset>() {
            Ok(offset) => time.with_timezone(&offset),
            Err(_) => time.fixed_offset(),
        },
        _ => time.fixed_offset(),
    };
    (
        t.minute() as u8,
        t.hour() as u8,
        t.day() as u8,
        t.month() as u8,
        t.weekday().num_days_from_sunday() as u8, // 0=Sun, 6=Sat
    )
}

impl CronEntry {
    /// The persisted shape of this entry.
    ///
    /// One conversion for all three writers (HTTP create, manifest triggers,
    /// the scheduler's post-fire accounting). They each hand-built the struct
    /// before, which is why `enabled`/`last_run_at` could have been added to
    /// two of them and forgotten in the third.
    pub fn to_stored(&self) -> StoredCronEntry {
        StoredCronEntry {
            id: self.id.clone(),
            agent_id: self.agent_id.clone(),
            schedule: self.schedule.clone(),
            action: self.action.clone(),
            params: serde_json::to_string(&self.params).unwrap_or_else(|_| "{}".to_string()),
            timezone: self.timezone.clone(),
            retry_count: self.retry_count,
            retry_interval_secs: self.retry_interval_secs,
            max_runs: self.max_runs,
            run_count: self.run_count,
            expires_at: self.expires_at,
            enabled: self.enabled,
            last_run_at: self.last_run_at.map(|t| t.timestamp_millis()),
        }
    }

    /// Does this entry's expression match the given instant, in its own zone?
    fn matches(&self, time: &chrono::DateTime<chrono::Utc>) -> bool {
        let (minute, hour, day, month, weekday) = wall_clock(self.timezone.as_deref(), time);
        let p = &self.parsed;
        p.minutes.contains(&minute)
            && p.hours.contains(&hour)
            && p.days.contains(&day)
            && p.months.contains(&month)
            && p.weekdays.contains(&weekday)
    }

    /// The next instant this entry will fire strictly after `from`.
    ///
    /// A minute-by-minute scan in the entry's own zone. Coarse on purpose:
    /// a cron expression has minute resolution and nothing here needs to be
    /// cleverer, while every "smart" jump (next matching hour, next matching
    /// day) is a second implementation of the matcher that can disagree with
    /// [`Self::matches`]. The scan is capped at 400 days — long enough for
    /// `29 2 * *`-style leap-day schedules, and a `None` answer (shown as "—")
    /// is honest instead of a wrong timestamp.
    ///
    /// Returns `None` when the entry would never fire again: disabled,
    /// exhausted by `max_runs`, or past `expires_at`.
    pub fn next_run_after(
        &self,
        from: chrono::DateTime<chrono::Utc>,
    ) -> Option<chrono::DateTime<chrono::Utc>> {
        if !self.enabled {
            return None;
        }
        if self
            .max_runs
            .is_some_and(|max| self.run_count >= max)
        {
            return None;
        }
        let mut candidate = (from + chrono::Duration::minutes(1))
            .with_second(0)
            .and_then(|t| t.with_nanosecond(0))?;
        for _ in 0..(400 * 24 * 60) {
            if let Some(expires_ms) = self.expires_at
                && candidate.timestamp_millis() >= expires_ms
            {
                return None;
            }
            if self.matches(&candidate) {
                return Some(candidate);
            }
            candidate += chrono::Duration::minutes(1);
        }
        None
    }
}

/// Cron scheduler — manages cron entries and fires triggers
#[derive(Debug, Clone, Default)]
pub struct CronScheduler {
    /// Cron entries by ID
    entries: HashMap<String, CronEntry>,
    /// Next ID counter
    next_id: u64,
}

impl CronScheduler {
    /// Create a new empty scheduler
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            next_id: 1,
        }
    }

    /// Register a new cron entry with default settings.
    ///
    /// Convenience wrapper around `register_full` that uses defaults for
    /// timezone (UTC), retry (disabled), and no expiry/max_runs.
    pub fn register(
        &mut self,
        agent_id: &str,
        schedule: &str,
        action: &str,
        params: serde_json::Value,
    ) -> Result<String, String> {
        self.register_full(agent_id, schedule, action, params, None, 0, 60, None, None)
    }

    /// Register a new cron entry with full options (S5.8 enhanced).
    ///
    /// Returns the cron entry ID on success, or an error message if the
    /// schedule expression is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn register_full(
        &mut self,
        agent_id: &str,
        schedule: &str,
        action: &str,
        params: serde_json::Value,
        timezone: Option<String>,
        retry_count: u32,
        retry_interval_secs: u64,
        max_runs: Option<u32>,
        expires_at: Option<i64>,
    ) -> Result<String, String> {
        let parsed = parse_cron(schedule)?;
        let id = format!("cron-{}", self.next_id);
        self.next_id += 1;

        let entry = CronEntry {
            id: id.clone(),
            agent_id: agent_id.to_string(),
            schedule: schedule.to_string(),
            action: action.to_string(),
            params,
            timezone,
            retry_count,
            retry_interval_secs,
            max_runs,
            run_count: 0,
            expires_at,
            enabled: true,
            last_run_at: None,
            parsed,
        };

        tracing::info!(
            "Cron registered: id={} agent={} schedule={} action={}",
            id,
            agent_id,
            schedule,
            action
        );
        self.entries.insert(id.clone(), entry);
        Ok(id)
    }

    /// Unregister a cron entry by ID
    pub fn unregister(&mut self, cron_id: &str) -> bool {
        if let Some(entry) = self.entries.remove(cron_id) {
            tracing::info!("Cron unregistered: id={} agent={}", cron_id, entry.agent_id);
            true
        } else {
            false
        }
    }

    /// Unregister all cron entries for an agent (called on agent stop)
    pub fn unregister_agent(&mut self, agent_id: &str) -> usize {
        let ids_to_remove: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.agent_id == agent_id)
            .map(|(id, _)| id.clone())
            .collect();

        let count = ids_to_remove.len();
        for id in ids_to_remove {
            self.entries.remove(&id);
        }
        if count > 0 {
            tracing::info!(
                "Cron: unregistered {} entries for agent {}",
                count,
                agent_id
            );
        }
        count
    }

    /// Check which cron entries should fire at the given time.
    ///
    /// Returns the entries that fired, **after** their own accounting was
    /// applied: `run_count` is incremented and `last_run_at` is stamped here,
    /// so the caller can persist what it is about to execute. Disabled,
    /// expired and exhausted (`max_runs`) entries are skipped — those three
    /// fields were declared by S5.8 and stored, but nothing ever read them
    /// until this loop did, so a `max_runs: 1` entry used to fire forever.
    ///
    /// `&mut self` is deliberate: the accounting is the scheduler's, not the
    /// caller's, so a caller cannot fire without counting.
    pub fn check(&mut self, time: &chrono::DateTime<chrono::Utc>) -> Vec<CronEntry> {
        let now_ms = time.timestamp_millis();
        let mut fired: Vec<CronEntry> = self
            .entries
            .values_mut()
            .filter(|e| e.enabled)
            .filter(|e| e.expires_at.is_none_or(|exp| now_ms < exp))
            .filter(|e| e.max_runs.is_none_or(|max| e.run_count < max))
            .filter(|e| e.matches(time))
            .map(|e| {
                e.run_count = e.run_count.saturating_add(1);
                e.last_run_at = Some(*time);
                e.clone()
            })
            .collect();
        // HashMap iteration order is random; the caller logs and persists in
        // this order, so pin it and keep the log diffs readable.
        fired.sort_by(|a, b| a.id.cmp(&b.id));
        fired
    }

    /// One entry by id, regardless of owner.
    pub fn get(&self, cron_id: &str) -> Option<&CronEntry> {
        self.entries.get(cron_id)
    }

    /// Enable / disable one entry, returning the updated copy for persistence.
    pub fn set_enabled(&mut self, cron_id: &str, enabled: bool) -> Option<CronEntry> {
        let entry = self.entries.get_mut(cron_id)?;
        entry.enabled = enabled;
        Some(entry.clone())
    }

    /// Apply an edit to one entry, returning the updated copy for persistence.
    ///
    /// The schedule is re-parsed before anything is written: a bad expression
    /// leaves the entry exactly as it was (an edit that half-applied would
    /// keep firing on the old schedule while the UI showed the new one).
    pub fn update_entry(
        &mut self,
        cron_id: &str,
        patch: CronEntryPatch,
    ) -> Result<Option<CronEntry>, String> {
        let Some(entry) = self.entries.get_mut(cron_id) else {
            return Ok(None);
        };
        let parsed = match patch.schedule.as_deref() {
            Some(schedule) => Some((schedule.to_string(), parse_cron(schedule)?)),
            None => None,
        };
        if let Some((schedule, parsed)) = parsed {
            entry.schedule = schedule;
            entry.parsed = parsed;
        }
        if let Some(action) = patch.action {
            entry.action = action;
        }
        if let Some(params) = patch.params {
            entry.params = params;
        }
        if let Some(enabled) = patch.enabled {
            entry.enabled = enabled;
        }
        Ok(Some(entry.clone()))
    }

    /// Get the number of registered entries
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Check if the scheduler is empty
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Get all entries for a specific agent (stable order: by id, which is
    /// creation order — HashMap order would reshuffle the list on every read)
    pub fn entries_for_agent(&self, agent_id: &str) -> Vec<&CronEntry> {
        let mut out: Vec<&CronEntry> = self
            .entries
            .values()
            .filter(|e| e.agent_id == agent_id)
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Load entries from a CronStore (used on Gateway restart)
    pub fn load_from_store(&mut self, store: &CronStore) -> Result<(), String> {
        let stored = store
            .list_all()
            .map_err(|e| format!("Failed to load cron entries: {}", e))?;
        for entry in stored {
            if let Ok(parsed) = parse_cron(&entry.schedule) {
                let cron_entry = CronEntry {
                    id: entry.id.clone(),
                    agent_id: entry.agent_id.clone(),
                    schedule: entry.schedule.clone(),
                    action: entry.action.clone(),
                    params: serde_json::from_str(&entry.params).unwrap_or(serde_json::json!({})),
                    timezone: entry.timezone.clone(),
                    retry_count: entry.retry_count,
                    retry_interval_secs: entry.retry_interval_secs,
                    max_runs: entry.max_runs,
                    run_count: entry.run_count,
                    expires_at: entry.expires_at,
                    enabled: entry.enabled,
                    last_run_at: entry.last_run_at.and_then(|ms| {
                        chrono::DateTime::from_timestamp_millis(ms)
                    }),
                    parsed,
                };
                self.entries.insert(entry.id.clone(), cron_entry);

                // Update next_id counter to avoid ID collisions
                if let Some(num) = entry.id.strip_prefix("cron-")
                    && let Ok(n) = num.parse::<u64>()
                    && n >= self.next_id
                {
                    self.next_id = n + 1;
                }
            } else {
                tracing::warn!(
                    "Skipping cron entry with invalid schedule: id={} schedule={}",
                    entry.id,
                    entry.schedule
                );
            }
        }
        if !self.entries.is_empty() {
            tracing::info!("Loaded {} cron entries from store", self.entries.len());
        }
        Ok(())
    }
}

// ── Cron expression parser ──────────────────────────────────────────────────

/// Parse a 5-field cron expression into CronFields
fn parse_cron(expr: &str) -> Result<CronFields, String> {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(format!(
            "Cron expression must have 5 fields (min hour day month weekday), got {}: '{}'",
            fields.len(),
            expr
        ));
    }

    Ok(CronFields {
        minutes: parse_field(fields[0], 0, 59, "minute")?,
        hours: parse_field(fields[1], 0, 23, "hour")?,
        days: parse_field(fields[2], 1, 31, "day")?,
        months: parse_field(fields[3], 1, 12, "month")?,
        weekdays: parse_field(fields[4], 0, 6, "weekday")?,
    })
}

/// Parse a single cron field (supports *, ranges, steps, and lists)
fn parse_field(field: &str, min: u8, max: u8, name: &str) -> Result<Vec<u8>, String> {
    let mut values = Vec::new();

    for part in field.split(',') {
        if part.contains('/') {
            // Step syntax: start/step or */step
            let parts: Vec<&str> = part.split('/').collect();
            if parts.len() != 2 {
                return Err(format!("Invalid step syntax in {} field: '{}'", name, part));
            }
            let step: u8 = parts[1]
                .parse()
                .map_err(|_| format!("Invalid step value in {} field: '{}'", name, parts[1]))?;
            if step == 0 {
                return Err(format!("Step value must be > 0 in {} field", name));
            }

            let start = if parts[0] == "*" {
                min
            } else {
                parts[0]
                    .parse()
                    .map_err(|_| format!("Invalid start value in {} field: '{}'", name, parts[0]))?
            };

            for v in (start..=max).step_by(step as usize) {
                if v >= min && v <= max && !values.contains(&v) {
                    values.push(v);
                }
            }
        } else if part.contains('-') {
            // Range syntax: start-end
            let parts: Vec<&str> = part.split('-').collect();
            if parts.len() != 2 {
                return Err(format!(
                    "Invalid range syntax in {} field: '{}'",
                    name, part
                ));
            }
            let start: u8 = parts[0]
                .parse()
                .map_err(|_| format!("Invalid range start in {} field: '{}'", name, parts[0]))?;
            let end: u8 = parts[1]
                .parse()
                .map_err(|_| format!("Invalid range end in {} field: '{}'", name, parts[1]))?;
            for v in start..=end {
                if v >= min && v <= max && !values.contains(&v) {
                    values.push(v);
                }
            }
        } else if part == "*" {
            // Wildcard: all values
            for v in min..=max {
                values.push(v);
            }
        } else {
            // Single value
            let v: u8 = part
                .parse()
                .map_err(|_| format!("Invalid value in {} field: '{}'", name, part))?;
            if v < min || v > max {
                return Err(format!(
                    "Value {} out of range [{},{}] in {} field",
                    v, min, max, name
                ));
            }
            values.push(v);
        }
    }

    values.sort();
    Ok(values)
}

/// Register the cron triggers declared in an agent's manifest (S3.3).
///
/// ADR-055 Phase 2b.3: extracted from `package_manager/install.rs` (the
/// node no longer registers cron — cron is a Gateway global-resource
/// concern, §6.5). Called once the install-completed inventory arrives.
///
/// ADR-073: `instance_id` is the INSTANCE identity, not the package id.
/// The scheduler loop resolves a firing trigger with
/// [`GatewayState::resolve_installed_key`](crate::gateway::state::GatewayState::resolve_installed_key),
/// which only knows instance identities — a package-id trigger key would
/// register successfully and then never fire.
pub fn register_agent_cron_triggers(
    state: &mut crate::gateway::state::GatewayState,
    instance_id: &str,
    manifest: &acowork_core::AgentManifest,
) {
    let cron_triggers = manifest.cron_triggers();
    for trigger in cron_triggers {
        let Some(schedule) = &trigger.schedule else {
            continue;
        };
        let action = trigger.action.as_deref().unwrap_or("cron_trigger");
        let params = trigger.params.clone().unwrap_or(serde_json::json!({}));
        match state
            .cron_scheduler
            .register(instance_id, schedule, action, params.clone())
        {
            Ok(cron_id) => {
                tracing::info!(
                    "Registered cron trigger: instance={} cron_id={} schedule={}",
                    instance_id,
                    cron_id,
                    schedule
                );
                if let Some(store) = &state.cron_store
                    && let Some(entry) = state.cron_scheduler.get(&cron_id).map(CronEntry::to_stored)
                    && let Err(e) = store.insert(&entry)
                {
                    tracing::warn!("Failed to persist cron entry {}: {}", cron_id, e);
                }
            }
            Err(e) => {
                tracing::warn!(
                    "Invalid cron schedule in manifest for instance {}: schedule={} error={}",
                    instance_id,
                    schedule,
                    e
                );
            }
        }
    }
}

/// Run the cron scheduler loop as a background task.
///
/// Checks every minute for entries that should fire and pushes an
/// IntentReceived to the target Agent.
///
/// D2 (tech-debt plan): cron no longer hand-rolls "start then publish".
/// It reuses the single Gateway delivery entry
/// ([`crate::intent::delivery::wake_and_deliver`]), so the online fact
/// is the retained `AgentStatus` (ADR-085) and the cold-start race
/// (spawn reply OK but Runtime not yet subscribed) is closed for
/// scheduled triggers exactly as it is for cross-agent Intents.
pub async fn run_cron_scheduler(
    mqtt_client: Option<Arc<GatewayMqttClient>>,
    gateway_state: crate::startup::state::SharedState,
    node_control: Option<crate::mqtt::node_control::NodeControlClient>,
    agent_registry: crate::mqtt::agent_registry::SharedAgentRegistry,
) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
    // Skip the first immediate tick
    interval.tick().await;

    loop {
        interval.tick().await;
        let now = chrono::Utc::now();

        // The scheduler lives in the Gateway state and nowhere else. This loop
        // used to hold its own copy (an `Arc<Mutex<..>>` built at boot), which
        // meant an entry registered over HTTP landed in the state's scheduler
        // while the loop watched an empty one: the API answered, the entry was
        // persisted, and nothing ever fired. One owner, taken under the same
        // lock every writer uses.
        let fired: Vec<CronEntry> = {
            let mut gw = gateway_state.write().await;
            gw.cron_scheduler.check(&now)
        };

        for entry in fired {
            let trigger_id = entry.agent_id.clone();
            let action = entry.action.clone();
            let params = entry.params.clone();
            tracing::info!(
                "Cron fired: id={} trigger={} action={} run_count={}",
                entry.id,
                trigger_id,
                action,
                entry.run_count
            );
            // Persist the accounting *before* the delivery attempt: a fire
            // nobody counted is a fire the user cannot see, and `max_runs`
            // would only be reached in memory. A delivery failure is logged
            // below; the count stays, because the attempt did happen.
            persist_cron_entry(&gateway_state, &entry).await;
            let Some(mqtt) = &mqtt_client else {
                tracing::warn!(
                    "Cron trigger skipped: MQTT client not available for trigger={} action={}",
                    trigger_id,
                    action
                );
                continue;
            };

            // ADR-073: the trigger key is the INSTANCE identity; the
            // delivery entry resolves + validates it against the install
            // table and fails loudly (observable error) otherwise.
            let req = crate::intent::delivery::DeliveryRequest {
                aware_users: Vec::new(),
                message_id: format!("cron-{}-{}", trigger_id, now.timestamp_millis()),
                conversation_id: String::new(),
                from_instance: format!("cron:{}", trigger_id),
                from_session_id: String::new(),
                target_instance: trigger_id.clone(),
                action: action.clone(),
                params_json: serde_json::to_string(&params).unwrap_or_default(),
                source_chat_session_id: String::new(),
                // A trigger has no Chat at all, so there is no surface to
                // grant and no answerability to assert — the Runtime keeps its
                // human-facing tools (see `has_human` below).
                chat_grant: crate::intent::delivery::ChatGrant::default(),
                repo: String::new(),
                session_config_json: String::new(),
                kind: String::new(),
                in_reply_to: String::new(),
                status: String::new(),
                // Cron triggers carry no Chat session — answerability
                // unknown → the Runtime keeps human-facing tools.
                has_human: None,
                chat_attachment_ids: Vec::new(),
                chat_row_id: String::new(),
                interrupt: None,
            };

            let mailbox = {
                let gw = gateway_state.read().await;
                gw.intent_mailbox.clone()
            };
            let ctx = crate::intent::delivery::DeliveryContext {
                state: &gateway_state,
                registry: &agent_registry,
                node_control: node_control.as_ref(),
                mqtt: Some(mqtt.as_ref()),
                mailbox: mailbox.as_deref(),
            };
            if let Err(e) = crate::intent::delivery::wake_and_deliver(
                &ctx,
                &req,
                acowork_core::timeout_config::constants::INTENT_DEFAULT,
            )
            .await
            {
                tracing::warn!(
                    "Cron trigger delivery failed: instance={} trigger={} action={} error={}",
                    trigger_id,
                    trigger_id,
                    action,
                    e
                );
            }
        }
    }
}

/// Persist one entry's current state (fire accounting or an edit).
///
/// Best-effort by contract: the in-memory scheduler is the live copy and
/// the store is what survives a restart, so a failed write must not take
/// the fire loop down (one disk error would otherwise stop every
/// schedule on the machine).
pub(crate) async fn persist_cron_entry(
    gateway_state: &crate::startup::state::SharedState,
    entry: &CronEntry,
) {
    let store = {
        let gw = gateway_state.read().await;
        gw.cron_store.clone()
    };
    let Some(store) = store else {
        return;
    };
    let stored = entry.to_stored();
    let id = stored.id.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = store.upsert(&stored) {
            tracing::warn!("Failed to persist cron entry {}: {}", id, e);
        }
    })
    .await
    .ok();
}

/// Production [`crate::service::CronService`] bound to shared gateway state.
pub struct GatewayCronService {
    state: std::sync::Arc<tokio::sync::RwLock<crate::startup::state::GatewayState>>,
}

impl GatewayCronService {
    pub fn new(
        state: std::sync::Arc<tokio::sync::RwLock<crate::startup::state::GatewayState>>,
    ) -> Self {
        Self { state }
    }

    async fn persist(&self, entry: &CronEntry) {
        let store = {
            let gw = self.state.read().await;
            gw.cron_store.clone()
        };
        let Some(store) = store else {
            return;
        };
        let stored = entry.to_stored();
        let id = stored.id.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = store.upsert(&stored) {
                tracing::warn!("Failed to persist cron entry {}: {}", id, e);
            }
        })
        .await
        .ok();
    }

    async fn delete_persisted(&self, cron_id: &str) {
        let store = {
            let gw = self.state.read().await;
            gw.cron_store.clone()
        };
        let Some(store) = store else {
            return;
        };
        let cron_id_clone = cron_id.to_string();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = store.delete(&cron_id_clone) {
                tracing::warn!(
                    "Failed to delete cron entry {} from store: {}",
                    cron_id_clone,
                    e
                );
            }
        })
        .await
        .ok();
    }
}

#[async_trait::async_trait]
impl crate::service::CronService for GatewayCronService {
    async fn agent_installed(&self, agent_id: &str) -> bool {
        self.state.read().await.is_installed(agent_id)
    }

    async fn list_for_agent(&self, agent_id: &str) -> Vec<CronEntry> {
        self.state
            .read()
            .await
            .cron_scheduler
            .entries_for_agent(agent_id)
            .into_iter()
            .cloned()
            .collect()
    }

    // See `service::CronService::add` — one mirror of the entry's own options.
    #[allow(clippy::too_many_arguments)]
    async fn add(
        &self,
        agent_id: &str,
        schedule: &str,
        action: &str,
        params: serde_json::Value,
        timezone: Option<String>,
        enabled: bool,
        max_runs: Option<u32>,
        expires_at: Option<i64>,
    ) -> Result<CronEntry, String> {
        let entry = {
            let mut gw = self.state.write().await;
            let cron_id = gw
                .cron_scheduler
                .register_full(
                    agent_id,
                    schedule,
                    action,
                    params,
                    timezone,
                    0,
                    60,
                    max_runs,
                    expires_at,
                )
                .map_err(|e| format!("Invalid cron schedule: {e}"))?;
            if !enabled {
                gw.cron_scheduler.set_enabled(&cron_id, false);
            }
            gw.cron_scheduler
                .get(&cron_id)
                .cloned()
                .ok_or_else(|| "registered cron entry vanished".to_string())?
        };
        self.persist(&entry).await;
        Ok(entry)
    }

    async fn patch(
        &self,
        agent_id: &str,
        cron_id: &str,
        patch: CronEntryPatch,
    ) -> Result<CronEntry, String> {
        let entry = {
            let mut gw = self.state.write().await;
            match gw.cron_scheduler.get(cron_id) {
                Some(e) if e.agent_id == agent_id => {}
                Some(_) | None => {
                    return Err(format!("Cron entry not found: {cron_id}"));
                }
            }
            gw.cron_scheduler
                .update_entry(cron_id, patch)
                .map_err(|e| format!("Invalid cron schedule: {e}"))?
                .ok_or_else(|| format!("Cron entry not found: {cron_id}"))?
        };
        self.persist(&entry).await;
        Ok(entry)
    }

    async fn remove(&self, agent_id: &str, cron_id: &str) -> Result<(), String> {
        let removed = {
            let mut gw = self.state.write().await;
            match gw.cron_scheduler.get(cron_id) {
                Some(e) if e.agent_id == agent_id => gw.cron_scheduler.unregister(cron_id),
                _ => false,
            }
        };
        if !removed {
            return Err(format!("Cron entry not found: {cron_id}"));
        }
        self.delete_persisted(cron_id).await;
        Ok(())
    }

    async fn remove_by_id(&self, cron_id: &str) -> bool {
        let removed = {
            let mut gw = self.state.write().await;
            gw.cron_scheduler.unregister(cron_id)
        };
        if removed {
            self.delete_persisted(cron_id).await;
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_wildcard() {
        let fields = parse_cron("* * * * *").unwrap();
        assert_eq!(fields.minutes.len(), 60);
        assert_eq!(fields.hours.len(), 24);
        assert_eq!(fields.days.len(), 31);
        assert_eq!(fields.months.len(), 12);
        assert_eq!(fields.weekdays.len(), 7);
    }

    #[test]
    fn test_parse_specific_values() {
        let fields = parse_cron("0 9 * * 1-5").unwrap();
        assert_eq!(fields.minutes, vec![0]);
        assert_eq!(fields.hours, vec![9]);
        assert_eq!(fields.weekdays, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn test_parse_step() {
        let fields = parse_cron("*/15 * * * *").unwrap();
        assert_eq!(fields.minutes, vec![0, 15, 30, 45]);
    }

    #[test]
    fn test_parse_list() {
        let fields = parse_cron("0,30 9,17 * * *").unwrap();
        assert_eq!(fields.minutes, vec![0, 30]);
        assert_eq!(fields.hours, vec![9, 17]);
    }

    #[test]
    fn test_parse_invalid_field_count() {
        let result = parse_cron("* * *");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("5 fields"));
    }

    #[test]
    fn test_parse_out_of_range() {
        let result = parse_cron("60 * * * *");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("out of range"));
    }

    #[test]
    fn test_scheduler_register() {
        let mut scheduler = CronScheduler::new();
        let id = scheduler
            .register(
                "com.example.weather",
                "0 * * * *",
                "hourly_check",
                serde_json::json!({}),
            )
            .unwrap();
        assert!(id.starts_with("cron-"));
        assert_eq!(scheduler.len(), 1);
    }

    #[test]
    fn test_scheduler_unregister() {
        let mut scheduler = CronScheduler::new();
        let id = scheduler
            .register(
                "com.example.weather",
                "0 * * * *",
                "hourly_check",
                serde_json::json!({}),
            )
            .unwrap();
        assert!(scheduler.unregister(&id));
        assert!(scheduler.is_empty());
    }

    #[test]
    fn test_scheduler_unregister_agent() {
        let mut scheduler = CronScheduler::new();
        scheduler
            .register(
                "com.example.weather",
                "0 * * * *",
                "hourly_check",
                serde_json::json!({}),
            )
            .unwrap();
        scheduler
            .register(
                "com.example.weather",
                "0 9 * * *",
                "morning_check",
                serde_json::json!({}),
            )
            .unwrap();
        scheduler
            .register(
                "com.example.calendar",
                "0 0 * * *",
                "daily_check",
                serde_json::json!({}),
            )
            .unwrap();
        assert_eq!(scheduler.len(), 3);

        let count = scheduler.unregister_agent("com.example.weather");
        assert_eq!(count, 2);
        assert_eq!(scheduler.len(), 1);
    }

    #[test]
    fn test_scheduler_check() {
        let mut scheduler = CronScheduler::new();
        scheduler
            .register(
                "com.example.weather",
                "30 9 * * *",
                "morning_report",
                serde_json::json!({"type": "daily"}),
            )
            .unwrap();

        // 9:30 AM on any day should match
        let time = chrono::DateTime::parse_from_rfc3339("2026-04-24T09:30:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let matches = scheduler.check(&time);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].agent_id, "com.example.weather");
        assert_eq!(matches[0].action, "morning_report");
        assert_eq!(matches[0].run_count, 1, "a fire is counted");
        assert!(matches[0].last_run_at.is_some(), "a fire is stamped");

        // 9:31 AM should NOT match
        let time2 = chrono::DateTime::parse_from_rfc3339("2026-04-24T09:31:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let matches2 = scheduler.check(&time2);
        assert!(matches2.is_empty());
    }

    #[test]
    fn fired_entry_carries_the_instruction_to_the_wire() {
        // The fire loop serializes `entry.params` straight into the Intent
        // envelope, so the user's "what to do" text reaches the bot only if it
        // survives register -> check. A schedule that fires with `{}` wakes a
        // bot that has no idea what it was woken for.
        let mut scheduler = CronScheduler::new();
        scheduler
            .register(
                "9f1e2d3c-4b5a-4678-9a0b-c1d2e3f40516",
                "0 9 * * *",
                "cron_trigger",
                serde_json::json!({"message": "summarise yesterday's alerts"}),
            )
            .unwrap();

        let time = chrono::DateTime::parse_from_rfc3339("2026-04-24T09:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let fired = scheduler.check(&time);
        assert_eq!(fired.len(), 1, "the schedule fires");
        assert_eq!(
            fired[0].params["message"], "summarise yesterday's alerts",
            "the instruction is part of the fire payload"
        );
    }

    #[test]
    fn test_scheduler_check_step() {
        let mut scheduler = CronScheduler::new();
        scheduler
            .register(
                "com.example.monitor",
                "*/15 * * * *",
                "health_check",
                serde_json::json!({}),
            )
            .unwrap();

        // Should match at minute 0, 15, 30, 45
        for minute in [0, 15, 30, 45] {
            let time =
                chrono::DateTime::parse_from_rfc3339(&format!("2026-04-24T09:{:02}:00Z", minute))
                    .unwrap()
                    .with_timezone(&chrono::Utc);
            let matches = scheduler.check(&time);
            assert_eq!(matches.len(), 1, "Should match at minute {}", minute);
        }

        // Should NOT match at minute 7
        let time = chrono::DateTime::parse_from_rfc3339("2026-04-24T09:07:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let matches = scheduler.check(&time);
        assert!(matches.is_empty());
    }

    #[test]
    fn test_entries_for_agent() {
        let mut scheduler = CronScheduler::new();
        scheduler
            .register(
                "com.example.weather",
                "0 * * * *",
                "hourly",
                serde_json::json!({}),
            )
            .unwrap();
        scheduler
            .register(
                "com.example.weather",
                "0 9 * * *",
                "morning",
                serde_json::json!({}),
            )
            .unwrap();
        scheduler
            .register(
                "com.example.calendar",
                "0 0 * * *",
                "daily",
                serde_json::json!({}),
            )
            .unwrap();

        let weather_entries = scheduler.entries_for_agent("com.example.weather");
        assert_eq!(weather_entries.len(), 2);

        let calendar_entries = scheduler.entries_for_agent("com.example.calendar");
        assert_eq!(calendar_entries.len(), 1);
    }

    /// ADR-073: manifest-declared triggers are registered under the
    /// INSTANCE identity, not the package id.
    ///
    /// The scheduler loop resolves a firing trigger with
    /// `GatewayState::resolve_installed_key`, which only knows instance
    /// identities — a package-id key registers successfully and then
    /// never fires (silently, as an error log). Pin the key here so the
    /// registration site cannot drift back to the package id.
    #[test]
    fn manifest_triggers_are_keyed_by_instance_identity() {
        const INSTANCE: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
        const TOML: &str = r#"
            agent_id = "com.example.weather"
            version = "1.0.0"
            name = "Weather Agent"
            description = "test"
            author = "test"
            runtime_version = "0.1.0"

            [[triggers]]
            type = "cron"
            schedule = "0 * * * *"
            action = "refresh"
        "#;
        let manifest = acowork_core::AgentManifest::from_toml(TOML).unwrap();

        let mut state = crate::gateway::state::GatewayState::new("/tmp/acowork-cron-key-test");
        state.add_installed(crate::gateway::state::AgentInfo {
            instance_id: INSTANCE.to_string(),
            agent_id: manifest.agent_id.clone(),
            version: "1.0.0".to_string(),
            name: "Weather Agent".to_string(),
            install_path: "/tmp/weather".to_string(),
            manifest: manifest.clone(),
            node_id: "local".to_string(),
        });

        register_agent_cron_triggers(&mut state, INSTANCE, &manifest);

        assert_eq!(
            state.cron_scheduler.entries_for_agent(INSTANCE).len(),
            1,
            "the trigger must be keyed by the instance identity"
        );
        assert!(
            state
                .cron_scheduler
                .entries_for_agent("com.example.weather")
                .is_empty(),
            "a package-id key would never resolve on the fire path"
        );
        assert_eq!(
            state.resolve_installed_key(INSTANCE).as_deref(),
            Some(INSTANCE)
        );
        assert!(state.resolve_installed_key("com.example.weather").is_none());
    }

    fn utc(iso: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    #[test]
    fn max_runs_stops_firing_after_the_budget_is_spent() {
        let mut scheduler = CronScheduler::new();
        scheduler
            .register_full(
                "a",
                "* * * * *",
                "tick",
                serde_json::json!({}),
                None,
                0,
                60,
                Some(2),
                None,
            )
            .unwrap();

        assert_eq!(scheduler.check(&utc("2026-04-24T09:30:00Z")).len(), 1);
        assert_eq!(scheduler.check(&utc("2026-04-24T09:31:00Z")).len(), 1);
        assert!(
            scheduler.check(&utc("2026-04-24T09:32:00Z")).is_empty(),
            "max_runs=2 must stop the third tick"
        );
    }

    #[test]
    fn a_disabled_entry_does_not_fire_and_a_bad_edit_keeps_the_old_schedule() {
        let mut scheduler = CronScheduler::new();
        let id = scheduler
            .register("a", "30 9 * * *", "tick", serde_json::json!({}))
            .unwrap();
        let at = utc("2026-04-24T09:30:00Z");

        let paused = scheduler.set_enabled(&id, false).expect("entry exists");
        assert!(!paused.enabled);
        assert!(scheduler.check(&at).is_empty(), "disabled entries never fire");

        scheduler.set_enabled(&id, true).unwrap();
        let err = scheduler.update_entry(
            &id,
            CronEntryPatch {
                schedule: Some("not a cron".into()),
                ..Default::default()
            },
        );
        assert!(err.is_err());
        let entry = scheduler.get(&id).unwrap();
        assert_eq!(
            entry.schedule, "30 9 * * *",
            "a rejected edit must not half-apply"
        );
        assert_eq!(scheduler.check(&at).len(), 1);
    }

    #[test]
    fn next_run_after_finds_the_next_matching_minute_in_utc() {
        let mut scheduler = CronScheduler::new();
        let id = scheduler
            .register("a", "30 9 * * *", "tick", serde_json::json!({}))
            .unwrap();
        let entry = scheduler.get(&id).unwrap();
        let next = entry.next_run_after(utc("2026-04-24T09:31:00Z")).unwrap();
        assert_eq!(next, utc("2026-04-25T09:30:00Z"), "crosses into tomorrow");

        // A disabled entry has no next run: the UI shows "—", not a lie.
        let paused = scheduler.set_enabled(&id, false).unwrap();
        assert!(paused.next_run_after(utc("2026-04-24T09:31:00Z")).is_none());
    }

    #[test]
    fn next_run_after_honours_the_local_zone() {
        // `0 9 * * *` with timezone "local" means 9 a.m. on the host, so the
        // answer is that many hours away from UTC — the whole point of the
        // field. Computed against the host zone, so the assertion is written
        // in terms of the host's own conversion rather than a fixed offset.
        let mut scheduler = CronScheduler::new();
        let id = scheduler
            .register_full(
                "a",
                "0 9 * * *",
                "tick",
                serde_json::json!({}),
                Some("local".to_string()),
                0,
                60,
                None,
                None,
            )
            .unwrap();
        let entry = scheduler.get(&id).unwrap();
        let from = utc("2026-04-24T00:00:00Z");
        let next = entry.next_run_after(from).expect("local schedule has a next run");
        let local = next.with_timezone(&chrono::Local);
        use chrono::Timelike;
        assert_eq!(
            (local.hour(), local.minute()),
            (9, 0),
            "the local zone must be read as wall-clock, not UTC"
        );
    }

    #[test]
    fn to_stored_round_trips_the_accounting() {
        let mut scheduler = CronScheduler::new();
        let id = scheduler
            .register("a", "30 9 * * *", "tick", serde_json::json!({"k": 1}))
            .unwrap();
        scheduler.check(&utc("2026-04-24T09:30:00Z"));
        let stored = scheduler.get(&id).unwrap().to_stored();
        assert_eq!(stored.run_count, 1);
        assert_eq!(
            stored.last_run_at,
            Some(utc("2026-04-24T09:30:00Z").timestamp_millis())
        );
        assert!(stored.enabled);
        assert_eq!(stored.params, "{\"k\":1}");
    }
}
