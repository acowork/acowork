//! Thin [`ShellRiskService`]: same file contract the HTTP handler used.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use crate::middleware::domain::security::shell_risk::ShellRiskRules;
use crate::service::shell_risk::{ShellRiskError, ShellRiskService, ShellRiskView};

pub struct RuntimeShellRiskService {
    work_dir: PathBuf,
    rules: Arc<RwLock<ShellRiskRules>>,
}

impl RuntimeShellRiskService {
    pub fn new(work_dir: PathBuf, rules: Arc<RwLock<ShellRiskRules>>) -> Self {
        Self { work_dir, rules }
    }
}

#[async_trait::async_trait]
impl ShellRiskService for RuntimeShellRiskService {
    async fn read(&self, instance_id: &str) -> ShellRiskView {
        let config_dir = self.work_dir.join("config");
        let path = config_dir.join("shell_risk_rules.toml");
        let id = instance_id;
        tracing::info!(instance_id = %instance_id, path = %path.display(), "GET /agents/{id}/shell-risk-rules");

        let build_rev = format!(
            "runtime-{}-{}",
            env!("CARGO_PKG_VERSION"),
            chrono::Utc::now().format("%Y%m%d"),
        );

        let (content, has_user_override) = if path.exists() {
            match std::fs::read_to_string(&path) {
                Ok(c) => (c, true),
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "Failed to read shell risk rules");
                    let template = crate::middleware::domain::security::shell_risk::generate_user_rules_toml(&build_rev)
                        .unwrap_or_else(|err| {
                            tracing::error!(error = %err, "generate_user_rules_toml failed; falling back to embedded raw");
                            ShellRiskRules::embedded_defaults().to_string()
                        });
                    (template, false)
                }
            }
        } else {
            let template = match crate::middleware::domain::security::shell_risk::generate_user_rules_toml(&build_rev) {
                Ok(s) => s,
                Err(err) => {
                    tracing::error!(error = %err, "generate_user_rules_toml failed; falling back to embedded raw");
                    ShellRiskRules::embedded_defaults().to_string()
                }
            };
            if let Err(e) = std::fs::create_dir_all(&config_dir) {
                tracing::warn!(path = %config_dir.display(), error = %e, "Failed to create config dir; serving template without persisting");
            } else if let Err(e) = std::fs::write(&path, &template) {
                tracing::warn!(path = %path.display(), error = %e, "Failed to materialize user rules template; will retry on PUT");
            } else {
                tracing::info!(path = %path.display(), bytes = template.len(), "Materialized shell risk rules user template on first GET");
            }
            (template, true)
        };
        ShellRiskView {
            content,
            has_user_override,
        }
    }

    async fn write(&self, content: &str) -> Result<(), ShellRiskError> {
        let parsed = toml::from_str::<ShellRiskRules>(content)
            .map_err(|e| ShellRiskError::Parse(e.to_string()))?;
        let config_dir = self.work_dir.join("config");
        std::fs::create_dir_all(&config_dir)
            .map_err(|e| ShellRiskError::Io(format!("Failed to create config dir: {e}")))?;
        let path = config_dir.join("shell_risk_rules.toml");
        std::fs::write(&path, content)
            .map_err(|e| ShellRiskError::Io(format!("Failed to write rules: {e}")))?;
        let rule_count = parsed.rules.len();
        let mut guard = self.rules.write().unwrap_or_else(|e| e.into_inner());
        *guard = parsed;
        tracing::info!(path = %path.display(), rule_count, "Wrote shell risk rules user override");
        Ok(())
    }
}
