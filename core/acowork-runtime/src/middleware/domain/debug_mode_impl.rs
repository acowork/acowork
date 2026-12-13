//! [`DebugModeService`] over the startup DevMode helpers.

use std::sync::Arc;

use crate::service::debug_mode::{DebugModeService, DebugModeToggle};
use crate::startup::debug_enable::{
    disable_debug_mode_and_clear_slot, enable_debug_mode_and_fill_slot, DebugDisableOutcome,
    DebugEnableOutcome,
};

pub struct RuntimeDebugModeService;

fn from_enable(outcome: DebugEnableOutcome) -> DebugModeToggle {
    match outcome {
        DebugEnableOutcome::AlreadyEnabled => DebugModeToggle::Already,
        DebugEnableOutcome::NewlyEnabled => DebugModeToggle::Fresh,
        DebugEnableOutcome::SessionManagerUnavailable => DebugModeToggle::Unavailable,
    }
}

fn from_disable(outcome: DebugDisableOutcome) -> DebugModeToggle {
    match outcome {
        DebugDisableOutcome::AlreadyDisabled => DebugModeToggle::Already,
        DebugDisableOutcome::NewlyDisabled => DebugModeToggle::Fresh,
        DebugDisableOutcome::SessionManagerUnavailable => DebugModeToggle::Unavailable,
    }
}

#[async_trait::async_trait]
impl DebugModeService for RuntimeDebugModeService {
    async fn enable(
        &self,
        debug_service: &Arc<tokio::sync::Mutex<Option<Arc<dyn crate::service::DebugService>>>>,
        mqtt: &crate::adapter::http::server::SharedMqttClientSlot,
        sessions: &crate::adapter::http::server::SharedSessionManagerSlot,
        debug_port: u32,
    ) -> DebugModeToggle {
        from_enable(
            enable_debug_mode_and_fill_slot(debug_service, mqtt, sessions, debug_port).await,
        )
    }

    async fn disable(
        &self,
        debug_service: &Arc<tokio::sync::Mutex<Option<Arc<dyn crate::service::DebugService>>>>,
        sessions: &crate::adapter::http::server::SharedSessionManagerSlot,
    ) -> DebugModeToggle {
        from_disable(disable_debug_mode_and_clear_slot(debug_service, sessions).await)
    }
}
