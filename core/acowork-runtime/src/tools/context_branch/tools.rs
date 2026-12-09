//! The three branch tools (ADR-129 §4).
//!
//! Descriptions are contracts, not marketing: each one says what the tool costs
//! and when **not** to call it, because the design's first risk is a model that
//! recalls every branch "to get some background" (design §11 risk 1).

use std::sync::Arc;

use acowork_core::tools::traits::{Tool, ToolContext, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;

use super::{
    BranchHost, ContextBranchRegistry, INDEX_PAGE_LIMIT, INDEX_PAGE_MAX, INDEX_PAGES_PER_TURN,
    TOOL_ARCHIVE, TOOL_LIST, TOOL_RECALL,
};
use crate::agent::archive::{self, ArchiveRequest};
use crate::branch::layout::BranchKind;
use crate::branch::recall::{self, RecallGate};

fn failed(message: impl Into<String>) -> ToolResult {
    ToolResult {
        ok: false,
        content: String::new(),
        content_parts: None,
        error: Some(message.into()),
        token_usage: None,
    }
}

fn ok_text(content: String) -> ToolResult {
    ToolResult {
        ok: true,
        content,
        content_parts: None,
        error: None,
        token_usage: None,
    }
}

/// Resolve `(session_id, host)` or answer with the "no session" refusal.
fn host_of(
    registry: &ContextBranchRegistry,
    ctx: &ToolContext,
) -> Result<(String, Arc<BranchHost>), ToolResult> {
    let session_id = ctx.session_id.clone().ok_or_else(|| {
        failed("这个工具必须在 agent 会话里调用 —— 没有拿到 session id。")
    })?;
    let host = registry.host(&session_id).ok_or_else(|| {
        failed("这个会话还没有可用的上下文分支宿主（会话尚未开始或已关闭）。")
    })?;
    Ok((session_id, host))
}

// ─────────────────────────── context_archive ───────────────────────────

/// `context_archive` — archive the finished part of this conversation.
pub struct ContextArchiveTool {
    registry: Arc<ContextBranchRegistry>,
}

impl ContextArchiveTool {
    pub fn new(registry: Arc<ContextBranchRegistry>) -> Self {
        Self { registry }
    }

    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: TOOL_ARCHIVE.to_string(),
            description: "把这段对话里【已经完成】的一段工作归档成分支：主干只留最新内容，\
                 更早的部分变成目录里的一行（id · 目标 → 结论），需要时用 context_recall 取回。\n\
                 \n什么时候用：一个阶段结束了 —— 调研结束、方案定了、一个 bug 修完了、\
                 换下一个话题之前。判断标准是「边界清晰、有头有尾」，像一个子任务那样完整；\
                 工作还没做完就不要归档。窗口接近上限时系统会要求你归档。\n\
                 \n三个参数就是归档产物本身，不会有第二次模型调用来替你总结：\n\
                 - goal：这一阶段要干什么（一段话）\n\
                 - conclusion：结论、决策、未决项，每条一句\n\
                 - evidence：带位置的结论性事实，形如「路径:行/函数 —— 改了什么」。\
                 每条必须有位置（`path:function`、`path:120`、反引号命令）。\
                 不写调研和分析过程，只写结论；原文会作为审计副本完整保留。\n\
                 \n硬限制：goal + conclusion 合计不超过 512 字符。目录行就是两者拼接，\
                 超了整次调用被拒（不是截断），所以要少说 —— 细节移进 evidence。\n\
                 \n例（全部字段都是字符串，evidence 是字符串数组）：\n\
                 goal: 把移动端相机权限配上\n\
                 conclusion: CAMERA 权限走运行时申请；构建脚本统一到 build_mobile.ps1\n\
                 evidence: [\"dev/android/build_mobile.ps1:42 — 加了 CAMERA 权限\", \
                 \"`cargo test -p acowork-runtime branch::` 全绿\"]\n\
                 反例：evidence 写「我改了权限配置，测试都过了」会被拒 —— 没有位置，\
                 事后谁也回不去那一行。\n\
                 \n归档不会删除任何消息，也不改日志。历史太少时会直接失败且不改动任何东西。"
            .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "goal": {
                        "type": "string",
                        "description": "这一阶段的目标（一段话）。与 conclusion 合计 ≤ 512 字符。"
                    },
                    "conclusion": {
                        "type": "string",
                        "description": "结论 / 决策 / 未决项，每条一句。与 goal 合计 ≤ 512 字符，\
                                        细节放 evidence。"
                    },
                    "evidence": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "带位置的结论性事实，每条形如「路径:行 或 函数 — 改了什么」，\
                                        如 `branch/store.rs:120 — 加了 raw 分页`、\
                                        `cargo test -p acowork-runtime` 全绿。\
                                        没有位置的叙述句（「我改了 X」「测试都过了」）会让整次调用被拒。"
                    }
                },
                "required": ["goal", "conclusion", "evidence"]
            }),
        }
    }
}

#[async_trait]
impl Tool for ContextArchiveTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(&self, _params: Value, _work_dir: Option<&str>) -> acowork_core::error::Result<ToolResult> {
        Ok(failed("context_archive 需要会话上下文，不能在无会话路径上直接执行。"))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> acowork_core::error::Result<ToolResult> {
        let (session_id, host) = match host_of(&self.registry, ctx) {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        let field = |name: &str| {
            params
                .get(name)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let evidence: Vec<String> = params
            .get("evidence")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        // Validation happens before anything touches the disk, and its error is
        // handed back verbatim: it is the only feedback the model gets, so it
        // says what to fix rather than "invalid".
        let contract = match crate::branch::contract::validate(
            &field("goal"),
            &field("conclusion"),
            &evidence,
        ) {
            Ok(c) => c,
            Err(e) => return Ok(failed(e)),
        };

        // The span is the in-memory trunk: archiving must never re-read a log
        // the loop already holds (ADR-129 §5 step 4).
        let span = host.trunk.lock().map(|t| t.clone()).unwrap_or_default();
        let req = ArchiveRequest {
            conversations_dir: &host.conversations_dir,
            session_id: &host.session_id,
            contract: &contract,
            span: &span,
            window: host.window,
        };

        match archive::perform(&req) {
            Ok(outcome) => {
                self.registry.push_commit(
                    &session_id,
                    super::PendingCommit {
                        branch: outcome.entry.id.clone(),
                        keep_from_offset: outcome.keep_from_offset,
                        projection: outcome.projection.clone(),
                    },
                );
                // The catalog on disk just grew (this branch + any job rows
                // queued behind it). Refresh the session's in-memory copy here,
                // at the commit, so no reader ever re-parses the index file.
                if let Ok(mut index) = host.index.lock() {
                    *index = crate::branch::layout::read_index(&crate::branch::layout::session_dir(
                        &host.conversations_dir,
                        &host.session_id,
                    ));
                }
                let jobs = if outcome.jobs > 0 {
                    format!("，并同步了 {} 条作业记录", outcome.jobs)
                } else {
                    String::new()
                };
                Ok(ok_text(format!(
                    "[已归档 {}] {} 条消息 → 目录第 {} 条{}\n目录行：{}\n\
                     更早的内容可用 context_list 查看目录、context_recall 取回详情。",
                    outcome.entry.id,
                    outcome.entry.messages,
                    outcome.index_len,
                    jobs,
                    outcome.entry.brief
                )))
            }
            Err(e) => Ok(failed(e.to_string())),
        }
    }
}

// ──────────────────────────── context_list ────────────────────────────

/// `context_list` — page through the branch catalog.
pub struct ContextListTool {
    registry: Arc<ContextBranchRegistry>,
}

impl ContextListTool {
    pub fn new(registry: Arc<ContextBranchRegistry>) -> Self {
        Self { registry }
    }

    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: TOOL_LIST.to_string(),
            description: format!(
                "查看更早的历史目录（每行：id · 结论，含对话段 B-* 与作业 J-*）。\n\
                 主干里只有最近的一窗口。不传 at 时返回比干净的那一页更早的一页；\
                 传 at=<页里最早的 id> 继续往前翻（id 单调递增，可以直接跳）。\
                 单页最多 {INDEX_PAGE_MAX} 行，单轮最多翻 {INDEX_PAGES_PER_TURN} 页。\n\
                 翻到目标后用 context_recall 取它的详情；只看目录通常就够。"
            ),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "at": {
                        "type": "string",
                        "description": "从哪个 id 往前翻（不含该 id 本身），如 B-00012。"
                    },
                    "limit": {
                        "type": "integer",
                        "description": format!("本页行数，默认 {INDEX_PAGE_LIMIT}，上限 {INDEX_PAGE_MAX}。")
                    }
                },
                "required": []
            }),
        }
    }
}

#[async_trait]
impl Tool for ContextListTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(&self, _params: Value, _work_dir: Option<&str>) -> acowork_core::error::Result<ToolResult> {
        Ok(failed("context_list 需要会话上下文。"))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> acowork_core::error::Result<ToolResult> {
        let (_session_id, host) = match host_of(&self.registry, ctx) {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        // The session's catalog, already in memory (ADR-129 §5.2): a catalog
        // page must not re-parse the append-only index file.
        let index = crate::tools::context_branch::catalog(&host);
        if index.is_empty() {
            return Ok(ok_text("目录还是空的：这个会话还没有归档过任何内容。".to_string()));
        }

        let limit = params
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, INDEX_PAGE_MAX))
            .unwrap_or(INDEX_PAGE_LIMIT);

        // `end` is exclusive: the row at `at` was already seen by the caller.
        let end = match params.get("at").and_then(|v| v.as_str()) {
            Some(at) => match index.iter().position(|e| e.id == at.trim()) {
                Some(pos) => pos,
                None => {
                    return Ok(failed(format!(
                        "目录里没有 {at}。id 形如 B-00007 / J-00003；也可以不传 at 从最近一页开始翻。"
                    )));
                }
            },
            // No cursor: start just above the resident window, so the first
            // page continues exactly where the trunk's catalog stops.
            None => index.len().saturating_sub(host.window),
        };
        let start = end.saturating_sub(limit);
        if start == end {
            return Ok(ok_text(
                "已经翻到头了：更早没有别的分支。".to_string(),
            ));
        }

        // Charged here, not on entry: an empty catalog or a mistyped `at` must
        // not spend one of the two pages this turn is allowed.
        let Ok(mut pages) = host.pages.lock() else {
            return Ok(failed("目录分页计数不可用。"));
        };
        if *pages >= INDEX_PAGES_PER_TURN {
            return Ok(failed(format!(
                "单轮最多翻 {INDEX_PAGES_PER_TURN} 页目录。请基于已有的 brief 继续；\
                 确实需要更多上下文时，先说明缺什么。"
            )));
        }
        *pages += 1;
        drop(pages);

        let page = &index[start..end];
        let mut out = String::new();
        for entry in page {
            out.push_str(&format!(
                "{} · {}\n",
                entry.id,
                crate::branch::projection::one_line_brief(&entry.brief)
            ));
        }
        out.push_str(&format!(
            "本页 {} 条（{}…{}），共 {} 条分支",
            page.len(),
            page[0].id,
            page[page.len() - 1].id,
            index.len()
        ));
        if start > 0 {
            out.push_str(&format!("；更早的用 at={}", page[0].id));
        } else {
            out.push_str("；已经到最早一条");
        }
        Ok(ok_text(out))
    }
}

// ──────────────────────────── context_recall ────────────────────────────

/// `context_recall` — read one branch's detail back.
pub struct ContextRecallTool {
    registry: Arc<ContextBranchRegistry>,
}

impl ContextRecallTool {
    pub fn new(registry: Arc<ContextBranchRegistry>) -> Self {
        Self { registry }
    }

    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: TOOL_RECALL.to_string(),
            description: "取回某个分支（B-xxxx 对话段 / J-xxxx 作业结果）的详情。\n\
                 先看目录里的结论就够了 —— brief 里已经写了结论、路径、参数和决策。\
                 只有当你需要 brief 没写的具体细节（确切文件/行号、原始错误、完整命令、\
                 被否决方案的理由）时才调用本工具。\n\
                 默认只返回【目标 + 结论】（约 400 tok）。\
                 需要展开时再传 full=true。\n\
                 不要为了「了解一下背景」「确认我在哪」「多收集点素材」而调用。\
                 一次只取一个 id，不要连续取多个「以后可能用得上」的分支。"
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "分支 id（B-00007 或 J-00003），与目录里显示的一致。"
                    },
                    "full": {
                        "type": "boolean",
                        "description": "true = 返回全文（约 2K tok）。默认 false 只返回结论段。"
                    }
                },
                "required": ["id"]
            }),
        }
    }
}

#[async_trait]
impl Tool for ContextRecallTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(&self, _params: Value, _work_dir: Option<&str>) -> acowork_core::error::Result<ToolResult> {
        Ok(failed("context_recall 需要会话上下文。"))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> acowork_core::error::Result<ToolResult> {
        let (_session_id, host) = match host_of(&self.registry, ctx) {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        let Some(id) = params
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_uppercase())
        else {
            return Ok(failed("缺少 id：传一个目录里的分支 id（B-00007 / J-00003）。"));
        };
        let full = params.get("full").and_then(|v| v.as_bool()).unwrap_or(false);

        let Some((kind, contract)) =
            crate::branch::store::read_branch(&host.conversations_dir, &host.session_id, &id)
        else {
            let known = crate::tools::context_branch::catalog(&host).len();
            return Ok(failed(format!(
                "没有分支 {id}（目录里共 {known} 条）。id 形如 B-00007 / J-00003；\
                 用 context_list 查看目录。"
            )));
        };

        // Rendered from the contract's fields, never parsed out of the prose —
        // that is what makes a bilingual session and a `verbose` contract take
        // the same path.
        let body = recall::render_body(&contract, full);
        let tokens = crate::token::count_text(&body) as u64;

        // The ledger refuses before the detail is read into the answer, so a
        // refused recall costs nothing but the refusal line.
        let gate = {
            let Ok(mut budget) = host.budget.lock() else {
                return Ok(failed("召回预算不可用。"));
            };
            budget.charge(tokens)
        };
        if gate != RecallGate::Allowed {
            let text = {
                let budget = host.budget.lock().map(|b| b.clone()).unwrap_or_else(|_| {
                    crate::branch::recall::RecallBudget::new(0)
                });
                recall::refusal(gate, &budget)
            };
            return Ok(ToolResult {
                ok: false,
                content: text,
                content_parts: None,
                error: None,
                token_usage: None,
            });
        }

        // `kind` came with the contract — no catalog read, no id parsing here.
        let text = {
            let budget = host
                .budget
                .lock()
                .map(|b| b.clone())
                .unwrap_or_else(|_| crate::branch::recall::RecallBudget::new(0));
            recall::render_recall(&id, kind, &body, full, &budget)
        };
        Ok(ok_text(text))
    }
}

/// All three, sharing one registry.
pub fn all_tools(registry: Arc<ContextBranchRegistry>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ContextArchiveTool::new(Arc::clone(&registry))),
        Arc::new(ContextListTool::new(Arc::clone(&registry))),
        Arc::new(ContextRecallTool::new(registry)),
    ]
}

/// `true` for the three branch tool names — the subagent runner uses this to
/// refuse handing a job the host's context management.
pub fn is_branch_tool(name: &str) -> bool {
    matches!(name, TOOL_ARCHIVE | TOOL_LIST | TOOL_RECALL)
}

/// Kind of a branch id, for callers that need to label a recall.
pub fn kind_label(kind: BranchKind) -> &'static str {
    match kind {
        BranchKind::Archive => "对话段",
        BranchKind::Job => "作业",
    }
}