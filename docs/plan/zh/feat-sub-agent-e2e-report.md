# sub-agent 端到端测试报告（feat/sub-agent，未提交）

测试文件：`core/acowork-runtime/tests/subagent_e2e.rs`（14 个用例，assert 风格，零新依赖）
运行命令：`cd E:/projects/tranxon/ACoworkDev/core && CARGO_TARGET_DIR=target-e2e cargo test -p acowork-runtime --test subagent_e2e -- --test-threads=1`
结果：**12 通过 / 3 失败**（3 个失败是 4 条真实缺陷，见下）。全程离线：provider 为脚本化桩，无网络、无 API key、无 mock HTTP；无临时目录/生产数据写入。

## 用例结果

| # | 结果 | 覆盖的行为 | 证据 |
|---|---|---|---|
| 1 | 通过 | `subagent_spawn` 立即返回 `job_id=sa-1 state=running` + guards；运行中 `subagent_status` 可见（含 task 标签）；终态 `Completed`、outcome 文本/turns=2/tokens=120；工具真实执行并回灌 provider；`subagent_result` 按 id 读到正文；notice 恰好一次、`[subagent finished]` 头 | `requests[1].messages` 含 `<probe ran>` 与 `You are a subagent`；`take_notices` 第二次为空 |
| 2 | 通过 | 串行 spawn 下并发上限 10 生效；第 11 次拒绝且**不排队、不占 id**（下一个是 `sa-11`）；拒绝文案含 `None were queued` | `running_count()==10`；`after.job_id=="sa-11"` |
| 3 | 通过 | `cancel_job` 打断 provider 等待 → `Cancelled`，salvage 含 `[cancelled] cancelled while waiting for the model`，turns=0 未计费；记录取消后仍可读；notice 标 `[subagent stopped early]` | `done.state==Cancelled`，`done.turns==0` |
| 4a | **失败** | `forget_session` 后迟到完成的 notice 泄漏 | 见缺陷 2 |
| 4b | **失败** | `forget_session` 后作业记录回收 | 见缺陷 2 |
| 5 | 通过 | 轮次预算耗尽 → `HardKilled`；结果以 `[incomplete] max_turns=1 exhausted` 开头，保留 `- probe: <probe ran>` 与 `guards: max_turns=1`；notice 标 stopped early | `done.state==HardKilled`，`spent_tokens==20` |
| 6 | 通过 | 软着陆：work 预算用尽时**收回工具**（`tools=None`）而非放大预算，作业仍 `Completed` 并带 `budget notice` 指令 | `requests[2].tools.is_none()`，turns=3 |
| 7 | 通过 | 墙钟 + grace 中止永不返回的 provider → `HardKilled`，理由 `hard wall clock`，空结果显式声明 | `start_paused` 快进，0.56s 内完成 |
| 8 | 通过 | 作业内的 gated 工具调用被 `RefuseGated` 显式拒绝（`needs human approval`），**未执行** | messages 含拒绝文案且无 `<shell ran>` |
| 9 | 通过 | 工具 schema 解析边界：schema 必需 `prompt`+`tools`、无 `limits` 参数、序列化为 `parameters`；缺 `tools`/禁用工具/未知工具（列可用项）/超 2000 字符/空 prompt/无 session 全部拒绝且**不占 id** | `running_count()==0` |
| 9b | **失败（竞态）** | 并发 spawn 不超上限 | 见缺陷 1；并行跑时偶发通过 → 正是竞态本质 |
| 10 | 通过 | 会话隔离：跨会话不可读；`status` 只列本会话；`list_running_proto` 投影（task/prompt/model/started_at_ms）；`cancel_session` 只级联本会话，终态后离开 Pending strip | `still_b.state==Running` |
| 11 | 通过 | 32 KB 结果上限按字节裁剪，保头保尾 + `bytes omitted`，切口落在 UTF-8 字符边界 | 60 KB 正文 → <33 KB 且 `ends_with(" TAIL-MARKER")` |
| 12 | 通过 | provider 错误 → `HardKilled`、错误原文进结果、notice 一次、不占并发槽 | `provider error:` + `503` |
| 13 | **失败** | 无人工答复的审批等待必须受墙钟约束 | 见缺陷 3 |

## 测试暴露的真实缺陷

1. **`core/acowork-runtime/src/tools/subagent/jobs.rs:497` 与 `:541` — 并发上限是 TOCTOU 竞态**
   `let running = self.running_count();`（取锁、释放）与随后 `jobs.insert(...)`（再次取锁）之间没有互斥。`execute_tools_parallel` 把同轮工具调用并行化，模型一次发 N 个 `subagent_spawn` 就能全部通过。实测 **32 个并发 spawn 中 11–18 个被接受**（上限 10），超出部分各自计费且无法用 `subagent_status` 之外的机制回收。修法：一次 `jobs.lock()` 内完成 count+判断+insert，或用 `AtomicUsize` 预留名额。

2. **`core/acowork-runtime/src/tools/subagent/jobs.rs:653`（`forget_session`）与 `:676-706`（`complete`）— 生命周期不回收、notice 泄漏**
   `forget_session` 只 `cancel_session` + 清 `wake/ui_refresh/hosts/pending`，**从不删 `Inner::jobs` / `Inner::by_session`**：实测会话遗忘后 `status()` 仍返回 1 条 `("sa-1","cancelled")`，即每个已结束会话永久保留其 prompt 与最多 32 KB result，直至进程退出；会话 id 复用时还会看到死作业。同时 `complete()` 无条件 `pending.entry(...).push(notice)`：作业在 `forget_session` 之后才终止（runner 是独立 tokio 任务，持有自己的 host 快照），会把刚被清空的 pending 队列重新建起来 → 实测泄漏 1 条 notice，无人消费；一旦会话 id 复用就会被注入另一会话的结果。修法：`forget_session` 同时移除该 session 的 `jobs`/`by_session` 条目；`complete()` 先判断 session 是否仍注册（或 pending 是否已被遗忘），否则只写 outcome 不入队。

3. **`core/acowork-runtime/src/tools/subagent/runner.rs:229-239`（`dispatch`）— 审批等待不受墙钟/预算约束**
   `host.approval.check_call(...).await` 没有任何超时，`tokio::select!` 只与作业自己的 `cancel_rx` 竞速，与 `hard_deadline` 无关。实测 `wall_clock_ms=1000` + 30s grace 过去后作业仍停在 `Running`（`left: Running, right: HardKilled`），一直占用 10 个并发名额中的一个，直到用户按下 Stop。修法：把 `check_call` 放进与剩余 `hard_deadline`、`cancel_rx` 同时竞速的 `select!`，超时返回 `cancelled_outcome(&st, "approval timed out")`。

（次要、非缺陷但需知晓：`runner.rs:307` `token_delta` 优先采信 provider 的 `total_tokens`，是**每轮**用量而非累计——用例 1 中两轮共 120 而非 100+100=200，符合实现意图。）

## 未覆盖 / 无法覆盖

- **Agent 循环接线**：`AgentLoop::register_subagent_host`（`agent/subagent_host.rs:99`）、`inject_subagent_completions`（`loop_.rs:1267`，含 `budget_guard.update_usage` 记账与 conversation 追加 + `metadata.type=subagent_completed`）、`execute_tools_parallel` 的注册时序 —— 需要构造完整 `AgentLoop`/provider/会话，属另一个量级的夹具，本轮未做。本轮只验证了其依赖的 `SubagentJobManager` 全部契约。
- **`LoopToolApproval`**（真实 Gateway/CLI 审批通道）未测；本轮用 `RefuseGated`（无通道）路径，即作业侧最坏情况。
- **MQTT/SessionState 推送**（`conversation.rs:1957` `list_running_proto` 的落点）与 **Desktop 前端**（`subagentJobFacts.ts`、`ChatPendingSubagentRow.tsx`、`SubagentCompletedCard.tsx`）完全未跑；这些是 TS/React，需 `vitest`，不属本文件范围。
- **真实 LLM provider**（含 `assets/offline_providers.json` 路径）未验证：脚本化 provider 只覆盖 runner 契约，不覆盖具体协议序列化。
- **软着陆 / 墙钟的 provider 侧超时交互**、`tool_timeout_ms` 与 `execute_single_tool_output` 的真实超时行为未单独测量。
- 用例 9b 本质是竞态采样：**通过不代表漏洞已修复**，仅代表本次没命中窗口；修复后应以「每次运行、任何线程数下恒 ≤10」为准则。
## 修复记录（同轮）

三个缺陷均已修，并顺手合并了工具面：

1. **并发上限 TOCTOU** — `jobs.rs spawn()`：上限检查、id 分配、`jobs.insert()` 现在在同一次 `jobs` 锁内完成；拒绝的 spawn 不再消耗 id。用例 9b 由红转绿（多次运行均恰 10 个被接受）。
2. **`forget_session` 不回收 + 迟到 notice 泄漏** — `forget_session()` 现在从 `by_session`/`jobs` 删除该会话的条目；`complete()` 只在宿主快照仍存在（`hosts` 含该 session）时才入队 notice 并唤醒，会话已拆除则只写终态记录。用例 4a/4b 转绿。
   - 用例 4a/4b 的观察点随之改写：记录被回收后，`wait_terminal` 不再能读到孤儿作业的状态，改为「给 runner 时间结束 + 断言无 notice 泄漏」。
3. **审批等待无界** — `runner.rs dispatch()` 的 `check_call` 与 `cancel_rx`、**剩余墙钟**（不含 30s grace，因为等待不产出可保留的工作）三路竞速；超时以 `hard_killed` 收尾而不是 `cancelled`（没人请求停止，是时间用完）。用例 13 转绿。

工具面（`subagent_status` + `subagent_result` → `subagent_control{action}`，新增 `cancel`）与 usage/快照字段见 `core/acowork-runtime/src/tools/subagent/`。

验证：`cargo test -p acowork-runtime --lib` 2378 通过；`--test subagent_e2e` 15 通过（含原 4 条红）；`cargo test -p acowork-core --lib tools::` 14 通过；`cargo clippy -p acowork-runtime --tests` 无告警。
