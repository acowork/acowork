//! The judgement's orchestration: admission, provider chain, one call, audit,
//! and the card row (ADR-137 D2 / D9 / D10 / D11).
//!
//! Everything here is best-effort and silent on failure. A routing judgement
//! owes nobody a delivery, so a skipped or failed call changes nothing: the
//! message stays archived, exactly as if the switch were off.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use acowork_core::intent::chat_kinds;
use acowork_core::protocol::ProtocolType;
use acowork_core::providers::responses_errors::classify_http_error;
use serde_json::Value;

use crate::middleware::domain::group_route::context::{self, RouteContext, RouteRequest};
use crate::middleware::domain::group_route::kernel::{self, JudgeInput, Verdict};
use crate::middleware::domain::intent::chat_client::{self, AppendMessage};
use crate::startup::state::SharedState;

/// One call, no retry (ADR-137 D4).
pub const JUDGE_TIMEOUT: Duration = Duration::from_secs(10);
/// A burst of messages from one author is judged once, on its last sentence
/// (ADR-137 D2). The send itself never waits for it.
pub const BURST_DEBOUNCE: Duration = Duration::from_secs(2);
/// Per-session ceiling, over one rolling minute.
pub const SESSION_CALLS_PER_MINUTE: usize = 6;
/// The synthetic agent label the call is charged under, next to
/// `provider_probe` — it belongs to no agent.
pub const GROUP_ROUTE_RATE_AGENT: &str = "group_route";

/// Per-session admission: one call in flight, six a minute.
#[derive(Default)]
pub struct GroupRouteState {
    in_flight: Mutex<HashSet<String>>,
    recent: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl GroupRouteState {
    /// Take the session's slot, or say why not. A taken slot is released by
    /// [`release`].
    fn admit(&self, session_id: &str) -> Result<(), &'static str> {
        if !self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).insert(session_id.to_string()) {
            return Err("in_flight");
        }
        let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        let queue = recent.entry(session_id.to_string()).or_default();
        let cutoff = Instant::now() - Duration::from_secs(60);
        while queue.front().is_some_and(|t| *t < cutoff) {
            queue.pop_front();
        }
        if queue.len() >= SESSION_CALLS_PER_MINUTE {
            self.release(session_id);
            return Err("rate_limited");
        }
        queue.push_back(Instant::now());
        Ok(())
    }

    fn release(&self, session_id: &str) {
        self.in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);
    }
}

/// How a judgement ended. Only `Judged(Target)` leads to a card; every other
/// outcome is silence.
#[derive(Debug)]
pub enum JudgeResult {
    Judged(Verdict),
    Skipped(&'static str),
}

impl JudgeResult {
    pub fn verdict(&self) -> Option<&Verdict> {
        match self {
            Self::Judged(v) => Some(v),
            Self::Skipped(_) => None,
        }
    }
}

struct ProviderCandidate {
    provider_id: String,
    model: String,
    base_url: String,
    api_key: Option<String>,
}

/// The provider chain for this call: the deployment's fallback order, kept
/// down to OpenAI-compatible providers. Snapshot under one read lock and used
/// with no lock held.
async fn provider_chain(state: &SharedState) -> Vec<ProviderCandidate> {
    let gw = state.read().await;
    gw.resource_cache
        .provider_list
        .default_fallback_models
        .iter()
        .filter_map(|reference| {
            let provider = gw
                .resource_cache
                .provider_list
                .providers
                .iter()
                .find(|p| p.id == reference.provider_id)?;
            // v1 speaks `chat/completions` only (ADR-137 D4).
            if provider.protocol_type != ProtocolType::OpenAI {
                return None;
            }
            Some(ProviderCandidate {
                provider_id: provider.id.clone(),
                model: reference.model_id.clone(),
                base_url: provider.base_url.clone(),
                api_key: gw.vault.get_key(&provider.id).ok(),
            })
        })
        .collect()
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(JUDGE_TIMEOUT)
            .build()
            .unwrap_or_default()
    })
}

/// One bare `chat/completions` call. `Err` is a class name for the audit line.
async fn call(candidate: &ProviderCandidate, body: &Value) -> Result<Value, String> {
    let base = candidate.base_url.trim().trim_end_matches('/');
    let mut request = client().post(format!("{base}/chat/completions")).json(body);
    if let Some(key) = candidate.api_key.as_deref().filter(|k| !k.is_empty()) {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|e| {
        if e.is_timeout() {
            "TransportTimeout".to_string()
        } else {
            "TransportError".to_string()
        }
    })?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        // The same D8 arbiter the probe and the Runtime use.
        return Err(format!(
            "{:?}",
            classify_http_error(status.as_u16(), &text).error_type
        ));
    }
    serde_json::from_str::<Value>(&text).map_err(|_| "InvalidJson".to_string())
}

/// One line per provider call (ADR-137 D9): what it cost, how long it took,
/// and what came back. Tokens are the provider's own figures and are absent
/// (`null`) when it itemised nothing — never estimated (ADR-027).
#[allow(clippy::too_many_arguments)]
fn log_audit(
    provider: &str,
    model: &str,
    started: Instant,
    outcome: &str,
    verdict: Option<&Verdict>,
    usage: Option<(u64, u64)>,
    custom_prompt: bool,
) {
    let (verdict, target, off_list) = match verdict {
        Some(Verdict::Target { agent_instance_id, .. }) => ("target", Some(agent_instance_id.as_str()), false),
        Some(Verdict::None { off_list, .. }) => ("none", None, *off_list),
        None => ("failed", None, false),
    };
    tracing::info!(
        target: "group_route_audit",
        provider,
        model,
        latency_ms = started.elapsed().as_millis() as u64,
        outcome,
        verdict,
        target,
        off_whitelist = off_list,
        prompt_tokens = usage.map(|(p, _)| p),
        completion_tokens = usage.map(|(_, c)| c),
        custom_prompt,
        "group route judgement"
    );
}

/// Run the judgement for one un-addressed message, end to end: debounce,
/// assemble, admit, call, parse. The send has already returned; this runs in
/// a background task.
pub async fn judge(
    state: &SharedState,
    route: &GroupRouteState,
    port: u16,
    session_id: &str,
    enforce_permissions: bool,
    req: RouteRequest,
) -> (Option<RouteContext>, JudgeResult) {
    tokio::time::sleep(BURST_DEBOUNCE).await;
    let session = match chat_client::load_session(port, session_id).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "group route: session not loadable, no judgement");
            return (None, JudgeResult::Skipped("session_unavailable"));
        }
    };
    let context = match context::assemble(state, port, &session, enforce_permissions, &req).await {
        Ok(Some(c)) => c,
        Ok(None) => return (None, JudgeResult::Skipped("fewer_than_two_candidates")),
        Err(e) => {
            tracing::warn!(error = %e, "group route: context not readable, no judgement");
            return (None, JudgeResult::Skipped("context_unavailable"));
        }
    };
    if context.superseded {
        return (Some(context), JudgeResult::Skipped("superseded_by_newer_message"));
    }
    if let Err(reason) = route.admit(session_id) {
        return (Some(context), JudgeResult::Skipped(reason));
    }
    let result = judge_admitted(state, port, session_id, &context.input).await;
    route.release(session_id);
    (Some(context), result)
}

/// The `usage` block of a `chat/completions` body, as `(prompt, completion)`.
/// `None` when the provider itemised nothing — a refused call, or a body with
/// no usage at all, has no cost to report (ADR-137 D12: never estimate).
fn usage_of(response: &Value) -> Option<(u64, u64)> {
    let usage = response.get("usage")?;
    let prompt = usage.get("prompt_tokens")?.as_u64()?;
    let completion = usage.get("completion_tokens")?.as_u64()?;
    Some((prompt, completion))
}

async fn judge_admitted(
    state: &SharedState,
    port: u16,
    session_id: &str,
    input: &JudgeInput,
) -> JudgeResult {
    let chain = provider_chain(state).await;
    if chain.is_empty() {
        tracing::warn!("group route: no OpenAI-compatible provider on the fallback chain, no judgement");
        return JudgeResult::Skipped("no_provider");
    }
    let custom_prompt = input.group_notes.is_some();
    for candidate in &chain {
        // Charged to the provider's bucket under the synthetic label; a
        // provider with no bucket always grants.
        let granted = {
            let mut gw = state.write().await;
            match gw.rate_limiter_mut() {
                Some(limiter) => limiter
                    .try_acquire_for(&candidate.provider_id, GROUP_ROUTE_RATE_AGENT)
                    .granted,
                None => true,
            }
        };
        if !granted {
            continue;
        }
        let body = kernel::build_request(&candidate.model, input);
        let started = Instant::now();
        match call(candidate, &body).await {
            Ok(response) => {
                // A billable body is a cost whatever the parse makes of it,
                // so the counter is fed before the verdict is read.
                let usage = usage_of(&response);
                if let Some((prompt, completion)) = usage
                    && let Err(e) =
                        chat_client::add_route_usage(port, session_id, prompt, completion).await
                {
                    tracing::warn!(error = %e, "group route: usage not recorded");
                }
                match kernel::parse_verdict(&response, &input.candidates) {
                    Ok(verdict) => {
                        log_audit(&candidate.provider_id, &candidate.model, started, "ok", Some(&verdict), usage, custom_prompt);
                        return JudgeResult::Judged(verdict);
                    }
                    Err(_) => {
                        log_audit(&candidate.provider_id, &candidate.model, started, "unparseable", None, usage, custom_prompt);
                    }
                }
            }
            Err(class) => {
                log_audit(&candidate.provider_id, &candidate.model, started, &class, None, None, custom_prompt);
            }
        }
    }
    JudgeResult::Skipped("all_providers_failed")
}

/// The judgement's one visible trace: a `route_suggestion` card handed to the
/// author, threaded to their message. Idempotent on the card's `message_id`
/// (`route:<row id>`), so one human message never carries two cards.
pub async fn write_card(
    port: u16,
    context: &RouteContext,
    req: &RouteRequest,
    target: &str,
    why: &str,
) -> Result<(), String> {
    let Some(label) = context.label_of(target) else {
        return Err("verdict target is not a candidate".to_string());
    };
    chat_client::append_message(
        port,
        &req.chat_session_id,
        &AppendMessage {
            from: chat_kinds::ROUTE_PLATFORM_SENDER.to_string(),
            to: req.author.clone(),
            kind: "system_notice".to_string(),
            body: String::new(),
            meta: serde_json::json!({
                "message_id": chat_kinds::route_card_message_id(&req.row_id),
                "notice_type": chat_kinds::ROUTE_SUGGESTION,
                "in_reply_to": req.row_id,
                "options": [{ "agent_instance_id": target, "label": label }],
                "allow_new_task": false,
                "why": why,
            }),
            attachment_ids: Vec::new(),
        },
    )
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_is_read_only_when_the_provider_itemised_it() {
        assert_eq!(usage_of(&serde_json::json!({"usage": {"prompt_tokens": 120, "completion_tokens": 7}})), Some((120, 7)));
        // ADR-137 D12 / ADR-027: no usage block, or a non-numeric one, is a
        // miss — never a fabricated zero.
        assert_eq!(usage_of(&serde_json::json!({"choices": []})), None);
        assert_eq!(usage_of(&serde_json::json!({"usage": {"prompt_tokens": "120"}})), None);
    }

    #[test]
    fn a_session_gets_one_slot_and_six_calls_a_minute() {
        let state = GroupRouteState::default();
        assert!(state.admit("s1").is_ok());
        assert_eq!(state.admit("s1").unwrap_err(), "in_flight", "one in flight");
        assert!(state.admit("s2").is_ok(), "another session is not blocked");
        state.release("s1");
        for _ in 1..SESSION_CALLS_PER_MINUTE {
            assert!(state.admit("s1").is_ok());
            state.release("s1");
        }
        assert_eq!(state.admit("s1").unwrap_err(), "rate_limited");
        // A refused admission leaves no slot behind.
        assert!(state.admit("s1").unwrap_err() == "rate_limited");
    }
}
