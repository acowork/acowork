# 设计文档 39：Visual 托管应用实时投影（跨机 · 多 Desktop · Gateway 权威）

**版本**：1.1（2026-12-21；明确 WordCraft / DeckCraft / GridCraft 等同契约，不仅矢量/设计稿）
**状态**：草案（待实现）
**前置**：[设计文档 34](./34-hosted-application-framework.md) · [ADR-116](../../adr/zh/ADR-116-hosted-application-framework.md) · [设计文档 35](./35-hosted-app-dual-canvas.md) · [ADR-121](../../adr/zh/ADR-121-hosted-app-dual-canvas.md) · [设计文档 24](./24-cloud-relay-remote-access.md)
**English counterpart**：[Design Doc 39](../en/39-visual-app-live-canvas.md)

> 中文文档为 source of truth，英文 counterpart 按约定同 commit 维护。
>
> 本文在文档 35 / ADR-121「产物 = 工作区文件」之上，补上 **Agent 编辑时前端要有最强实时感** 的契约。文档 35 里「MCP 不 attach 预览 / 保存后再跟」视为**设计负债**，由本文修正；进程托管、反代、ticket、catalog 仍以文档 34 为准。
>
> 标题里的「画布」泛指 **visual 类托管应用里打开的那份稿**（设计稿、矢量图、文档、幻灯片、表格等），不是平台白板。

---

## 1. 定位

用户在 Desktop 上打开某 Bot 工作区里、由 **visual 托管应用**认领的文件预览时，Agent 通过该应用 MCP 改这份文件，**所有已打开该 path 的前端应几乎实时看到变更**——体验对齐原生 Craft「挂开窗：每一刀工具都上屏」，而不是「等 `save_file` 再整档重载」。

适用范围（同一套 DocSession + LiveHub 契约，不按品类拆第二套协议）：

| 应用 | 典型产物 | Agent 改什么时 Desktop 要跟上 |
|---|---|---|
| **VectorCraft** | `.vectorcraft` / svg 等 | 画路径、改图形 |
| **FigCraft** | `.figcraft` | 搭界面、改图层 |
| **WordCraft** | `.docx` 等 | 改正文、样式、结构 |
| **DeckCraft** | `.pptx` / `.deckcraft` 等 | 改幻灯片、版式 |
| **GridCraft** | `.xlsx` 等 | 改单元格、表结构 |
| 其他 `ui.canvas.kind = visual`（如 PdfCraft / LightCraft） | 其 `extensions` | 同契约跟进 |

| 决策项 | 取值 |
|--------|------|
| 目标体验 | **最强实时感**：MCP 写工具成功 → 已订阅客户端尽快上屏（优先增量，允许降级整档） |
| 能力归属 | **三方 visual 应用**（上表）；平台不做通用白板 / tldraw |
| 进程位置 | 应用进程装在 **Gateway 机**（`*-acowork`）；Desktop **不**跑该引擎 |
| Desktop 职责 | **安排**：开/关预览 iframe、喂首包字节、主题/locale；经 Gateway 反代连 live |
| 拓扑 | **跨机为常态**（Desktop ≠ Gateway）；同机只是特例 |
| 多客户端 | **同一后端** + **多 Desktop / 多窗口** 可同时打开同一文件；全部是投影，不是多份 MCP 权威 |
| 磁盘 | 工作区文件仍是持久化权威；live 会话是运行时投影；按策略落盘 |

**不做（本设计非目标 / 一期不做）：**

- 平台级通用画布、聊天转录内嵌活 WASM（仍遵守窗口化行约束）
- 人↔人多端共编 CRDT（一期以 **Agent 改、人看** 为主；人本地改与扇出冲突策略见 §7）
- 把 MCP 挂到「某一个」iframe 当唯一引擎（多客户端下会丢端）
- Desktop ↔ app 本机 `127.0.0.1` control / `--attach` 当主路径
- Mobile 一期（契约预留，实现可后置）
- DOC/PM 等 `kind = library` 应用（产物在应用库，不走本文件 path 契约；另案）

---

## 2. 与文档 35 / ADR-121 的关系

| 文档 35 / ADR-121 | 本文 |
|---|---|
| 产物主键 = `(instance, workspace, rel_path)` | **保持** |
| MCP 改工作区文件；预览读该 path | **保持**；live 是该 path 上的运行时投影 |
| 「MCP 默认不 attach 用户左侧 iframe」 | **收窄**：禁止把 **用户自己的无关稿** 登记成 Agent 后端；**允许且要求** Agent 正在改的 path 的预览（含文档/表格/幻灯片）订阅 live |
| 「保存后再跟 / 预览不是引擎副本」 | **废止为默认体验**：有订阅者时，MCP 打 **Gateway 侧 DocSession**，再扇出；无订阅者时可仅 Session + 落盘 |
| 聊天卡片不挂活 iframe | **保持**；实时面仍在编辑器栏 / 应用导航预览（Word/Deck/Grid 与设计类相同） |
| Gateway 零应用业务 | **保持**：Gateway 只反代 `/mcp`、`/ui/*`、**新增 live 通道**；不解析画布语义 |

若 ADR-121 正文与本文冲突，以实现与验收为准，并另开 ADR 修订记录（本文落地时一并改）。

---

## 3. 架构

### 3.1 总图

```
[ Desktop A ]                    [ Desktop B ]              [ Gateway 机 ]
 预览 iframe                       预览 iframe                {app}-acowork
 (WASM 投影)                       (WASM 投影)                （vector/word/deck/grid/fig…）
      │                                 │                    ┌──────────────────────────┐
      │  WSS 经 Gateway 反代            │                    │ DocSession(path) 权威引擎 │
      └────────────┬────────────────────┘                    │ LiveHub：path → 订阅者[]  │
                   │                                         │ POST /mcp → 只改 Session  │
                   ▼                                         └────────────┬─────────────┘
         /api/apps/{id}/live/...  ◄──────── 扇出 control/补丁/快照 ────────┘
                   ▲
                   │
            Bot → Runtime → Gateway 反代 POST /api/apps/{id}/mcp
```

### 3.2 权威与投影

| 层 | 角色 |
|---|---|
| **DocSession** | 每 `(workspace_root 规范化, rel_path)`（或等价键）一份；MCP 写工具只作用于此 |
| **LiveHub** | 该 path 下全部 WebSocket（或等价长连接）订阅者；写成功后 **fan-out** |
| **iframe WASM** | 投影：收补丁/快照后更新本地视图；**不是** MCP 的唯一后端 |
| **工作区文件** | 持久化：按策略 `save_file`；崩溃恢复、无订阅者时的权威仍靠磁盘 |

### 3.3 为何不能 Attach 单 iframe

多 Desktop / 多窗口打开同一 path 时：

- Attach 客户端 A → 只有 A 实时，B/C 落后或冲突。
- 正确做法：**后端一份 DocSession**，N 个前端全是订阅者。

无任何订阅者时：MCP 仍打 DocSession（Headless 同源），Agent 可继续工作；首个预览连上后 snapshot 对齐再收增量。

---

## 4. 通道与协议要点

### 4.1 路径（经 Gateway 反代）

与文档 34 一致，应用进程暴露、Gateway 挂到 `/api/apps/{app_id}/`：

| 应用进程 | Gateway | 用途 |
|---|---|---|
| `POST /mcp` | `POST /api/apps/{id}/mcp` | 既有 MCP（streamable-http） |
| `GET /ui/*` | `GET /api/apps/{id}/ui/*` | 静态 UI + bridge |
| **`GET`/`WS` live**（名可实现期敲定，如 `/live`） | **`/api/apps/{id}/live`** | 订阅 / 扇出；**必须**走与 UI 同一可达性（含跨机 relay） |

Live **不得**要求 Desktop 直连 Gateway 机上的 app 端口。

### 4.2 订阅

客户端在预览打开且 `?control=1`（或应用等价开关）就绪、并已持有当前文档身份后：

1. 建立到 `/api/apps/{id}/live` 的连接（鉴权对齐文档 34：app session ticket / 既有壳凭证）。
2. 发送 `subscribe`：至少含 `workspace` 坐标（与 MCP 的 workspace 根可对上）+ `rel_path`（及实现需要的 `revision`）。
3. 服务端回 `snapshot`（或等价「全量对齐」）后开始推 `patch` / control 批。
4. 关页 / 换文件：`unsubscribe` 或断连；LiveHub 摘掉该订阅者。

同一 Desktop 多窗口开同一 path = 多条订阅，各自收扇出。

### 4.3 扇出内容（实时感优先级）

| 优先级 | 形态 | 说明 |
|---|---|---|
| P0 目标 | **增量**：control 方法批 / 引擎 ops，客户端 `window.<app>.request` 同类 API 应用 | 最强实时、少闪屏 |
| P1 降级 | **整档快照**字节 + 客户端 reload/`openFile` | 实现快、多端一致；可闪一下 |
| 伴随 | 可选 `screenshot` / `.preview.png` 更新聊天卡片缩略图 | 不替代画布实时 |

一期允许先 P1 打通多端一致，但验收须留下 P0 的接口位；产品目标仍是 P0。

### 4.4 MCP 与 Session

- `tools/call` 写工具：在对应 DocSession 上执行（复用上游 Headless/`Backend` 能力），成功后再 fan-out。
- 读工具：读 Session（与磁盘不一致时以 Session 为准，直至落盘策略执行）。
- `open_file` / `save_file`：打开或创建 Session；`save_file` 把 Session 写回工作区（路径仍受 `X-MCP-Workspace-Root` 约束）。
- 无 Session 且无文件：按现有工具语义报错，不落到进程 data_dir。

### 4.5 Desktop「安排」

- 打开 visual 预览（自动或手动）即应建立 live 订阅（失败则降级为只读打开文件字节，并可见提示）。
- Agent 开始写某 path 时：宜自动打开/置前该 path 预览（沿用或加强文档 35 的 auto-open），以便尽早有订阅者。
- Desktop **不**解释画布 ops；只保证 iframe 与 Gateway live 可达。

---

## 5. 身份、隔离与安全

1. **路径隔离**：订阅与 MCP 一律限制在调用方 Agent 的 workspace 根内（与现 acowork adapter 一致）。
2. **谁可订阅**：已登录用户 + 对该 Agent/workspace 已有预览权的 Desktop 会话；ticket 绑定 `app_id`，防跨应用重放（文档 34）。
3. **扇出范围**：仅订阅了 **同一 path 键** 的连接；不得把 A 的稿推到 B 的订阅。
4. **跨机**：live 与 `/ui/` 同入口、同 TLS/relay 假设；不新增「Desktop 旁路连 app 端口」。
5. **Agent 在场（可选）**：可对订阅者推 presence（名称/色/最近改动层），对齐原生 Craft 开窗体验；一期可不做。

---

## 6. 应用范围与落地顺序

契约对所有 `ui.canvas.kind = visual` 且走工作区 path 的应用 **相同**。实现按仓推进，不另发明「文档专用实时协议」。

| 应用 | 建议顺序 | 说明 |
|---|---|---|
| **VectorCraft**（`vectorcraft-acowork`） | M1 打样 | DocSession + LiveHub + MCP→Session + Desktop 订阅；扇出可先整档 |
| **WordCraft** | M1 后紧跟或并行 | Agent 改 docx 时，已开预览的 Desktop **几乎实时**跟上；验证「文档类」与「绘图类」同契约 |
| **DeckCraft** / **GridCraft** | 同构复制 | 幻灯片 / 表格；验收与 WordCraft 同形 |
| **FigCraft** | 同构 | 设计稿；可与 VectorCraft 共用模式库 |
| PdfCraft / LightCraft 等 | 跟进 | 仍按 `extensions` 认领 path |

### 6.1 改哪里（落地边界）

| 位置 | 改什么 | 不改什么 |
|---|---|---|
| **三方仓 `apps/*-acowork`（主战场）** | DocSession、LiveHub、`POST /mcp` 改打 Session、`/live`、注入 UI bridge（subscribe / 收扇出 / 调 `window.<app>`） | — |
| **ACowork Gateway** | 通用 WS/live **反代**（按 `app_id`） | 不解析画布/文档语义 |
| **ACowork Desktop** | 安排：开预览、保证 `?control`、连 live、失败降级提示 | 不实现引擎、不扇出业务 |
| **三方原生桌面主程序 / 开窗 attach** | **默认不改** | 原生 `--attach` / Launcher agents 通道保持原样 |
| **上游 `crates/engine`、`crates/mcp`、web `index.html`** | **尽量不改**；P0 增量若缺钩子，允许 **最小** control API 扩展，PR 标明 | 不为 ACowork fork 一整棵引擎 |

一句话：**托管实时 = acowork 适配进程 + bridge + 平台反代/安排**；不是把原生 Craft 开窗 MCP 搬进 ACowork。

Glue 优先落在各仓 `apps/*-acowork`；上游尽量不改；若增量 ops 必须碰 web control API，允许在 adapter bridge 与最小上游钩子上扩展，并在实现 PR 标明。

Gateway：为 live 增加反代（WS 升级），**按 `app_id` 通用**，不为每个 Craft 特判消息体；**不**解析画布/文档语义。

---

## 7. 冲突与人改（一期策略）

| 场景 | 一期策略 |
|---|---|
| 仅 Agent 写，多人看 | 正常扇出（设计稿 / 文档 / 幻灯片 / 表格相同） |
| 人在某预览里本地改，同时 Agent 写 | **Agent Session 赢**：下一拍扇出覆盖本地未保存投影；或该端短暂标「已与 Agent 不同步」后强制对齐。不做 OT |
| 两端都是人在改同一 path | 非目标；提示以工作区文件 / 后者保存为准 |
| 预览脏缓冲 vs 磁盘 | 用户显式 Save 仍走既有 `saveFile` → 工作区；与 Session 合流规则实现期钉死（建议：用户 Save 写入磁盘并 `reload` Session，或 Save 即提交到 Session 再落盘） |

二期若要人↔人共编，另开设计（collab / CRDT），不阻塞本文。

---

## 8. 失败与降级

| 情况 | 行为 |
|---|---|
| Live 连不上 / 鉴权失败 | 预览仍可 `openFile` 静态字节；MCP 打 DocSession；无扇出；UI 提示非实时 |
| 订阅中途断线 | 自动重连 + snapshot 对齐；对齐前可显示 stale |
| Fan-out 部分失败 | 不影响 MCP 工具成功回包；失败客户端重连拉 snapshot |
| 进程重启 | Session 丢；从工作区文件恢复；客户端重订后 snapshot |
| 无订阅者 | MCP 照常；不扇出；按策略落盘 |

---

## 9. 验收

对 **每一种** 已接入的 visual 应用分别过清单（至少 VectorCraft + WordCraft；Deck/Grid/Fig 可复制）：

1. **跨机**：Desktop 与 Gateway 不同机；打开该应用认领的 workspace 文件预览后，Agent 连续写工具，**无需用户手动刷新**，预览几乎实时变化（绘图：路径/节点；文档：段落/内容；幻灯片：页/对象；表格：单元格）。
2. **多 Desktop**：两台 Desktop（或同机两窗口）打开同一 workspace path；Agent 一刀，**两端都**更新。
3. **无预览**：关掉所有预览后 Agent 仍能 MCP 成功；再开预览能看到已落盘或 Session 对齐后的结果。
4. **隔离**：订阅 path A 收不到 path B 的扇出；越界 path 拒绝；Word 的订阅收不到同 workspace 下 xlsx 的扇出。
5. **反代**：抓包可见 live 走 `/api/apps/{id}/...`，无 Desktop→app 端口直连。

---

## 10. 实现分期建议

| 阶段 | 内容 |
|---|---|
| M1 | **VectorCraft** 打样：MCP 写后自动 save + LiveHub；**SSE** `/live` 整档扇出（P1；跨机走既有 HTTP 反代，WS 后置）；Gateway `/api/apps/{id}/live`；Desktop/bridge 订阅 |
| M1b | **WordCraft** 同契约接入（证明文档类与绘图类同一套）；验收 §9 |
| M2 | **DeckCraft** / **GridCraft** 同构；扇出升 **增量**（P0）按应用能力逐步开；断线重连与 revision；自动打开预览加强 |
| M3 | **FigCraft** 及剩余 visual；可选 presence；缩略图与 live 解耦 |
| M4 | ADR-121 / 文档 35 修订条款合入；人改合流若有产品结论再开单 |

---

## 11. 明确废止的默认假设

实现与评审时以下假设 **不再**作为默认：

1. 「托管 visual = 永远 Headless，前端只是存盘后的只读投影。」（含 Word/Deck/Grid）
2. 「实时 = 自动更勤地 `save_file`。」
3. 「挂某一个 iframe = 多客户端方案。」
4. 「Desktop 与 Gateway 同机才能 live。」
5. 「只有画图类要实时；改文档可以等保存。」——**否**，同一契约。

---

## 12. 开放问题（实现前钉死）

1. Live 路径精确 URL 与帧格式（JSON 行 vs 二进制；是否复用 control-protocol 方法名）。
2. DocSession 键：仅 `canonical(workspace_root)+rel_path`，是否还要 `actor/instance_id`。
3. 落盘节奏：每刀工具 / 防抖 / 回合结束 / 仅显式 `save_file`。
4. 用户左侧「自己的画布」打开**同一** Bot 文件时，是否默认也订阅同一 LiveHub（建议：**是**，否则「多开」定义不完整）。
5. 是否一期就做 P0 增量，或 M1 先 P1 通验收再升。
