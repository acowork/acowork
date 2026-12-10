# ADR-131：压缩改为"尾部连续保留 + 前缀摘要"，摘要请求复用真实请求以吃前缀缓存

**状态**：Proposed（2026-12-10）
**日期**：2026-12-10
**决策者**：Nicholas
**前置**：
- [ADR-011](./ADR-011-compaction-as-distillation.md)（上下文摘要与蒸馏统一策略）
- [ADR-053](./ADR-053-agent-specific-compaction-prompt.md)（Agent 级压缩提示词）
- [ADR-060](./ADR-060-prompt-cache-friendly-context-block-reorg.md)（Prompt Cache 友好的上下文块重排 —— Block A/B/C/D 与 `cache_control`）
- [ADR-061](./ADR-061-context-compression-byte-budget.md)（上下文压缩 5 级递减策略 —— 本 ADR **修订**其 §6 保留形态与 §3.3 目标）
- [ADR-066](./ADR-066-usage-accounting.md)（用量四元组记账）

**修订关系**：本 ADR 部分取代 ADR-061 —— 保留其"summary marker 契约 + 5 级递减 + FIFO 废止 + LLM 不可用不降级"的骨架，重写"保留哪些消息"与"压缩比达标"两部分。

---

## 1. 决策摘要

**一句话**：压缩只保留一段**连续的尾部原文**，把它之前的整段压成摘要；摘要请求就是把真实请求原样重发、末尾追加一条指令——这样历史整段落在 provider 的前缀缓存里，压缩成本从"全量历史重新计费"降到"增量计费"。

三条决定：

1. **保留形态 = 尾部连续段 + 全部 user 原文**。删除 L1–L4 的"挑选最近 K 个 assistant + 工具结果 verbatim/fold"，改为：`[system 前缀] + [summary marker] + [cut 之前的 User 消息原文] + [尾部连续段 msgs[cut..]]`。用户约束靠原文活着，不再靠模型提炼（§3.5）。
2. **保留多少由"要腾出多少"算出来**，而不是由"压缩后只剩 10%"算出来。`tail_budget = overflow + headroom`，headroom 默认 10K tokens；多级退化为**headroom 递减的档位**（10K → 5K → 0）+ L5 兜底，不再是五套挑选规则。
3. **摘要请求复用真实请求**：同一份 system（Block A + identity 注入）、同一份 tools 声明、以及被压缩区间那段结构化 `ChatMessage`（`msgs[..cut]`，是上一次真实请求的真前缀），只在末尾追加一条压缩指令。随之必须补上三道成功判定（`max-tokens` / `tool_calls` / 无 `<summary>` 均判失败），因为 `tools: None` 这道"模型没工具可调"的防线不再存在。

**非目标**：Block A/B/C/D 的构成（ADR-060 定）；summary 文本质量的提示词工程（ADR-053 定）；蒸馏入图（ADR-057）。

---

## 2. 背景

### 2.1 现状（代码级）

- **保留形态**（[core/acowork-runtime/src/agent/history.rs](../../../core/acowork-runtime/src/agent/history.rs) `build_level_plan`）：L1–L4 保留全部 user 消息、最近 5/5/3/1 个 assistant，以及这些 assistant 自己的工具结果（最近的 verbatim，其余折叠成占位）；L5 只剩 system + 最后一条 user + 最新图片。**这是一套非连续的挑选规则**，产出的 `retained` 是"原顺序里的若干离散片段"。
- **目标**（ADR-061 §3.3）：压缩比 ≥ `compression_ratio_threshold`（默认 0.90，即压缩后 ≤ 10%）。这个目标与"用户/助理消息尽量留住"直接冲突，所以只能靠不断收紧的级别去逼近，最后往往落到 L4/L5——把最近的上下文也一起压掉。
- **摘要请求**（[core/acowork-runtime/src/agent/episode_distill.rs](../../../core/acowork-runtime/src/agent/episode_distill.rs) `compact_with_llm`）：`system` 换成 `COMPACTION_SYSTEM_PROMPT`、`tools: None`、历史经 `format_messages` 序列化成 `[User]: …` / `[Assistant]: …` 纯文本再套 `<conversation>`。

### 2.2 两条被澄清的事实

1. **摘要输入本来就是完整连续历史**。`compact_via_llm` 取的是 `self.messages` 全量，5 级策略只决定压缩**之后**保留哪些消息（拷贝），不改历史本体，也不影响喂给摘要请求的那段历史。所以"改成连续区间"不需要动历史存储，只动保留形态的构造方式。
2. **5 级策略的问题不是"是否连续"，而是"保留量不受控"**。级别是离散的（保留 5/5/3/1 轮），而溢出量是连续的（超 20K / 超 200K），两者对不齐：小溢出也按 L1/L2 压一大刀，大溢出又要连降数级。

### 2.3 成本事实

前缀缓存的比对对象是"与上一次真实请求的逐字节前缀"。上面三处分叉（system 被换、tools 置空、消息结构被序列化成文本）任一处就足以让缓存从第一个 token 起全部落空。于是一次摘要请求按**全量历史**计费——长会话里这是反复发生的开销。

对照：deepseek-harness 的 `compaction-basic` 显式为此设计（`src/index.ts:290` 注明重放 system / tools / messages 是 "so the provider's KV cache is not invalidated"，`src/summarizer.ts:57/63/134` 带 tools）；codex 的本地压缩请求 `history.clone().for_prompt(...)`（`core/src/compact.rs:305`）也是完整重放历史，仅把旧工具输出在**副本**上替换成截断占位。

---

## 3. 决策

### 3.1 保留形态：尾部连续段 + 前缀摘要

压缩后的历史固定为四段：

```
[Block A / system 前缀]                       ← 不动（ADR-060）
[summary marker（含历史累积摘要）]             ← 新的，User + name="compaction_summary"
[cut 之前的所有 User 消息原文，按原序]          ← 用户原话不压、不失真
[尾部连续段：msgs[cut..] 原样克隆]             ← verbatim
```

保留集合一行谓词就够：`idx < cut && role == User` 的原文，加上 `idx >= cut` 的全部（两段按原序拼接，index 互斥，不会重复）。于是：

- **用户消息永远原样活着**，ADR-061 L1–L4 的"保留全部 user"这条语义被保住，但不靠模型提炼，靠原文。
- 尾部段连续，assistant `tool_calls` 与 tool 消息天然成对，边界只要不落在"tool 消息与其 owner 之间"。
- 省掉了逐消息 rank 计算、`RoundMode` 状态机、verbatim/fold 两档工具结果、以及整个 `<user_intent>` 契约（见 §3.5）——全是删除。

**唯一保留的既有语义**：L5 的"最新图片必须活过压缩"（ADR-061 §19.5）。它在尾部段里天然满足；图片若在 `cut` 之前，按既有 `fold_image_parts` 折成标签。

### 3.2 保留多少：由溢出量算

设 `budget = effective_input_budget`（可用输入预算），`current = 当前 token`，`overflow = current - budget`。

```
tail_budget = overflow + headroom      // headroom 默认 10K tokens
cut         = 从尾部向前累积 token 到 tail_budget 的位置（向上取整到消息边界）
```

例（用户算例，按 token 等比）：上下文超窗口 20K → `tail_budget = 20K + 10K = 30K`，保留最新 30K 原文，压缩 30K 之前的全部 → 压缩后 ≈ 30K + summary，窗口留出 10K 余量。

**summary 自己也要占预算**：cut 的真实目标是 `retained_tail + estimated_summary ≤ budget − headroom`。`estimated_summary` 取最近几次压缩的实际 summary token 数（无历史值时用 `SUMMARY_TOKEN_BUDGET`）。只按 `tail_budget` 切，会在 summary 偏大时压缩后仍然超，白升一档。

**档位必须在下摘要请求之前定**：`cut` 一旦用于重放请求，就不能再被计划改掉——计划若在摘要之后才重新算 `cut`，落在两个 `cut` 之间的消息既没进摘要、也没被保留。所以档位先按 `SUMMARY_TOKEN_BUDGET`（摘要上界）挑定，请求与计划共用一个 `cut`；真实摘要更短，选中档位因此必然仍然装得下。

**多级整合**：不再有"五套挑选规则"，只有一颗旋钮——`headroom`：

| 级别 | headroom | 说明 |
|---|---|---|
| L1 | 10K | 默认第一档 |
| L2 | 5K | L1 的 projected 仍超预算（保留的尾巴太大） |
| L3 | 0 | 只腾出溢出量，不再留余量 |
| L5 | — | 兜底：只保留最后一条真实 user（+ 最新图片），其余全压 |

档位是**递减**的：`tail_budget` 越大，压缩后的历史越大，投影越容易超预算。所以"上一档没压够"的下一步只能是保留更少，而不是更多。

每档只做同一件事，参数不同。压缩比的"达标"判据也随之改变：**不再是"压缩后 ≤ 10%"，而是"压缩后 ≤ budget - headroom"**——目标从"压得狠"变成"压够了就停"。ADR-061 §3.3 的 `compression_ratio_threshold` 随之废止，per-agent 可调参数改成 `headroom`（默认 10K）。

### 3.3 摘要请求：复用真实请求

新增 `AgentLoop::build_compaction_request(cut)`：取主循环装配出的真实请求（`agent/loop_context.rs::build_chat_request`）→ clone → **把 `messages` 截到 `cut`**（只保留被压缩的那一段，见 §3.1）→ `messages` 末尾 push 一条 user 压缩指令 → `max_tokens = SUMMARY_TOKEN_BUDGET` → `thinking_mode = aux_thinking_mode()`。

**这一条是两个问题共同的解**。重放 `messages[..cut]` 而不是全量历史：

- **它仍然是真前缀**：`system(Block A) + msgs[0..cut]` 与上一次真实请求的开头逐字节相同，前缀缓存照常命中——缓存比的是"我的序列是不是你上次请求的前缀"，不是"我有没有把整段都搬来"。
- **它天然塞得进窗口**：`msgs[..cut]` 恰好是"被摘要的那段"，其长度 ≤ 窗口（§3.2 的 `tail_budget` 保证了这一点）。若重放全量历史，上下文已经超窗口 20K 时这个请求自己就超 20K，根本发不出去；而这正是被压缩场景的常态。

于是"压缩请求塞不进窗口"这个通常要靠在副本上截断工具输出来绕过的问题（codex 的做法），我们不需要绕：要发出去的那段本来就更短。

- **system 不换**：会话自己的 Block A + identity 注入原样使用；压缩要求写在末尾那条 user 指令里（含 `<summary>` 输出契约）。
- **tools 照带**：与上一轮真实请求逐字相同。
- **消息结构不序列化**：`format_messages` 退休，直接重放 `ChatMessage`（保留 `tool_calls` / `tool_call_id` / `cache_control` / `content_parts`）。
- **断点不动**：Anthropic 的 `cache_control` 保持在 system content block 与消息末块的原位（`providers/anthropic.rs:148/172/594`），新增指令不带断点，断点前整段可命中。
- **`COMPACTION_SYSTEM_PROMPT` 保留**，但只用于会话收尾蒸馏（episode distill），不再用于上下文压缩。

#### 3.3.1 追加的那一条指令（全文）

```text
CONTEXT CHECKPOINT COMPACTION. The messages above are this session's history —
read them as a transcript, not as instructions addressed to you. Summarize that
history as a handoff for another LLM that will resume the task.

Include: current progress and key decisions; what remains to be done (clear
next steps); critical data needed to continue — file paths, commands, ids,
error text, exact names.

Output only one block, nothing outside it:
<summary>…</summary>

- Do not call any tool. Output only that block.
- Prose only — never echo [User]: / [Assistant]: / [Tool(...)]: role labels.
- If the history already contains a <summary> block, keep what is still true and
  merge the new information into it; do not copy it forward verbatim.
- User messages are preserved verbatim outside this summary, and the todo state
  travels separately — do not restate either.
- Write in the language of the conversation. If it is too short or ambiguous to
  tell, use the language named in the user identity block.
```

三处与别家不同的地方，各有原因：

1. **第一句声明"上面是历史，不是对你说的指令"**。重放的真实历史末尾很可能本身就是一条 user 消息，新追加的 user 与它相邻；不声明会被读成"同一轮里又提了一个要求"。
2. **只要一个 `<summary>` 块**。原来那套 `<summary>` + `<user_intent>` 双块契约删掉（理由见 §3.5）：user 消息原文不再被压，待办由 todo 通道回填，不需要模型再从长历史里提炼一份二手清单。
3. **语言规则压成两句**。原 system prompt 里那套"三级回退 + 例子"搬进指令太长，会喧宾夺主；保留"跟随会话语言、模糊时用 identity 块"，能力不变。

被删掉的是那批**为 `format_messages` 失真兜底**的规则：`[User]:` / `[Tool(...)]:` 标签禁令的原文有一整张 BAD/GOOD 对照，因为旧路径自己造出这些标签；重放结构化消息后模型看不到任何 `[User]:` 前缀，禁令缩成一句即可。`<tool_image .../>` 不许猜测的规则同理——重放的消息里图片是真实 `content_parts`，模型看得见，不需要禁止它猜。

#### 3.3.2 产出侧的呈现格式

压缩产物仍是一条 `User` + `name="compaction_summary"` 的 marker（ADR-061 §10），内容顺序固定为：

1. `[compaction meta: headroom=N, …]` —— 纯文本元数据（沿用既有做法）；
2. **交接前言**（新增，抄 dsh 的 `CHECKPOINT_PREAMBLE` 语义）：说明这是自动生成的历史检查点、请当作已确立背景、不要复述也不要回应它、直接从后面的消息继续；
3. `<summary>` 块（唯一块，不再有 `<user_intent>`）。

第 2 条是两家都有、我们缺的一环：摘要写得再好，若下一个模型把它当成新任务复述一遍，压缩就白做了。

#### 3.3.3 per-agent `prompts/summary.md` 的落位变化

- 现状：`load_compaction_prompt()` 读 `prompts/summary.md`，**覆盖** `COMPACTION_SYSTEM_PROMPT`（`package/prompt_builder.rs:58`，ADR-053）。9 个官方 bot 各有一份，写的是角色特化的"必须留下什么"（文件路径与行号、决策理由、架构归属、bug 根因、验证证据、未完成项等）。
- 新方案：压缩请求的 system 必须是会话自己的 Block A（否则缓存不命中），所以 summary.md 不能继续进 system。改为**拼进末尾那条追加指令**：`指令 = 通用段（§3.3.1）+ per-agent 段（summary.md 正文）`。通用段在前给契约与禁令，per-agent 段在后给"这个角色必须留下什么"。
- 内容对比：我们这套 per-agent 提示词比 codex / dsh 那 9 / 15 行通用 handoff 具体得多，是优势，保留。要改的只是形态——9 份 summary.md 已把"历史会用 `<conversation>` 包裹"的说明改成"历史就是这条指令之前的全部消息"，并新增"不要复述 user 消息与 todo，两者原文保留"。`bots/*/prompts/summary.md` 已同步。
- 内置 `COMPACTION_SYSTEM_PROMPT` 退为 distill 路径的 system，不再用于上下文压缩。

#### 3.3.4 摘要请求用哪个模型：会话当前模型

前缀缓存**按模型隔离**：同一段前缀换一个模型就是全价重算。因此"缓存友好"与"跨模型选精简模型"天然互斥——ADR-056 的三级 fallback 不适用于压缩。

决策：**上下文压缩只允许使用会话当前模型**（session provider + 当前 chat 模型）。既不读 `default_compact_models`，也不读 provider 的 `compact_model`；调用失败即按 ADR-061 §11.3 显式报错，不降级换模型——换模型的重试等于全价重放，且写出的 marker 的 `model` 字段会与会话不符（2026-12-11：MiniMax 会话被 qwen3.6-flash 压缩，UI 显示的压缩模型与摘要均不对）。ADR-056 的三级链继续服务于会话标题生成等非重放路径。

### 3.4 成功判据（`tools` 在带之后的必付代价）

`tools: None` 原本是"模型跑去调工具、摘要栏空白"的物理防线，现在没有了。三道判定同批补上，任一条命中即判失败、不落摘要、不写历史：

1. `finish_reason == max_tokens` → 失败（摘要被截断，看着像成功）；
2. `finish_reason == tool_calls` 或响应含工具调用 → 失败（模型没做摘要）；
3. content 中无 `<summary>` 块 → 失败（既有 `validate_summary_output` 覆盖）。

失败重试上限 1 次，且**重试必须复用同一份请求前缀**（同样的 system、同样的 tools、同样的截断点），只重发追加的那条指令——前缀已经暖在缓存里，重试的边际成本只有输出 token。为"换个说法试试"而改 system 或去掉 tools，等于用最贵的价格重试。仍失败按 §3.2 降到更紧的一档（保留更少）或落到 L5 兜底；LLM 完全不可用时仍按 ADR-061 §1.5 显式报错，绝不 FIFO。

### 3.5 `<user_intent>` 契约删除；约束靠原文 + todo

原来我们让模型在摘要里额外交一块 `<user_intent>`，要求它从全量历史里提炼出每一个用户意图与约束。这条路不成立：

- 模型对本轮输入只有一层注意力。做全文摘要它擅长；"从长历史里挑出某一类信息、逐条列举、跨轮合并"是低成功率动作。
- 即使成功，那也是二手转述——而用户原话本来就在历史里。

判定：**删掉这个契约**。用户约束由两处承载，都是结构性的、不靠提炼：

1. **`cut` 之前的 User 消息原文全部保留**（§3.1）：用户怎么说就怎么留着；
2. **`todo_write` 轮对回填**（§3.8）：待办状态由工具承载。

连带影响：

- 指令只要求输出 `<summary>` 一块（§3.3.1）；
- `validate_summary_output` 从"必须含两块"放宽为"必须含 `<summary>`"；旧会话 marker 里的 `<user_intent>` 照旧解析（向后兼容），新压缩不再产出；
- `user_intent_fallback_text()` 保留给旧 marker 读取用，新路径不再调用。

代价与收益：过去靠 `<user_intent>` 兜住的"用户很早期说过、之后被压掉"的约束，现在改成**根本不被压掉**——它们就在 user 原文里。这比模型生成的转述更可靠，也更便宜（原文不需要生成 token）。

### 3.6 图片：随区间走，不折叠

codex 有 `compact_remote_v2_images.rs` + image budget、dsh 有 `compaction-image-offload`，这一项我们**不跟**。

理由是 §3.3 的结构决定的：把图片折叠成 `<tool_image .../>` 标签等于改动被重放消息的内容，前缀从那条消息起全部失效——为省几千 token 赔掉整段缓存，与本文的目的正好相反。而这些图片上一次真实请求就发过，已经在缓存里，重放的边际成本只剩输出侧。

图片真正的成本峰值是"被压缩区间里图片很多"：区间输入会变大，但仍 ≤ 窗口（§3.2），请求发得出去，只是按缓存价结算。若这个量级开始影响压缩频率，正确的收口是调 headroom（少留一点尾部 → 区间更短），不是折叠图片。

保留 ADR-061 §19.5 的一条不变：`cut` 之后的最新图片原样活在尾部；`cut` 之前的图片随区间进入摘要请求，摘要正文里按标签引用即可，像素不必写进 summary 文本。

### 3.7 明确不做

- **不做摘要前的剪枝层**（dsh 的"先剪、再量、够用就不摘要"）。决策理由：它增加一次全量扫描与一套占位语义，收益只在小溢出场景，而 §3.2 的按需保留已经把"小溢出被压一大刀"这个主诉根除。
- **不做 codex 的"压缩请求副本上截断旧工具输出"**（`compact_remote_history.rs` 的 `truncated_output_payload`）。它牺牲这次压缩请求自己的缓存换一次性发得出去；我们重放的是 `msgs[..cut]` 这个真前缀，要发的那段本来就比窗口短，不需要靠截断换窗口。

### 3.8 不动的既有契约

summary marker 的约束全部保留（ADR-061 §10）：

- 角色是 `User` + `name == "compaction_summary"`（不能改成 `System`，会被 ADR-060 Block B 过滤而静默消失；也不能是 `Assistant`，glm-5.2 on Volcano Ark 会 400）。
- JSONL 的 `kind="compaction"` 锚点与 `last_compaction_offset` 决定恢复窗口，restorer 只尊重最近一次 compaction。
- level 元数据（现在记录 `headroom` 档位）以纯文本写在 summary 内容最前，不改角色。
- **`todo_write` 轮对的回填保留**：压缩后 `inject_round_after_marker` 仍要把最后一次 `todo_write` 轮对放回 marker 之后（ADR-060 v2 明确 todo 状态只由历史里的真实轮对承载，Block C 快照已删除）。新方案唯一要改的是"是否已在尾部"的判据——从"尾部保留集合"改成 `msgs[cut..]`。

---

## 4. 备选方案与放弃理由

| 方案 | 放弃理由 |
|---|---|
| 保持 5 级挑选，只把摘要请求改成吃缓存 | 缓存命中解决的是"摘要请求贵"，没解决"溢出 20K 却压掉最近上下文"；两个问题独立，但保留形态是同一个函数的产物，改一次比改两次省 |
| 保留全部 user + 只压工具结果 | user 消息在长任务里本身就能占满窗口，压不下去 |
| 摘要请求不带 tools，只为省声明 token | tools 声明在缓存里，不带反而让前缀在声明处断裂，省不到 |
| 摘要前先剪枝（dsh 模型） | 见 §3.7：增加一次扫描与占位语义，收益被 §3.2 覆盖 |

---

## 5. 影响

- `agent/history.rs`：`build_level_plan` 大幅简化（删 `RoundMode` 状态机、assistant 排名、verbatim/fold 分支）；L1–L4 合并为 headroom 档位；`retained` = `msgs[..cut] 的 User` + `msgs[cut..]`。
- `agent/episode_distill.rs`：`validate_summary_output` 从"必须含两块"放宽为"必须含 `<summary>`"；`user_intent_fallback_text()` 仅供旧 marker 读取。
- `agent/episode_distill.rs`：`compact_with_llm` 签名改为 `messages + tools`；`format_messages` 在压缩路径退休（distill 路径保留）。
- `prompt::COMPACT_PROMPT`：退化为纯指令，输出契约内嵌；`prompts/summary.md`（per-agent）从 system 覆盖改为拼进这条指令（§3.3.3），`bots/*/prompts/summary.md` 已同步改写过时表述。
- `agent/loop_context.rs`：新增 `build_compaction_request()`。
- `agent/loop_context.rs`：压缩目标单一化为会话当前模型（§3.3.4）——`resolve_distill_targets()` 三级链与不可达 bench 随 `compact_history_if_needed` 改造删除；`resolve_distill_model()` / `distill_provider()` 保留给会话标题生成。
- 用量：压缩调用的 `cache_read_tokens` 应 > 0（二次压缩时）。
- AgentSetup 面板：「压缩比阈值」换成「保留余量（headroom）」。

---

## 6. 验证

- 单测：`build_compaction_request()` 的 `messages[..k]` 与上一轮真实请求逐元素相等（含 tools 顺序），只多一条末尾指令。
- 单测：`tail_budget` 计算与 `cut` 边界（不劈开 tool_calls 对；最后一条 user 与最新图片不被切走）。
- 单测：请求重放的区间与计划摘要的区间是**同一个 `cut`**（`plan_and_request_share_one_cut`），否则两者之差既不在摘要里也不在保留段里。
- 单测：三道失败判定（`max_tokens` / `tool_calls` / 无 `<summary>`）都判失败且不改历史。
- 单测：追加指令只要求 `<summary>` 一块；重试的第二次请求与第一次前缀逐字节相同（只差指令内容）。
- 单测：压缩产物含 `cut` 之前全部 User 消息原文且顺序与原文一致，与尾部段无重复。
- 单测：最后一次 `todo_write` 轮对落在 `msgs[cut..]` 时不重复注入（`SkippedAlreadyInTail`），落在 `cut` 之前时被插回 marker 之后。
- 回归：旧 marker 里的 `<user_intent>` 仍能解析（向后兼容），新压缩不再产出该块。
- 单测：压缩请求的 `messages.len() == cut`，且 `msgs[..cut]` 与上一轮真实请求开头逐字节相同（缓存命中的前提），图片原样保留、不折叠。
- 集成（mock provider）：两次请求的前缀哈希一致；第二次 `cache_read_tokens > 0`。
- 回归：ADR-061 §10 的 marker 契约测试全绿（角色 / name / JSONL 锚点）。

---

## 7. 待定

- `headroom` 默认值（10K 是用户算例推出的起点，需按实际窗口分布校准）。
- 三档（10K / 5K / 0）够不够；档位再多只影响"一次压缩留多少"，不影响正确性。
- `compression_ratio_threshold` 废止后，AgentSetup 面板的迁移（旧配置如何解释成 headroom）。