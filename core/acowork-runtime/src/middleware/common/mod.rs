//! Business-agnostic middleware (ADR-132).
//!
//! Path guards, transport helpers, caches and store adapters that do not
//! encode product rules. May only depend on [`crate::model`].
//!
//! [`util`] was moved here from the crate root in S3 (path-only).

pub mod util;
