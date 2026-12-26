# 原型（Prototypes）

单文件交互设计稿，无构建依赖，浏览器直接打开。原型**不是**产品代码，只用于在
动手前把布局和交互意图对齐；确认后再落成 `apps/acowork-desktop` 下的组件。

```bash
# Windows
start docs/prototypes/mobile.html        # 移动端：全部主要界面
start docs/prototypes/desktop.html       # 桌面端：基于现有 UI
start docs/prototypes/pm-list-view.html  # PM 任务列表视图
start docs/prototypes/pm-workflow.html   # PM 工作流画布
```

**维护约定**：一个端 = 一个文件（`mobile.html` / `desktop.html`），**版本由 Git
维护，不用文件名维护版本**。改稿直接改文件，评审对比看 diff 与历史。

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

## 2. Mobile App（IM 形态）— `mobile.html`

单文件视觉原型，无构建依赖，浏览器直接打开；覆盖移动端**全部主要界面**。

```bash
start docs/prototypes/mobile.html
```

### 维护约定

- **一个端 = 一个文件**：移动端只有 `mobile.html`，桌面端只有 `desktop.html`。
- **版本由 Git 维护，不用文件名维护版本**：不再出现 `mobile-im-v1.html` /
  `mobile-v2.html` 这类版本后缀；改稿直接改文件，评审对比看 Git diff 与历史。
- **原型与产品代码分离**：原型内联自己的视觉 token，**不引用**
  `apps/acowork-mobile/src/styles/*`；它表达的是"下一版长什么样"，产品代码仍是
  事实来源。定稿后再把 token 落到 `apps/acowork-mobile`。
- 顶部工具条可切深色；每屏一个 390×844 机身，标注对应路由。

### 覆盖的界面

| 屏 | 路由 |
| --- | --- |
| 聊天列表 | `chat/list` |
| Agent 对话 | `chat/agent` |
| 群聊 | `chat/group` |
| 弹出菜单（对话操作） | chat sheet |
| 弹出菜单（需要决策） | decision sheet |
| Agent 侧边抽屉 | `chat/drawer` |
| 项目列表 | `projects/list` |
| 项目看板 | `projects/board` |
| 任务详情 | `projects/task` |
| 文档列表 | `docs/list` |
| 文档阅读 | `docs/read` |
| 设置首页 | `settings/root` |
| 外观设置 | `settings/appearance` |
| 节点配对 | `boot/scan` |
| 加载中（骨架屏） | `state/loading` |
| 空态 | `state/empty` |
| 错误态 | `state/error` |
| 断线（节点离线） | `state/offline` |
| 长文本截断 | `state/truncation` |
| 暗色版对照 | `theme/dark` |

### 视觉口径（v2 方向）

- 浅灰页面底 + 白色圆角卡片（22px）+ 双层柔和投影 —— 层级来自**表面**，不靠发丝线
- 顶部导航：毛玻璃背景 + 圆形图标按钮
- 底部导航：**离底悬浮的白色胶囊**，激活项图标进入浅色胶囊底
- 排版：强调数字 28px/700 + 小号灰色副标题 12px，卡片化分组
- 暗色版同源（`data-theme="dark"`），不是简单反色

### 打磨项 → 设计稿 → 代码落点

设计稿已把打磨清单全部画进去（状态稿在第 15–20 屏）。落代码时按下表推进，
顺序为 **1 → 3 → 5 → 4 → 2**：先加 token，再改容器，最后动 TabBar 这种结构改动。

| # | 打磨项 | 设计稿中的体现 | 代码落点 | 风险 |
| --- | --- | --- | --- | --- |
| 1 | elevation token | `--v2-shadow-1/2/3`（贴近 + 扩散双层） | `styles/tokens.css` | 低（纯新增） |
| 2 | 页面底色改浅灰 | `--v2-bg #f1f1f4` + 白卡浮起 | `tokens.css` + `app.css` | 高：`.list-section`/`.segmented`/`.composer` 都引用 `--color-bg`，需逐处核对 |
| 3 | 列表卡片化 | `.v2-card` 白卡 + 卡间隙 | `app.css` 的 `.list-section` / `.list-row` | 高：`entity-list-rows.test.ts` 已 pin 头像圆角/描边/尺寸，只改容器不改头像 |
| 4 | TabBar 浮动胶囊 | `.v2-tabbar` 离底悬浮白胶囊 | `App.tsx` TabBar + `app.css` | 高：改安全区处理，`safe-area.test.ts` 已 pin |
| 5 | NavBar 毛玻璃 | `.v2-nav` 毛玻璃 + 圆形图标按钮 | `app.css` 的 `.navbar` + `NavBar.tsx` | 低-中：`navbar-back/icon/trail` 三槽位类名不能动 |
| 6 | 强调层级 | `--v2-metric` 28px/700 + 12px 灰副标题 | 各 screen 的 `.list-row-label` 等 | 低 |
| 7 | 补画状态 | 第 15–20 屏（骨架/空/错误/断线/截断/暗色） | 仅设计稿，先不落代码 | 无 |

未决问题（落代码前需拍板）：①TabBar 浮动胶囊是否接受（会改安全区处理）
②列表卡片化后是否彻底去掉发丝分隔线（改为卡片间隙）③暗色版是否随本轮一起出。

### 与 Desktop 的映射

| Mobile | Desktop 源 |
| --- | --- |
| 底部 Tab Bar | `components/layout/NavBar.tsx`（Harness/Extensions 不上 App） |
| 聊天列表 | `agent-list/AgentList.tsx` + `user-list/UserList.tsx` 合并为 IM 会话流 |
| 聊天详情 | `chat/ChatPanel.tsx` |
| 侧滑抽屉 | `right-panel/RightPanel.tsx`（RightNavBar 的 tab 组） |
| 项目 | `views/ProjectsView.tsx` + `views/pm/*` |
| 文档 | `views/DocsView.tsx` + `views/doc/*` |
| 设置 | `components/settings/SettingsPage.tsx`（二级页） |

---

## 3. Desktop App — `desktop.html`

单文件设计稿，**按真机截图逐屏复刻**当前桌面端（不是凭想象画的布局）：左侧
树栏 → 中间对话（顶部胶囊条 + 会话标签条 + 消息卡 + TO DOS + 胶囊输入框）→
右侧 Workspace 面板三段结构。令牌取自 `apps/acowork-desktop/src/styles/globals.css`
与 `themes/default.css`，不另起一套视觉语言。用途是"改设计前先看稿"。

```bash
start docs/prototypes/desktop.html
```

覆盖：①聊天主界面 ②项目看板（Projects 四列 Board）③文档库 + Doc Settings 面板。
维护约定同 `mobile.html`：一个端一个文件，版本走 Git。

> 复刻纪律：桌面端任何一屏的改动，都要先有真机截图作为依据。历史上这份稿子
> 曾整页凭想象绘制（左侧 Agent 树 + 中间聊天 + 右侧 tab 面板），与真实实现完全
> 不符，已按真机重画。

---

## 4. 历史稿清理（2026-12）

以下原型已被实现或被上面两个单文件原型取代，已从仓库删除，历史版本在 Git 里：

- `clean-style.html` —— 视觉语言定调稿，已落进产品 token
- `mobile-im-v1.html` —— 移动端 v1 交互稿，已被 `mobile.html` 取代
- `chat-multi-card-workspace.html` —— 多卡工作区布局稿，已实现
- `chat-card-styles.html` —— 聊天卡片 token 讨论稿，结论并入
  `docs/plan/zh/chat-card-accent-chrome-fix-plan.md`
