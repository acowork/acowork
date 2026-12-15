//! Memory capability module — episode distillation and compaction.
//!
//! Runtime-side orchestration over conversation history (ADR-011). The
//! memory *service* lives in `acowork-memory` and is reached through the
//! injected memory MCP, never by importing that crate here (design 28 §5.3).

pub mod episode_distill;
