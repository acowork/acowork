//! Claude CLI argv for stream-json MVP (SDK-equivalent flags).

use crate::driver::traits::SessionRequest;
use crate::profile::EngineProfile;

/// Resolve permission-mode string from profile `mode_map` + Host request.
pub fn permission_mode(profile: &EngineProfile, req: &SessionRequest) -> String {
    let map = &profile.manifest.permissions.mode_map;
    if req.full_access {
        return map
            .get("full_access")
            .cloned()
            .unwrap_or_else(|| "bypassPermissions".into());
    }
    match req.workspace_access.as_str() {
        "read-only" => map
            .get("ask")
            .cloned()
            .unwrap_or_else(|| "default".into()),
        _ => map
            .get("auto")
            .or_else(|| map.get("accept_edits"))
            .cloned()
            .unwrap_or_else(|| "acceptEdits".into()),
    }
}

/// Build launch argv owned by the Driver (Profile `args` stay empty for Claude).
pub fn build_launch_args(profile: &EngineProfile, req: &SessionRequest) -> Vec<String> {
    let mode = permission_mode(profile, req);
    let mut args = vec![
        "--print".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--permission-mode".into(),
        mode.clone(),
    ];
    if req.full_access || mode == "bypassPermissions" {
        args.push("--dangerously-skip-permissions".into());
    }
    if let Some(model) = &req.model
        && !model.is_empty()
    {
        args.push("--model".into());
        args.push(model.clone());
    }
    if let Some(resume) = req
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--resume".into());
        args.push(resume.to_string());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::loader::load_profile_dir;
    use std::path::PathBuf;

    fn load_claude() -> crate::profile::EngineProfile {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("engines/claude");
        load_profile_dir(&dir).expect("claude profile")
    }

    #[test]
    fn full_access_uses_bypass() {
        let profile = load_claude();
        let req = SessionRequest {
            workspace: PathBuf::from("."),
            full_access: true,
            workspace_access: "read-write".into(),
            model: None,
            resume_session_id: None,
            host_session_id: None,
            mcp_servers: Vec::new(),
        };
        assert_eq!(permission_mode(&profile, &req), "bypassPermissions");
        let args = build_launch_args(&profile, &req);
        assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "bypassPermissions"]));
    }

    #[test]
    fn ask_maps_to_default() {
        let profile = load_claude();
        let req = SessionRequest {
            workspace: PathBuf::from("."),
            full_access: false,
            workspace_access: "read-only".into(),
            model: None,
            resume_session_id: None,
            host_session_id: None,
            mcp_servers: Vec::new(),
        };
        assert_eq!(permission_mode(&profile, &req), "default");
    }

    #[test]
    fn resume_appends_flag() {
        let profile = load_claude();
        let req = SessionRequest {
            workspace: PathBuf::from("."),
            full_access: false,
            workspace_access: "read-write".into(),
            model: None,
            resume_session_id: Some("sess-abc".into()),
            host_session_id: None,
            mcp_servers: Vec::new(),
        };
        let args = build_launch_args(&profile, &req);
        assert!(
            args.windows(2).any(|w| w == ["--resume", "sess-abc"]),
            "args={args:?}"
        );
    }
}
