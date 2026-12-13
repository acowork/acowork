# 文档库命名三层分离 + 工作流文档库

把平台默认文档库的名字拆成**身份 / 路径段 / 显示标签**三层，并把「工作流文档库」按项目文档库的
同一套机制补齐 —— 库由 doc 服务自己保证存在，一级目录 = 工作流 id，随工作流创建自动建，
ACL = 工作流成员可读写；`Projects` / `Workflows` 货架对登录用户开放 View（Edit 仍仅 admin），
`Documents` 库根仍仅 admin。

> **兼容前提**：产品尚未上线，**无旧版兼容负担**。开发机数据用一次性脚本 / 临时代码迁完即删；
> 量产路径只认新名，不留别名表、不留双名收养、不在 release 里夹带迁移分支。

```text
root
├── Documents            kind = UserDocs,     acl = []   (仅 admin)              显示：用户文档 / User Documents
│   └── u-alice          kind = UserHome,     acl = [本人:edit]                 根层合成：我的文档 / My Documents
├── Projects             kind = ProjectDocs,  acl = []   (View: 登录用户; Edit: admin)  显示：项目管理 / Projects
│   ├── p-1a2b3c         kind = ProjectDir,   acl = [成员:edit]  display_name = 项目标题
│   └── p-9z8y7x         kind = ProjectDir,   acl = [成员:edit]
└── Workflows            kind = WorkflowDocs, acl = []   (View: 登录用户; Edit: admin)  显示：工作流 / Workflows
    ├── w-d3e1a502       kind = WorkflowDir,  acl = [成员:edit]  display_name = 工作流标题
    └── w-a61cafdf       kind = WorkflowDir,  acl = [成员:edit]
```

真实路径始终是 ASCII：`Projects/p-1a2b3c/…`、`Workflows/w-d3e1a502/…`。前端按 UI 语言渲染
库名，把 `p-1a2b3c` / `w-d3e1a502` 渲染成项目/工作流标题。

---

## 1. 问题（现状 + 证据）

### 1.1 一个名字当了三级角色

| 层 | Windows | 现状 |
|---|---|---|
| 身份 | KnownFolder GUID | `LibraryKind` ✅ |
| 路径段（存储名） | `Downloads`（ASCII、稳定） | `用户文档库` / `项目管理`（中文，兼作路径段）❌ |
| 显示标签 | 按 UI 语言渲染（下载） | **缺失**，直接把存储名当标签 ❌ |

Windows 的本地化之所以成立，正是因为 `下载` 不是路径 —— `dir /b` 看到的永远是 `Downloads`。
本项目相反：`path_of()` 渲染的就是存储名，于是名字一改，所有路径断。

### 1.2 容器路径段被误当成显示标签

两处注释说的不是同一层，但合在一起会把后人带偏：

- `core/acowork-doc/src/service/user_docs.rs:64`：把**容器库**的存储名说成 display name，并故意用中文
  字面量，因为 `path_of()` 会把它写进复制路径。
- `core/acowork-core/src/doc_layout.rs:16-21`：把**项目子目录**说成 machine handle（`name = project_id`），
  人读面交给目录内 README / `display_name`。

真正的问题是：容器库的**路径段**不该承担本地化显示职责。本计划用三层分离收口 —— `kind` 身份、
`name` ASCII 路径段、前端 i18n 显示标签；子目录继续用 id 当机器句柄（`doc_layout` 那条不变）。

### 1.3 产品本来就是多语言的

`apps/acowork-desktop/src/i18n/locales/` 有 `en / ja / ko / zh-CN / zh-TW` 五份，`useTranslation`
遍地；唯独文档库名是硬编码中文字面量。英文用户会看到中文库名，且该名字进入路径。

### 1.4 工作流的 `doc_path` 是一个没人兑现的承诺

- `docs/design/zh/36-pm-workflow.md:40`（D12）：「工作流创建时同步建群聊（与项目相同）……`doc_path` 按工作流 id 预留」
- 同文 `:110`：`doc_path` | 与项目相同，由 id 派生，改名不搬家
- 代码：`grep -rn "WorkflowDocs\|workflow_doc_dir" core/acowork-doc/src core/acowork-core/src` → **空**
- 结果：`workflow_get` 返回 `workflows/<wid>`，但该库不存在、也没有任何代码创建它；
  第一次 `doc_write` 即 `dir_not_found: directory path segment: workflows`。而 agent 无法自救：
  `doc_mkdir("workflows")` 返回 `not_authorized: the document root is the library shelf and belongs
  to the human client`。

### 1.5 影响面

源码与测试里大量硬编码旧中文路径段（`用户文档库` / `项目管理`）与 bots 文案；命中数会漂，
以落地时 `rg` 为准。绝大多数是测试断言（机械替换）；真正要动的是 §3–§6。

---

## 2. 决策

| # | 决策 |
|---|---|
| D1 | 名字分三层：**`kind` = 身份**、**`name` = 路径段（ASCII 常量）**、**显示标签 = 前端按 kind / 合成入口取 i18n key**。三层任何一层都可以单独演进。 |
| D2 | 平台容器库用固定 ASCII 名：`Documents` / `Projects` / `Workflows`。这是**可读英文常量**，不是 kebab slug（`user-docs` 这类被代码明确拒绝过）；不带空格（路径里要被转义）。 |
| D3 | 子目录 `name` 恒为 id（`p-…` / `w-…`），`display_name` 存**标题**。标题是数据、不是标签，**不翻译**。这条沿用 `project-docs-library-plan.md` 已实现的做法。 |
| D4 | 三个库容器保持 platform 节点：`is_platform()` → `refuse_platform_node` 自动拒绝改名 / 移动 / 复制 / 删除。开发期一次性改名用临时脚本 / 临时 `write_system`，迁完删除，**不进量产**。 |
| D5 | 工作流文档库与项目文档库**完全对称**（provisioning 收敛、ACL 由 roster 派生、归档不删目录）。`Projects` / `Workflows` 货架对登录用户开放 View（Edit 仍仅 admin）；子目录仍按 roster 过滤。`Documents` 继续仅 admin 可见，个人入口走「我的文档」合成。 |
| D6 | **无旧版兼容**：量产代码只认新名；不留只读别名、不留「新名+旧名」双收养、`/refs/validate` / `/refs/resolve` / 前端链接解析均不认旧前缀。开发机数据 one-shot 迁完即删临时代码（§6）。 |
| D7 | 根级 `doc_mkdir` / `doc_rmdir` 继续一律拒绝（`doc_layout.rs` 的论证不变，新增 `Workflows` 同样只能由平台建）。 |
| D8 | **容器标签 ≠ 个人入口标签**：admin 看到的 `UserDocs` 容器显示「用户文档 / User Documents」；非 admin 根层合成的个人目录显示「我的文档 / My Documents」（`doc.library.mine`）。二者不得共用同一 key。 |
| D9 | 磁盘附件布局继续用小写 `workflows/{wid}/runs/…`（`assets/…`）；文档库用 `Workflows`。两套命名空间，不统一大小写；MCP / brief 文案标明「文档库路径 ≠ 附件磁盘路径」。 |
| D10 | `Projects` / `Workflows` 各给稳定 icon key（与 `USER_DOCS_LIBRARY_ICON = icon-user` 同级），避免三套平台库视觉不一致。 |

### 2.1 显示标签

新增 i18n key（五语言都要），由 `kind` / 合成入口映射，不由 `name` 猜测：

| 入口 | kind / 合成 | zh-CN | zh-TW | en | ja | ko |
|---|---|---|---|---|---|---|
| 个人根层合成 | （`UserHome` 包一层） | 我的文档 | 我的文件 | My Documents | マイドキュメント | 내 문서 |
| 容器（仅 admin） | `UserDocs` | 用户文档 | 使用者文件 | User Documents | ユーザードキュメント | 사용자 문서 |
| 货架（登录用户） | `ProjectDocs` | 项目管理 | 專案管理 | Projects | プロジェクト | 프로젝트 |
| 货架（登录用户） | `WorkflowDocs` | 工作流 | 工作流 | Workflows | ワークフロー | 워크플로우 |

规则：

- 平台容器：`label = t(LIBRARY_KEY[kind])`
- 子目录 / 普通库：`label = dir.display_name ?? dir.name`
- 个人根层合成：`label = t("doc.library.mine")`（与 `UserDocs` 容器 key **分开**）

**不要**把 i18n 结果写回 `display_name` —— 那样切语言不会变，且把标签固化进了数据。
`ja` / `ko` 上表为建议值，合并前产品确认即可。

---

## 3. 后端 doc（`core/acowork-core`, `core/acowork-doc`）

- `acowork-core/src/doc_layout.rs`
  - `PROJECT_DOC_ROOT`：`"项目管理"` → `"Projects"`；新增 `USER_DOC_ROOT = "Documents"`、
    `WORKFLOW_DOC_ROOT = "Workflows"`。
  - 新增 `workflow_doc_dir(workflow_id) -> String`（`format!("{WORKFLOW_DOC_ROOT}/{workflow_id}")`），
    与 `project_doc_dir` 同签名同注释口径（id 派生、改名不搬家）。
  - 按 `DOC_PROJECT_DOCS_ROUTE` / `DOC_PROJECT_DOCS_GATEWAY_PATH` 先例，新增
    `DOC_WORKFLOW_DOCS_ROUTE` / `DOC_WORKFLOW_DOCS_GATEWAY_PATH`（**无 `/api` 前缀**那条规则照旧），
    供 doc 路由注册与 PM `GatewayClient` 共用，避免再漂成 `/api/doc/api/…`。
  - 模块注释改成三层分离口径（路径段是 ASCII 常量，不是本地化标签；子目录仍是 id 句柄），
    否则下一个读代码的人会照旧把中文字面量加回来。
- `acowork-doc/src/types.rs`：`LibraryKind` 加 `WorkflowDocs` / `WorkflowDir`，并纳入 `is_platform()`；
  两者都参与 `refuse_platform_node`（改名、移动、删除一律拒）。序列化值（`snake_case`）一经写入
  安装数据即身份，不是显示名。
- `acowork-doc/src/service/user_docs.rs`
  - `USER_DOCS_LIBRARY_NAME` → `"Documents"`，注释改为「路径段，不是显示名；
    显示名由前端的 `kind → i18n` 提供」。
  - `ensure_container`（**量产形态**）：按 `kind` 查 → 按**当前**常量名收养（仅新名）→ 创建。
    **不**认旧名 `用户文档库`。
- `acowork-doc/src/service/project_docs.rs`：同上，`PROJECT_DOCS_LIBRARY_NAME` → `"Projects"`；
  `ensure_container` 只认新名。
- `acowork-doc/src/service/workflow_docs.rs`（**新文件，逐行对称 `project_docs.rs`**）
  - `WORKFLOW_DOCS_LIBRARY_NAME = doc_layout::WORKFLOW_DOC_ROOT`；icon 用 D10 的 key。
  - `ensure_container`：按 `kind` 查 → 按新名收养 → 建；`acl = Some(vec![])`、`creator = None`。
  - `ensure_workflow_under(container_id, spec)`：`spec = {workflow_id, title, members}`；
    自然键 `kind + name`；写 `kind = WorkflowDir`、`display_name = title`、`acl = [member: edit]`，
    收敛写（roster 是真值，重复调用不产生第二个目录）。
  - `resolve(actor)`：登录用户拿容器（View 旁路）+ 自己可见的工作流目录（各带真实
    `path`）；admin 额外看到全部子目录。Edit 货架仍拒非 admin。
  - 归档 / 删除 / 取消工作流**不**动目录（文档是交付物）。
- `acowork-doc/src/api/project_docs.rs` 旁新增 `workflow_docs.rs` + `router.rs` 接线：
  - `GET  /workflow-docs` → `resolve`
  - `POST /workflow-docs/workflows` → 批量收敛建目录（授权同 `/project-docs/projects`：
    `ActorCtx::enforce()` 且非 admin 一律拒 —— 能自带 roster 的调用者等于自我授权）。
- 测试与断言里的旧中文路径段一律改新名。

## 4. PM（`core/acowork-pm`）

- 新增 `workflow_docs.rs` 中间件，与 `group_chat.rs` / `project_docs.rs` 同级同形：
  `WorkflowDocsSpec::for_workflow` 的 principals 直接复用群聊那份（owner ∪ members），
  「owner ∪ members」只留一份实现，转让 owner 后 ACL 自动收敛。
- `GatewayClient::sync_workflow_docs`，URL 读 `DOC_WORKFLOW_DOCS_GATEWAY_PATH`（与
  `sync_project_docs` 对称）。
- 调用点与 `sync_group_chat` 并排：创建工作流、转让 owner、`add_member` / `remove_member`、
  MCP `workflow_add_member` / `workflow_remove_member`。
- `sync()` 走 `tokio::spawn` + `GatewayClient`，best-effort（PM 是真值，下次收敛兜底）。
- 存量回填：在 `spawn_project_backfill` 那轮重试里一并推**全部**尚未建目录的工作流
  （函数可改名 `spawn_container_backfill`），复用同一个退避窗口；**不**写死具体 `w-…` id。
- `workflow_get` / `pm_get_workflow` 的 `doc_path` 改为 `doc_layout::workflow_doc_dir(wid)`，
  不再硬编码前缀 `workflows/`。
- MCP / assignment brief 文案：凡写「先 `doc_mkdir` 再建交付物」的，改成「读工具返回的
  `doc_path`；根级库由平台 provision，agent 只在其下读写」；并点明附件磁盘路径与文档库路径
  不是同一命名空间（D9）。

## 5. 前端（`apps/acowork-desktop`）

显示策略仍集中在 `apps/acowork-desktop/src/lib/userDocs.ts`，**不要另建文件**，就地扩展；
同时把项目库已有的那条加载链对称补到工作流（只改 `userDocs.ts` 不够）。

### 5.1 `userDocs.ts`

- `dirLabel(dir)`：平台容器走 `t(LIBRARY_KEY[kind])`，其余 `display_name ?? name`；签名带上 `kind`。
- `MY_DOCS_LABEL` 硬编码 → 删掉；调用处取 `t("doc.library.mine")`；`composeRootDirs` 的
  `label` 参数保持可注入（测试在用）。
- 新增 `workflowRootEntries(view)`，逐行同形 `projectRootEntries`：仅当 `library`
  缺失时兜底合成到根上；正常路径货架来自服务端树，子目录待在 `Workflows` 下。
- `composeRootDirs` / `mergeUserDocsIntoRoot` 加 `workflowDirs` 形参 —— 仍是「树缓存唯一注入点」。
- `isPlatformNode` 覆盖 `workflow_docs` / `workflow_dir`。

### 5.2 接线（与项目库对称，缺一不可）

- `lib/doc-types.ts`：`LibraryKind` 加两个 kind；新增 `WorkflowDocsView`。
- `lib/doc-api.ts`：`getWorkflowDocs()`。
- `stores/doc/treeStore.ts`：`workflowRootDirs` + `loadWorkflowDocs()`；合成进
  `mergeUserDocsIntoRoot`。
- `DocTreeSidebar` 挂载时与 `loadUserDocs` / `loadProjectDocs` 一并拉取。
- `DocImportTargetDialog` 目标列表纳入工作流目录。
- `lib/libraryIcons.ts`：按 D10 挂上 `Projects` / `Workflows` 的 icon key。
- `i18n/locales/*.json` 按 §2.1 补 key（五份，`localeKeys.test.ts` 会校验一致性）。
- 「复制路径」继续用 `path`（真实 ASCII 路径），**不用**显示名拼 —— `realPathOf` 已如此。

## 6. 迁移（开发期 one-shot，迁完删临时代码）

**原则**：迁移代码 / 脚本是一次性工具，验证完即删除；**不得**以「别名」「双名收养」形式留在
量产 `ensure_container` 或前端解析里。

可选做法（按开发机数据价值选，可组合）：

1. **粗暴重建**：清本地文档库数据，靠 provisioning + PM backfill 长出
   `Documents` / `Projects` / `Workflows`（可接受丢试数据时优先）。
2. **临时改名脚本**：扫本地库，把已有 `用户文档库` / `项目管理` 容器 `name` 改成
   `Documents` / `Projects`；容器 `display_name = None`；子目录 ACL / 文档原样。
   - 若根上已有用户自建的同名 `Documents` / `Projects`（`Standard`）：脚本**报错退出**，
     人工改名或删掉冲突库后再跑 —— 不做自动吞并。
3. **正文旧路径**（可选）：若试数据正文里写死了 `用户文档库/` / `项目管理/` /
   `workflows/<wid>/`（文档库语义），脚本批量替换为新前缀；不做运行时别名。
4. **源码替换**（必做，属代码变更不是数据迁移）：`bots/**`、`core`、`apps`、设计文档里的
   旧路径字面量改新名；agent prompts / skills 凡写死 `项目管理/…` 的，改成从工具返回读
   （`doc_layout`「PM 把路径渲染进工具响应」原则）。
5. **工作流目录**：PM `spawn_container_backfill` 扫全部 workflow，建出 `Workflows/<wid>`。
6. **悬空值**：确认 `doc_path` 的旧值 `workflows/<wid>` 未落库（只应存在于响应里）；
   量产后响应一律新路径。
7. **设计文档**：同步改 `docs/design/zh/36-pm-workflow.md` 的 `doc_path` 约定为
   `Workflows/<wid>`（附件磁盘路径段落保持 `workflows/…`，见 D9）。

迁完：删临时脚本 / 临时启动分支；`rg` 确认量产树无旧容器名、无别名表。

## 7. 验收

| # | 场景 | 期望 |
|---|---|---|
| A1 | 全新安装 | 根下出现 `Documents` / `Projects` / `Workflows` 三个库；界面显示按语言 |
| A2 | 开发机 one-shot 迁移后 | 旧中文容器名不存在；库内文档 / 子目录 / ACL 原样（若选改名而非重建）；无双份 `Projects`；量产代码无旧名分支 |
| A3 | 切换 UI 语言 | 库名跟随语言变化；**路径不变**（复制路径仍是 `Projects/p-…`） |
| A4 | 创建工作流 | `Workflows/<wid>` 立即存在且可写；`workflow_get().doc_path` 指向它 |
| A5 | 工作流加/删成员 | 目录 ACL 随之收敛；被移除者对目录 403 |
| A6 | 归档 / 删除工作流 | 目录与文档保留 |
| A7 | admin vs 个人标签 | admin 见容器「用户文档」；非 admin 根层见「我的文档」；二者文案不同 |
| A8 | 非 admin 视角 | 看不到容器库本体，只看到自己可见的子目录（合成进根层） |
| A9 | 根级 `doc_mkdir("Workflows")` | 仍被拒（人类/平台专有） |
| A10 | agent 提交 `doc_refs` | 仅 `Workflows/<wid>/x.md` 校验通过；旧前缀（`项目管理/…`、`workflows/<wid>/…` 文档库语义）一律不认 |
| A11 | 量产干净 | `ensure_container` / 链接解析 / refs 中无旧中文容器名字符串 |

## 8. 不做

- 不引入 kebab slug（`user-docs` / `projects`）—— 用可读英文常量 `Documents` / `Projects` / `Workflows`。
- 不把 i18n 结果写进 `display_name`（切语言不变 = 假本地化）。
- **不**在量产留旧路径只读别名 / 双名收养 / 迁移分支（开发期 one-shot，见 §6）。
- 不动 Run 任务附件在磁盘上的布局（`workflows/{wid}/runs/{rid}/tasks/{tid}/` 是磁盘路径，
  与文档库 `Workflows/…` 是两套命名空间，见 D9）。
- 不让 agent 创建 / 删除根级库（现状是对的，保持）。
- 不把项目/工作流子树里的中文区名（`技术方案` / `评审` / …）一并英文化 —— 本计划只动平台容器路径段；区名是另一套词汇表，另议。

## 9. 已定 / 仍待产品签字

| # | 项 | 状态 |
|---|---|---|
| 1 | 磁盘 `workflows/…` vs 文档库 `Workflows` | **已定** D9：保持两套，不统一 |
| 2 | 库图标 | **已定** D10：`Projects` / `Workflows` 各给 icon key |
| 3 | admin 容器 vs 个人「我的文档」 | **已定** D8 / §2.1：容器「用户文档」，个人「我的文档」 |
| 4 | `ja` / `ko` 译法 | 建议值已写入 §2.1，合并前产品确认 |
