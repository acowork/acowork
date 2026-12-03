# ADR-126：Shell Soft-Yield 与后台 Job —— 同步 / 异步与完成通知

**状态**：已接受（2026-12-03；同日修订：主路径 = 异步 + 完成通知唤醒；Desktop Pending Jobs；ephemeral log；**移除 `shell_await` 工具**；shell-jobs 并入 `{work_dir}/logs`）
**日期**：2026-12-03
**决策者**：Nicholas

**关联**：
- [ADR-023](./ADR-023-centralized-timeout-config.md)（`tool_timeout_ms` 语义对 shell 改为 hard-kill 天花板）
- [ADR-045](./ADR-045-tool-progress-and-cancel.md)（前台 block 心跳 / 取消）
- [ADR-044](./ADR-044-cancellation-token.md)
- [ADR-043](./ADR-043-session-config-state-split.md)（`SessionState` retained 快照；本 ADR 向其增加 `background_shell_jobs`）
- [ADR-119](./ADR-119-turn-deliverables-row.md)（轮次结尾 Deliverables；Pending Jobs 挂在其上方）
- [ADR-123](./ADR-123-gateway-unified-cache-management.md)（Runtime `logs` 含 `shell-jobs/`）

> 中文文档为 source of truth，英文对照同 commit 维护。

---

## 1. 决策摘要

### 1.1 一句话

**拿 shell 结果只有两条路：同步等（`block_until_ms > 0`，toolcall 卡住），或异步（`= 0` 立刻返回）再靠完成通知唤醒。主动查询默认禁止；用户催促且仅 mid-flight 时用 `file_read(output_path)`。不提供 `shell_await`。**

### 1.2 为什么需要这条决策

旧语义把 `tool_timeout_ms`（默认 10 min）当成「堵死 toolcall 再硬杀」，长编译/打包占死 turn，模型用 `timeout|grep` 自救。Cursor 真实体验是：长任务看起来 turn 已 idle、用户可继续输入，靠**完成后唤醒**，不是 await 轮询。

### 1.3 关键决策表

| # | 决策 | 结论 |
|---|---|---|
| D1 | 同步 / 异步 | **一个参数**：`block_until_ms > 0` = 同步堵到结束或窗口到；`= 0` = 异步立刻返回 `job_id` / `output_path` / `pid` |
| D2 | 同步窗口到期 | 进程仍在跑且非启动失败 → **转异步**（soft-yield），**MUST NOT kill**。Hard-kill 只走 D3 |
| D3 | Hard-kill | 仍复用 `Timeouts.tool_timeout_ms`（默认 600_000）为 job 寿命硬顶 |
| D4 | 捕获 | 进程级 tee → runtime 管辖的 `output_path`；MUST NOT 依赖模型自己重定向 |
| D5 | PTY | 目标默认 PTY；Phase 1 可 pipe + `pty=false`，随后补 |
| D6 | 工具面 | **只改 shell 族**（`shell` / `bash` / `powershell`）。**不**注册查询/等待专用工具；**已移除 `shell_await`** |
| D7 | 结果查询 | 默认靠 **完成通知**（通知摘要 **即** 异步 tool result）。主动查条件极苛刻（例如**用户催促**、且仅 mid-flight）→ `file_read(output_path)`。完成后 MUST NOT `file_read` log。MUST NOT 引导模型周期性 sleep 查状态 |
| D8 | 完成通知（LLM） | Job 结束且尚未被消费 → 写入 session 对话（history + JSONL）。**session 忙碌**：下一 iteration 开头注入；**session idle**：注入并唤醒新 turn。两种情况都要通知，不能只在 idle 才通知。MQTT 不承担 LLM 可见性 |
| D9 | 停止 | 前台 sync toolcall 取消 → 杀该进程组（ForegroundKillGuard）。**Stop turn MUST NOT** 杀已 soft-yield 的后台 job（靠完成通知收尾）。session teardown / hard-kill → `cancel_session`。不新增 `shell_stop` |
| D10 | 命令自救 | 描述禁止为防超时包 `timeout N`、禁止仅为落盘重定向 stdout |
| D11 | Desktop UI | Runtime 经 retained `SessionState.background_shell_jobs` 推送仍在跑的 job。聊天**轮次结尾**、Deliverables **上方**显示 Pending Jobs（terminal 图标 + 数量）；其下仍为 Deliverables。不放在输入框上方（已有 todo / message queue） |
| D12 | 范围 | 仅 shell 族；MCP 等超时语义不变 |
| D13 | Log 生命周期 | Runtime `{work_dir}/logs/shell-jobs/{session}/{job}.log` **仅 mid-flight ephemeral**（并入 ADR-123 Runtime `logs` 账本）：同步完成不落盘；soft-yield/async 才创建。完成通知注入后 **MUST 删除**该 log；session cancel/teardown **MUST** `remove_dir_all(.../shell-jobs/{session}/)`。孤儿文件由 cache「Runtime logs」TTL 清扫兜底。Log MUST NOT 当作可持久化 toolresult |

### 1.4 不变量

1. Soft-yield / 异步 MUST NOT 因前台窗口到期而杀进程。
2. 异步 job MUST 有稳定 `job_id` + runtime 侧 `output_path`（仅 mid-flight 可读）。
3. 完成通知是异步结果的主路径；轮询是例外；通知摘要即结果。
4. Idle + 未消费完成事件 → MUST 能唤醒模型，MUST NOT 只能干等用户下一条消息（除非产品明确关闭自动唤醒）。
5. `SessionState.background_shell_jobs` 与真实仍在跑的 job 一致；结束即从列表移除。
6. Runtime shell-jobs log 在通知消费 / session teardown 后 MUST 不残留。

---

## 2. 被取代 / 修正

| 条款 | 处置 |
|---|---|
| 本 ADR 初版「以 `shell_await` 短切片轮询为主」 | **废止**。主路径 = 异步 + 完成通知 |
| 本 ADR 修订版「降权保留 `shell_await`」 | **废止**。工具已从注册表 / `BUILTIN_TOOLS` / 受保护名单移除 |
| 本 ADR 初版「Desktop MQTT 旁路不做」 | **修正**：UI 需要 job 列表 → 写入 retained `SessionState.background_shell_jobs`（非另开 LLM 通道） |
| ADR-045 硬超时杀进程 | Shell：窗口到期改 soft-yield；硬杀仅 D3 |

---

## 3. 否决项

| 候选 | 否决理由 |
|---|---|
| 以 await 轮询作为长任务标配 | Token 贵、与 Cursor 体验不符 |
| 单独 `shell_status` / `shell_await` / 四件套 | Schema 膨胀；查状态用 mid-flight `file_read`；结果靠完成通知 |
| 同步超时到期就 kill | 编译打包未完成会被误杀 |
| Pending Jobs 放输入框上方 | 与 todo / message queue 抢位；应挂轮次结尾 |

---

## 4. 精确语义

### 4.1 Shell

```text
block_until_ms > 0:
  堵到 exit → 正常 ToolResult
  窗口到仍 running → soft-yield（转异步），进程继续

block_until_ms = 0:
  立即 soft-yield
```

### 4.2 完成通知与唤醒

- 写入 conversation（system 行，含 `job_id` / `exit_code` / 摘要；**不**引导再读 `output_path`）。
- 注入 / 消费通知后删除对应 ephemeral log。
- 若 agent loop 仍在跑：下一 iteration 开头注入（已有）。
- 若 session 已 idle：MUST 注入并拉起新一轮（空闲唤醒），否则异步路径不成立。

### 4.3 Desktop

- `sessions/{sid}/state` 携带 `background_shell_jobs[]`。
- 前端在对应轮次结尾渲染 Pending Jobs，再渲染 Deliverables。
- job 与轮次的关联：本 turn 内 soft-yield 产生的 `job_id` ∩ 当前仍 running 列表。

---

## 5. 默认值

| 键 | 默认 | 含义 |
|---|---|---|
| `block_until_ms` | `30_000` | 同步窗口；0 = 异步 |
| `Timeouts.tool_timeout_ms` | `600_000` | hard-kill |
| 输出水位 | 64 MiB | body + 落盘截断 |

---

## 6. 实现落点

| 区域 | 方向 |
|---|---|
| `shell_jobs.rs` / `shell.rs` | tee、soft-yield、hard-kill、list running；log 在 `{work_dir}/logs/shell-jobs` |
| `SessionState` proto | `background_shell_jobs` |
| `conversation` snapshot + job 变更 refresh | UI 列表与真实进程一致 |
| `loop_.rs` | 完成注入 + **idle 唤醒** |
| Desktop `VirtualMessageList` | Pending Jobs 行在 Deliverables 上方 |
| 工具面 | **无** `shell_await` |

---

## 7. 可证伪判据

1. `block_until_ms=1000` + `sleep 5` → yield，进程仍在；`background_shell_jobs` 含该 job。
2. job 结束后列表移除；idle 时模型被唤醒且看见完成行。
3. 轮次结尾先 Pending Jobs、后 Deliverables；无后台 job 时不显示 Pending 条。
4. 同步短命令一次返回，不进 background 列表。
5. 水位：文件与内存均不超过 64 MiB body。
6. 完成通知 `take_completions` 后对应 `.log` 不存在；`cancel_session` 后 `{work_dir}/logs/shell-jobs/{session}/` 目录不存在；Settings「Runtime logs」含该目录体积。
7. LLM 工具列表 / `BUILTIN_TOOLS` / 受保护名单均不含 `shell_await`。

---

## 8. 开放问题（已拍板）

1. 同步到期 → 转异步，不 kill。
2. 查询：完成通知为主；催促才 mid-flight `file_read`；无 await 工具。
3. UI：轮次结尾 Pending Jobs → Deliverables。
4. Hard-kill 仍 10 min（可另开 ADR 再调）。
5. PTY 分步：先 pipe，再 PTY。
6. Log 用途：ephemeral mid-flight only；通知即结果；session 关闭清理；并入 Runtime logs cache。
7. `shell_await`：移除（sleep 用短 shell；状态靠通知 / `file_read`）。
