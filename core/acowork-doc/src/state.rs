//! acowork-doc shared service state.
//!
//! D0 skeleton: held the service config. D1 attaches the document /
//! directory service instances plus the underlying [`LibraryStore`], so
//! every REST handler and MCP tool shares one in-memory handle.
//!
//! All state is `Arc`'d: services are cheap to clone (one `Arc` bump)
//! and safe to share with axum's `State<T>` extractor and `tokio::spawn`
//! background tasks.

use std::sync::Arc;

use crate::config::DocConfig;
use crate::error::Result;
use crate::service::{
    AclService, DirectoryService, DocumentService, EmbedTargetResolver, FavoritesService,
    LibraryDirectoryService, LibraryDocumentService,
    LibraryRequestService, LibrarySearchService, LibraryTrashService,
    ProjectDocsService, TrashService, UserDocsService, VectorIndex, WorkflowDocsService,
};
use crate::store::library::LibraryStore;
use crate::store::requests::RequestsStore;
use crate::store::trash::TrashStore;

/// Shared state handed to every axum handler / MCP tool via `State<T>`.
#[derive(Clone)]
pub struct DocState {
    /// Service config (validated at startup).
    pub config: Arc<DocConfig>,
    /// Identifies the calling actor for authorization (design §9).
    ///
    /// Populated by the Gateway reverse proxy (`X-Actor: human` for REST,
    /// `X-MCP-Actor` for MCP). `None` = anonymous (read-only tools only).
    pub actor: Option<String>,
    /// Document CRUD + version concurrency (design §4).
    pub docs: Arc<LibraryDocumentService>,
    /// Directory CRUD + tree listing (design §4).
    pub dirs: Arc<LibraryDirectoryService>,
    /// PR-style update review flow (design §5).
    pub requests: Arc<LibraryRequestService>,
    /// Recycle bin (design §3.3 / §4 trash endpoints).
    pub trash: Arc<LibraryTrashService>,
    /// Cross-directory keyword / vector search (design §4 `GET /api/search`).
    pub search: Arc<LibrarySearchService>,
    /// Optional embedding index for `mode=vector` (ADR-081 P2).
    pub vectors: Arc<VectorIndex>,
    /// Shared library filesystem root (vector status coverage counts).
    pub store: LibraryStore,
    /// Node-level view/edit permissions + ACL management (design §9).
    pub acl: Arc<AclService>,
    /// The platform-owned `Documents` library + one personal home per account.
    pub user_docs: Arc<UserDocsService>,
    /// Platform-owned `Projects` library + one directory per project, the same
    /// convergence contract as `user_docs` with PM's roster as the input.
    pub project_docs: Arc<ProjectDocsService>,
    /// Platform-owned `Workflows` library + one directory per workflow.
    pub workflow_docs: Arc<WorkflowDocsService>,
    /// One account's favorites index (links to documents, never copies).
    pub favorites: Arc<FavoritesService>,
    /// Gateway HTTP endpoint for the review receipt push (plan §7 G5).
    /// `None` = standalone doc without a Gateway — receipts are dropped
    /// (warn-logged), the `doc_check_request` poll remains the fallback.
    pub gateway: Option<GatewayEndpoint>,
}

/// Resolved Gateway address for service-initiated HTTP calls.
#[derive(Debug, Clone)]
pub struct GatewayEndpoint {
    pub url: String,
    pub token: Option<String>,
    /// Shared client (connection pool lives as long as the process).
    pub client: reqwest::Client,
}

impl DocState {
    /// Build the state from a validated config. Wires the underlying
    /// `LibraryStore` to all services so they share the same disk view,
    /// and materialises the library root (`library.json` + `.trash/`) so
    /// the first request sees a valid tree.
    pub async fn new(config: DocConfig) -> Result<Self> {
        let store = LibraryStore::new(config.data_dir.clone());
        store.ensure_root().await?;
        // The embedding backend is the Gateway's call: doc resolves it from
        // the published effective target instead of assuming the local sidecar.
        // Gateway HTTP endpoint for the review receipt push (plan §7 G5).
        // The token arrives via env `ACOWORK_DOC_GATEWAY_TOKEN` (never
        // argv), same channel as PM's `ACOWORK_PM_GATEWAY_TOKEN`.
        let gateway = config.gateway_url.as_ref().map(|url| GatewayEndpoint {
            url: url.trim_end_matches('/').to_string(),
            token: std::env::var("ACOWORK_DOC_GATEWAY_TOKEN")
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .or_else(|| config.gateway_token.clone()),
            client: reqwest::Client::new(),
        });
        let vectors = VectorIndex::open(
            store.root(),
            gateway
                .clone()
                .map(|gw| Arc::new(EmbedTargetResolver::new(gw))),
        );
        // Background single-flight indexer (write hooks + startup catch-up).
        // Search never awaits this — it only reads what is already indexed.
        vectors.start_background(store.clone());
        let docs = Arc::new(
            LibraryDocumentService::new(store.clone())
                .with_max_doc_size(config.max_doc_size_bytes)
                .with_vectors(vectors.clone()),
        );
        let dirs = Arc::new(LibraryDirectoryService::new(store.clone()));
        let docs_dyn = docs.clone() as Arc<dyn DocumentService>;
        // RequestService reviews by merging through the DocumentService
        // (approve = update with base_version), TTL from config.
        let requests = Arc::new(LibraryRequestService::new(
            docs_dyn.clone(),
            RequestsStore::new(store.root().to_path_buf()),
            config.request_ttl_hours,
        ));
        // TrashService re-creates documents through the DocumentService
        // trait on restore; retention comes from config; startup runs a
        // lazy purge (design §3.3 "30 天后清理" — no background task).
        let trash = Arc::new(LibraryTrashService::new(
            docs_dyn,
            dirs.clone() as Arc<dyn DirectoryService>,
            TrashStore::new(store.root().to_path_buf()),
            config.trash_retention_days,
        ));
        let search = Arc::new(
            LibrarySearchService::new(store.clone()).with_vectors(vectors.clone()),
        );
        let acl = Arc::new(AclService::new(store.clone()));
        // User-docs provisioning reuses the directory + ACL services; it owns
        // no storage of its own (see `service::user_docs`).
        let user_docs = Arc::new(UserDocsService::new(
            dirs.clone() as Arc<dyn DirectoryService>,
            acl.clone(),
        ));
        // Project-docs provisioning: same shape, rostered by PM instead of by
        // the account list.
        let project_docs = Arc::new(ProjectDocsService::new(
            dirs.clone() as Arc<dyn DirectoryService>,
            acl.clone(),
        ));
        let workflow_docs = Arc::new(WorkflowDocsService::new(
            dirs.clone() as Arc<dyn DirectoryService>,
            acl.clone(),
        ));
        // Favorites reuse the personal-home policy (`user_docs`) to find *where*
        // the index lives, and the store to read/write it.
        let favorites = Arc::new(FavoritesService::new(
            user_docs.clone(),
            dirs.clone() as Arc<dyn DirectoryService>,
            acl.clone(),
            store.clone(),
        ));
        trash.purge_expired().await?;
        Ok(Self {
            config: Arc::new(config),
            actor: None,
            docs,
            dirs,
            requests,
            trash,
            search,
            vectors,
            store,
            acl,
            user_docs,
            project_docs,
            workflow_docs,
            favorites,
            gateway,
        })
    }
}
