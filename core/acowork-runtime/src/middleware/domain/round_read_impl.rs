//! Thin [`RoundReadService`] over the round index.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::middleware::domain::rounds::{RoundProjection, RoundRecord};
use crate::service::round_read::RoundReadService;

pub struct RuntimeRoundReadService;

impl RoundReadService for RuntimeRoundReadService {
    fn rounds_path(&self, conversations_dir: &Path, session_id: &str) -> PathBuf {
        crate::middleware::domain::rounds::rounds_path(conversations_dir, session_id)
    }

    fn fold(
        &self,
        rounds: &Path,
        jsonl: &Path,
    ) -> crate::model::error::Result<BTreeMap<String, RoundRecord>> {
        crate::middleware::domain::rounds::fold_or_rebuild(rounds, jsonl)
    }

    fn project(
        &self,
        jsonl: &Path,
        rec: &RoundRecord,
    ) -> crate::model::error::Result<Option<RoundProjection>> {
        crate::middleware::domain::rounds::project(jsonl, rec)
    }

    fn acceptable_id(&self, id: &str) -> bool {
        id.len() <= crate::middleware::domain::rounds::ROUND_ID_MAX_BYTES + 8 && crate::middleware::domain::rounds::is_addressable(id)
    }
}
