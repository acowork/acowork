//! Gateway → Node HTTP data plane (ADR-133 seam / ADR-134 §5.6).
//!
//! One seam answers "how do I reach this node" and one method performs the
//! call, so a relay-mode node (private advertise, tunnel the only route)
//! cannot be broken by a caller that forgot the tunnel exists — which is
//! exactly how rename, fs-browse, the storage report and lsp-admin each
//! failed independently before this seam existed.
//!
//! Scope of the seam is the **buffered control-plane call**: a request whose
//! answer is a small document the caller inspects. The streaming surfaces
//! (agent reverse proxy, shell, LSP relay) ask this service for the
//! [`NodeDataPlane`] and keep their own byte pumps — forcing them through a
//! buffered call would break them, not unify them.
//!
//! What the seam guarantees, once, for every caller:
//!
//! - the plane decision comes from [`decide_plane`] (domain policy);
//! - the node token is attached, and its absence is an explicit error rather
//!   than a 403 from the node re-labelled as a 500;
//! - the caller's timeout bounds the whole call, tunnel or direct;
//! - the answer body is capped identically on both routes, and a body read
//!   failure is an error, not an empty 200;
//! - the node's response headers survive to the caller.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
// The seam speaks HTTP *data* types — `http` re-exported by the client crate —
// never axum: the protocol red line keeps the server framework in `adapter/`.
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode};

pub use crate::middleware::domain::mqtt_control::node_transport::{
    CONNECT_TIMEOUT, DEFAULT_CALL_TIMEOUT, MAX_NODE_BODY, NodeDataPlane, PlaneFacts,
    REASON_NODE_OFFLINE, REASON_NO_ENDPOINT, REASON_TUNNEL_DISABLED,
    REASON_TUNNEL_NOT_ESTABLISHED, REASON_UNKNOWN_NODE, decide_plane,
    direct_package_download_url, dispatch_url_host, endpoint_is_loopback,
    package_download_target,
};

use crate::adapter::http::proxy::is_hop_by_hop_header;
use crate::adapter::node_tunnel::{SharedNodeTunnelRegistry, tunnel_online};
use crate::middleware::domain::mqtt_control::enrollment::SharedNodeTokenStore;
use crate::service::NodeTopologyService;

/// Build the production transport service.
///
/// `tunnel_registry` is `None` on a Gateway that does not accept tunnels
/// (`node_tunnel.enabled = false`); that simply means no node ever has an
/// open tunnel, and [`decide_plane`] handles it — no branch here.
pub fn new_node_transport_service(
    topology: Arc<dyn NodeTopologyService>,
    node_tokens: Option<SharedNodeTokenStore>,
    tunnel_registry: Option<SharedNodeTunnelRegistry>,
) -> Arc<dyn NodeTransportService> {
    Arc::new(GatewayNodeTransport {
        topology,
        node_tokens,
        tunnel_registry,
    })
}

/// Wire the seam onto an HTTP state, mirroring how boot wires the other node
/// services (no transport without a topology to read). Call this AFTER
/// `node_tunnel_registry` is assigned, or the transport will never see a
/// tunnel.
pub fn attach(state: &mut crate::adapter::http::routes::AppState) {
    let Some(topology) = state.node_topology.clone() else {
        return;
    };
    state.node_transport = Some(new_node_transport_service(
        topology,
        state.node_tokens.clone(),
        state.node_tunnel_registry.clone(),
    ));
}

/// One buffered call to a node's HTTP surface.
#[derive(Debug)]
pub struct NodeRequest<'a> {
    pub method: Method,
    /// Origin-form (`/node/name`, `/fs/browse?path=…`). The tunnel carries the
    /// request line as-is and the node keys off the path, so this is verbatim
    /// on both routes.
    pub path_and_query: &'a str,
    /// Headers to forward. Hop-by-hop entries are dropped by the transport.
    pub headers: HeaderMap,
    pub body: Option<&'a [u8]>,
    /// Total budget for the whole call (connect + request + answer body).
    /// `None` = no overall limit, for a call the node may legitimately spend
    /// minutes on (an LSP install pulls a language server).
    pub timeout: Option<Duration>,
}

impl<'a> NodeRequest<'a> {
    pub fn new(method: Method, path_and_query: &'a str) -> Self {
        Self {
            method,
            path_and_query,
            headers: HeaderMap::new(),
            body: None,
            timeout: Some(DEFAULT_CALL_TIMEOUT),
        }
    }

    pub fn get(path_and_query: &'a str) -> Self {
        Self::new(Method::GET, path_and_query)
    }

    pub fn post(path_and_query: &'a str) -> Self {
        Self::new(Method::POST, path_and_query)
    }

    pub fn patch(path_and_query: &'a str) -> Self {
        Self::new(Method::PATCH, path_and_query)
    }

    pub fn header(mut self, name: &'static str, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Forward a caller's headers (the transport still drops hop-by-hop).
    pub fn headers(mut self, headers: HeaderMap) -> Self {
        self.headers = headers;
        self
    }

    /// A JSON body, plus the `Content-Type` the node's handler parses.
    pub fn json(mut self, body: &'a str) -> Self {
        self.body = Some(body.as_bytes());
        self.headers.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        self
    }

    /// A raw body. An empty one is not sent: a request with a
    /// `Content-Length: 0` is not the same request as one without a body.
    pub fn bytes(mut self, body: &'a [u8]) -> Self {
        self.body = (!body.is_empty()).then_some(body);
        self
    }

    pub fn timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout = timeout;
        self
    }
}

/// A node's answer, buffered.
#[derive(Debug)]
pub struct NodeAnswer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl NodeAnswer {
    pub fn is_success(&self) -> bool {
        self.status.is_success()
    }

    /// The body as text (lossy — a node answer is never required to be valid
    /// UTF-8, and callers surface it as an error message).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }

    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, NodeTransportError> {
        serde_json::from_slice(&self.body).map_err(|e| {
            NodeTransportError::Unreadable(format!("unreadable node answer: {e}"))
        })
    }
}

/// Why a node call did not produce an answer.
///
/// The variants stay distinct because the HTTP mapping differs: an unknown
/// node is a `404`, an unreachable one is a `503` the Desktop retries, an
/// unreadable answer is a `500` nobody should retry.
#[derive(Debug)]
pub enum NodeTransportError {
    /// The node registry has no record of this id.
    Unknown(String),
    /// Known node, no route right now (offline, no tunnel, unusable advertise).
    Unavailable { node: String, reason: &'static str },
    /// The call went out and failed on the wire.
    Unreachable { node: String, detail: String },
    /// The node is registered but has no credential yet (not enrolled).
    NotEnrolled(String),
    /// The node answered with something we could not read.
    Unreadable(String),
}

impl std::fmt::Display for NodeTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(node) => write!(f, "Node '{node}' not found"),
            Self::Unavailable { node, reason } => {
                write!(f, "node '{node}' is unreachable: {reason}")
            }
            Self::Unreachable { node, detail } => {
                write!(f, "Failed to reach node '{node}': {detail}")
            }
            Self::NotEnrolled(node) => {
                write!(f, "Node '{node}' has no token yet — it has not enrolled")
            }
            Self::Unreadable(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for NodeTransportError {}

/// The Gateway's node HTTP surface.
#[async_trait]
pub trait NodeTransportService: Send + Sync {
    /// How this node is reachable right now. The streaming proxies branch on
    /// this and pump their own bytes.
    async fn plane(&self, node_id: &str) -> NodeDataPlane;

    /// Cheaper sibling of [`Self::plane`] for a caller that only needs to
    /// know whether the reverse tunnel is the route — the Runtime proxy asks
    /// this, then hands the whole request to the node proxy, which decides
    /// the plane once.
    fn tunnel_open(&self, node_id: &str) -> bool;

    /// One buffered call: attaches the node token, picks the route, applies
    /// the caller's timeout.
    async fn call(
        &self,
        node_id: &str,
        req: NodeRequest<'_>,
    ) -> Result<NodeAnswer, NodeTransportError>;

    /// Where `node_id` must fetch an installed package from (ADR-055 §3.2,
    /// ADR-134 §5.6): bridge-relative when the tunnel is the route, absolute
    /// otherwise. Derived from [`Self::plane`] so the install target and the
    /// proxy route can never disagree.
    async fn package_download_url(
        &self,
        node_id: &str,
        agent_id: &str,
        gateway_host: &str,
        http_port: u16,
    ) -> String;
}

struct GatewayNodeTransport {
    topology: Arc<dyn NodeTopologyService>,
    node_tokens: Option<SharedNodeTokenStore>,
    tunnel_registry: Option<SharedNodeTunnelRegistry>,
}

#[async_trait]
impl NodeTransportService for GatewayNodeTransport {
    async fn plane(&self, node_id: &str) -> NodeDataPlane {
        // ONE registry read for every fact the decision needs. Before the
        // seam each question (advertise, online, endpoint, token) took its
        // own lock, and the hot agent-proxy path cloned the endpoint string
        // just to answer "is there a tunnel".
        let Some(node) = self.topology.get(node_id).await else {
            return NodeDataPlane::Unavailable {
                reason: REASON_UNKNOWN_NODE,
            };
        };
        let advertised = node
            .info
            .as_ref()
            .map(|i| i.http_endpoint.as_str())
            .filter(|endpoint| !endpoint.trim().is_empty());
        decide_plane(PlaneFacts {
            is_local: self.topology.is_local_node(node_id).await,
            tunnel_open: tunnel_online(&self.tunnel_registry, node_id),
            online: node.online,
            advertised,
        })
    }

    fn tunnel_open(&self, node_id: &str) -> bool {
        tunnel_online(&self.tunnel_registry, node_id)
    }

    async fn call(
        &self,
        node_id: &str,
        req: NodeRequest<'_>,
    ) -> Result<NodeAnswer, NodeTransportError> {
        let plane = self.plane(node_id).await;
        if let NodeDataPlane::Unavailable { reason } = plane {
            return Err(if reason == REASON_UNKNOWN_NODE {
                NodeTransportError::Unknown(node_id.to_string())
            } else {
                NodeTransportError::Unavailable {
                    node: node_id.to_string(),
                    reason,
                }
            });
        }

        // Node HTTP is fail-closed on the node token once enrolled
        // (ADR-055 Phase 5a): the credential is not a per-caller decision,
        // and sending an unauthenticated call only relocates the failure to
        // the node's own 403, far from its cause.
        let token = self
            .node_token(node_id)
            .ok_or_else(|| NodeTransportError::NotEnrolled(node_id.to_string()))?;
        let mut headers = req.headers.clone();
        if let Ok(value) = HeaderValue::from_str(&token) {
            headers.insert(acowork_core::auth::NODE_TOKEN_HEADER, value);
        }

        let run = self.dial(node_id, plane, &headers, &req);
        match req.timeout {
            // The budget covers the answer body too: the tunnel's own
            // `RESPONSE_HEADER_TIMEOUT` stops at the headers, and reqwest
            // bounds only the direct route.
            Some(timeout) => tokio::time::timeout(timeout, run).await.map_err(|_| {
                NodeTransportError::Unreachable {
                    node: node_id.to_string(),
                    detail: format!("timed out after {}s", timeout.as_secs()),
                }
            })?,
            None => run.await,
        }
    }

    async fn package_download_url(
        &self,
        node_id: &str,
        agent_id: &str,
        gateway_host: &str,
        http_port: u16,
    ) -> String {
        package_download_target(
            &self.plane(node_id).await,
            agent_id,
            gateway_host,
            http_port,
        )
    }
}

impl GatewayNodeTransport {
    /// The long-lived node credential. Same store the MQTT broker checks a
    /// CONNECT against (ADR-055 Phase 5a §6.8) — boot hands both the
    /// identical `Arc`.
    fn node_token(&self, node_id: &str) -> Option<String> {
        self.node_tokens
            .as_ref()
            .and_then(|store| store.lock().ok())
            .and_then(|store| store.get_token(node_id).map(str::to_string))
    }

    async fn dial(
        &self,
        node_id: &str,
        plane: NodeDataPlane,
        headers: &HeaderMap,
        req: &NodeRequest<'_>,
    ) -> Result<NodeAnswer, NodeTransportError> {
        match plane {
            NodeDataPlane::Tunnel => {
                let registry = self.tunnel_registry.as_ref().ok_or_else(|| {
                    NodeTransportError::Unavailable {
                        node: node_id.to_string(),
                        reason: REASON_TUNNEL_NOT_ESTABLISHED,
                    }
                })?;
                let response = crate::adapter::node_tunnel::proxy_http_via_tunnel(
                    registry,
                    node_id,
                    &req.method,
                    req.path_and_query,
                    headers,
                    req.body,
                )
                .await
                .map_err(|e| NodeTransportError::Unreachable {
                    node: node_id.to_string(),
                    detail: e,
                })?;
                let (parts, body) = response.into_parts();
                let bytes = read_capped_frames(node_id, body).await?;
                Ok(NodeAnswer {
                    status: parts.status,
                    headers: parts.headers,
                    body: bytes,
                })
            }
            NodeDataPlane::Direct { endpoint } => {
                let url = format!(
                    "{}/{}",
                    endpoint.trim_end_matches('/'),
                    req.path_and_query.trim_start_matches('/')
                );
                let mut request = node_http_client()
                    .request(req.method.clone(), &url)
                    .headers(forwardable(headers));
                if let Some(body) = req.body {
                    request = request.body(body.to_vec());
                }
                let response = request.send().await.map_err(|e| {
                    NodeTransportError::Unreachable {
                        node: node_id.to_string(),
                        detail: format!("{url}: {e}"),
                    }
                })?;
                let status = response.status();
                let resp_headers = response.headers().clone();
                let body = read_capped(node_id, response).await?;
                Ok(NodeAnswer {
                    status,
                    headers: resp_headers,
                    body,
                })
            }
            NodeDataPlane::Unavailable { reason } => Err(NodeTransportError::Unavailable {
                node: node_id.to_string(),
                reason,
            }),
        }
    }
}

/// Client for direct node dials: pooled, never via an ambient proxy (these
/// requests carry internal credentials), 5 s connect, no overall timeout —
/// the per-call budget comes from [`NodeRequest::timeout`].
fn node_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .no_proxy()
            .build()
            .expect("Failed to build node transport HTTP client")
    })
}

/// Drop the headers that describe one hop rather than the node call.
fn forwardable(headers: &HeaderMap) -> HeaderMap {
    headers
        .iter()
        .filter(|(name, _)| !is_hop_by_hop_header(name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// Read a direct answer under the same cap the tunnel route applies.
async fn read_capped(
    node_id: &str,
    mut response: reqwest::Response,
) -> Result<Bytes, NodeTransportError> {
    let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                cap_guard(node_id, buf.len(), chunk.len())?;
                buf.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(Bytes::from(buf)),
            Err(e) => {
                return Err(NodeTransportError::Unreachable {
                    node: node_id.to_string(),
                    detail: format!("answer body failed: {e}"),
                });
            }
        }
    }
}

/// Read a tunnel answer under the same cap. Generic over `http_body::Body`
/// because the body that arrives here is the server framework's type, and the
/// protocol red line keeps `axum::` out of the seam. A read failure is an
/// error, never a short body.
async fn read_capped_frames<B>(
    node_id: &str,
    body: B,
) -> Result<Bytes, NodeTransportError>
where
    B: http_body::Body<Data = Bytes> + Unpin,
    B::Error: std::fmt::Display,
{
    use http_body_util::BodyExt;
    let mut body = body;
    let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| NodeTransportError::Unreachable {
            node: node_id.to_string(),
            detail: format!("answer body failed: {e}"),
        })?;
        // A trailer frame carries no bytes; only data counts against the cap.
        let Ok(data) = frame.into_data() else { continue };
        cap_guard(node_id, buf.len(), data.len())?;
        buf.extend_from_slice(&data);
    }
    Ok(Bytes::from(buf))
}

/// One cap, both routes: an answer larger than this is a bug or an attack, not
/// a big page.
fn cap_guard(node_id: &str, have: usize, want: usize) -> Result<(), NodeTransportError> {
    if have + want > MAX_NODE_BODY {
        return Err(NodeTransportError::Unreadable(format!(
            "node '{node_id}' answer exceeds the {MAX_NODE_BODY} byte cap"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::http::routes::AppState;
    use crate::adapter::http::auth::HttpAuth;
    use crate::middleware::domain::mqtt_control::enrollment::NodeTokenStore;
    use crate::middleware::domain::mqtt_control::node_registry::new_shared_registry;
    use crate::service::node_topology::new_node_topology_service;
    use crate::startup::state::GatewayState;
    use acowork_core::mqtt_proto::{NodeInfo, data_envelope::Payload};
    use axum::routing::{get, patch};
    use std::sync::Mutex;
    use tokio::sync::RwLock;

    /// Publish `n1` as online advertising `endpoint`, exactly the way the
    /// MQTT dispatch does (the registry has no direct insert on purpose).
    async fn publish(registry: &crate::adapter::mqtt::SharedNodeRegistry, endpoint: &str, online: bool) {
        let envelope = acowork_core::mqtt_proto::DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(Payload::NodeInfo(NodeInfo {
                node_id: "n1".to_string(),
                http_endpoint: endpoint.to_string(),
                ..Default::default()
            })),
        };
        let bytes = prost::Message::encode_to_vec(&envelope);
        let mut reg = registry.write().await;
        reg.update_status_from_mqtt(
            "acowork/nodes/n1/status",
            if online { b"online" as &[u8] } else { b"offline" },
        );
        reg.update_info_from_mqtt("acowork/nodes/n1/info", &bytes);
        if !online {
            reg.update_status_from_mqtt("acowork/nodes/n1/status", b"offline");
        }
    }

    /// The node's credential, minted by the same store the broker checks.
    fn token_store(dir: &std::path::Path, enrolled: bool) -> Option<SharedNodeTokenStore> {
        let store = Arc::new(Mutex::new(NodeTokenStore::load(dir)));
        let token = store.lock().unwrap().upsert("n1");
        if !enrolled {
            store.lock().unwrap().remove("n1");
        }
        let _ = token;
        Some(store)
    }

    fn state(dir: &std::path::Path) -> AppState {
        AppState::new(
            Arc::new(RwLock::new(GatewayState::new(&dir.to_string_lossy()))),
            Arc::new(HttpAuth::new(false)),
        )
    }

    /// AppState: node `n1` at `endpoint`, enrolled unless `enrolled` is false,
    /// anchored as this Gateway's own node when `local`.
    ///
    /// The stand-in listens on loopback, and the fail-closed rule refuses to
    /// dial a loopback advertise for any *other* node (that would hit the
    /// Gateway machine) — so the dialling tests pass `local = true` and
    /// `a_private_advertise_is_not_dialled_without_a_tunnel` passes false.
    async fn wired(endpoint: &str, enrolled: bool, local: bool) -> AppState {
        let dir = crate::test_support::unique_temp_dir("acowork-test-node-transport");
        let _ = std::fs::create_dir_all(&dir);
        let mut state = state(&dir);
        let registry = new_shared_registry();
        publish(&registry, endpoint, true).await;
        if local {
            registry.write().await.set_local_node_anchor("n1");
        }
        state.node_topology = Some(new_node_topology_service(
            registry.clone(),
            None,
            None,
        ));
        state.node_registry = Some(registry);
        state.node_tokens = token_store(&dir, enrolled);
        state
    }

    /// The token the seam must put on the wire.
    fn minted(state: &AppState) -> String {
        state
            .node_tokens
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .get_token("n1")
            .unwrap()
            .to_string()
    }

    fn transport(state: &AppState) -> Arc<dyn NodeTransportService> {
        new_node_transport_service(
            state.node_topology.clone().unwrap(),
            state.node_tokens.clone(),
            state.node_tunnel_registry.clone(),
        )
    }

    /// A stand-in node: echoes what the Gateway actually put on the wire.
    async fn echo_node() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = axum::Router::new()
            .route(
                "/node/name",
                patch(
                    |headers: HeaderMap,
                     axum::extract::RawQuery(q): axum::extract::RawQuery,
                     body: Bytes| async move {
                        format!(
                            "{}|{}|{}",
                            headers
                                .get(acowork_core::auth::NODE_TOKEN_HEADER)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("<missing>"),
                            q.unwrap_or_default(),
                            String::from_utf8_lossy(&body)
                        )
                    },
                ),
            )
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(1500)).await
                }),
            )
            .route(
                "/typed",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        r#"{"ok":true}"#,
                    )
                }),
            );
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[tokio::test]
    async fn forwards_path_query_body_and_token_verbatim() {
        let (endpoint, _node) = echo_node().await;
        let state = wired(&endpoint, true, true).await;
        let token = minted(&state);
        let answer = transport(&state)
            .call(
                "n1",
                NodeRequest::patch("/node/name?dry=1").json(r#"{"name":"renamed"}"#),
            )
            .await
            .expect("direct call");
        assert!(answer.is_success());
        assert_eq!(answer.text(), format!("{token}|dry=1|{{\"name\":\"renamed\"}}"));
    }

    #[tokio::test]
    async fn keeps_the_node_response_headers() {
        let (endpoint, _node) = echo_node().await;
        let state = wired(&endpoint, true, true).await;
        let answer = transport(&state)
            .call("n1", NodeRequest::get("/typed"))
            .await
            .unwrap();
        assert_eq!(
            answer
                .headers
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
    }

    #[tokio::test]
    async fn an_unenrolled_node_is_an_explicit_error() {
        let (endpoint, _node) = echo_node().await;
        let state = wired(&endpoint, false, true).await;
        let err = transport(&state)
            .call("n1", NodeRequest::get("/node/name"))
            .await
            .expect_err("no token");
        assert!(matches!(err, NodeTransportError::NotEnrolled(_)), "{err}");
    }

    #[tokio::test]
    async fn the_callers_timeout_bounds_the_whole_call() {
        let (endpoint, _node) = echo_node().await;
        let state = wired(&endpoint, true, true).await;
        let err = transport(&state)
            .call(
                "n1",
                NodeRequest::get("/slow").timeout(Some(Duration::from_millis(200))),
            )
            .await
            .expect_err("must not wait for the node");
        assert!(
            matches!(&err, NodeTransportError::Unreachable { detail, .. } if detail.contains("timed out")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_private_advertise_is_not_dialled_without_a_tunnel() {
        // The relay-mode rule: a loopback advertise on a non-local node would
        // dial the Gateway's own machine.
        let state = wired("http://127.0.0.1:19900", true, false).await;
        let err = transport(&state)
            .call("n1", NodeRequest::get("/node/name"))
            .await
            .expect_err("fail closed");
        assert!(
            matches!(&err, NodeTransportError::Unavailable { reason, .. }
                if *reason == REASON_TUNNEL_NOT_ESTABLISHED),
            "{err}"
        );
    }

    #[tokio::test]
    async fn an_offline_node_is_not_dialled() {
        let dir = crate::test_support::unique_temp_dir("acowork-test-node-transport-off");
        let _ = std::fs::create_dir_all(&dir);
        let mut state = state(&dir);
        let registry = new_shared_registry();
        publish(&registry, "http://192.168.1.5:19900", false).await;
        state.node_topology = Some(new_node_topology_service(
            registry,
            None,
            None,
        ));
        state.node_tokens = token_store(&dir, true);
        let err = transport(&state)
            .call("n1", NodeRequest::get("/node/name"))
            .await
            .expect_err("offline");
        assert!(
            matches!(&err, NodeTransportError::Unavailable { reason, .. } if *reason == REASON_NODE_OFFLINE),
            "{err}"
        );
    }

    #[tokio::test]
    async fn an_unknown_node_is_not_found() {
        let dir = crate::test_support::unique_temp_dir("acowork-test-node-transport-unk");
        let _ = std::fs::create_dir_all(&dir);
        let mut state = state(&dir);
        state.node_topology = Some(new_node_topology_service(
            new_shared_registry(),
            None,
            None,
        ));
        state.node_tokens = token_store(&dir, true);
        let err = transport(&state)
            .call("nope", NodeRequest::get("/node/name"))
            .await
            .expect_err("unknown");
        assert!(matches!(err, NodeTransportError::Unknown(_)), "{err}");
    }
}
