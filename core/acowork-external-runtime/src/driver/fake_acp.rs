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
    cancelled: bool,
}

#[async_trait]
impl VendorSession for FakeSession {
    async fn start_turn(&mut self, input: &str) -> Result<BoxStream<'static, Result<VendorEvent>>> {
        if self.cancelled {
            return Err(ExtRuntimeError::Session("session cancelled".into()));
        }
        let reply = format!("echo:{input}");
        let events = vec![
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
                context_used: Some(8),
                context_size: Some(128_000),
                cache_read_tokens: None,
                cache_write_tokens: None,
            }),
            Ok(VendorEvent::TurnEnd),
        ];
        Ok(stream::iter(events).boxed())
    }

    async fn cancel(&mut self) -> Result<()> {
        self.cancelled = true;
        Ok(())
    }

    async fn set_option(&mut self, key: &str, _value: &str) -> Result<()> {
        Err(ExtRuntimeError::UnsupportedOption(key.into()))
    }

    async fn dispose(&mut self) -> Result<()> {
        Ok(())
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
        _req: &SessionRequest,
    ) -> Result<ProcessHandle> {
        if !is_fake_acp_profile(profile) {
            return Err(ExtRuntimeError::DriverNotReady(
                "FakeAcpDriver only serves __acowork_fake_acp__".into(),
            ));
        }
        Ok(ProcessHandle::Fake)
    }

    async fn open(&self, handle: ProcessHandle) -> Result<Box<dyn VendorSession>> {
        match handle {
            ProcessHandle::Fake => Ok(Box::new(FakeSession { cancelled: false })),
            _ => Err(ExtRuntimeError::DriverNotReady(
                "FakeAcpDriver expected Fake handle".into(),
            )),
        }
    }
}
