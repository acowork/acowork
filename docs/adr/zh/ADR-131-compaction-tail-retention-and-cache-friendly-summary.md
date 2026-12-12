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

**修订关系**：本 ADR 部分取代 ADR-061 —— 保留其"summary marker 契约 + 5 级递减 + FIFO 废止 + LLM 不可用不降级"的骨架。**2026-12-11 修订**：本 ADR 对 ADR-061"保留哪些消息"与"压缩比达标"的重写已被回退（见 §0），只有 §3.3/§3.4（摘要请求复用真实请求、失败判定）继续有效。**2026-12-12 修订**：§3.3.1/§3.4 的"要求模型输出 `<summary>` 块"与"三道失败判定"放松为"纯交接文本 + runtime 加标记 + 两道判定"（见 §3.4）。**同日再修订**：§3.3 的 `thinking_mode` / `max_tokens` 与代码对齐——`thinking_mode`/`reasoning_effort` **原样拷贝**会话头（关 thinking 会把前缀缓存打成 0%）；`max_tokens` 独立抬到 `SUMMARY_OUTPUT_BUDGET`（与会话 chat 输出预算脱钩），避免 reasoning 吃光额度后只剩空 content（见 §3.3 / §3.4）。

---

## 0. 修订 2026-12-11：保留策略回退，摘要请求保留

初版把两件独立的事绑进了一个改动：

1. **摘要请求的形状**（§3.3）：system 换成 `COMPACTION_SYSTEM_PROMPT`、`tools: None`、历史序列化成 `[User]: …` 纯文本 —— 这三处任一处就让前缀缓存从第一个 token 起全部落空，一次压缩按全量历史计费。**这一项是对的，保留。**
2. **压缩后的保留形态**：把 5 级挑选规则（L1–L4 的 assistant 窗口 + verbatim/fold 工具结果）换成 `overflow + headroom` 的单段尾部。**这一项是错的**：保留策略发生在摘要之后，既不改变喂给摘要模型的输入，也不影响缓存命中，没有任何理由跟着改。实际效果还更差——`overflow` 以 100% 预算为基准、触发线却在 90%，`overflow` 恒为 0，尾部实际恒等于 headroom 一档（约 10K），比 L1/L2 保留得少得多。

修订后的分工：

- **摘要请求**：保持 §3.3 —— 原样重放真实请求（system + tools + **全量历史**），末尾追加一条指令。缓存收益来自"形状相同"，与保留无关。
- **保留策略**：恢复 ADR-061 §6/§20 的 5 级逐级试算 + per-agent `compression_ratio_threshold`（默认 0.90），顺序不变：先摘要 → 用真实摘要大小选级 → apply。
- **`<user_intent>` 不再恢复**（ADR-131 §3.5 的结论保留）：用户约束由 L1–L4 保留的 user 原文承载，L5 兜底时靠 `todo_write` 轮对（ADR-060 v2 §5.4）；需要长期约束就写进 todo。

---

## 1. 决策摘要

**一句话**：压缩只保留一段**连续的尾部原文**，把它之前的整段压成摘要；摘要请求就是把真实请求原样重发、末尾追加一条指令——这样历史整段落在 provider 的前缀缓存里，压缩成本从"全量历史重新计费"降到"增量计费"。

三条决定：

1. ~~**保留形态 = 尾部连续段 + 全部 user 原文**~~（2026-12-11 回退）：保留形态恢复 ADR-061 §6/§20 的 5 级逐级试算，见 §3.1/§3.2。
2. ~~**保留多少由"要腾出多少"算出来**~~（2026-12-11 回退）：恢复 per-agent 压缩比目标 `compression_ratio_threshold`（默认 0.90）作为选级判据。
3. **摘要请求复用真实请求**：同一份 system（Block A + identity 注入）、同一份 tools 声明、以及**全量历史**那段结构化 `ChatMessage`（就是上一次真实请求的原样重放），只在末尾追加一条压缩指令。随之必须补上成功判定（初版三道：`max-tokens` / `tool_calls` / 无 `<summary>` 均判失败；2026-12-12 起只留 `max-tokens` 与"正文为空"两道，见 §3.4），因为 `tools: None` 这道"模型没工具可调"的防线不再存在。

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

### 3.1 保留形态：ADR-061 的 5 级保留（2026-12-11 回退，本 ADR 不再改动）

> 修订说明见 §0。此处恢复 ADR-061 §6/§20 的保留形态：本 ADR 只保留"摘要请求复用真实请求"（§3.3），不再规定压缩后保留什么。

压缩后的历史固定为三段：

```
[Block A / system 前缀]                  ← 不动（ADR-060）
[summary marker（含历史累积摘要）]        ← 新的，User + name="compaction_summary"
[按级别保留的消息，原序]                  ← L1–L4 见 §3.2 级别表；L5 = 最后一条真实 user（+ 最新图片）
```

- **全部 User 消息原文保留**（L1–L4）：用户约束靠原文活着，不靠模型提炼。
- **最近 K 条 Assistant + 它们自己的工具结果**：轮次是原子单位，assistant 与 tool 成对保留或成对丢弃；工具结果按级别 verbatim 或折叠成占位符（`make_compressed_placeholder`），所以 schema 里不会出现悬空 id。
- **图片**：最新一张始终保活（ADR-061 §19.5），更早的折叠成标签。

### 3.2 保留多少：由压缩比参数选级

`plan_compression(summary, min_ratio)` 从 L1 到 L5 逐个试算（summary 已到手，投影是精确值）：

```
selected = 第一个满足 1 - projected/current >= min_ratio 且 projected <= budget 的级别
L5       = 兜底，免压缩比判定，只要求 projected <= budget
```

`min_ratio` = per-agent `compression_ratio_threshold`（Agent Setup 面板 / `agent_config.json`），缺省 `MIN_COMPRESSION_RATIO = 0.90`。

| 级别 | 保留 assistant | 工具结果 |
|---|---|---|
| L1 | 最近 5 条 | 最近 1 轮 verbatim，其余折叠 |
| L2 | 最近 5 条 | 全部折叠 |
| L3 | 最近 3 条 | 全部折叠 |
| L4 | 最近 1 条 | 全部折叠 |
| L5 | 无 | — |

**两个 90% 是不同的东西**，不要混：

- `CONTEXT_COMPACT_PERCENT = 90%`（`loop_context`）：**触发线** —— 投影输入达到可用输入预算的 90% 就发起压缩。
- `compression_ratio_threshold = 0.90`（Agent 配置）：**目标线** —— 压缩后至少消掉这么多，只在选级时起作用，由用户可调。

早期版本把 `tail_budget = overflow + headroom` 当作唯一旋钮，而 `overflow` 以 100% 预算为基准、触发却在 90%，于是 `overflow` 恒为 0，实际尾部永远等于 headroom（约 10K）。恢复 5 级后这条路径整体删除。

### 3.3 摘要请求：复用真实请求

新增 `AgentLoop::build_compaction_request()`：取主循环装配出的真实请求（`agent/loop_context.rs::build_chat_request`）→ clone → **`messages` 原样保留（全量历史）** → `messages` 末尾 push 一条 user 压缩指令 → **`thinking_mode` / `reasoning_effort` 原样拷贝会话头** → **`max_tokens = max(会话头, SUMMARY_OUTPUT_BUDGET)`，再按模型 `max_output_tokens_limit` 夹紧**。

**要点在于"形状相同"，不在于"搬了多少"**：

- **它是上一次真实请求的超集**：`system(Block A) + 全量历史` 与上一次真实请求逐字节相同，只是末尾多了一条指令，前缀缓存照常命中。保留策略发生在摘要**之后**，与这里无关——所以不需要为了缓存去缩短重放区间。
- **窗口**：压缩在 90% 触发线（`CONTEXT_COMPACT_PERCENT`）发起，留出的 10% 余量足以再塞进一条指令与摘要输出。真正的兜底边界是"历史本身已超 100% 预算"（`trim_history_to_budget`）——那时这个请求自己会超窗，压缩显式失败而不是静默降级（ADR-061 §11.3），与 ADR-061 时代的行为一致。

（初版为了让请求"天然塞得进窗口"而只重放 `msgs[..cut]`，代价是把保留策略绑成了连续尾部——见 §0。恢复 5 级后，重放区间回到全量。）

- **system 不换**：会话自己的 Block A + identity 注入原样使用；压缩要求写在末尾那条 user 指令里（只要纯交接文本，`<summary>` 标记由 runtime 自己加，见 §3.3.1）。
- **tools 照带**：与上一轮真实请求逐字相同。
- **消息结构不序列化**：`format_messages` 退休，直接重放 `ChatMessage`（保留 `tool_calls` / `tool_call_id` / `cache_control` / `content_parts`）。
- **断点不动**：Anthropic 的 `cache_control` 保持在 system content block 与消息末块的原位（`providers/anthropic.rs:148/172/594`），新增指令不带断点，断点前整段可命中。
- **`thinking_mode` / `reasoning_effort` 原样拷贝（2026-12-12）**：不调用 `aux_thinking_mode()`。关 thinking / 改 effort 往往会改渲染后的 system / chat template，前缀缓存从第一个 token 起全部落空（实测命中率从 ~96% 掉到 0%）。codex / dsh / Pi 的 cache-preserving 压缩同理：thinking 保持会话级，只取可见 content 作为摘要。`aux_thinking_mode()` 仍只用于蒸馏 / 标题等**非重放**辅路。
- **`max_tokens` 与会话 chat 预算脱钩（2026-12-12）**：`max_tokens` 不进前缀比对，抬高它不会打穿缓存。会话头常是 chat 量级（4K–16K）；thinking 开着时 hidden reasoning 会先吃额度，`Finished` 后 content 为空或 `finish_reason=length`。因此压缩输出预算独立为 `SUMMARY_OUTPUT_BUDGET`（默认 32K），取 `max(会话头 max_tokens, SUMMARY_OUTPUT_BUDGET)`，再夹到模型的 `max_output_tokens_limit`。与 dsh 用 headroom 作 summarizer `maxTokens`、Pi 允许摘要请求改 output cap 的做法一致。
- **`COMPACTION_SYSTEM_PROMPT` 保留**，但只用于会话收尾蒸馏（episode distill），不再用于上下文压缩。

#### 3.3.1 追加的那一条指令（全文）

```text
CONTEXT CHECKPOINT COMPACTION. You are now acting as a compaction engine for this
assistant: condense the conversation ABOVE into a structured checkpoint that lets
another model resume the work with no loss of essential context.

Output EXACTLY these sections, in this order, keeping every heading even when the
section is empty — write "(none)" instead of dropping it. Terse bullets, not prose
paragraphs. Do not call any tool. Brief private reasoning is fine; the checkpoint
sections must appear as the final visible answer (assistant content), not only
inside thinking.

## Current Goal and Progress
- the task as it now stands, and how far it actually got

## Key Decisions and Rationale
- what was decided, why, and which alternative was rejected

## Files and Code
- exact path: why it matters, what changed, what is still unverified

## Errors and Fixes
- exact error text: root cause, the fix, and whether the same path was re-run

## Pending and Next Step
- explicitly requested work not done, then the single next action

## Critical Context
- constraints, user corrections and preferences, open questions, and the exact
  values (paths, commands, ids, versions) a resumed model cannot re-derive

Rules:
- Preserve exact file paths, commands, error strings, identifiers and numbers
  verbatim — a reworded path is a broken pointer.
- Never echo [User]: / [Assistant]: / [Tool(...)]: role labels; state in one line
  what a tool accomplished instead.
- User messages above the cut survive verbatim and the todo state is re-injected
  separately — do not restate either.
- If the history already contains a compaction summary, it is a prior checkpoint:
  keep what is still true, drop what is stale, and merge the new information in.
- Do not mention this compaction request or that the context was compacted.
- Write in the language of the conversation. If it is too short or ambiguous to
  tell, use the language named in the user identity block.
```

四处取舍，各有原因：

1. **开篇只做一件事（2026-12-12 修订）**：照 dsh 的 `You are now acting as a compaction engine … Condense the conversation ABOVE …`，转换角色 + 指向"上面的历史"就够。初版另加了三句自造禁令（"这不是新一轮"/"不要回答最后一条消息"），codex 与 dsh 都没有，已删——没有出处的护栏只会稀释真正需要的结构约束。
2. **固定小节骨架（2026-12-12 新增，抄 dsh）**：`keep every heading` + 空节写 `(none)` + `terse bullets, not prose`。**这是尾部 user 消息唯一靠得住的长度保障**，理由见 §3.3.3：软措辞在尾部形态下会塌成一句话，而骨架不会。输出大小由小节数决定，而不是靠"详细一点"这类形容词。
3. **不要任何输出包裹标签**（2026-12-12 修订，初版要求输出一块 `<summary>`）。标记由 runtime 写：`loop_context` 拿到 body 后自己拼 `<summary>…</summary>`。理由是分工——让模型兼职做格式，一次漏标签就被判成"压缩失败"，而它交出的正文其实完全可用；codex 的 `SUMMARY_PREFIX`、dsh 的 `<compacted-summary>` 也是同一种切法。原来那套 `<summary>` + `<user_intent>` 双块契约也一并删掉（理由见 §3.5）：user 消息原文不再被压，待办由 todo 通道回填，不需要模型再从长历史里提炼一份二手清单。模型若仍照抄历史里见过的 `<summary>` 包裹，读取侧会拆掉它，两种形态都收。
4. **语言规则压成两句**。原 system prompt 里那套"三级回退 + 例子"搬进指令太长，会喧宾夺主；保留"跟随会话语言、模糊时用 identity 块"，能力不变。

被删掉的是那批**为 `format_messages` 失真兜底**的规则：`[User]:` / `[Tool(...)]:` 标签禁令的原文有一整张 BAD/GOOD 对照，因为旧路径自己造出这些标签；重放结构化消息后模型看不到任何 `[User]:` 前缀，禁令缩成一句即可。`<tool_image .../>` 不许猜测的规则同理——重放的消息里图片是真实 `content_parts`，模型看得见，不需要禁止它猜。

#### 3.3.2 产出侧的呈现格式

压缩产物仍是一条 `User` + `name="compaction_summary"` 的 marker（ADR-061 §10），内容顺序固定为：

1. `[compaction meta: level=N, …]` —— 纯文本元数据（沿用既有做法）；
2. **交接前言**（新增，抄 dsh 的 `CHECKPOINT_PREAMBLE` 语义）：说明这是自动生成的历史检查点、请当作已确立背景、不要复述也不要回应它、直接从后面的消息继续；
3. `<summary>` 块（唯一块，不再有 `<user_intent>`）。

第 2 条是两家都有、我们缺的一环：摘要写得再好，若下一个模型把它当成新任务复述一遍，压缩就白做了。

#### 3.3.3 per-agent `prompts/summary.md` 的落位变化

- **策略不变：覆盖**。`load_compaction_prompt()` 读 `prompts/summary.md`，它**覆盖**所在调用点的内置提示词（ADR-053）。这个文件存在的唯一理由就是让不同业务场景的 agent 定制自己的摘要指令，因此无论落位是头部的 system 还是尾部的追加指令，覆盖语义都成立。
- **变的只是落位**。压缩请求的 system 必须是会话自己的 Block A（否则缓存不命中），summary.md 不能继续进 system；改由 `build_compaction_instruction()` 让它的正文**整体替换** `COMPACT_PROMPT`，作为末尾那条 user 消息发出。它不拼接、也不被拼接——一份 summary.md 就是一条完整指令。
- **为什么不能拼接（2026-12-12 修正初版实现）**：初版把 summary.md 追加在通用段之后，一个请求里因此出现两套输出契约（通用段要"纯散文"，角色文件说"标题 / 列表 / 表格都行"），模型两套都不遵守——一次 45k token 的压缩只产出 129 字符。覆盖是唯一没有歧义的形态。
- **形态决定写法**：system 提示词自带身份，模型会长期服从软要求；末尾 user 消息会被读成"用户又说了一句"，软措辞直接塌成一句话。所以 9 份 summary.md 全部按尾部形态重写：开篇一句照 dsh 转换角色并指向"上面的历史"，正文是与 `COMPACT_PROMPT` 同构的**固定小节骨架**；原来 6-7 条"必须留下什么"逐条升格为小节名与逐节引导语（`## Files and Code`、`## Exact Targets`、`## Test Evidence` 等）。差异化不是被删掉，而是被固定成必填格子——这正是骨架存在的意义。
- summary.md 同时是**会话收尾蒸馏**的 system 提示词（`episode_distill.rs`），那里历史装在 `<conversation>` 块里而不是"上面"，所以开篇句同时点明两种形态。
- 内置 `COMPACTION_SYSTEM_PROMPT` 退为蒸馏路径的默认 system，`COMPACT_PROMPT` 是无 summary.md 时压缩指令的默认。

#### 3.3.4 摘要请求用哪个模型：会话当前模型

前缀缓存**按模型隔离**：同一段前缀换一个模型就是全价重算。因此"缓存友好"与"跨模型选精简模型"天然互斥——ADR-056 的三级 fallback 不适用于压缩。

决策：**上下文压缩只允许使用会话当前模型**（session provider + 当前 chat 模型）。既不读全局兜底模型链（原 `default_compact_models`，ADR-056 已于 2026-12-11 改作 turn 兜底链），也不读任何 per-provider 精简模型字段（该字段已删除）；调用失败即按 ADR-061 §11.3 显式报错，不降级换模型——换模型的重试等于全价重放，且写出的 marker 的 `model` 字段会与会话不符（2026-12-11：MiniMax 会话被 qwen3.6-flash 压缩，UI 显示的压缩模型与摘要均不对）。ADR-056 的三级链继续服务于会话标题生成等非重放路径。

### 3.4 成功判据（`tools` 在带之后的必付代价）

`tools: None` 原本是"模型跑去调工具、摘要栏空白"的物理防线，现在没有了。判定只剩两条，任一条命中即判失败、不落摘要、不写历史：

1. `finish_reason == max_tokens` / `length` → 失败（摘要被截断，看着像成功）；
2. content 去掉 thinking 块后为空 → 失败（模型没交任何正文）。

流式路径**等到 `Finished`** 再判——thinking 先于 content 出是常态，不是"还没等到就失败"。`reasoning_content` **永不**升格为摘要（与 codex / dsh 一致）；若 `Finished` 后只有 thinking、没有可见正文，仍按第 2 条失败。常见根因是 reasoning 吃光了输出额度（§3.3 的独立 `SUMMARY_OUTPUT_BUDGET` 正是为此），诊断里应写清 `reasoning_tokens` / `reasoning_chars`，避免运维去关 thinking（那会把缓存打成 0%）。

初版这里有三条，另两条（`tool_calls` 判失败、缺 `<summary>` 判失败）在 2026-12-12 修订时降级，理由是它们拦的是**格式**而不是**可用性**：

- **`tool_calls` 不再判失败**：请求带着 tools（前缀缓存要求），模型偶尔会先"动手"。丢掉这些工具调用、保留它写的正文，比让这一轮白死划算；正文为空时自然落到第 2 条。
- **缺 `<summary>` 不再判失败**：标记由 runtime 写（§3.3.1），模型交纯文本才是常态。模型自带的 `<summary>` 包裹读取侧会拆掉，两种形态都收。
- 同样删掉的还有内容打分（`is_low_quality`：最短长度、`file:line` 泄露、角色标签回声）——措辞与排版是模型的事，角色标签/工具回声继续在 `sanitize_summary_text` 里清掉，不因此丢弃整段摘要。

失败重试上限 1 次，且**重试必须复用同一份请求前缀**（同样的 system、同样的 tools、同样的截断点），只重发追加的那条指令——前缀已经暖在缓存里，重试的边际成本只有输出 token。为"换个说法试试"而改 system、去掉 tools 或关 thinking，等于用最贵的价格重试。仍失败按 §3.2 降到更紧的一档（保留更少）或落到 L5 兜底；LLM 完全不可用时仍按 ADR-061 §1.5 显式报错，绝不 FIFO。

### 3.5 `<user_intent>` 契约删除；约束靠原文 + todo

原来我们让模型在摘要里额外交一块 `<user_intent>`，要求它从全量历史里提炼出每一个用户意图与约束。这条路不成立：

- 模型对本轮输入只有一层注意力。做全文摘要它擅长；"从长历史里挑出某一类信息、逐条列举、跨轮合并"是低成功率动作。
- 即使成功，那也是二手转述——而用户原话本来就在历史里。

判定：**删掉这个契约**。用户约束由两处承载，都是结构性的、不靠提炼：

1. **`cut` 之前的 User 消息原文全部保留**（§3.1）：用户怎么说就怎么留着；
2. **`todo_write` 轮对回填**（§3.8）：待办状态由工具承载。

连带影响：

- 指令不再要求任何输出块（§3.3.1），标记由 runtime 加；
- `validate_summary_output` 从"必须含两块"放宽到"含 `<summary>` 即可"，再放宽到"有正文即可"；旧会话 marker 里的 `<user_intent>` 照旧解析（向后兼容），新压缩不再产出；
- `user_intent_fallback_text()` 保留给旧 marker 读取用，新路径不再调用。

代价与收益：过去靠 `<user_intent>` 兜住的"用户很早期说过、之后被压掉"的约束，现在改成**根本不被压掉**——它们就在 user 原文里。这比模型生成的转述更可靠，也更便宜（原文不需要生成 token）。

### 3.6 图片：随区间走，不折叠

codex 有 `compact_remote_v2_images.rs` + image budget、dsh 有 `compaction-image-offload`，这一项我们**不跟**。

理由是 §3.3 的结构决定的：把图片折叠成 `<tool_image .../>` 标签等于改动被重放消息的内容，前缀从那条消息起全部失效——为省几千 token 赔掉整段缓存，与本文的目的正好相反。而这些图片上一次真实请求就发过，已经在缓存里，重放的边际成本只剩输出侧。

图片真正的成本峰值是"被压缩区间里图片很多"：区间输入会变大，但仍 ≤ 窗口（§3.2），请求发得出去，只是按缓存价结算。若这个量级开始影响压缩频率，正确的收口是调压缩比（用更深的级别 → 保留更少），不是折叠图片。

保留 ADR-061 §19.5 的一条不变：`cut` 之后的最新图片原样活在尾部；`cut` 之前的图片随区间进入摘要请求，摘要正文里按标签引用即可，像素不必写进 summary 文本。

### 3.7 明确不做

- **不做摘要前的剪枝层**（dsh 的"先剪、再量、够用就不摘要"）。决策理由：它增加一次全量扫描与一套占位语义，收益只在小溢出场景，而 §3.2 的按需保留已经把"小溢出被压一大刀"这个主诉根除。
- **不做 codex 的"压缩请求副本上截断旧工具输出"**（`compact_remote_history.rs` 的 `truncated_output_payload`）。它牺牲这次压缩请求自己的缓存换一次性发得出去；我们重放的是 `msgs[..cut]` 这个真前缀，要发的那段本来就比窗口短，不需要靠截断换窗口。

> **补充（2026-12-12）**：§3.7 拒绝的是 **摘要前** 的 dsh prune。与之正交的是 **摘要失败后** 的 tool-fold 兜底（ADR-061 §11.3）：`Empty`/`Truncated` 时按压缩比目标从旧到新 `clear_round`，达标算压缩成功（`mode=tool_fold`，不移动 restore 锚点）。

### 3.8 不动的既有契约

summary marker 的约束全部保留（ADR-061 §10）：

- 角色是 `User` + `name == "compaction_summary"`（不能改成 `System`，会被 ADR-060 Block B 过滤而静默消失；也不能是 `Assistant`，glm-5.2 on Volcano Ark 会 400）。
- JSONL 的 `kind="compaction"` 锚点与 `last_compaction_offset` 决定恢复窗口，restorer 只尊重最近一次 **LLM** compaction（`mode=tool_fold` 不移动锚点，仅用 `folded_tool_ids` 回放占位）。
- level 元数据（`level=N`）以纯文本写在 summary 内容最前，不改角色。
- **`todo_write` 轮对的回填保留**：压缩后 `inject_round_after_marker` 仍要把最后一次 `todo_write` 轮对放回 marker 之后（ADR-060 v2 明确 todo 状态只由历史里的真实轮对承载，Block C 快照已删除）。判定仍然是"这一轮是否已在保留集合里"，与 ADR-061 时代一致。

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

- `agent/history.rs`：`build_level_plan` 保持 ADR-061 §20 的 5 级形态不变（2026-12-11 回退）；`plan_compression(summary, min_ratio)` 恢复逐级试算，`min_ratio` 来自 per-agent `compression_ratio_threshold`。
- `agent/episode_distill.rs`：`validate_summary_output` 从"必须含两块"放宽为"有正文即可"（自带的 `<summary>` 包裹拆掉、纯文本整段收下）；`user_intent_fallback_text()` 仅供旧 marker 读取。
- `agent/episode_distill.rs`：`compact_with_llm` 签名改为 `messages + tools`；`format_messages` 在压缩路径退休（distill 路径保留）。
- `prompt::COMPACT_PROMPT`：退化为纯指令 + 固定小节骨架（§3.3.1）；`prompts/summary.md`（per-agent）仍是**覆盖**，只是落位从 system 挪到末尾指令（§3.3.3），`bots/*/prompts/summary.md` 9 份已按尾部形态重写。
- `agent/loop_context.rs`：新增 `build_compaction_request()`。
- `agent/loop_context.rs`：压缩目标单一化为会话当前模型（§3.3.4）——`resolve_distill_targets()` 三级链与不可达 bench 随 `compact_history_if_needed` 改造删除；`resolve_distill_model()` / `distill_provider()` 保留给会话标题生成。
- 用量：压缩调用的 `cache_read_tokens` 应 > 0（二次压缩时）。
- AgentSetup 面板：「压缩比阈值」**保留**（2026-12-11 回退：它重新决定选级，不再是无人读取的兼容字段）。

---

## 6. 验证

- 单测：`build_compaction_request()` 的消息等于上一轮真实请求（system + 全量历史，含 tools 顺序），只多一条末尾指令。
- 单测：5 级选级（`v3_level_table_round_atomic_counts` / `v3_plan_projections_monotonic_and_first_fit` / `v3_plan_default_ratio_falls_to_summary_floor`）——压缩比达标才选级，L5 免压缩比。
- 单测：`max_tokens` 与"正文为空"判失败且不改历史；`tool_calls` 与缺 `<summary>` 不再判失败（降级保留正文）。
- 单测：追加指令不要任何输出包裹标签；重试的第二次请求与第一次前缀逐字节相同（只差指令内容）。
- 单测：L1–L4 的保留集合含全部 User 消息原文，顺序与原文一致（`v3_apply_marker_contract_and_user_preservation`）。
- 单测：最后一次 `todo_write` 轮对已在保留集合时不重复注入（`SkippedAlreadyInTail`），被压掉时插回 marker 之后。
- 回归：旧 marker 里的 `<user_intent>` 仍能解析（向后兼容），新压缩不再产出该块。
- 集成（mock provider）：两次请求的前缀哈希一致；第二次 `cache_read_tokens > 0`。
- 回归：ADR-061 §10 的 marker 契约测试全绿（角色 / name / JSONL 锚点）。

---

## 7. 待定

- 5 级（5/5/3/1 条 assistant）对极窄窗口是否仍合适——目前唯一的调节面是 per-agent 压缩比。
- 三档（10K / 5K / 0）够不够；档位再多只影响"一次压缩留多少"，不影响正确性。
- 历史已超 100% 预算时的强制压缩：重放全量历史的摘要请求自身会超窗（见 §3.3）。真踩到时，下一步是在重放副本上从最旧的整轮开始丢。