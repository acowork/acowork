# ADR-135 验收矩阵（§7 #1–14 + §9.8 #15–29）

> 契约源：[docs/adr/zh/ADR-135-subagent-in-package-orchestration.md](../../adr/zh/ADR-135-subagent-in-package-orchestration.md)  
> 状态：`covered` = CI 可证伪；`gap` = 待补；`manual-only` = 刻意不进 CI。  
> 更新规则：补测或修回归时同步改本表的 Status / Test id。

## §7 可证伪验收（1–14）

| # | 摘要 | Status | Layer | Test id |
|---|---|---|---|---|
| 1 | `/api/agents` 无子 agent 条目（D3） | covered | unit | `d3_child_host_has_no_mqtt_or_http_identity` |
| 2 | 主上下文有子 agent 段；`intent_send(subagent:x)` 同 tool call 返回答复（D7/D8/U7） | covered | unit | `dispatch_sync_returns_mock_reply`；`prepare_enabled_builds_prompt_and_catalog` |
| 3 | 子请求父无权限路径 → 拒（D9） | covered | unit | `d9_child_shell_is_dropped_when_parent_has_no_shell`；`intersect_sets_rejects_broader_child_than_parent` |
| 4 | 子工具表无 `intent_send`、无 memory（D6/D15）；chat 例外见 §9 | covered | unit | `child_host_omits_intent_send`；`d19_chat_forbidden_face_*` |
| 5 | 包升级后包层替换；workspace/实例层保留；实例覆盖包（D2） | covered | unit | `instance_overrides_package_same_name` |
| 6 | 仅 chat → workers off；有非 chat subagent → 自动 enable（不靠 manifest 开关） | covered | unit | `prepare_chat_only_keeps_workers_off`；`prepare_non_chat_subagent_auto_enables_workers` |
| 7 | 子 session 不进主 Session tab / `openSessionIds`；胶囊随父切换（D12 U5/U6）；Chat→Execute 走主 tab | covered | desktop | `DelegationCapsuleBar` + `subagentCapsuleStore.test.ts`「D12 U5」；`AgentChatView.test.tsx`「jumps to the primary Execute Session tab」 |
| 8 | 主气泡 = 最新 assistant + 状态；子视图无 composer（D12 U1/U3） | covered | desktop | `DelegationBubble.test.tsx`；`ChildSessionView.cite.test.tsx`「does not render a composer」 |
| 9 | 子授权在父面作答；子面无写入口（D12 U4） | covered | unit | `d12_u4_projects_approval_onto_parent_chunk_tx` |
| 10 | 空闲宿主回收 + ΔRSS（D13 R7） | manual-only | — | `p0_scan_rss_calibration`（scan-only）；完整宿主 RSS 不进 CI |
| 11 | Stop 父 → 子 interrupted；子失败不 Stop 父；已 reply 后 Stop 不改写（D14） | covered | unit | `parent_cancel_returns_parent_interrupted`；`wait_idle_wins_over_user_stop_race` |
| 12 | `install_subagent` → origin=instance 可覆盖包（D16） | covered | unit | `install_subagent_writes_instance_definition` |
| 13 | 子 work_dir 以 `/subagents/<name>/workspace` 结尾；可独立 agent_config（D9/D15） | covered | unit | `workspace_dir_helper_ends_with_workspace`；`agent_config_inherits_parent_once_only` |
| 14 | Setup 选子时隐藏 memory / permission / schedule / chatRouter（D15） | covered | desktop | `rightPanelGate.test.ts` `panelsDialogTabsForTarget` |

## §9.8 验收（15–29）

| # | 摘要 | Status | Layer | Test id |
|---|---|---|---|---|
| 15 | 未声明 `subagents/chat/` → 平台默认顶上（D18） | covered | unit | `d18_default_chat_agent_is_seeded_only_when_absent`；`d18_seeded_default_never_shadows_a_package_chat_definition` |
| 16 | chat 工具表无写/执行类；Setup 对丢弃工具有告警（D19） | covered | unit+desktop | `d19_*`；`AgentPanelsDialog.test.tsx` |
| 17 | 只读 MCP 问答不产生执行会话（D19） | covered | unit | `a_chat_turn_that_answers_alone_mints_no_execution`；`a_chat_turn_answering_through_a_read_only_mcp_tool_*` |
| 18 | chat→execute 回执非答复；发往他 bot 拒（D20/D21 R4） | covered | unit | `r2_a_delegated_chat_turn_writes_a_receipt_and_a_result_row`；`d20_execute_target_is_refused_without_a_chat_link` |
| 19 | N bot → 1 群日志 + N chat session；可读全群（D22/D23） | covered | unit | `d22_chat_turn_keeps_one_session_per_counterparty`（每对话方一 session；群日志仍为 user 服务一份） |
| 20 | 同 `message_id` 重投 → chat session 一份入站（D22） | covered | unit | `d22_same_inbound_message_id_is_idempotent_on_chat_session`；`d22_inbound_idempotency_key_prefers_chat_row_id` |
| 21 | 群日志 = 回执+结果行；回执行无 id；空答复程序化回执（D22/R2） | covered | unit | `d22_receipt_row_*`；`r2_a_delegated_*`；**结算 message_id** 见下 |
| 22 | 90% → 移窗保留 10%；落盘不减；self 可读回（D24） | covered | unit | `a_chat_session_shifts_its_window_and_never_rewrites_the_log` |
| 23 | 移窗前后落盘字节不变（D24） | covered | unit | 同上 |
| 24 | 一次派发一个气泡；续投同气泡（D25） | covered | desktop | `AgentChatView.test.tsx`；`DelegationBubble.test.tsx` |
| 25 | 子气泡无折叠/续投/交付物（D25） | covered | desktop | `AgentChatView` “exactly one bubble…” |
| 26 | 迁移 `--dry-run` 计数 + 幂等（D28） | manual-only | script | 离线演练；不进默认 CI |
| 27 | `chat-blocks` / `rounds_cache` 已删 + 实机渲染 | manual-only | structural | 文件已删；实机渲染不进 CI |
| 28 | 任务派发链路零变化（D30） | covered | unit+desktop | `TurnPolicy::PmTask`；`GroupChatPanel.pmDispatch.test.tsx` |
| 29 | 引用即入口；群→chat 引用只读 hop；群内 Chat→Execute 在**本群 tab 条**开成员 tab（2026-12-29 起，不再跳该 bot 页面）；仅所有者（R2#7） | covered | desktop | `GroupChatPanel.chatCitation.test.tsx`；`ChildSessionView.cite.test.tsx`；`GroupChatTabs.test.tsx` |

## 生产故障闭环（矩阵外强制项）

| 故障 | Status | Test id |
|---|---|---|
| Chat 答案 `message_id` ≠ 人行 → `delivery.answered` | covered | `chat_answer_row_ids_tests::answer_id_is_not_the_human_row_id`；`chat_answer_reusing_human_message_id_is_a_silent_no_op`；`chat_answer_with_fresh_message_id_settles_the_human_row`；`a_chat_native_agent_message_settles_the_human_row`；`chat_append_meta_settles_delivery_answered`；`chat_answer_append_posts_fresh_message_id_to_gateway` |
| 失败仍 append 结算行 | covered | `chat_failure_answer_with_fresh_id_settles_human_row` |
| Chat GiveUp（无长暂停） | covered | `chat_host_gives_up_after_fast_tier_instead_of_long_pause`；`chat_give_up_failure_text_settles_like_append` |
| Chat 用 child `agent_config` 模型 | covered | `chat_turn_seeds_model_from_child_agent_config_not_provider_list_order` |
| Chat 宿主共享父 workspace / CWD / identity / Self 名 | covered | `chat_host_inherits_parent_workspaces_and_identity` |
| Chat 默认开官方 memory（recall on / store off；关后不重开；不继承 execute MCP 全表） | covered | `chat_setup_activates_parent_memory_mcp_for_recall`；`d19_role_face_selects_the_right_forbidden_list`；`chat_drops_only_the_tools_the_server_declares_writers` |
| 回收后同对话方 resume 同文件 | covered | `d22_after_idle_reclaim_same_counterparty_resumes_same_conversation_file` |
| 构建产物含 `preferred_provider` | manual-only | script | `dev/common/adr135-runtime-evidence.ps1` 需真机构建产物；`dev/ci.sh` / workflows 零引用，不进 CI |
| 薄 e2e：私聊 settle + exe profile | covered | `dev/e2e/adr135_chat_settle_smoke.py`（需已启动 Gateway/Runtime；非默认 CI） |

## Wave 归属

- Wave 1：结算 / 失败 append / GiveUp 文案结算 / desktop `turnInflight` — **done**
- Wave 2：child agent_config 种子 + evidence 脚本 — **done**
- Wave 3：§7 #1/#3、D14、D21、D22 入站幂等、U3/U5 负向断言 — **done**
- Wave 4：薄 e2e smoke（chat settle + exe profile）— **done**
