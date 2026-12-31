# 群消息路由 · 分模块实施计划（配套 ADR-137）

- 日期：2026-12-30（评审后修订）
- 规格：[ADR-137 中文正本](../../adr/zh/ADR-137-group-message-routing-decision.md)（英文对照：[ADR-137 en](../../adr/en/ADR-137-group-message-routing-decision.md)）
- 范围：user 服务（群设置字段与接口、卡片词表、作答与收口、读模型、写入入口放行）、core（`notice_type` 词表）、Gateway（判定内核 / 上下文 / 编排 / 接线）、Desktop + Mobile（群设置面板与卡片呈现）
- 状态：**已取消（Cancelled）** — 配套 ADR-137 于 2026-12-31 退役；裸消息归档，寻址靠 `@` 或就地再寻址
- 不做：不新增 agent 身份或会话；不改 `chat_history_read` 的窗口上限；不新增模型 SDK；不新增部署级开关
- 本版相对初稿的变化：默认接收方被群级 `auto_route` 开关取代；新增群自定义提示词；单 bot 群确定性直投；判定去重按人类行；"不用"落收口行；修正卡行与写入入口的冲突

---

## 0. 模块总览

| # | 模块 | 层 | 主要改动文件 | 依赖 | 独立回滚 |
|---|---|---|---|---|---|
| M0 | `notice_type` 词表 | model（core） | `core/acowork-core/src/intent.rs` | — | 直接 revert（无行写入时） |
| M1 | 判定内核（纯） | middleware/domain | `core/acowork-gateway/src/middleware/domain/group_route/{mod,prompt,wire,verdict}.rs` | — | 死代码，revert 无副作用 |
| M2 | 判定上下文（候选 + 有界窗口） | middleware/{domain,common} | `group_route/context.rs`；`middleware/common/chat_page.rs`（`apply_page_budget` 下移） | M1 | 死代码 |
| M3 | 判定编排（候选链 / 限流 / 防抖 / 审计 / 后台任务） | middleware/domain | `group_route/service.rs` | M1, M2 | 死代码 |
| M4 | 群设置：开关与提示词 | user 服务 | `core/acowork-user/src/{chat_sessions.rs,http/chat_sessions_api.rs}` | — | 字段保留即可，关闭开关回历史行为 |
| M5 | 卡片作答、收口与读模型 | user 服务 | `core/acowork-user/src/{chat_card.rs,chat_view.rs,chat_sessions.rs}` | M0 | 词表退回 + 旧卡隐藏 |
| M6 | 接线（归档分支 → 后台任务；单 bot 直投） | adapter + service + startup | `service/group_route.rs`、`adapter/http/intent/chat.rs`、`middleware/domain/intent/chat_client.rs`、`startup/state.rs` | M3, M4, M5 | 开关关闭即回历史行为 |
| M7 | 前端：群设置面板与卡片 | Desktop / Mobile | `GroupChatPanel.tsx`、`GroupChatScreen.tsx`、`ChatNoticeEventRow.tsx` / `ChatNoticeRow.tsx`、两处 `lib/chatCardAnswer.ts`、两处 `chatTurnInflight.ts` | M4, M5 | 见各节 |

交付顺序：M0 → M1 → M2 → M3 → M4 → M5 → M6 → M7。M1 / M2 / M4 可并行（互相无依赖）。**M6 是唯一让特性生效的一步**，M6 之前全程零行为变化。

---

## 1. M1 — 判定内核（纯，无 I/O）

- **改动文件**：`core/acowork-gateway/src/middleware/domain/group_route/mod.rs`、`prompt.rs`、`wire.rs`、`verdict.rs`（模块形状对照 `middleware/domain/probe/{wire.rs,runner.rs}` 的纯 / I/O 分工）。
- **契约**
  - `RouteCandidate { agent_instance_id, label, blurb }`、`WindowRow { from, body, ts }`、`JudgeInput { candidates, window, utterance, group_notes: Option<String> }`。
  - `prompt.rs`：内置默认提示词常量（ADR-137 附录全文）与 `assemble_system(input: &JudgeInput) -> String`——固定段 + 候选名单 + 群补充说明，顺序固定。候选名单由系统注入；`group_notes` 超过 2000 字符时在写入侧已被拒，本模块只断言不再增长。
  - `build_request(model: &str, input: &JudgeInput) -> serde_json::Value`（chat/completions 体，system 指令 + 单条 user 消息）。
  - `parse_verdict(body: &Value, candidates: &[RouteCandidate]) -> Verdict`，`Verdict::Target { agent_instance_id, why }` / `Verdict::None { why, rejected: Option<String> }`；`Err(VerdictError::{NoContent, NotJson, ShapeMismatch})`。
  - **白名单是结构性的**：返回的 id 不在 `candidates` 里就降为 `None { rejected: Some(id) }`，绝不"纠正"到相近 id；`rejected` 只进审计，不进卡片。
- **测试边界**（全在模块内，`mockito` 不出现）
  - prompt 快照：默认（无补充说明）/ 带补充说明 / 候选 2 个与 10 个；固定段文本与 ADR 附录逐字一致。
  - builder：稳定快照；窗口为空 / 单候选 / 多条；超长 body 与 blurb 已被上游截断。
  - verdict：合法 / 非法 JSON / 缺字段 / `target=null` / `target` 不在候选 / `why` 超长截断 / 多出未知键被忽略。
  - 不变量断言：模块内不得出现 `reqwest`、`tokio`、`crate::startup`（编译期约束 + 一个 grep 型测试）。
- **回滚方式**：新增死代码（无调用者），直接 revert 该提交。

## 2. M2 — 判定上下文（候选名单 + 有界窗口）

- **改动文件**：`core/acowork-gateway/src/middleware/domain/group_route/context.rs`；把 `apply_page_budget` 从 `adapter/http/intent/chat.rs:94` 下移到 `core/acowork-gateway/src/middleware/common/chat_page.rs`（同一改动内完成，单测随迁，adapter 改为 `use`）。
- **契约**
  - `assemble(state, session: &SessionInfo, human_id) -> Result<Option<RouteContext>, ContextError>`。
  - 候选 = `participants` 中 `is_agent()` 为真（typed agent，`chat_client.rs:52`）**且已安装**（`resolve_installed_key` 成功）**且持有 `IntentReceive` 权限**（与 `chat.rs:678-690` 投递时的权限视图同一规则；权限未强制时全部通过）的参与者。未安装或无权限者不进候选，并记一条 debug。
  - `group_notes` = `session.route_prompt`（非空且非空白时）。
  - 窗口 = `chat_client::read_messages(port, sid, human_id, offset=0, count=50)` + `apply_page_budget(…, 32 * 1024)` —— 上限就是 `chat.rs:66-67` 那两个数，不新增第二套；**每次判定只读一页**（ADR-096）。
  - 裁剪：每条 body ≤ 512 字符、每个 blurb ≤ 160 字符、窗口总字符 ≤ 8 KB，均由新到旧保留。
  - `< 2` 个候选 → 返回 `None`（ADR-137 D2 条件 2），调用方按归档处理。
- **测试边界**
  - 候选过滤：human 参与者 / untyped legacy 行 / 未安装 agent / 已卸载但仍是成员 / 无 `IntentReceive` 权限；`< 2` 返回 `None`。
  - 窗口：分页上限被尊重（只发一次请求）；字节预算超限丢最旧行；单条超长保留最新一条。
  - 空会话 / user 服务不在线 → `Err`，不 panic，不降级成"全候选投递"。
- **回滚方式**：死代码 revert；`apply_page_budget` 下移是纯搬移，若单独被质疑，可只 revert 搬移而保留副本（两份实现会有漂移风险，不推荐长期保留）。

## 3. M3 — 判定编排（候选链 / 限流 / 防抖 / 审计 / 后台任务）

- **改动文件**：`core/acowork-gateway/src/middleware/domain/group_route/service.rs`（模块形状对照 `middleware/domain/probe/service.rs`：快照 → 锁外做 I/O → 记结果）。
- **契约**
  - `const JUDGE_TIMEOUT: Duration = 10 s`；`const BURST_DEBOUNCE: Duration = 2 s`；`const GROUP_ROUTE_RATE_AGENT: &str = "group_route"`。
  - **防抖**：任务启动先等 `BURST_DEBOUNCE`；到点后 `assemble` 读到的窗口里，若同一作者在同一会话里有更新的人类行，本任务返回 `Skipped(Burst)`，不发调用。
  - 候选 provider 来源 = `provider_list.default_fallback_models`（`resource_cache.rs:57`）→ 过滤协议不是 OpenAI 兼容方言的行 → 逐条尝试，第一条成功即止；每条前 `limiter.try_acquire_for(provider_id, GROUP_ROUTE_RATE_AGENT)`（同 `probe/service.rs:133`）。
  - **锁纪律**：provider 行 + vault key + 回退链在一次读锁内快照，随后释放（同 `probe/service.rs:6-9`）；网络 I/O 与解析全程无锁。
  - 令牌桶：每会话 6 次/分钟 + 每会话 1 个在途；超限直接返回 `Skipped`（不排队）。
  - 审计：`tracing::info!(target: "group_route_audit", provider, model, prompt_tokens, completion_tokens, latency_ms, verdict, whitelist_hit, rejected, custom_prompt)`（同 `runner.rs:603-618`）；**不写任何用量表**（ADR-137 D9）。
  - 失败与 `None` 一律不产生卡片、不改任何行（ADR-137 D10）。
- **测试边界**
  - fake provider（`mockito`，同 `probe/runner.rs` 单测做法）：200 正常 / 429 / 401 / 超时 / 非 JSON。
  - 回退链：首个候选被限流或协议跳过时取下一个；全部失败时不发第二次请求。
  - 防抖：2 秒内同一作者连发两行，旧行任务不调用；单独一行正常调用。
  - 令牌桶：第 7 次/分钟被 skip；同会话 2 个在途被 skip。
  - 审计字段齐备（用 tracing 捕获层断言字段名与值）。
- **回滚方式**：死代码 revert。

## 4. M4 — 群设置：开关与提示词（取代默认接收方）

- **改动文件**
  - `core/acowork-user/src/chat_sessions.rs`：`ChatSession` 新增 `auto_route: bool`（`serde(default)`）与 `route_prompt: Option<String>`；新增 `set_route_options`，与 `set_default_responder`（:1592）同一道 owner-or-admin 门（`can_govern_group`），群 kind 限定；写入时校验 `route_prompt` ≤ 2000 字符。`default_responder` 的写入口移除，字段保留只读。
  - `core/acowork-user/src/http/chat_sessions_api.rs`：新增 `GET/PUT /api/chat-sessions/{id}/route`，取代 `/responder`（:1040-1085）。`GET` 对任意参与者开放，返回 `{ auto_route, route_prompt, default_prompt, editable }`；`default_prompt` 即内置默认提示词全文，供面板展示与"恢复默认"。`PUT` 为 `{ auto_route, route_prompt }`。
- **契约**
  - **兼容**：有效开关 = `auto_route || default_responder.is_some()`（读侧计算，字段不改）。旧群有默认接收方 → 视为打开；下一次 `PUT /route` 清空 `default_responder`。
  - `Gateway` 侧 `SessionInfo`（`chat_client.rs:143`）新增 `auto_route`、`route_prompt`，并新增 `auto_route_enabled()` 表达有效开关。
  - `remove_participant` / `sync_group` 里清空 `default_responder` 的逻辑（:2998-3004、:3245-3247）保留，字段仍有读者。
- **测试边界**
  - 写入门：非参与者 404、非 owner-or-admin 403、非群 kind 拒绝、超长提示词 400。
  - 兼容：`default_responder` 有值 + `auto_route=false` → 有效开关为真；`PUT` 后 `default_responder` 被清空。
  - 旧行（无新字段）反序列化为关。
- **回滚方式**：字段留在 `session.json` 里无害；前端撤回后行为取决于 M6 是否接线，未接线即无任何效果。

## 5. M5 — 卡片：词表、写入入口、作答、收口与读模型

- **改动文件**
  - `core/acowork-core/src/intent.rs`：`THREADED_NOTICES` 加 `"route_suggestion"` 与 `"route_suggestion_closed"`；`CARD_NOTICES` 只加 `"route_suggestion"`（:319-330）。
  - `core/acowork-user/src/chat_sessions.rs`（写入入口）：
    - 放行 `from == "system"`，**仅当** `kind == system_notice` 且 `notice_type` ∈ {`route_suggestion`, `route_suggestion_closed`}；其余行的成员校验（:1057-1061）不变。`route_suggestion_closed` 的 `from` 是点"不用"的人，本来就是参与者。
    - 卡型必须带 `meta.options` 与 `meta.allow_new_task`（:984-996）：路由卡写 `allow_new_task = Some(false)`。
  - `core/acowork-user/src/chat_card.rs`：`answer()` 增加路由卡分支——地址来自 `meta.options[0].agent_instance_id`；校验目标仍是本会话的 live agent 参与者、`ts + 900 > now`（TTL 在服务端拒绝，错误码 `expired`）。`CardAnswer` 新增 `target_agent_id`（寻址卡填 `from`，路由卡填选项）。
  - 新增 `dismiss(data_dir, session_id, who, card_message_id)`：只有 `meta.to` 那个人可收口（ADR-106 D10 同一规则）；追加一条 `route_suggestion_closed`，`in_reply_to` = 卡行 `message_id`；已答或已收口时幂等返回。
  - `core/acowork-user/src/chat_view.rs`：`QuestionState`（:98-127）新增 `expires_in: Option<u64>`；`answerable` 的判据加上"目标仍是可投递的参与者""未过 TTL""未被收口"。**`delivery_of` 计算人类行的 `answered` 时忽略 `route_suggestion` 行**（它不是回答）。
- **契约**
  - 卡片行（由 M6 通过 `chat_client::append_message` → `POST /internal/chat-sessions/messages` 写入）：`kind: "system_notice"`、`from: "system"`、`to: <作者 user id>`、`body: ""`、`meta = { message_id: "route:<原行 message_id>", notice_type: "route_suggestion", in_reply_to: <原人类行 message_id>, options: [{ agent_instance_id, label }], allow_new_task: false, why }`。
  - 收口行：`kind: "system_notice"`、`from: <点击者>`、`to: ""`、`meta = { message_id: <新 uuid>, notice_type: "route_suggestion_closed", in_reply_to: <卡行 message_id> }`。
  - 写入口既有约束照旧生效：坐标必须能解析（:1148-1158）。
  - 已答 / 已收口 / 失效 / 过期四种结局都导出 `answerable: false`，**不写新行、不改旧行**（"已收口"的行由人点击时写，不是读侧写）。
  - 作答端零新投递原语：仍走 `GET …/messages/{message_id}/answer` + 既有重投递（`/api/intents/mentions`，带原 `message_id`、`targets=[目标]`）。
- **测试边界**
  - `chat_card::answer`：路由卡的地址随选项；非作者拒绝（`chat_card.rs:118-120` 既有规则）；目标已离开群 → 既有语义；TTL 已过 → `expired`；已答 → `already_answered`。
  - 写入入口：`from: "system"` 的路由卡被接受；`from: "system"` 的其他 notice_type 被拒；缺 `allow_new_task` 被拒。
  - `dismiss`：作者成功；旁观者被拒；重复点击幂等；收口后读模型 `answerable=false`。
  - `chat_view`：TTL 内 `expires_in > 0`、TTL 后 `answerable=false`；**有人类行被路由卡指向时 `delivery.answered` 仍为 false**；旧行（无该字段）不受影响。
  - `intent.rs` 词表单测：`is_card_notice("route_suggestion")`、`is_threaded_notice` 两个词。
- **回滚方式**：把两个词从词表移除并加入 `RETIRED_NOTICES` → 已落盘的行成为不可渲染的历史行，不影响其他行。

## 6. M6 — 接线（唯一让特性生效的一步）

- **改动文件**
  - `core/acowork-gateway/src/service/group_route.rs`：新 trait `GroupRouteService { fn suggest(&self, req: RouteRequest) -> ... }`（与 `service/intent_delivery.rs` 同形的"trait + 装配函数"）。
  - `core/acowork-gateway/src/adapter/http/intent/chat.rs`：寻址阶梯（:519-536）——`in_reply_to` 与 `@` 都为空时，读 `session.auto_route_enabled()`：
    - 关闭 → 原样归档（:641-647）；
    - 打开且 live agent 参与者恰为 1 → `targets = [该 agent]`、`auto_routed_to = 该 agent`，走既有投递（与今天默认接收方投递同一路径）；
    - 打开且 ≥ 2 → 先 `return Ok(Json(...))`，再 `tokio::spawn` 后台判定；**请求路径上不等待任何 provider**。
  - `core/acowork-gateway/src/startup/state.rs`：装配 service。
- **契约**
  - 触发只发生在"开关打开 + 归档分支"，且必须先通过 ADR-137 D2 的四个条件（按行去重：卡行 `message_id = route:<原行 message_id>`，存储幂等保证同一人类行只有一张卡）。
  - 后台任务顺序：防抖 2 秒 → `assemble`（M2）→ `judge`（M3）→ 有目标则 `append_message`（卡行）→ 门铃（既有 `ring_participants`，由 user 服务在 append 后发出）。
  - 响应体与状态码：开关关闭与判定中都是 `routed: "archived"`；单 bot 直投与今天的默认接收方投递一致。
- **测试边界**
  - adapter 级：开关关闭 → 0 次 provider 调用、响应不变（回归测试直接复用现有归档断言）。
  - 单 bot 直投：0 次 provider 调用，`auto_routed_to` 写入，目标收到投递。
  - 开关打开 + rigged provider → 响应先回、卡随后出现在日志（用 fake user 服务断言两次调用与顺序）。
  - D2 四条件逐条：每个条件单独满足时都不应发起调用（表驱动单测）。
  - 幂等：同一人类行两次触发只产生一张卡。
- **可独立评审的边界**：这是唯一改到既有热路径的地方，diff 应小于 50 行（开关判断 + 单 bot 分支 + spawn）；判定逻辑全在 M2/M3，评审时只审"是否可能拖慢或改变现有响应"。
- **回滚方式**：关闭群开关即等同 revert 行为；如需彻底回退，删 spawn 一处即可，M1–M3 留在树里不影响任何路径。

## 7. M7 — 前端：群设置面板与卡片（Desktop + Mobile）

- **改动文件**
  - 群设置面板：`apps/acowork-desktop/src/components/chat/GroupChatPanel.tsx`、`apps/acowork-mobile/src/screens/chat/GroupChatScreen.tsx`、`apps/acowork-mobile/src/lib/types.ts`、`apps/acowork-desktop/src/stores/chatSessionStore.ts`——移除默认接收方下拉，换成开关 + 提示词输入框（`editable` 为假时只读）+ "恢复默认" + 一句隐私说明（"开启后，群里最近的消息会发送给部署配置的模型服务来判断该由哪个 bot 回复"）。
  - 卡片：`apps/acowork-desktop/src/components/chat/ChatNoticeEventRow.tsx`（新卡型分支：一句理由 + 两个按钮；`answered || !answerable` 已隐藏，沿用 :186-193）；`apps/acowork-mobile/src/components/ChatNoticeRow.tsx`、`styles/app.css`。
  - 地址形式：两处 `lib/chatCardAnswer.ts`（Desktop :74-93、:118-128）——`CARD_NOTICES` 镜像加一项；新增"直接 @ 某 bot"的地址形式（不带会话 id、不带强制新任务），`answerWithChoice` 在 `targetAgentId` 存在时返回 `{ messageId, targets: [targetAgentId] }`。
  - `lib/chatTurnInflight.ts`（两处）：人类行的 `delivery.answered` 判据不把路由卡算作回答（服务端已排除，前端只需回归测试）。
- **契约**
  - 点击"投给 X" = 调既有 `answer` 读接口 → 用返回的 `CardAnswer.target_agent_id` 走既有重投递。
  - "不用" = 调新接口 `POST /api/chat-sessions/{id}/messages/{card}/dismiss`，成功后卡片按读模型的 `answerable=false` 隐藏；刷新、换设备后仍然隐藏。
  - `expires_in` 到点自隐，不需要 re-read。
- **测试边界**
  - 面板：开关读写、提示词长度校验、非 owner-or-admin 只读、默认接收方有值的旧群显示为"开"。
  - 组件测试：新卡型渲染、两个按钮、`answerable=false` 不渲染、`expires_in=0` 不渲染、点击后走既有 answer 路径、"不用"调 dismiss（既有 `chatCardAnswer.test.ts` 同法）。
  - 镜像一致性：`CARD_NOTICES` 与 core 词表的一致性守卫（若已有则扩展，没有则补一条最简断言）。
- **回滚方式**：前端不识别该 `notice_type` 时退化为"无按钮的系统行"；`route_suggestion_closed` 在前端隐藏名单里，旧版前端会把它画成一行空系统提示，可接受。面板可回退到仅开关（不显示提示词输入框）。

---

## 8. 验收指标

| # | 指标 | 判据（可测） |
|---|---|---|
| 1 | 确定性阶梯零成本 | 有 `@`、有引用回复、或开关关闭的群消息：判定调用次数 = 0（回归测试逐条断言） |
| 2 | 单 bot 群零成本 | 开关打开 + 恰 1 个 live agent：0 次调用，消息直投，`auto_routed_to` 写入 |
| 3 | 请求路径不受影响 | `POST /api/intents/mentions` 的 p95 延迟在特性开启前后差异在噪声内；adapter diff 内无 `await` 于 provider |
| 4 | 调用量有界 | 每条人类行 ≤ 1 次调用；每群 ≤ 6 次/分钟；同一作者 2 秒内连发只判定最后一行 |
| 5 | 判定不产生投递 | 结构性断言：卡未被点之前，任何 bot 的会话都不出现该消息的作答行 |
| 6 | 用量不被污染 | 判定前后 `chat_token_usage` 与各 agent 原子计数器逐字节不变；只有一条 `group_route_audit` 日志 |
| 7 | 只读有界 | 每次判定只读 1 页群历史（≤ 50 行 / ≤ 32 KB）；ADR-096 的红线扫描无新增全量读点 |
| 8 | 呈现时延 | 从 `POST` 返回到卡行被读模型下发：p95 ≤ 5 s（含 2 秒防抖） |
| 9 | 卡片接受率 | 点击接受 / 卡出现 ≥ 50%；连续两周 < 30% → 视为"判定在瞎猜"，提示群管理员关闭开关或修改补充说明 |
| 10 | 过期未答率 | < 50%（过高说明卡来得太慢、人不在意，或默认提示词出卡太激进） |
| 11 | 失败可观测但不落盘 | 判定失败率 < 5% 且全部只出现在日志/观测面；转录里新增行 100% 是 `route_suggestion` / `route_suggestion_closed` |
| 12 | 人类行状态不被污染 | 被路由卡指向的人类行 `delivery.answered` 恒为 false（直到真的有 bot 回答） |
| 13 | 开关即回滚 | 关开关后：调用 0 次、新卡 0 张、`routed: "archived"` 与历史一致（一条回归测试覆盖） |

---

## 9. 需要你拍板的开放点

1. **旧群的默认接收方视为开关打开**（提案）。备选：升级后视为关闭——那些群会突然没人回复，不建议。
2. **接受卡才算投递**（提案）。模型与提示词都不能决定直接投递；若要"直接投递"，是设置里的独立选项，需另立决策。
3. **卡片 TTL = 15 分钟**（提案）。备选：永不过期——会把 ADR-105 D5 的"假证据"教训带回来。
4. **token 归属：v1 只记审计日志 + provider 限流标签**（提案），不接 `BudgetTracker`（今天无写入者）、不进 `chat_token_usage`（Gateway 无写权）。
5. **模型来源复用部署回退链**（提案），不新增"路由模型"设置。若你担心昂贵模型被选中，就要加一个选择项。
6. **方言范围只讲 `chat/completions`**（提案），Anthropic 原生 provider 跳过。若部署里只有 Anthropic 原生 provider，开关打开的群也永远得不到卡。
7. **防抖 2 秒、只判定连发的最后一行**（提案）。备选：逐行判定——连发时出多张卡。
8. **`/responder` 接口直接退役**（提案），不做双写期。备选：保留一个版本的只读兼容。
9. **判定失败不出卡、不上行**（提案，ADR-137 D10）。
10. **不设部署级总开关**（提案）：要不要自动路由完全由群决定，部署管理员通过 provider 列表控制这次调用能用哪些模型。

---

## 10. 不在本计划内

- `chat_history_read` 的窗口上限（不改；本计划只复用）。
- 任何 agent 的 chat agent 的 prompt、工具面、模型配置（不改）。
- "直接投递"模式（见开放点 2）。
- 判定结果的"多人协作仲裁"（一个群多个 bot 同时想接）：本设计没有这个概念——卡片只有一个目标，人不点就不投。
- ADR-105 正文的状态标注：待本 ADR 被接受后，再在其头部加取代说明。
