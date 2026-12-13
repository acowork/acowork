//! acowork-runtime — Agent Runtime library
//!
//! Unified execution engine for .bot packages.
//!
//! Layering (ADR-132, aligned with acowork-node):
//! `adapter` → `service` ← `middleware/domain` → `middleware/common` → `model`.
//! `startup` is the transitional composition root.
//!
//! Capability modules live under [`middleware::domain`]. Prefer
//! `crate::middleware::domain::…` (or `acowork_runtime::middleware::domain::…`
//! from other crates).

pub mod adapter;
pub mod middleware;
pub mod model;
pub mod service;
pub mod startup;
