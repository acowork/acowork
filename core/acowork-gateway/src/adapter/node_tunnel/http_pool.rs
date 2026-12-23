//! Keep-alive HTTP/1.1 connections carried by tunnel streams (ADR-134 §5.4).
//!
//! The tunnel is a **byte pipe**; HTTP semantics belong to a real HTTP client
//! riding on it. hyper's HTTP/1.1 client gives us chunked decoding, trailers,
//! HEAD / 204 / 304 framing and streaming bodies for free — none of which a
//! hand-written response parser on a raw yamux stream would keep correct.
//!
//! One pooled connection = one yamux `STREAM_TAG_HTTP` stream + one keep-alive
//! HTTP/1.1 connection to the Node's `:19900`. Reusing it removes three round
//! trips per proxied request (stream open, Node-side TCP connect, HTTP
//! handshake) and is the reason this module exists at all.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use tokio::sync::Semaphore;
use tokio_util::compat::FuturesAsyncReadCompatExt as _;

use acowork_core::node_tunnel::tuning::{
    MAX_HTTP_IDLE_CONNS_PER_NODE, MAX_HTTP_INFLIGHT_PER_NODE,
};
use acowork_core::relay::STREAM_TAG_HTTP;

use super::registry::TunnelSession;

/// A connection idle longer than this is dropped instead of reused.
const IDLE_TTL: Duration = Duration::from_secs(30);
/// Bound on opening the stream + the HTTP handshake on it.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound on "request sent → response headers received".
pub const RESPONSE_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// Bound on a pooled connection becoming ready to carry the next request.
const READY_TIMEOUT: Duration = Duration::from_secs(5);

type Sender = http1::SendRequest<Full<Bytes>>;

struct IdleConn {
    sender: Sender,
    since: Instant,
}

/// Per-session HTTP/1.1 connection pool.
pub struct HttpPool {
    idle: Mutex<Vec<IdleConn>>,
    inflight: Arc<Semaphore>,
}

impl Default for HttpPool {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpPool {
    pub fn new() -> Self {
        Self {
            idle: Mutex::new(Vec::new()),
            inflight: Arc::new(Semaphore::new(MAX_HTTP_INFLIGHT_PER_NODE)),
        }
    }

    /// Send one request through the session and return the response with a
    /// **streaming** body. The connection returns to the pool when the body
    /// is fully read; a body abandoned mid-flight closes the connection
    /// (an HTTP/1.1 connection with unread bytes is not reusable).
    ///
    /// `build` is called once per attempt because replaying a stale pooled
    /// connection needs a fresh `Request`. Replay is limited to idempotent
    /// methods: a `POST` whose pooled connection died is reported, never
    /// silently sent twice.
    pub async fn send(
        self: &Arc<Self>,
        session: &TunnelSession,
        build: impl Fn() -> Result<Request<Full<Bytes>>, String>,
    ) -> Result<Response<axum::body::Body>, String> {
        let _permit = match self.inflight.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                // Pool at cap — the wait is the metric that says whether a
                // slow proxied request was queueing or slow.
                let queued = Instant::now();
                let permit = self
                    .inflight
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| "tunnel http pool closed".to_string())?;
                session
                    .stats()
                    .http_pool_wait(queued.elapsed().as_millis() as u64);
                permit
            }
        };

        session.stats().http_request();

        for attempt in 0..2 {
            let request = build()?;
            let idempotent = is_idempotent(request.method());
            let (mut sender, reused) = match self.acquire(session, attempt == 0).await {
                Ok(conn) => conn,
                Err(e) => {
                    // Stream-open / HTTP-handshake timeouts used to escape
                    // uncounted, which made the 5 s 502s invisible in the
                    // session's own record.
                    session.stats().http_failure();
                    return Err(e);
                }
            };

            let sent =
                tokio::time::timeout(RESPONSE_HEADER_TIMEOUT, sender.send_request(request)).await;
            match sent {
                Ok(Ok(response)) => {
                    return Ok(repackage(response, sender, self.clone()));
                }
                Ok(Err(e)) => {
                    // A pooled connection the Node closed while it sat in the
                    // pool fails here; that is a normal HTTP/1.1 event, so an
                    // idempotent request is retried once on a fresh stream.
                    if attempt == 0 && reused && idempotent {
                        session.stats().http_replay();
                        continue;
                    }
                    // Connection-level failure: never return this sender.
                    session.stats().http_failure();
                    return Err(format!("tunnel HTTP request failed: {e}"));
                }
                Err(_) => {
                    session.stats().http_failure();
                    return Err(format!(
                        "tunnel HTTP request timed out after {}s",
                        RESPONSE_HEADER_TIMEOUT.as_secs()
                    ));
                }
            }
        }
        Err("tunnel HTTP request failed after a retry".to_string())
    }

    /// Take a usable connection: a healthy pooled one when allowed, otherwise
    /// a fresh stream plus HTTP handshake.
    ///
    /// `sender.ready()` is the only correct liveness check for a pooled
    /// connection — right after a response body ends the driver task has not
    /// yet observed end-of-message, so an `is_ready()` filter would throw
    /// away connections that are perfectly reusable.
    async fn acquire(
        &self,
        session: &TunnelSession,
        allow_pooled: bool,
    ) -> Result<(Sender, bool), String> {
        if allow_pooled {
            while let Some(mut sender) = self.checkout() {
                if tokio::time::timeout(READY_TIMEOUT, sender.ready())
                    .await
                    .map(|r| r.is_ok())
                    .unwrap_or(false)
                {
                    return Ok((sender, true));
                }
            }
        }
        Ok((self.connect(session).await?, false))
    }

    /// Open a fresh yamux stream and hand it to the HTTP/1.1 client.
    async fn connect(&self, session: &TunnelSession) -> Result<Sender, String> {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, session.open_stream(STREAM_TAG_HTTP))
            .await
            .map_err(|_| "opening a tunnel HTTP stream timed out".to_string())?
            .map_err(|e| e.to_string())?;

        session.stats().http_stream_opened();

        // yamux speaks futures-io; hyper wants tokio-io. `compat()` is the
        // bridge, and it is the only conversion in the path.
        let (sender, conn) = tokio::time::timeout(
            CONNECT_TIMEOUT,
            http1::handshake(TokioIo::new(stream.compat())),
        )
        .await
        .map_err(|_| "tunnel HTTP handshake timed out".to_string())?
        .map_err(|e| format!("tunnel HTTP handshake failed: {e}"))?;

        // The connection task owns the stream; it ends when the stream ends.
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::debug!(error = %e, "node-tunnel: HTTP connection closed");
            }
        });

        Ok(sender)
    }

    /// Pop a candidate connection, dropping any that closed or expired.
    fn checkout(&self) -> Option<Sender> {
        let mut idle = self.idle.lock();
        while let Some(conn) = idle.pop() {
            if conn.since.elapsed() <= IDLE_TTL && !conn.sender.is_closed() {
                return Some(conn.sender);
            }
        }
        None
    }

    /// Return a clean connection to the pool (bounded).
    fn recycle(&self, sender: Sender) {
        if sender.is_closed() {
            return;
        }
        let mut idle = self.idle.lock();
        if idle.len() >= MAX_HTTP_IDLE_CONNS_PER_NODE {
            return;
        }
        idle.push(IdleConn {
            sender,
            since: Instant::now(),
        });
    }
}

/// Methods a proxy may safely replay after a stale pooled connection.
fn is_idempotent(method: &hyper::Method) -> bool {
    matches!(
        *method,
        hyper::Method::GET
            | hyper::Method::HEAD
            | hyper::Method::PUT
            | hyper::Method::DELETE
            | hyper::Method::OPTIONS
            | hyper::Method::TRACE
    )
}

/// Wrap hyper's `Incoming` so the owning connection returns to the pool when
/// the body ends. Dropping the body before its end drops the sender too,
/// which closes an HTTP/1.1 connection that still has unread bytes — exactly
/// what must happen.
struct PooledBody {
    inner: Pin<Box<Incoming>>,
    sender: Option<Sender>,
    pool: Arc<HttpPool>,
}

impl HttpBody for PooledBody {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let polled = self.inner.as_mut().poll_frame(cx);
        if let Poll::Ready(None) = &polled
            && let Some(sender) = self.sender.take()
        {
            self.pool.recycle(sender);
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Move status + headers onto a streaming axum response.
fn repackage(
    response: Response<Incoming>,
    sender: Sender,
    pool: Arc<HttpPool>,
) -> Response<axum::body::Body> {
    let (mut parts, body) = response.into_parts();
    // The hop-by-hop set describes the upstream hop only; our response is
    // framed by axum, so a forwarded `transfer-encoding` would be a lie.
    parts.headers.remove(axum::http::header::TRANSFER_ENCODING);
    parts.headers.remove(axum::http::header::CONNECTION);
    parts
        .headers
        .remove(axum::http::header::HeaderName::from_static("keep-alive"));

    let body = axum::body::Body::new(PooledBody {
        inner: Box::pin(body),
        sender: Some(sender),
        pool,
    });
    Response::from_parts(parts, body)
}
