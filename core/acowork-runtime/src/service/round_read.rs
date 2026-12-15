//! Round projection reads (`GET /sessions/{sid}/rounds`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::middleware::domain::conversation::rounds::{RoundProjection, RoundRecord};

pub trait RoundReadService: Send + Sync {
    fn rounds_path(&self, conversations_dir: &Path, session_id: &str) -> PathBuf;

    fn fold(
        &self,
        rounds: &Path,
        jsonl: &Path,
    ) -> crate::model::error::Result<BTreeMap<String, RoundRecord>>;

    fn project(
        &self,
        jsonl: &Path,
        rec: &RoundRecord,
    ) -> crate::model::error::Result<Option<RoundProjection>>;

    /// Same predicate the HTTP path used: addressable, with headroom past
    /// [`crate::middleware::domain::conversation::rounds::ROUND_ID_MAX_BYTES`].
    fn acceptable_id(&self, id: &str) -> bool;
}
