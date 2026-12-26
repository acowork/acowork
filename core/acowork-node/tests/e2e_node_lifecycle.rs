//! End-to-end: the node's operator flows over a REAL MQTT broker.
//!
//! Everything below the CLI is exercised as it ships — `NodeAdminService`
//! (rename / leave) and the one-shot enrollment — against an embedded
//! rumqttd broker, with a fake Gateway peer on the other side of the
//! wire. The unit tests around these flows use a stub client; these do
//! not, so they catch the class a stub cannot: wrong topic, wrong
//! retained flag, wrong envelope, wrong MQTT QoS, or an operation that
//! reports success without anything reaching the broker.
//!
//! Scope note: the broker config is authored here rather than shared
//! with the Gateway, because `acowork-node` must not depend on
//! `acowork-gateway` (dependency red line, `tests/dependency_redline.rs`).

use std::time::{Duration, Instant};

use acowork_node::middleware::domain::node_admin::DaemonNodeAdmin;
use acowork_node::model::config::NodeConfig;
use acowork_node::model::identity::NodeIdentity;
use acowork_node::service::node_admin::NodeAdminService;
use rumqttc::{AsyncClient, MqttOptions, QoS};

/// An embedded broker on an ephemeral port, alive for the test process.
///
/// rumqttd 0.20's `Broker::start()` blocks while the broker lives, so it
/// owns a dedicated thread and is never joined — the process exit is the
/// teardown (a test binary's broker must not outlive it anyway).
struct TestBroker {
    port: u16,
}

impl TestBroker {
    fn start() -> Self {
        let port = free_port();
        let config_toml = format!(
            r#"
id = 0

[router]
max_connections = 100
max_segment_size = 1048576
max_segment_count = 10
max_read_len = 1048576
max_outgoing_packet_count = 1000
instant_ack = true

[v4.acowork]
name = "acowork"
listen = "127.0.0.1:{port}"
next_connection_delay_ms = 1

[v4.acowork.connections]
connection_timeout_ms = 5000
max_payload_size = 1048576
max_inflight_count = 100
max_inflight_size = 1048576
throttle_delay_ms = 0
dynamic_filters = false

[console]
listen = "127.0.0.1:0"
"#
        );
        let config: rumqttd::Config = toml::from_str(&config_toml)
            .unwrap_or_else(|e| panic!("invalid test broker config: {e}"));
        std::thread::Builder::new()
            .name("e2e-mqtt-broker".into())
            .spawn(move || {
                let mut broker = rumqttd::Broker::new(config);
                let _ = broker.start();
            })
            .expect("spawn broker thread");

        // Construction is not readiness: rumqttd logs a bind failure
        // inside its server thread instead of returning it, so the only
        // honest readiness signal is "something accepts TCP here".
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return Self { port };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("test broker never became reachable on port {port}");
    }
}

/// A port nobody is listening on right now. Racing the broker for it is
/// safe enough in practice (the broker retries nothing, so a stolen port
/// fails the readiness probe loudly rather than silently testing nothing).
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind ephemeral port")
        .local_addr()
        .expect("local addr")
        .port()
}

fn config_for(broker: &TestBroker, home: &std::path::Path) -> NodeConfig {
    NodeConfig {
        home: home.to_path_buf(),
        packages_dir: Some(home.join("packages")),
        gateway_host: "127.0.0.1".to_string(),
        gateway_mqtt_port: broker.port,
        ..NodeConfig::default()
    }
}

/// Serializes the tests that start a real MQTT *session* in this process.
///
/// Reply publishing goes through a process-wide dispatcher
/// (`middleware::common::mqtt_dispatcher`) that the session installs at
/// startup, because the message callback is a sync closure with no return
/// channel to its client. One process therefore has exactly one such
/// session — fine for a daemon (one per machine), but two tests running
/// concurrently each install their own and the second steals the first's
/// replies. Found by running the suite with default parallelism: the ping
/// reply went out on the other test's broker.
static E2E_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A peer connected to the broker, standing in for the Gateway / daemon.
async fn peer(broker: &TestBroker, client_id: &str) -> (AsyncClient, rumqttc::EventLoop) {
    let mut options = MqttOptions::new(client_id, "127.0.0.1", broker.port);
    options.set_keep_alive(Duration::from_secs(5));
    AsyncClient::new(options, 20)
}

/// Poll the peer's event loop until `pred` accepts a publish, or the
/// budget runs out. Returns the matching publish.
async fn wait_for_publish<F>(
    eventloop: &mut rumqttc::EventLoop,
    budget: Duration,
    mut pred: F,
) -> Option<rumqttc::Publish>
where
    F: FnMut(&rumqttc::Publish) -> bool,
{
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), eventloop.poll()).await {
            Ok(Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(p)))) => {
                if pred(&p) {
                    return Some(p);
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return None,
            Err(_) => {}
        }
    }
    None
}

fn decode_node_info(payload: &[u8]) -> acowork_core::mqtt_proto::NodeInfo {
    use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
    use prost::Message as _;
    let envelope = DataEnvelope::decode(payload).expect("info payload is an envelope");
    match envelope.payload {
        Some(data_envelope::Payload::NodeInfo(info)) => info,
        other => panic!("expected NodeInfo, got {other:?}"),
    }
}

/// The full rename flow against a live broker: read the retained
/// status/info, persist the new display name, republish the retained info
/// snapshot so the Gateway's display converges immediately.
#[tokio::test]
async fn rename_persists_the_name_and_republishes_the_retained_info() {
    let _serial = E2E_LOCK.lock().await;
    let broker = TestBroker::start();
    let tmp = tempfile::tempdir().unwrap();
    let config = config_for(&broker, tmp.path());
    let gateway_addr = config.gateway_addr();
    let identity = NodeIdentity::load_or_create(tmp.path(), Some("old-name"), &gateway_addr, None).unwrap();
    let node_id = identity.node_id.clone();

    // A daemon is running: retained status online + retained info.
    let (daemon, mut daemon_loop) = peer(&broker, "node-daemon").await;
    let info = acowork_node::model::node_info::build_node_info(&identity, &config, "127.0.0.1", 2);
    let envelope = acowork_core::mqtt_proto::DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(acowork_core::mqtt_proto::data_envelope::Payload::NodeInfo(info)),
    };
    daemon
        .publish(
            acowork_core::node::node_status_topic(&node_id),
            QoS::AtLeastOnce,
            true,
            "online".as_bytes().to_vec(),
        )
        .await
        .unwrap();
    daemon
        .publish(
            acowork_core::node::node_info_topic(&node_id),
            QoS::AtLeastOnce,
            true,
            prost::Message::encode_to_vec(&envelope),
        )
        .await
        .unwrap();
    // Let the retained publishes land before the rename client subscribes.
    let _ = wait_for_publish(&mut daemon_loop, Duration::from_secs(5), |_| true).await;

    DaemonNodeAdmin
        .rename(config.clone(), "new-name")
        .await
        .expect("rename against a live, online node");

    let reloaded = NodeIdentity::load_for(tmp.path(), &gateway_addr)
        .unwrap()
        .expect("identity persisted");
    assert_eq!(reloaded.node_name, "new-name");
    assert_eq!(reloaded.node_id, node_id, "the routing key never changes");

    // The republished retained info carries the new name AND keeps the
    // daemon-owned facts (agent_count here) instead of fabricating them.
    let (observer, mut observer_loop) = peer(&broker, "observer").await;
    let info_topic = acowork_core::node::node_info_topic(&node_id);
    observer
        .subscribe(&info_topic, QoS::AtLeastOnce)
        .await
        .unwrap();
    let publish = wait_for_publish(&mut observer_loop, Duration::from_secs(10), |p| {
        p.topic == info_topic
    })
    .await
    .expect("retained info must be readable after rename");
    let info = decode_node_info(&publish.payload);
    assert_eq!(info.node_name, "new-name");
    assert_eq!(info.agent_count, 2, "daemon-owned facts are merged, not reset");
}

/// An offline node refuses rename: the retained status is the single
/// source of liveness truth, and a rename while the daemon is down would
/// be overwritten by that daemon on its next start.
#[tokio::test]
async fn rename_refuses_an_offline_node_and_leaves_identity_untouched() {
    let _serial = E2E_LOCK.lock().await;
    let broker = TestBroker::start();
    let tmp = tempfile::tempdir().unwrap();
    let config = config_for(&broker, tmp.path());
    let gateway_addr = config.gateway_addr();
    let identity = NodeIdentity::load_or_create(tmp.path(), Some("old-name"), &gateway_addr, None).unwrap();

    let (daemon, mut daemon_loop) = peer(&broker, "node-daemon-offline").await;
    daemon
        .publish(
            acowork_core::node::node_status_topic(&identity.node_id),
            QoS::AtLeastOnce,
            true,
            "offline".as_bytes().to_vec(),
        )
        .await
        .unwrap();
    let _ = wait_for_publish(&mut daemon_loop, Duration::from_secs(5), |_| true).await;

    let err = DaemonNodeAdmin
        .rename(config, "new-name")
        .await
        .expect_err("an offline node must not rename");
    let text = format!("{err:?}");
    assert!(text.contains("not online"), "{text}");

    let reloaded = NodeIdentity::load_for(tmp.path(), &gateway_addr)
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.node_name, "old-name", "identity untouched");
}

/// `leave` clears the retained set with zero-byte publishes (MQTT delete
/// semantics), which is what drops the node from the Gateway's view.
#[tokio::test]
async fn leave_clears_the_retained_topics() {
    let _serial = E2E_LOCK.lock().await;
    let broker = TestBroker::start();
    let tmp = tempfile::tempdir().unwrap();
    let config = config_for(&broker, tmp.path());
    let identity = NodeIdentity::load_or_create(tmp.path(), Some("doomed"), &config.gateway_addr(), None).unwrap();
    let node_id = identity.node_id.clone();

    let (daemon, mut daemon_loop) = peer(&broker, "node-daemon-leaving").await;
    let info = acowork_node::model::node_info::build_node_info(&identity, &config, "127.0.0.1", 0);
    let envelope = acowork_core::mqtt_proto::DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(acowork_core::mqtt_proto::data_envelope::Payload::NodeInfo(info)),
    };
    for (topic, payload, retained) in [
        (
            acowork_core::node::node_status_topic(&node_id),
            "online".as_bytes().to_vec(),
            true,
        ),
        (
            acowork_core::node::node_info_topic(&node_id),
            prost::Message::encode_to_vec(&envelope),
            true,
        ),
        (
            acowork_core::node::node_lsps_topic(&node_id),
            b"{\"servers\":[]}".to_vec(),
            true,
        ),
    ] {
        daemon
            .publish(topic, QoS::AtLeastOnce, retained, payload)
            .await
            .unwrap();
    }
    let _ = wait_for_publish(&mut daemon_loop, Duration::from_secs(5), |_| true).await;

    // The daemon's own client id must be gone before `leave` connects, or
    // the broker kicks one of the two.
    drop(daemon);
    DaemonNodeAdmin
        .leave(config, true)
        .await
        .expect("leave against a live broker");

    // A fresh subscriber must see nothing retained for the cleared set.
    let (observer, mut observer_loop) = peer(&broker, "observer-after-leave").await;
    for topic in [
        acowork_core::node::node_status_topic(&node_id),
        acowork_core::node::node_info_topic(&node_id),
        acowork_core::node::node_lsps_topic(&node_id),
    ] {
        observer.subscribe(&topic, QoS::AtLeastOnce).await.unwrap();
    }
    let cleared = wait_for_publish(&mut observer_loop, Duration::from_secs(2), |p| {
        !p.payload.is_empty()
    })
    .await;
    assert!(
        cleared.is_none(),
        "leave must delete the retained set, found {cleared:?}"
    );
}/// The enrollment handshake over the wire: the node publishes its enroll
/// request, a Gateway peer answers `enroll_result` with a long-lived
/// token, and the node persists that token into `identity.json` — the
/// credential every later request authenticates with (ADR-055 §6.12).
///
/// This is the one operator flow that stays in the composition root
/// (`control::oneshot`), so it is exactly the one a unit test cannot
/// cover end to end.
#[tokio::test]
async fn enroll_persists_the_token_issued_by_the_gateway() {
    use acowork_core::mqtt_proto::{data_envelope, DataEnvelope, NodeEnrollResult};

    let _serial = E2E_LOCK.lock().await;
    let broker = TestBroker::start();
    let tmp = tempfile::tempdir().unwrap();
    let config = config_for(&broker, tmp.path());
    let gateway_addr = config.gateway_addr();
    // The identity is what carries node_id; enroll loads the same file
    // (`load_or_create` is idempotent), so the test can know the topic
    // before the operation starts.
    let identity = NodeIdentity::load_or_create(tmp.path(), Some("fresh-node"), &gateway_addr, None).unwrap();
    let node_id = identity.node_id.clone();

    // The fake Gateway: subscribe first, then answer whatever enroll
    // request arrives. A subscription committed before the node connects
    // is what makes the reply race-free.
    let (gateway, mut gateway_loop) = peer(&broker, "fake-gateway").await;
    let enroll_topic = acowork_core::node::node_enroll_topic(&node_id);
    gateway
        .subscribe(&enroll_topic, QoS::AtLeastOnce)
        .await
        .unwrap();
    let reply_client = gateway.clone();
    let reply_node_id = node_id.clone();
    let responder = tokio::spawn(async move {
        let request = wait_for_publish(&mut gateway_loop, Duration::from_secs(10), |p| {
            p.topic.ends_with("/enroll")
        })
        .await
        .expect("the node must publish an enroll request");
        assert!(!request.payload.is_empty(), "enroll request carries a payload");
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::NodeEnrollResult(NodeEnrollResult {
                node_id: reply_node_id.clone(),
                node_token: "tok-e2e-0001".to_string(),
                status: "ok".to_string(),
                message: "enrolled".to_string(),
            })),
        };
        reply_client
            .publish(
                acowork_core::node::node_enroll_result_topic(&reply_node_id),
                QoS::AtLeastOnce,
                false,
                prost::Message::encode_to_vec(&envelope),
            )
            .await
            .unwrap();
        // Keep the event loop polling so the reply actually leaves.
        let _ = wait_for_publish(&mut gateway_loop, Duration::from_millis(500), |_| false).await;
    });

    acowork_node::control::NodeControlPlane::enroll(config.clone())
        .await
        .expect("enrollment against a live broker");
    responder.await.unwrap();

    let reloaded = NodeIdentity::load_for(tmp.path(), &gateway_addr)
        .unwrap()
        .expect("identity persisted");
    assert_eq!(
        reloaded.node_token.as_deref(),
        Some("tok-e2e-0001"),
        "the Gateway-issued token is what authenticates every later request"
    );
    assert!(
        reloaded.enrolled_at.is_some(),
        "a completed handshake marks the identity enrolled"
    );
}

/// The daemon itself, end to end: `NodeControlPlane::run` connects to a
/// real broker, announces itself, subscribes to its control topics, and
/// answers a command. This is the assembly (`control::plane` +
/// `control::daemon` + `adapter::mqtt` + `domain::node_control`) that no
/// unit test reaches, and the one the Gateway actually talks to.
///
/// The node is aborted rather than shut down: `run` waits for Ctrl-C, and
/// a test has no console signal to send. Everything asserted here happens
/// while it is alive.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_answers_a_ping_command_over_mqtt() {
    use acowork_core::mqtt_proto::{data_envelope, DataEnvelope, NodeControlCommand};
    use prost::Message as _;

    let _serial = E2E_LOCK.lock().await;
    let broker = TestBroker::start();
    let tmp = tempfile::tempdir().unwrap();
    let mut config = config_for(&broker, tmp.path());
    // The daemon binds the node HTTP server and the relay port; both must
    // be free or it fails to start.
    config.proxy_port = free_port();
    config.lsp_relay_port = free_port();
    let identity = NodeIdentity::load_or_create(tmp.path(), Some("e2e-daemon"), &config.gateway_addr(), None).unwrap();
    let node_id = identity.node_id.clone();

    // A Gateway peer: it must be subscribed before the node announces,
    // and it is also who sends the command.
    let (gateway, mut gateway_loop) = peer(&broker, "fake-gateway-daemon").await;
    let status_topic = acowork_core::node::node_status_topic(&node_id);
    let events_topic = acowork_core::node::node_events_topic(&node_id);
    let ready_topic = acowork_core::node::node_ready_topic(&node_id);
    for topic in [status_topic.as_str(), events_topic.as_str(), ready_topic.as_str()] {
        gateway.subscribe(topic, QoS::AtLeastOnce).await.unwrap();
    }

    let daemon =
        tokio::spawn(async move { acowork_node::control::NodeControlPlane::run(config).await });

    // 1. It comes online (retained status "online").
    let online = wait_for_publish(&mut gateway_loop, Duration::from_secs(20), |p| {
        p.topic == status_topic && String::from_utf8_lossy(&p.payload).trim() == "online"
    })
    .await
    .expect("the daemon announces status=online");
    assert_eq!(String::from_utf8_lossy(&online.payload).trim(), "online");
    // MQTT does not set the retain flag on a live delivery, so the flag
    // above proves nothing about persistence — a subscriber that arrives
    // AFTER the publish is what proves the status was retained.
    let (late, mut late_loop) = peer(&broker, "gateway-that-starts-late").await;
    late.subscribe(&status_topic, QoS::AtLeastOnce).await.unwrap();
    let retained = wait_for_publish(&mut late_loop, Duration::from_secs(10), |p| {
        p.topic == status_topic
    })
    .await
    .expect("a late subscriber still learns the node is online");
    assert_eq!(String::from_utf8_lossy(&retained.payload).trim(), "online");

    // 2. Wait for NodeReady before commanding. It is published AFTER the
    // control subscriptions are submitted (ADR-059 §7.2), and the status
    // announce is not: sending a command on `status=online` races the
    // subscription and the broker drops it silently. That race is what
    // made this test fail under a loaded machine and pass alone.
    wait_for_publish(&mut gateway_loop, Duration::from_secs(20), |p| {
        p.topic == ready_topic
    })
    .await
    .expect("the daemon announces NodeReady once its control topics are subscribed");

    // 3. A control command gets an answer with the same request_id.
    let command = DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(data_envelope::Payload::NodeControlCommand(
            NodeControlCommand {
                node_id: node_id.clone(),
                request_id: "req-e2e-ping".to_string(),
                // The command is a oneof: the topic says "ping", the
                // payload carries the matching variant.
                command: Some(acowork_core::mqtt_proto::node_control_command::Command::Ping(
                    acowork_core::mqtt_proto::NodePing {},
                )),
            },
        )),
    };
    gateway
        .publish(
            format!("acowork/nodes/{node_id}/control/ping"),
            QoS::AtLeastOnce,
            false,
            prost::Message::encode_to_vec(&command),
        )
        .await
        .unwrap();

    assert!(
        !daemon.is_finished(),
        "the daemon exited before it could answer (port taken?): {:?}",
        daemon.await
    );
    let reply = wait_for_publish(&mut gateway_loop, Duration::from_secs(20), |p| {
        p.topic == events_topic
    })
    .await
    .expect("the daemon replies on its events topic");
    let event_envelope = DataEnvelope::decode(&reply.payload[..]).expect("reply is an envelope");
    match event_envelope.payload {
        Some(data_envelope::Payload::NodeEvent(event)) => {
            assert_eq!(
                event.request_id, "req-e2e-ping",
                "the reply echoes the request"
            );
            assert_eq!(event.node_id, node_id);
            assert!(
                !event.status.is_empty(),
                "a reply carries a status the Gateway can act on"
            );
        }
        other => panic!("expected a NodeEvent reply, got {other:?}"),
    }

    daemon.abort();
    let _ = daemon.await;
}