//! Axum router assembly for the doc service.
//!
//! Routes are mounted **without** an `/api` prefix — the Gateway
//! reverse proxy strips `/api/doc` before forwarding (see
//! `crate::server::DocService::router`).
//!
//! Conventions:
//! - `POST   /docs`           create
//! - `GET    /docs?dir_id=…`  list under dir
//! - `GET    /docs/{id}`      read (meta + content)
//! - `PUT    /docs/{id}`      update (versioned)
//! - `PATCH  /docs/{id}/title` rename
//! - `POST   /docs/{id}/move`  move
//! - `POST   /docs/{id}/copy`  copy into another directory
//! - `DELETE /docs/{id}`      soft-delete → .trash/
//! - `GET    /docs/{id}/path`  on-disk relative path
//! - `POST   /docs/import`     upload a file → file entry
//! - `GET    /docs/{id}/file`  raw bytes of a file entry
//! - `PUT    /docs/{id}/file`  overwrite a file entry (app write-back)
//! - `GET    /docs/{id}/requests` per-doc review history
//! - `POST   /dirs`           create subdir
//! - `GET    /dirs/{id}`      read dir meta
//! - `PATCH  /dirs/{id}/name` rename
//! - `POST   /dirs/{id}/move`  move a folder + subtree
//! - `POST   /dirs/{id}/copy`  deep-copy a folder
//! - `DELETE /dirs/{id}`      cascade-delete
//! - `GET    /tree?dir_id=…`  immediate children
//! - `POST   /requests`       submit update proposal (agent)
//! - `GET    /requests?status=` review queue
//! - `GET    /requests/{id}`  request detail / status
//! - `POST   /requests/{id}/approve` review-approve (merge)
//! - `POST   /requests/{id}/reject`  review-reject (note)
//! - `GET    /trash`          recycle-bin list
//! - `POST   /trash/{id}/restore`
//! - `DELETE /trash/{id}`     purge forever
//! - `GET    /search?keyword=` cross-directory search
//! - `GET    /vector-index/status` background embed progress
//! - `POST   /vector-index/catch-up` enqueue a catch-up pass
//! - `POST   /refs/validate`  batch doc-reference validation (G4)
//! - `GET    /permissions/{kind}/{id}` node ACL view (design §9)
//! - `PUT    /permissions/{kind}/{id}` replace node ACL (creator/admin)
//! - `GET    /user-docs`      resolve (and provision) Documents / my docs
//! - `POST   /user-docs/homes` ensure one home per account (admin)
//! - `GET    /project-docs`   resolve (and provision) Projects / one dir per project
//! - `POST   /project-docs/projects` converge project dirs (PM push)
//! - `GET    /workflow-docs`  resolve (and provision) Workflows / one dir per workflow
//! - `POST   /workflow-docs/workflows` converge workflow dirs (PM push)
//! - `GET    /libraries`      list top-level libraries
//! - `POST   /libraries`      create a library (root-level node)
//! - `PATCH  /libraries/{id}` edit a library (name/icon/description/owner)
//! - `POST   /libraries/{id}/icon`        upload a custom icon image
//! - `GET    /libraries/{id}/icon-assets` list uploaded custom icons
//! - `GET    /libraries/{id}/icon-file`   serve a custom icon's bytes

use axum::Router;
use axum::routing::{delete, get, patch, post, put};

use crate::api::dirs as d;
use crate::api::docs as c;
use crate::api::libraries as lb;
use crate::api::library_icon as li;
use crate::api::permissions as p;
use crate::api::project_docs as pd;
use crate::api::workflow_docs as wd;
use crate::api::refs as rf;
use crate::api::requests as r;
use crate::api::search as s;
use crate::api::trash as t;
use crate::api::user_docs as ud;
use crate::api::vector_index as vx;
use crate::state::DocState;

pub fn doc_router(state: DocState) -> Router {
    Router::new()
        // ── docs ────────────────────────────────────────────────────
        .route("/docs", post(c::create_doc))
        .route("/docs", get(c::list_docs))
        // Upload route: its body IS the file, so it carries its own (larger)
        // wire ceiling instead of the document-content one. The route-level
        // layer sits inside the router-wide `DefaultBodyLimit` and therefore
        // wins for this method only.
        .route(
            "/docs/import",
            post(c::import_doc).layer(axum::extract::DefaultBodyLimit::max(
                crate::limit::UPLOAD_CEILING,
            )),
        )
        .route("/docs/{doc_id}", get(c::read_doc))
        .route("/docs/{doc_id}", put(c::update_doc))
        .route("/docs/{doc_id}", delete(c::delete_doc))
        .route("/docs/{doc_id}/title", patch(c::rename_doc))
        .route("/docs/{doc_id}/content", patch(c::edit_doc))
        .route("/docs/{doc_id}/move", post(c::move_doc))
        .route("/docs/{doc_id}/copy", post(c::copy_doc))
        // Favorites: a personal link to the document, never a copy and never a
        // write to it. Idempotent both directions.
        .route("/docs/{doc_id}/favorite", put(c::favorite_doc))
        .route("/docs/{doc_id}/favorite", delete(c::unfavorite_doc))
        .route(
            "/docs/{doc_id}/file",
            get(c::doc_file)
                .put(c::save_doc_file)
                .layer(axum::extract::DefaultBodyLimit::max(
                    crate::limit::UPLOAD_CEILING,
                )),
        )
        .route("/docs/{doc_id}/requests", get(r::list_doc_requests))
        // ── dirs ────────────────────────────────────────────────────
        .route("/dirs", post(d::create_dir))
        .route("/dirs/{dir_id}", get(d::read_dir))
        .route("/dirs/{dir_id}", delete(d::delete_dir))
        .route("/dirs/{dir_id}/name", patch(d::rename_dir))
        .route("/dirs/{dir_id}/move", post(d::move_dir))
        .route("/dirs/{dir_id}/copy", post(d::copy_dir))
        // ── libraries (top-level nodes) ─────────────────────────────
        .route("/libraries", get(lb::list_libraries))
        .route("/libraries", post(lb::create_library))
        .route("/libraries/{dir_id}", patch(lb::update_library))
        .route(
            "/libraries/{dir_id}/icon",
            post(li::upload).layer(axum::extract::DefaultBodyLimit::max(
                crate::limit::UPLOAD_CEILING,
            )),
        )
        .route("/libraries/{dir_id}/icon-assets", get(li::list_assets))
        .route("/libraries/{dir_id}/icon-file", get(li::serve))
        // ── user docs (Documents / my docs) ─────────────────────────
        .route("/user-docs", get(ud::get_user_docs))
        .route("/user-docs/homes", post(ud::ensure_homes))
        // ── project docs (Projects/<project_id>) ────────────────────
        // The push route comes from the shared constant: PM builds its
        // Gateway URL from the same one (see `acowork_core::doc_layout`).
        .route("/project-docs", get(pd::get_project_docs))
        .route(
            acowork_core::doc_layout::DOC_PROJECT_DOCS_ROUTE,
            post(pd::sync_projects),
        )
        // ── workflow docs (Workflows/<workflow_id>) ────────────────
        .route("/workflow-docs", get(wd::get_workflow_docs))
        .route(
            acowork_core::doc_layout::DOC_WORKFLOW_DOCS_ROUTE,
            post(wd::sync_workflows),
        )
        // ── tree ────────────────────────────────────────────────────
        .route("/tree", get(d::list_tree))
        // ── update requests (design §5) ─────────────────────────────
        .route("/requests", post(r::submit_request))
        .route("/requests", get(r::list_requests))
        .route("/requests/{request_id}", get(r::get_request))
        .route("/requests/{request_id}/approve", post(r::approve_request))
        .route("/requests/{request_id}/reject", post(r::reject_request))
        // ── recycle bin ─────────────────────────────────────────────
        .route("/trash", get(t::list_trash))
        .route("/trash/{trash_id}/restore", post(t::restore_trash))
        .route("/trash/{trash_id}", delete(t::purge_trash))
        // ── search ──────────────────────────────────────────────────
        .route("/search", get(s::search))
        // ── vector index (background catch-up status) ───────────────
        .route("/vector-index/status", get(vx::status))
        .route("/vector-index/catch-up", post(vx::catch_up))
        // ── reference validation (G4: `pm_submit_task` doc_refs) ───
        // The route comes from the shared constant: PM builds its Gateway
        // URL from the same one, so the two cannot drift apart (the bug
        // this replaced was PM calling `/api/doc/api/refs/validate`).
        .route(
            acowork_core::doc_layout::DOC_REFS_VALIDATE_ROUTE,
            post(rf::validate_refs),
        )
        // Addressing (link/open side): same resolver, no markdown gate — a
        // library entry may be a pdf/docx/pptx, and a link must be able to
        // reach it. P0 of the doc-domain consolidation design.
        .route(
            acowork_core::doc_layout::DOC_REFS_RESOLVE_ROUTE,
            post(rf::resolve_refs),
        )
        // ── permissions (design §9) ───────────────────────────────────
        .route("/permissions/{kind}/{id}", get(p::get_permissions))
        .route("/permissions/{kind}/{id}", put(p::put_permissions))
        // A panicking handler must answer with the standard error envelope,
        // not drop the connection (see `crate::panic_guard`).
        .layer(axum::middleware::from_fn(crate::panic_guard::rest_guard))
        .with_state(state)
}
