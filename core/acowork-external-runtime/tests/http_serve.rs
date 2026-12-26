//! ARP-min + platform shell HTTP smoke test.

use acowork_external_runtime::{bundled_engines_dir, load_engines_dir, DriverRegistry};
use std::net::SocketAddr;
use std::time::Duration;
use tempfile::tempdir;

#[tokio::test]
async fn health_profiles_and_platform_sessions() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let work = tempdir().unwrap();
    let catalog2 = catalog.clone();
    let work_dir = work.path().to_path_buf();
    let serve = tokio::spawn(async move {
        acowork_external_runtime::http::serve(acowork_external_runtime::http::ServeArgs {
            addr,
            catalog: catalog2,
            drivers: DriverRegistry::v0(),
            mqtt: None,
            agent_id: "com.acowork.external.test".into(),
            instance_id: "11111111-1111-4111-8111-111111111111".into(),
            work_dir,
            package_dir: None,
            primary_profile: Some("fake_acp".into()),
        })
        .await
    });

    let client = reqwest::Client::new();
    let url = format!("http://{addr}/health");
    let mut body = None;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Ok(resp) = client.get(&url).send().await
            && resp.status().is_success()
        {
            body = Some(resp.json::<serde_json::Value>().await.unwrap());
            break;
        }
    }
    let body = body.expect("health never became ready");
    assert_eq!(body["ok"], true);
    assert_eq!(body["track"], "external");
    assert!(body["profiles"].as_u64().unwrap() >= 1);

    let profiles: serde_json::Value = client
        .get(format!("http://{addr}/profiles"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(profiles.as_array().unwrap().iter().any(|p| p["id"] == "fake_acp"));

    let ws = client
        .get(format!("http://{addr}/workspaces"))
        .send()
        .await
        .unwrap();
    assert!(ws.status().is_success(), "workspaces list");

    // Desktop "Add Workspace" POSTs here — must not 405.
    let added_root = tempfile::tempdir().unwrap();
    let created_ws = client
        .post(format!("http://{addr}/workspaces"))
        .json(&serde_json::json!({
            "path": added_root.path().to_string_lossy(),
            "alias": "smoke-ws",
            "access": "read-only",
        }))
        .send()
        .await
        .unwrap();
    assert!(
        created_ws.status().is_success(),
        "POST /workspaces status={}",
        created_ws.status()
    );
    let created_ws_body: serde_json::Value = created_ws.json().await.unwrap();
    let ws_id = created_ws_body["id"].as_str().expect("workspace id");

    let listed: serde_json::Value = client
        .get(format!("http://{addr}/workspaces"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        listed["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["id"] == ws_id),
        "created workspace visible in list"
    );

    let tree = client
        .get(format!("http://{addr}/workspaces/tree"))
        .send()
        .await
        .unwrap();
    assert!(tree.status().is_success(), "workspaces tree");

    // Git banner hits this — must not 404 (non-repo → 200 is_repo:false).
    let git_status = client
        .get(format!(
            "http://{addr}/git/status?workspace_id={}",
            ws_id
        ))
        .send()
        .await
        .unwrap();
    assert!(
        git_status.status().is_success(),
        "GET /git/status status={}",
        git_status.status()
    );

    let created = client
        .post(format!("http://{addr}/sessions"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), reqwest::StatusCode::CREATED);
    let created_body: serde_json::Value = created.json().await.unwrap();
    let sid = created_body["session_id"].as_str().unwrap().to_string();

    let list: serde_json::Value = client
        .get(format!("http://{addr}/sessions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(list["total_count"].as_u64().unwrap() >= 1);

    let send = client
        .post(format!("http://{addr}/sessions/{sid}/messages"))
        .json(&serde_json::json!({ "content": "hi", "message_id": "m1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(send.status(), reqwest::StatusCode::ACCEPTED);

    // Wait for fake_acp turn to finish and land an assistant record in transcript.
    let mut saw_assistant = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let msgs: serde_json::Value = client
            .get(format!("http://{addr}/sessions/{sid}/messages"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if msgs["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "assistant")
        {
            saw_assistant = true;
            break;
        }
    }
    assert!(saw_assistant, "assistant reply never appeared");

    serve.abort();
    let _: SocketAddr = addr;
}
