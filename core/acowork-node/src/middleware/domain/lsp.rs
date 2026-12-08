//! [`LspService`] over the node's registry (ADR-091 §5.5).
//!
//! The rules that matter here are ordering rules, and they are the reason
//! this is a module rather than eight handlers:
//!
//! - the in-flight install mark is memory-only (D10) and the script run
//!   happens strictly **outside** the registry lock (§5.4);
//! - a record that could not be written releases the mark again, or the
//!   key would be locked out of every later install attempt;
//! - a successful install converges through a forced probe, never a relay
//!   restart (§5.10) — the editor's LSP WebSocket survives it.

use std::sync::Arc;

use acowork_core::lsp::{
    LSP_REGISTRY_VERSION, LspInstallState, LspRuntimeEntry, LspServerEntry, LspServersConfig,
};
use async_trait::async_trait;

use crate::middleware::domain::lsp_registry::SharedLspRegistry;
use crate::model::lsp_registry::RegistryError;
use crate::middleware::common::install_script::{
    find_install_script, load_install_script, run_install_script, script_filename,
};
use crate::middleware::common::relay_seams::{ConvergeTrigger, RelayRestart};
use crate::service::lsp::{
    InstallOutcome, InstallStatus, LspError, LspService, MutationOutcome, RegistryView, ScriptView,
};

/// The node's LSP capability.
pub struct NodeLspService {
    registry: SharedLspRegistry,
    restart: Arc<dyn RelayRestart>,
    converge: Arc<dyn ConvergeTrigger>,
}

impl NodeLspService {
    pub fn new(
        registry: SharedLspRegistry,
        restart: Arc<dyn RelayRestart>,
        converge: Arc<dyn ConvergeTrigger>,
    ) -> Self {
        Self { registry, restart, converge }
    }

    /// Resolve the script file name a key's `install_script` stem names.
    fn script_filename(entry: Option<&LspRuntimeEntry>, name: &str) -> Result<String, LspError> {
        let stem = entry
            .and_then(|e| e.metadata.install_script.as_deref())
            .ok_or_else(|| LspError::NoInstallScript(name.to_string()))?;
        script_filename(stem).map_err(LspError::InvalidScriptName)
    }

    /// A mutation answer: ask for the restart first, then report the entry
    /// as it is now persisted.
    async fn mutation(
        &self,
        name: &str,
        restart: bool,
        reason: &'static str,
    ) -> MutationOutcome {
        let will_restart = if restart { self.restart.request(reason) } else { false };
        MutationOutcome {
            ok: true,
            will_restart,
            server: self.registry.get(name).await,
        }
    }
}

#[async_trait]
impl LspService for NodeLspService {
    async fn list(&self) -> RegistryView {
        let snapshot = self.registry.snapshot().await;
        let installing = self.registry.installing_names().await;
        if self.registry.converge_stale().await {
            // §5.8 trigger (c): non-forced, so the relay may answer from its
            // own TTL cache. Never awaited — a full probe is seconds.
            self.converge.spawn(false, "stale-read");
        }
        RegistryView {
            version: LSP_REGISTRY_VERSION,
            servers: snapshot.servers,
            conflicts: snapshot.conflicts,
            installing,
        }
    }

    async fn presets(&self) -> LspServersConfig {
        self.registry.presets().await
    }

    async fn script(&self, name: &str) -> Result<ScriptView, LspError> {
        let entry = self.registry.get(name).await;
        let filename = Self::script_filename(entry.as_ref(), name)?;
        let asset_dir = self.registry.asset_dir();
        let (path, content) = load_install_script(asset_dir.as_deref(), &filename)
            .ok_or_else(|| LspError::ScriptNotFound(filename.clone()))?;
        let platform = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_string();
        Ok(ScriptView {
            name: name.to_string(),
            filename,
            path: path.display().to_string(),
            platform,
            script: content,
        })
    }

    async fn add_custom(
        &self,
        name: &str,
        metadata: LspServerEntry,
    ) -> Result<MutationOutcome, LspError> {
        self.registry.add_custom(name, metadata).await?;
        Ok(self.mutation(name, true, "custom-server-added").await)
    }

    async fn update(
        &self,
        name: &str,
        metadata: LspServerEntry,
    ) -> Result<MutationOutcome, LspError> {
        let server = self.registry.update(name, metadata).await?;
        Ok(MutationOutcome {
            ok: true,
            will_restart: self.restart.request("server-instance-changed"),
            server: Some(server),
        })
    }

    async fn delete(&self, name: &str) -> Result<MutationOutcome, LspError> {
        self.registry.delete(name).await?;
        Ok(self.mutation(name, true, "custom-server-removed").await)
    }

    async fn install(&self, name: &str) -> Result<InstallOutcome, LspError> {
        let entry = self
            .registry
            .get(name)
            .await
            .ok_or_else(|| RegistryError::NotFound(name.to_string()))?;
        let filename = Self::script_filename(Some(&entry), name)?;
        let asset_dir = self.registry.asset_dir();
        let path = find_install_script(asset_dir.as_deref(), &filename)
            .ok_or_else(|| LspError::ScriptNotFound(filename.clone()))?;

        // D10: memory-only mark; the long part runs outside the lock (§5.4).
        self.registry.begin_install(name).await?;
        tracing::info!(name = %name, script = %path.display(), "Running LSP install script");
        let outcome = run_install_script(&path).await;
        let state_after = if outcome.success {
            LspInstallState::Installed
        } else {
            LspInstallState::Failed
        };
        let stderr = outcome.failure.as_deref().unwrap_or(&outcome.stderr);
        if let Err(e) = self
            .registry
            .finish_install(name, state_after, &outcome.stdout, stderr)
            .await
        {
            // Release the mark: a record that could not be written must not
            // lock the key out of every later install attempt.
            self.registry.abort_install(name).await;
            return Err(e.into());
        }

        // §5.8 trigger (b): a forced probe is also how the new binary becomes
        // visible — the relay refreshes its profile PATH, so no restart.
        self.converge.spawn(true, "post-install");

        // Report what was just written, not what a background convergence
        // might meanwhile decide.
        Ok(InstallOutcome {
            name: name.to_string(),
            success: outcome.success,
            install_state: state_after,
            will_restart: false,
            exit_code: outcome.exit_code,
            stdout: LspRuntimeEntry::truncate_output(&outcome.stdout),
            stderr: LspRuntimeEntry::truncate_output(stderr),
            failure: outcome.failure,
        })
    }

    async fn install_status(&self, name: &str) -> Result<InstallStatus, LspError> {
        let entry = self
            .registry
            .get(name)
            .await
            .ok_or_else(|| RegistryError::NotFound(name.to_string()))?;
        Ok(InstallStatus {
            name: name.to_string(),
            installing: self.registry.is_installing(name).await,
            install_state: entry.install.install_state,
            installed_command: entry.install.installed_command,
            last_install_ms: entry.install.last_install_ms,
            last_check_ms: entry.install.last_check_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use crate::middleware::domain::lsp_registry::{for_tests, test_entry};

    /// Records what the capability asked the sidecar to do, so a test can
    /// assert the §5.10 rule (install converges, never restarts) without a
    /// relay process.
    #[derive(Default)]
    struct Recorder {
        restarts: Mutex<Vec<&'static str>>,
        converges: Mutex<Vec<(bool, &'static str)>>,
    }

    impl RelayRestart for Recorder {
        fn request(&self, reason: &'static str) -> bool {
            self.restarts.lock().unwrap().push(reason);
            true
        }
    }

    impl ConvergeTrigger for Recorder {
        fn spawn(&self, forced: bool, reason: &'static str) {
            self.converges.lock().unwrap().push((forced, reason));
        }
    }

    fn service(home: &std::path::Path) -> (NodeLspService, Arc<Recorder>) {
        let recorder = Arc::new(Recorder::default());
        (
            NodeLspService::new(
                for_tests(home, Some(home.to_path_buf())),
                recorder.clone(),
                recorder.clone(),
            ),
            recorder,
        )
    }

    /// §5.8 trigger (c): a read with no converged state starts a NON-forced
    /// pass, and the answer does not wait for it.
    #[tokio::test]
    async fn a_stale_read_asks_for_a_background_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let (svc, recorder) = service(tmp.path());
        let view = svc.list().await;
        assert!(view.servers.is_empty());
        assert_eq!(*recorder.converges.lock().unwrap(), vec![(false, "stale-read")]);
        assert!(recorder.restarts.lock().unwrap().is_empty());
    }

    /// §5.10: a successful install must NOT restart the relay — the forced
    /// probe is what makes the new binary visible, and it keeps the editors'
    /// LSP WebSockets alive.
    #[tokio::test]
    async fn a_successful_install_converges_without_restarting() {
        let tmp = tempfile::tempdir().unwrap();
        let (svc, recorder) = service(tmp.path());

        // A script that only prints: the install path is under test, not npm.
        let dir = tmp.path().join("lsp_install");
        std::fs::create_dir_all(&dir).unwrap();
        let (filename, body) = if cfg!(windows) {
            ("fixture.ps1", "Write-Output 'installed'\n")
        } else {
            ("fixture.sh", "#!/bin/sh\necho installed\n")
        };
        std::fs::write(dir.join(filename), body).unwrap();

        let mut entry = test_entry(&["fixture-bin"]);
        entry.install_script = Some("fixture".to_string());
        svc.add_custom("fixture", entry).await.unwrap();
        recorder.restarts.lock().unwrap().clear();
        recorder.converges.lock().unwrap().clear();

        let outcome = svc.install("fixture").await.unwrap();
        assert!(outcome.success, "{outcome:?}");
        assert_eq!(outcome.install_state, LspInstallState::Installed);
        assert!(!outcome.will_restart);
        assert!(recorder.restarts.lock().unwrap().is_empty(), "install must not restart");
        assert_eq!(*recorder.converges.lock().unwrap(), vec![(true, "post-install")]);

        // The mark is released and the state is persisted.
        let status = svc.install_status("fixture").await.unwrap();
        assert!(!status.installing);
        assert_eq!(status.install_state, LspInstallState::Installed);
    }

    /// A key with no script is refused before anything is marked in flight.
    #[tokio::test]
    async fn an_install_without_a_script_marks_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (svc, _) = service(tmp.path());
        let mut entry = test_entry(&["ghost-bin"]);
        entry.install_script = None;
        svc.add_custom("ghost", entry).await.unwrap();

        assert!(matches!(
            svc.install("ghost").await,
            Err(LspError::NoInstallScript(_))
        ));
        assert!(!svc.install_status("ghost").await.unwrap().installing);
    }

    /// The script preview and the install path resolve the same file name,
    /// so the UI cannot show one script and run another (D14).
    #[tokio::test]
    async fn the_preview_shows_the_script_that_would_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (svc, _) = service(tmp.path());
        let dir = tmp.path().join("lsp_install");
        std::fs::create_dir_all(&dir).unwrap();
        let filename = if cfg!(windows) { "fixture.ps1" } else { "fixture.sh" };
        std::fs::write(dir.join(filename), "echo hi\n").unwrap();

        let mut entry = test_entry(&["fixture-bin"]);
        entry.install_script = Some("fixture".to_string());
        svc.add_custom("fixture", entry).await.unwrap();

        let view = svc.script("fixture").await.unwrap();
        assert_eq!(view.filename, filename);
        assert!(view.path.replace('\\', "/").ends_with(&format!("lsp_install/{filename}")));
        assert_eq!(view.script, "echo hi\n");
    }
}
