//! Shell risk rule file (`GET|PUT /agents/{id}/shell-risk-rules`).
//!
//! Disk read/write and the in-memory rule cache update live here. The HTTP
//! adapter only checks the instance id and renders JSON.

#[derive(Debug)]
pub struct ShellRiskView {
    pub content: String,
    pub has_user_override: bool,
}

#[derive(Debug)]
pub enum ShellRiskError {
    Parse(String),
    Io(String),
}

#[async_trait::async_trait]
pub trait ShellRiskService: Send + Sync {
    async fn read(&self, instance_id: &str) -> ShellRiskView;

    async fn write(&self, content: &str) -> Result<(), ShellRiskError>;
}
