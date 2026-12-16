//! Platform-aware ONNX Runtime execution-provider selection.
//!
//! Compile-time Cargo features decide which EP *APIs* are linked:
//! `cuda`, `directml`, `coreml`. Runtime then picks the highest-capability
//! EP that actually registers on this machine, with soft-fail fallback to
//! CPU so embed never fails to start for lack of a GPU.
//!
//! Preference order (first successful register wins as primary):
//!   CUDA → DirectML → CoreML → CPU
//!
//! Override with env `ACOWORK_EMBED_EP`:
//!   `auto` (default) | `cpu` | `cuda` | `directml` | `coreml`

use ort::ep::{self, ExecutionProviderDispatch};
use ort::session::builder::SessionBuilder;

#[cfg(any(feature = "cuda", feature = "directml", feature = "coreml"))]
use ort::ep::ExecutionProvider;

/// Env var that forces a specific EP (or `auto`).
pub const EP_ENV: &str = "ACOWORK_EMBED_EP";

/// Human-readable name of the EP that was selected as primary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectedEp {
    Cuda,
    DirectMl,
    CoreMl,
    Cpu,
}

impl SelectedEp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cuda => "CUDA",
            Self::DirectMl => "DirectML",
            Self::CoreMl => "CoreML",
            Self::Cpu => "CPU",
        }
    }
}

impl std::fmt::Display for SelectedEp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EpPreference {
    Auto,
    Force(SelectedEp),
}

fn parse_preference() -> EpPreference {
    match std::env::var(EP_ENV) {
        Ok(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => EpPreference::Auto,
            "cpu" => EpPreference::Force(SelectedEp::Cpu),
            "cuda" => EpPreference::Force(SelectedEp::Cuda),
            "directml" | "dml" => EpPreference::Force(SelectedEp::DirectMl),
            "coreml" => EpPreference::Force(SelectedEp::CoreMl),
            other => {
                tracing::warn!(
                    env = EP_ENV,
                    value = %other,
                    "Unknown ACOWORK_EMBED_EP value; using auto"
                );
                EpPreference::Auto
            }
        },
        Err(_) => EpPreference::Auto,
    }
}

struct Candidate {
    kind: SelectedEp,
    dispatch: ExecutionProviderDispatch,
}

#[cfg(any(feature = "cuda", feature = "directml", feature = "coreml"))]
fn wants(pref: EpPreference, kind: SelectedEp) -> bool {
    match pref {
        EpPreference::Auto => true,
        EpPreference::Force(forced) => forced == kind,
    }
}

#[cfg(any(feature = "cuda", feature = "directml", feature = "coreml"))]
fn push_if_available(
    out: &mut Vec<Candidate>,
    pref: EpPreference,
    kind: SelectedEp,
    available: Result<bool, ort::Error>,
    build: impl FnOnce() -> ExecutionProviderDispatch,
) {
    if !wants(pref, kind) {
        return;
    }
    match available {
        Ok(true) => out.push(Candidate {
            kind,
            dispatch: build(),
        }),
        Ok(false) => tracing::debug!(
            ep = %kind,
            "EP compiled into ort crate but not present in this ORT binary"
        ),
        Err(e) => tracing::warn!(ep = %kind, error = %e, "is_available() failed"),
    }
}

fn candidates_for(pref: EpPreference) -> Vec<Candidate> {
    // The annotation is load-bearing in the CPU-only build: every
    // `push_if_available` call is `cfg`-ed out there, so `out` would otherwise
    // stay an unresolved type variable at the `any(|c| c.kind == …)` below.
    let mut out: Vec<Candidate> = Vec::new();

    // CUDA — NVIDIA only; soft-fail when toolkit/driver missing.
    #[cfg(feature = "cuda")]
    push_if_available(
        &mut out,
        pref,
        SelectedEp::Cuda,
        ep::CUDA::is_available(),
        || ep::CUDA::default().build(),
    );
    #[cfg(not(feature = "cuda"))]
    if matches!(pref, EpPreference::Force(SelectedEp::Cuda)) {
        tracing::warn!("ACOWORK_EMBED_EP=cuda but embed was built without the `cuda` feature");
    }

    // DirectML — Windows DX12 (NVIDIA / AMD / Intel), no CUDA install needed.
    #[cfg(feature = "directml")]
    push_if_available(
        &mut out,
        pref,
        SelectedEp::DirectMl,
        ep::DirectML::is_available(),
        || ep::DirectML::default().build(),
    );
    #[cfg(not(feature = "directml"))]
    if matches!(pref, EpPreference::Force(SelectedEp::DirectMl)) {
        tracing::warn!(
            "ACOWORK_EMBED_EP=directml but embed was built without the `directml` feature"
        );
    }

    // CoreML — Apple Silicon / macOS Neural Engine + GPU.
    #[cfg(feature = "coreml")]
    push_if_available(
        &mut out,
        pref,
        SelectedEp::CoreMl,
        ep::CoreML::is_available(),
        || ep::CoreML::default().build(),
    );
    #[cfg(not(feature = "coreml"))]
    if matches!(pref, EpPreference::Force(SelectedEp::CoreMl)) {
        tracing::warn!("ACOWORK_EMBED_EP=coreml but embed was built without the `coreml` feature");
    }

    // Always end with CPU so GPU soft-fail still leaves an explicit provider,
    // and unsupported nodes can fall through to CPU inside a mixed session.
    if !out.iter().any(|c| c.kind == SelectedEp::Cpu) {
        out.push(Candidate {
            kind: SelectedEp::Cpu,
            dispatch: ep::CPU::default().build(),
        });
    }

    out
}

/// Register preferred execution providers on the session builder.
///
/// Returns the primary EP that registered successfully. Soft-fails individual
/// EPs so a missing CUDA/DirectML/CoreML dependency never aborts model load.
pub fn apply_execution_providers(builder: &mut SessionBuilder) -> Result<SelectedEp, ort::Error> {
    let pref = parse_preference();
    let candidates = candidates_for(pref);

    tracing::info!(
        preference = ?pref,
        compiled = %compiled_ep_summary(),
        candidates = %candidates
            .iter()
            .map(|c| c.kind.as_str())
            .collect::<Vec<_>>()
            .join(","),
        "Selecting ONNX execution providers"
    );

    let mut primary = SelectedEp::Cpu;
    let mut any_ok = false;

    for candidate in &candidates {
        match candidate.dispatch.register(builder) {
            Ok(()) => {
                tracing::info!(ep = %candidate.kind, "Registered ONNX execution provider");
                if !any_ok {
                    primary = candidate.kind;
                    any_ok = true;
                }
            }
            Err(e) => {
                tracing::warn!(
                    ep = %candidate.kind,
                    error = %e,
                    "Failed to register ONNX execution provider; trying next"
                );
            }
        }
    }

    if !any_ok {
        // Should be unreachable when CPU is in the list, but keep a safe log.
        tracing::warn!("No execution provider registered; ORT will use its default CPU path");
        primary = SelectedEp::Cpu;
    }

    tracing::info!(ep = %primary, "ONNX primary execution provider selected");
    Ok(primary)
}

/// Compile-time feature summary for logs / health.
pub fn compiled_ep_summary() -> String {
    let mut parts = Vec::new();
    if cfg!(feature = "cuda") {
        parts.push("cuda");
    }
    if cfg!(feature = "directml") {
        parts.push("directml");
    }
    if cfg!(feature = "coreml") {
        parts.push("coreml");
    }
    if parts.is_empty() {
        "cpu".to_string()
    } else {
        parts.join("+")
    }
}
