//! Skills module
//!
//! SKILL.md is the static definition layer of the Skill dual-layer model.
//! The dynamic experience layer (Grafeo) is Phase 3.
//!
//! A skill can be **shipped** in the `.bot` package or **installed into the
//! instance** by the agent itself (ADR-124 D5); [`merged::load_merged`] is the
//! one read surface that resolves both layers.
//!
//! Reference: docs/design/zh/13-skill-system.md, ADR-124

pub mod merged;
pub mod parser;
pub mod skill_catalog_impl;

pub use merged::{MergedSkillRegistry, SkillLayers, SkillOrigin, load_merged};
pub use parser::{
    PlatformCompat, SkillDefinition, SkillParseError, SkillRegistry, TestedModel, load_skill_md,
    parse_skill_md,
};
