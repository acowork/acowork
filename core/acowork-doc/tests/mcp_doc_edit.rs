//! `doc_edit` end-to-end: the tool that changes part of an existing document
//! without the caller ever holding the rest of it.
//!
//! Complements `api_mcp_integration.rs` (which covers the whole write/review
//! loop). What is specific to this primitive and therefore pinned here:
//!
//! - the wire contract carries a fragment, not a body;
//! - a stale `if_version` is refused before anything is written;
//! - an ambiguous or absent `old_string` is an error, and the error tells the
//!   caller to re-read rather than to fall back to `doc_write`;
//! - editing **someone else's** document goes to review, with the materialized
//!   result as the proposal (the review model still sees a whole document).

use std::net::SocketAddr;
use std::sync::Arc;

use acowork_doc::config::DocConfig;
use acowork_doc::server::DocService;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const AGENT: &str = "inst-aaaa-bbbb-cccc-dddd-000000000001";
/// Second instance: owns nothing, so its edits hit the review gate.
const EDITOR: &str = "inst-aaaa-bbbb-cccc-dddd-000000000002";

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
    async fn tool(&self, actor: Option<&str>, name: &str, args: Value) -> Value {
        let mut req = self
            .client
            .post(format!("{}/mcp", self.base))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }));
        if let Some(actor) = actor {
            req = req.header("X-MCP-Actor", actor);
        }
        let resp = req.send().await.unwrap();
        let body: Value = resp.json().await.unwrap();
        body
    }

    async fn ok(&self, actor: Option<&str>, name: &str, args: Value) -> Value {
        let body = self.tool(actor, name, args).await;
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{name} failed: {body}"));
        serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e} in {text}"))
    }

    async fn tool_err(&self, actor: Option<&str>, name: &str, args: Value) -> (i64, String) {
        let body = self.tool(actor, name, args).await;
        if let Some(err) = body.get("error") {
            return (
                err["code"].as_i64().unwrap_or(0),
                err["message"].as_str().unwrap_or_default().to_string(),
            );
        }
        let text = body["result"]["content"][0]["text"].as_str().unwrap_or("");
        let inner: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        (
            inner["error"]["code"].as_i64().unwrap_or(0),
            inner["error"]["message"]
                .as_str()
                .unwrap_or(text)
                .to_string(),
        )
    }

    /// REST call on behalf of a human actor (`X-Actor` is the REST identity
    /// header, the same one the Gateway injects for the Desktop).
    async fn rest_put(&self, path: &str, body: Value, actor: &str) -> StatusCode {
        self.client
            .put(format!("{}{}", self.base, path))
            .header("X-Actor", actor)
            .json(&body)
            .send()
            .await
            .unwrap()
            .status()
    }

    async fn rest_get(&self, path: &str) -> Value {
        self.client
            .get(format!("{}{}", self.base, path))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    /// Human creates the library (agents cannot), agent files a document in it.
    async fn seed_doc(&self, content: &str) -> String {
        let resp = self
            .client
            .post(format!("{}/libraries", self.base))
            .json(&json!({ "name": "研发" }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let v = self
            .ok(
                Some(AGENT),
                "doc_write",
                json!({ "ref": "研发/规格.md", "mode": "create", "content": content }),
            )
            .await;
        assert_eq!(v["status"], "applied");
        v["doc_id"].as_str().unwrap().to_string()
    }
}

#[tokio::test]
async fn doc_edit_replaces_a_fragment_without_the_body() {
    let srv = spawn().await;
    let doc_id = srv.seed_doc("# v1\n\n旧段落\n\n尾注\n").await;

    let v = srv
        .ok(
            Some(AGENT),
            "doc_edit",
            json!({
                "ref": doc_id,
                "old_string": "旧段落",
                "new_string": "新段落",
            }),
        )
        .await;
    assert_eq!(v["status"], "applied");
    assert_eq!(v["replaced"], 1);
    assert_eq!(v["version"], 2, "one bump per edit");
    assert_eq!(v["path"], "研发/规格.md");

    // The surrounding bytes are untouched, and the change is visible to the
    // human side over REST.
    let doc = srv.rest_get(&format!("/docs/{doc_id}")).await;
    assert_eq!(doc["content"], "# v1\n\n新段落\n\n尾注\n");
    assert_eq!(doc["meta"]["version"], 2);
}

#[tokio::test]
async fn doc_edit_refuses_stale_version_and_ambiguous_match() {
    let srv = spawn().await;
    let doc_id = srv.seed_doc("A\nsame\nB\nsame\n").await;

    // Stale guard: the document is at v1, the caller claims v9.
    let (_, msg) = srv
        .tool_err(
            Some(AGENT),
            "doc_edit",
            json!({
                "ref": doc_id,
                "old_string": "A",
                "new_string": "Z",
                "if_version": 9,
            }),
        )
        .await;
    assert!(msg.contains("version"), "stale version must be refused: {msg}");

    // Ambiguous match: two occurrences, no replace_all.
    let (_, msg) = srv
        .tool_err(
            Some(AGENT),
            "doc_edit",
            json!({ "ref": doc_id, "old_string": "same", "new_string": "x" }),
        )
        .await;
    assert!(msg.contains("matches 2 times"), "{msg}");
    // …and the refusal routes the caller back to doc_read, never to a
    // whole-document rewrite (that would undo the point of the tool).
    assert!(msg.contains("doc_read"), "{msg}");
    assert!(msg.contains("doc_write"), "must say what NOT to do: {msg}");

    // Neither refusal wrote anything.
    let doc = srv.rest_get(&format!("/docs/{doc_id}")).await;
    assert_eq!(doc["content"], "A\nsame\nB\nsame\n");
    assert_eq!(doc["meta"]["version"], 1);

    // `replace_all` is the explicit opt-in.
    let v = srv
        .ok(
            Some(AGENT),
            "doc_edit",
            json!({
                "ref": doc_id,
                "old_string": "same",
                "new_string": "x",
                "replace_all": true,
            }),
        )
        .await;
    assert_eq!(v["replaced"], 2);
    let doc = srv.rest_get(&format!("/docs/{doc_id}")).await;
    assert_eq!(doc["content"], "A\nx\nB\nx\n");
}

#[tokio::test]
async fn grep_locates_then_read_then_edit() {
    let srv = spawn().await;
    let body = "# 规格\n\n## 小节\n旧标题句\n\n尾注\n";
    let doc_id = srv.seed_doc(body).await;

    // 1. locate: which line, and at which character offset.
    let found = srv
        .ok(Some(AGENT), "doc_grep", json!({ "ref": doc_id, "pattern": "旧标题" }))
        .await;
    assert_eq!(found["match_lines"], 1);
    let hit = &found["hits"][0];
    assert_eq!(hit["line"], 4);
    assert_eq!(hit["text"], "旧标题句", "the line verbatim, terminator stripped");
    let char_offset = hit["char_offset"].as_u64().unwrap();

    // 2. read: the offset from the hit is doc_read's cursor — that is the whole
    //    point of reporting characters rather than bytes.
    let window = srv
        .ok(
            Some(AGENT),
            "doc_read",
            json!({ "ref": doc_id, "offset": char_offset, "limit": 20 }),
        )
        .await;
    assert!(
        window["content"].as_str().unwrap().starts_with("旧标题句"),
        "doc_read must resume exactly at the hit: {}",
        window["content"]
    );

    // 3. edit: the grepped line is the exact `old_string`, body never sent.
    let applied = srv
        .ok(
            Some(AGENT),
            "doc_edit",
            json!({ "ref": doc_id, "old_string": hit["text"], "new_string": "新标题句" }),
        )
        .await;
    assert_eq!(applied["status"], "applied");
    let doc = srv.rest_get(&format!("/docs/{doc_id}")).await;
    assert_eq!(doc["content"], "# 规格\n\n## 小节\n新标题句\n\n尾注\n");
}

#[tokio::test]
async fn grep_pages_hits_and_reports_the_true_total() {
    let srv = spawn().await;
    let doc_id = srv.seed_doc("锚\n甲\n锚\n乙\n锚\n").await;

    let page = srv
        .ok(
            Some(AGENT),
            "doc_grep",
            json!({ "ref": doc_id, "pattern": "锚", "limit": 2 }),
        )
        .await;
    assert_eq!(page["returned"], 2);
    assert_eq!(page["match_lines"], 3);
    assert_eq!(page["truncated"], true);
    assert!(page["notice"].as_str().unwrap().contains("offset=2"));

    let rest = srv
        .ok(
            Some(AGENT),
            "doc_grep",
            json!({ "ref": doc_id, "pattern": "锚", "offset": 2, "limit": 2 }),
        )
        .await;
    assert_eq!(rest["returned"], 1);
    assert!(rest["truncated"].is_null());
}

#[tokio::test]
async fn grep_is_literal_until_regex_is_asked_for() {
    let srv = spawn().await;
    let doc_id = srv.seed_doc("call foo(bar)\n").await;

    // Literal: the parentheses are text, not a group — no escaping needed.
    let literal = srv
        .ok(
            Some(AGENT),
            "doc_grep",
            json!({ "ref": doc_id, "pattern": "foo(bar)" }),
        )
        .await;
    assert_eq!(literal["match_lines"], 1);

    // Regex opt-in: `^#` finds nothing here, and a broken pattern is refused.
    let none = srv
        .ok(
            Some(AGENT),
            "doc_grep",
            json!({ "ref": doc_id, "pattern": "^#", "regex": true }),
        )
        .await;
    assert_eq!(none["match_lines"], 0);
    let (_, msg) = srv
        .tool_err(
            Some(AGENT),
            "doc_grep",
            json!({ "ref": doc_id, "pattern": "([", "regex": true }),
        )
        .await;
    assert!(msg.contains("invalid regular expression"), "{msg}");
}

#[tokio::test]
async fn editing_someone_elses_document_goes_to_review() {
    let srv = spawn().await;
    let doc_id = srv.seed_doc("# 别人的文档\n\n原句\n").await;

    // EDITOR does not own the document → policy turns the edit into a
    // proposal. The proposal is the materialized whole body, so a reviewer
    // still reads a document, not an op.
    let v = srv
        .ok(
            Some(EDITOR),
            "doc_edit",
            json!({ "ref": doc_id, "old_string": "原句", "new_string": "改写句" }),
        )
        .await;
    assert_eq!(v["status"], "pending_review", "{v}");
    let request_id = v["request_id"].as_str().unwrap().to_string();
    assert_eq!(v["replaced"], 1);

    // The document is untouched until a human approves.
    let doc = srv.rest_get(&format!("/docs/{doc_id}")).await;
    assert_eq!(doc["content"], "# 别人的文档\n\n原句\n");
    assert_eq!(doc["meta"]["version"], 1);

    // The proposal carries the spliced body.
    let req = srv.rest_get(&format!("/requests/{request_id}")).await;
    assert_eq!(req["content"], "# 别人的文档\n\n改写句\n");
}

/// A tightened node ACL must stop `doc_edit` before the review policy is even
/// consulted — the same rule `PUT /api/docs/{id}` applies. Without this gate a
/// document's creator could keep writing to a document a human had locked down.
#[tokio::test]
async fn doc_edit_requires_edit_permission_on_the_node() {
    let srv = spawn().await;
    let doc_id = srv.seed_doc("# 受控文档\n\n原句\n").await;

    // Human grants EDITOR view only on this document.
    let status = srv
        .rest_put(
            &format!("/permissions/doc/{doc_id}"),
            json!({ "acl": [{ "principal": EDITOR, "role": "view" }] }),
            AGENT,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "creator may set the ACL");

    let (code, msg) = srv
        .tool_err(
            Some(EDITOR),
            "doc_edit",
            json!({ "ref": doc_id, "old_string": "原句", "new_string": "改写句" }),
        )
        .await;
    assert_eq!(code, -32002, "permission codes are classified, not retried: {msg}");
    assert!(
        msg.contains("not_authorized") || msg.contains("permission"),
        "{msg}"
    );

    // Nothing changed, and the owner can still edit.
    let doc = srv.rest_get(&format!("/docs/{doc_id}")).await;
    assert_eq!(doc["content"], "# 受控文档\n\n原句\n");
    let v = srv
        .ok(
            Some(AGENT),
            "doc_edit",
            json!({ "ref": doc_id, "old_string": "原句", "new_string": "改写句" }),
        )
        .await;
    assert_eq!(v["status"], "applied");
}
