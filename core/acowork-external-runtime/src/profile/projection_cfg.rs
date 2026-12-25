//! Optional `projection.toml` overrides (design 40 §3.5).

use serde::{Deserialize, Serialize};

pub const PROJECTION_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectionConfig {
    #[serde(default = "default_projection_schema")]
    pub schema_version: u32,
    #[serde(default, rename = "map")]
    pub maps: ProjectionMaps,
}

fn default_projection_schema() -> u32 {
    PROJECTION_SCHEMA_VERSION
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectionMaps {
    #[serde(default)]
    pub event: Vec<EventMap>,
    #[serde(default)]
    pub permission: Vec<PermissionMap>,
    #[serde(default)]
    pub tool_name: Vec<ToolNameMap>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventMap {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionMap {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolNameMap {
    pub from: String,
}

impl ProjectionConfig {
    pub fn validate(&self, path_hint: &str) -> Result<(), String> {
        if self.schema_version != PROJECTION_SCHEMA_VERSION {
            return Err(format!(
                "unsupported projection schema_version {} at {path_hint}",
                self.schema_version
            ));
        }
        Ok(())
    }
}
