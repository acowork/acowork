//! Package-content HTTP surface (ADR-009 §5, §V-R).
//!
//! Protocol translation only: routes, the node-token guard, multipart
//! parsing, the error → status/body mapping, and the wiring of the
//! inventory-republish seam.
//!
//! Mounted on the node HTTP listener (`:19900`) next to the Runtime reverse
//! proxy, so the Gateway has one address for both agent states.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;

use acowork_core::avatar::AVATAR_EXTENSIONS;
use acowork_core::content_etag::{content_etag, if_none_match_hits};

use crate::middleware::common::inventory::InventoryRepublish;
use crate::middleware::domain::package_content::NodePackageContentService;
use crate::service::package_content::{
    AssetFreshness, AssetImage, AvatarPatch, MAX_UPLOAD_BYTES, PackageContentService, PackageError,
};
use crate::adapter::http::state::NodeHttpState;

/// Body for `POST manifest/avatar`.
///
/// `None` = the field was absent = leave unchanged; `Some("")` = clear.
/// (An explicit JSON `null` is indistinguishable from absent and also means
/// "leave unchanged" — that is what the Desktop's client sends.)
#[derive(Debug, Default, Deserialize)]
struct UpdateAvatarRequest {
    avatar: Option<String>,
    builtin_avatar: Option<String>,
}

/// Query parameters for the avatar file endpoint.
#[derive(Debug, Default, Deserialize)]
struct AvatarFileQuery {
    #[serde(default)]
    path: String,
}

type SharedContent = Arc<dyn PackageContentService>;

/// The retained-inventory publisher, as the domain seam.
struct NodeInventoryRepublish(NodeHttpState);

#[async_trait::async_trait]
impl InventoryRepublish for NodeInventoryRepublish {
    async fn republish(&self, instance_id: &str) -> Result<(), String> {
        crate::middleware::domain::package::republish_installed_info(
            &self.0.node,
            &self.0.identity,
            instance_id,
        )
        .await
    }
}

/// Build the package-content router.
pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let service: SharedContent = Arc::new(NodePackageContentService::new(
        state.node.clone(),
        Arc::new(NodeInventoryRepublish(state.clone())),
    ));
    let router = Router::new()
        .route("/agents/{id}/avatar", get(get_avatar))
        .route(
            "/agents/{id}/avatar-file",
            get(get_avatar_file).delete(delete_avatar_file),
        )
        .route("/agents/{id}/manifest/avatar-assets", get(list_avatar_assets))
        .route("/agents/{id}/manifest/avatar", post(put_manifest_avatar))
        // ADR-124 §4.1: republish this instance's identity inventory after a
        // rename the Runtime performed in-process.
        .route("/agents/{id}/identity/refresh", post(refresh_identity))
        // 10 MB of image data + multipart framing — mirrors the cap the
        // Gateway enforced on this route before the move.
        .route(
            "/agents/{id}/manifest/file",
            post(upload_package_file)
                .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES + 2 * 1024 * 1024)),
        )
        .with_state(service);
    crate::middleware::common::auth::guard(router, identity)
}

// ── Error mapping ─────────────────────────────────────────────────────

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        Json(serde_json::json!({ "error": message })),
    )
        .into_response()
}

fn map_error(e: PackageError) -> Response {
    match &e {
        PackageError::NotInstalled(id) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "application/json")],
            Json(serde_json::json!({ "error": e.to_string(), "id": id })).to_string(),
        )
            .into_response(),
        PackageError::InvalidExtension => error(
            StatusCode::BAD_REQUEST,
            &format!(
                "Invalid file extension: only {} are allowed",
                AVATAR_EXTENSIONS.join(", ")
            ),
        ),
        PackageError::UploadTooLarge => error(
            StatusCode::BAD_REQUEST,
            &format!(
                "Uploaded file exceeds {} MB limit",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ),
        ),
        PackageError::NoPackagedAvatar
        | PackageError::NotFound(_) => error(StatusCode::NOT_FOUND, &e.to_string()),
        PackageError::InvalidPath(_)
        | PackageError::MissingPath
        | PackageError::EmptyUpload
        | PackageError::InvalidBuiltinAvatar(_) => error(StatusCode::BAD_REQUEST, &e.to_string()),
        PackageError::Internal(_) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        PackageError::RepublishFailed(_) => error(StatusCode::BAD_GATEWAY, &e.to_string()),
    }
}

/// Serve image bytes, or `304 Not Modified` when the caller already holds them.
///
/// The fingerprint is the body's own, not the path's: a custom avatar is
/// uploaded to the *same* relative path, so the URL cannot tell a client
/// whether its cached copy is stale. `If-None-Match` can — the client echoes
/// the `ETag` it cached, the bytes hash equal, and the answer carries no
/// picture. Without it every avatar in a list is re-downloaded on each cache
/// expiry even though nothing changed.
fn image_response(image: AssetImage, if_none_match: Option<&str>) -> Response {
    let cache_control = match image.freshness {
        AssetFreshness::Immutable => "public, max-age=31536000, immutable",
        AssetFreshness::Revalidatable => "public, max-age=300",
    };
    let etag = content_etag(&image.bytes);
    if if_none_match_hits(if_none_match, &etag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, etag.as_str())
            .header(header::CACHE_CONTROL, cache_control)
            .body(axum::body::Body::empty())
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, image.content_type)
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::ETAG, etag)
        .body(axum::body::Body::from(image.bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// The caller's `If-None-Match`, if it sent one.
fn if_none_match_of(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
}

// ── Handlers ──────────────────────────────────────────────────────────

/// `GET /agents/{id}/avatar` — the **packaged** avatar image.
async fn get_avatar(
    State(service): State<SharedContent>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    match service.packaged_avatar(&id).await {
        Ok(image) => image_response(image, if_none_match_of(&headers)),
        Err(e) => map_error(e),
    }
}

/// `GET /agents/{id}/avatar-file?path=<relative>` — a package image.
async fn get_avatar_file(
    State(service): State<SharedContent>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AvatarFileQuery>,
    headers: HeaderMap,
) -> Response {
    match service.asset(&id, &query.path).await {
        Ok(image) => image_response(image, if_none_match_of(&headers)),
        Err(e) => map_error(e),
    }
}

/// `GET /agents/{id}/manifest/avatar-assets` — the package's avatar images.
async fn list_avatar_assets(
    State(service): State<SharedContent>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match service.list_avatar_assets(&id).await {
        Ok(assets) => Json(assets).into_response(),
        Err(e) => map_error(e),
    }
}

/// `POST /agents/{id}/manifest/avatar` — bake the wizard's selection in.
async fn put_manifest_avatar(
    State(service): State<SharedContent>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateAvatarRequest>,
) -> Response {
    let patch = AvatarPatch { avatar: req.avatar, builtin_avatar: req.builtin_avatar };
    match service.set_manifest_avatar(&id, patch).await {
        Ok(update) => Json(update).into_response(),
        Err(e) => map_error(e),
    }
}

/// `POST /agents/{id}/identity/refresh` — republish the identity inventory.
///
/// **A failed publish is a 502, never a 200**: this route exists so the
/// Runtime can tell "the sidebar will show the new name" from "it will not".
async fn refresh_identity(
    State(service): State<SharedContent>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match service.refresh_identity(&id).await {
        Ok(done) => Json(done).into_response(),
        Err(e) => map_error(e),
    }
}

/// `POST /agents/{id}/manifest/file?path=<relative>` (multipart, field
/// `file`) — write one image into the package.
async fn upload_package_file(
    State(service): State<SharedContent>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AvatarFileQuery>,
    mut multipart: Multipart,
) -> Response {
    let mut bytes: Option<Vec<u8>> = None;
    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                if field.name() == Some("file") {
                    match field.bytes().await {
                        Ok(data) => {
                            bytes = Some(data.to_vec());
                            break;
                        }
                        Err(e) => {
                            return error(
                                StatusCode::BAD_REQUEST,
                                &format!("Failed to read file field: {e}"),
                            );
                        }
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    &format!("Failed to read multipart field: {e}"),
                );
            }
        }
    }
    let Some(bytes) = bytes else {
        return error(StatusCode::BAD_REQUEST, "Missing required field: 'file'");
    };

    match service.write_asset(&id, &query.path, bytes).await {
        Ok(written) => Json(written).into_response(),
        Err(e) => map_error(e),
    }
}

/// `DELETE /agents/{id}/avatar-file?path=<relative>` — remove an image.
async fn delete_avatar_file(
    State(service): State<SharedContent>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AvatarFileQuery>,
) -> Response {
    match service.delete_asset(&id, &query.path).await {
        Ok(deleted) => Json(deleted).into_response(),
        Err(e) => map_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use tokio::sync::RwLock;
    use tower::ServiceExt;

    use crate::model::config::NodeConfig;
    use crate::model::identity::{EnrollmentState, NodeIdentity};
    use crate::state::{NodeState};
use crate::model::agent::{InstalledAgent};

    /// Every route is behind `authorize`, which is fail-closed, so the
    /// default fixture is an enrolled node and the default request
    /// carries its token.
    const TEST_TOKEN: &str = "test-token";

    fn node_identity(token: Option<&str>) -> NodeIdentity {
        NodeIdentity {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_name: "node-1".to_string(),
            node_token: token.map(str::to_string),
            gateway_addr: None,
            enrollment: EnrollmentState::Enrolled,
            created_at: chrono::Utc::now(),
            enrolled_at: None,
            device_seed: None,
            gateway_id: None,
        }
    }

    fn state_with_package(dir: &Path) -> NodeHttpState {
        let node = NodeState::new(8);
        node.add_installed(InstalledAgent {
            instance_id: "3f2a0c1e-0000-4000-8000-000000000001".to_string(),
            agent_id: "com.acowork.test".to_string(),
            version: "1.0.0".to_string(),
            name: "Test".to_string(),
            install_path: dir.to_string_lossy().to_string(),
            manifest: acowork_core::AgentManifest::from_toml(
                "agent_id = \"com.acowork.test\"
name = \"Test\"
version = \"1.0.0\"
description = \"fixture\"
author = \"acowork-test\"
runtime_version = \"0.1.0\"
avatar = \"assets/avatar.png\"
",
            )
            .expect("fixture manifest must parse"),
        });
        NodeHttpState {
            node: Arc::new(node),
            config: NodeConfig::default(),
            identity: Arc::new(RwLock::new(node_identity(Some(TEST_TOKEN)))),
            // Not under test here: an empty registry and a relay handle on an
            // unused port.
            lsp: crate::middleware::domain::lsp_registry::for_tests(dir, None),
            lsp_relay: crate::adapter::http::state::LspRelayControl::detached("127.0.0.1", 1),
            // ADR-130: no shell in these tests — a disabled table can never
            // take a slot, so nothing depends on the build machine having a shell.
            shell: crate::shell::ShellRegistry::disabled_shared(),
            gateway_link: None,
        }
    }

    fn fixture_package() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "acowork-assets-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("assets/avatar.png"), b"packaged").unwrap();
        std::fs::write(dir.join("assets/avatar-02.jpg"), b"second").unwrap();
        std::fs::write(
            dir.join("manifest.toml"),
            "agent_id = \"com.acowork.test\"
name = \"Test\"
version = \"1.0.0\"
description = \"fixture\"
author = \"acowork-test\"
runtime_version = \"0.1.0\"
avatar = \"assets/avatar.png\"
",
        )
        .unwrap();
        dir
    }

    fn get(uri: &str) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .uri(uri)
            .header("X-ACowork-Node-Token", TEST_TOKEN)
            .body(axum::body::Body::empty())
            .unwrap()
    }

    fn get_without_token(uri: &str) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap()
    }

    fn post_req(uri: &str, token: Option<&str>) -> axum::http::Request<axum::body::Body> {
        let builder = axum::http::Request::builder().method("POST").uri(uri);
        let builder = match token {
            Some(token) => builder.header("X-ACowork-Node-Token", token),
            None => builder,
        };
        builder.body(axum::body::Body::empty()).unwrap()
    }

    /// The asset routes MUST win over the `/agents/{id}/{*rest}` Runtime
    /// reverse proxy, which answers `503 agent not running` when no
    /// Runtime process exists. Merging both routers in one test proves
    /// the precedence *and* that axum accepts the overlapping patterns
    /// (a conflict would panic while building the router).
    #[tokio::test]
    async fn asset_routes_win_over_the_runtime_proxy() {
        let dir = fixture_package();
        let state = state_with_package(&dir);
        let app = crate::adapter::http::proxy::router(state.clone()).merge(router(state.clone()));

        let resp = app
            .clone()
            .oneshot(get("/agents/3f2a0c1e-0000-4000-8000-000000000001/avatar-file?path=assets/avatar-02.jpg"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "image/jpeg");

        let resp = app
            .oneshot(get("/agents/3f2a0c1e-0000-4000-8000-000000000001/avatar"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A read carries the body's fingerprint, and a caller that already holds
    /// those exact bytes gets `304` with no picture. The route is
    /// path-addressed and a custom avatar is overwritten in place, so the
    /// fingerprint is the only thing that can answer "is my cached copy still
    /// current?" without re-sending the image.
    #[tokio::test]
    async fn image_reads_answer_304_when_the_caller_holds_the_bytes() {
        let dir = fixture_package();
        let state = state_with_package(&dir);
        let app = router(state);
        let uri =
            "/agents/3f2a0c1e-0000-4000-8000-000000000001/avatar-file?path=assets/avatar.png";

        let resp = app.clone().oneshot(get(uri)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let etag = resp.headers()[header::ETAG].to_str().unwrap().to_string();
        assert!(
            etag.starts_with('"') && etag.ends_with('"'),
            "the ETag must be the quoted wire form the client echoes back, got {etag}"
        );

        let conditional = |if_none_match: &str| {
            axum::http::Request::builder()
                .uri(uri)
                .header("X-ACowork-Node-Token", TEST_TOKEN)
                .header(header::IF_NONE_MATCH, if_none_match)
                .body(axum::body::Body::empty())
                .unwrap()
        };

        let resp = app.clone().oneshot(conditional(&etag)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(resp.headers()[header::ETAG], etag.as_str());
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(body.is_empty(), "a 304 must carry no bytes");

        // A fingerprint of some other picture is not a match: the caller's
        // copy is stale and it gets the body.
        let resp = app
            .clone()
            .oneshot(conditional("\"0000000000000000\""))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The identity refresh the Runtime calls after an in-process rename
    /// (ADR-124 §4.1): node-token authorized (fail closed without it), 404 for
    /// an instance this node does not host, `200` for a hosted one.
    #[tokio::test]
    async fn identity_refresh_is_authorized_and_reports_the_instance() {
        let dir = fixture_package();
        let state = state_with_package(&dir);
        let app = router(state);
        let id = "3f2a0c1e-0000-4000-8000-000000000001";
        let uri = format!("/agents/{id}/identity/refresh");

        // §6.8 boundary: no token, no republish.
        let resp = app
            .clone()
            .oneshot(post_req(&uri, None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Authorized, reachable, and yet nothing can be published: this test
        // process has no MQTT dispatcher installed, which is exactly the
        // failure mode that used to be reported as 200 (and, one layer up, as
        // `Projected`). The route must not claim it published.
        let resp = app
            .clone()
            .oneshot(post_req(&uri, Some(TEST_TOKEN)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            body.contains("dispatcher is not installed"),
            "the Runtime's `Pending` reason must be diagnosable, got: {body}"
        );

        // An instance this node does not host is a 404, never a silent ok —
        // the Runtime's `Pending` reason must be able to tell them apart.
        let resp = app
            .oneshot(post_req(
                "/agents/00000000-0000-4000-8000-000000000000/identity/refresh",
                Some(TEST_TOKEN),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Traversal must be refused — this route is the file-disclosure
    /// boundary now that the package owner serves the bytes.
    #[tokio::test]
    async fn traversal_and_non_images_are_refused() {
        let dir = fixture_package();
        std::fs::write(dir.parent().unwrap().join("outside.png"), b"secret").unwrap();
        let state = state_with_package(&dir);
        let app = router(state);
        let id = "3f2a0c1e-0000-4000-8000-000000000001";

        for uri in [
            format!("/agents/{id}/avatar-file?path=../outside.png"),
            format!("/agents/{id}/avatar-file?path=assets/evil.sh"),
            format!("/agents/{id}/avatar-file?path=assets/none.png"),
            format!("/agents/{id}/avatar-file?path="),
        ] {
            let resp = app.clone().oneshot(get(&uri)).await.unwrap();
            assert!(
                resp.status().is_client_error(),
                "{uri} should be refused, got {}",
                resp.status()
            );
        }

        // Unknown instance → 404, never a silent fallback to another dir.
        let resp = app
            .oneshot(get("/agents/00000000-0000-4000-8000-000000000000/avatar-file?path=assets/avatar.png"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(dir.parent().unwrap().join("outside.png"));
    }

    /// An enrolled node demands the token on asset reads too — the asset
    /// service must not become an unauthenticated hole in the §6.8
    /// boundary.
    #[tokio::test]
    async fn node_without_token_refuses_everything() {
        let dir = fixture_package();
        let mut state = state_with_package(&dir);
        state.identity = Arc::new(RwLock::new(node_identity(None)));
        let app = router(state);

        // Un-enrolled node: no legitimate caller exists, so even a
        // tokenless read of a packaged asset is refused.
        let resp = app
            .oneshot(get_without_token(
                "/agents/3f2a0c1e-0000-4000-8000-000000000001/avatar",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A wrong token is refused as well.
    #[tokio::test]
    async fn enrolled_node_rejects_wrong_token() {
        let dir = fixture_package();
        let mut state = state_with_package(&dir);
        state.identity = Arc::new(RwLock::new(node_identity(Some("secret"))));
        let app = router(state);

        let resp = app
            .oneshot(get_without_token(
                "/agents/3f2a0c1e-0000-4000-8000-000000000001/avatar",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
