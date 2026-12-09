# ADR-129 上下文分支：主动归档、作业归一与归档卡片

- **状态**: Accepted
- **日期**: 2026-02-15
- **决策者**: 架构组
- **取代**: ADR-032（`context_recall` 的取回入口与预算）；子代理方案的 `RetainedContext` 侧账本与「结果常驻主干」
- **修订**: ADR-061 §13.2（不变量措辞）
- **相关**: ADR-082（会话 SQLite 侧账本）、ADR-101（Memory 服务边界）、ADR-106 / ADR-107（轮投影与聊天气泡）、ADR-126（shell 软让出）

## 背景

运行时里原本有三套互不相识的「别把上下文撑爆」机制：L1–L5 分级压缩、ADR-032 的 `context_recall`、
子代理的 `RetainedContext`。它们做同一件事——把「已完成但可能还要被问到」的历史折起来——代价各异：
压缩是 O(span) 就地重写且保真度由压缩器单方面决定；recall 与压缩产物一对一绑定；子代理结果作为
`User` 通知行常驻上下文、永不退场。

三方都没解决的是**语义**：压缩是**被动**的，只知道上下文快满了，不知道哪一段工作已经结束。归档是
**主动**的：一段有头有尾、边界清晰的阶段性工作（与一次 subagent 任务同构）结束后，才值得收起来。
因此归档**不由阈值发起**，而由模型在提示词引导下主动调用。

## 决策

### 一、归档是模型调用的工具，工具内没有任何模型调用

`context_archive` 是模型的一次工具调用，`goal` / `conclusion` / `evidence` 三个参数就是归档产物本身。
工具只做文件与索引事务：**不调用模型、不摘要、不选边界**。运行时也**不在阈值处替模型归档**——那等于把
「什么时候折起来」退化成压缩的被动语义，并且多一次隐式 LLM 调用（成本与不确定性都更高）。

### 二、索引与投影只在归档时变化

索引 `index.jsonl` 与投影（喂给模型的目录）位于上下文**最前面**，它们每变一次，从那一行往后的 prompt
缓存全部失效。所以：

- **subagent 结束不写索引、不重渲染投影**，只在主干顺序 append 一行通知；
- **归档时只做一件与索引有关的事**：把这段时间攒下的 `J-*` 连同本次 `B-*` 一次性 append；
- 一个归档周期内索引最多追加一次、投影最多重渲染一次。

### 三、存储形态：归档 = 把那段从日志里搬走

- 归档**真的搬走**主上下文的那一段：先写 `branches/B-*.jsonl` 审计副本，再把
  `conversations/{sid}.jsonl` 截断到 `keep_from_offset`。归档之后日志里只剩**未归档**的部分，
  分支文件是被归档跨度**唯一**的一份，不是副本。
- 因此两侧严格线性、永不交错：**每一次归档都发生在日志现存内容之前**。拼接规则只有这一句，
  没有锚点、没有边界推断、没有去重。实时会话与历史会话走同一条读路径。
- 截断会作废 ADR-106 D4/D5 轮投影的位置下标（`RoundRecord.user/answer` 是单文件内下标）。
  这个后果由 `ConversationWriter::truncate_front` 一处兜住：重建日志索引、删掉
  `{sid}.jsonl.rounds` 侧表让下次读取从存活行重建、清掉压缩偏移。这也是截断必须是归档事务
  **最后一步**的原因——其它读者依赖的东西先修好，提交才返回。
- 归档的跨度**取自内存主干**（窗口阈值保证被归档的内容一定在内存），不去读整份日志。
- 分支存储独立成目录，与主日志互不影响：

```
{work_dir}/conversations/
  {session_id}.jsonl            # 未归档的会话日志，只 append（归档时丢前缀）
  {session_id}/
    index.jsonl                 # 每分支一行，append-only，最前面是它喂给模型的窗口
    branches/B-00007.json       # 模型原文：{goal, conclusion, evidence[]}
    branches/B-00007.detail.md  # 渲染视图（给人看，永不回读解析）
    branches/B-00007.jsonl      # 被归档跨度的原文审计副本
    jobs/J-00003.jsonl          # 作业请求与结果原文
    jobs/J-00003.result.json    # 子代理原文：{goal, conclusion, evidence[], quality}
    jobs/J-00003.result.md      # 渲染视图
```

### 四、结构化契约（一份 schema，三处复用）

```json
{ "goal": "这一段要干什么", "conclusion": "结果/决策/未决项", "evidence": ["位置 —— 结论性事实"] }
```

- `goal`：阶段目标，一段话。
- `conclusion`：结论、决策、未决项；每条一句。
- `evidence`：**带位置的结论性事实**，每条必须含定位符（`path:章节/函数`、反引号命令、行号），
  只写「改了什么 / 验证了什么 / 还差什么」，不写调研与分析过程；中间环节可省，因为原文在审计副本里。
- `brief` 由程序拼接为 `goal → conclusion`，模型不写模板；上限 512 字，**只拒绝、不截断**。

`context_archive` 的三个参数就是这个 schema，子代理的最终回答也是这个 schema，两者共用一个校验器：
三字段非空、`evidence` 至少一条、每条含定位符。**不做文字/标题匹配**，因此没有多语言问题；展示用的
`.detail.md` / `.result.md` 按会话语言渲染且永不回读。唯一的文字规则是拒绝过程叙述（只标记
`quality: verbose`，不拒绝）；强制收尾导致不是合法 JSON 时记 `quality: unstructured`，brief 回落首行，
内容永不丢失。

### 五、归档事务（无模型调用）

1. 前置：会话有主干、至少一个完整往返、无 in-flight 轮次；否则返回失败文本让模型继续。
2. 校验三参数；不合格**磁盘零变化**。
3. 写 `branches/B-NNNN.json` + `branches/B-NNNN.detail.md` → fsync。
4. 从内存主干取跨度，写 `branches/B-NNNN.jsonl`（审计副本）→ fsync。
5. **提交点**：一次 append 索引行——未入索引的 `J-*`（按结束顺序）在前，本次 `B-*` 在后——一次 fsync。
6. 工具轮末尾（`apply_branch_commits`，在本轮结果行写盘之前）：日志
   `truncate_front(keep_from_offset)` 丢掉已归档跨度 → fsync——不写锚点行、不做边界推断，日志留下的
   就是没归档的；内存清零为 `[system 头部] + [投影]`；随后发 `archive_complete` 门铃（payload 只有
   `branch_id`，QoS 1、非 retained）——界面据此**重读**，不是追加。
7. 本轮 `context_archive` 自己的 `tool_result` 行不落盘：那张卡片就是这一行，留下只会成为与被截断的
   `tool_call` 失配的孤儿行。模型仍通过 history 拿到工具结果。

崩溃安全：3/4 之间 → 只有 detail 没有原文，不入目录、留盘告警；4/5 之间 → 两件套齐全但无索引行，
开档自愈成索引行（brief 从 `conclusion` 拼、`evidence` 从 `.json` 读）；5 之后 → 一致；第 6 步未完成 →
下次开档按索引重渲染投影并重放日志尾部，不丢内容。

### 六、作业（subagent）归一

一次 subagent 任务**就是**一段可归档的工作，边界由父代理显式划出：

- **执行期**：子代理按自己的上下文预算跑（目标驱动的 checkpoint 截断 + 工具结果总量上限 150 KB），
  过程不进索引。
- **结束时**（不是归档时）：分配 `J-NNNN`，写 `jobs/J-NNNN.jsonl`、`jobs/J-NNNN.result.json`、
  `jobs/J-NNNN.result.md`。进索引所需数据此刻已齐；索引行是 `.result.json` 的确定性函数。
- **主干只 append 一行** `[subagent finished] J-00003 · brief`：不写索引、不重渲染投影。
- **归档时**把未入索引的 `J-*` 与本次 `B-*` 一起 append。
- `context_recall` 同时认索引行与 `jobs/*.result.json`，job 一结束即可取回。

子代理的输出契约由**提示词 + spawn 参数**共同约束：系统提示词固定要求以该 JSON 作答，
`context_subagent_spawn` 的 `prompt` 参数描述要求调用方写明目标、边界、完成判定与该输出格式。

### 七、引导（不花钱的那一半）

- 工具描述与系统提示词说明何时该归档（阶段结束、有头有尾、换话题之前）与何时不该（工作未完成、
  结论未形成）。
- **窗口到 80%** 时注入一条 user 消息，明确强制本轮先调 `context_archive`，不夹带别的任务。
- 引导失败**回落 L1–L5 压缩**（内存上的被动兜底，与归档互不干扰，之后仍可归档）。

### 八、取回预算

`context_recall` 对 `B-*` / `J-*` 统一入口：默认只返 `goal` + `conclusion`（≤400 tok）；`full=true`
返全部 `evidence`（≤4000 tok，超出明确标注）；单轮 ≤2 次；会话级软阈 20% / 硬阈 40% 窗口。
`context_list` 负责窗口之外的分页（单页 20，上限 100，单轮 2 页）。

### 九、前端呈现：归档卡片按需加载

归档产物同时是**聊天呈现**：`goal` / `conclusion` 天然构成一对 user/assistant 气泡。

- **L1（默认）**：`goal` / `conclusion` 就是消息流里的两条消息，不再挂在一条工具行下。
- **L2（展开）**：`evidence` 列表，逐条可核对。
- **L3（再展开）**：归档原文的只读分页。

**归档卡片不来自工具行。** 归档提交后那段（含 `context_archive` 的自己那几行）就离开了日志，
同一次调用在历史会话里根本不存在——拿工具返回去渲染卡片，等于把前后端焊在一起，且实时与历史
必然两套逻辑。渲染源是**归档记录**：读侧中间件 `transcript/stream` 把 `index.jsonl` 展开成
`goal`（user）与 `conclusion`（assistant）**两条消息**，拼在日志现存内容之前，一条消息流喂给
前端。这一点**只在视图层合成，不改持久化数据**：归档本质上不是用户轮次（subagent 的目标是
agent 给的），把它写成 user 行会让磁盘撒谎。

| 层 | 数据来源 | 加载时机与上限 |
|---|---|---|
| L1 | `stream` 合成的一对气泡（`index.jsonl` → `branches/B-*.json` 的 `goal`/`conclusion`） | 随 `/messages` 分页一起返回，零额外请求。实时与历史同一条路 |
| L2 | `GET /sessions/{sid}/branches/{id}` 的 `evidence` | 展开才请求，按 id 缓存，一张卡一次 |
| L3 | `GET /sessions/{sid}/branches/{id}/raw?offset=&limit=` | 再展开才请求，每页 50 行，只读不预取 |

因此**没有**「归档列表」接口：归档随消息流一起到，不存在的请求不会拖慢首屏，也不会出现
「前端拼一份、后端存两份」的两套排序逻辑。折叠时不预取；展开显示骨架、失败只影响该卡并可重试；卡片行挂在 `VirtualRowList`，
`React.memo` 与稳定 id 按现行规则，展开状态是组件本地状态，不写 session、不触发整表重渲染。

**目录只在两处读盘**：session 加载时把 `index.jsonl` 整体读入内存（会话级，随会话销毁），以及
归档提交时刷新这份内存副本。`context_list` / `context_recall` 一律读内存，不重新解析文件。

### 十、模块归属

| 层 | 模块 | 职责 | 依赖规则 |
|---|---|---|---|
| 数据模型 | `conversation/`（现有） | 主日志读写、行、偏移、writer | **不认识分支** |
| 数据模型 | `branch/layout` | 分支存储：`index.jsonl`、`branches/`、`jobs/` | **不认识主干** |
| 数据模型 | `branch/contract` | `{goal, conclusion, evidence}` 与校验（纯函数） | 无 IO |
| 数据模型 | `branch/projection` | 上下文侧目录渲染 | 无 IO |
| 中间件 | `transcript/stream`（新增） | **唯一**知道「两份是一份」的地方：归档前缀展开成气泡对、逻辑序号、统一分页读取 | 只 import 两侧存储 |
| 中间件 | `rounds`、`http/rounds`、`http/branches` | 轮投影与卡片按需接口（L2/L3）都从 `stream` / `store` 读 | 不直接摸存储 |
| 中间件 | `branch/recall`、`tools/context_branch` | 模型侧取回预算与三个工具 | 走 host 快照 |
| 业务 | `agent/archive`、`agent/jobs`、`agent/context_branch_host` | 归档事务、作业落地、每轮 host 与清零时机 | 组合以上两层 |
| 业务 | `tools/subagent`、`prompt` | 子代理输出契约、80% 引导 | 文案与约束 |

硬规则：两侧存储互不 import，跨存储的拼接只能发生在 `transcript/stream`；前端不存在两套数据模型，
卡片是分支存储的投影、聊天流是 `stream` 的投影，两者都是终态、不可变、可 memo。

## 被否决的替代方案

| 方案 | 否决理由 |
|---|---|
| 运行时在阈值处自己选边界并调模型摘要 | 与压缩同构：模型既不决定边界也不该被工具牵着走，还多一次隐式调用 |
| 归档时切 span、保留最后一轮 | 切分破坏阶段性工作的完整性；「已归档」与「还在主干」语义重叠，压缩已如此 |
| 归档用自由文本 + 文字匹配校验 | 多语言/中英混排无法可靠匹配；结构化 JSON 才能让校验与渲染分离 |
| 会话日志按段轮转（`seg-*` + rename） | 会改掉 ADR-106 D4/D5 依赖的单文件坐标语义，执行块、搜索、导出全部要动；存储压力把读侧正确性拖下水 |
| subagent 结束即写索引 | 索引在上下文最前，中途追加会打碎整段 prompt 缓存 |
| 子代理结果只在归档后才可 recall | 结果已落盘，等到下次归档纯属延迟 |
| 前端一次性拿全部归档卡片 | 卡片数量随会话增长线性膨胀；视口分页 + 逐级懒加载是 explore 块已验证的策略 |

## 后果

**好处**

- 归档 O(span) 且只写一次审计副本，日志与读侧完全不变；执行块、搜索、导出不受影响。
- 索引与投影每个归档周期只变一次：子代理收尾不再打碎 prompt 缓存。
- 归档与作业一套布局、一套 schema、一套校验、一套取回。
- 同一份 `{goal, conclusion, evidence}` 同时服务上下文索引与聊天呈现，前端拿到的是熟悉的轮投影形状。

**代价**

- 依赖模型真的会调工具；引导失败只剩压缩兜底，长会话质量取决于提示词。
- 日志只增不减：被归档的跨度在磁盘上占两份（日志 + 审计副本），这是用存储换读侧零改动。
- 主干清零后「刚才那段」不再逐字在上下文里，只能 recall；`evidence` 的位置质量直接决定可用性。
- 80% 的强制消息占一次 user 位置，可能让该轮分心。

**回滚**

没有 `index.jsonl` 即退化为「历史全在上下文里」，压缩照旧；注销三个工具即停用归档，分支文件不在任何
读路径上。

## 实施

数据模型 `core/acowork-runtime/src/branch/{layout,contract,projection,recall}.rs`；中间件
`core/acowork-runtime/src/transcript/stream.rs`、`rounds.rs`、`http/{rounds,branches}.rs`；业务
`core/acowork-runtime/src/agent/{archive,jobs,context_branch_host}.rs`、
`core/acowork-runtime/src/tools/{context_branch,subagent}/`；前端
`apps/acowork-desktop/src/components/chat/`（归档卡片按需展开，复用 `VirtualRowList` 与轮投影缓存）。