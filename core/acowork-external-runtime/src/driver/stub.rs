//! Stub drivers for transports frozen in the v0 enum but not yet production-ready.

use crate::driver::traits::{
    InstallState, ProcessHandle, SessionRequest, SharedDriver, TransportDriver, VendorSession,
};
use crate::error::{ExtRuntimeError, Result};
use crate::profile::manifest::TransportKind;
use crate::profile::EngineProfile;
use async_trait::async_trait;
use std::sync::Arc;

pub struct StubDriver {
    kind: TransportKind,
}

impl StubDriver {
    pub fn new(kind: TransportKind) -> Self {
        Self { kind }
    }

    pub fn shared(kind: TransportKind) -> SharedDriver {
        Arc::new(Self::new(kind))
    }
}

#[async_trait]
impl TransportDriver for StubDriver {
    fn id(&self) -> TransportKind {
        self.kind
    }

    async fn detect(&self, _profile: &EngineProfile) -> Result<InstallState> {
        Ok(InstallState::Missing)
    }

    async fn acquire(
        &self,
        profile: &EngineProfile,
        _req: &SessionRequest,
    ) -> Result<ProcessHandle> {
        Err(ExtRuntimeError::DriverNotReady(format!(
            "transport `{}` for profile `{}` is a v0 stub — interface frozen, implementation in v1",
            self.kind,
            profile.manifest.id
        )))
    }

    async fn open(&self, _handle: ProcessHandle) -> Result<Box<dyn VendorSession>> {
        Err(ExtRuntimeError::DriverNotReady(format!(
            "transport `{}` open is stubbed",
            self.kind
        )))
    }
}
