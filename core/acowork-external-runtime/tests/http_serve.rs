//! ARP-min HTTP smoke test.

use acowork_external_runtime::{bundled_engines_dir, load_engines_dir, DriverRegistry};
use std::net::SocketAddr;
use std::time::Duration;

#[tokio::test]
async fn health_and_profiles_endpoints() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let catalog2 = catalog.clone();
    let serve = tokio::spawn(async move {
        acowork_external_runtime::http::serve(addr, catalog2, DriverRegistry::v0(), None).await
    });

    // Give the server a moment; retry health.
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

    let turn: serde_json::Value = client
        .post(format!("http://{addr}/turn"))
        .json(&serde_json::json!({
            "profile": "fake_acp",
            "message": "via-http",
            "workspace": "."
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(turn["events"].as_array().unwrap().len() >= 2);

    serve.abort();
    let _ = addr; // silence
    let _: SocketAddr = addr;
}
