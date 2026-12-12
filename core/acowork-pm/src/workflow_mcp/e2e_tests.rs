//! e2e：**只**用工作流 MCP 面，从一个空库搭出一张图并跑起来。
//!
//! 这些测试模拟的是产品要求本身——"界面上人要做的每一步，AI 都要能做"：
//! 建模板 → 建工作流 → 拉自己进成员 → 加节点（一个来自模板、一个手写）→
//! 连线 → 激活 → 开跑 → 看轮次 → 中止。每一步都走 `tools/call`，不碰 store。
//!
//! 另外三条是**闸门**证据，不是顺带覆盖：无身份不能写、非 owner 不能改、
//! 成环被拒。

#[cfg(test)]
mod tests {

    use axum::Router;
    use axum::body::{Body, to_bytes};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use crate::config::PmConfig;
    use crate::workflow_mcp::WORKFLOW_MCP_PATH;

    /// The **production** router, not a hand-wired one.
    ///
    /// These tests deliberately drive `PmService::router()`: a local
    /// `Router::new().route(WORKFLOW_MCP_PATH, …)` would keep passing after
    /// `server.rs` stopped merging the face (or merged it under a different
    /// path), and the only symptom in production would be a 404 that no test
    /// saw. Assembly is part of the contract, so it is under test.
    async fn app() -> (Router, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = PmConfig {
            data_dir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let service = crate::server::PmService::new(cfg)
            .await
            .expect("PM service builds");
        (service.router(), tmp)
    }

    /// 一次 `tools/call`，返回 JSON-RPC 响应原文。
    async fn call(router: &Router, actor: Option<&str>, name: &str, args: Value) -> Value {
        let mut builder = axum::http::Request::builder()
            .method("POST")
            .uri(WORKFLOW_MCP_PATH)
            .header("content-type", "application/json");
        if let Some(a) = actor {
            builder = builder.header("x-mcp-actor", a);
        }
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let req = builder.body(Body::from(body.to_string())).unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// `tools/call` 的成功体（`content[0].text` 解析回 JSON）。
    async fn ok(router: &Router, actor: Option<&str>, name: &str, args: Value) -> Value {
        let v = call(router, actor, name, args).await;
        assert!(
            v.get("error").is_none(),
            "{name} failed: {}",
            v["error"]["message"]
        );
        serde_json::from_str(
            v["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_else(|| panic!("{name}: no text content in {v}")),
        )
        .unwrap()
    }

    /// 错误体（断言错误种类，而不是只断言"失败了"）。
    async fn err(router: &Router, actor: Option<&str>, name: &str, args: Value) -> (i64, String) {
        let v = call(router, actor, name, args).await;
        assert!(v.get("error").is_some(), "{name} should have failed: {v}");
        (
            v["error"]["code"].as_i64().unwrap(),
            v["error"]["message"].as_str().unwrap().to_string(),
        )
    }

    const ME: &str = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";

    /// `tools/list` on an arbitrary face path (the production router serves
    /// both `/mcp` and `/workflow-mcp`).
    async fn list_tools(router: &Router, path: &str) -> Value {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
            ))
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn tool_names(listed: &Value) -> Vec<String> {
        listed["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("no tools in {listed}"))
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    /// 两个面在**同一个生产 router** 上并存，工具集不相交。
    ///
    /// 这条守的是 merge 本身：把某一个面挂错路径、或者两个面共用了同一份
    /// manifest，都只在运行时才看得见（Agent 在 Tools 面板里看到另一面的
    /// 工具，或一个都看不到）。
    #[tokio::test]
    async fn the_production_router_serves_both_faces_with_disjoint_tools() {
        let (router, _tmp) = app().await;

        let mut workflow_tools = tool_names(&list_tools(&router, WORKFLOW_MCP_PATH).await);
        let mut project_tools = tool_names(&list_tools(&router, crate::mcp::McpFace::Project.path()).await);
        workflow_tools.sort();
        project_tools.sort();
        assert!(workflow_tools.iter().all(|t| t.starts_with("workflow_")));
        assert!(project_tools.iter().all(|t| t.starts_with("pm_")));
        assert!(
            workflow_tools
                .iter()
                .all(|t| project_tools.binary_search(t).is_err()),
            "the faces must not share tool names"
        );
    }

    /// 独立的服务面：`tools/list` 只有 `workflow_*`，且 `serverInfo.name` 不同。
    #[tokio::test]
    async fn the_face_lists_only_workflow_tools_and_identifies_itself() {
        let (router, _tmp) = app().await;

        let req = axum::http::Request::builder()
            .method("POST")
            .uri(WORKFLOW_MCP_PATH)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
            ))
            .unwrap();
        let v: Value = serde_json::from_slice(
            &to_bytes(
                router.clone().oneshot(req).await.unwrap().into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let tools = v["result"]["tools"].as_array().unwrap();
        assert!(!tools.is_empty());
        for t in tools {
            let name = t["name"].as_str().unwrap();
            assert!(
                name.starts_with("workflow_"),
                "the workflow face must not expose foreign tools: {name}"
            );
        }

        let req = axum::http::Request::builder()
            .method("POST")
            .uri(WORKFLOW_MCP_PATH)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{}}"#,
            ))
            .unwrap();
        let v: Value = serde_json::from_slice(
            &to_bytes(router.oneshot(req).await.unwrap().into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(v["result"]["serverInfo"]["name"], "acowork-workflow");
    }

    /// 主链路：模板 → 工作流 → 成员 → 画布 → 连线 → 激活 → 开跑 → 看轮次。
    #[tokio::test]
    async fn an_agent_can_build_and_run_a_whole_workflow_through_this_face_alone() {
        let (router, _tmp) = app().await;

        // 1. 节点模板：一个 plan，一个 review（人类审批）。
        let plan = ok(
            &router,
            Some(ME),
            "workflow_create_template",
            json!({ "title": "plan", "type": "task", "approval": "auto" }),
        )
        .await;
        let plan_tpl = plan["id"].as_str().unwrap().to_string();
        ok(
            &router,
            Some(ME),
            "workflow_create_template",
            json!({ "title": "review", "type": "checkpoint", "approval": "human" }),
        )
        .await;

        let list = ok(&router, None, "workflow_list_templates", json!({})).await;
        assert_eq!(list["total"], 2);

        // 2. 工作流实体（创建者 = owner，从 draft 起步）。
        let wf = ok(
            &router,
            Some(ME),
            "workflow_create",
            json!({ "title": "nightly", "description": "build then review" }),
        )
        .await;
        let wid = wf["id"].as_str().unwrap().to_string();
        assert_eq!(wf["status"], "draft");

        // 3. 成员：创建者已被种进成员名单，所以先 `already_member` 为真；
        //    再邀一个执行 agent（AI 读不到自己的 instance id，用 "me"）。
        let me_member = ok(
            &router,
            Some(ME),
            "workflow_add_member",
            json!({ "workflow_id": wid, "instance_id": "me" }),
        )
        .await;
        assert_eq!(
            me_member["already_member"], true,
            "the creator is seeded as a member at creation"
        );
        let other = "9a1f0c3e-5b6d-4c8a-9f1e-2d7b8c6a5e40";
        let added = ok(
            &router,
            Some(ME),
            "workflow_add_member",
            json!({ "workflow_id": wid, "instance_id": other }),
        )
        .await;
        assert_eq!(added["already_member"], false);
        assert_eq!(added["member_count"], 2);

        // 4. 画布：一个节点从模板拷贝，一个手写；后者派给 "me"。
        let n1 = ok(
            &router,
            Some(ME),
            "workflow_add_node",
            json!({ "workflow_id": wid, "template_id": plan_tpl, "x": 0.0, "y": 0.0 }),
        )
        .await;
        let node_a = n1["node_id"].as_str().unwrap().to_string();
        assert_eq!(n1["node"]["title"], "plan");
        assert_eq!(n1["node"]["template_id"], plan_tpl.as_str());

        let n2 = ok(
            &router,
            Some(ME),
            "workflow_add_node",
            json!({
                "workflow_id": wid,
                "title": "ship",
                "type": "checkpoint",
                "approval": "human",
                "assignee": other,
                "x": 200.0,
                "y": 0.0
            }),
        )
        .await;
        let node_b = n2["node_id"].as_str().unwrap().to_string();
        assert_eq!(n2["node"]["assignee"], other);

        // 5. 连线：plan → ship。
        let e = ok(
            &router,
            Some(ME),
            "workflow_add_edge",
            json!({ "workflow_id": wid, "from_node_id": node_a, "to_node_id": node_b }),
        )
        .await;
        assert_eq!(e["edge"]["from"], node_a.as_str());
        assert_eq!(e["edge_count"], 1);

        // 成环被拒：ship → plan。
        let (_, msg) = err(
            &router,
            Some(ME),
            "workflow_add_edge",
            json!({ "workflow_id": wid, "from_node_id": node_b, "to_node_id": node_a }),
        )
        .await;
        assert!(msg.contains("dependency_cycle"), "unexpected error: {msg}");

        // 6. 读回整图（AI 据此确认自己搭对了）。
        let def = ok(
            &router,
            None,
            "workflow_get_definition",
            json!({ "workflow_id": wid }),
        )
        .await;
        assert_eq!(def["node_count"], 2);
        assert_eq!(def["edge_count"], 1);

        // 7. 激活并开跑。
        let active = ok(
            &router,
            Some(ME),
            "workflow_update",
            json!({ "workflow_id": wid, "status": "active" }),
        )
        .await;
        assert_eq!(active["status"], "active");

        let run = ok(
            &router,
            Some(ME),
            "workflow_run",
            json!({ "workflow_id": wid }),
        )
        .await;
        let rid = run["id"].as_str().unwrap().to_string();
        assert_eq!(run["status"], "running");
        assert_eq!(run["task_count"], 2);

        // 8. 运行态：两个节点各物化成一个任务，入口节点已排期。
        let detail = ok(
            &router,
            None,
            "workflow_get_run",
            json!({ "workflow_id": wid, "run_id": rid }),
        )
        .await;
        let tasks = detail["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 2);
        let entry = tasks
            .iter()
            .find(|t| t["node_id"] == node_a.as_str())
            .expect("entry node task");
        assert!(
            entry["start_at"].is_string(),
            "an entry node must be scheduled immediately: {entry}"
        );
        let downstream = tasks
            .iter()
            .find(|t| t["node_id"] == node_b.as_str())
            .expect("downstream node task");
        assert!(
            downstream["start_at"].is_null(),
            "a downstream node must not be scheduled before its upstream releases: {downstream}"
        );

        let runs = ok(
            &router,
            None,
            "workflow_list_runs",
            json!({ "workflow_id": wid }),
        )
        .await;
        assert_eq!(runs["total"], 1);

        // 9. 中止。
        let cancelled = ok(
            &router,
            Some(ME),
            "workflow_cancel_run",
            json!({ "workflow_id": wid, "run_id": rid }),
        )
        .await;
        assert_eq!(cancelled["status"], "cancelled");
    }

    /// 无身份只能读：写工具一律 401（与 `pm_*` 面同一把尺）。
    #[tokio::test]
    async fn writes_require_an_authenticated_caller() {
        let (router, _tmp) = app().await;
        let (code, msg) = err(&router, None, "workflow_create", json!({ "title": "x" })).await;
        assert_eq!(code, -32001, "expected unauthenticated, got {msg}");
    }

    /// 非成员不能改画布；成员可改画布但不能启动 / 加成员 / 改 status。
    #[tokio::test]
    async fn a_member_may_edit_canvas_but_not_start_or_invite() {
        let (router, _tmp) = app().await;
        let wf = ok(
            &router,
            Some(ME),
            "workflow_create",
            json!({ "title": "mine" }),
        )
        .await;
        let wid = wf["id"].as_str().unwrap().to_string();

        let other = "9a1f0c3e-5b6d-4c8a-9f1e-2d7b8c6a5e40";
        // Stranger (not on the roster): canvas write refused.
        let (code, msg) = err(
            &router,
            Some(other),
            "workflow_add_node",
            json!({ "workflow_id": wid, "title": "sneaky" }),
        )
        .await;
        assert_eq!(code, -32002, "expected forbidden, got {msg}");
        assert!(
            msg.contains("member") || msg.contains("roster"),
            "unhelpful error: {msg}"
        );

        // Owner invites the agent — then canvas writes succeed.
        ok(
            &router,
            Some(ME),
            "workflow_add_member",
            json!({ "workflow_id": wid, "instance_id": other }),
        )
        .await;
        let node = ok(
            &router,
            Some(other),
            "workflow_add_node",
            json!({ "workflow_id": wid, "title": "member-built", "assignee": other }),
        )
        .await;
        assert_eq!(node["node"]["title"], "member-built");

        let renamed = ok(
            &router,
            Some(other),
            "workflow_update",
            json!({ "workflow_id": wid, "title": "mine (member rename)" }),
        )
        .await;
        assert_eq!(renamed["title"], "mine (member rename)");

        // Human gates: status, run, invite stay owner-only.
        let (code, _) = err(
            &router,
            Some(other),
            "workflow_update",
            json!({ "workflow_id": wid, "status": "active" }),
        )
        .await;
        assert_eq!(code, -32002, "member must not activate");

        ok(
            &router,
            Some(ME),
            "workflow_update",
            json!({ "workflow_id": wid, "status": "active" }),
        )
        .await;
        let (code, msg) = err(
            &router,
            Some(other),
            "workflow_run",
            json!({ "workflow_id": wid }),
        )
        .await;
        assert_eq!(code, -32002, "member must not start a run: {msg}");

        let stranger = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let (code, _) = err(
            &router,
            Some(other),
            "workflow_add_member",
            json!({ "workflow_id": wid, "instance_id": stranger }),
        )
        .await;
        assert_eq!(code, -32002, "member must not invite");
    }

    /// 非成员 assignee 被拒：成员名单是画布的权限边界。
    #[tokio::test]
    async fn a_node_assignee_must_be_a_workflow_member() {
        let (router, _tmp) = app().await;
        let wf = ok(
            &router,
            Some(ME),
            "workflow_create",
            json!({ "title": "w" }),
        )
        .await;
        let wid = wf["id"].as_str().unwrap().to_string();

        let other = "9a1f0c3e-5b6d-4c8a-9f1e-2d7b8c6a5e40";
        let (_, msg) = err(
            &router,
            Some(ME),
            "workflow_add_node",
            json!({ "workflow_id": wid, "title": "n", "assignee": other }),
        )
        .await;
        assert!(
            msg.contains("not a member") && msg.contains("workflow_add_member"),
            "the error must name the fix: {msg}"
        );
    }

    /// 共享模板库的治理闸：改/删别人的模板被拒，自己的可以。
    ///
    /// 模板是共享蓝图（design 36 D3）：别人的图里存的是拷贝，改了模板不会
    /// 立刻有任何可见影响，下一次拖入才带上——所以这个闸不能靠"看得见的破坏"
    /// 来补，必须在写入口拒绝。
    #[tokio::test]
    async fn a_template_can_only_be_changed_by_its_creator() {
        let (router, _tmp) = app().await;

        let tpl = ok(
            &router,
            Some(ME),
            "workflow_create_template",
            json!({ "title": "做设计" }),
        )
        .await;
        let tid = tpl["id"].as_str().unwrap().to_string();

        let other = "9a1f0c3e-5b6d-4c8a-9f1e-2d7b8c6a5e40";
        let (code, msg) = err(
            &router,
            Some(other),
            "workflow_update_template",
            json!({ "template_id": tid, "title": "改了别人的" }),
        )
        .await;
        assert_eq!(code, -32002, "expected forbidden, got {msg}");
        assert!(
            msg.contains("creator") && msg.contains("workflow_create_template"),
            "the error must name the rule and the way out: {msg}"
        );

        let (code, msg) = err(
            &router,
            Some(other),
            "workflow_delete_template",
            json!({ "template_id": tid }),
        )
        .await;
        assert_eq!(code, -32002, "expected forbidden, got {msg}");

        // 创建者自己仍然可以改——闸门是所有权，不是"谁都不能用"。
        let updated = ok(
            &router,
            Some(ME),
            "workflow_update_template",
            json!({ "template_id": tid, "title": "做设计（二版）" }),
        )
        .await;
        assert_eq!(updated["title"], "做设计（二版）");
    }

    /// 增量编辑是原子的：同一个节点被并行改两次，两次都落地。
    #[tokio::test]
    async fn concurrent_node_edits_do_not_lose_each_other() {
        let (router, _tmp) = app().await;
        let wf = ok(
            &router,
            Some(ME),
            "workflow_create",
            json!({ "title": "w" }),
        )
        .await;
        let wid = wf["id"].as_str().unwrap().to_string();

        // Two independent adds fired together — the classic lost-update shape.
        let (a, b) = tokio::join!(
            ok(
                &router,
                Some(ME),
                "workflow_add_node",
                json!({ "workflow_id": wid, "title": "a" })
            ),
            ok(
                &router,
                Some(ME),
                "workflow_add_node",
                json!({ "workflow_id": wid, "title": "b" })
            ),
        );
        assert!(a["ok"].as_bool().unwrap() && b["ok"].as_bool().unwrap());

        let def = ok(
            &router,
            None,
            "workflow_get_definition",
            json!({ "workflow_id": wid }),
        )
        .await;
        assert_eq!(
            def["node_count"], 2,
            "an incremental edit must not overwrite a concurrent one: {def}"
        );
    }
}
