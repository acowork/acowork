# 右侧工作区文件树「无意义闪烁」根因分析与优化方案

状态：分析完成，未改代码。范围：Desktop 右侧 workspace 面板（file tree）。

## 1. 现象

agent 写文件时，右侧文件树的目录与文件整体消失一下再重建（闪一下），
但目录里没有任何名字/结构变化——内容修改在树上完全不可见，所以这次刷新
对用户是纯噪声。附带副作用：闪烁期间滚动容器被卸载，树的滚动位置回到顶部。

## 2. 数据链路（谁在触发刷新）

```
Runtime PollWatcher(500ms)  →  fs_watcher.rs 500ms 聚合窗口
   → MQTT acowork/agents/{id}/workspaces/{wid}/fs-changed
   → Tauri 事件 acowork:workspace-fs-changed        (commands/chat_mqtt.rs)
   → apps/acowork-desktop/src/lib/workspaceFsEvents.ts::handleFsChanged
       ├─ gitStore.notifyFsChanged          (仅 git 组展开时，不清空数据)
       ├─ refreshTreesForChanges(ev)        ← 闪烁根因
       └─ handleEditorConflicts(ev)         (编辑器 tab，与树无关)
```

关键点：

- 事件是按路径带 `kind` 的（`created` / `modified` / `deleted` / `unspecified`，
  见 `core/acowork-runtime/src/workspace/fs_watcher.rs` 聚合规则）。
- 但 `refreshTreesForChanges`（workspaceFsEvents.ts:384）**完全不看 kind**：
  把每条变更路径的父目录放进集合，然后对这个父目录做一次「权威刷新」。
- 根级文件（agent 最常写的 README / 输出文件）的父目录就是 `""`，而
  `lib/workspaceFsWatch.ts::deriveWatchGroups` 规定：只要右侧面板可见，
  workspace 根目录**永远在监听集里**。所以 agent 运行时基本每 1s 就会命中一次
  根目录刷新。
- 单个父目录的刷新已按 600ms 去抖合并（`FS_REFRESH_DEBOUNCE_MS`），去抖不是问题。

## 3. 闪烁是怎么产生的（清空 → 重建）

`refreshTreesForChanges` → `fileTreeStore.refresh()`（fileTreeStore.ts:126）：

1. `cache.invalidate(k === key)` —— **先删除缓存项**，并向订阅者广播 `idle`；
   `fileTreeStore` 的镜像层对 `idle` 是 `delete nodes[key]`（fileTreeStore.ts:97）。
2. `cache.fetch()` → `doFetch()` → 先 `setNode(loading)`，再等网络，最后 `ready`。

`FileTree.tsx` 侧：`flatNodes` 由 `treeNodes` 推导，根节点没了 → `flatNodes === []`
→ 命中 `flatNodes.length === 0 && !rootEntries` 分支 → 整棵树被替换成
`Loading...`（FileTree.tsx:529-590），滚动容器（OverlayScrollbar）在这期间被卸载。

于是每次内容修改都是：**清空全部行 → 转圈 → 重建全部行 + 滚动位置归零**。
虽然本地 HTTP 只要几毫秒，但这个「空 → 满」的两帧肉眼可见。

注意：`treeCache` 里**已经有**正确的原语——`doBackgroundFetch`（SWR 后台重校验）
不进入 `loading`、失败时保留旧数据（treeCache.ts:250+）。fs 事件路径没有用它，
而是走了会清空的 `refresh()`。

## 4. 为什么这次刷新对用户「确实不可见」

- 树行只渲染 `entry.name` + `entry.type`（图标）；`FileTreeNode.tsx` 全文没有用到
  `size` / `mtime` / `modified`，也没有 git 装饰。
- 所以文件内容修改 → 后端返回的 JSON 里只有 `size`/`modified` 变了，
  名字集合与顺序完全一致 → 可见签名不变。

## 5. 优化方案（三层，从最省到最细）

### A. 缓存层：可见签名不变就不通知（治本，改一处）

`stores/fileTree/treeCache.ts` 在写入新 `ready` 节点前做一次「可见签名」比较：

```
signature(entries) = entries.map(e => e.name + "\u0000" + e.type).join("\u0001")
```

签名相同 → 复用旧 `entries` 数组（保持引用身份）且**跳过 listener 广播**
（只更新缓存里的 `fetchedAt`，让 SWR 继续工作）。签名不同 → 正常 `setNode`。

收益：
- 所有刷新路径（fs 事件、保存后刷新、重连全量 re-sync）一次性都免疫闪烁；
- 同时满足仓库既有约定「Identity-preserving store updates」（AGENTS.md）——
  内容没变的写路径不产生新对象身份，`FileTree` 连 re-render 都不会发生；
- 不需要任何业务层判断，属于数据层职责，符合分层。

### B. 触发层：结构变更也用后台重校验，不再清空

`treeCache` 增加 `revalidate(key, fetcher)`：无条件走 `doBackgroundFetch`
（绕过 TTL，但**不进入 `loading`**）。`fileTreeStore` 同步暴露一个
`refresh(..., { background: true })` 或独立的 `revalidate()` 方法。

`workspaceFsEvents.ts::fireRefresh` 与 `workspaceFileSave.ts:267/281` 改用它：
真正的增/删/改名也会「旧行先留着，新结果到了原地打补丁」（行 key 是
`node.relPath`，React 复用 DOM，只有增删的行才变）。
`refresh()`（前景、会清空）保留给「首次加载」和用户手动 Retry。

> 注意：reconnect 的全量 re-sync（workspaceFsEvents.ts:583）现在先
> `invalidate(agentId)` 再 `refresh("")`，等于强制闪一次。可以改成同 agent 直接
> revalidate 根节点——但那条路径是「断线期间可能变了什么」的兜底，
> 频率极低，可以留待 A 生效后观察。

### C. 事件层：只认「结构变更」，且只认可见目录

对右侧目录树而言，**只有增 / 删 / 改名**会改变用户看到的东西；内容修改
（`modified`）在树上永远不可见，不该产生任何树请求。线上协议没有 rename 类型
（`fs_watcher.rs`：PollWatcher 无 inode 配对，改名退化为 `Deleted(old) +
Created(new)`），所以判定就是：

```
kind ∈ {created, deleted, unspecified}  → 需要刷新
kind === modified                       → 树完全不处理（只走编辑器冲突逻辑）
```

「只刷可见目录」现有代码已经有一部分：`refreshTreesForChanges` 只对
`treeCache` 里存在（`isReadyNode`）的父目录发请求，而折叠的目录不在
`workspaceFsWatch.deriveWatchGroups` 的监听集里（只监听根 + 展开目录 + 打开的
文件），所以折叠目录根本收不到事件 —— 这一层不用改。

### D. 展开折叠目录时必须自己补一次

因为折叠目录不在监听集里，它一旦被折叠，期间发生的增删改就永远不会有事件。
所以「展开」是唯一的正确性入口，必须分两种情况（`FileTree.tsx::handleToggle`
现在只处理了第一种）：

| 展开时缓存状态 | 动作 |
|---|---|
| 无数据（`idle` / 未 fetch 过 / `error`） | 前景 `fetch()` —— 数据必须重新加载，保证实时 |
| 有数据（`ready` / `stale`，哪怕只隔 1 秒） | 静默 `revalidate()` —— 后台重拉，旧行先留着，结果到了原地打补丁 |

现在的实现是 `if (!isReadyNode(...)) fetchTree(...)`，命中缓存就什么都不做 ——
一个折叠了 10 分钟的目录展开后显示的是 10 分钟前的列表，这是必须补的洞。
（不能直接把 `fetch()` 用在第二种情况：它在 `freshMs` 30s 内会短路，
`30s~5min` 才后台重校验，超过 5min 又会走清空的 `doFetch`。）

## 5.1 最终规则（数据 / UI 分离）

> **数据无条件更新，UI 有条件更新。**
> 条件 = 该目录当前可见 **且** 变更是增/删/改名。

- 数据层（`treeCache`）：任何一次 fetch / revalidate 的结果都写进缓存，不问条件。
- UI 层（`fileTreeStore.nodes` 镜像 → React）：只有「可见签名」
  `entries.map(e => e.name + type)` 变了才广播。签名不变 → 只更新缓存里的
  `fetchedAt`，不通知订阅者，`FileTree` 连 re-render 都不发生。
  这一步同时覆盖「后端返回了但用户看不出区别」的所有残留抖动（例如 reconnect
  全量 re-sync、保存后刷新）。

## 5.2 落地清单（4 处，都很小）

1. `stores/fileTree/treeCache.ts`
   - `setNode` 增加可见签名比对：ready/stale → ready/stale 且签名相同 ⇒ 写缓存、
     不广播（`fetchedAt` 仍然刷新，SWR 不受影响）。
   - 新增 `revalidate(key, fetcher)`：无条件走已有的 `doBackgroundFetch`
     （绕过 TTL，不进入 `loading`，失败保留旧数据）。
2. `stores/fileTree/fileTreeStore.ts`
   - `refresh()` 的实现改成 revalidate 语义（见 §5.4），8 处 mutation 调用点无需改动；
     "data 无条件更新"的入口即 `refresh`，首次加载 / 手动 Retry 走 `fetch()`。
3. `lib/workspaceFsEvents.ts`
   - `refreshTreesForChanges`：先按 kind 过滤（只留 created/deleted/unspecified），
     再按现有 `isReadyNode` 过滤可见父目录，然后 `revalidate()` 而不是 `refresh()`。
4. `components/workspace/FileTree/FileTree.tsx::handleToggle`
   - 展开时无条件刷新：无数据 → `fetchTree`；有数据 → `revalidate`。

## 5.3 验证（留一个能跑的检查）

- `stores/fileTree/treeCache.test.ts`：同一目录 entries 只有 `size`/`modified`
  变化 ⇒ revalidate 后 `entries` 引用不变、listener 0 次通知；名字增删 ⇒ 1 次通知
  且 entries 更新；`revalidate` 全程不产生 `loading` 节点。
- `lib/workspaceFsEvents.test.ts`：纯 `modified` 事件对已缓存父目录**不发请求**；
  `created` / `deleted` 才发，且不发 `loading` 态（旧 entries 一直在）。

## 5.4 修正：rename 有两条路（一条走 UI，一条走事件流）

右键菜单确实有 Rename（`FileTree/FileTreeNode` → `WorkspaceExplorer.handleRename`）。
之前说「没有 rename」指的是 **MQTT fs-changed 事件流**里没有 rename 类型
（`FsChangeKind` 只有 UNSPECIFIED / CREATED / MODIFIED / DELETED，PollWatcher
无 inode 配对）。所以用户的「增删改名三个操作」在实现上落在两条路上：

| 路径 | 谁触发 | 到达前端的形态 | 处理点 |
|---|---|---|---|
| UI 主动 改名/移动/删除/新建/粘贴 | 用户在树上操作 | mutation 的返回值，**不依赖** fs 事件 | `WorkspaceExplorer` 里 8 处 `refreshTree(...)` |
| agent 或外部进程 `mv` / `rm` / `cp` | Runtime watcher | `deleted(old)` + `created(new)` | `refreshTreesForChanges` 的 kind 过滤 |

第二条已由 §5 C 的过滤覆盖（deleted / created 都保留）。第一条现在的问题：8 个
调用点都走 `useFileTreeStore.refresh` —— 也就是**全部会清空闪一下**（改名后父目录
必然要重排一次，可见签名真的变了，但不应以「清空 + 转圈」的方式变）。

### 由此得到更省的做法：改 store 一处，不动 8 个调用点

不要把 `refresh()` 留给「首次加载」，而是**直接把它的实现换成 revalidate 语义**：

```
refresh(agentId, workspaceId, relPath)
  = 强制后台重拉：绕过 freshMs/staleMs 短路，不进入 loading，不清空旧 entries
```

它仍然满足这些调用点的原始需求（「绕过 SWR 拿服务端权威结果」—— 正是 ea819127
之后必须用 refresh 而不是 fetch 的原因），只是不再先把节点删掉。于是：

- 8 处 mutation 调用点 **一行都不用改**；
- 失败时：缓存里的旧条目保留（UI 不白），但返回 `{kind:"error"}` 给调用方，
  现有的「Renamed to X, but the tree refresh failed」toast 继续有效；
- 真·前景加载只剩一种情况：FileTree 挂载 / 目录首次展开（无数据），走 `fetch()`。
## 6. 落地顺序

1. treeCache：签名比对 + （+ 单测）—— 闪烁在数据层被掐掉。
2. `fileTreeStore.refresh` 换成 revalidate 语义 —— 8 处 mutation 调用点全部免费修好。
3. `workspaceFsEvents` 的 kind 过滤（只留 created/deleted）。
4. `handleToggle` 展开即刷新。

顺带留一个 `ponytail:` 注释：签名只比较 `name + type`，不含 order-insensitive
的排序归一化 —— 后端若有一天打乱返回顺序会触发一次多余重渲染，但不会错。

## 7. Mobile 端

不受影响。`apps/acowork-mobile/src` 里没有 FileTree / WorkspaceExplorer，
也没有 `workspaceFsEvents`（无 `acowork:workspace-fs-changed` 监听），
移动端是 IM 式聊天 + docs/projects/settings 屏，不渲染工作区目录树。
## 8. 实施记录（已完成）

| 文件 | 改动 |
|---|---|
| `stores/fileTree/treeCache.ts` | `setNode` 加可见签名（name+type）比对：签名不变则复用旧 `entries` 且不广播；新增 `revalidate()`（强制后台重拉，不 `loading`、不清空）；`doBackgroundFetch` 改为返回 Promise，失败时把 `error` 交回调用方（缓存仍保留旧数据） |
| `stores/fileTree/fileTreeStore.ts` | `refresh()` 改为 `cache.revalidate()` 语义；`__seedTreeNode` 同步写镜像（签名相同会静默，测试需要） |
| `lib/workspaceFsEvents.ts` | `refreshTreesForChanges` 过滤 `kind === "modified"` |
| `components/workspace/FileTree/FileTree.tsx` | `handleToggle`：展开时无数据 → `fetch`，有数据 → `refresh`（等价旧实现「命中缓存就不管」的洞） |

验证：
- `stores/fileTree/treeCache.test.ts` 新增 4 条（revalidate 不产生 `loading`；签名不变不通知且 entries 引用不变；名单变化通知 1 次；失败保留旧数据并返回 error）。
- `lib/workspaceFsEvents.test.ts` 新增 1 条：纯 `modified` 事件产生 **0** 次 tree 请求。
- `npx tsc --noEmit` 干净；`stores/fileTree / lib / components/workspace` 共 1205 条测试全绿。
- 全量 `npx vitest run` 只有 `src/components/common/overlayScrollCoverage.test.ts` 红，泄漏点是
  `src/views/pm/workflow/WorkflowRunView.tsx:172`，与本次改动无关（HEAD 既有）。

未做（留给后续，需要时再动）：reconnect/wake 全量 re-sync 仍先 `invalidate(agentId)`，
那一次会闪（频率极低，且此刻"数据确实未知"）。## 9. 自评审（分层 / 规范）

### 合规

- **分层**：`stores/fileTree/treeCache.ts`（数据模型，零 React/zustand 依赖）→
  `stores/fileTree/fileTreeStore.ts`（中间件适配）→ `lib/workspaceFsEvents.ts`
  （事件桥，中间件）→ `components/workspace/FileTree/FileTree.tsx`（业务/UI）。
  新增依赖方向全部向内，没有反向 import，没有新增 npm 依赖，没有新文件
  （除本文档）。
- **过滤放在桥接层而不是 Runtime 是对的**：同一条 `fs-changed` 流还喂
  `handleEditorConflicts`（编辑器外部改动冲突 UX）和 `gitStore.notifyFsChanged`，
  它们**必须**继续收到 `modified`。在上游裁掉会连带弄坏这两个功能。
- **可见签名放缓存层符合既有约定**：AGENTS.md 的
  「Identity-preserving store updates」就是要求「内容没变的写路径不产生新对象身份」，
  这是 store 的职责，不是某个组件的职责。
- 无 `core/` 改动 → 不触发 `dev/ci.sh` 的 gateway-fs / memory 红线；未触碰 `.bot` 包。

### 评审中发现并已修正的问题

1. 一开始为了让测试通过，让 **生产代码** `__seedTreeNode` 直接写 zustand 镜像 ——
   测试脚手架污染业务层。已回退：镜像写入搬进 `lib/workspaceFsEvents.test.ts`
   的本地 `seedTreeNode` helper。
2. 两处注释与新的非清空语义矛盾（`WorkspaceExplorer` 的删除注释、
   `workspaceFsEvents` 模块头对 tree 刷新的描述）—— 注释即架构文档，已同步更新。

### 保留的取舍（已知天花板）

| 取舍 | 代价 | 升级路径 |
|---|---|---|
| `refresh` 名字不变、语义变成「不清空」 | 未来读者可能按旧语义理解 | 改名为 `revalidate`，动 10 个调用点；现在 docstring 已写死语义 |
| 缓存层知道「UI 只渲染 name+type」 | 数据层带了一点表现层事实 | 行里哪天开始渲染 `size`/`mtime`，`visibleSignature` 必须同步扩 —— 注释已钉住 |
| `revalidate` 的前摄逻辑与 `doFetch` 重复 | 两条「背景让位前景」的规则 | 合并成一个函数是更大的重构，收益不抵风险 |
| `FileTree.handleToggle` 的三行分支无单测 | 组件没有现成 render 测试（虚拟化 + 多 store） | 缓存层 / 事件层各有锁，分支靠 tsc + 手测；要补就得先搭 FileTree 渲染 harness |
| reconnect 全量 re-sync 仍 `invalidate(agentId)` | 那一次会闪 | 频率极低，且此刻「数据确实未知」；等真被抱怨再改 |

### 另外

跑全量测试时 `src/components/common/overlayScrollCoverage.test.ts` 红，
泄漏点在 `src/views/pm/workflow/WorkflowRunView.tsx:172` —— HEAD 既有，与本次改动无关。