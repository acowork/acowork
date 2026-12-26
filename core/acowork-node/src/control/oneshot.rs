//! One-shot control-plane operations behind the CLI: `enroll`, `rename`
//! and `leave` (ADR-055 §6.12/§6.13). Each connects a temporary client,
//! does one job and exits — the daemon's status/LWT are never touched.
//!
//! S3: moved out of `control/mod.rs` unchanged.

use std::sync::Arc;

use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
use acowork_core::node::{node_info_topic, node_status_topic};
use rumqttc::{AsyncClient, QoS};
use tokio::sync::{Mutex, RwLock};

use crate::middleware::common::request_dedup::RequestDedup;
use crate::middleware::common::mqtt_dispatcher as dispatcher;
use crate::middleware::domain::node_enrollment::enroll::{handle_enroll_result, publish_enroll};
use crate::adapter::mqtt::incoming::handle_incoming;
use crate::middleware::common::mqtt_client::{
    NodeMqttClient, NodeMqttMessageCallback, SharedNodeMqttCredentials,
};
use super::NodeControlPlane;
use crate::middleware::domain::node_control::advertise::refresh_live_advertise_host;
use crate::model::config::NodeConfig;
use crate::model::error::NodeError;
use crate::model::node_info::build_node_info;
use crate::model::identity::NodeIdentity;
use crate::state::SharedNodeState;

impl NodeControlPlane {
    /// Enroll-only mode (`acowork-node enroll`): publish the identity
    /// (retained info) once, then exit. The status topic is left at
    /// "offline" because no daemon is running — daemon liveness is
    /// owned by the LWT / explicit status publishes, not enrollment.
    ///
    /// ADR-055 Phase 5a: with `--token` this also performs the
    /// enrollment handshake — the Gateway replies on
    /// `enroll_result` with a long-lived node_token, which is
    /// persisted into identity.json before the command exits.
    pub async fn enroll(config: NodeConfig) -> Result<(), NodeError> {
        config.ensure_dirs()?;

        let gateway_addr = config.gateway_addr();
        let identity = NodeIdentity::load_or_create(
            &config.home,
            config.name.as_deref(),
            &gateway_addr,
            config.gw_id.as_deref(),
        )?;
        let node_id = identity.node_id.clone();

        let state: SharedNodeState = Arc::new(crate::state::NodeState::new(config.max_agents));
        let dedup: Arc<Mutex<RequestDedup>> = Arc::new(Mutex::new(RequestDedup::default()));

        // Minimal bootstrap for the one-shot enrollment: publish info
        // retained + status online, wait briefly for the QoS 1 flow,
        // then publish status offline retained and return.
        let bs_identity = Arc::new(RwLock::new(identity.clone()));
        let bs_config = config.clone();
        let bs_state = state.clone();
        let bs_home = config.home.clone();
        let bs_gateway_addr = gateway_addr.clone();
        // Cloned BEFORE the bootstrap closure moves it in — the
        // message callback (created after connect) also needs it.
        let dispatch_identity = bs_identity.clone();
        let mqtt_credentials: SharedNodeMqttCredentials = Arc::new(Mutex::new(
            identity
                .node_token
                .clone()
                .or_else(|| config.token.clone()),
        ));
        let bs_credentials = mqtt_credentials.clone();
        let bootstrap = Arc::new(move |client: AsyncClient| {
            let identity = bs_identity.clone();
            let config = bs_config.clone();
            let state = bs_state.clone();
            let home = bs_home.clone();
            let gateway_addr = bs_gateway_addr.clone();
            tokio::spawn(async move {
                let id = identity.read().await.clone();
                let status_topic = node_status_topic(&id.node_id);
                let _ = client
                    .publish(&status_topic, QoS::AtLeastOnce, true, "online".as_bytes())
                    .await;
                let live_host = refresh_live_advertise_host(&state, &config);
                let info = build_node_info(&id, &config, &live_host, 0);
                let envelope = DataEnvelope {
                    gateway_id: String::new(),
                    epoch: String::new(),
                    version: 1,
                    payload: Some(data_envelope::Payload::NodeInfo(info)),
                };
                let _ = client
                    .publish(
                        node_info_topic(&id.node_id),
                        QoS::AtLeastOnce,
                        true,
                        prost::Message::encode_to_vec(&envelope),
                    )
                    .await;
                // ADR-055 Phase 5a: request the long-lived node token.
                //
                // Subscribe to the reply BEFORE asking: the message
                // callback that persists the token only ever sees topics
                // this client subscribed to, and the daemon's bootstrap is
                // not running here. Without this SUBSCRIBE the handshake
                // is one-way — the request goes out, the token never
                // lands, and every later request is rejected with
                // "invalid node token". Found by the end-to-end enroll
                // test; the previous code subscribed only in
                // `control::plane`'s daemon bootstrap.
                let _ = client
                    .subscribe(
                        acowork_core::node::node_enroll_result_topic(&id.node_id),
                        QoS::AtLeastOnce,
                    )
                    .await;
                publish_enroll(&client, &id, &config).await;
                {
                    let mut id = identity.write().await;
                    id.mark_enrolled(&gateway_addr);
                    let _ = id.save(&home);
                }
                let s = std::sync::Arc::clone(&state);
                s.set_connected(true, Some(gateway_addr));
                s.save_snapshot(&home);
            });
        });

        // Set when the Gateway's enroll_result has been consumed, so the
        // one-shot can wait for the answer instead of guessing with a
        // sleep. Without it, a slow Gateway means "enrolled" is printed
        // for a node that never received a token (found by the
        // end-to-end enroll test).
        let enroll_replied = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let dispatch_node_id = node_id.clone();
        let dispatch_dedup = dedup.clone();
        let dispatch_replied = enroll_replied.clone();
        let dispatch_service: std::sync::Arc<dyn crate::service::node_control::NodeControlService> =
            std::sync::Arc::new(crate::middleware::domain::node_control::DaemonNodeControl::new(
                config.clone(),
                state.clone(),
            ));
        let dispatch_home = config.home.clone();
        let dispatch_credentials = bs_credentials.clone();
        // Kept for the final persist below — message_callback moves
        // dispatch_identity into its closure.
        let final_identity = dispatch_identity.clone();
        let message_callback: NodeMqttMessageCallback = Arc::new(move |topic, payload| {
            let node_id = dispatch_node_id.clone();
            let dedup = dispatch_dedup.clone();
            let service = dispatch_service.clone();
            let identity = dispatch_identity.clone();
            let home = dispatch_home.clone();
            let credentials = dispatch_credentials.clone();
            let replied = dispatch_replied.clone();
            tokio::spawn(async move {
                // ADR-055 Phase 5a: persist the node_token and switch
                // the live CONNECT credential before the one-shot
                // exits.
                if handle_enroll_result(&topic, &payload, &identity, &home).await {
                    replied.store(true, std::sync::atomic::Ordering::SeqCst);
                    // Snapshot the token before the awaited credential
                    // swap: a guard held across await (if-let scrutinee
                    // temporary) would stall the identity writer
                    // (261a8f77 lock-discipline class).
                    let token = identity.read().await.node_token.clone();
                    if let Some(token) = token {
                        *credentials.lock().await = Some(token);
                    }
                    return;
                }
                let _ = handle_incoming(
                    &node_id,
                    &topic,
                    &payload,
                    &dedup,
                    service.as_ref(),
                    &identity,
                )
                .await;
            });
        });

        let client = NodeMqttClient::connect(
            &config.gateway_host,
            config.gateway_mqtt_port,
            &node_id,
            mqtt_credentials,
            // One-shot enrollment never announced NodeReady; nothing to
            // clear on disconnect.
            None,
            bootstrap,
            Some(message_callback),
        )
        .await?;
        // Reply path for this one-shot command. Bound and released by this
        // function — see `mqtt_dispatcher`'s ownership note.
        let reply_handle = client.shared_handle();
        dispatcher::install(reply_handle.clone());

        // Give the QoS 1 publishes time to flush through the event
        // loop, then wait for the Gateway's enroll_result rather than
        // assuming it arrives inside that flush window. The handshake is
        // what this command exists for; reporting success without it
        // leaves a node that every later request is rejected for.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let reply_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while !enroll_replied.load(std::sync::atomic::Ordering::SeqCst)
            && tokio::time::Instant::now() < reply_deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        if !enroll_replied.load(std::sync::atomic::Ordering::SeqCst) {
            // Not fatal: a Gateway with auth disabled mints no token, and
            // a first-boot enroll without one is still a valid state.
            tracing::warn!(
                node_id = %node_id,
                "No enroll_result received — enrollment handshake did not complete"
            );
        }

        let status_topic = node_status_topic(&node_id);
        let _ = client
            .publish_text(&status_topic, "offline", QoS::AtLeastOnce, true)
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        let mut identity = final_identity.read().await.clone();
        identity.mark_enrolled(&gateway_addr);
        identity.save(&config.home)?;
        tracing::info!(
            node_id = %identity.node_id,
            node_name = %identity.node_name,
            node_token = identity.node_token.as_deref().map(|_| "<set>").unwrap_or("<none>"),
            gateway = %gateway_addr,
            "Node enrolled (identity persisted)"
        );
        dispatcher::release(&reply_handle);
        Ok(())
    }

}
