    use super::*;
    use acowork_core::mqtt_proto::{node_control_command, NodeControlCommand};

    use crate::state::SharedNodeState;
    use crate::test_support::{test_config, test_state, TEST_INSTANCE_ID};

    fn ping_command() -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-1".to_string(),
            command: Some(node_control_command::Command::Ping(Default::default())),
        }
    }

    fn start_command(instance_id: &str) -> NodeControlCommand {
        use acowork_core::mqtt_proto::NodeStart;
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-start".to_string(),
            command: Some(node_control_command::Command::Start(NodeStart {
                agent_id: "com.test.agent".to_string(),
                dev_mode: false,
                instance_id: instance_id.to_string(),
            })),
        }
    }

    #[tokio::test]
    async fn ping_answers_ok() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &ping_command(), None).await;
        assert_eq!(reply.status, "ok");
        assert_eq!(reply.message, "pong");
        assert_eq!(reply.request_id, "req-1");
    }

    #[tokio::test]
    async fn control_gate_rejects_malformed_instance_id() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &start_command("not-a-uuid"), None).await;
        // ADR-073: rejected at the gate — before any ProcessManager or
        // filesystem side effect — so the reply carries the validation
        // error, not a spawn attempt.
        assert_eq!(reply.status, "error");
        assert!(
            reply.message.contains("invalid instance_id"),
            "unexpected reply: {}",
            reply.message
        );
        assert!(reply.message.contains("not-a-uuid"));
    }

    #[tokio::test]
    async fn control_gate_rejects_empty_instance_id() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &start_command(""), None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("invalid instance_id"));
    }

    #[tokio::test]
    async fn lifecycle_instance_id_extraction_maps_all_agent_commands() {
        use acowork_core::mqtt_proto::NodeStop;
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Start(
                acowork_core::mqtt_proto::NodeStart {
                    agent_id: "com.test.agent".to_string(),
                    dev_mode: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            ))),
            Some(TEST_INSTANCE_ID)
        );
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Stop(NodeStop {
                agent_id: "com.test.agent".to_string(),
                reason: String::new(),
                instance_id: TEST_INSTANCE_ID.to_string(),
            }))),
            Some(TEST_INSTANCE_ID)
        );
        // Node-scoped ping has no instance id → None.
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Ping(
                Default::default()
            ))),
            None
        );
    }

    #[tokio::test]
    async fn start_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-2".to_string(),
            command: Some(node_control_command::Command::Start(
                acowork_core::mqtt_proto::NodeStart {
                    agent_id: "com.example".to_string(),
                    dev_mode: false,
                    // ADR-073: valid instance id so the test exercises the
                    // real not-installed path, not the validation gate.
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        // The agent is not installed on this empty node → error (not
        // `not_implemented`, which was the Phase 2a placeholder).
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn install_without_source_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-3".to_string(),
            command: Some(node_control_command::Command::Install(
                acowork_core::mqtt_proto::NodeInstall {
                    agent_id: "com.example".to_string(),
                    package_url: String::new(),
                    local_path: String::new(),
                    dev_mode: false,
                    // ADR-073: valid instance id — the test targets the
                    // missing-source validation, not the UUID gate.
                    instance_id: TEST_INSTANCE_ID.to_string(),
                    ensure: false,
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("package_url"));
    }

    // ── Install → gate admission (ADR-073 install atomicity) ─────────

    /// A gate with no worker running — the shape a handler test needs to
    /// observe *admission* without performing a real install.
    async fn gated_state() -> SharedNodeState {
        let state = test_state();
        state
            .write()
            .await
            .set_install_gate(crate::middleware::common::install_gate::InstallGate::new());
        state
    }

    fn install_command(
        instance_id: &str,
        agent_id: &str,
        local_path: &str,
        ensure: bool,
    ) -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: uuid::Uuid::new_v4().to_string(),
            command: Some(node_control_command::Command::Install(
                acowork_core::mqtt_proto::NodeInstall {
                    agent_id: agent_id.to_string(),
                    package_url: String::new(),
                    local_path: local_path.to_string(),
                    dev_mode: false,
                    instance_id: instance_id.to_string(),
                    ensure,
                },
            )),
        }
    }

    /// The install regression from the triple-install incident: the
    /// front-end may ask twice, but a declarative request for a package
    /// this node already holds must not queue a second copy.
    #[tokio::test]
    async fn ensure_for_an_installed_package_is_not_queued() {
        let state = gated_state().await;
        let config = test_config();
        let existing = uuid::Uuid::new_v4().to_string();
        state.write().await.add_installed(crate::model::agent::InstalledAgent {
            instance_id: existing.clone(),
            agent_id: "com.test.agent".to_string(),
            version: "1.0.0".to_string(),
            name: "Test".to_string(),
            install_path: "D:/tmp/sys".to_string(),
            manifest: acowork_core::AgentManifest::from_toml(
                r#"
                agent_id = "com.test.agent"
                version = "1.0.0"
                name = "Test"
                description = "t"
                author = "t"
                runtime_version = "0.1.0"
                [llm]
                provider = "openai"
                model = "gpt-4"
                "#,
            )
            .unwrap(),
        });

        let cmd = install_command(
            &uuid::Uuid::new_v4().to_string(),
            "com.test.agent",
            "D:/tmp/pkg.bot",
            true,
        );
        let reply = handle_command(&state, &config, &cmd, None).await;

        assert_eq!(reply.status, "ok");
        assert!(reply.message.contains("already satisfied"), "{}", reply.message);
        let gate = state.read().await.install_gate().unwrap();
        assert_eq!(gate.pending_len().await, 0);
        assert!(gate.is_idle().await);
    }

    fn ensure_command(instance_ids: &[String]) -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: uuid::Uuid::new_v4().to_string(),
            command: Some(node_control_command::Command::EnsureAgents(
                acowork_core::mqtt_proto::NodeEnsureAgents {
                    instance_ids: instance_ids.to_vec(),
                    dev_mode: false,
                },
            )),
        }
    }

    /// A slot for an instance this node is not spawning (adopted / fixture).
    fn running_slot(instance_id: &str) -> crate::model::agent::AgentSlot {
        crate::model::agent::AgentSlot {
            instance_id: instance_id.to_string(),
            agent_id: "com.test.agent".to_string(),
            pid: 4242,
            started_at: chrono::Utc::now(),
            workspace: "D:/tmp/ws".to_string(),
            dev_mode: false,
            debug_port: None,
            http_port: 19_900,
        }
    }

    /// The declarative command answers from the node's OWN table, and the
    /// answer is a report, not a verdict: an instance already tracked is
    /// `already_running` (not a second spawn), an untracked one that is not
    /// installed is a per-instance `failed` entry rather than a command
    /// failure, and replaying the same set changes nothing. That report is
    /// what the Gateway logs on a boot pass, so its shape is a contract.
    #[tokio::test]
    async fn ensure_agents_converges_against_the_nodes_own_table() {
        let state = test_state();
        let config = test_config();
        let up = uuid::Uuid::new_v4().to_string();
        let absent = uuid::Uuid::new_v4().to_string();
        assert!(
            state.read().await.track_running(running_slot(&up)),
            "fixture: the instance must be tracked before the command"
        );

        let reply = handle_command(
            &state,
            &config,
            &ensure_command(&[up.clone(), absent.clone()]),
            None,
        )
        .await;

        assert_eq!(reply.status, "partial");
        let result: serde_json::Value =
            serde_json::from_str(reply.result_json.as_deref().expect("result_json"))
                .expect("result_json is JSON");
        assert_eq!(result["already_running"], 1, "{result}");
        assert_eq!(result["started"], 0, "{result}");
        assert_eq!(result["failed"].as_array().expect("failed[]").len(), 1, "{result}");
        assert_eq!(result["failed"][0]["instance_id"], absent.as_str());
        assert!(
            result["failed"][0]["error"]
                .as_str()
                .unwrap_or_default()
                .contains("not installed"),
            "{result}"
        );

        // Level-triggered: the same command again is the same answer, and
        // the tracked instance is still the one tracked instance.
        let again =
            handle_command(&state, &config, &ensure_command(std::slice::from_ref(&up)), None).await;
        assert_eq!(again.status, "ok");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(again.result_json.as_deref().unwrap())
                .unwrap()["already_running"],
            1
        );
        assert_eq!(state.read().await.agent_count(), 1);
        assert_eq!(state.read().await.slot(&up).map(|s| s.pid), Some(4242));
    }

    /// One instance id is one install: a replayed command coalesces into
    /// the queued job instead of queueing a second one.
    #[tokio::test]
    async fn replayed_install_command_coalesces_into_the_queued_job() {
        let state = gated_state().await;
        let config = test_config();
        let instance = uuid::Uuid::new_v4().to_string();
        let cmd = install_command(&instance, "com.test.agent", "D:/tmp/pkg.bot", false);

        let first = handle_command(&state, &config, &cmd, None).await;
        let second = handle_command(&state, &config, &cmd, None).await;

        // `in_progress` (not `ok`) — the job is only queued; the
        // terminal event arrives from the outcome sink once the gate has
        // processed it.
        assert_eq!(first.status, "in_progress");
        assert!(first.message.contains("queued"), "{}", first.message);
        assert_eq!(second.status, "in_progress");
        assert!(second.message.contains("already in progress"), "{}", second.message);
        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 1);
    }

    /// ADR-073: two instance ids are two installs of one package — both
    /// are queued (serially), neither is refused.
    #[tokio::test]
    async fn two_instances_of_one_package_are_both_admitted() {
        let state = gated_state().await;
        let config = test_config();

        for _ in 0..2 {
            let cmd = install_command(
                &uuid::Uuid::new_v4().to_string(),
                "com.test.agent",
                "D:/tmp/pkg.bot",
                false,
            );
            let reply = handle_command(&state, &config, &cmd, None).await;
            assert_eq!(reply.status, "in_progress");
            assert!(reply.message.contains("queued"), "{}", reply.message);
        }

        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 2);
    }

    /// Without a gate there is no install slot, so the command must fail
    /// loudly rather than vanish into an unserviced queue.
    #[tokio::test]
    async fn install_before_the_gate_exists_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = install_command(
            &uuid::Uuid::new_v4().to_string(),
            "com.test.agent",
            "D:/tmp/pkg.bot",
            false,
        );

        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("install gate"), "{}", reply.message);
    }

    /// A malformed instance id is refused at admission — it must never
    /// reach the queue, where the landing directory is derived from it.
    #[tokio::test]
    async fn install_with_a_non_uuid_instance_is_refused() {
        let state = gated_state().await;
        let config = test_config();
        let cmd = install_command("com.test.agent", "com.test.agent", "D:/tmp/pkg.bot", false);

        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("invalid instance_id"), "{}", reply.message);
        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 0);
    }

    #[tokio::test]
    async fn empty_command_answers_error() {        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-4".to_string(),
            command: None,
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn clone_source_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-clone".to_string(),
            command: Some(node_control_command::Command::Clone(
                acowork_core::mqtt_proto::NodeClone {
                    agent_id: "com.example".to_string(),
                    new_agent_id: "com.example.clone".to_string(),
                    mode: "skeleton".to_string(),
                    instance_id: TEST_INSTANCE_ID.to_string(),
                    new_name: String::new(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn upgrade_without_source_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-upgrade".to_string(),
            command: Some(node_control_command::Command::Upgrade(
                acowork_core::mqtt_proto::NodeUpgrade {
                    agent_id: "com.example".to_string(),
                    package_url: String::new(),
                    local_path: String::new(),
                    dev_mode: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("package_url"));
    }

    #[tokio::test]
    async fn publish_prepare_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-prepare".to_string(),
            command: Some(node_control_command::Command::PublishPrepare(
                acowork_core::mqtt_proto::NodePublishPrepare {
                    agent_id: "com.example".to_string(),
                    clean: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn publish_build_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-build".to_string(),
            command: Some(node_control_command::Command::PublishBuild(
                acowork_core::mqtt_proto::NodePublishBuild {
                    agent_id: "com.example".to_string(),
                    output_dir: String::new(),
                    sign: false,
                    key_dir: String::new(),
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }
