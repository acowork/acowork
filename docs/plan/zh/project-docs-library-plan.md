# 项目文档库（`项目管理`）技术方案

把「项目管理」做成与「用户文档库」并列的**平台默认文档库**：库由 doc 服务自己保证存在，
一级目录 = `project_id`，随项目创建自动建，ACL = 项目组成员可读写；库根默认仅 admin。

```text
root
├── 用户文档库           kind = UserDocs,  acl = []           (仅 admin)
│   └── u-alice          kind = UserHome,  acl = [u-alice:edit]
└── 项目管理             kind = ProjectDocs, acl = []         (仅 admin)
    ├── p-1a2b3c         kind = ProjectDir,  acl = [成员:edit]
    └── p-9z8y7x         kind = ProjectDir,  acl = [成员:edit]
```

真实路径始终是 `项目管理/p-1a2b3c/…`（`pm_submit_task` 的 `doc_refs`、
`acowork_core::doc_layout::project_doc_dir` 都不变）；前端只是把 `p-1a2b3c` 显示成项目名。

## 1. 后端 doc（core/acowork-doc）

- `types.rs`：`LibraryKind` 加 `ProjectDocs` / `ProjectDir`。两者都是 platform 节点 ——
  已有的 `is_platform()` 让 `refuse_platform_node` 自动拒掉改名 / 移动 / 复制 / 删除。
- `DirMeta` / `LibraryIndex` 加 `display_name`（`Option<String>`，`skip_serializing_if`）：
  项目目录的 `name` 恒为 `project_id`（路径要可推导），`display_name` 存项目标题。
  `update_meta` 的 platform 检查因此改成「结构性字段照旧全拒，只有 display label 放行」，
  且用无 `..` 的结构体解构，将来新增字段必须显式归类才能编译。
- `service/project_docs.rs`（业务模块，复用 `DirectoryService` + `AclService`，不新写树逻辑）：
  - `ensure_container`：按 `kind` 查，其次按名 `项目管理`（复用
    `doc_layout::PROJECT_DOC_ROOT`）收养历史手工目录，最后创建；`acl = Some(vec![])`、
    `creator = None`（= 仅 admin，和 `用户文档库` 同一套论证）。
  - `ensure_project_under(container_id, spec)`：查 / 收养 `项目管理/<pid>` → 打 `kind = ProjectDir`
    + `display_name = 项目标题` + `acl = [member: edit]`（`write_system`，收敛写，roster 是 PM 的真值）。
    `kind + name` 做自然键，重复调用不产生第二个目录。
  - `resolve(actor)`：容器（按 ACL 判定，普通成员拿到 `None`）+ 调用者 `view` 可见的项目目录
    （各带真实 `path`，即 "copy path" 用的值）。
- `api/project_docs.rs`：
  - `GET /project-docs` → `resolve`；
  - `POST /project-docs/projects`（批量 `{projects:[{project_id, title, members}]}`）→ 收敛建目录。
    授权在 service 里（同 `/user-docs/homes` 的位置）：`ActorCtx::enforce()` 为真且非 admin
    一律拒 —— roster 是 PM 的事实，能自带 roster 的调用者等于自我授权。PM 经 Gateway 到达时
    是可信的本地 actor，天然放行；admin 可手工重放一次定向同步。
- `acowork_core::doc_layout` 加**两条**共享常量（doc 内部路由 + Gateway 公开路径），照
  `DOC_REFS_VALIDATE_ROUTE` 的先例，PM 与服务端各读同一份，避免 `/api/doc/api/…` 那类漂移。
- `state.rs` / `api/router.rs` / `service/mod.rs` 接线（与 `user_docs` 完全对称）。

## 2. PM（core/acowork-pm）

- 新增 `project_docs.rs`（中间件，与 `group_chat.rs` 同级同形）：`ProjectDocsSpec::for_project`
  的 principals 直接复用 `GroupChatSpec::for_project(project).participants` ——
  「owner ∪ members」这条规则只留一份实现（转让 owner 后 ACL 也自动收敛）。
  `sync()` 走 `tokio::spawn` + `GatewayClient`，best-effort（PM 是真值，下次收敛）。
- 调用点与 `sync_group_chat` 并排：创建项目、`PATCH /projects/:pid`（群主转让）、
  `add_member`、`remove_member`、MCP `pm_update_project`。
- 存量项目回填：`spawn_group_chat_backfill` 的那轮重试循环里一并推文档目录
  （函数改名 `spawn_project_backfill`），失败沿用同一个 ~2 分钟退避窗口。

## 3. 前端（apps/acowork-desktop）

- `lib/doc-types.ts`：`kind` 加 `project_docs` / `project_dir`；`ProjectDocsView`
  （`library | null` + `projects[{dir, path}]`）；`DirMeta.path?`（只被合成条目使用）。
- `lib/doc-api.ts`：`getProjectDocs()`。
- `lib/userDocs.ts`（根目录合成的唯一入口，沿用不另起一套）：`library` 不可见时（非 admin）
  把项目目录合成进根层，`name = display_name ?? dir.name`、`path = 项目管理/<pid>`。
  项目名由服务端 `display_name` 给出（PM 推送时写入），前端不依赖 PM 服务的可用性；
  没有 `display_name` 就显示 id —— 不猜。admin 则看到库本体、子目录留在库内，不合成。
- `stores/doc/treeStore.ts`：`projectRootDirs` + `loadProjectDocs()`（`DocTreeSidebar` 挂载时与
  `loadUserDocs()` 一起调用，一次请求）；合成点仍是
  `mergeUserDocsIntoRoot` 一个函数，sidebar / 首页卡片 / 面包屑 / 导入目标选择器自动跟随。
- `DocTreeSidebar` / `LibraryOverview` 的 "复制路径"：`realPathOf` 优先返回 `path`（真实
  `项目管理/<pid>`），不再用显示名拼路径。
- `isPlatformNode` 覆盖新 kind → 项目目录与库根不出改名 / 删除 / 编辑库菜单（服务端本来 403）。

## 4. 不做（明确划界）

- 项目删除 / 归档**不**删文档目录（文档是资产，删项目不该带走交付物）。
- 工作流不建目录（需求只提项目）。
- 成员不能自行改写项目目录 ACL —— roster 的唯一真值是 PM。
- 不改 `doc_mkdir` 的根层禁令：`项目管理` 现在由平台 provision，agent 依旧只能在其下操作。

## 5. 存量安装

不需要迁移脚本：所有入口都是「查 → 收养 → 建」的自然键收敛。

- 已手工建好的 `项目管理` 库（`kind = Standard`）：`ensure_container` 按名收养，补 `kind` +
  空 ACL（仅 admin）；
- 已手工建好的 `项目管理/<project_id>` 目录：`ensure_project_under` 按 `name == project_id`
  收养（`Standard` 也接受），补 `kind` / `display_name` / roster ACL，库里的文档原地保留；
- 还没有目录的项目：PM 启动回填（`spawn_project_backfill`，0/10/20/30/40s 退避）一次补齐。

## 6. 校验

- Rust：`service/project_docs.rs` 的单测 —— 幂等（重复推不产生第二个目录）、同名收养、
  成员 ACL 收敛、容器仅 admin、非成员看不到别人的项目目录。
- 前端：`lib/userDocs.test.ts` 增两条 —— 显示名替换成项目名、copy path 仍是
  `项目管理/<pid>`。
- `./dev/ci.sh redlines` + `cd core && cargo test -p acowork-doc -p acowork-pm` +
  `apps/acowork-desktop` 的 `npm run test`。