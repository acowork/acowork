# feat/sub-agent 未提交代码审查（只读评审，未编译）

范围：`git status` 中的 14 个修改文件 + 3 个新增（`agent/subagent_host.rs`、`security/tool_approval.rs`、`tools/subagent/`）。

## 发现（high → low）

1. **[high]** `core/acowork-runtime/src/tools/subagent/runner.rs:279` — 等待人工审批的 `host.approval.check_call(...).await` 没有任何超时，只受作业自己的 `cancel_rx` 约束（Stop / 会话拆除触发），与 `wall_clock_ms` 无关。进入审批的作业会无限越过预算和硬墙钟，长期占用 10 个并发名额且无法被回收。修法：把 `check_call` 放进 `tokio::select!`，与剩余 `hard_deadline`、`cancel_rx` 竞速，超时返回 `cancelled_outcome(&st, "approval timed out")`。

2. **[high]** `core/acowork-runtime/src/tools/subagent/jobs.rs:456-505`（`spawn`）— 并发上限"先计数后插入"，`running_count()` 与 `jobs.insert()` 分两次取锁。`execute_tools_parallel` 并发 spawn 同一轮的工具调用，模型一次发 3 个 `subagent_spawn` 就能同时读到 "9 running" 全部通过，`MAX_CONCURRENT_JOBS` 形同虚设（成本放大 2M token × N）。修法：一次 `jobs.lock()` 内完成 count + 判断 + insert，或用 `AtomicUsize` 预留位。

3. **[high]** `core/acowork-runtime/src/tools/subagent/jobs.rs:578-597`（`forget_session`）+ `:600-635`（`complete`）— 作业记录永不回收：`forget_session` 只 cancel + 清 `wake/hosts/pending`，`jobs` / `by_session` 中的条目（含 prompt 与最多 32 KB result）进程内持续累积。且在会话拆除后才完成的作业仍走 `complete()`，把 notice 重新 push 进 `pending`，而消费方已不存在 → notice 永久泄漏。修法：`forget_session` 同时从 `jobs`/`by_session` 移除该 session 条目；`complete()` 先检查 session 是否仍注册，否则只写 outcome 不入队；再补每 session 保留最近 N 条（如 20）的裁剪。

4. **[medium-high]** `core/acowork-runtime/src/tools/subagent/tools.rs:187-190` → `jobs.rs:469-473` — `model` 来自 LLM 参数，只做 `trim().is_empty()` 过滤后原样进 `ChatRequest.model`：无白名单、无 `model_caps` 校验、无 provider 可用性判断。模型可指定任意（最贵/不存在/不匹配）模型名，绕过"预算不可被模型放大"的设计意图。修法：`spawn` 里对 `req.model` 与配置模型列表 / `core.model_caps` 校验，不匹配显式拒绝。

5. **[medium]** `core/acowork-runtime/src/tools/subagent/jobs.rs:494-499` — runner 的 `JoinHandle` 被丢弃，无监督、无 `catch_unwind`。工具 panic 会让 `manager.complete` 永不执行，条目永久停在 `Running` 并计入 `running_count()` → 10 次 panic 后 `subagent_spawn` 永久被拒，且无 reaper。修法：`AssertUnwindSafe(...).catch_unwind()` 兜底成 `Failed` 后照样 `complete`，或让 `running_count` 把超过 `wall_clock_ms + grace` 的作业视为丢失。

6. **[medium]** `core/acowork-runtime/src/agent/loop_.rs:1271-1276` — 子代理消耗只在 notice 注入时记账（`budget_guard.update_usage(notice.spent_tokens, 0.0)`）：会话在作业完成前结束或 notice 泄漏则该笔 token 永不进预算；第二参数恒为 `0.0`，金额维度恒零。`spawn` 阶段也不看宿主剩余预算。修法：把宿主剩余 token/金额放进 `SubagentHost` 快照，`spawn` 时 clamp `limits.max_tokens`；`update_usage` 传真实 cost 或注释说明下游只认 token。

7. **[medium]** `core/acowork-runtime/src/tools/subagent/jobs.rs:530-550`（`jobs_of`）— 持全局 `jobs` 互斥锁期间逐个 `view()`，`view()` 内再锁 `outcome`/`state` 并克隆最多 32 KB result。`subagent_status` 一次调用就在全局锁内做 N 次大字符串拷贝，阻塞同 agent 的全部 `subagent_*` 调用与 `complete()` 入队。修法：短锁取出 `Vec<Arc<JobEntry>>`，释放后再逐个 `view()`。

8. **[medium]** `core/acowork-runtime/src/tools/subagent/runner.rs:289` — 分层逆向依赖：`tools` 层向上引用 `agent` 层的 `loop_tools::execute_single_tool_output`，后台执行器无法脱离 agent loop 构造（测试因此用桩绕）。修法：下沉到 `tools::`（或与 `security::tool_approval` 同级 middleware），`loop_tools` 改 re-export。

9. **[medium]** `core/acowork-runtime/src/agent/subagent_host.rs:113-119` — `use_gateway = handle.is_some()`；既无 Gateway handle 又无 CLI `ApprovalGate` 时，`request_call_approval` 在双空下被调用，`RefuseGated`（"无通道即拒绝"）运行期不可达，只在单测里活着。修法：`register_subagent_host` 在 `handle.is_none() && gate.is_none()` 时用 `RefuseGated`。

10. **[medium]** `core/acowork-runtime/src/agent/loop_session.rs:390` — 设计 §8 要求"Stop 必须停掉子代理"，但本 diff 里只有会话拆除路径调用 `forget_session` / `cancel_session`；shell jobs 有 Stop 分支，子代理没有。修法：Stop 分支与 `shell_jobs.cancel_session` 并列加 `self.core.subagent_jobs.cancel_session(&session_id)`（若已存在于未读代码则忽略）。

11. **[low]** `core/acowork-runtime/src/tools/subagent/tools.rs:160-166` — `params.get("tools").is_none()` 挡不住显式 `"tools": null` / `"tools": "file_read"`：前者 `as_array()` 为 `None` 得到空工具集，正是注释里说"不能静默"的情形。修法：`match` 三态（Array / 其它类型报错 / 缺失报错）。

12. **[low]** `core/acowork-runtime/src/tools/subagent/tools.rs:311-320` — 已完成作业的 `elapsed` 仍按 `now - started_at` 增长，与 `subagent_result` 的 `view.elapsed_ms` 口径不一致，模型会误以为还要等。修法：终态用 outcome 记录的耗时。

13. **[low]** `core/acowork-runtime/src/tools/subagent/jobs.rs:502-504` 与 `agent/subagent_host.rs:129-135` — 两处 `if let Ok(..)` 吞错：`jobs.insert` 失败则作业已 spawn 但永不注册（结果无处投递、无从 cancel）；`current_work_dir.read()` 中毒降级为 `None`，相对路径解析跑到别处。修法：前者返回 `SpawnError::NoHost`，后者用 `unwrap_or_else(|e| e.into_inner())`（与 `state`/`outcome` 既有写法一致）。

14. **[low]** `core/acowork-runtime/src/tools/subagent/runner.rs:311-318` — 无 usage 时按 messages 字符数 / 4 估算，不含 system prompt、tools schema 与工具结果 envelope，对"工具多、输出短"的作业明显低估 → `work_tokens()` 迟迟不触发，`max_tokens` 天花板被穿透。修法：兜底计入 `specs` 序列化长度与 `tool_call_id/name`，或调 `provider.chat_token_count()`。

## 做得好

`SubagentLimits` 的钳制与 soft-landing 预留（`work_turns/work_tokens`）、`hard_kill` 保留残骸并用 `head_tail` 而非无脑截头、`bound_result` 按字节且 `char_boundary` 安全、`resolve_tool_subset` 失败即列出可用工具而非静默丢弃、`session_id` 强制作为子代理工具的 `ToolContext` 以支持 Stop 级联、`approval_policy` 下沉到 `security::tool_approval` 让两个执行器共用同一风险判定。

## 缺什么

- 测试：并发上限 TOCTOU、`forget_session` 后迟到完成、审批超时、`"tools": null` 均无覆盖；`RefuseGated` 只有单测，无双空 `handle/gate` 集成路径。
- 清理：作业记录 / notice 无 reaper、无每 session 上限、无 JoinHandle 监督 —— 泄漏是结构性的。
- 配额：上限是软上限（计数非原子），预算只事后记账，`model` 参数无成本闸门，宿主剩余预算不参与 spawn 决策。

## 结论

预算/裁剪/聚合这些"作业内部"的工程质量不错；但"作业外部"三件事——并发上限原子性、作业与 notice 生命周期回收、审批与预算的强制约束——目前靠"不会发生"的假设成立，属合并前必须补的中等偏高问题（#1 #2 #3 #4 #5）。

本轮未读 `tools/subagent/prompt.rs` 与 `runner.rs` / `tools.rs` 的测试段（预算耗尽），也未做编译验证。
