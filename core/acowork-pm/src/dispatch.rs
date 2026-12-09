//! Start-time-driven task dispatch scanner.
//!
//! Replaces the old event hooks in `api/tasks.rs` (create / review-approve)
//! that pushed an intent the moment a task became assignable. Those hooks
//! fired too early: a `pending` task with `start_at` in the future must not
//! wake its assignee yet, and a task whose assignee arrives later via PATCH
//! was never dispatched at all (the Desktop create flow is create-then-PATCH).
//!
//! New single trigger source: a periodic scan. Every tick the scanner takes
//! the in-memory index (no disk reads for filtering), selects tasks that are
//! `pending` + assigned (agent or human) + creation-approved + undispatched +
//! scheduled (`start_at` set and reached — a task with no `start_at` is
//! 未排期 and is never dispatched), and pushes one dispatch per task. On
//! delivery the task is stamped `dispatched_at` (idempotence); the stamp is
//! cleared whenever the task leaves `pending` or is reassigned, so a rollback
//! to `pending` re-dispatches naturally.
//!
//! One dispatch, two shapes, decided by the Gateway from the target's type in
//! the project group roster: an **agent** gets the group-chat sentence plus a
//! wake-up intent; a **human** gets the sentence alone — an account id has no
//! Runtime to wake, and the message in the project group chat is the whole
//! delivery (`intent_api::dispatch_task`). Both answer `delivered`, so the
//! scanner does not have to know which one it triggered.
//!
//! The lifecycle this closes:
//! create (pending, undispatched) → scanner dispatches at `start_at` →
//! agent `pm_claim_task` (pending → in_progress) → work → `pm_submit_task`
//! (→ submitted) → human review (→ done). The wake-up splits in two: the
//! human-readable task body rides the chat row / user message, the tool-call
//! playbook is the ephemeral `assignment_brief` (see
//! [`build_dispatch_message`] / [`build_assignment_brief`]).

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;

use crate::gateway_client::GatewayClient;
use crate::store::contract::PmStore;
use crate::types::Task;

/// The human-readable dispatch text — what the project group chat shows
/// and what the model sees as the user message (design 27 §5.4.4 for the
/// rendering rule; the assignment playbook is a separate field, see
/// [`build_assignment_brief`]).
pub fn build_dispatch_message(task: &Task) -> String {
    if task.description.trim().is_empty() {
        task.title.clone()
    } else {
        format!("{}\n{}", task.title, task.description.trim())
    }
}

/// The wake-up playbook, sent as the envelope's `assignment_brief` and
/// injected into the model's system block — never persisted, never
/// displayed on a chat surface. Five elements, in order:
/// 1. the `task_id` coordinate the tools require (`project_id` is
///    deliberately absent: claim/submit take only the task id, and
///    echoing it inside a project group is noise);
/// 2. the claim → work → submit playbook with exact tool names;
/// 3. the doc leg: the deliverable goes into the `doc_path` that
///    `pm_get_project` / `pm_get_workflow` returns, never a path composed
///    from the title — this is the most prominent instruction an agent
///    gets, so it is also where "results belong in a local file" must not
///    be implied;
/// 4. the 409 branch (review gate / dependency gate) so a rejected claim
///    degrades to "report and stop" instead of a retry loop;
/// 5. delivery contract: results go through `pm_submit_task` with that
///    `doc_path` in the text; no `doc_path` means saying so, not writing
///    local files instead.
pub fn build_assignment_brief(task: &Task) -> String {
    let tid = task.id.as_str();
    // Workflow-run tasks have no project; point the agent at
    // `pm_get_workflow` so it does not 404 on `pm_get_project` (design 36 §4.3).
    let doc_tool = if task.workflow_id.is_some() {
        "pm_get_workflow"
    } else {
        "pm_get_project"
    };
    format!(
        "You are being woken to execute PM task \"{tid}\". Follow this workflow exactly:\n\
         1. Claim it first: call the MCP tool `pm_claim_task` with task_id=\"{tid}\".\n\
            Until the claim succeeds the task is NOT yours and you must not start work.\n\
         2. Do the work; publish the deliverable into the `doc_path` that `{doc_tool}` returns\n\
            (read it from the tool; never compose it from the title).\n\
         3. Deliver with the MCP tool `pm_submit_task` (task_id=\"{tid}\", text=<result summary that includes that doc_path>).\n\
            No `doc_path` (container without a document directory)? Say \"no doc_path\" in the text.\n\
            Never fall back to writing local files.\n\
            A chat reply alone is NOT a delivery; the human approves the submitted result to close the task.\n\
            Your prerequisites count as met once they are *submitted*, not once they are accepted:\n\
            build on what they published, and expect your output to be reworked if a human\n\
            rejects theirs later.\n\
         \n\
         If `pm_claim_task` fails:\n\
         - 409 review_not_approved → a human has not approved this card for work yet; say so in this chat and stop, do not retry.\n\
         - 409 dependency_not_satisfied → a blocking task has not produced anything yet; say so in this chat and stop.\n\
         Do not retry the claim in a loop."
    )
}

/// The backoff after `attempts` consecutive failed dispatches of one
/// generation, or `None` = give up. 60s → 5min → 15min → 30min, abandon
/// after the 5th failure (~50min of trying): an unreachable agent is an
/// operator-visible condition, not something to hammer the Gateway with
/// every minute forever. The retry *identity* (`dispatch_message_id`) is
/// persisted, so those five attempts land as ONE chat row and ONE budget
/// slot, not five of each.
/// How many consecutive failures abandon a dispatch generation. One fact,
/// two consumers: `next_retry_delay` (timing) and the scanner loop (the
/// persisted-attempt gate that replaces the old in-process abandon map).
pub const MAX_DISPATCH_ATTEMPTS: u32 = 5;

/// The Gateway's error code for "this project has no group chat" — the one
/// dispatch failure PM repairs instead of charging to the task. The wire text
/// lives here on this side so the branch has no second literal.
fn is_missing_project_group(reason: &str) -> bool {
    reason.contains("project_group_missing")
}

fn next_retry_delay(attempts: u32) -> Option<Duration> {
    match attempts {
        1 => Some(Duration::from_secs(60)),
        2 => Some(Duration::from_secs(5 * 60)),
        3 => Some(Duration::from_secs(15 * 60)),
        4 => Some(Duration::from_secs(30 * 60)),
        n if n >= MAX_DISPATCH_ATTEMPTS => None,
        _ => None,
    }
}

/// Backoff timing for one task, scoped to its current dispatch generation.
/// The attempt *count* lives on the task record (survives a PM restart);
/// only the next-wake instant is in-process — losing it on restart just
/// means one immediate (idempotent) retry.
struct RetryState {
    identity: String,
    next_at: std::time::Instant,
}

/// Scanner counters since process start, surfaced in the PM `/health`
/// details so "the scanner is alive but pushing nothing" is diagnosable
/// without reading logs.
#[derive(Debug, Default)]
pub struct DispatchMetrics {
    pub ticks: std::sync::atomic::AtomicU64,
    pub pushed: std::sync::atomic::AtomicU64,
    pub failed: std::sync::atomic::AtomicU64,
    pub abandoned: std::sync::atomic::AtomicU64,
}

static METRICS: std::sync::LazyLock<DispatchMetrics> =
    std::sync::LazyLock::new(DispatchMetrics::default);

fn bump(m: &std::sync::atomic::AtomicU64) {
    m.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Snapshot of the scanner counters for the health route.
pub fn metrics_snapshot() -> serde_json::Value {
    use std::sync::atomic::Ordering::Relaxed;
    serde_json::json!({
        "ticks": METRICS.ticks.load(Relaxed),
        "pushed": METRICS.pushed.load(Relaxed),
        "failed": METRICS.failed.load(Relaxed),
        "abandoned": METRICS.abandoned.load(Relaxed),
    })
}

/// Spawn the dispatch scanner loop. No-op in standalone mode (no Gateway).
///
/// `interval` is the tick period (second-level is plenty — dispatch latency
/// tolerance is human-scale); `per_tick` caps intents pushed per tick so a
/// large due-backlog drains gradually instead of flooding the Gateway's
/// per-conversation request budget; `shutdown` stops the loop between
/// ticks on the service's graceful-shutdown signal.
pub fn spawn_scanner(
    store: Arc<dyn PmStore>,
    gateway: (String, Option<String>),
    interval: Duration,
    per_tick: usize,
    shutdown: Arc<acowork_core::shutdown::Shutdown>,
) {
    let client = GatewayClient::new(gateway.0, gateway.1);
    tokio::spawn(async move {
        // Per-task backoff *timing* is in-process; the attempt *count* and
        // the last error live on the task record (`dispatch_attempts` /
        // `dispatch_error`), so a PM restart neither re-arms the bounded
        // backoff nor loses why the task sits undispatched. Each attempt
        // is idempotent anyway (one chat row, one budget slot per
        // generation).
        let mut retries: std::collections::HashMap<crate::types::TaskId, RetryState> =
            std::collections::HashMap::new();
        let mut tick = tokio::time::interval(interval);
        loop {
            tick.tick().await;
            bump(&METRICS.ticks);
            if shutdown.is_shutting_down() {
                tracing::info!("PM dispatch scanner stopped (graceful shutdown)");
                return;
            }
            // Period scanner (design 36 §4.1): open due workflow runs (or
            // insert skipped envelopes on overlap) before the edge advancer
            // so newly materialised entry tasks can be scheduled this tick.
            if let Err(e) = store.tick_workflow_schedules(Utc::now()).await {
                tracing::warn!(error = %e, "workflow period scanner failed");
            }
            // Edge advancer (design 36 §4.2): schedule unlocked workflow
            // downstreams and close finished runs before selecting due work.
            if let Err(e) = store.advance_workflow_runs().await {
                tracing::warn!(error = %e, "workflow edge advancer failed");
            }
            let due = store.dispatch_due_ids(Utc::now(), per_tick.saturating_mul(2));
            // Prune backoff bookkeeping for tasks that left the candidate
            // set (claimed, cancelled, unassigned…) so the map cannot grow
            // without bound.
            let due_set: std::collections::HashSet<_> = due.iter().cloned().collect();
            retries.retain(|tid, _| due_set.contains(tid));
            if due.is_empty() {
                continue;
            }
            let now = std::time::Instant::now();
            let mut dispatched = 0usize;
            // ADR-076 §决策 4 (rev.): the project owner (`Project::owner()`,
            // a human) travels with each dispatch so the Gateway can stamp
            // it as the execution session's initiator. Cached per tick —
            // several tasks of one project are dispatched together, and the
            // owner is stable within a tick.
            let mut project_owners: std::collections::HashMap<crate::types::ProjectId, String> =
                std::collections::HashMap::new();
            for tid in due {
                if dispatched >= per_tick {
                    break;
                }
                // Re-read the full task for the message body; cheap because
                // the candidate set is only "due and undispatched".
                let Ok(Some(task)) = store.get_task(&tid).await else {
                    continue;
                };
                if task.status != crate::types::TaskStatus::Pending || task.dispatched_at.is_some()
                {
                    continue; // raced with a claim/reassign between filter and read
                }
                // The same fail-closed rule as the candidate filter: a task
                // that lost its schedule between the filter and this read is
                // not dispatched. The filter's snapshot is a tick old, and
                // "未排期 = 不派发" has to hold at the delivery point, not
                // only at the selection point.
                if task.start_at.is_none_or(|s| s > Utc::now()) {
                    continue;
                }
                let Some(assignee) = task.assignee.as_deref() else {
                    continue;
                };
                // Dependency gate (race guard against the index snapshot
                // the due filter used; answered from the loaded task +
                // index statuses, no extra disk read).
                if store.is_dispatch_blocked(&task) {
                    continue;
                }
                // The generation identity, persisted *before* the first
                // attempt: retries — including retries after a PM restart —
                // replay the same id and dedupe at the Gateway.
                let identity = match store.dispatch_identity(&tid).await {
                    Ok(Some(id)) => id,
                    Ok(None) => continue, // raced out of the dispatchable state
                    Err(e) => {
                        tracing::warn!(task = %tid, error = %e, "cannot mint dispatch identity");
                        continue;
                    }
                };
                // A new generation resets the in-process backoff timing;
                // the persisted attempt count was already zeroed with the
                // generation (`clear_dispatch_generation`).
                if retries.get(&tid).is_some_and(|s| s.identity != identity) {
                    retries.remove(&tid);
                }
                // Abandonment gate: derived from the persisted count, so
                // it survives restarts. The `error!` was logged when the
                // final attempt was recorded; stay quiet here.
                if task.dispatch_attempts >= MAX_DISPATCH_ATTEMPTS {
                    continue;
                }
                if retries.get(&tid).is_some_and(|s| s.next_at > now) {
                    continue;
                }
                let message = build_dispatch_message(&task);
                let brief = build_assignment_brief(&task);
                // Group key is the project id or the workflow id — both are
                // provisioned as group chats at create time (design 36 D12).
                let (group_id, container_owner) = if let Some(pid) = task.project_id.clone() {
                    let owner = match project_owners.get(&pid) {
                        Some(o) => o.clone(),
                        None => match store.get_project(&pid).await {
                            Ok(Some(p)) => p.owner().to_string(),
                            _ => task.created_by.as_str().to_string(),
                        },
                    };
                    project_owners
                        .entry(pid.clone())
                        .or_insert_with(|| owner.clone());
                    (pid.to_string(), owner)
                } else if let Some(wid) = task.workflow_id.clone() {
                    let owner = match store.get_workflow(&wid).await {
                        Ok(Some(w)) => w.owner().to_string(),
                        _ => task.created_by.as_str().to_string(),
                    };
                    (wid.to_string(), owner)
                } else {
                    tracing::warn!(task = %tid, "dispatch skipped: task has no project or workflow");
                    continue;
                };
                match client
                    .dispatch_task(
                        &group_id,
                        task.id.as_str(),
                        assignee,
                        &task.created_by,
                        &container_owner,
                        &message,
                        &brief,
                        &identity,
                    )
                    .await
                {
                    Ok(_delivered) => {
                        retries.remove(&tid);
                        if let Err(e) = store.mark_dispatched(&tid).await {
                            tracing::warn!(task = %tid, error = %e, "failed to stamp dispatched_at; may re-dispatch");
                        }
                        bump(&METRICS.pushed);
                        dispatched += 1;
                    }
                    Err(reason) => {
                        // The project/workflow group chat is PM's to provision. The
                        // Gateway reports its absence (`project_group_missing`)
                        // instead of inventing members — deriving them was the
                        // bug: `[creator, assignee]` made a self-assigned task
                        // a duplicate-participant 422 and made every dispatch a
                        // guess at a project's roster. Heal with the real
                        // roster and do NOT charge a dispatch attempt: a missing
                        // channel is infrastructure, not this task's failure.
                        if is_missing_project_group(&reason) {
                            if let Some(pid) = &task.project_id {
                                match store.get_project(pid).await {
                                    Ok(Some(p)) => {
                                        let participants =
                                            crate::api::projects::group_participants(&p);
                                        let healed = client
                                            .ensure_group(
                                                p.id.as_str(),
                                                &p.title,
                                                &participants,
                                                p.owner(),
                                            )
                                            .await;
                                        tracing::warn!(
                                            task = %tid,
                                            project = %pid,
                                            healed = healed.is_some(),
                                            "project group chat was missing; re-provisioned from \
                                             the project roster instead of inventing members"
                                        );
                                    }
                                    other => tracing::warn!(
                                        task = %tid,
                                        project = %pid,
                                        error = ?other.err(),
                                        "project group chat missing and the project unreadable"
                                    ),
                                }
                            } else if let Some(wid) = &task.workflow_id {
                                match store.get_workflow(wid).await {
                                    Ok(Some(w)) => {
                                        let participants =
                                            crate::api::workflows::group_participants(&w);
                                        let healed = client
                                            .ensure_group(
                                                w.id.as_str(),
                                                &w.title,
                                                &participants,
                                                w.owner(),
                                            )
                                            .await;
                                        tracing::warn!(
                                            task = %tid,
                                            workflow = %wid,
                                            healed = healed.is_some(),
                                            "workflow group chat was missing; re-provisioned from \
                                             the workflow roster"
                                        );
                                    }
                                    other => tracing::warn!(
                                        task = %tid,
                                        workflow = %wid,
                                        error = ?other.err(),
                                        "workflow group chat missing and the workflow unreadable"
                                    ),
                                }
                            }
                            continue; // next tick retries against the healed group
                        }
                        // Persist the failure first: the count survives a
                        // restart and the reason lands on the task record,
                        // visible on every task surface.
                        let attempts = store
                            .record_dispatch_failure(&tid, &reason)
                            .await
                            .unwrap_or_else(|e| {
                                tracing::warn!(task = %tid, error = %e, "cannot persist dispatch failure");
                                task.dispatch_attempts + 1
                            });
                        bump(&METRICS.failed);
                        match next_retry_delay(attempts) {
                            Some(delay) => {
                                tracing::warn!(
                                    task = %tid,
                                    attempt = attempts,
                                    ?delay,
                                    error = %reason,
                                    "task dispatch failed; backing off"
                                );
                                retries.insert(
                                    tid.clone(),
                                    RetryState {
                                        identity,
                                        next_at: now + delay,
                                    },
                                );
                            }
                            None => {
                                tracing::error!(
                                    task = %tid,
                                    assignee,
                                    attempts,
                                    last_error = %reason,
                                    "task dispatch abandoned after {attempts} attempts; \
                                     the task stays undispatched until its generation \
                                     changes (reassign / status transition)"
                                );
                                bump(&METRICS.abandoned);
                                retries.remove(&tid);
                            }
                        }
                    }
                }
            }
            if dispatched > 0 {
                tracing::info!(
                    count = dispatched,
                    "PM dispatch scanner pushed task intents"
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task() -> Task {
        serde_json::from_value(serde_json::json!({
            "id": "t-test1",
            "project_id": "p-test1",
            "title": "Implement X",
            "description": "Do X in repo Y",
            "type": "task",
            "status": "pending",
            "review_status": "not_required",
            "priority": "normal",
            "assignee": "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d",
            "created_by": "human",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn human_text_is_the_task_body_alone() {
        // The group chat renders this verbatim — no playbook, no
        // coordinates (the chip carries the task id from row meta).
        let msg = build_dispatch_message(&sample_task());
        assert_eq!(msg, "Implement X\nDo X in repo Y");
        assert!(!msg.contains("pm_claim_task"), "playbook must not leak");
        assert!(!msg.contains("p-test1"), "project_id must be gone");
    }

    #[test]
    fn brief_carries_task_coordinate_and_playbook() {
        let brief = build_assignment_brief(&sample_task());
        assert!(brief.contains("t-test1"), "task_id must appear");
        assert!(brief.contains("pm_claim_task"), "claim step must appear");
        assert!(brief.contains("pm_submit_task"), "submit step must appear");
        assert!(
            brief.contains("dependency_not_satisfied"),
            "dependency gate branch must appear"
        );
        assert!(
            brief.contains("409 dependency_not_satisfied"),
            "dependency gate branch must appear"
        );
        // The doc leg: the deliverable path is read from the tool, and an
        // absent path is reported rather than replaced by a local file.
        assert!(
            brief.contains("pm_get_project"),
            "doc_path source must be named"
        );
        assert!(brief.contains("`doc_path`"), "doc_path must be named");
        assert!(
            brief.contains("no doc_path"),
            "the no-path branch must appear"
        );
        assert!(
            brief.contains("Never fall back to writing local files"),
            "the local-file fallback must be forbidden in so many words"
        );
        // The regression this pins: the brief used to send every dispatched
        // agent into "the repository attached to this conversation", which is
        // how deliverables ended up as local files instead of doc library
        // entries (plan §7-G3 / evidence E4).
        assert!(
            !brief.contains("repository attached to this conversation"),
            "the repo-as-delivery-venue instruction must be gone: {brief}"
        );
        assert!(
            !brief.contains("p-test1"),
            "project_id is not needed to claim"
        );
    }

    /// PM repairs a missing project group instead of charging the attempt, so
    /// the recognition of the Gateway's code is load-bearing. The literal is
    /// pinned on both sides on purpose: the Gateway's dispatch test asserts it
    /// emits `project_group_missing`, this one asserts PM acts on that text.
    #[test]
    fn missing_project_group_is_recognized_in_the_gateway_reason() {
        assert!(is_missing_project_group(
            "gateway rejected (200 OK): project_group_missing"
        ));
        assert!(!is_missing_project_group(
            "gateway rejected (500): unreachable"
        ));
    }

    #[test]
    fn retry_backoff_is_bounded_then_gives_up() {
        // The regression this pins: the old loop retried every 60s forever,
        // each attempt burning a conversation budget slot and a chat row
        // until the task was permanently starved. Five attempts, growing
        // gaps, then silence with an error log.
        assert_eq!(next_retry_delay(1), Some(Duration::from_secs(60)));
        assert_eq!(next_retry_delay(2), Some(Duration::from_secs(300)));
        assert_eq!(next_retry_delay(3), Some(Duration::from_secs(900)));
        assert_eq!(next_retry_delay(4), Some(Duration::from_secs(1800)));
        assert_eq!(
            next_retry_delay(5),
            None,
            "the 5th failure abandons the generation"
        );
        assert_eq!(next_retry_delay(u32::MAX), None);
        // Monotonic gaps: each retry waits longer than the last.
        let gaps: Vec<Duration> = (1..=4).filter_map(next_retry_delay).collect();
        assert!(gaps.windows(2).all(|w| w[0] < w[1]));
    }
}
