//! In-process fake ACP session for conformance (design 40 §7.1).
//!
//! Activated when `launch.command == "__acowork_fake_acp__"`.

use crate::driver::traits::{
    InstallState, ProcessHandle, SessionRequest, TransportDriver, VendorSession,
};
use crate::error::{ExtRuntimeError, Result};
use crate::event::VendorEvent;
use crate::profile::manifest::TransportKind;
use crate::profile::EngineProfile;
use async_trait::async_trait;
use futures_util::stream::{self, BoxStream};
use futures_util::StreamExt;

pub const FAKE_ACP_COMMAND: &str = "__acowork_fake_acp__";

pub fn is_fake_acp_profile(profile: &EngineProfile) -> bool {
    profile.manifest.launch.command == FAKE_ACP_COMMAND
}

struct FakeSession {
    session_id: String,
    /// Turn counter — proves the same lane survived across prompts.
    turn_count: u32,
    cancelled: bool,
    open_notice: Option<(String, String)>,
    /// Injected Host MCP servers (W2.2) — echoed in turn text when > 0.
    mcp_server_count: usize,
}

#[async_trait]
impl VendorSession for FakeSession {
    async fn start_turn(&mut self, input: &str) -> Result<BoxStream<'static, Result<VendorEvent>>> {
        if self.cancelled {
            return Err(ExtRuntimeError::Session("session cancelled".into()));
        }
        self.cancelled = false;
        self.turn_count = self.turn_count.saturating_add(1);
        let reply = format!("echo:{input}|turn:{}|sid:{}", self.turn_count, self.session_id);
        let used = 8u64.saturating_mul(self.turn_count as u64);
        let mut events = vec![
            Ok(VendorEvent::TextDelta {
                text: reply.clone(),
            }),
            Ok(VendorEvent::Named {
                name: "agent_message_chunk".into(),
                payload: serde_json::json!({ "text": " (named)" }),
            }),
            Ok(VendorEvent::ToolCallBegin {
                call_id: "call-1".into(),
                name: "noop".into(),
                input_json: "{}".into(),
            }),
            Ok(VendorEvent::ToolCallEnd {
                call_id: "call-1".into(),
                output_json: "{\"ok\":true}".into(),
            }),
            Ok(VendorEvent::Usage {
                input_tokens: Some(3),
                output_tokens: Some(5),
                context_used: Some(used),
                context_size: Some(128_000),
                cache_read_tokens: None,
                cache_write_tokens: None,
            }),
        ];
        // W2.3: prompt containing "compact" surfaces a Host-visible notice.
        if input.to_ascii_lowercase().contains("compact") {
            events.push(Ok(VendorEvent::SessionNotice {
                code: "vendor_compact".into(),
                message: "Fake ACP compacted context to stay within the window.".into(),
            }));
        }
        if self.mcp_server_count > 0 {
            events.push(Ok(VendorEvent::TextDelta {
                text: format!("|mcp:{}", self.mcp_server_count),
            }));
        }
        events.push(Ok(VendorEvent::TurnEnd));
        Ok(stream::iter(events).boxed())
    }

    async fn cancel(&mut self) -> Result<()> {
        // Mid-turn cancel only — session stays reusable (Host lane).
        self.cancelled = true;
        Ok(())
    }

    async fn set_option(&mut self, key: &str, _value: &str) -> Result<()> {
        Err(ExtRuntimeError::UnsupportedOption(key.into()))
    }

    async fn dispose(&mut self) -> Result<()> {
        Ok(())
    }

    fn provider_session_id(&self) -> Option<String> {
        Some(self.session_id.clone())
    }

    fn take_open_notice(&mut self) -> Option<(String, String)> {
        self.open_notice.take()
    }

    fn current_model(&self) -> Option<String> {
        Some("fake-model".into())
    }

    fn available_models(&self) -> Vec<String> {
        vec!["fake-model".into(), "fake-model-alt".into()]
    }
}

pub struct FakeAcpDriver;

#[async_trait]
impl TransportDriver for FakeAcpDriver {
    fn id(&self) -> TransportKind {
        TransportKind::Acp
    }

    async fn detect(&self, profile: &EngineProfile) -> Result<InstallState> {
        if is_fake_acp_profile(profile) {
            Ok(InstallState::Found)
        } else {
            Ok(InstallState::Missing)
        }
    }

    async fn acquire(
        &self,
        profile: &EngineProfile,
        req: &SessionRequest,
    ) -> Result<ProcessHandle> {
        if !is_fake_acp_profile(profile) {
            return Err(ExtRuntimeError::DriverNotReady(
                "FakeAcpDriver only serves __acowork_fake_acp__".into(),
            ));
        }
        Ok(ProcessHandle::Fake {
            resume_session_id: req.resume_session_id.clone(),
            mcp_server_count: req.mcp_servers.len(),
        })
    }

    async fn open(&self, handle: ProcessHandle) -> Result<Box<dyn VendorSession>> {
        match handle {
            ProcessHandle::Fake {
                resume_session_id,
                mcp_server_count,
            } => {
                let (session_id, open_notice) = match resume_session_id.as_deref() {
                    // Test hook: ids prefixed with `fail-` simulate resume miss.
                    Some(id) if id.starts_with("fail-") => (
                        format!("fake-{}", uuid::Uuid::new_v4()),
                        Some((
                            "resume_fallback".into(),
                            "Could not restore the previous engine session. Started a new session — earlier turns in this chat may not be in the model context.".into(),
                        )),
                    ),
                    Some(id) if !id.is_empty() => (id.to_string(), None),
                    _ => (format!("fake-{}", uuid::Uuid::new_v4()), None),
                };
                Ok(Box::new(FakeSession {
                    session_id,
                    turn_count: 0,
                    cancelled: false,
                    open_notice,
                    mcp_server_count,
                }))
            }
            _ => Err(ExtRuntimeError::DriverNotReady(
                "FakeAcpDriver expected Fake handle".into(),
            )),
        }
    }
}
