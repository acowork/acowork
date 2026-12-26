//! End-to-end REST integration tests over a real TCP server (D1-10).
//!
//! Each test boots the full axum router (REST + `/health`) on an ephemeral
//! port with a fresh temp data dir, then drives it with reqwest:
//!
//! - docs: create / read / update (+409) / rename / move / delete-to-trash
//! - dirs: create / tree / cross-dir move + rollback
//! - review flow: submit → approve merges (version+1) / reject keeps note /
//!   pre-empted base → 409 / double review → 409
//! - trash: restore round-trip; purge
//! - guards: invalid ids are rejected with the JSON error envelope
//! - search: keyword hits title and body

use std::net::SocketAddr;
use std::sync::Arc;

use acowork_doc::config::DocConfig;
use acowork_doc::server::DocService;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tempfile::TempDir;

/// A live doc server on `127.0.0.1:<ephemeral>` with an isolated data dir.
struct TestServer {
    base: String,
    client: reqwest::Client,
    _data: TempDir,
}

async fn spawn() -> TestServer {
    let data = TempDir::new().unwrap();
    let config = DocConfig {
        data_dir: data.path().to_path_buf(),
        ..DocConfig::default()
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
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = self
            .client
            .request(method, format!("{}{}", self.base, path));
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

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.send(Method::GET, path, None).await
    }
    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(Method::POST, path, Some(body)).await
    }
    async fn put(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(Method::PUT, path, Some(body)).await
    }
    async fn patch(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(Method::PATCH, path, Some(body)).await
    }
    async fn delete(&self, path: &str) -> (StatusCode, Value) {
        self.send(Method::DELETE, path, None).await
    }

    /// Create a subdirectory and return its `dir_id`.
    async fn mkdir(&self, parent: &str, name: &str) -> String {
        let (status, body) = self
            .post("/dirs", json!({ "parent_dir_id": parent, "name": name }))
            .await;
        assert_eq!(status, StatusCode::CREATED, "mkdir {name}: {body}");
        body["dir_id"].as_str().unwrap().to_string()
    }

    /// Create a document under `dir_id` and return its `doc_id`.
    async fn mkdoc(&self, dir_id: &str, title: &str, content: &str) -> String {
        let (status, body) = self
            .post(
                "/docs",
                json!({ "parent_dir_id": dir_id, "title": title, "content": content }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "mkdoc {title}: {body}");
        body["doc_id"].as_str().unwrap().to_string()
    }

    fn error_code(body: &Value) -> String {
        body["error"]["code"].as_str().unwrap_or("").to_string()
    }
}

// ── docs: CRUD + optimistic-version 409 ────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn doc_crud_lifecycle_with_version_conflicts() {
    let srv = spawn().await;

    // Create at root.
    let (status, body) = srv
        .post(
            "/docs",
            json!({ "parent_dir_id": "root", "title": "PRD", "content": "# v1" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let doc_id = body["doc_id"].as_str().unwrap().to_string();
    assert_eq!(body["version"], 1);

    // Read back.
    let (status, body) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["content"], "# v1");
    assert_eq!(body["meta"]["name"], "PRD");

    // Happy-path update: base_version matches → version 2.
    let (status, body) = srv
        .put(
            &format!("/docs/{doc_id}"),
            json!({ "base_version": 1, "content": "# v2" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], 2);

    // Stale update: base_version 1 no longer matches → 409.
    let (status, body) = srv
        .put(
            &format!("/docs/{doc_id}"),
            json!({ "base_version": 1, "content": "# stale" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(TestServer::error_code(&body), "version_conflict");
    assert_eq!(body["error"]["details"], Value::Null); // code + message contract

    // Concurrent last-writer-wins is safe: doc still v2.
    let (_, body) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(body["meta"]["version"], 2);

    // Rename keeps content; then delete lands in trash (404 on read).
    let (status, _) = srv
        .patch(
            &format!("/docs/{doc_id}/title"),
            json!({ "base_version": 2, "new_title": "PRD-2026" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = srv.delete(&format!("/docs/{doc_id}")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn doc_create_rejects_invalid_name_and_duplicate() {
    let srv = spawn().await;
    // Duplicate name in the same dir → 409 name_conflict.
    srv.mkdoc("root", "计划", "a").await;
    let (status, body) = srv
        .post(
            "/docs",
            json!({ "parent_dir_id": "root", "title": "计划", "content": "b" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(TestServer::error_code(&body), "name_conflict");

    // Traversal-ish title → 400.
    let (status, body) = srv
        .post(
            "/docs",
            json!({ "parent_dir_id": "root", "title": "../evil", "content": "x" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

// ── dirs: tree + cross-dir move + rollback ─────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn dir_tree_and_cross_dir_move() {
    let srv = spawn().await;
    let proj_a = srv.mkdir("root", "项目A").await;
    let proj_b = srv.mkdir("root", "项目B").await;
    let doc = srv.mkdoc(&proj_a, "纪要", "hello").await;

    // Root tree lists both dirs.
    let (status, body) = srv.get("/tree?dir_id=root").await;
    assert_eq!(status, StatusCode::OK);
    let dirs = body["dirs"].as_array().unwrap();
    assert_eq!(dirs.len(), 2);
    assert!(dirs.iter().any(|d| d["dir_id"] == proj_a.as_str()));

    // Move doc A → B: path updates, read still works from the new home.
    let (status, body) = srv
        .post(
            &format!("/docs/{doc}/move"),
            json!({ "target_dir_id": proj_b, "overwrite": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // 边界的 `path` 是人读路径（P1）：`项目B/纪要.md`，且**不含**内部 dir_id。
    let (status, body) = srv.get(&format!("/docs/{doc}")).await;
    assert_eq!(status, StatusCode::OK);
    let path = body["path"].as_str().unwrap();
    assert_eq!(path, "项目B/纪要.md", "doc should now live under B: {body}");
    assert!(!path.contains(&proj_b), "path 泄漏了内部 dir_id: {path}");

    // Move to a non-existent directory fails cleanly (404) and the source
    // document remains readable — no partial state.
    let ghost = "dir-ffffffffffff";
    let (status, body) = srv
        .post(
            &format!("/docs/{doc}/move"),
            json!({ "target_dir_id": ghost, "overwrite": false }),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _) = srv.get(&format!("/docs/{doc}")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "source doc must survive a failed move"
    );
}

// ── review flow: submit → approve / reject / pre-empted / double ────────

#[tokio::test(flavor = "multi_thread")]
async fn review_approve_merges_and_bumps_version() {
    let srv = spawn().await;
    let doc = srv.mkdoc("root", "会议纪要", "# 会议纪要 v1").await;

    // Agent submits an update based on v1.
    let (status, body) = srv
        .post(
            "/requests",
            json!({
                "doc_id": doc,
                "base_version": 1,
                "content": "# 会议纪要 v2（agent 提案）",
                "submitted_by": "agent:com.example.agent",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let request_id = body["request_id"].as_str().unwrap().to_string();
    assert_eq!(body["status"], "pending");

    // Review queue shows it under pending.
    let (status, body) = srv.get("/requests?status=pending").await;
    assert_eq!(status, StatusCode::OK);
    // 列表接口统一吐信封（`acowork_core::list_page::ListPage`）。
    assert_eq!(body["items"].as_array().unwrap().len(), 1);

    // Approve → merged into the doc at version 2.
    let (status, body) = srv
        .post(
            &format!("/requests/{request_id}/approve"),
            json!({ "reviewed_by": "human:zhang", "note": "合理" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["doc_version"], 2);
    assert_eq!(body["request"]["status"], "approved");

    let (_, body) = srv.get(&format!("/docs/{doc}")).await;
    assert_eq!(body["meta"]["version"], 2);
    assert_eq!(body["content"], "# 会议纪要 v2（agent 提案）");

    // Per-doc history lists the approved request.
    let (status, body) = srv.get(&format!("/docs/{doc}/requests")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["status"], "approved");

    // Double-review is refused.
    let (status, body) = srv
        .post(
            &format!("/requests/{request_id}/approve"),
            json!({ "reviewed_by": "human:zhang" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(TestServer::error_code(&body), "already_reviewed");
}

#[tokio::test(flavor = "multi_thread")]
async fn review_reject_keeps_note_and_doc_untouched() {
    let srv = spawn().await;
    let doc = srv.mkdoc("root", "API 设计", "v1").await;
    let (_, body) = srv
        .post(
            "/requests",
            json!({ "doc_id": doc, "base_version": 1, "content": "v2 提案", "submitted_by": "agent:x" }),
        )
        .await;
    let request_id = body["request_id"].as_str().unwrap().to_string();

    let (status, body) = srv
        .post(
            &format!("/requests/{request_id}/reject"),
            json!({ "reviewed_by": "human:li", "note": "设计有冲突" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "rejected");
    assert_eq!(body["review_note"], "设计有冲突");

    let (_, body) = srv.get(&format!("/docs/{doc}")).await;
    assert_eq!(body["meta"]["version"], 1, "reject must not touch the doc");
}

#[tokio::test(flavor = "multi_thread")]
async fn review_preempted_base_returns_conflict_and_stays_pending() {
    let srv = spawn().await;
    let doc = srv.mkdoc("root", "周报", "v1").await;

    // Agent A submits based on v1; human directly edits to v2 meanwhile.
    let (_, body) = srv
        .post(
            "/requests",
            json!({ "doc_id": doc, "base_version": 1, "content": "A 提案", "submitted_by": "agent:a" }),
        )
        .await;
    let request_id = body["request_id"].as_str().unwrap().to_string();
    let (status, _) = srv
        .put(
            &format!("/docs/{doc}"),
            json!({ "base_version": 1, "content": "人类 v2" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Approving A now conflicts (base 1 ≠ current 2) → 409, stays pending.
    let (status, body) = srv
        .post(
            &format!("/requests/{request_id}/approve"),
            json!({ "reviewed_by": "human:zhang" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(TestServer::error_code(&body), "version_conflict");
    let (_, body) = srv.get(&format!("/requests/{request_id}")).await;
    assert_eq!(body["status"], "pending");

    // Re-submission on the new base succeeds and merges.
    let (status, body) = srv
        .post(
            "/requests",
            json!({ "doc_id": doc, "base_version": 2, "content": "A 重提 v3", "submitted_by": "agent:a" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let request_id2 = body["request_id"].as_str().unwrap().to_string();
    let (status, _) = srv
        .post(
            &format!("/requests/{request_id2}/approve"),
            json!({ "reviewed_by": "human:zhang" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

// ── trash: delete → list → restore round-trip ──────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn trash_delete_list_restore_round_trip() {
    let srv = spawn().await;
    let sub = srv.mkdir("root", "归档").await;
    let doc = srv.mkdoc(&sub, "旧计划", "# 旧计划内容").await;

    let (status, _) = srv.delete(&format!("/docs/{doc}")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = srv.get("/trash").await;
    assert_eq!(status, StatusCode::OK);
    let slot = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["doc_id"] == doc)
        .expect("slot in trash");
    let trash_id = slot["trash_id"].as_str().unwrap().to_string();
    assert_eq!(slot["original_dir_id"], sub);

    // Restore re-creates under the original directory with full content.
    let (status, body) = srv
        .post(&format!("/trash/{trash_id}/restore"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let new_doc = body["doc_id"].as_str().unwrap().to_string();
    assert_ne!(new_doc, doc, "restore mints a fresh doc_id");
    let (status, body) = srv.get(&format!("/docs/{new_doc}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["content"], "# 旧计划内容");

    let (status, body) = srv.get("/trash").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["items"].as_array().unwrap().iter().all(|s| s["doc_id"] != doc),
        "restored slot must be dropped"
    );
}

// ── guards: invalid ids → unified JSON error envelope ───────────────────

#[tokio::test(flavor = "multi_thread")]
async fn invalid_ids_return_json_error_envelope() {
    let srv = spawn().await;

    // Malformed doc id (not `doc-` + hex).
    let (status, body) = srv.get("/docs/not-a-real-id").await;
    assert!(
        status.is_client_error(),
        "malformed id must be a 4xx, got {status}"
    );
    assert_eq!(TestServer::error_code(&body), "not_found");

    // Unknown but well-formed ids → 404 not_found.
    let (status, body) = srv.get("/docs/doc-ffffffffffff").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(TestServer::error_code(&body), "not_found");

    // Unknown request id.
    let (status, body) = srv.get("/requests/r-ffffffffffff").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(TestServer::error_code(&body), "not_found");
}

// ── search: keyword hits title and body ─────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn search_hits_title_and_body_across_dirs() {
    let srv = spawn().await;
    let a = srv.mkdir("root", "组A").await;
    srv.mkdoc("root", "产品方案PRD", "# 产品方案 v1").await;
    srv.mkdoc(&a, "会议纪要", "讨论了发布方案与回滚策略").await;
    srv.mkdoc("root", "无关笔记", "今天天气不错").await;

    // "方案" hits the PRD title (10) + its body (1) and the 纪要 body (1).
    let (status, body) = srv.get("/search?keyword=方案").await;
    assert_eq!(status, StatusCode::OK);
    let hits = body["items"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{body}");
    assert_eq!(hits[0]["name"], "产品方案PRD");
    assert_eq!(hits[0]["score"], 11, "title 10 + body 1: {body}");
    assert_eq!(hits[1]["name"], "会议纪要");
    assert_eq!(hits[1]["score"], 1);
    assert!(!hits[1]["snippet"].as_str().unwrap().is_empty());

    // Miss → empty page (not an error).
    let (status, body) = srv.get("/search?keyword=不存在的关键词xyz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 0);
}

// ── request-size limits (413 payload_too_large) ─────────────────────────
//
// Two ceilings, two failure modes, both of which used to be lies:
//   * the wire ceiling (axum's `DefaultBodyLimit`, 2 MiB) rejected with a
//     plain-text body before any handler ran, so `max_doc_size_bytes` never
//     took effect and the caller could not tell "too large" from "bad JSON";
//   * the document ceiling had no enforcement at all on some paths.
// These tests pin the observable behaviour of both, through the real router.

/// A server with a deliberately tiny document limit so the ceilings are cheap
/// to cross (`DocConfig::max_doc_size_bytes` is the only knob).
async fn spawn_with_limit(max_doc_size_bytes: usize) -> TestServer {
    let data = TempDir::new().unwrap();
    let config = DocConfig {
        data_dir: data.path().to_path_buf(),
        max_doc_size_bytes,
        ..DocConfig::default()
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

#[tokio::test(flavor = "multi_thread")]
async fn wire_body_over_the_transport_ceiling_returns_the_json_envelope() {
    let limit = 1024usize;
    let srv = spawn_with_limit(limit).await;
    // Comfortably over `transport_ceiling(1024)` = 1024*6 + 64 KiB.
    let ceiling = acowork_doc::limit::transport_ceiling(limit);
    let body = json!({
        "parent_dir_id": "root",
        "title": "huge",
        "content": "x".repeat(ceiling + 1),
    });
    let (status, resp) = srv.post("/docs", body).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{resp}");
    assert_eq!(TestServer::error_code(&resp), "payload_too_large");
    // The envelope carries `code` / `message` / `required`: the numbers
    // ride in the message, so the caller can still report them.
    let message = resp["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains(&limit.to_string()), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn document_over_the_decoded_limit_is_rejected_even_though_the_body_fits() {
    let limit = 1024usize;
    let srv = spawn_with_limit(limit).await;
    // One byte over the *document* limit. The JSON envelope is small (ASCII,
    // no escapes), so the wire ceiling is nowhere near tripped: this asserts
    // the decoded check, which is the one the config promises.
    let content = "x".repeat(limit + 1);
    assert!(content.len() < acowork_doc::limit::transport_ceiling(limit));
    let (status, resp) = srv
        .post(
            "/docs",
            json!({ "parent_dir_id": "root", "title": "big", "content": content }),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{resp}");
    assert_eq!(TestServer::error_code(&resp), "payload_too_large");
    let message = resp["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains(&(limit + 1).to_string()), "{message}");
    assert!(message.contains(&limit.to_string()), "{message}");

    // Exactly at the limit is accepted — the boundary is inclusive.
    let doc_id = srv.mkdoc("root", "at-limit", &"y".repeat(limit)).await;
    let (status, body) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["content"].as_str().unwrap().len(), limit);
}

#[tokio::test(flavor = "multi_thread")]
async fn update_and_submit_share_the_document_ceiling() {
    let limit = 1024usize;
    let srv = spawn_with_limit(limit).await;
    let doc_id = srv.mkdoc("root", "PRD", "small").await;

    // PUT (direct human update)
    let (status, resp) = srv
        .put(
            &format!("/docs/{doc_id}"),
            json!({ "base_version": 1, "content": "z".repeat(limit + 1) }),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{resp}");
    assert_eq!(TestServer::error_code(&resp), "payload_too_large");

    // POST /docs/{id}/requests (agent proposal → human review). The proposal
    // is stored, so it must obey the same ceiling rather than smuggling an
    // oversized body in through the review queue.
    let (status, resp) = srv
        .post(
            "/requests",
            json!({
                "doc_id": doc_id,
                "base_version": 1,
                "content": "w".repeat(limit + 1),
                "submitted_by": "inst-0000-0000-0000-0000-000000000001",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{resp}");
    assert_eq!(TestServer::error_code(&resp), "payload_too_large");
}

// ── refs/validate: batch reference validation (plan §7 G4) ─────────────

#[tokio::test(flavor = "multi_thread")]
async fn validate_refs_resolves_ids_and_paths_and_reports_missing() {
    let srv = spawn().await;
    let root = acowork_doc::types::ROOT_DIR_ID;
    let dir = srv.mkdir(root, "研发").await;
    let doc = srv.mkdoc(&dir, "纪要", "内容").await;

    // A doc id, a library path, a missing path, and a malformed ref go in
    // together; each gets its own honest answer, in input order.
    let (status, resp) = srv
        .post(
            "/refs/validate",
            json!({ "refs": [doc.as_str(), "研发/纪要.md", "研发/不存在.md", "无后缀"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    let results = resp["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    assert_eq!(results[0]["status"], "found");
    assert_eq!(results[0]["doc_id"], doc.as_str());
    assert_eq!(results[0]["path"], "研发/纪要.md");
    assert_eq!(results[1]["status"], "found");
    assert_eq!(results[1]["doc_id"], doc.as_str());
    // The path form reports the canonical path the panel links against.
    assert_eq!(results[1]["path"], "研发/纪要.md");
    assert_eq!(results[2]["status"], "not_found");
    assert!(results[2].get("doc_id").is_none());
    assert_eq!(results[3]["status"], "invalid");
    assert_eq!(resp["all_found"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn validate_refs_root_path_and_empty_batch() {
    let srv = spawn().await;
    let root = acowork_doc::types::ROOT_DIR_ID;
    srv.mkdoc(root, "顶层", "x").await;

    // A root-level path (no directory chain) resolves.
    let (status, resp) = srv
        .post("/refs/validate", json!({ "refs": ["顶层.md"] }))
        .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["results"][0]["status"], "found");
    assert_eq!(resp["results"][0]["path"], "顶层.md");
    assert_eq!(resp["all_found"], true);

    // An empty batch is legal and answers with an empty list — the PM side
    // never calls with zero refs, but the endpoint must not error.
    let (status, resp) = srv.post("/refs/validate", json!({ "refs": [] })).await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["results"].as_array().unwrap().len(), 0);
    assert_eq!(resp["all_found"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn validate_refs_rejects_oversized_batch() {
    let srv = spawn().await;
    let refs: Vec<String> = (0..51).map(|i| format!("doc-{i}")).collect();
    let (status, resp) = srv.post("/refs/validate", json!({ "refs": refs })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
}

// ── G5: review receipt push to the Gateway (plan §7) ──────────────────

/// A stub Gateway that records every `POST /api/intents/doc-review` body.
/// A doc server pointed at it answers reviews with a receipt push.
struct StubGateway {
    base: String,
    seen: Arc<std::sync::Mutex<Vec<Value>>>,
}

async fn stub_gateway() -> StubGateway {
    let seen: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let app = axum::Router::new().route(
        "/api/intents/doc-review",
        axum::routing::post(move |axum::Json(b): axum::Json<Value>| {
            let sink = Arc::clone(&sink);
            async move {
                sink.lock().unwrap().push(b);
                axum::Json(json!({ "status": "delivered" }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    StubGateway {
        base: format!("http://{addr}"),
        seen,
    }
}

/// Boot a doc server whose `gateway_url` points at `gw`.
async fn spawn_with_gateway(gw_url: &str) -> TestServer {
    let data = TempDir::new().unwrap();
    let config = DocConfig {
        data_dir: data.path().to_path_buf(),
        gateway_url: Some(gw_url.to_string()),
        gateway_token: Some("svc-token".to_string()),
        ..DocConfig::default()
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

async fn wait_for_receipts(seen: &Arc<std::sync::Mutex<Vec<Value>>>, n: usize) -> Vec<Value> {
    for _ in 0..100 {
        let got = seen.lock().unwrap().clone();
        if got.len() >= n {
            return got;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("receipt push did not arrive within 5s (have {n} expected)");
}

/// Submit a proposal from an agent-addressable `submitted_by` and approve it.
async fn approve_one(srv: &TestServer) -> String {
    let doc = srv.mkdoc("root", "方案", "# v1").await;
    let (_, body) = srv
        .post(
            "/requests",
            json!({
                "doc_id": doc,
                "base_version": 1,
                "content": "# v2",
                "submitted_by": "422c3696-c762-4e19-b8fd-bdec5eb6b1bb",
            }),
        )
        .await;
    let request_id = body["request_id"].as_str().unwrap().to_string();
    let (status, body) = srv
        .post(
            &format!("/requests/{request_id}/approve"),
            json!({ "reviewed_by": "human:zhang", "note": "合理" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    request_id
}

#[tokio::test(flavor = "multi_thread")]
async fn approve_pushes_receipt_with_request_id_path_and_result() {
    let gw = stub_gateway().await;
    let srv = spawn_with_gateway(&gw.base).await;
    let request_id = approve_one(&srv).await;

    let receipts = wait_for_receipts(&gw.seen, 1).await;
    let r = &receipts[0];
    // The three fields the card requires: request_id + target path + result.
    assert_eq!(r["request_id"], request_id);
    assert_eq!(r["result"], "approved");
    assert_eq!(r["path"], "方案.md");
    assert_eq!(r["submitted_by"], "422c3696-c762-4e19-b8fd-bdec5eb6b1bb");
    assert_eq!(r["reviewed_by"], "human:zhang");
    assert_eq!(r["review_note"], "合理");
}

#[tokio::test(flavor = "multi_thread")]
async fn reject_pushes_receipt_with_rejected_result() {
    let gw = stub_gateway().await;
    let srv = spawn_with_gateway(&gw.base).await;
    let doc = srv.mkdoc("root", "方案", "# v1").await;
    let (_, body) = srv
        .post(
            "/requests",
            json!({
                "doc_id": doc,
                "base_version": 1,
                "content": "# v2",
                "submitted_by": "422c3696-c762-4e19-b8fd-bdec5eb6b1bb",
            }),
        )
        .await;
    let request_id = body["request_id"].as_str().unwrap().to_string();
    let (status, _) = srv
        .post(
            &format!("/requests/{request_id}/reject"),
            json!({ "reviewed_by": "human:zhang", "note": "口径不对" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let receipts = wait_for_receipts(&gw.seen, 1).await;
    assert_eq!(receipts[0]["request_id"], request_id);
    assert_eq!(receipts[0]["result"], "rejected");
    assert_eq!(receipts[0]["review_note"], "口径不对");
}

/// The receipt is fire-and-forget: a Gateway that refuses (500) must not
/// turn the completed human review into an error response.
#[tokio::test(flavor = "multi_thread")]
async fn receipt_push_failure_does_not_break_approve() {
    let app = axum::Router::new().route(
        "/api/intents/doc-review",
        axum::routing::post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let srv = spawn_with_gateway(&format!("http://{addr}")).await;
    // `approve_one` asserts the 200 + merged version inside its own calls —
    // the point here is that a dead receipt push never surfaces as a
    // review error to the human.
    let request_id = approve_one(&srv).await;
    let (_, body) = srv.get(&format!("/requests/{request_id}")).await;
    assert_eq!(body["status"], "approved");
}

/// Without a Gateway configured (standalone doc), approve works and simply
/// pushes nothing — the pre-G5 behavior, unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn approve_without_gateway_configured_still_works() {
    let srv = spawn().await; // gateway_url = None
    approve_one(&srv).await;
}

// ── libraries: the root's children are libraries, not plain dirs ───────

/// A library is created with icon / description / members / owner in one
/// call, and every part is readable back through the two surfaces that own
/// it: `GET /libraries` (metadata) and `GET /permissions/dir/{id}` (members).
#[tokio::test(flavor = "multi_thread")]
async fn library_create_carries_metadata_members_and_owner() {
    let srv = spawn().await;

    let (status, body) = srv
        .post(
            "/libraries",
            json!({
                "name": "研发",
                "icon": "icon-07",
                "description": "工程团队的文档库",
                "members": ["u-alice", " u-alice "],
                "owner": "u-bob",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let lib_id = body["dir_id"].as_str().unwrap().to_string();
    assert_eq!(body["name"], "研发");
    assert_eq!(body["icon"], "icon-07");
    assert_eq!(body["description"], "工程团队的文档库");
    // Owner transfer runs last and rewrites the creator, which is what the
    // ACL manage gate reads.
    assert_eq!(body["creator"], "u-bob");

    // Members are deduplicated into an explicit `edit` ACL.
    let (status, perms) = srv.get(&format!("/permissions/dir/{lib_id}")).await;
    assert_eq!(status, StatusCode::OK, "{perms}");
    let explicit = perms["explicit"].as_array().unwrap();
    assert_eq!(explicit.len(), 1, "{perms}");
    assert_eq!(explicit[0]["principal"], "u-alice");
    assert_eq!(explicit[0]["role"], "edit");

    // The library list carries the same metadata without loading each node.
    let (status, body) = srv.get("/libraries").await;
    assert_eq!(status, StatusCode::OK);
    let listed = body["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["dir_id"] == lib_id)
        .cloned()
        .expect("created library must be listed");
    assert_eq!(listed["icon"], "icon-07");
    assert_eq!(listed["description"], "工程团队的文档库");
    assert_eq!(listed["creator"], "u-bob");

    // The plain tree still sees it as a root child (one tree, not two).
    let (_, tree) = srv.get("/tree?dir_id=root").await;
    assert!(
        tree["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["dir_id"] == lib_id)
    );
}

/// PATCH is tri-state per field: absent = untouched, `null` = cleared,
/// value = set. A collapsing `Option<String>` would silently make "clear
/// the icon" a no-op.
#[tokio::test(flavor = "multi_thread")]
async fn library_patch_distinguishes_absent_from_null() {
    let srv = spawn().await;
    let (_, body) = srv
        .post(
            "/libraries",
            json!({ "name": "产品", "icon": "icon-03", "description": "old" }),
        )
        .await;
    let lib_id = body["dir_id"].as_str().unwrap().to_string();

    // Clear the icon, keep the description untouched, rename.
    let (status, body) = srv
        .patch(
            &format!("/libraries/{lib_id}"),
            json!({ "name": "产品-2", "icon": null }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "产品-2");
    assert!(body["icon"].is_null(), "icon must be cleared: {body}");
    assert_eq!(body["description"], "old", "absent field is untouched");

    // A nested directory is not a library and must not grow library fields.
    let sub = srv.mkdir(&lib_id, "内部").await;
    let (status, body) = srv
        .patch(&format!("/libraries/{sub}"), json!({ "icon": "icon-01" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(TestServer::error_code(&body), "bad_request");

    // The root itself is not a library.
    let (status, _) = srv.patch("/libraries/root", json!({ "name": "all" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn library_create_rejects_duplicate_and_bad_icon() {
    let srv = spawn().await;
    let (status, _) = srv.post("/libraries", json!({ "name": "同名" })).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, body) = srv.post("/libraries", json!({ "name": "同名" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(TestServer::error_code(&body), "name_conflict");

    let (status, body) = srv
        .post("/libraries", json!({ "name": "坏图标", "icon": "a\u{7}b" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(TestServer::error_code(&body), "bad_request");
}
// ── file import: upload → raw bytes → delete → restore ─────────────────

impl TestServer {
    /// `POST /docs/import?dir_id=…` with a hand-built multipart body (no
    /// extra reqwest feature needed — the wire format is just bytes).
    async fn upload(
        &self,
        dir_id: &str,
        file_name: &str,
        bytes: &[u8],
    ) -> (StatusCode, Value, Vec<u8>) {
        const BOUNDARY: &str = "acowork-doc-test-boundary";
        let mut body: Vec<u8> = Vec::new();
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
        let resp = self
            .client
            .post(format!("{}/docs/import?dir_id={dir_id}", self.base))
            .header(
                "content-type",
                format!("multipart/form-data; boundary={BOUNDARY}"),
            )
            .body(body)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let raw = resp.bytes().await.unwrap().to_vec();
        let value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        (status, value, raw)
    }

    /// Raw bytes of one entry (the endpoint the viewers read).
    async fn file_bytes(&self, doc_id: &str) -> (StatusCode, Option<String>, Vec<u8>) {
        let resp = self
            .client
            .get(format!("{}/docs/{doc_id}/file", self.base))
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let mime = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        (status, mime, resp.bytes().await.unwrap().to_vec())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn import_file_round_trips_bytes_and_survives_the_trash() {
    let srv = spawn().await;
    let dir_id = srv.mkdir("root", "资料").await;

    // Non-UTF-8 bytes on purpose: a pdf is not text, and every path that
    // touches it (store / read / trash / restore) must move bytes around.
    let pdf: Vec<u8> = b"%PDF-1.4\n%\xff\xfe\x00binary".to_vec();
    let (status, body, _) = srv.upload(&dir_id, "设计方案.pdf", &pdf).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let doc_id = body["doc_id"].as_str().unwrap().to_string();
    assert_eq!(body["name"], "设计方案");
    assert_eq!(body["ext"], "pdf", "extension must survive the round-trip");

    // JSON read: no Markdown body, but the meta says it is a file.
    let (status, body) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["content"], "");
    assert_eq!(body["meta"]["ext"], "pdf");

    // Raw bytes: byte-identical, MIME from the extension.
    let (status, mime, bytes) = srv.file_bytes(&doc_id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mime.as_deref(), Some("application/pdf"));
    assert_eq!(bytes, pdf);

    // It is a normal tree entry.
    let (_, tree) = srv.get(&format!("/tree?dir_id={dir_id}")).await;
    assert_eq!(tree["files"][0]["ext"], "pdf");

    // Editing it as Markdown is refused, not silently destructive.
    let (status, body) = srv
        .put(
            &format!("/docs/{doc_id}"),
            json!({ "base_version": 1, "content": "x" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // A same-stem upload collides (one entry per name in a directory).
    let (status, body, _) = srv.upload(&dir_id, "设计方案.pdf", &pdf).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(TestServer::error_code(&body), "name_conflict");

    // Delete → recycle bin → restore: bytes intact, extension intact.
    let (status, _) = srv.delete(&format!("/docs/{doc_id}")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, trash) = srv.get("/trash").await;
    assert_eq!(status, StatusCode::OK);
    let trash_id = trash["items"][0]["trash_id"].as_str().unwrap().to_string();
    assert_eq!(trash["items"][0]["original_name"], "设计方案");
    let (status, restored) = srv
        .post(&format!("/trash/{trash_id}/restore"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["ext"], "pdf");
    let (_, _, back) = srv.file_bytes(restored["doc_id"].as_str().unwrap()).await;
    assert_eq!(back, pdf, "restored bytes must be byte-identical");
}

#[tokio::test(flavor = "multi_thread")]
async fn saving_a_file_entry_overwrites_its_bytes_in_place() {
    let srv = spawn().await;
    let dir_id = srv.mkdir("root", "资料").await;
    let (status, body, _) = srv.upload(&dir_id, "报告.docx", b"PK\x03\x04first").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let doc_id = body["doc_id"].as_str().unwrap().to_string();

    // The app's write-back: raw bytes onto the entry it opened.
    let saved: Vec<u8> = b"PK\x03\x04second".to_vec();
    let resp = srv
        .client
        .put(format!("{}/docs/{doc_id}/file", srv.base))
        .body(saved.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let (status, mime, bytes) = srv.file_bytes(&doc_id).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        mime.as_deref()
            .unwrap_or_default()
            .contains("wordprocessingml"),
        "the extension still decides the MIME: {mime:?}"
    );
    assert_eq!(bytes, saved, "a save overwrites, it does not append");

    // Same entry, not a second one — and it survived the index write.
    let (_, tree) = srv.get(&format!("/tree?dir_id={dir_id}")).await;
    assert_eq!(tree["files"].as_array().unwrap().len(), 1);
    assert_eq!(tree["files"][0]["name"], "报告");

    // A text document is written through the versioned update, so the byte
    // route must refuse it instead of bypassing `base_version`.
    let (_, txt, _) = srv.upload("root", "notes.txt", b"hi").await;
    let txt_id = txt["doc_id"].as_str().unwrap().to_string();
    let resp = srv
        .client
        .put(format!("{}/docs/{txt_id}/file", srv.base))
        .body("overwritten")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let (_, read) = srv.get(&format!("/docs/{txt_id}")).await;
    assert_eq!(read["content"], "hi", "the body must be untouched");
}

#[tokio::test(flavor = "multi_thread")]
async fn import_text_file_becomes_an_editable_document() {
    let srv = spawn().await;
    let (status, body, _) = srv.upload("root", "notes.txt", b"# hi\nbody").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "notes");
    assert_eq!(body["ext"], Value::Null, "text becomes a Markdown document");
    let doc_id = body["doc_id"].as_str().unwrap().to_string();
    let (_, read) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(read["content"], "# hi\nbody");
}

#[tokio::test(flavor = "multi_thread")]
async fn import_rejects_unsupported_and_traversing_names() {
    let srv = spawn().await;
    let (status, body, _) = srv.upload("root", "evil.exe", b"MZ").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(TestServer::error_code(&body), "bad_request");
    // A whole path is reduced to its basename, never joined as-is.
    let (status, body, _) = srv.upload("root", "../../escape.txt", b"x").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "escape");
}
// ── copy / move: "复制到…" and "移动到…" ───────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn copy_and_move_paths() {
    let srv = spawn().await;
    let lib_a = srv.mkdir("root", "库A").await;
    let lib_b = srv.mkdir("root", "库B").await;
    let sub = srv.mkdir(&lib_a, "子目录").await;
    let doc = srv.mkdoc(&sub, "纪要", "hello").await;

    // Copy a document: new id, version 1, "副本" appended, source untouched.
    let (status, body) = srv
        .post(
            &format!("/docs/{doc}/copy"),
            json!({ "target_dir_id": lib_b, "suffix": "副本" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "纪要 副本", "{body}");
    assert_eq!(body["version"], 1);
    assert_ne!(body["doc_id"].as_str().unwrap(), doc);
    let copy_id = body["doc_id"].as_str().unwrap().to_string();

    // The same copy again must not collide: the suffix counts up.
    let (status, body) = srv
        .post(
            &format!("/docs/{doc}/copy"),
            json!({ "target_dir_id": lib_b, "suffix": "副本" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "纪要 副本 2");
    let (status, body) = srv.get(&format!("/docs/{copy_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["content"], "hello");

    // Copy a whole folder tree into 库B: the child document comes along.
    let (status, body) = srv
        .post(
            &format!("/dirs/{sub}/copy"),
            json!({ "target_dir_id": lib_b, "suffix": "副本" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "子目录 副本");
    let sub_copy = body["dir_id"].as_str().unwrap().to_string();
    let (_, tree) = srv.get(&format!("/tree?dir_id={sub_copy}")).await;
    let files = tree["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{tree}");
    assert_eq!(files[0]["name"], "纪要", "descendants keep their name");
    // Source is still there — a copy deletes nothing.
    let (_, tree) = srv.get(&format!("/tree?dir_id={sub}")).await;
    assert_eq!(tree["files"].as_array().unwrap().len(), 1);

    // Move the folder across libraries: subtree travels, ids are kept.
    let (status, body) = srv
        .post(
            &format!("/dirs/{sub_copy}/move"),
            json!({ "target_parent_dir_id": lib_a }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["dir_id"], sub_copy.as_str());
    let (_, tree) = srv.get(&format!("/tree?dir_id={lib_a}")).await;
    let names: Vec<_> = tree["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["子目录", "子目录 副本"], "{tree}");

    // Refusals: into its own subtree, and a library is not movable.
    let (status, body) = srv
        .post(
            &format!("/dirs/{sub}/move"),
            json!({ "target_parent_dir_id": sub }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = srv
        .post(
            &format!("/dirs/{lib_a}/move"),
            json!({ "target_parent_dir_id": lib_b }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

// ── docs: targeted content edit (PATCH /docs/{id}/content) ─────────────

/// The REST face of `doc_edit`: a fragment in, one version bump, everything
/// else byte-identical — and the same optimistic + refusal semantics as the
/// whole-body update it complements.
#[tokio::test]
async fn patch_content_edits_a_fragment_and_guards_the_version() {
    let srv = spawn().await;
    let doc_id = srv
        .mkdoc("root", "规格", "# 标题\n\n旧段落\n\n尾注\n")
        .await;

    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({
                "base_version": 1,
                "old_string": "旧段落",
                "new_string": "新段落",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], 2);

    let (_, read) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(read["content"], "# 标题\n\n新段落\n\n尾注\n");

    // Stale guard: 409, and the body says which version is current.
    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({ "base_version": 1, "old_string": "新段落", "new_string": "x" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(TestServer::error_code(&body), "version_conflict");

    // Unresolvable fragment: 400 with its own code, not `bad_request` — the
    // MCP face reports `edit_rejected` for the same refusal.
    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({ "base_version": 2, "old_string": "不存在", "new_string": "x" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(TestServer::error_code(&body), "edit_rejected");

    // `replace_all` is the explicit opt-in for a repeated fragment.
    let doc_id = srv.mkdoc("root", "重复", "a\nb\na\n").await;
    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({
                "base_version": 1,
                "old_string": "a",
                "new_string": "z",
                "replace_all": true,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, read) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(read["content"], "z\nb\nz\n");
}

// ── docs: targeted edit (PATCH /docs/{id}/content) ─────────────────────

/// The REST face of `doc_edit`. Three outcomes matter and each has its own
/// wire shape: applied, refused-because-ambiguous, refused-because-stale.
#[tokio::test(flavor = "multi_thread")]
async fn patch_content_edits_a_block_instead_of_resending_the_body() {
    let srv = spawn().await;
    let (status, body) = srv
        .post(
            "/docs",
            json!({ "parent_dir_id": "root", "title": "spec", "content": "# T

alpha
beta
" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let doc_id = body["doc_id"].as_str().unwrap().to_string();

    // Applied: only the changed block crossed the wire.
    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({ "base_version": 1, "old_string": "beta", "new_string": "BETA" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], 2);
    let (_, body) = srv.get(&format!("/docs/{doc_id}")).await;
    assert_eq!(body["content"], "# T

alpha
BETA
");

    // No match: `edit_rejected` — a bad request, not a 404 and not a 500.
    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({ "base_version": 2, "old_string": "nope", "new_string": "x" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(TestServer::error_code(&body), "edit_rejected");

    // Ambiguous match: refused rather than "edit the first one".
    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({ "base_version": 2, "old_string": "a", "new_string": "x" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(TestServer::error_code(&body), "edit_rejected");

    // `replace_all` is the explicit way to mean "every occurrence".
    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({ "base_version": 2, "old_string": "a", "new_string": "x", "replace_all": true }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], 3);

    // Stale `base_version`: the same optimistic contract as the whole-body PUT.
    let (status, body) = srv
        .patch(
            &format!("/docs/{doc_id}/content"),
            json!({ "base_version": 2, "old_string": "BETA", "new_string": "gamma" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(TestServer::error_code(&body), "version_conflict");
}
