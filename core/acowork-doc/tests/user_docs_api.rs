//! REST contract of the user-docs area (`/user-docs`, `/user-docs/homes`).
//!
//! These tests drive the real router with the trusted headers the Gateway
//! injects — `x-actor` (ADR-076 §决策 10) plus `x-auth-role` when an account
//! token backs the request — because the whole point of the feature is a
//! *view that depends on who is asking*:
//!
//! ```text
//! admin  → { library: Documents, home: Documents/u-admin }
//! user   → { library: null,     home: Documents/u-alice }
//! no acct→ { library: null,     home: null }   (local single-user mode)
//! ```

use std::net::SocketAddr;
use std::sync::Arc;

use acowork_doc::config::DocConfig;
use acowork_doc::server::DocService;
use reqwest::StatusCode;
use serde_json::Value;
use tempfile::TempDir;

const ADMIN: &str = "u-admin";
const ALICE: &str = "u-alice";
const BOB: &str = "u-bob";

struct TestServer {
    base: String,
    client: reqwest::Client,
    _data: TempDir,
}

async fn spawn() -> TestServer {
    let data = TempDir::new().unwrap();
    let config = DocConfig {
        data_dir: data.path().to_path_buf(),
        ..Default::default()
    };
    let svc = Arc::new(DocService::new(config).await.unwrap());
    let addr: SocketAddr = svc
        .clone()
        .serve(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    TestServer {
        base: format!("http://{addr}"),
        client: reqwest::Client::new(),
        _data: data,
    }
}

impl TestServer {
    async fn get_user_docs(&self, actor: Option<&str>, role: Option<&str>) -> (StatusCode, Value) {
        let mut req = self.client.get(format!("{}/user-docs", self.base));
        if let Some(a) = actor {
            req = req.header("x-actor", a);
        }
        if let Some(r) = role {
            req = req.header(acowork_core::auth::AUTH_ROLE_HEADER, r);
        }
        let resp = req.send().await.unwrap();
        (resp.status(), resp.json().await.unwrap_or(Value::Null))
    }

    async fn ensure_homes(&self, actor: &str, role: &str, ids: &[&str]) -> (StatusCode, Value) {
        let resp = self
            .client
            .post(format!("{}/user-docs/homes", self.base))
            .header("x-actor", actor)
            .header(acowork_core::auth::AUTH_ROLE_HEADER, role)
            .json(&serde_json::json!({ "user_ids": ids }))
            .send()
            .await
            .unwrap();
        let status = resp.status();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    /// A library as the *given* caller sees it — the check every "user A must
    /// not see user B's directory" assertion needs.
    async fn list_dirs(&self, dir_id: &str, actor: &str, role: &str) -> (StatusCode, Value) {
        let resp = self
            .client
            .get(format!("{}/tree", self.base))
            .query(&[("dir_id", dir_id)])
            .header("x-actor", actor)
            .header(acowork_core::auth::AUTH_ROLE_HEADER, role)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        (status, resp.json().await.unwrap_or(Value::Null))
    }
}

fn dir_id(v: &Value) -> &str {
    v["dir_id"].as_str().expect("dir_id in DTO")
}

#[tokio::test]
async fn admin_sees_the_library_a_user_sees_only_their_home() {
    let s = spawn().await;

    let (status, admin) = s.get_user_docs(Some(ADMIN), Some("admin")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admin["library"]["name"], "Documents");
    assert_eq!(admin["home"]["name"], ADMIN);
    assert_eq!(admin["home_path"], "Documents/u-admin");

    let (status, alice) = s.get_user_docs(Some(ALICE), Some("user")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        alice["library"].is_null(),
        "a regular user's root shows 我的文档, not the container: {alice}"
    );
    assert_eq!(alice["home"]["name"], ALICE);
    assert_eq!(alice["home_path"], "Documents/u-alice");
}

#[tokio::test]
async fn no_account_gets_no_area() {
    let s = spawn().await;
    for (actor, role) in [(None, None), (Some("human"), None)] {
        let (status, body) = s.get_user_docs(actor, role).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["library"].is_null() && body["home"].is_null(), "{body}");
    }
}

#[tokio::test]
async fn resolve_is_idempotent_across_calls() {
    let s = spawn().await;
    let (_, first) = s.get_user_docs(Some(ALICE), Some("user")).await;
    let (_, second) = s.get_user_docs(Some(ALICE), Some("user")).await;
    assert_eq!(dir_id(&first["home"]), dir_id(&second["home"]));

    let (_, admin) = s.get_user_docs(Some(ADMIN), Some("admin")).await;
    let (status, tree) = s
        .list_dirs(dir_id(&admin["library"]), ADMIN, "admin")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        tree["dirs"].as_array().unwrap().len(),
        2,
        "exactly u-alice and u-admin exist: {tree}"
    );
}

#[tokio::test]
async fn admin_provisions_from_the_roster_and_others_may_not() {
    let s = spawn().await;
    let (status, body) = s.ensure_homes(ADMIN, "admin", &[ALICE, BOB]).await;
    assert_eq!(status, StatusCode::OK);
    let homes = body["homes"].as_array().unwrap();
    assert_eq!(homes.len(), 2);
    assert_eq!(homes[0]["user_id"], ALICE);
    assert_eq!(homes[0]["dir"]["name"], ALICE);
    assert_eq!(homes[0]["created"], true);

    // Idempotent: the second call reports the same directories, created=false.
    let (_, again) = s.ensure_homes(ADMIN, "admin", &[ALICE, BOB]).await;
    assert_eq!(again["homes"][0]["dir"]["dir_id"], homes[0]["dir"]["dir_id"]);
    assert_eq!(again["homes"][0]["created"], false);

    // A plain user may not mint directories for other accounts.
    let (status, _) = s.ensure_homes(ALICE, "user", &[BOB]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn one_users_home_is_invisible_to_another() {
    let s = spawn().await;
    s.ensure_homes(ADMIN, "admin", &[ALICE, BOB]).await;
    let (_, admin) = s.get_user_docs(Some(ADMIN), Some("admin")).await;
    let (_, alice) = s.get_user_docs(Some(ALICE), Some("user")).await;
    let alice_home = dir_id(&alice["home"]).to_string();

    // Alice cannot even list her own home? She can — she owns it.
    let (status, _) = s.list_dirs(&alice_home, ALICE, "user").await;
    assert_eq!(status, StatusCode::OK);

    // Bob cannot read it.
    let (status, _) = s.list_dirs(&alice_home, BOB, "user").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The container is admin-only: Bob cannot read the whole shelf either.
    let (status, _) = s
        .list_dirs(dir_id(&admin["library"]), BOB, "user")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn platform_nodes_refuse_structural_operations() {
    let s = spawn().await;
    let (_, alice) = s.get_user_docs(Some(ALICE), Some("user")).await;
    let home = dir_id(&alice["home"]).to_string();

    // Rename / move / delete of a personal home would break the path that
    // every bound app document already carries.
    let rename = s
        .client
        .patch(format!("{}/dirs/{}/name", s.base, home))
        .header("x-actor", ADMIN)
        .header(acowork_core::auth::AUTH_ROLE_HEADER, "admin")
        .json(&serde_json::json!({ "new_name": "renamed" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rename.status(), StatusCode::FORBIDDEN, "rename");

    let moved = s
        .client
        .post(format!("{}/dirs/{}/move", s.base, home))
        .header("x-actor", ADMIN)
        .header(acowork_core::auth::AUTH_ROLE_HEADER, "admin")
        .json(&serde_json::json!({ "target_parent_dir_id": "root" }))
        .send()
        .await
        .unwrap();
    assert_eq!(moved.status(), StatusCode::FORBIDDEN, "move");

    let resp = s
        .client
        .delete(format!("{}/dirs/{}", s.base, home))
        .header("x-actor", ADMIN)
        .header(acowork_core::auth::AUTH_ROLE_HEADER, "admin")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // The home still resolves to the same directory afterwards.
    let (_, still) = s.get_user_docs(Some(ALICE), Some("user")).await;
    assert_eq!(dir_id(&still["home"]), home);
}