//! ADR-135 §9.10 R2 #7 — the citation a group answer row carries, end to end.
//!
//! What this pins, with no real Gateway and no real user service:
//!
//! 1. a chat turn really runs (real `SubagentHostManager`, real chat host
//!    session, real transcript file);
//! 2. the group row the Runtime writes for that turn carries
//!    `meta.chat_session_id` + `meta.chat_seq` (captured off the wire at the
//!    `POST /api/intents/chat-append` boundary, which is where the Gateway
//!    would have received it);
//! 3. that coordinate **resolves**: reading the chat transcript with the same
//!    reader the read endpoint uses, the row at `chat_seq` is the answer the
//!    chat agent actually spoke — the desktop's "open the cited row" hops onto
//!    a real row, not off the end of the file.
//!
//! A stub HTTP server stands in for the Gateway (the Runtime only ever talks to
//! the Gateway, `gateway_http_base` is its address).
//!
//! The delegation half (chat → execute → result row) cannot live here — it
//! needs a real parent `SessionManager`, and `AgentCore::new` is `pub(crate)`.
//! It is covered in-crate by
//! `middleware::domain::package::subagent_host::tests::r2_a_delegated_chat_turn_writes_a_receipt_and_a_result_row`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use acowork_core::providers::mock::MockProvider;
use acowork_core::{Permission, SubagentsConfig};
use acowork_runtime::adapter::http::server::SharedSessionManagerSlot;
use acowork_runtime::middleware::domain::conversation::read::read_messages_paginated;
use acowork_runtime::middleware::domain::package::subagent_host::{
    wait_for_subagent_turn, ParentShares, SubagentHostManager, SubagentTurnResult,
};
use acowork_runtime::middleware::domain::package::subagents::{
    chat_turn_row_text, prepare_subagents_for_boot, CHAT_SUBAGENT_NAME,
};
use acowork_runtime::model::config::RuntimeConfig;
use tempfile::tempdir;

const INSTANCE_ID: &str = "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d";
const GROUP_ID: &str = "group-chat-1";

fn write_chat_pkg(root: &Path, name: &str) {
    let dir = root.join("subagents").join(name);
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(
        dir.join("manifest.toml"),
        format!(
            r#"
agent_id = "com.test.{name}"
version = "1.0.0"
name = "{name}"
description = "test chat agent"
author = "test"
runtime_version = "0.1.0"

[llm]
provider = "mock"
model = "test-model"

[[permissions]]
type = "Shell"
"#
        ),
    )
    .unwrap();
    std::fs::write(dir.join("prompts").join("chat.md"), "You are the chat agent.\n").unwrap();
}

/// The Gateway, as far as this test is concerned: a sink for chat-append.
async fn stub_gateway() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let app = axum::Router::new().route(
        "/api/intents/chat-append",
        axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let sink = Arc::clone(&sink);
            async move {
                sink.lock().unwrap().push(body);
                axum::Json(serde_json::json!({ "ok": true }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), seen)
}

#[tokio::test]
async fn a_group_answer_row_cites_the_chat_row_it_came_from() {
    let (gateway_base, seen) = stub_gateway().await;

    let pkg = tempdir().unwrap();
    write_chat_pkg(pkg.path(), CHAT_SUBAGENT_NAME);
    let cfg = SubagentsConfig {
        enabled: true,
        ..Default::default()
    };
    let prepared = prepare_subagents_for_boot(pkg.path(), None, &cfg);
    let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);

    let work = tempdir().unwrap();
    let slot: SharedSessionManagerSlot = Arc::new(tokio::sync::RwLock::new(None));
    mgr.install_parent_shares(ParentShares {
        provider: Arc::new(MockProvider::single_text("马上看")),
        parent_core: None,
        parent_config: RuntimeConfig {
            agent_instance_id: INSTANCE_ID.into(),
            work_dir: work.path().to_string_lossy().into(),
            gateway_http_base: Some(gateway_base),
            ..RuntimeConfig::default()
        },
        parent_permissions: vec![Permission::Shell],
        parent_instance_id: INSTANCE_ID.into(),
        parent_work_dir: work.path().to_path_buf(),
        parent_sessions: slot,
        parent_chunk_tx: None,
        parent_resolver: None,
        identity_context: None,
        session_snapshots: None,
        session_configs: None,
    });

    // ① the real chat turn: one session per counterparty (D22), real provider.
    let mut turn = mgr
        .start_chat_turn("chat:group:g1".into(), "在吗".into(), None, Default::default())
        .await
        .expect("chat turn starts");
    let chat_session_id = turn.session_id.clone();
    let wait = wait_for_subagent_turn(&mut turn).await;
    let reply = match &wait {
        SubagentTurnResult::Replied { content } => content.clone(),
        other => panic!("chat turn did not reply: {other:?}"),
    };
    mgr.finish_dispatch(turn, wait).await.expect("chat turn ends");

    // ② the group row, exactly as the dispatch layer writes it.
    let text = chat_turn_row_text(&reply, false).expect("a turn that answered owes the group a row");
    mgr.append_chat_answer(GROUP_ID, "human-1", &text, "msg-1", "row-1", &chat_session_id)
        .await
        .expect("chat row written");

    let rows = seen.lock().unwrap().clone();
    assert_eq!(rows.len(), 1, "one group row, no duplicate: {rows:?}");
    let meta = &rows[0]["meta"];
    assert_eq!(
        meta["chat_session_id"].as_str(),
        Some(chat_session_id.as_str()),
        "the row names the chat session it came from: {meta}"
    );
    let chat_seq = meta["chat_seq"].as_u64().expect("the row carries a seq");

    // ③ the citation resolves — read the transcript the way the read endpoint
    // does and check the cited row is the answer, not a neighbor.
    let path = mgr
        .session_messages_path(CHAT_SUBAGENT_NAME, &chat_session_id)
        .await
        .expect("chat session transcript on disk");
    let page = read_messages_paginated(&path, 0, 500, false).expect("transcript reads");
    assert_eq!(
        chat_seq + 1,
        page.total,
        "the citation names the newest row of the chat session"
    );
    let cited = &page.messages[chat_seq as usize];
    assert_eq!(cited.role, "assistant", "cited row is the chat agent's own row");
    assert!(
        cited.content.contains("马上看"),
        "cited row is the answer it wrote, got: {}",
        cited.content
    );
}
