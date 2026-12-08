//! Node configuration facade.
//!
//! S1: the data model moved to [`crate::model::config`]; the
//! directory-layout filesystem work moved to
//! [`crate::middleware::common::store::layout`]. Re-exported so every
//! `crate::config::*` path keeps resolving.

pub use crate::model::config::{resolve_home, system_hostname, NodeConfig};
