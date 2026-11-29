# ADR-124：Bot 的实例可写层与自我迭代工具 `self_evolve`

**状态**：已接受（2026-11-27，Nicholas 拍板：① 工具名 `self_evolve`；② 每次执行必须弹框授权，复用 shell 工具授权流程；③ 老实例不管、不做 seed；④ skill 由 Bot 自己搞定，工具入参是本地文件；⑤ 自己开发的 skill 是主流，必须支持；⑥ 授权只覆盖写操作，读操作不弹；⑦ 工具描述只描述能力；⑧ 面板必须能看到装了什么；⑨ P1 并入，不拆细；⑩ 读操作只有 `find`：按 query 检索并回答「这一项装没装、能不能卸」，不返回全量清单——skills 已在上下文中，全量 `list` 是浪费上下文；⑪ 自我开关内置工具（`disable_tool`）不做）
**日期**：2026-11-27
**决策者**：Nicholas

**关联**：
- [ADR-111](./ADR-111-one-agent-one-name-one-file.md)（一个实例只有一个名字；`workspace/` 升级保留、其余替换——本 ADR 把该二分推广到 skill）
- [ADR-009](./ADR-009-gateway-workspace-isolation.md) §V-A（`{package_dir}/skills/` 只有 Runtime 读，一个解析器）
- [ADR-094](./ADR-094-progressive-skill-auto-load-and-load-skill-tool.md)（Progressive 摘要 + `load_skill`；本 ADR 修正其"skill 只在包内"的前提）
- [ADR-072](./ADR-072-mcp-install-package-spec.md) / [ADR-090](./ADR-090-mcp-lsp-install-ownership-node.md)（声明式 MCP 安装；安装动作在 Agent 进程，PATH 即状态）
- [ADR-029](./ADR-029-agent-tools-persistence-and-toggle.md)（`agent_tools.json` 工具开关的持久化与广播）
- [ADR-055](./ADR-055-remote-runtime-node-topology.md)（包管理属 Node；实例身份投影由 Node 上行）
- [ADR-101](./ADR-101-memory-standalone-mcp-service.md)（记忆由记忆服务提供——所以"写自己的记忆"不是本工具的事）

> 中文文档为 source of truth，英文 counterpart 按约定同 commit 维护。
> 详细推导（现状取证、候选对比、实施拆分）：任务 `t-dcfd37ce` 的技术方案文档。

---

## 1. 决策摘要

### 1.1 一句话

**Bot 的"可变自我"住在实例可写层 `{work_dir}` 下，包内容 `{package_dir}` 是只读交付物；Agent 侧改写这一层的唯一入口是内置工具 `self_evolve`，其写操作每次都必须由人授权。**

### 1.2 为什么需要这条分界

包是可验签的交付物：`skills/`、`prompts/` 等随升级整体替换（`core/acowork-node/src/package/upgrade.rs`），只有 `workspace/` 保留（ADR-111）。而名字、自装 MCP、skill 在语义上是**实例自己的**状态，本来就该可写。

今天这三样散落在多个写路径里，且各有缺陷，直接加工具会同时踩上：

- **skill 的唯一写入口指向包内**：zip 导入走 Gateway `POST /agents/{id}/skills/import` → Node `skills_import` → `package::skills::install_skill_package`，落点是 `agent_skills_dir()` 返回的 `{install_path}/skills`，而那个目录升级时被整体替换 → 用户装进去的 skill 一次升级静默消失。
- **改名不同步**：名字只有一个写者（ADR-111），但 Node 侧的身份投影只挂在 `PUT /agents/{id}/avatar-config` 的反代钩子上（`core/acowork-node/src/proxy/mod.rs` → `republish_installed_info`）。进程内直接写文件不触发投影。
- **装完看不见**：自装 MCP 走 `agent_mcp.json#local` 本已进面板；skill 没有来源标记，读者无法区分"包内"与"自装"。

### 1.3 关键决策表（D1–D11）

| # | 决策 | 结论 |
|---|---|---|
| D1 | 工具形态 | 一个内置工具 `self_evolve`，`action` 枚举派发，一个 action 一个独立函数；**删除** `mcp_install` 与 `mcp_uninstall` |
| D2 | 能力集（6 个，封闭） | 读：`find`；写：`rename` / `install_mcp` / `uninstall_mcp` / `install_skill` / `uninstall_skill`。集合之外一律结构化报错 |
| D3 | 授权 | **仅写操作**每次调用强制人类确认，复用 shell 工具授权链；`find` 不弹；不设开关 |
| D4 | 写入落点（实例可写层的三处） | `workspace/config/agent_config.json#name`、`agent_mcp.json#local`、`{work_dir}/skills/<name>/SKILL.md`。`{package_dir}` 对本工具**只读**。内置工具开关（`agent_tools.json`）同属实例状态，但**不是**本工具的写目标（§3 否决 `disable_tool`） |
| D5 | skill 双层 | 包层 `{package_dir}/skills/`（随包更新、升级替换）＋ 实例层 `{work_dir}/skills/`（可写、升级保留）。解析**实例层优先、包层兜底**，同名覆盖在结果中显式报告且不改包内文件；既有 zip 导入一并改道到实例层 |
| D6 | skill 入参 | 只收**本地路径**（存在的 `SKILL.md`）：存在 / 是文件 / 大小上限 / UTF-8 校验 → 唯一解析器解析 → 写实例层 → 复检。工具不做网络下载、不做发现 |
| D7 | MCP 解析链 | `find` 负责发现；`install_mcp` 只按名或显式 spec 应用，三级链见本节末的三级解析链表 |
| D8 | 密钥 | 自装 schema **不含 `env` / `headers`**：需要 key 时只返回 `required_secrets`，钥匙仍走面板 + Key Vault（ADR-090 D4）。密钥不进对话、不落明文 json |
| D9 | 生效 | 复用 `dispatch_agent_level_config` 派发 `UpdateSkillInstructions` 热更（工具开关反向才用 `UpdateBuiltinTools`）；**不重启、不改会话创建流程**。`install_skill` 同时原样返回正文，本轮即可用 |
| D10 | 可见 | MCP 经 `GET /agents/{id}/tools` 的 `mcp_servers` / `mcp_servers_defs` 立即出现；skill 经 `GET /agents/{id}/skills` 的合并结果 + `origin: package\|instance`，面板据此标"包内 / 自装" |
| D11 | 可逆与审计 | 每次写操作追加一行 `{work_dir}/config/self_change_log.jsonl`（`ts` / `tool` / `action` / `params_hash` / `result` / `inverse` / `projection`）；改名 / 卸载 / 重装都是天然逆操作 |

**D7 的三级解析链**

| 级 | 命中 | 动作 |
|---|---|---|
| 1 | `catalog`（Gateway 已推送、带 ADR-072 `install` spec） | **只把名字并入 `active_names` 并跑 ensure，不建 `local` 副本**。旧工具在此直接报错，是"装已在册 server"最常见的失败路径 |
| 2 | 本机 PATH（精确名一次有界 health 探测，不遍历 PATH 目录） | 只写配置，不装二进制（ADR-090 D6：PATH 即状态） |
| 3 | 调用方显式 `spec` | `command` 命中解释器黑名单（`bash`/`sh`/`cmd`/`powershell`/`pwsh`/`python -c`/`node -e`）**一律拒绝**：MCP 应是包运行器或裸二进制，不允许以 MCP 之名行任意命令执行之实 |

成功路径：写 `local` → 激活 → ensure → scratch 连接验活并**回传工具清单** → 通知。失败：整体回滚 + 带回安装器 stderr 尾巴。`uninstall_mcp` 只动 `local` 与 `active_names`，**不删 catalog**（Gateway 的资源），回报"已从本 Agent 停用"。

### 1.4 不变量（MUST / MUST NOT）

1. `self_evolve` **MUST NOT** 写 `{package_dir}`。唯一守卫点是 `uninstall_skill` 的 `starts_with(instance_skills_dir)` 判定，越界即拒绝。
2. 实例层 skill **MUST** 经与包层**同一个**解析器读取（`SkillRegistry::load_from_dir` 之上的合并封装 `skills::merged::load_merged`），**MUST NOT** 引入第二个 SKILL.md 解析器。
3. 写 action **MUST** 每次请求人类授权；判定在运行时，**MUST NOT** 采信调用方自述的"已确认"字段，**MUST NOT** 采信 `allow_all_session`。
4. MCP `command` **MUST NOT** 是解释器直调（清单见 §1.3 的三级解析链表第 3 级）。
5. 装了什么 **MUST** 在面板可见（D10）。
6. `find` **MUST** 要求非空 `query`；**MUST NOT** 联网、**MUST NOT** 安装、**MUST NOT** 退化为全量清单——一次回答两类合计 ≤10 条（`agent_config::FIND_MATCH_LIMIT`），超出标 `truncated: true`，0 命中返回空数组而不是错误。`install_*` **MUST NOT** 自行搜索。
7. 实例状态的事实源是 `{work_dir}` 里的文件；派生投影失败 **MUST NOT** 回滚已写入的事实，但 **MUST** 可见（§4.3 的 fail-visible 三态），**MUST NOT** 静默算成功。
8. 实例层 skill **MUST NOT** 满足 `manifest.capabilities.*.skills`：那是不签名增量，安装期校验只看包层（`core/acowork-node/src/package/install.rs`），列表必须以 `origin` 区分。

---

## 2. 被取代 / 修正的既有条款

| 旧条款 | 出处 | 现状 |
|---|---|---|
| "SKILL.md 随 `.bot` 包分发，位置 `<agent_id>.bot/skills/`" | `docs/design/zh/13-skill-system.md` §2.1 | **扩展**：包层保留，新增实例层 `{workspace}/skills/`，读取为两层合并 |
| "`skills/` 是包内容，升级随之替换" | `docs/design/zh/02-agent-package.md` 包结构、`core/acowork-node/src/package/upgrade.rs` | **修正**：包内 `skills/` 仍随包替换；实例层 `{workspace}/skills/` 不随包替换 |
| `load_skill` 从 `<package_dir>/skills/<name>/SKILL.md` 重载，`GET /skills*` 同源读包层 | [ADR-094](./ADR-094-progressive-skill-auto-load-and-load-skill-tool.md) §3、`core/acowork-runtime/src/tools/builtin/load_skill.rs`、`core/acowork-runtime/src/http/skills.rs` | **修正**：全部改读合并结果，列表与详情带 `origin` |
| `POST /agents/{id}/skills/import` 解包到 `{install_path}/skills/` | `core/acowork-gateway/src/http/skills_api.rs` → Node `skills_import` → `core/acowork-node/src/package/skills.rs` | **修正**：`agent_skills_dir()` 改指 `{work_dir}/skills`，导入随之地进实例层 |
| 两个内置工具 `mcp_install` / `mcp_uninstall` | [ADR-090](./ADR-090-mcp-lsp-install-ownership-node.md) §4.3（"保留 `mcp_install`/`mcp_uninstall` 工具"） | **取代**：合并为 `self_evolve` 的 action；`BUILTIN_TOOLS` 删两行加一行（`group: Some("Self")`、`default_enabled: false`） |
| 安装时 `name` 已存在于 `catalog` 即报错 | 旧 `core/acowork-runtime/src/tools/builtin/mcp_install.rs`（本 ADR 实施后删除），逻辑迁至 `usecases::mcp_install_service` | **修正**：只激活、不建 `local` 副本 |

**必须同步修改的既有文档**（四处，成对 zh / en）：`docs/design/zh|en/13-skill-system.md` §2.1、`docs/design/zh|en/02-agent-package.md` 包结构、`docs/adr/zh|en/ADR-094-progressive-skill-auto-load-and-load-skill-tool.md` 的"只读包内"表述、`docs/adr/zh|en/ADR-090-mcp-lsp-install-ownership-node.md` §4.3 的旧工具表述。

---

## 3. 否决项

| 候选 | 否决理由 |
|---|---|
| 自装 skill 仍写 `{package_dir}/skills/` | 升级替换包内容 → 用户 / Agent 自装 skill 静默消失；且污染可验签的包 |
| skill 市场 / 内置 skill 索引 | 本需求没有来源目录：Bot 自己找、自己写，交给工具的已是本地文件。先造索引属投机抽象 |
| 工具内直接下载 URL | 网络获取已有 `web_fetch` / `http_request`；工具只做"应用"，一个工具一个职责 |
| 读操作也弹授权 | 只读、无副作用；授权是给写操作的，读操作弹框只是噪音 |
| 读操作返回全量清单（原 `list`） | skill 清单与工具清单已在系统提示词与请求里；全量返回等于每次调用重灌上下文，而 `find` 一条 query 的代价是几十 token |
| 没有读操作，只能靠"试着装一次"探状态 | 装已在册的 server 会先弹一次用户无法评判的授权框，正是本设计要消掉的噪音 |
| "只对高风险写操作弹框"的分级开关 | 判断"多高风险"的启发式会漏；写操作一律弹，语义简单且可预期 |
| `disable_tool`：自我迭代开关自己的内置工具 | 面板已有唯一写路径（`PUT /agents/{id}/builtin-tools`）且可见可逆；只允许收窄则 Agent 关掉某工具后**无法自我恢复**，回滚必须找人开面板；允许双向又等于让聊天能打开 `shell` 这类最强工具。收益（"以后别用 X"）不值得这个不对称 |
| `self_evolve` 允许改模型 / 温度 / 上下文窗口 | 直接改成本与行为，属用户设置项 |
| `self_evolve` 允许改系统提示词 / `rules.md` | 持久化 prompt 注入面 + 破坏 ADR-060 的前缀缓存 + 绕过包验签。skill 才是指定的扩展通道 |
| `self_evolve` 允许升级 / 降级自己的 `.bot` 包 | 包管理属 Node（ADR-055） |
| `self_evolve` 允许写自己的记忆 | 记忆已是记忆服务的能力（ADR-101），再实现一次就是第二套记忆写路径，且绕过记忆服务的一致性 |
| `self_evolve` 允许改头像 / 注册工作区 / 定时任务 | 低价值，各自域已有入口 |
| 保留两个旧工具、再各自加 action（方案 C） | 六个 action 共享同一条流水线（授权 → 校验 → 写实例层 → 验活 → 广播 → 审计），拆开是两份代码；名字又与 MCP 包装工具的前缀形状相近，解析侧必须专门防御（`session_tool_layer` 里 `split_prefixed_name` 断言裸名 `mcp_install` 不是前缀工具名） |
| 六个彼此独立的工具（方案 B） | 六份相同代码 + 六个面板开关 |

---

## 4. 授权、密钥与失败的精确语义

### 4.1 什么会弹框

- **弹**：`rename` / `install_mcp` / `uninstall_mcp` / `install_skill` / `uninstall_skill` —— 每次调用、无条件，风险级别固定为高（`agent/loop_tools.rs::approval_policy`），不做启发式降级。未知或缺失 `action` 同样弹（工具随后报 `unknown_action`）：这样以后新增写 action 不会漏闸。
- **不弹**：`find`（唯一读 action）。判定按 action 名，不按"看起来像读"。

### 4.2 三处默认行为必须同时成立

1. **`allow_all_session` 对 `self_evolve` 无效**：运行时显式忽略（客户端传 `true` 也每次弹）。桌面虽已硬编码 `false`，但闸门不能依赖客户端自觉。
2. **非交互 / 无人在场一律拒绝**：`CliApprovalGate` 对 Medium/High 的历史自动批准是 shell 的既定行为，**不得套用于本工具**；只有显式构造的 auto-approve 构造器（测试 / 自动化）可以替代人类。
3. **无人类回包即拒绝**：5 分钟超时、Stop / 取消 → `Rejected`，且不落盘。

### 4.3 改名投影：fail-visible，不是 fail-closed

事实与投影分离。`usecases::instance_identity::apply_name` 先把名字写进 `agent_config.json#name` 并热更 `AgentCore::instance_name`，再经 `IdentityNotifier` 调 Node 的 `POST /agents/{id}/identity/refresh`（Node 自有路由，与 `PUT /agents/{id}/manifest/avatar` 同级，复用 `crate::proxy::authorize` 的 `X-ACowork-Node-Token`；Runtime 在 spawn 时经 `--node-token` 拿到同一 token）。三态：

| `projection` | 含义 | 呈现 |
|---|---|---|
| `not_applicable` | 没有投影跳（standalone Runtime，未拿到 `--http-advertise-endpoint`） | 不告警、不记 `failed` |
| `projected` | Node 已重发布并返回 2xx | 正常成功 |
| `pending` | 事实已写入并保留，投影未成功（首次 + 2 次重试） | 工具结果带 `reason` / `attempts` / `projection_detail`，审计行记 `projection: "failed"`，下一次改名或 Node 侧 refresh 收敛 |

`pending` **不是**失败：名字已生效，侧栏稍后追上；把它算失败会诱使调用方回滚一个已经正确的写入。

### 4.4 防注入的写额度

单轮最多 2 次写尝试、单会话最多 10 次（`security::self_change` 的 `PER_TURN_LIMIT` / `PER_SESSION_LIMIT`）。额度在**弹框前**扣除，被拒也计入——否则注入循环可以让人无限点 Deny。`find` 不占额度、不写审计；被拒的写动作仍写一行审计。

### 4.5 密钥

自装 schema 没有 `env` / `headers` 字段：需要密钥的 server 只回 `required_secrets`（名字，不含值）。密钥的写入路径只有面板 + Key Vault（ADR-090 D4）。`required_secrets` 未满足的 catalog 条目 Gateway 本就不推送，所以这类 server 在 Agent 侧不可见——这是已知盲区：它们必须由人在面板配钥匙，`find` 看不到它们。

### 4.6 无效输入一律显式报错

`find` 空 query、`install_mcp` 既没 `name` 也没 `spec`、`install_skill` 路径不存在 / 不是文件 / 超限 / 非 UTF-8 / frontmatter 与 `name` 不一致 / 复检不可见、`uninstall_*` 目标不存在或不可卸（包内 skill、catalog MCP）—— 全部返回结构化错误（`code` / `message` / `hint`）+ 下一步建议（"用 find 查候选" / "面板里关掉"），不静默降级、不猜意图。`install_skill` 复检失败会回滚刚写入的文件。

---

## 5. 后果

**正面**

- 一个概念一个位置：Agent 的自有状态全在 `{work_dir}`，升级不再删用户数据（补齐 ADR-111 的同一原则）。
- 每个字段一个写路径：名字（`apply_name`）、工具开关（`AgentToolsService`）、skill（实例层 + 唯一解析器）、MCP（`local` 列表）—— HTTP 与工具共用。
- 授权语义可预期：写就弹、读不弹，且不依赖客户端传参。
- 可逆且可审计：卸载 / 改名 / 重装是逆操作，每次写留一行 `self_change_log.jsonl`。

**代价 / 已知边界**

- 两层 skill 带来一次合并读取；同名覆盖必须显式报告，否则"我改的怎么没生效"会变成新谜题。
- 实例层 skill 未签名，**不能**满足 `capabilities.*.skills`；面板与列表必须标来源，否则读者无法区分审计边界。
- 改名仍需一次 Runtime → Node 的显式重投影（§4.3），且 Runtime 因此多拿到一个 node token（同一信任域：Node 本来就给它 MQTT 凭证）。
- 审计日志是 append-only 的 JSONL，面板展示不在本轮范围；它只回答"改了什么、能不能撤"，不承担合规归档。

---

## 6. 迁移与回滚

- **删两个旧工具**：出厂包无一声明 → **无迁移器、不 seed**；`agent_tools.json` 里旧工具名的残留由启动 merge 自清（`tools/builtin/mod.rs` 的 `codebase` 先例）。`default_enabled: false`，谁用谁开。
- **skill 落点改道**：`agent_skills_dir()` 一处改到 `{work_dir}/skills`；旧包目录里曾导入的 skill 手清（项目未上线，沿用 ADR-111 D9：不留兼容代码、不写迁移器）。
- **回滚**：整 commit 可 revert；实例层目录不影响包签名；最坏情况手删 `{work_dir}/skills/` 与 `agent_mcp.json#local` 即回出厂行为。
- **红线**：新接口只有 Node 自有的 `POST /agents/{id}/identity/refresh` 与 spawn 时多传的 `--node-token`；它不在 `dev/ci.sh` 的两处 Gateway 段枚举（`/api/agents/{id}/`、`/api/nodes/{id}/`）内，也不新增 Gateway 路由，故 `http/permission.rs` 无需分级。

---

## 7. 验证（可证伪判据）

- 升级一个装过自撰 skill 的实例：`{workspace}/skills/<name>/SKILL.md` 仍在、包内 skill 已更新 —— 反过来即 D5 未实现。
- `POST /skills/import` 后升级：导入的 skill 仍在 —— 反过来即 D5 的改道未落地。
- `GET /agents/{id}/skills` 同时列出两层且带 `origin` —— 缺一即 D10 未实现。
- 客户端传 `allow_all_session: true` 仍被要求授权；非交互模式下写 action 被拒 —— 反过来即 §4.2 未落地。
- 写 action 在无人类回包时超时拒绝，且没有任何路径能在无授权下完成写入。
- `find` 空 query 报错、>10 命中标 `truncated`、0 命中空数组；任何 query 的结果只含命中项。
- 全仓 grep：不存在第二个读实例层 SKILL.md 的解析器（不变量 2）。
- 改名后 Node 不可达：名字已写入、`projection: "pending"`、审计行有 `projection: "failed"`，且下一次 refresh 后侧栏追上（§4.3）。
