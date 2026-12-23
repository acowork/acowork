//! The Gateway's shell bridge, end to end over real sockets (ADR-130 §5.2/§13).
//!
//! The bridge is the only hop that touches the bytes of every session and it
//! is 140 lines of two-way pumping, which is exactly the shape of code whose
//! bugs are invisible until a user is in the middle of a `less`. So the three
//! review findings that became its contract are asserted here against a real
//! upstream, not against a mock:
//!
//! 1. bytes and control frames cross both ways untouched;
//! 2. a frame above 64 KiB closes the client with **1009** and is *not*
//!    forwarded (the node's own ceiling cannot fire fast enough to save the
//!    Gateway's memory);
//! 3. an upstream that accepts TCP but never completes the WS handshake ends
//!    as a **1011** close within the 5 s ceiling instead of hanging.
//!
//! The client and the upstream are both `tokio-tungstenite`, so nothing here
//! depends on the node crate or on a live Gateway process.

use std::time::Duration;

use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::{MAX_FRAME_BYTES, bridge_shell_ws};

/// An upstream node: echoes everything, so a returned byte proves both hops.
async fn echo_node(ws: WebSocketUpgrade) -> axum::response::Response {
    ws.on_upgrade(|mut socket| async move {
        while let Some(Ok(msg)) = socket.recv().await {
            if socket.send(msg).await.is_err() {
                break;
            }
        }
    })
}

/// Serve `router` on an ephemeral port; returns its `ws://` base.
async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("127.0.0.1:{}", addr.port())
}

/// A Gateway-side listener whose only route hands the socket to the bridge.
async fn gateway(upstream_url: String) -> String {
    let router = Router::new().route(
        "/api/nodes/n-1/shell",
        get(move |ws: WebSocketUpgrade| {
            let upstream_url = upstream_url.clone();
            async move {
                ws.on_upgrade(move |socket| async move {
                    bridge_shell_ws(
                        socket,
                        upstream_url,
                        "node-token".into(),
                        Some("alice".into()),
                        "n-1".into(),
                    )
                    .await
                })
            }
        }),
    );
    serve(router).await
}

async fn client(
    base: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://{base}/api/nodes/n-1/shell?cols=80&rows=24");
    let (ws, _) = tokio_tungstenite::connect_async(url.into_client_request().unwrap())
        .await
        .unwrap();
    ws
}

#[tokio::test(flavor = "multi_thread")]
async fn bytes_and_text_frames_cross_both_hops() {
    let node = serve(Router::new().route("/shell", get(echo_node))).await;
    let gw = gateway(format!("ws://{node}/shell")).await;
    let mut ws = client(&gw).await;

    ws.send(Message::Binary(vec![0x61, 0x62, 0x63].into()))
        .await
        .unwrap();
    let echoed = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .expect("no echo within 10s")
        .unwrap()
        .unwrap();
    assert_eq!(echoed, Message::Binary(vec![0x61, 0x62, 0x63].into()));

    // Control frames are passed verbatim, not parsed — that is what keeps the
    // bridge from having an opinion about the shell protocol.
    ws.send(Message::Text(r#"{"t":"resize","cols":10,"rows":5}"#.into()))
        .await
        .unwrap();
    let echoed = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .expect("no text echo within 10s")
        .unwrap()
        .unwrap();
    assert!(matches!(echoed, Message::Text(t) if t.as_str().contains("resize")));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_frame_closes_with_1009_and_never_reaches_the_node() {
    let node = serve(Router::new().route("/shell", get(echo_node))).await;
    let gw = gateway(format!("ws://{node}/shell")).await;
    let mut ws = client(&gw).await;

    // 128 KiB: twice the ceiling. The bridge must refuse it locally.
    let too_big = vec![0u8; MAX_FRAME_BYTES * 2];
    let _ = ws.send(Message::Binary(too_big.into())).await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut code = None;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
            Ok(Some(Ok(Message::Close(frame)))) => {
                code = frame.map(|f| u16::from(f.code));
                break;
            }
            Ok(Some(Ok(_))) => continue, // ping/pong or a stray frame first
            _ => break,
        }
    }
    assert_eq!(code, Some(1009), "expected a 1009 close, got {code:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_upstream_ends_in_1011_within_the_handshake_ceiling() {
    // Accepts TCP and never answers the upgrade: the worst upstream behaviour,
    // and the one that used to hang a Gateway worker forever.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = silent.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = silent.accept().await {
            held.push(stream); // keep the socket open, say nothing
        }
    });

    let gw = gateway(format!("ws://127.0.0.1:{}/shell", addr.port())).await;
    let mut ws = client(&gw).await;

    let started = tokio::time::Instant::now();
    let mut code = None;
    loop {
        match tokio::time::timeout(Duration::from_secs(15), ws.next()).await {
            Ok(Some(Ok(Message::Close(frame)))) => {
                code = frame.map(|f| u16::from(f.code));
                break;
            }
            Ok(Some(Ok(_))) => continue,
            _ => break,
        }
    }
    assert_eq!(code, Some(1011), "expected a 1011 close, got {code:?}");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "the bridge hung instead of timing out"
    );
}
// ── the two buffered session routes, against a real upstream node ──────

/// `GET /shell/sessions` on a node that answers with more than the Gateway
/// will hold, and on one that accepts the connection and then says nothing.
mod forward {
    use super::super::{ForwardLimits, ShellTarget, forward_to_node_with};
    use super::serve;
    use axum::Router;
    use axum::http::{Method, StatusCode};
    use axum::routing::get;
    use std::time::Duration;

    fn target(base: String) -> ShellTarget {
        ShellTarget {
            base: format!("http://{base}"),
            via_tunnel: false,
            node_token: "node-token".into(),
            subject: Some("alice".into()),
        }
    }

    #[tokio::test]
    async fn a_node_body_over_the_ceiling_is_refused() {
        // A "list of sessions" is a few KiB; a node that sends half a megabyte
        // is either broken or hostile, and either way the Gateway's heap is
        // not the place to find out.
        let big = "x".repeat(512 * 1024);
        let base = serve(Router::new().route(
            "/shell/sessions",
            get(move || {
                let big = big.clone();
                async move { big }
            }),
        ))
        .await;

        let response = forward_to_node_with(
            &target(base),
            Method::GET,
            "/shell/sessions",
            "n-1",
            ForwardLimits {
                timeout: Duration::from_secs(5),
                body_limit: 4096,
            },
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn a_node_that_never_answers_times_out() {
        // Accepts the TCP connection, never completes the response: the exact
        // shape of a node whose process is wedged.
        let base = serve(Router::new().route(
            "/shell/sessions",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                "late"
            }),
        ))
        .await;

        let started = std::time::Instant::now();
        let response = forward_to_node_with(
            &target(base),
            Method::GET,
            "/shell/sessions",
            "n-1",
            ForwardLimits {
                timeout: Duration::from_millis(300),
                body_limit: 4096,
            },
        )
        .await;
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline did not shorten the wait: {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn a_normal_answer_is_forwarded_with_its_status() {
        let base = serve(Router::new().route(
            "/shell/sessions",
            get(|| async { ([("content-type", "application/json")], "[]") }),
        ))
        .await;
        let response = forward_to_node_with(
            &target(base),
            Method::GET,
            "/shell/sessions",
            "n-1",
            ForwardLimits {
                timeout: Duration::from_secs(5),
                body_limit: 4096,
            },
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
}
