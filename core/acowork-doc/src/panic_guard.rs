//! Panic guard — a panic in a handler must not tear down the connection.
//!
//! ## The failure this exists to prevent
//!
//! A panic inside an axum handler unwinds the connection's task. Hyper then
//! closes the socket **without a response**, so the caller sees a transport
//! failure ("MCP server `doc` error during tool call") and no error code, no
//! message, no hint about what went wrong. The service log keeps the panic
//! payload, but the caller — an agent deciding whether to retry — never
//! learns anything.
//!
//! That is exactly how `doc_search` failed while it cut a snippet window
//! with a byte offset that landed inside a multi-byte character: every
//! search that matched a Chinese document looked like the MCP server being
//! down, while a search with zero hits worked fine.
//!
//! ## What this module does
//!
//! It catches the panic at the boundary where a response can still be
//! written, and answers with the surface's own error shape:
//!
//! - the MCP surface answers with a JSON-RPC error (`-32603`), so the caller
//!   gets a code and a message;
//! - the REST surface answers with the standard `{"error": {...}}` envelope
//!   (`500` / `internal_error`).
//!
//! The panic itself is still logged by the global panic hook
//! (`acowork_core::logging::install_panic_hook`), so the service log keeps
//! the payload and the stack — the guard only makes sure the **caller** is
//! not left in the dark.
//!
//! ## Scope
//!
//! The guard catches panics that unwind through the guarded future. A panic
//! inside a **spawned** task (`tokio::spawn`) does not unwind through it —
//! that task simply dies, and its `JoinError` is the caller's to handle.

use std::any::Any;
use std::future::Future;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures_util::FutureExt;

use crate::api::ApiError;
use crate::error::DocError;

/// Extract a human-readable message from a panic payload.
///
/// `panic!("…")` with a literal yields `&str`; with a format string it
/// yields `String`; anything else (e.g. `panic_any`) has no message.
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Run `fut`; on a panic, hand the message to the caller instead of
/// unwinding.
///
/// The returned `Err` carries the panic message so each surface can render
/// it in its own error shape.
pub async fn catch_panic<F, R>(fut: F) -> Result<R, String>
where
    F: Future<Output = R>,
{
    match std::panic::AssertUnwindSafe(fut).catch_unwind().await {
        Ok(v) => Ok(v),
        Err(payload) => Err(panic_message(&*payload)),
    }
}

/// REST middleware: answer a panicking handler with the standard error
/// envelope instead of dropping the connection.
pub async fn rest_guard(req: Request, next: Next) -> Response {
    match catch_panic(next.run(req)).await {
        Ok(resp) => resp,
        Err(msg) => {
            tracing::error!(
                panic = %msg,
                "REST request panicked — answered with the standard error envelope"
            );
            ApiError(DocError::Internal(msg)).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    #[tokio::test]
    async fn catch_panic_passes_a_normal_result_through() {
        let out = catch_panic(async { 42 }).await;
        assert_eq!(out, Ok(42));
    }

    #[tokio::test]
    async fn catch_panic_reports_the_panic_message() {
        let out = catch_panic(async { panic!("boom") }).await;
        assert_eq!(out, Err("boom".to_string()));
    }

    #[tokio::test]
    async fn catch_panic_reports_an_unknown_payload() {
        let out = catch_panic(async {
            std::panic::panic_any(42u32);
        })
        .await;
        assert_eq!(out, Err("unknown panic".to_string()));
    }

    /// The REST surface must answer a panicking handler with the standard
    /// envelope — a dropped connection is what this whole module is about.
    #[tokio::test]
    async fn rest_guard_answers_a_panicking_handler() {
        async fn boom() -> axum::response::Response {
            panic!("boom")
        }
        let app = Router::new()
            .route("/boom", get(boom))
            .layer(axum::middleware::from_fn(rest_guard));
        let resp = app
            .oneshot(Request::builder().uri("/boom").body(Body::empty()).unwrap())
            .await
            .expect("a response, not a dropped connection");
        assert_eq!(resp.status(), 500);
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["error"]["code"], "internal_error");
    }

    #[tokio::test]
    async fn rest_guard_passes_a_normal_response_through() {
        let app = Router::new()
            .route("/ok", get(|| async { "fine" }))
            .layer(axum::middleware::from_fn(rest_guard));
        let resp = app
            .oneshot(Request::builder().uri("/ok").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }
}
