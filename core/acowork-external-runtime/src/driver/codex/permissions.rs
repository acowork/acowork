//! Map Host [`SessionRequest`] → Codex thread/turn permission fields.

use crate::driver::traits::SessionRequest;
use serde_json::{json, Value};

/// Build `thread/start` / `turn/start` permission overlay.
pub fn permission_params(req: &SessionRequest) -> Value {
    if req.full_access {
        return json!({
            "approvalPolicy": "never",
            "sandboxPolicy": { "type": "dangerFullAccess" },
        });
    }
    match req.workspace_access.as_str() {
        "read-only" => json!({
            "approvalPolicy": "on-request",
            "sandboxPolicy": { "type": "readOnly" },
            "approvalsReviewer": "user",
        }),
        _ => json!({
            "approvalPolicy": "on-request",
            "sandboxPolicy": { "type": "workspaceWrite" },
            "approvalsReviewer": "user",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn full_access_bypasses_approvals() {
        let req = SessionRequest {
            workspace: PathBuf::from("."),
            full_access: true,
            workspace_access: "read-write".into(),
            model: None,
            resume_session_id: None,
            host_session_id: None,
            mcp_servers: Vec::new(),
        };
        let p = permission_params(&req);
        assert_eq!(p["approvalPolicy"], "never");
    }
}
