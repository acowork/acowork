# Runtime domain 目录整理 — 遗留问题备忘

**日期**：2026-12-15　**作者**：Architect　**状态**：进行中（M-2 / M-3 / M-4 命名约定已落地，其余仍开放）

本备忘只记录**本次目录整理中刻意不处理**的问题。本次改动仅移动文件与改写模块路径，未改任何业务逻辑。

## 0. 本次改动范围（事实）

- `core/acowork-runtime/src/middleware/domain/` 根目录 44 个 `.rs` → 仅剩 `mod.rs`。
- 新建：`chat/`、`conversation/`、`dispatch/`、`memory/`、`prompt/`、`session/`、`tools/mcp/`。
- 归入已有目录：`debug/`、`security/`、`skills/`、`search/`、`token/`、`workspace/`、`agent/`。
- 路径保持不变：`domain::conversation`、`domain::prompt`（原根文件转为同目录 `mod.rs`）。
- 未留过渡 `pub use` shim（对齐 `docs/plan/zh/runtime-layering-debt.md` D-017 的先例），调用点同批改完。

## M-1 大文件未拆分（建议最高优先）

| 文件（整理后路径） | 大小 |
|---|---|
| `conversation/mod.rs`（原 `conversation.rs`） | ~~519 KB~~ → **拆分已启动并完成主切分**（见下） |
| `agent/config/`（原 `config.rs` / `agent_config.rs`） | ~~163 KB~~ → **已拆**（见下） |
| `workspace/git_query_impl.rs` | 87 KB |
| `conversation/rounds.rs` | 72 KB |
| `workspace/workspace_query_impl.rs` | 71 KB |
| `dispatch/inbound_dispatch.rs` | 67 KB |
| `memory/episode_distill.rs` | 66 KB |
| `workspace/workspace_mutation_impl.rs` | 65 KB |
| `session/session_metadata_impl.rs` | 46 KB |
| `tools/mcp/mcp_ensure.rs` | 41 KB |
| `chat/attachment_impl.rs` | 38 KB |

方向：`conversation` 优先（JSONL 读写 / session meta / entry 模型 / 投影四类职责混在一个文件）。

### M-1 / conversation 拆分进度（2026-12-17）

已将原单体 `conversation/mod.rs`（~12015 行 / ~532 KB）按职责切到同目录 sibling modules，**行为不变**；`mod.rs` 只保留模块文档、`pub mod`、对外 `pub use` 重导出，以及本 PR 暂留的 `#[cfg(test)]`：

| 新文件 | 约行数 | 职责 |
|---|---|---|
| `entry.rs` | ~641 | ConversationEntry / TranscriptRow / RecordTracker / Compaction* / Attachment* / MessagePart* |
| `log_index.rs` | ~392 | LogIndex、reconcile / calibrate / physical_line_count，以及 index 扫描用的 byte-row helpers |
| `writer.rs` | ~571 | WriterCommand + ConversationWriter |
| `session.rs` | ~2588 | SessionConfig + ConversationSession + Config/StateChange + usage |
| `meta.rs` | ~385 | generate_session_id / SessionInfo / session-meta·sqlite 注册与 CRUD/prune |
| `read.rs` | ~1412 | 分页与流式投影（PaginatedMessages … turn_spans / collapse_explore_runs） |
| `mod.rs` | ~5.7k 行 / ~263 KB | 重导出 + **测试仍在此文件**（后续可再迁出） |

既有 sibling 保留：`conversation_index`、`conversation_index_impl`、`message_view`、`round_read_impl`、`rounds`。
对外路径 `crate::middleware::domain::conversation::Foo` 保持可用。

验收：`CARGO_TARGET_DIR=target-e2e cargo check -p acowork-runtime --lib` 通过；`cargo test -p acowork-runtime --lib -- conversation::` → **182 passed / 0 failed**。跨模块后测试侧补了 imports，并将 `build_meta` / `write_meta` 提为 `pub(crate)`、字段访问改走既有 getter。

### M-1 / agent/config 拆分进度（2026-12-17）

已将 `agent/config.rs`（~4180 行 / ~170 KB）按**持久化文件边界**切到 `agent/config/` sibling modules，行为不变；`mod.rs` 只保留模块文档、`pub mod`、对外 `pub use`，以及原文件末尾的 `#[cfg(test)] mod tests`：

| 新文件 | 约行数 | 职责 / 落盘文件 |
|---|---|---|
| `runtime.rs` | ~678 | `agent_config.json` — AgentConfig / ChatRouter / SessionDefaults / seed |
| `mcp.rs` | ~689 | `agent_mcp.json` — AgentMcpConfig / find / catalog·active I/O / recommended |
| `tools.rs` | ~418 | `agent_tools.json` — builtin tools enable 列表 |
| `mcp_tools.rs` | ~247 | `agent_mcp_tools.json` — 每 server 工具 allowlist |
| `provider.rs` | ~107 | `agent_provider.json` |
| `mod.rs` | ~2.1k | 重导出 + 既有集成测试 |

对外路径 `crate::middleware::domain::agent::config::Foo` 保持可用。

验收：`cargo test -p acowork-runtime --lib config::` → **98 passed / 0 failed**。

## M-2 域内依赖方向没有红线 — **已落地（部分）**

`run_runtime_layer_redline`（`dev/ci.sh`）现额外冻结目录整理刻意切开的边：

- `domain::conversation` ✗→ `domain::dispatch`
- `domain::dispatch` ✗→ `domain::conversation`

全量域内 DAG（`agent` 与几乎所有 cap 互引）仍未建模——那是更大的拆环工作，不在本红线范围。后续若再切开其它边，按同模式追加。

## M-3 文档声称的红线并未落地 — **已落地**

`run_runtime_layer_redline` 现强制 design 28 §5.3：

- `domain::search` ✗→ `acowork_memory`（Rust 路径，underscore）
- `acowork-memory` ✗→ `acowork_runtime`

与 `search/mod.rs` 模块文档一致。

## M-4 命名失序 — **约定已落地；混淆对已改名**

**约定**（对齐 ADR-133 / node）：

| 位置 | 命名 | 含义 |
|---|---|---|
| `service/<stem>.rs` | 无 `_impl` | trait + DTO（契约） |
| `middleware/domain/<cap>/<stem>_impl.rs` | 必带 `_impl` | 该 trait 的具体实现 |
| `middleware/domain/<cap>/<other>.rs` | **不得**与同 stem 的 service trait 撞名 | 非 impl 的 helper / 模型 / 持久化 |

因此：同 cap 下允许 `shell_risk` + `shell_risk_impl` 并存（helper vs impl）；**禁止**再出现 `agent_config.rs`（helper）与 `service/agent_config.rs`（trait）同名并存。

**已改**（2026-12-17）：

- `agent/agent_config.rs` → `agent/config.rs`（helper / JSON 持久化）
- `agent/agent_config_impl.rs` → `agent/config_impl.rs`（`RuntimeAgentConfigService`）
- 调用点批量改路径；少数文件用 `use …::config as agent_config` 保留本地别名，避免大面积改调用语法。
- `service/agent_config.rs` **未改名**（trait 契约 stem 保持稳定）。

其余 `*_impl` 后缀按约定保留，不再视为「冗余待删」。

验收：`CARGO_TARGET_DIR=target-e2e cargo check -p acowork-runtime` 通过；`cargo test -p acowork-runtime --lib` → **2335 passed / 0 failed / 3 ignored**。

## M-5 大量 impl 无测试保护

整理前统计：44 个根目录文件中 **19 个没有任何 `#[cfg(test)]`**，包括 `session_control_impl`、`workspace_watch_impl`、`inbound_dispatch`、`prompt_ops_impl`、`global_search_impl`、`shell_risk_impl`、`search_summary_impl`、`round_read_impl` 等。后续任何行为变更缺回归网。

## M-6 既有坏味道仍未消化

`docs/plan/zh/runtime-layering-debt.md` 仍开放：D-008（Avatar PUT 两条写路径）、D-009（MCP PUT 成功后 clear 早于 persist，失败不回滚）。本次未触碰。

## M-7 流程偏离（仅记录）

本次按用户决定**未建 PM 任务卡**，直接在会话内执行；改动尚未提交，当前分支 `release-0.1.4`，git 已将全部移动识别为 rename（无内容丢失风险）。

## 建议的下一步顺序

1. ~~M-2 / M-3：红线补齐~~（2026-12-17 已落地，见上）。
2. ~~M-1：`conversation` 主切分~~（2026-12-17 已落地，见上；后续可选：把 `mod.rs` 里的 `#[cfg(test)]` 迁出）。
3. ~~M-4：命名约定 + `agent_config` → `config` / `config_impl`~~（2026-12-17 已落地，见上）。
4. M-5 / M-6：随业务改动逐步补测试与消化坏味道。
5. M-1 其余大文件（`rounds` / workspace impls / `inbound_dispatch` 等）按同样「sibling + 重导出」模式推进；`agent/config` 已拆完。

## 验收结果（2026-12-15，本次改动）

| 检查 | 结果 |
|---|---|
| `cargo check -p acowork-runtime --all-targets` | 通过（0 error / 0 warning） |
| `cargo clippy -p acowork-runtime --all-targets -- -D warnings` | 通过 |
| `cargo test -p acowork-runtime --lib` | 2332 passed / 0 failed / 3 ignored |
| `CARGO_TARGET_DIR=target-e2e cargo test -p acowork-runtime`（含 `tests/` 集成 + doctest） | 全部通过 |
| `dev/ci.sh redlines` | 仅 craft-bridge 漂移检查失败（比对本机外部 `wordcraft-app` 仓库的 adapter，与本次改动无关；其余红线含 ADR-132 分层红线全绿，脚本零改动） |
| 根目录 `.rs` 数量 | 44 → 1（仅 `mod.rs`） |
| 旧根模块路径残留 | 0（`grep` 全量校验） |

### 过程中发现并已处理

- `adapter/http/avatar.rs` 两处 `field_reassign_with_default` clippy 违规**在改动前就存在**（HEAD 上同样代码），为了让 `-D warnings` 门禁能验证本次重构，已顺手改为结构体初始化写法。仅测试代码，行为不变。

### 过程中遇到的环境约束（记录）

- 默认 `target/` 下的 `acowork-runtime.exe` 被运行中的 Runtime 进程锁定，`cargo test` 无法写入；按项目规则未杀进程，全量测试改走 `CARGO_TARGET_DIR=target-e2e`。

### 三层验收补跑（2026-12-15，全部走 `CARGO_TARGET_DIR=target-e2e`）

| 层级 | 范围 | 结果 |
|---|---|---|
| 单元 | `acowork-runtime` lib | 2332 passed / 0 failed / 3 ignored |
| 单元 | `acowork-core` / `acowork-node` / `acowork-gateway` / `acowork-pm` / `acowork-doc` / `acowork-user` / `acowork-memory` / `acowork-mqtt-session` / `acowork-sqlite` / `acowork-sign` / `acowork-vault` / `acowork-mcp` / `acowork-eval` | 全部通过（gateway 1038、node 383、user 249 等） |
| 集成 | `tests/*_e2e.rs`（runtime 全量、gateway 全量、node 生命周期 5 项） | 通过 |
| CI `integration` 层级 | `node_control_plane_e2e`(6) / `settings_api`(7) / `node_proto_golden`(11) / `dependency_redline`(1) / eval `shipping_redline` + `regenerate_stand_in_embeddings` | 通过 |

**抖动记录**：gateway 全套首次运行时 `route_confirm_live_e2e::the_real_router_turn_parks_on_its_own_card_and_the_click_wakes_it` 在 120s 超时失败；单独重跑 4.76s 通过，全套复跑 0 failed。该套件会 spawn 真实 Gateway + Runtime 二进制（`binary::locate` 从 `target-e2e/debug` 取得本次重构后的二进制），判定为并行负载下的既有抖动，与本次改动无关。CI 中该层按 `--test-threads=1` 运行。

**环境备注**：默认 `target/` 下的 `acowork-runtime.exe` 被运行中的 Runtime 进程锁定，workspace 全量测试一次性跑会被运行时 `hard_kill`；因此按 crate 分批执行。三条命令（含 `acowork-eval` 的两条红线测试）因工具审批超时未能单独重跑，但已被前述 `-p acowork-eval` 合并运行覆盖（exit 0）。
