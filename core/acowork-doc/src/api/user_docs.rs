//! User-docs REST surface — the platform-owned `Documents` and one personal
//! home per registered account.
//!
//! | method | path | purpose |
//! |--------|------|---------|
//! | GET  | `/user-docs`       | resolve (and provision) the caller's view |
//! | POST | `/user-docs/homes` | ensure one home per account id (admin) |
//!
//! Both handlers are thin on purpose: identity comes from the trusted
//! Gateway headers, the policy lives in [`UserDocsService`], and no handler
//! here decides what an ACL is or where a directory goes.
//!
//! ## Why `GET` provisions
//!
//! The Doc service does not own the account roster, so it cannot pre-create a
//! home when an account is registered. A user's first resolve therefore
//! creates the directory it is about to return — an idempotent, convergent
//! write rather than a startup migration. The `POST` exists for the one
//! caller that *does* hold the roster (the Desktop's admin user list), so an
//! administrator sees every registered account's directory without waiting
//! for each account to log in.

use axum::http::HeaderMap;
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::api::dto::DirMetaDto;
use crate::api::{account_backed, actor_from, ApiError, ApiResult, ApiState};

/// `GET /user-docs` response.
///
/// Every field is `null`-able on purpose: local single-user mode has no
/// account behind the request, and a regular user must not learn that the
/// container library exists. "Absent" is a first-class answer here, not an
/// error.
#[derive(Debug, Serialize)]
pub struct UserDocsDto {
    /// The `Documents` container — present only when the caller may view it
    /// (an administrator).
    pub library: Option<DirMetaDto>,
    /// The caller's personal directory (rendered as `我的文档`).
    pub home: Option<DirMetaDto>,
    /// Human path of `home` (`Documents/u-alice`). This is what "copy path"
    /// publishes and what an app stores when it binds a file — the UI label
    /// is the client's business, the path is the truth.
    pub home_path: Option<String>,
}

/// `POST /user-docs/homes` body.
#[derive(Debug, Deserialize)]
pub struct EnsureHomesBody {
    pub user_ids: Vec<String>,
}

/// One provisioned home.
#[derive(Debug, Serialize)]
pub struct HomeDto {
    pub user_id: String,
    pub dir: DirMetaDto,
    /// `true` when this call created the directory.
    pub created: bool,
}

/// `POST /user-docs/homes` response.
#[derive(Debug, Serialize)]
pub struct HomesDto {
    pub homes: Vec<HomeDto>,
}

/// `GET /user-docs` — resolve the caller's user-docs area.
///
/// A caller without an account (local single-user mode, or an anonymous
/// request) receives three `null`s instead of a synthetic owner: inventing a
/// `human` home would put documents somewhere no account can ever claim.
pub async fn get_user_docs(state: ApiState, headers: HeaderMap) -> ApiResult<Json<UserDocsDto>> {
    // Identity without an account token (the local `human` constant, a bare
    // dev request) must not mint a directory: the ACL layer treats those
    // callers as "no enforcement", which is not the same as "an account".
    // `account_backed` is that distinction, and it is the only one this
    // handler makes.
    let actor = if account_backed(&headers) {
        actor_from(&headers)
    } else {
        anonymous()
    };
    let view = state
        .user_docs
        .resolve(&actor)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(UserDocsDto {
        library: view.library.map(DirMetaDto::from),
        home: view.home.map(DirMetaDto::from),
        home_path: view.home_path,
    }))
}

/// `POST /user-docs/homes` — ensure one home per account id.
///
/// Administrator only (enforced by [`UserDocsService::ensure_homes`]): minting
/// a directory another account will treat as "my documents" is an
/// administrative act, and a self-service variant would let any caller claim
/// any user id.
pub async fn ensure_homes(
    state: ApiState,
    headers: HeaderMap,
    Json(body): Json<EnsureHomesBody>,
) -> ApiResult<Json<HomesDto>> {
    let actor = actor_from(&headers);
    let entries: Vec<crate::service::user_docs::HomeEntry> = state
        .user_docs
        .ensure_homes(&actor, &body.user_ids)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(HomesDto {
        homes: entries
            .into_iter()
            .map(|e| HomeDto {
                user_id: e.user_id,
                dir: DirMetaDto::from(e.dir),
                created: e.created,
            })
            .collect(),
    }))
}

/// The actor used when no account token backs the request: `resolve` answers
/// the empty view for it, which is exactly the pre-account behaviour.
fn anonymous() -> crate::service::acl::ActorCtx {
    crate::service::acl::ActorCtx {
        id: None,
        is_admin: false,
    }
}
