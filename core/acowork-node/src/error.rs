//! Crate-wide error facade.
//!
//! S1: the definitions moved to [`crate::model::error`]; this module
//! re-exports them so every `crate::error::*` path keeps resolving while
//! call sites migrate.

pub use crate::model::error::{NodeError, Result};
