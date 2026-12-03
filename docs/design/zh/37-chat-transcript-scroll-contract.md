# 聊天转录区滚动契约（Chat Transcript Scroll Contract）

> 版本：v1.0 | 更新日期：2026-12-03

---

## 1. 问题（实测事实）

会话切换/恢复时，产出物行（Deliverables）区域闪烁约 5 次；向上滚动几行后切走再切回，
记录会连续刷新并停在错误位置。探针日志（`[vml]` / `[deliv]` / `[sc]`）给出的证据：

| 观测 | 值 | 含义 |
|------|----|------|
| restore 期间 `blocks` | 6 → 60 → 81 → 115 → 142 → 170 | 转录区在恢复期成批增长 |
| 增长那一次 commit | `range=[0..17]` 而 `top=262`（旧值） | 可见窗口按**过期偏移**计算 |
| 下一帧 | `top=7558`、`range=[50..59]` | 底部 pin 才把偏移纠正过来 |
| `[deliv] unmount/mount` | 每批一次，共 5 次 | 产出物行掉出窗口后重挂载 |

根因不是"内容加载慢"，而是**契约选错**：使用 start-anchored 虚拟化器，再在外面用
三处手写 `scrollTop` 写入方（底部 pin、prepend 位移补偿、init-scroll rAF 重试）去纠正它。
每个写入方都比虚拟化器晚一个 commit，于是每批内容都会先提交一帧"窗口里没有尾部"的
DOM，再在下一帧补回来。

## 2. 契约（本次决定）

聊天转录区是**反向 feed**：输出追加在尾、历史前插在头、尾部条目还在流式增高。

| 选项 | 取值 | 理由 |
|------|------|------|
| `anchorTo` | `"end"`（恒定） | 稳定端是**尾**。前插不移动读者视线；尾部尺寸变化按 delta 吸收。与"是否跟随"无关。 |
| `followOnAppend` | `isExecuting` | 跟随是**输出行为**：只有执行中的会话才有输出。idle 会话的内容增长（翻页、折叠重建、迟到测量）绝不允许把读者拉到底部。 |
| `scrollEndThreshold` | `8px` | 转录区尾部有 1/3 视口留白，静止位置本身就是 DOM 末尾（距离 0）；几像素的测量噪声不能被读成"读者已离开底部"。 |
| 浏览器原生 `overflow-anchor` | **关闭**（`[overflow-anchor:none]`，见 §3） | 原生锚定在**不触发 React 渲染的帧里**改写 `scrollTop`，应用侧无法观测；与我们的端锚定互相纠正，差值即那几像素。两套补偿不能同时拥有同一个 viewport。 |

`isExecuting` 是既有唯一信号 `isProcessing(sessionStatus)`（`src/lib/types.ts`）——
与发送按钮、流式指示器同源，不引入第二个"忙"概念。

## 3. 分层

| 层 | 模块 | 职责 |
|----|------|------|
| 数据模型 | `transcriptScrollPolicy.ts` | 纯函数：`isExecuting → { anchorTo, followOnAppend, scrollEndThreshold }`，可脱离渲染断言。 |
| 中间件 | `VirtualMessageList` + `useScrollController` | 只声明 intent，滚动物理交给 virtual-core；**任何组件不得再写 `scrollTop`**。 |
| 中间件 | `transcriptViewportClass.ts` | 唯一一处声明"浏览器原生滚动锚定关闭"；三个转录视图（`ChatPanel` / `AgentChatView` / `GroupChatPanel`）只允许引用它，不得各自手写。 |
| 业务层 | `ChatPanel` | 只传 `isExecuting: sending`，不参与滚动数学。 |

## 4. 已落地变更

- 新增 `apps/acowork-desktop/src/components/chat/transcriptScrollPolicy.ts`（+ 单测 3 例）。
- `VirtualMessageList.tsx`：`useVirtualizer` 接入 `...transcriptScrollPolicy(sending)`；
  删除底部 pin（含 `pinToBottomRef` / `lastPinTopRef` / `pinDeadlineRef` 与提交期 layout effect）；
  `scrollToBottom()` 改为 `virtualizer.scrollToEnd({behavior:"auto"})`。
- `useScrollController.ts`：删除 prepend 位移补偿 effect；`liveUpdate` 自动跟随增加
  `isExecutingRef` 闸门；新增配置项 `isExecuting: boolean`。
- `ChatPanel.tsx`：传入 `isExecuting: sending`。
- 单测：新增 2 例（idle 会话三次增长不跟随、切换为执行中即刻跟随），既有 53 例回归通过。

第二批（残余几像素抖动）：

- 新增 `apps/acowork-desktop/src/components/chat/transcriptViewportClass.ts`
  （`TRANSCRIPT_VIEWPORT_ANCHOR_CLASS`），三个转录 viewport 改为引用它——此前
  exec / group 两处手抄 `[overflow-anchor:none]`，`ChatPanel` 漏写，而它正是锚定最重的那个。
- 新增守卫测试 `transcriptViewportClass.test.ts`（7 例）：token 取值；三个视图各自 import
  并施加到 `className`；三个视图不得重抄字面量。
- 删除全部临时探针（`[vml]` / `[vml-jump]` / `[deliv]` / `[sc]`）。

## 4.2 第三批：按轮次导航与 `/turns` 契约

恢复定位的正确单位不是"页"、不是"像素"、也不是"块"，而是**轮次**（一条用户消息
加上 agent 到下一次用户消息前的全部动作）。原因是前三者都会漂移：

| 单位 | 为什么不稳定 |
|------|--------------|
| 像素 | 字体、代码高亮、mermaid、图片、折叠状态都会改变高度 |
| 块索引 | 窗口按页重建，索引随之变化；一个 explore run 折成一块，块内位置丢失 |
| 消息偏移（页） | 用消息序号**猜**页 = 四舍五入到页边界，读者保存的块不在那一页里，于是停在更上方 |

于是数据源与显示逻辑分工（本轮定案）：

| 归属 | 内容 |
|------|------|
| **后端（`GET /sessions/{sid}/turns`，§5.2.2）** | 轮次序列本身：每轮的 `[start,end)` 原始坐标、导航键（该轮首个可见行的 id）、`turn_total` / `message_total`。`limit` 以**轮**计，一轮永远整轮返回；`tail=true` 锚到末尾；`rows=false` 只回跨度。 |
| **前端** | 全部显示策略：一页装几条（`pageTurnCount`，用观测到的 `renderedRatio` 折算 explore 折叠）、轨道只画 30 格并滑动窗口（`railWindow`）、点击未加载轮 = `offset=turnIndex&limit=n`、轨道高亮取自"可见块 → 原始行 → 轮"的反查（`dominantTurnIndex`，多数像素、平局归后轮）。 |

前端模块（按分层）：

| 层 | 模块 | 职责 |
|----|------|------|
| 数据模型 | `turnLedger.ts` | 纯数据：合并 `/turns` 响应（wire → model）、总量、行→轮反查、轨道 mark 生成、页大小策略、多数像素判轮。无 DOM、无 React。 |
| 数据模型 | `railWindow.ts` | 纯函数：轨道窗口在哪一段（全显示 / 居中锚点 / 停在尾部 / 两端夹紧）。 |
| 中间件 | `lib/turns-api.ts` | 传输：URL 构造（`offset=0` / `limit=0` / `tail` / `rows=false` 必须真实发出）与错误语义（非 2xx 是错误，不是空页）。 |
| 中间件 | `chatStore.loadTurnWindow` / `probeTurnTotal` | 复用一个导航槽（`loadSequence` + `abortController`）；跳轮是**替换**窗口而非合并——合并会留洞，而 offset/limit 游标描述的是连续窗口。 |
| 业务层 | `ChatPanel` | 保存快照 `(turnKey, turnIndex, turnTotal, firstVisibleBlockId, blockOffset)`；恢复先 `tail` 探针拿总数，`turnTotal` 相等即可直接信任索引，否则用 `turnKey` 校验；轮内位置由既有的 `scrollToBlockId(id, blockOffset)` 精确落位。 |

关键不变量：

1. **轨道长度 = 服务端的 `turn_total`**，绝不等于"已加载块的折轮数"——后者会随滚动
   位置变化（"刚启动只有几条短线，滚几下变多"）。
2. **未加载的轮仍是可点的地址**（`RailMark.loaded=false`，视觉略淡），点击即 `offset=k` 拉取。
3. **实时新增一轮要重新探针**：尾块变成用户消息时 `probeTurnTotal()` 一次，否则
   `turn_total` 少一格，读者正在看的那一轮没有高亮。
4. **跳轮失败（`key === null`）不是错误**：会话比轨道以为的短，收敛 `turn_total` 并释放 pin。

## 5. 替代方案（未采纳）

| 方案 | 结论 |
|------|------|
| react-virtuoso + `firstItemIndex` | 可行，但需同时维护两套虚拟化，且 prepend 记账仍是我们自己的代码。 |
| `@virtuoso.dev/message-list` | 逐条命中本问题（`prepend` / `items-change` / `auto-scroll-to-bottom`），但为**商业授权**且闭源。 |
| 自研 intent 状态机 | 仍是"把现在这套修好"，所有边界自测；先由库接管物理，再决定是否需要。 |

## 6. 回滚

单一提交即可回滚：删除 `transcriptScrollPolicy.ts`、恢复 pin 与 prepend 补偿、恢复
`liveUpdate` 单闸门。此步不涉及数据模型与协议，无迁移。

## 7. 未决问题

1. **残余 4px 抖动**：已定性并修复。日志证明不是我们的锚定算错——稳态每帧
   `top === sh − clientHeight`、`total` 到 16245 后不再变化；位移发生在**两次 render 之间**
   （`scrollTop` 被改但没有 React 渲染），唯一符合该特征的机制是浏览器原生 scroll anchoring。
   已按 §2 关闭，并由 `transcriptViewportClass.test.ts` 守住。
2. **产出物行 id 不稳定**：`deriveDeliverables` 以 `turn[0].id` 为锚，fold 合并会使其从
   `block-…` 变为 `msg-…`，违反"稳定 key"前提，需按 turn 的首条 **message** id 生成。
3. **恢复状态机（下一步）**：`loading → placing → settled` 单一仲裁者；`placing` 期间关闭
   4 个分页入口；锚点定位失败**不再** fallback 到底部。