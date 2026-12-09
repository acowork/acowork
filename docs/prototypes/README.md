# 原型（Prototypes）

单文件交互设计稿，无构建依赖，浏览器直接打开。原型**不是**产品代码，只用于在
动手前把布局和交互意图对齐；确认后再落成 `apps/acowork-desktop` 下的组件。

```bash
# Windows
start docs/prototypes/pm-list-view.html
start docs/prototypes/pm-workflow.html
start docs/prototypes/mobile-im-v1.html
start docs/prototypes/chat-multi-card-workspace.html
```

---

## 0. PM 工作流（ComfyUI 式画布）— `pm-workflow.html`

产品设计见 [`docs/prd/zh/prd-pm-workflow.md`](../prd/zh/prd-pm-workflow.md)。

在现有「项目」导航内，用左侧 **项目 | 工作流** 分段切换；工作流主区是流程图画布（编辑 / 运行），不是看板。**节点库支持业务自定义**（「+ 新建」创建/编辑/删除模板），再拖入画布；节点 = 任务；任务抽屉复用项目任务编辑；可配人类/自动审批；桩点连线（一对多）与周期设置。

| 原型区域 | 意图落点（尚未实现） |
| --- | --- |
| 列表分段 项目 / 工作流 | `ProjectSidebar` 扩展或并列 `WorkflowSidebar` |
| 节点库 CRUD（业务模板） | **PM 级共享** `node_templates`（跨工作流）+ 画布实例节点 |
| 工作流创建弹窗 / 设置面板 | 对齐 `ProjectCreateDialog` + `PmSettingsPanel`：`ProjectIconPicker`（铅笔角标上传）+ `MemberManagerSection`（头像/名称/ID/移除） |
| 编辑 / 运行顶栏 | 工作流主壳（新视图） |
| 画布节点 + 贝塞尔边 | 新 canvas 组件（类 ComfyUI） |
| 节点任务对话框 | 复用 `TaskEditDialog`（基本信息 / 关联任务 / 文件上传 / 提交记录）；关联任务改为画布上下游只读 |
| 周期设置 | 工作流实体字段（开始时间 / 周期） |

```bash
start docs/prototypes/pm-workflow.html
```

---

## 1. PM 任务视图：卡片（看板）/ 列表 — `pm-list-view.html`

`acowork-pm` 的任务展示当前只有「四个状态卡片 + 列内列表」这一种形态。本原型在
它之上加**顶部视图切换**，并新增一整套**列表视图**（一行一个任务，默认只显示核心
列，可按需添加字段列）。数据字段与 `apps/acowork-desktop/src/lib/pm-types.ts`
的 `PmTaskResponse` 对齐，样式令牌取自 `apps/acowork-desktop/src/styles/globals.css`。

| 原型区域 | 落点（已实现） |
| --- | --- |
| 顶部视图切换 segmented | `views/pm/ProjectHeader.tsx`（右上，紧邻 `新建任务`；离线**不**禁用） |
| 卡片视图（原型里是简化还原） | `views/pm/KanbanBoard.tsx` + `KanbanColumn.tsx` + `TaskCard.tsx`（本次未改） |
| 视图路由与偏好读写 | `views/pm/ProjectBoard.tsx`（乐观镜像 + 失败回退） |
| 列表视图主体 | 新增 `views/pm/TaskListView.tsx`（派生链装配 + 交互） |
| 列注册表 / 筛选 / 排序 / 树 / 分组 / 分页 | 新增 `lib/pm-list-columns.ts`（纯函数，脱离 React 单测） |
| 行渲染 / 工具栏 / 分页器 / 批量条 | 新增 `views/pm/TaskListRows.tsx`、`TaskListToolbar.tsx`、`TaskListPager.tsx`、`TaskListBulkBar.tsx` |
| 字段列配置弹层 | 新增 `views/pm/TaskFieldPicker.tsx`（上移 / 下移代替拖拽排序） |
| 弹层原语 / 列宽拖拽 / 状态与优先级配色 | 新增 `views/pm/pmPopover.tsx`、`PmColumnResizer.tsx`、`taskListLabels.ts` |
| 偏好持久化（**项目 metadata，非 localStorage**） | 新增 `lib/pm-view-settings.ts`：`pmView` / `pmListColumns` / `pmListPageSize` |
| 内联改状态 / 批量操作 | 复用 `stores/pm/boardStore.ts` 的 `moveTask` / `reviewTask` / `upsertTask` |

验证情况：`node --check` 通过；jsdom 驱动 34 项断言（视图切换 / 加列 / 排序 /
搜索 / 内联改状态 / 批量选择 / 分组 / 子任务折叠 / 行内新建）全通过。驱动脚本
一次性使用，未入库。

---

## 2. 多卡多 Bot 并行工作区 — `chat-multi-card-workspace.html`

对应 PM 任务 `t-8e2cea09`（布局设计稿见项目文档库
`项目管理/p-66e68d1a/调研/t-8e2cea09-多卡多Bot并行工作区布局设计.md`）。
把「一个 Bot 独占整屏」改成**网格态 + 全屏态**双形态：网格态在右侧聊天区并排
展示左栏 Chat 列表里的全部 Bot/Group（卡片与列表一一对应），全屏态沿用现有聊天
界面。

```bash
start docs/prototypes/chat-multi-card-workspace.html
```

### 可交互点

| 原型交互 | 对应设计意图 |
| --- | --- |
| 双击卡片头像 | 该卡片最大化，回到现有全屏聊天界面（**查看完整历史与细节的唯一入口**） |
| 全屏态右上「网格视图」按钮（`layout-grid`） | 最小化回网格，保留各卡 session 与滚动位置 |
| 卡片标题栏 `chevron-down` | 展开 session 列表，切换该卡显示的 session |
| 顶栏「每屏 6 / 12」 | 切换网格密度（3 列 × 2 行 / 3 列 × 4 行） |
| 顶栏「卡内发送 只读 / 可发」 | 对比两种方案：卡内只读占位（建议） vs 卡内直接发送 |
| 卡片内 Explore 块 | 恒折叠，只显示最新 step + 步数，卡内不可展开（`lock` / `loader-circle`） |
| 卡片内确认块（批准 / 拒绝） | 动作块固定贴在卡内底部，可见可点，点击后即时反馈并从卡内移除 |
| 亮/暗色切换（`moon` / `sun`） | 令牌取自 `apps/acowork-desktop/src/styles/themes/default.css` |

### 卡内简化与资源占用

- **消息区不滚动、不分页**：`overflow: hidden` + 底部对齐，只有满一屏；装不下的旧消息从顶部裁掉，最新消息始终可见；要看详情一律双击头像最大化。
- **按可用高度填充，不按条数限制**：渲染后测量消息区可视高度、正文行高与每行可容字数，换算成行数预算，从最新一条往回填；长消息占得多自然少显示几条，短消息占得多自然多显示几条。最后一条放不下时按**剩余行数**`line-clamp` 截断，而不是整条丢弃。渲染后按真实 `scrollHeight` 复核（`verifyFit()`），仍溢出就把最老一条往下压，压到 1 行仍溢出才丢弃。会话本身很短时允许底部留白。
- 进 DOM 的消息取最近 **30 条**——这是内存天花板，不是显示规则；显示多少由高度决定。有被裁掉的旧消息时，卡底显示一行「前面还有 N 条，双击头像看全部」。
- Explore 只渲染折叠头。
- `content-visibility: auto` + `contain-intrinsic-size`：离屏卡片跳过排版。
- 事件全部走**网格级委托**（click / dblclick / keydown 各一个监听器），不为每张卡、每条消息单独挂监听器。
- 需要确认的动作块（批准/拒绝）固定在卡内最底部，不被裁剪，**保证显示出来能点**。

### 视觉合规（与 App 一致）

- **颜色**：原型不定义任何自定义色值。`--color-page-bg` / `--color-right-panel` /
  `--color-panel-block` / `--color-panel-inset` / `--color-chat-bubble` /
  `--color-chat-user` / `--color-chat-input-*` / `--color-text-*` / `--color-accent*`
  全部逐字取自 `apps/acowork-desktop/src/styles/themes/default.css`（含 `.dark` 作用域）
  与 `apps/acowork-desktop/src/styles/globals.css`；圆角阶梯取自 globals.css，
  卡片 14px 取自 `components/common/capsule.ts` 的 `NESTED_PANEL_CN`。
- **图标**：全部为 lucide（lucide-react 0.469 几何，inline SVG，stroke=currentColor）：
  `bot` / `layout-grid` / `chevron-down` / `send` / `lock` / `loader-circle` /
  `maximize-2` / `minimize-2` / `users` / `moon` / `sun` / `message-square`。无 emoji 图标。

### 验证情况

- `node --check` 通过；jsdom 驱动 **39 项断言全通过**（v5 口径）：侧栏 12 行 / 默认 6 张卡且
  顺序与左侧列表一致 / 三段结构 + 标题栏四要素 + 缩比 composer / 卡内 `overflow:hidden`
  不滚动、底部对齐、无翻页控件 / 按高度填充（短会话卡 4 条 ≥ 长会话卡 3 条）/
  200 条会话进 DOM ≤ 30 条 / 超长单条被 `clamp`（8 行）而非整条丢弃 / `verifyFit()` 幂等 /
  Explore 恒折叠且显示最新 step + 步数 / 确认块是消息区最后一个子元素、两枚按钮可点、
  点击后 toast 反馈并移除 / 双击头像→全屏、全屏消息区可滚动 / 网格视图→回网格 /
  session 下拉展开并切换生效 / 每屏 12 档渲染 12 张卡、回 6 档 / 只读 readonly、
  可发可写且发送后仍不溢出 / 亮暗色切换 / 16 个设计令牌全部声明 / DOM 无 emoji /
  图标为 inline SVG。驱动脚本一次性使用，未入库。

---

## 3. Mobile App（IM 形态 v1）— `mobile-im-v1.html`

`mobile-im-v1.html` — 单文件交互设计稿，无构建依赖，浏览器直接打开。

```bash
open docs/prototypes/mobile-im-v1.html
```

### 验证情况

> ⚠️ 下列数字来自一次性验证运行，其驱动脚本位于 `dev/tmp/` 且**未入库**。
> 当前提交只包含设计稿本身；在此重跑前，这些数字不可复现，也不应被当作
> 持续通过的 CI 门禁引用。

- 语法：9 个 `<script>` 块全部通过解析（提交时已复验：`node --check` 通过）
- 行为：jsdom 驱动 60 项断言（6 项 IA 需求 + 多会话 + 权限矩阵）全通过
- 布局：WKWebView 实测 390×844 下无横向溢出（scrollWidth == clientWidth），
  TabBar 贴底，会话行 66px，无小于 32px 的点击目标
- 视觉：13 张快照见 `_shots/`（已 gitignore，仅本地核对用）

### 与 Desktop 的映射

| Mobile | Desktop 源 |
| --- | --- |
| 底部 Tab Bar | `components/layout/NavBar.tsx`（Harness/Extensions 不上 App） |
| 聊天列表 | `agent-list/AgentList.tsx` + `user-list/UserList.tsx` 合并为 IM 会话流 |
| 聊天详情 | `chat/ChatPanel.tsx` |
| 左滑抽屉 | `right-panel/RightPanel.tsx`（RightNavBar 的 6 个 tab） |
| 项目 | `views/ProjectsView.tsx` + `views/pm/*` |
| 文档 | `views/DocsView.tsx` + `views/doc/*` |
| 设置 | `components/settings/SettingsPage.tsx`（4 个二级页） |
