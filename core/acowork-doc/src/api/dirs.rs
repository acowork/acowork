//! Directory REST handlers (design §4).
//!
//! Same thin-shell pattern as `docs.rs` — parse body, delegate to
//! `DocState::dirs`, render the DTO. Never touch `store::*` directly.

use axum::Json;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;

use crate::api::dto::{
    CopyBody, CreateDirBody, DirMetaDto, MoveDirBody, RenameDirBody, TreeNodeDto,
};
use crate::api::{ApiError, ApiResult, ApiState, actor_from};
use crate::path::validate_dir_id;
use crate::service::acl::AclTarget;
use crate::service::copy;
use crate::service::directory::{CreateDirectoryInput, DirectoryService};
use crate::types::{AclRole, DirMeta};

#[derive(Debug, Deserialize)]
pub struct TreeQuery {
    /// Empty / absent → root tree.
    pub dir_id: Option<String>,
    /// Favorites only: window start (stored index). Ignored elsewhere — every
    /// other level is returned whole.
    pub offset: Option<usize>,
    /// Favorites only: window size (`DEFAULT_PAGE` when absent, clamped to
    /// `MAX_PAGE`).
    pub limit: Option<usize>,
}

/// `POST /api/dirs` — create a subdirectory.
pub async fn create_dir(
    state: ApiState,
    headers: HeaderMap,
    Json(body): Json<CreateDirBody>,
) -> ApiResult<(StatusCode, Json<DirMetaDto>)> {
    let actor = actor_from(&headers);
    // Creating inside a directory is an edit on it (design §9).
    state
        .acl
        .check(&actor, AclTarget::Dir(&body.parent_dir_id), AclRole::Edit)
        .await
        .map_err(ApiError::from)?;
    let meta: DirMeta = state
        .dirs
        .create(CreateDirectoryInput {
            parent_dir_id: body.parent_dir_id,
            name: body.name,
            creator: actor.id.clone(),
            icon: None,
            description: None,
        })
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::CREATED, Json(DirMetaDto::from(meta))))
}

/// `GET /api/dirs/:dir_id` — read directory metadata.
pub async fn read_dir(
    state: ApiState,
    headers: HeaderMap,
    Path(dir_id): Path<String>,
) -> ApiResult<Json<DirMetaDto>> {
    validate_dir_id(&dir_id)?;
    let actor = actor_from(&headers);
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::View)
        .await
        .map_err(ApiError::from)?;
    let meta = state.dirs.read(&dir_id).await.map_err(ApiError::from)?;
    Ok(Json(DirMetaDto::from(meta)))
}

/// `GET /api/tree?dir_id=...` — list the immediate children.
pub async fn list_tree(
    state: ApiState,
    headers: HeaderMap,
    Query(q): Query<TreeQuery>,
) -> ApiResult<Json<TreeNodeDto>> {
    let dir_id = q
        .dir_id
        .unwrap_or_else(|| crate::types::ROOT_DIR_ID.to_string());
    validate_dir_id(&dir_id)?;
    let actor = actor_from(&headers);
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::View)
        .await
        .map_err(ApiError::from)?;
    let mut tree = state
        .dirs
        .list_tree(&dir_id)
        .await
        .map_err(ApiError::from)?;
    // A favorites directory has **virtual** contents: its `files[]` is empty on
    // disk, the entries are links resolved from the index. One page of them,
    // plus the total the client turns into a page count.
    if tree.kind == crate::types::LibraryKind::UserFavorites {
        // Window size / page ceiling are the service's policy: forward what the
        // query carried and let `FavoritesService::page` default and clamp it.
        let page = state
            .favorites
            .page(&actor, &dir_id, q.offset.unwrap_or(0), q.limit)
            .await
            .map_err(ApiError::from)?;
        // Everything here *is* a favorite — the heart on each row is filled.
        tree.files = page
            .files
            .into_iter()
            .map(|mut f| {
                f.favorited = true;
                f
            })
            .collect();
        tree.total = Some(page.total);
        return Ok(Json(TreeNodeDto::from(tree)));
    }
    // Children the actor cannot `view` never reach the UI (design §9).
    state
        .acl
        .filter_tree(&actor, &mut tree)
        .await
        .map_err(ApiError::from)?;
    // Hearts on the rows: one index read answers the whole level, which is why
    // this is here and not a request per row (or a `favorited` on every stored
    // entry, which could only go stale).
    let favorites = state
        .favorites
        .favorite_ids(&actor)
        .await
        .map_err(ApiError::from)?;
    if !favorites.is_empty() {
        for f in tree.files.iter_mut() {
            f.favorited = favorites.contains(&f.doc_id);
        }
    }
    Ok(Json(TreeNodeDto::from(tree)))
}

/// `PATCH /api/dirs/:dir_id/name` — rename.
pub async fn rename_dir(
    state: ApiState,
    headers: HeaderMap,
    Path(dir_id): Path<String>,
    Json(body): Json<RenameDirBody>,
) -> ApiResult<Json<DirMetaDto>> {
    validate_dir_id(&dir_id)?;
    let actor = actor_from(&headers);
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::Edit)
        .await
        .map_err(ApiError::from)?;
    let meta = state
        .dirs
        .rename(&dir_id, &body.new_name)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(DirMetaDto::from(meta)))
}

/// `POST /api/dirs/:dir_id/move` — move a folder and its subtree.
///
/// Same two-sided gate as a document move: `edit` on the folder being taken
/// out (it disappears from there) and `edit` on the new parent.
pub async fn move_dir(
    state: ApiState,
    headers: HeaderMap,
    Path(dir_id): Path<String>,
    Json(body): Json<MoveDirBody>,
) -> ApiResult<Json<DirMetaDto>> {
    validate_dir_id(&dir_id)?;
    let actor = actor_from(&headers);
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::Edit)
        .await
        .map_err(ApiError::from)?;
    state
        .acl
        .check(
            &actor,
            AclTarget::Dir(&body.target_parent_dir_id),
            AclRole::Edit,
        )
        .await
        .map_err(ApiError::from)?;
    let meta = state
        .dirs
        .move_dir(&dir_id, &body.target_parent_dir_id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(DirMetaDto::from(meta)))
}

/// `POST /api/dirs/:dir_id/copy` — deep-copy a folder into another directory.
///
/// The source keeps only a `view` gate; the target needs `edit`. Everything
/// underneath is created by the service, i.e. inside a subtree the caller was
/// just granted `edit` on.
pub async fn copy_dir(
    state: ApiState,
    headers: HeaderMap,
    Path(dir_id): Path<String>,
    Json(body): Json<CopyBody>,
) -> ApiResult<Json<DirMetaDto>> {
    validate_dir_id(&dir_id)?;
    let actor = actor_from(&headers);
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::View)
        .await
        .map_err(ApiError::from)?;
    state
        .acl
        .check(&actor, AclTarget::Dir(&body.target_dir_id), AclRole::Edit)
        .await
        .map_err(ApiError::from)?;
    let suffix = body.suffix.as_deref().unwrap_or("副本");
    let meta = copy::copy_dir_tree(
        &*state.dirs,
        &*state.docs,
        &dir_id,
        &body.target_dir_id,
        suffix,
        actor.id.as_deref(),
    )
    .await
    .map_err(ApiError::from)?;
    Ok(Json(DirMetaDto::from(meta)))
}

/// `DELETE /api/dirs/:dir_id` — cascade-delete into `.trash/`.
pub async fn delete_dir(
    state: ApiState,
    headers: HeaderMap,
    Path(dir_id): Path<String>,
) -> ApiResult<StatusCode> {
    validate_dir_id(&dir_id)?;
    let actor = actor_from(&headers);
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::Edit)
        .await
        .map_err(ApiError::from)?;
    state.dirs.delete(&dir_id).await.map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT)
}
