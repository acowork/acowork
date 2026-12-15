# 文档收藏夹（虚拟目录，链接不拷贝）方案

状态：设计待确认 · 影响面：`core/acowork-doc` + `apps/acowork-desktop`（无 DB/无协议变更）

## 1. 目标

- 文档打开时，路径栏右侧一个红心可收藏 / 取消收藏。
- 「我的文档」下多一个 `收藏` 目录，**分页**列出该用户收藏的文档。
- 收藏是**链接**：不复制正文、不复制元数据，被收藏文档改名 / 换目录后收藏项跟着走。
- 收藏是**个人数据**，不改变文档本身的归属、ACL、版本。
- 任何一次收藏夹请求都不是"全量扫 + 全量解析"：翻页只解析这一页，红心只查这一篇。

## 2. 非目标（YAGNI）

- 不做多级收藏夹 / 自定义分组 / 手动排序 / 自定义标签。
- 不做团队共享收藏夹（那是"书签库"，是新的共享资源，不是个人数据）。
- 不做收藏数徽标（虽然 `total` 便宜，但侧栏每一层都带计数就要多一次读；等有人真需要再说）、不做回收站里的收藏项、不做收藏变更的 MQTT 通知。
- **不加 MCP 工具**（理由见 §9）。

## 3. 为什么 doc_id 就是链接

现成事实，无需新机制：

| 操作 | doc_id | 收藏项 |
|------|--------|--------|
| `doc_move`（改名/换目录/换库） | 保持不变（`document_impl::move_doc` 只搬文件与索引条目） | 仍指向同一篇，路径按当下真值渲染 ✅ |
| `DELETE /docs/{id}`（软删） | 索引标记 `deleted`，正文进 `.trash/` | 该页跳过（链接保留，见 §6 死链策略） |
| `trash restore` | **铸新 doc_id**（`trash_impl::restore` 不复活旧 id） | 旧链接变死链 |
| 权限被收回 | 不变 | 该页跳过（不泄漏存在性），链接保留，权限恢复即回来 |
| 别人改内容 | 不变 | 红心与内容无关 |

所以收藏文件就是一份索引：`doc_id + 所在目录 + added_at`，读的时候按索引**解析**成当前名字与路径 —— 这就是"链接"。

## 4. 数据模型

`core/acowork-doc/src/types.rs`

```rust
pub enum LibraryKind { /* … */ UserFavorites }   // is_platform() 自动为 true

pub struct FavoriteLink {
    pub doc_id: DocId,
    /// 索引位置：收藏时该文档的父目录。读一页时按它读那一个目录的
    /// library.json，命中即 O(1)；文档搬走后这一条会落空 → 本页合并成
    /// 一次批量扫纠正并回写（见 §6）。只存位置、不存名字：名字与时间必须
    /// 取当下真值，否则改名/编辑后收藏夹会显示旧标题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir_id: Option<DirId>,
    pub added_at: DateTime<Utc>,
}

pub struct LibraryIndex {
    // …
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub favorites: Vec<FavoriteLink>,   // 只有 UserFavorites 目录会写；顺序 = added_at 倒序
}

pub struct TreeNode {
    // …
    #[serde(default, skip_serializing_if = "LibraryKind::is_standard")]
    pub kind: LibraryKind,   // 让 /tree 自己就知道列的是哪种节点
}
```

两个 `skip_serializing_if` 保证**已存在的 `library.json` 一字节不变**（该文件的既有不变量）。

## 5. 磁盘形态：真目录，虚拟内容

```
Documents/                          kind = UserDocs
└── u-alice/                        kind = UserHome      acl = [u-alice: edit]
    └── dir-7f3a…/                  kind = UserFavorites acl = [u-alice: edit]
        ├── library.json            { "favorites": [ {"doc_id":"doc-…","dir_id":"dir-…","added_at":"…"} ] }
        └── (没有任何 .md —— 永远为空)
```

路径段 = `Favorites`（ASCII，与 `Documents` / `Projects` 同规矩），显示标签走前端 i18n（`doc.library.favorites` = 收藏）。

为什么是"真目录"而不是保留字伪 id：

- 复用现成的平台节点机制 —— `refuse_platform_node` 已经拒绝 rename / move / copy / delete，`path_of` / 面包屑 / `/tree` / `/dirs/{id}` 全部零改动。
- 不必给 `validate_dir_id` 开特例，也就省掉"在每个目录写路由上补一条保留字 403"这一类长期漏洞源。
- 启动 reconcile 只修复 `files[]`，不碰 `dirs`，空目录不会被清掉。
- 代价：磁盘上多一个空目录。仅此。

**收藏项绝不写进 `files[]`**：`reconcile_on_startup` 会把"索引里有、磁盘上没有"的项标成 `deleted` —— 那是数据丢失。

## 6. 读/写不变量与成本模型

`FavoritesService`（trait + impl）：

1. **写路径不扫描**：`set(doc_id, on)` = 「读本目录 `library.json` → 增/删一条 → 原子写回」。唯一例外是 `add` 时撞到 500 上限：此时做一次全量解析清理死链后重试，所以常规点击零扫描、异常路径自愈。
   - `add` 本来就要过 `AclRole::View`（文档级闸），而 `AclService::doc_effective` 内部就是 `locate_doc`（一次全扫）—— 顺手就能拿到父目录写进索引位，**不额外多一次扫描**。
2. **收藏文件就是索引**：翻一页只读这一个文件 + 页内各条指向的目录，不再全库找文档。
   - `favorites[]` 里每条存 `dir_id`（收藏时的父目录），这就是索引项；读一页 = 1 次读收藏索引 + 对本页每个**不同父目录**读一次它的 `library.json`（一个目录里常有多篇收藏，所以次数通常 < limit），命中即得当下的 `DocMeta`。
   - 固定窗口 `[offset, offset+limit)`，不做"往前扫直到凑满一页"：页成本天然有上界（≤ limit 次目录读 + ≤1 次批量扫），也就不需要额外的推进预算。代价是某页可能少于 `limit` 条（里面有条目已死或无权限），页码结构仍然精确。
   - 索引项的 `dir_id` 过期（文档收藏后被搬走）只影响那一条：本页所有过期项合并成**一次** `locate_docs` 批量扫描纠正，不做 N 次。`deleted` 命中不算过期 —— 那是删了，不是搬了，不需要扫描。
3. **鉴权按父目录分组**：不做逐项 `acl.check(Doc)`（每次都是一次 `locate_doc` = 全扫）。用本页拿到的 `dir_id` 分组，每个**不同父目录**算一次生效 ACL，再复用 `AclService` 已有的 `file_visible` 语义逐项判定。成本 = O(不同父目录数 × 祖先链深)。
4. **两把闸**：写要 `AclRole::Edit` 在 favorites 目录上（本人），要 `AclRole::View` 在目标文档上。被过滤掉的项不删除、不报错、不泄漏存在性。
5. **死链：翻到就清，否则只在撞上限时清**。删除 / 回收站恢复导致的死链，在它被某页解析到时（同一个 `DocLocks` 保护下，随该页的结果一起写回，同时把过期 `dir_id` 修正）就被剔掉 —— 这让 `total` 随浏览收敛，也不需要为清理单独扫一次。用户长期不翻的尾部由「撞上限时清理」兜底。**无权限项不清**：文档还在，只是这个人暂时看不到，链接要留给权限恢复后。
   - 「翻到就清」是读路径上唯一的写：只在真的解析到死链时发生，幂等、有锁、每次最多一页窗口的量。不做它，`total` 会长期虚高、末页长期为空。

并发：`DocLocks::acquire(favorites_dir_id)` 包住收藏列表的读-改-写（与正文写入同一把分片锁）。

### 成本模型（这才是"不分页就贵"的量化）

| 操作 | 索引读次数 | 全库扫描 |
|------|-----------|---------|
| 红心点击（add） | 1（favorites 目录）+ 父目录链 | 1 次（View 闸自带，无法避免） |
| 红心点击（remove） | 1 | 无 |
| 打开一页收藏（20 条，索引全部命中） | 1 + ≤20（各自父目录）+ 不同父目录数 × 链深 | 无 |
| 打开一页收藏（有 n 条被移动过） | 同上 | 1 次（批量解析全部失效项） |
| 打开文档（红心状态） | 1（favorites 目录） | 无 |
| 撞 500 上限时 add | 1 + 全库扫描 1 次 | 1 次（罕见，自愈） |

反例（本方案刻意不做的两件事）：每次列收藏都全量解析 500 条；每篇文档都往响应里塞一个"是否收藏"而需要逐篇定位。

## 7. HTTP 契约

| method | path | 语义 | 鉴权 |
|--------|------|------|------|
| PUT | `/api/doc/docs/{id}/favorite` | 收藏（幂等） | doc View |
| DELETE | `/api/doc/docs/{id}/favorite` | 取消收藏（幂等） | doc View |
| GET | `/api/doc/tree?dir_id={favorites}&offset=0&limit=20` | 收藏夹一页 | favorites dir Edit（admin 旁路） |
| GET | `/api/doc/docs/{id}` | 响应新增 `favorited` 字段 | 既有 |

两个写接口同形：`{ "favorited": true }`。

### 分页（页码，随机访问）

只给 `dir_id == <favorites>` 这一支，其余 `/tree` 语义一字不动：

- query：`offset`（默认 0）+ `limit`（默认 20，最大 100，超出钳到上限而不报错）。
- 响应在 `TreeNodeDto` 上多一个**只在收藏夹出现**的字段：`total`。
- `total` = **存储条数**（`favorites.len()`），O(1)：读文件时就已经在手里，不解析任何一条，因此**不需要全量扫描**。客户端据此算页数：`pages = ceil(total / limit)`，页码 = 随机访问 `offset = (page-1) * limit`。
- 页码语义要求随机访问，所以用 `offset` 而不是游标；一次翻页的成本 = 那一页窗口的解析成本（§6），与 `total` 无关。
- `total` 可能短暂偏高：一是**尚未翻到的死链**，二是**无权限项**（那条链接有意保留，权限恢复后还能回来）。表现是末页偏空或某页少几条，不会错位、不会丢条目。为了让 `total` 随时间收敛，翻到哪页就顺手清掉那一页里的死链（§6 第 5 条）。
- `offset` 越过 `total` → 空 `files` + 正确 `total`，不报错。

### 为什么不做"精确的可见总数"

精确可见数 = 每条都要定位 + 算生效 ACL，也就是全量解析。为了那点精度把"翻页不扫全库"推翻不值得：`total` 只驱动页码，多一页少一页不改变任何数据行为。

### 红心状态：`favorited` 挂在文档读接口上

`GET /docs/{id}` 的 `DocRead` 新增 `favorited: bool`（`#[serde(default)]`，由 handler 填写，成本 = 读一次自己的 favorites `library.json`，无扫描）。不再用 `GET /user-docs` 一次性下发全部 id 集合 —— 那既是全量数据的第二份副本，也只有"文档头红心"这一个消费方。`doc_read`（MCP）不填该字段：MCP 的 actor 不是真人（§9）。

### 收藏夹 `/tree` 的一页

`files[]` = 本页解析后的 `DocMeta`（id / name / version / updated_at 均为**当下真值**）+ 新增可选字段 `DocMeta.path`（真实人类路径 `研发/纪要.md`，列表 UI 用它显示"这篇在哪"；打开文档仍只用 `doc_id`）。`dirs[]` 恒为空，本页按 `added_at` 倒序。

### 上限：每人 500 条

按**存储条数**判定（不是可见条数 —— 统计可见数就是全量解析）。超出返回 `BadRequest`，文案提示先清理。500 × ~90B JSON ≈ 45KB 的单文件，仍然只是"读一个 JSON"，不构成扫描成本；它存在的意义是给"撞上限清理"这次扫描一个上界，并给用户明确的行为边界。

## 8. 前端（`apps/acowork-desktop`）

| 文件 | 改动 |
|------|------|
| [lib/doc-types.ts](apps/acowork-desktop/src/lib/doc-types.ts) | `kind` 并集加 `user_favorites`；`DocMeta.path?`；`DocRead.favorited?`；`TreeNode.kind?` / `total?` |
| [lib/userDocs.ts](apps/acowork-desktop/src/lib/userDocs.ts) | `LIBRARY_LABEL_KEYS.user_favorites = "doc.library.favorites"`；`isPlatformNode` 加 `user_favorites`（隐藏改名/移动/删除入口） |
| [lib/doc-api.ts](apps/acowork-desktop/src/lib/doc-api.ts) | `getTree(dirId, { offset, limit })`（可选参数，其它调用方不变）；`setFavorite(docId, on)` |
| [stores/doc/treeStore.ts](apps/acowork-desktop/src/stores/doc/treeStore.ts) | 收藏夹按页取：`loadFavoritesPage(page)` 用 `getTree(dirId, { offset: (page-1)*limit, limit })`，结果 + `total` 存进 `nodes[fav]`（不做跨页累积，页码即随机访问） |
| [stores/doc/editorStore.ts](apps/acowork-desktop/src/stores/doc/editorStore.ts) | `toggleFavorite()`：乐观翻转 `doc.favorited` → 失败回滚 + toast → 成功后失效收藏夹节点缓存（不预取） |
| [views/doc/DocPathBar.tsx](apps/acowork-desktop/src/views/doc/DocPathBar.tsx) | 面包屑右端、`ReviewQueue` 左侧加红心按钮（`Heart`，已收藏 = 实心 + `aria-pressed`） |
| [views/doc/LibraryOverview.tsx](apps/acowork-desktop/src/views/doc/LibraryOverview.tsx) | 收藏夹是**虚拟目录**：`kind == user_favorites` 时隐藏「新建文档 / 上传 / 拖入」；分页器样式复用现有的（`PAGE_SIZE = 20` 与 §7 的 `limit` 对齐、页码 + 区间文案都在），只把"从已加载数组切片"换成"页码变化就 `loadFavoritesPage`"；空态文案引导"点开文档点红心" |
| [views/doc/DocTreeSidebar.tsx](apps/acowork-desktop/src/views/doc/DocTreeSidebar.tsx) | 目录图标：`dir.icon ?? KIND_ICON[dir.kind]`，`heart` 加进 [lib/libraryIcons.ts](apps/acowork-desktop/src/lib/libraryIcons.ts) 字形表 |
| i18n | `doc.library.favorites`、`doc.favorite.add` / `doc.favorite.remove`、收藏夹空态（页码/区间文案复用现有 key） |

侧边栏不需要任何"合成节点"代码：`Favorites` 目录是服务端 `resolve()` 时建出来的真节点，随 `/tree` 正常下发，`dirLabel` 已按 kind 走 i18n，`dirBreadcrumbPath` 已按 `nodes[*].dirs` 反查父链 —— 打开收藏项时面包屑显示 `我的文档 / 收藏 / 文档名`，对用户诚实。

## 9. 为什么不加 MCP 工具

MCP 侧的 actor 是**agent 实例 UUID**（`doc_proxy` 只透传可信的 `X-MCP-Actor`，`x-app-user` / `x-actor` 在 MCP 路径上被剥掉），而 REST 侧的 `X-Actor` 才是真人 user_id（`doc_proxy` 注入 `AuthContext.effective_user_id`，local 模式为 `human`）。所以：

- agent 收藏 → 落进"那个 agent 自己"的收藏夹，人类界面永远看不到，等于写了个黑洞；
- 让 agent 读人类的收藏夹 → 同理会读到另一个 key，答非所问。

两条都是错的行为，不如不做。真要做，最小正解是**先打通身份**：Runtime 发起 doc MCP 调用时带上会话所属 user（Gateway 注入可信 `x-user-id`，与 REST 路径同一来源），收藏仍按 user 存；那时只需加一个 `doc_favorite`（`{ref, favorite?: true}`，一个动词覆盖收藏/取消）+ 让 `doc_list path="~"` 解析到调用者个人目录。这属于 runtime/gateway 的改动，不在本特性范围内。

## 10. 验证

1. `core/acowork-doc/tests/favorites_api.rs`（新，集成）：收藏 → `/tree?dir_id=<fav>&limit=2` 出现、`path` 正确、`total` = 2；`offset=2` 返回空页而 `total` 不变；把文档 `move` 到另一个库 → 收藏项仍在、`path` 已更新（证明是链接，且索引位置被纠正）；`DELETE` 文档 → 该页不再出现、`total` 掉 1、`library.json` 里链接已被清掉；换一个 `x-actor` 看 → 空页；对无 View 权限的文档收藏 → 失败；`GET /docs/{id}` 的 `favorited` 在收藏前后翻转。
2. `service/favorites.rs` 内嵌单测：重复收藏幂等；满 500 时用"一堆死链 + 撞上限"构造 `add` → 清链后写入成功；`limit` 钳到 100；一页 20 条全为死链时只清这 20 条、`total` 从 20 掉到 0，不触碰其余条目。
3. `stores/doc/treeStore.favorites.test.ts`（新，仿 `treeStore.userDocs.test.ts`）：乐观翻转 + 失败回滚；翻到第 2 页只请求该窗口（断言 offset/limit），不重复请求第 1 页。
4. 性能自检（`#[ignore]` 手工用例，不进 CI）：500 条收藏 + 200 个目录，量「打开一页（全部提示命中）」与「一页含 5 条被移动」的耗时/读盘次数，把数字填进 §6 表格，超出翻转条件（§11）就改设计而不是靠感觉。

## 11. 天花板与翻转条件（代码里留 `ponytail:` 注释）

- 一页含失效提示时会有**一次**全库索引扫描（O(目录数)），不是每条一次。想消掉它就得让移动操作回写所有收藏者的提示位（写放大换读延迟），现在不做。
- 一页里若有多条死链/无权限项，该页返回的条数会少于 `limit`（窗口固定，不往前凑）。翻转条件：实测出现"连续两页为空" → 把"翻到就清"升级成后台全量清理一次。
- 索引项只存位置、不存标题/时间，所以打开一页会读页内各条所在目录的 `library.json`（≤ limit 次小读）。反过来把标题也存进索引能让一页只读 1 次，但文档改名后收藏夹会显示旧标题 —— 一个假的数据换一次小读，不做。
- `offset` 是存储下标：翻页中新增/删除一条收藏会让后面的页错位一条。客户端切换收藏状态后失效缓存并回到第 1 页（正常操作不会边翻页边改），代价小于 keyset 游标的复杂度（同一毫秒多条收藏让 `added_at` 游标本身就不可靠）。
- 回收站恢复铸新 doc_id → 旧收藏变死链，靠"撞上限清理"和"重新收藏"消化（要根治得改 `trash_impl::restore` 保留 id，是另一个决策）。
- 收藏夹 `/tree` 会多读一次该目录的 `library.json`（`list_tree` 已读过一次但没把 `favorites` 带出来）。一次小 JSON 读，不值得改 `TreeNode` 的公共形态。

## 12. 实施顺序

1. 模型 + `store/library.rs` 批量解析（`locate_docs`）+ `FavoritesService` + 单测（`cargo test -p acowork-doc` 绿）。
2. 路由（2 条写路由 + `/tree` 分页分支 + `DocRead.favorited`）+ 集成测试。
3. 桌面端（api → store → 红心 → 收藏夹页码 → 侧栏图标 → i18n）。
4. 文档：`docs/module-design/zh` 的 doc 服务补一节"收藏"。
