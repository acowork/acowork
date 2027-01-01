# Desktop 架构改进计划 — 被禁的业务逻辑住进了 UI store

> 来源：群聊议题·4「ACowork Desktop 软件架构改进点」（Architect.TB 主持，SSE / Ponytail 参与，已收口）。
> 用途：记录下一阶段的改进顺序。本文不改代码，任何条目落地前须先过 review。
> 事实基线：下列行数 / 计数 / git 统计均于本文件撰写时**重新实测**（HEAD `34df8f967`，2027-01-01），核对方式见各表末列；行号会随时间漂移，引用前请复测。
> 定位：与 [runtime-turn-outcome-plan.md](docs/plan/zh/runtime-turn-outcome-plan.md)（议题·2）、[gateway-architecture-plan.md](docs/plan/zh/gateway-architecture-plan.md)（议题·3）同级同格式。`docs/plan/zh/` 惯例：中文正文，无 en 副本。

---

## 1. 背景与结论摘要

Desktop 的病不是文件大，是**被禁的业务逻辑以「状态管理」的名义合法住进了 UI store**。[AGENTS.md:202](AGENTS.md#L202) 写着「Desktop App = presentation/interaction only — no business logic, no state persistence」，而 [chatStore.ts](apps/acowork-desktop/src/stores/chatStore.ts) 5,997 行 / **55 个 action** 里装的是会话同步协议（发送与尾部拉取的仲裁、窗口权威、重对齐、单飞控制、MQTT 连接三态机），`src/stores` 下 47 个 store 里 18 个文件直接调 `fetch(` / `invoke(` / `listen(`。规则没有可 grep 的形式，于是它不是被违反，是被绕过了。收口结论：**先拿现成的 20 个疤痕测试当安全网，把协议核心从 chatStore 拆到 `src/lib/protocol/`；共享包与共享 fixtures 排在它之后，不是并列。红线（单文件行数 + stores 不许碰传输原语）必须与拆分同批落地**——否则这次讨论会原样腐烂。

---

## 2. 现状证据（实测）

### 2.1 大盘

| 对象 | 实测值 | 核对方式 |
|---|---|---|
| `apps/acowork-desktop/src` 生产 ts/tsx | **700 文件 / 204,104 行** | `find … \( -name '*.ts' -o -name '*.tsx' \) ! -name '*.test.*'` + `xargs wc -l` 求和 |
| 同目录测试文件 | **632 文件 / 115,501 行**（生产行数的 57%） | `find … -name '*.test.ts*'` |
| ts/tsx 总量 | **1,332 文件** | 讨论里「已顶到工具上限 1000」是工具截断，真值 1,332 |
| `src/stores` 的 zustand store | **47 个**（另有 5 个非 store 文件，合计 52 个非测试 `.ts`，含 `doc/` `fileTree/` `pm/` 三个子目录） | `grep -lE '^export const use\w+ = create'` |
| 单文件行数管不管 | [dev/ci.sh](dev/ci.sh) **38 条红线，0 条是单文件行数**；唯一提到 `src/stores` 的是 `shell_redline` 的 allowlist | `grep -n '^run_[a-z_]*redline()' dev/ci.sh` |
| store 碰传输原语 | **18 个 `src/stores` 下的非测试文件**（含 `fileTree/` 3 个辅助文件）调 `fetch(` / `invoke(` / `listen(`：6 个 `invoke\|listen`、17 个 `fetch`、交集 5 | `grep -rl "fetch(\|invoke(\|listen(" apps/acowork-desktop/src/stores` |
| store 直接读写 `localStorage` | 6 个 store（`agentStore` `authStore` `chatStore` `layoutStore` `settingsStore` `userProfileStore`）；store 之外还有 37 个文件 | `grep -rl localStorage apps/acowork-desktop/src` |
| 实时事件消费方 | **24 处 `listen(`** 注册，散在 12 个文件；光 `mqtt-status` 一条边就有 **4 个**独立消费方（chatStore / [workspaceFsEvents.ts](apps/acowork-desktop/src/lib/workspaceFsEvents.ts) / [docFsEvents.ts](apps/acowork-desktop/src/lib/docFsEvents.ts) / [useTaskReviewBadge.ts](apps/acowork-desktop/src/components/layout/useTaskReviewBadge.ts)），各自补各自的 catch-up | `grep -rn "listen(" … \| grep -v unlisten` |

### 2.2 chatStore 的单文件解剖

| 项 | 实测值 | 核对方式 |
|---|---|---|
| 行数 | **5,997** | `wc -l` |
| `interface ChatStore` | [chatStore.ts:1323](apps/acowork-desktop/src/stores/chatStore.ts#L1323)–L1803，**65 个成员 = 55 个函数 + 10 个数据字段** | 区间内 `^  [a-zA-Z_]\w*\??:` 计数 |
| 实现对象 | [chatStore.ts:2256](apps/acowork-desktop/src/stores/chatStore.ts#L2256)–L4569，**2,313 行**（占整文件 39%） | 定位 `}));` |
| 「112 个 action」（讨论值）复核 | **口径错**：`grep -cE '^ +[a-zA-Z_][a-zA-Z0-9_]*\??: \('` 得 112，但其中 17 条是**对象字面量里的字段**（`message: (error as …)`、`rawCount: (meta.raw_count …)` 那类）；2 空格缩进的 95 条里也只有 55 条是 store 的 action。**真值 = 55** | 同上 |
| 三类职责混住（用真名） | ① 会话窗口协议：`loadTurnWindow` `probeTurnTotal` `ensureTurnWindow` `ensureLatestInCache` `locateMessage` `syncTurnIndex` `openSession` `closeTab` `loadSessionMessages`；② 传输与生命周期：`sendMessage` `stopCurrentMessage` `continueExecution` `resolveApproval` `cancelTool` `sendCompressAction` `abortSessionLoad`；③ 纯 UI 状态：`addAttachedContext` `toggleTreeExpandedPath` `setActiveTab` `seedOptimisticTitle` `setReasoningEffort` | 读码 + 成员列表 |
| 它还握着全站连接状态 | `mqttConnected`（[:1335](apps/acowork-desktop/src/stores/chatStore.ts#L1335)）/ `effectiveConnection`（[:1360](apps/acowork-desktop/src/stores/chatStore.ts#L1360)）/ `lastMqttError` / `transitionLog` 都住在这个 chat store，三态机在 [applyConnectionTransition](apps/acowork-desktop/src/stores/chatStore.ts#L1896) | 读码 |

### 2.3 测试面

| 项 | 实测值 | 核对方式 |
|---|---|---|
| `chatStore.*test*` | **20 个文件 / 5,323 行**（`chatStore.test.ts` 单文件 **2,050** 行），**418 个 `expect`** | `wc -l chatStore.*test*` + `grep -h 'expect(' \| wc -l` |
| 断言的形状 | 20 个文件里 **0 处 `vi.spyOn`、0 处 React/DOM 渲染**；全部走 `useChatStore.getState()` / `getSessionState(...)` 的公开字段，或纯函数（`mergeMessageWindow` / `computeEffectiveConnection` / `dedupeError` / `appendTransition` …） | `grep -lE '@testing-library\|render\(\|document\.'` 无命中；`grep -c vi.spyOn` 全 0 |
| 回归 / 纪律专项 | `chatStore.windowAuthority.regression` / `.singleFlight` / `.tabRestore.regression` / `.sendVsTailFetch` / `.turnProbe` / `.watcher`；另有 [chatSessionStore.refDiscipline.test.ts](apps/acowork-desktop/src/stores/chatSessionStore.refDiscipline.test.ts) 与 [test/storeIdentity.ts](apps/acowork-desktop/src/test/storeIdentity.ts) | 文件名 + 读码 |

讨论中的 5,328 与实测 **5,323** 差 5 行（文件仍在增删），以实测为准。

### 2.4 组件巨石

| 组件 | 行数 | 备注 |
|---|---|---|
| [ChatPanel.tsx](apps/acowork-desktop/src/components/chat/ChatPanel.tsx) | **4,274** | 讨论中**漏列**，但它是 Desktop 最大的组件，也是 chatStore 的头号共变对象（§3.2） |
| [FileEditorPanel.tsx](apps/acowork-desktop/src/components/editor/FileEditorPanel.tsx) | 2,787 | 同一批 |
| [GroupChatPanel.tsx](apps/acowork-desktop/src/components/chat/GroupChatPanel.tsx) | 2,599 | 同一批 |
| [AgentList.tsx](apps/acowork-desktop/src/components/agent-list/AgentList.tsx) | 2,400 | **65 个 `import`** |
| [CreateWizard.tsx](apps/acowork-desktop/src/components/agent-list/CreateWizard.tsx) | 2,121 | 讨论值 2,122 |
| [AgentLibraryDialog.tsx](apps/acowork-desktop/src/components/agent-list/AgentLibraryDialog.tsx) | 1,297 | |
| [PermissionDialog.tsx](apps/acowork-desktop/src/components/agent-list/PermissionDialog.tsx) | 1,028 | |

---

## 3. churn 与共变分析（git 实测）

**口径**：仓库历史跨度 **2026-04-08 → 2027-01-01（约 9 个月，4,280 commits）**，所以「近 12 个月」= 全量历史。
**一条必须避开的坑**：`git log -- <path>` 在 merge 处做历史简化（TREESAME 剪枝），**会少报 5 倍**——chatStore 实测 31，真值 165。本文一律用 `git log --pretty=tformat:'%h' --name-only` 展开全部 commit，再统计「同一 commit 里该路径出现过」的去重 (路径, commit) 对。

### 3.1 单文件 churn：chatStore 不是全仓最热

| 文件 | 行数 | 全史 commit | 其中近一季（> 2026-10-01） |
|---|---|---|---|
| [components/chat/ChatPanel.tsx](apps/acowork-desktop/src/components/chat/ChatPanel.tsx) | 4,274 | **248** | 106 |
| [stores/chatStore.ts](apps/acowork-desktop/src/stores/chatStore.ts) | 5,997 | **165** | 64 |
| [lib/types.ts](apps/acowork-desktop/src/lib/types.ts) | 3,505 | 162 | 76 |
| [components/agent-list/AgentList.tsx](apps/acowork-desktop/src/components/agent-list/AgentList.tsx) | 2,400 | 157 | 99 |
| [CreateWizard.tsx](apps/acowork-desktop/src/components/agent-list/CreateWizard.tsx) | 2,121 | 24 | 14 |
| [PermissionDialog.tsx](apps/acowork-desktop/src/components/agent-list/PermissionDialog.tsx) | 1,028 | 23 | 23 |
| [AgentLibraryDialog.tsx](apps/acowork-desktop/src/components/agent-list/AgentLibraryDialog.tsx) | 1,297 | 20 | 20 |
| [core/acowork-gateway/src/adapter/http/agents.rs](core/acowork-gateway/src/adapter/http/agents.rs) | 4,490 | 13（拼接搬迁前后两段 = **92**） | 13 |
| [core/acowork-gateway/src/adapter/http/server.rs](core/acowork-gateway/src/adapter/http/server.rs) | 750 | 9 | 9 |

**对主持自己那条未量化怀疑的裁决：「chatStore 是全仓最热、比 server.rs 更热」——后半句成立，前半句不成立，故删除「全仓最热」这一论断。**

- **不成立**：全仓最热是 5 个 i18n 语言包（zh-CN **462** / en **460** / zh-TW 379 / ja 376 / ko 375）；排除 i18n 与已退役的 `rollball-*` 后最热是 **ChatPanel.tsx 248**，chatStore 第二。按搬迁前后两段拼接（相加减 1 条搬迁 commit）算，runtime 的 `server.rs` = 158 + 24 − 1 = **181**，chatStore 仍略低于它。
- **成立**：chatStore **远热于 gateway 的 `agents.rs`(92) 与 `server.rs`(9)**——讨论里说的那两个文件 2026-12-15 才搬进 `adapter/`，只看当前路径的 13 / 9 会得到更悬殊但同样成立的结论。
- **结论**：churn **不能**用来给 chatStore 提级——同一目录里比它热、比它大的还有一个 ChatPanel。

### 3.2 共变 top 10（165 个 commit 里，和 chatStore 同时被改的文件）

| # | 文件 | 共变次数 | 占 chatStore 的 165 次 |
|---|---|---|---|
| 1 | [components/chat/ChatPanel.tsx](apps/acowork-desktop/src/components/chat/ChatPanel.tsx) | **75** | **45%** |
| 2 | [lib/types.ts](apps/acowork-desktop/src/lib/types.ts) | 65 | 39% |
| 3 | `i18n/locales/zh-CN.json` | 53 | 32% |
| 4 | `i18n/locales/en.json` | 53 | 32% |
| 5 | [stores/agentStore.ts](apps/acowork-desktop/src/stores/agentStore.ts) | 50 | 30% |
| 6 | `i18n/locales/zh-TW.json` | 47 | 28% |
| 7 | `core/acowork-runtime/src/agent/loop_.rs`（ADR-132 前路径，现 [middleware/domain/agent/loop_.rs](core/acowork-runtime/src/middleware/domain/agent/loop_.rs)） | 45 | 27% |
| 8 | `i18n/locales/ko.json` | 45 | 27% |
| 9 | `i18n/locales/ja.json` | 45 | 27% |
| 10 | `core/acowork-runtime/src/agent/session/session_manager.rs` | 38 | 23% |

**意外名字：有，而且是最意外的那一个。**

- **ChatPanel.tsx 排第一**（75 次 / 45%）——一个 4,274 行的组件是 chatStore 的最高共变对象，chatStore 每改三次就有一次同时在改它。这是「组件贴着 store 内部形状写」的耦合签名，#1 拆分时必须把它一起划进边界。
- **耦合面在 Runtime，不在 Gateway**：`loop_.rs`(45) / `session_manager.rs`(38) / `chat_mqtt.rs`(37) / `conversation.rs`(35) / `session_task.rs`(34) / `mqtt_payload.proto`(33)。也就是说 chatStore 装的是**跨进程协议的一半**，另一半在 Runtime 的会话循环里；拆出来的 `src/lib/protocol/` 是它的天然对称物。
- **讨论中点名要留意的三个反而极低**：`chatSessionStore.ts` **10** 次、`gatewayStore.ts` **8** 次、`connectionStore.ts` **1** 次，**top 10 一个都没有**。所以「隐藏依赖是 chatSessionStore / gatewayStore」这个猜测不成立——真隐藏依赖是 **ChatPanel + Runtime 会话循环**。

### 3.3 fix 占比：否掉「缺陷热点」这条判据

| 口径 | 值 |
|---|---|
| **chatStore.ts** | 165 commit 里 **59 条 fix**（58 条 `fix(...)` + 1 条旧式 `Fix ...`）= **35.8%**；其中 feat 77（46.7%）/ refactor 22（13.3%） |
| chatStore 近一季（64 次） | 29 条 fix = **45.3%** |
| 全仓基线（`--no-merges`，4,033 条） | 1,438 条 fix = **35.7%** |
| Desktop `src/` 基线（1,584 个 commit） | 689 条 fix = **43.5%**（近一季 499 / 1,029 = 48.5%） |
| 横向 ChatPanel.tsx | 84 / 248 = 33.9% |
| 横向 AgentList.tsx | 41 / 157 = 26.1% |
| 横向 chatSessionStore.ts | 15 / 55 = 27.3% |
| 横向 gateway `agents.rs`（拼接两段） | 18 / 92 = 19.6% |
| 横向 runtime `server.rs`（拼接两段） | 42 / 181 = 23.2% |

**按 Ponytail 的判据裁决：不成立。** chatStore 的 fix 占比 35.8% 与全仓基线 35.7% **持平**，并**低于它自己所在目录的基线 43.5%**。与 `gateway/agents.rs`(19.6%)、`runtime/server.rs`(23.2%) 的差别是**目录基线差，不是文件性质差**。真实形状是 **feat 77 : fix 59 ≈ 1.3 : 1** —— **它是被反复扩充的热点，不是被反复改坏的热点。**

**因此：按「fix 占比高 → 提级」这条判据，chatStore 不提级。** 它排第一的理由是结构性的（5,997 行、55 个 action、三类职责、跨进程协议的一半），不是缺陷频次。这条必须写下来，否则下一轮会把「全仓最热 / 最容易改坏」当成既成事实。

---

## 4. 核心分歧与主持裁决：测试是许可证还是成本

- **SSE**：5,323 行测试是拆分的许可证——每条竞态语义都被钉死，拆完让测试跟着新模块跑绿，就是行为不变的证明。
- **Ponytail**：这些测试可能保护的是内部实现细节而非用户可见行为；若是，它们是改动成本而不是收益。

**主持实测后裁决：SSE 对，但双方各对一半。**

- 20 个测试文件**零处 `vi.spyOn`、零处 React/DOM 渲染**，断言全部落在 store 的公开状态字段（`messages.length` / `messagesStale` / `windowAuthoritative` / `messageOffset` / `messageLimit` / `messageTotal`）与纯函数上，**没有一处 mock 内部 setter** → 它们是规格，不是实现细节 → **是许可证**：拆协议时这 5,323 行可整体跟着协议模块走，跑绿即行为不变的证明。
- 但它的词汇是**协议级**的：`windowAuthoritative` / `messageOffset` 用户永远看不到。所以 Ponytail 的直觉也对了一半——今天**没有**「发消息后气泡出现」「切 tab 恢复窗口」这类用户可见断言；那部分要**新写**（#6），不是重写。
- 抽查覆盖面：`windowAuthority.regression`（主持上一轮已测）、`singleFlight`、`tabRestore.regression`、`sendVsTailFetch`、`turnProbe`、`chatStore.test.ts` 结论一致。

---

## 5. 主持独立判断（五条）

### 5.1 规则没有可检查的形式，所以「no business logic」被绕过了

[AGENTS.md:202](AGENTS.md#L202) 的禁止条款是散文，不是断言。被禁的业务逻辑不是偷偷溜进来的，是**以「状态管理」的名义合法落户**的：[chatStore.ts](apps/acowork-desktop/src/stores/chatStore.ts) 里住的是会话同步协议，18 个 `src/stores` 文件直接持有传输原语，6 个 store 直接读写 `localStorage`（同时违反同一行的「no state persistence」）。**改进：规则必须变成可 grep 的红线（#7）**，否则本次讨论会原样腐烂——现状对照：分层红线管住了跨层调用，38 条红线里没有一条管文件长度，也没有一条管 store 碰传输。

### 5.2 「拆协议核心」与「共享回归 fixtures」之间有隐藏顺序依赖

「共享回归 fixtures」在讨论里杠杆最广，但**今天做不成**：那 20 个测试 import 的是 store 实例（`useChatStore` / `handleMessageEvent`），fixture 只有在协议核心独立之后才有东西可以 import。**所以顺序是 #1 → #4 → #2，不是三件并列**（§8）。

### 5.3 反对把「一个协议变更要改几个文件」当度量

这个指标**可被反向刷分**：只共享类型、不共享同步核心的话，一次变更仍然是 1 个共享 + 2 个实现 = 3 个文件，数字很好看而分叉一点没消。正确的度量是：**有多少处差异可以在没有测试失败的情况下存在**。55 个 action 与 20 个疤痕测试文件，本质是这个数字的两端。

### 5.4 待核项实测：`connectionStore` 既不是重连驱动，也不是状态栏那个点

讨论里问「connectionStore 是驱动重连后重新校验，还是只在状态栏画一个点」。**实测结论：两者都不是。**

- [connectionStore.ts](apps/acowork-desktop/src/stores/connectionStore.ts) 共 **36 行**，只有 `ready` / `epoch` / `markReady()` / `restart()` 四个成员，是 **ADR-115 的启动闸门 + 重挂载 epoch**。消费方只有两个：[App.tsx:52](apps/acowork-desktop/src/App.tsx#L52)（`SplashScreen` 按 `epoch` 重挂）与 [settingsStore.ts:490](apps/acowork-desktop/src/stores/settingsStore.ts#L490)（切网关时 `restart()`）。**它跟重连无关，也不是状态栏那个点。**
- 真正的连接状态住在 **chatStore** 里：`mqttConnected` / `effectiveConnection` / `lastMqttError` / `transitionLog`，三态机在 [applyConnectionTransition](apps/acowork-desktop/src/stores/chatStore.ts#L1896)。**「一个 chat store 管着全站连接状态」比任何行数都更能说明边界错了。**
- **重连后的重新校验确实存在，但没有单一 owner**：`applyConnectionTransition` 在进入 `connected` 时做 `inventoryVersion + 1`、`useProjectGroupStore.fetchGroups()`、`wakeAgentChat()`；同一时刻 [docFsEvents.ts](apps/acowork-desktop/src/lib/docFsEvents.ts) / [workspaceFsEvents.ts](apps/acowork-desktop/src/lib/workspaceFsEvents.ts) / [useTaskReviewBadge.ts](apps/acowork-desktop/src/components/layout/useTaskReviewBadge.ts) 各自再听一次 `mqtt-status` 各自补一次。**同一条边 4 个消费方、4 份 catch-up**——「重连后 UI 陈旧」正是从这里漏出来的，它是最接近「它在骗我」的那类 bug。

### 5.5 「上游失败契约」在 Desktop 侧没有落点，但已有一半地基

[gateway-architecture-plan.md](docs/plan/zh/gateway-architecture-plan.md) #1 定义了 `cause` / `retryable` / `blame`。Desktop 今天只有 [lib/api-error.ts](apps/acowork-desktop/src/lib/api-error.ts)（ADR-087 D5.3）——它统一的是**权限拒绝的三种 wire 形状**（`HttpApiError` 带 `status` + `code`），不是「网关没起来 / 节点离线 / 上游超时」。[gatewayStore.ts](apps/acowork-desktop/src/stores/gatewayStore.ts) 另造了一个 `{kind:"http_error", status} | {kind:"network_error"}` 的联合（该文件内 9 处引用），各 surface 再各自 toast。**#9 是在 `api-error.ts` 旁边补一个上游类契约，不是从零造。**

---

## 6. Desktop / Mobile 分叉现状（实测）

| 项 | Desktop | Mobile | 核对方式 |
|---|---|---|---|
| store 数 / 行数 | 47 store | **13 store / 3,920 行** | `wc -l apps/acowork-mobile/src/stores/*.ts` |
| 生产 / 测试规模 | 700 文件 · 204,104 行 / 632 文件 · 115,501 行 | 113 文件 · 24,736 行 / 74 文件 · 12,954 行 | `find` + `wc -l` |
| 同名 store | — | **9 个完全同名**：`agentStore` `authStore` `chatBlockStore` `chatSessionStore` `chatStore` `projectGroupStore` `settingsStore` `subagentCapsuleStore` `updatesStore` | 两边 `basename` 取交集 |
| 共享依赖 | — | **无**（`package.json` 与 `src/` 均无 `workspace:` / `@acowork/*` 引用） | `grep` 0 命中 |
| 同名文件的规模差 | `chatBlockStore` 286 / `agentStore` 2,133 / `chatSessionStore` 1,711 / `chatStore` **5,997** | 252 / 453 / 668 / **817** | `wc -l` |
| 纪律关键词传播 | `identityPatch` 13 文件、`frameBudget` 8、`VirtualRowList` 31、`windowAuthoritative` 4 | **全 0**（只有 `messagesStale` 1 处） | `grep -rl` 逐关键词 |

**两处输入事实要更正**：① 讨论里说「mobile 没有同名 chatStore」——**有**，[apps/acowork-mobile/src/stores/chatStore.ts](apps/acowork-mobile/src/stores/chatStore.ts) 817 行，9 个撞名里就有它；② 说「mobile 侧 `__tests__/` 只有约 7 个文件」——**文件数不对**（74 个 / 12,954 行，约为 Desktop 的 1/9），但**结论对**：`identityPatch` / `frameBudget` / `VirtualRowList` / `windowAuthoritative` 四个纪律关键词在 mobile 侧全 0。

`chatBlockStore` 286 vs 252 仍是「同一份逻辑搬过去之后各自修了不同 bug」的分叉签名。

---

## 7. 行动清单（9 项，含前置与验收）

| # | 行动 | 前置 | 验收 | 备注 |
|---|---|---|---|---|
| **1** | 从 [chatStore.ts](apps/acowork-desktop/src/stores/chatStore.ts)（5,997 行 / 55 action）拆出会话同步协议核心 → `src/lib/protocol/`；20 个测试文件 5,323 行整体跟着走 | 无（安全网现成） | 测试**零改动**即跑绿；`src/lib/protocol/` 不 import React、不 import store | 全仓最适合做结构手术的文件，行为规格已被 20 个疤痕测试钉死。**必须连 ChatPanel（§3.2 头号共变对象）一起划边界** |
| **2** | 建协议共享包（类型 + 错误分类 + 纯函数；不含 React、不含 store 实现） | #1 → #4 | 包内无 `.tsx`、无 `zustand` import | 抽取顺序：协议/类型层 → 同步核心 →（最后才考虑）通用 UI store。一上来搬 47 个 store 会造出两端都得服从的第三巨石 |
| **3** | 9 个撞名 store 逐个判定：「协议事实（迁入共享层）」还是「表现事实（明确保留两份并注明不同步）」 | #2 | 9 个名字每一个都有明确裁决记录 | 「不同步」是一个需要被写下来的决定，不是默认状态。候选协议事实：`connectionStore` / `updatesStore` / `authStore` / `servicesStore` / `skillStore` / `mcpStore` / `memoryStore` |
| **4** | 共享回归 fixtures，两端各跑一遍，让分叉可见 | #1 | 同一份 fixture 两端都能跑；分歧处直接红 | §5.2 的顺序：#1 之前做不成，因为它 import 的是 store 实例 |
| **5** | 切纯 UI 状态（tabs / attachment / tree-expanded）出流式 store，**按订阅范围切，不按功能命名切** | 可与 #1 并行 | 组件订阅的字段数下降（可量）；一次 `set` 不被拆成两次 | 按功能切成 `chatSendStore`/`chatTabsStore`/`chatAttachStore` 会把一次 set 的原子性拆成两次，中间多一个协调层。收益是帧率与可证明的影响范围，不是行数变少 |
| **6** | 补用户可见行为断言（新写，不是重写） | #1 | 至少覆盖「发消息后气泡出现」「切 tab 恢复窗口」 | §4 裁决推论：现有 5,323 行测的是协议词汇，用户可见行为断言今天是空白 |
| **7** | 红线：`src/stores/**` 不得直接 import 传输原语（`fetch` / `invoke` / `listen`，传输语义只能住 `src/lib/protocol/**`）；**ts 与 rs 共用单文件行数阈值**（如 >1500 行必须给拆分理由），进 [dev/ci.sh](dev/ci.sh) 红线清单 | 无 | 现有 18 个违规文件先进 allowlist 天花板再逐项清零；新文件超阈值直接红 | 全栈现状：runtime `server.rs` 9,978 / gateway `agents.rs` 4,490 / desktop `chatStore.ts` 5,997 / `ChatPanel.tsx` 4,274。分层红线管住了跨层调用，没管住单文件长度。纯机制建设，一次成本管住未来所有巨石 |
| **8** | 组件级机械拆分：[ChatPanel.tsx](apps/acowork-desktop/src/components/chat/ChatPanel.tsx) 4,274 / [FileEditorPanel.tsx](apps/acowork-desktop/src/components/editor/FileEditorPanel.tsx) 2,787 / [GroupChatPanel.tsx](apps/acowork-desktop/src/components/chat/GroupChatPanel.tsx) 2,599 / [AgentList.tsx](apps/acowork-desktop/src/components/agent-list/AgentList.tsx) 2,400（65 import）/ [CreateWizard.tsx](apps/acowork-desktop/src/components/agent-list/CreateWizard.tsx) 2,121 / [AgentLibraryDialog.tsx](apps/acowork-desktop/src/components/agent-list/AgentLibraryDialog.tsx) 1,297 / [PermissionDialog.tsx](apps/acowork-desktop/src/components/agent-list/PermissionDialog.tsx) 1,028 | 无 | 零行为变更；搬迁 commit 独立、不混行为改动 | 与后端巨石同病，不需前置数据，排队随时可做。ChatPanel 是讨论漏掉的最大者 |
| **9** | 上游失败契约（`cause` / `retryable` / `blame`）在 Desktop 侧落地为共享 error 类型 | 接 [gateway-architecture-plan.md](docs/plan/zh/gateway-architecture-plan.md) #1 | 同一根因在全桌面只有一个 `cause`；`gatewayStore` 那个自造联合被替换 | 基于已有 [lib/api-error.ts](apps/acowork-desktop/src/lib/api-error.ts) 扩展。用户看到的错误是「网关没起来」「节点离线」还是「我没权限」——这是唯一能直接降低工单量的一条 |

---

## 8. 依赖关系

```mermaid
graph TD
  A1["#1 拆协议核心 → src/lib/protocol/"]
  A4["#4 共享回归 fixtures"]
  A2["#2 协议共享包"]
  A3["#3 9 个撞名 store 逐个判定"]
  A5["#5 切 UI 状态（可与 #1 并行）"]
  A6["#6 用户可见行为断言"]
  A7["#7 红线：行数 + stores 不碰传输"]
  A8["#8 组件机械拆分"]
  A9["#9 上游失败契约"]

  A1 --> A4
  A4 --> A2
  A2 --> A3
  A9 --> A3
  A1 --> A6
  A1 -.->|"订阅不收窄就只是把 5997 行变六个文件"| A5
  A7 -.->|"挡住新代码长回去"| A1
  A7 -.-> A8
  A8 -.->|"ChatPanel 是头号共变对象"| A1
```

**为什么 #4 必须晚于 #1**：fixture 只有在协议核心独立之后才有东西可以 import（§5.2）。
**为什么 #2 必须晚于 #4**：没有共享 fixture，共享包抽出来的东西没人证明两端语义一致，只能叫「共享类型」。
**为什么 #3 必须晚于 #2**：撞名的裁决依据是「这份状态是协议事实还是表现事实」——协议层没定，这个判断没有参照物。
**为什么 #7 可以并行**：纯 grep、与拆分正交；但**必须与 #1 同批落地**，否则搬完就被长回去。
**为什么顺序不能反**：先定契约层，再拆 Desktop 实现。反了的话 Desktop 拆出的六块在 Mobile 侧没有任何可对齐的参照，分叉会从「9 个撞名」扩大到「结构不同」。

---

## 9. 风险提醒

1. **不要对外承诺「拆完 chatStore 就轻松了」（Ponytail 预警，必须记）**：聊天语义的复杂度与用户能看到的东西成正比，不会消失只会换地方。这次拆分真正能换来的只有两件事——**订阅范围收窄带来的帧率收益**；**一次改动的影响范围能够被证明**。如果拆完之后组件（尤其 4,274 行的 ChatPanel）仍然订阅整个 chat 状态，那就只是把一个 5,997 行文件变成六个文件、成本翻倍。**这条是 #1 与 #5 的验收条件，不是建议。**
2. **顺序不能反**：见 §8 末。
3. **不要强制「任何 desktop 改动都要同步 mobile」**：否则 desktop 全面停摆——mobile 根本不需要虚拟列表与窗口 authority（`VirtualRowList` / `windowAuthoritative` 在 mobile 侧 0 命中就是证据）。
4. **别再拿 churn 当提级理由**：§3.1 / §3.3 已否掉「全仓最热」与「缺陷热点」两条。chatStore 提级靠结构性证据；下一轮若看到「它是最热文件」，请回到 §3.1。
5. **`git log -- <path>` 会少报**：实测 chatStore 31 vs 真值 165（历史简化 + 路径迁移两重）。后续 churn 统计请用 §3 的口径，否则会得出相反的排名；跨 ADR-132 / ADR-133 搬迁的 Rust 文件必须拼接两段路径再比（搬迁 commit 只算一次）。
6. **红线的阈值别设成「报警」**：与 [runtime-turn-outcome-plan.md](docs/plan/zh/runtime-turn-outcome-plan.md) #3、[gateway-architecture-plan.md](docs/plan/zh/gateway-architecture-plan.md) §7.7 同一条教训——没有断言的阈值只会诱导把测试挪进别的文件凑数；阈值要配「生产行数」口径（否则 2,050 行的 `chatStore.test.ts` 之类会被误伤）。
7. **实测值与讨论数字不一致处**（一律以 §2 为准）：action 数 **112 → 55**（112 的口径把对象字面量算进去了）；测试行数 5,328 → **5,323**；「mobile 无同名 chatStore」→ **有，817 行**；「mobile 测试约 7 个」→ **74 个 / 12,954 行**（结论仍成立：纪律没跟过去）；「chatStore 全仓最热」→ **不是，ChatPanel.tsx 248 次更热**；「fix 占比高 = 缺陷热点」→ **不成立**（35.8%，与全仓基线持平、低于 Desktop 基线 43.5%）；组件巨石漏了 **ChatPanel.tsx 4,274**、FileEditorPanel 2,787、GroupChatPanel 2,599。
8. **`connectionStore` 的误认会传染**：若下一轮仍把它当「连接状态 store」，#3 的裁决会从错起点出发（它 36 行、是启动闸门）。真问题是 chatStore 握着连接三态机、同一条 `mqtt-status` 边有 4 个消费方（§5.4）。

---

## 10. 与现有文档的关系

| 文档 | 关系 |
|---|---|
| [docs/plan/zh/runtime-turn-outcome-plan.md](docs/plan/zh/runtime-turn-outcome-plan.md) | 议题·2 产物，同级同格式。#7 的单文件行数红线与它 R-3 的诉求同源，本文不重述 |
| [docs/plan/zh/gateway-architecture-plan.md](docs/plan/zh/gateway-architecture-plan.md) | 议题·3 产物。**#9 接它的 #1**（`cause`/`retryable`/`blame`）；§3.2 里 chatStore ↔ Runtime 会话循环的共变面，与它 §2.2 的 `adapter/http` 巨石化同构 |
| [docs/plan/zh/relay-saas-multi-tenant-plan.md](docs/plan/zh/relay-saas-multi-tenant-plan.md) | 多中继 SaaS 的排期依赖 Desktop 侧的失败契约（#9）：远端拓扑下「网关没起来 / 节点离线」必须能分开，否则工单无法归因 |
| [docs/plan/zh/chat-transcript-render-perf-plan.md](docs/plan/zh/chat-transcript-render-perf-plan.md) | `VirtualRowList` / `identityPatch` / `frameBudget` 的出处；§6 的纪律对照表就是它的传播范围，也是 #1 / #5 必须保住的东西 |
| [docs/plan/zh/runtime-layering-debt.md](docs/plan/zh/runtime-layering-debt.md) · [docs/plan/zh/gateway-layering-debt.md](docs/plan/zh/gateway-layering-debt.md) | Runtime 分层债仍开放；Gateway 已收口。本文不重述，#7 的阈值对两者同样适用 |
| [AGENTS.md:202](AGENTS.md#L202) | §5.1 的对象。「presentation/interaction only — no business logic, no state persistence」要变成红线（#7）才有约束力 |
| ADR-115 | `connectionStore` 是它的启动闸门（§5.4），不要与连接状态混为一谈 |
| ADR-087 D5.3 | [lib/api-error.ts](apps/acowork-desktop/src/lib/api-error.ts) 的出处；#9 在它旁边扩展 |
