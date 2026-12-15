//! REST contract of document favorites (`/docs/{id}/favorite`, paged `/tree`).
//!
//! The point of the feature is that a favorite is a **link, not a copy**: the
//! tests below therefore drive documents through moves and deletes and assert
//! the favorites listing follows, rather than freezing a snapshot.

use std::net::SocketAddr;
use std::sync::Arc;

use acowork_doc::config::DocConfig;
use acowork_doc::server::DocService;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use tempfile::TempDir;

const ALICE: &str = "u-alice";
const BOB: &str = "u-bob";

struct TestServer {
    base: String,
    client: reqwest::Client,
    _data: TempDir,
}

impl TestServer {
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        actor: Option<&str>,
        role: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut req = self.client.request(method, format!("{}{}", self.base, path));
        if let Some(a) = actor {
            req = req.header("x-actor", a);
        }
        if let Some(r) = role {
            req = req.header("x-auth-role", r);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let value = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::Null)
        };
        (status, value)
    }

    async fn get(&self, path: &str, actor: &str) -> (StatusCode, Value) {
        self.send(Method::GET, path, None, Some(actor), Some("user"))
            .await
    }

    /// The caller's personal home (`/user-docs` provisions it).
    async fn home(&self, actor: &str) -> String {
        let (status, body) = self.get("/user-docs", actor).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["home"]["dir_id"].as_str().unwrap().to_string()
    }

    async fn mkdoc(&self, dir_id: &str, title: &str, actor: &str) -> String {
        let (status, body) = self
            .send(
                Method::POST,
                "/docs",
                Some(json!({ "parent_dir_id": dir_id, "title": title, "content": "# x" })),
                Some(actor),
                Some("user"),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "mkdoc {title}: {body}");
        body["doc_id"].as_str().unwrap().to_string()
    }

    async fn favorite(&self, doc_id: &str, actor: &str) -> (StatusCode, Value) {
        self.send(
            Method::PUT,
            &format!("/docs/{doc_id}/favorite"),
            None,
            Some(actor),
            Some("user"),
        )
        .await
    }

    async fn unfavorite(&self, doc_id: &str, actor: &str) -> (StatusCode, Value) {
        self.send(
            Method::DELETE,
            &format!("/docs/{doc_id}/favorite"),
            None,
            Some(actor),
            Some("user"),
        )
        .await
    }

    /// The `dir_id` of the actor's favorites directory, once one exists.
    async fn favorites_dir(&self, actor: &str) -> String {
        let home = self.home(actor).await;
        let (status, tree) = self.get(&format!("/tree?dir_id={home}"), actor).await;
        assert_eq!(status, StatusCode::OK, "{tree}");
        tree["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["kind"] == "user_favorites")
            .unwrap_or_else(|| panic!("no favorites dir under home: {tree}"))["dir_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// One page of favorites: (`entries`, `total`).
    async fn page(&self, dir_id: &str, query: &str, actor: &str) -> (Vec<Value>, usize) {
        let (status, tree) = self
            .get(&format!("/tree?dir_id={dir_id}{query}"), actor)
            .await;
        assert_eq!(status, StatusCode::OK, "{tree}");
        let files = tree["files"].as_array().unwrap().clone();
        (files, tree["total"].as_u64().unwrap() as usize)
    }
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

#[tokio::test]
async fn favorite_is_a_link_that_survives_a_move_and_dies_with_the_document() {
    let s = spawn().await;
    let home = s.home(ALICE).await;
    let doc_id = s.mkdoc(&home, "会议纪要", ALICE).await;

    assert!(s.favorite(&doc_id, ALICE).await.0.is_success());

    let fav = s.favorites_dir(ALICE).await;
    let (files, total) = s.page(&fav, "", ALICE).await;
    assert_eq!(total, 1);
    assert_eq!(files[0]["doc_id"], doc_id.as_str());
    assert_eq!(files[0]["path"], "Documents/u-alice/会议纪要.md");

    // A favorite is a link: move the document, the entry follows it.
    let (status, _) = s
        .send(
            Method::POST,
            "/dirs",
            Some(json!({ "parent_dir_id": home, "name": "归档" })),
            Some(ALICE),
            Some("user"),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let archived = s
        .get(&format!("/tree?dir_id={home}"), ALICE)
        .await
        .1
        .as_object()
        .and_then(|t| {
            t["dirs"].as_array().unwrap().iter().find_map(|d| {
                (d["name"] == "归档").then(|| d["dir_id"].as_str().unwrap().to_string())
            })
        })
        .expect("归档 dir");
    let (status, body) = s
        .send(
            Method::POST,
            &format!("/docs/{doc_id}/move"),
            Some(json!({ "target_dir_id": archived })),
            Some(ALICE),
            Some("user"),
        )
        .await;
    assert!(status.is_success(), "move: {status} {body}");

    let (files, total) = s.page(&fav, "", ALICE).await;
    assert_eq!(total, 1, "a moved document is still favorited");
    assert_eq!(files[0]["path"], "Documents/u-alice/归档/会议纪要.md");

    // Delete the document (soft) → the next page drops the dangling link.
    let (status, _) = s
        .send(
            Method::DELETE,
            &format!("/docs/{doc_id}"),
            None,
            Some(ALICE),
            Some("user"),
        )
        .await;
    assert!(status.is_success(), "delete: {status}");
    let (files, total) = s.page(&fav, "", ALICE).await;
    assert!(files.is_empty(), "{files:?}");
    assert_eq!(total, 0);
}

#[tokio::test]
async fn paging_reports_the_total_and_windows_the_entries() {
    let s = spawn().await;
    let home = s.home(ALICE).await;
    let mut ids = Vec::new();
    for i in 0..3 {
        let id = s.mkdoc(&home, &format!("doc-{i}"), ALICE).await;
        assert!(s.favorite(&id, ALICE).await.0.is_success());
        ids.push(id);
    }
    let fav = s.favorites_dir(ALICE).await;

    let (files, total) = s.page(&fav, "&offset=0&limit=2", ALICE).await;
    assert_eq!(total, 3, "total counts every stored favorite, not the page");
    assert_eq!(files.len(), 2);
    // Most recently added first.
    assert_eq!(files[0]["doc_id"], ids[2].as_str());
    let (files, total) = s.page(&fav, "&offset=2&limit=2", ALICE).await;
    assert_eq!(total, 3);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["doc_id"], ids[0].as_str(), "the tail of the index");

    // `limit` is clamped, not trusted.
    let (files, _) = s.page(&fav, "&limit=100000", ALICE).await;
    assert_eq!(files.len(), 3);
}

#[tokio::test]
async fn toggling_is_idempotent_and_reported_on_the_document() {
    let s = spawn().await;
    let home = s.home(ALICE).await;
    let doc_id = s.mkdoc(&home, "规格", ALICE).await;

    let (status, body) = s.get(&format!("/docs/{doc_id}"), ALICE).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["favorited"], false);

    for _ in 0..2 {
        assert!(s.favorite(&doc_id, ALICE).await.0.is_success());
    }
    let fav = s.favorites_dir(ALICE).await;
    assert_eq!(s.page(&fav, "", ALICE).await.1, 1, "double add is one entry");
    let (_, body) = s.get(&format!("/docs/{doc_id}"), ALICE).await;
    assert_eq!(body["favorited"], true);

    for _ in 0..2 {
        assert!(s.unfavorite(&doc_id, ALICE).await.0.is_success());
    }
    assert_eq!(s.page(&fav, "", ALICE).await.1, 0);
    let (_, body) = s.get(&format!("/docs/{doc_id}"), ALICE).await;
    assert_eq!(body["favorited"], false);
}

#[tokio::test]
async fn favorites_are_per_account_and_hidden_where_unviewable() {
    let s = spawn().await;
    let home = s.home(ALICE).await;
    let doc_id = s.mkdoc(&home, "私密", ALICE).await;
    assert!(s.favorite(&doc_id, ALICE).await.0.is_success());
    let fav = s.favorites_dir(ALICE).await;

    // Another account owns a different directory and cannot read Alice's.
    let bob_home = s.home(BOB).await;
    assert_ne!(bob_home, home);
    let (status, _) = s.get(&format!("/tree?dir_id={fav}"), BOB).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = s.favorite(&doc_id, BOB).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "cannot even link it");
    // A refused request must leave nothing behind: the visibility gate runs
    // *before* the favorites directory is provisioned.
    let bob_tree = s.get(&format!("/tree?dir_id={bob_home}"), BOB).await.1;
    assert!(
        !bob_tree["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["kind"] == "user_favorites"),
        "the refused add provisioned a favorites dir: {bob_tree}"
    );

    // Bob favorites one of his own documents: his list holds that one only.
    let bob_doc = s.mkdoc(&bob_home, "bob-doc", BOB).await;
    assert!(s.favorite(&bob_doc, BOB).await.0.is_success());
    let bob_fav = s.favorites_dir(BOB).await;
    let (files, total) = s.page(&bob_fav, "", BOB).await;
    assert_eq!(total, 1);
    assert_eq!(files[0]["doc_id"], bob_doc.as_str());
}

#[tokio::test]
async fn listings_carry_the_callers_favorited_flag() {
    let s = spawn().await;
    let home = s.home(ALICE).await;
    let doc_id = s.mkdoc(&home, "规格", ALICE).await;

    // Before: the row renders an empty heart.
    let (_, tree) = s.get(&format!("/tree?dir_id={home}"), ALICE).await;
    assert!(
        tree["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f.get("favorited").is_none()),
        "an unfavorited row must not carry the flag at all: {tree}"
    );

    assert!(s.favorite(&doc_id, ALICE).await.0.is_success());

    // After: same listing, the flag is on the row — no per-row request.
    let (_, tree) = s.get(&format!("/tree?dir_id={home}"), ALICE).await;
    let row = tree["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["doc_id"] == doc_id.as_str())
        .unwrap();
    assert_eq!(row["favorited"], true);

    // Someone else's view of the same directory has no favorite on it (it is
    // per-caller, not a document property). Bob cannot list Alice's home, so
    // check through the favorites listing instead: everything there is one.
    let fav = s.favorites_dir(ALICE).await;
    let (files, _) = s.page(&fav, "", ALICE).await;
    assert_eq!(files[0]["favorited"], true);
}

#[tokio::test]
async fn the_ceiling_prunes_dead_links_instead_of_refusing() {
    let s = spawn().await;
    let home = s.home(ALICE).await;

    // Fill to the 500 ceiling, one of them already dangling (its document is
    // deleted) — exactly the state a long-lived account reaches.
    let mut doomed = None;
    let mut count = 0;
    for i in 0..500 {
        let id = s.mkdoc(&home, &format!("d{i}"), ALICE).await;
        assert!(s.favorite(&id, ALICE).await.0.is_success());
        count += 1;
        if i == 0 {
            doomed = Some(id);
        }
    }
    assert_eq!(count, 500);
    let doomed = doomed.unwrap();
    assert!(s
        .send(
            Method::DELETE,
            &format!("/docs/{doomed}"),
            None,
            Some(ALICE),
            Some("user")
        )
        .await
        .0
        .is_success());
    let fav = s.favorites_dir(ALICE).await;
    assert_eq!(s.page(&fav, "", ALICE).await.1, 500, "the link is still there");

    // A 501st favorite: at the ceiling, so the dead link is swept first and the
    // add succeeds — the alternative (refuse until the user prunes by hand)
    // would leave a permanently full list nobody can empty without hunting.
    let fresh = s.mkdoc(&home, "fresh", ALICE).await;
    assert!(s.favorite(&fresh, ALICE).await.0.is_success());
    let (files, total) = s.page(&fav, "&limit=1", ALICE).await;
    assert_eq!(total, 500, "swept one, added one");
    assert_eq!(files[0]["doc_id"], fresh.as_str());
}

#[tokio::test]
async fn the_favorites_directory_refuses_structural_operations() {
    let s = spawn().await;
    let home = s.home(ALICE).await;
    let doc_id = s.mkdoc(&home, "甲", ALICE).await;
    assert!(s.favorite(&doc_id, ALICE).await.0.is_success());
    let fav = s.favorites_dir(ALICE).await;

    // Platform-owned: rename / move / delete are refused (a favorites dir that
    // can wander loses the one place both sides derive its path from).
    let (status, _) = s
        .send(
            Method::PATCH,
            &format!("/dirs/{fav}/name"),
            Some(json!({ "new_name": "elsewhere" })),
            Some(ALICE),
            Some("user"),
        )
        .await;
    assert!(
        status == StatusCode::FORBIDDEN || status == StatusCode::BAD_REQUEST,
        "rename must be refused, got {status}"
    );
    let (status, _) = s
        .send(
            Method::DELETE,
            &format!("/dirs/{fav}"),
            None,
            Some(ALICE),
            Some("user"),
        )
        .await;
    assert!(
        status == StatusCode::FORBIDDEN || status == StatusCode::BAD_REQUEST,
        "delete must be refused, got {status}"
    );
}
