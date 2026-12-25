//! Driver registry keyed by [`TransportKind`].

use crate::driver::acp::AcpDriver;
use crate::driver::stub::StubDriver;
use crate::driver::traits::SharedDriver;
use crate::error::{ExtRuntimeError, Result};
use crate::profile::manifest::TransportKind;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
pub struct DriverRegistry {
    drivers: Arc<HashMap<TransportKind, SharedDriver>>,
}

impl DriverRegistry {
    /// Default v0 registry: ACP (with fake sentinel) + stubs for the other three kinds.
    pub fn v0() -> Self {
        let mut drivers = HashMap::new();
        drivers.insert(TransportKind::Acp, AcpDriver::shared());
        drivers.insert(
            TransportKind::CodexAppServer,
            StubDriver::shared(TransportKind::CodexAppServer),
        );
        drivers.insert(
            TransportKind::ClaudeStreamJson,
            StubDriver::shared(TransportKind::ClaudeStreamJson),
        );
        drivers.insert(TransportKind::PiRpc, StubDriver::shared(TransportKind::PiRpc));
        Self {
            drivers: Arc::new(drivers),
        }
    }

    pub fn get(&self, kind: TransportKind) -> Result<SharedDriver> {
        self.drivers
            .get(&kind)
            .cloned()
            .ok_or_else(|| ExtRuntimeError::UnsupportedTransport(kind.to_string()))
    }

    pub fn registered_kinds(&self) -> Vec<TransportKind> {
        let mut kinds: Vec<_> = self.drivers.keys().copied().collect();
        kinds.sort_by_key(|k| k.as_str());
        kinds
    }
}
