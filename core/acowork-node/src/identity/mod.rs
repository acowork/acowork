//! Node identity facade.
//!
//! S1: the data model moved to [`crate::model::identity`] and the
//! `identity.json` persistence to
//! [`crate::middleware::common::store::identity`] (which defines the
//! inherent load/save methods). This module re-exports the types so
//! every `crate::identity::*` path keeps resolving.

pub use crate::model::identity::{EnrollmentState, NodeIdentity};
