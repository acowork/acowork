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
    TOOL_ARCHIVE, TOOL_INDEX, TOOL_RECALL,
};
use crate::agent::archive::{self, ArchiveError, ArchiveRequest};
use crate::branch::layout::{self, BranchKind};
use crate::branch::projection::MAX_BRIEF_CHARS;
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
            description: format!(
                "把这段对话里【已经完成】的部分归档成分支：主干只留最近两个往返，\
                 更早的内容变成目录里的一行（id · 结论），需要时用 context_recall 取回。\n\
                 什么时候用：一个阶段结束了 —— 调研结束、方案定了、一个 bug 修完了、\
                 换下一个话题之前。不要在一轮工作还没做完时归档。\n\
                 归档会生成：一条 ≤{MAX_BRIEF_CHARS} 字符的结论（自动生成，你不用写）、\
                 一份可取回的详情、一行目录。原始消息不会被删除，只是搬出主干。\n\
                 至少要留两个完整往返，历史不够时会直接失败（不改任何东西）。\n\
                 hint（可选）：告诉归档器这一段里什么最重要，只影响摘要措辞，不影响边界。"
            ),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "hint": {
                        "type": "string",
                        "description": "可选：这一段里最重要的东西（一句话）。只影响摘要措辞。"
                    }
                },
                "required": []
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
        let hint = params
            .get("hint")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let req = ArchiveRequest {
            conversations_dir: &host.conversations_dir,
            session_id: &host.session_id,
            provider: Arc::clone(&host.provider),
            model: host.model.clone(),
            identity: host.identity.clone(),
            window: host.window,
            hint,
        };

        match archive::perform(&req).await {
            Ok(outcome) => {
                self.registry.push_commit(
                    &session_id,
                    super::PendingCommit {
                        branch: outcome.entry.id.clone(),
                        keep_from_offset: outcome.keep_from_offset,
                        projection: outcome.projection.clone(),
                    },
                );
                Ok(ok_text(format!(
                    "[已归档 {}] {} 条消息 → 目录第 {} 条\n{}\n主干保留：最近两个完整往返。\
                     更早的内容可用 context_index 查看目录、context_recall 取回详情。",
                    outcome.entry.id,
                    outcome.entry.messages,
                    outcome.index_len,
                    outcome.entry.brief
                )))
            }
            Err(ArchiveError::NothingToArchive) => Ok(ToolResult {
                ok: false,
                content: String::new(),
                content_parts: None,
                error: Some(ArchiveError::NothingToArchive.to_string()),
                token_usage: None,
            }),
            Err(e) => Ok(failed(e.to_string())),
        }
    }
}

// ──────────────────────────── context_index ────────────────────────────

/// `context_index` — page through the branch catalog.
pub struct ContextIndexTool {
    registry: Arc<ContextBranchRegistry>,
}

impl ContextIndexTool {
    pub fn new(registry: Arc<ContextBranchRegistry>) -> Self {
        Self { registry }
    }

    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: TOOL_INDEX.to_string(),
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
impl Tool for ContextIndexTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(&self, _params: Value, _work_dir: Option<&str>) -> acowork_core::error::Result<ToolResult> {
        Ok(failed("context_index 需要会话上下文。"))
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
        let session_dir = layout::session_dir(&host.conversations_dir, &host.session_id);
        let index = layout::read_index(&session_dir);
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
                 默认只返回该分支的【结论段】（约 300-400 tok；作业分支返回结果首段）。\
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

        let Some((entry, detail)) =
            archive::read_detail(&host.conversations_dir, &host.session_id, &id)
        else {
            let known = layout::read_index(&layout::session_dir(
                &host.conversations_dir,
                &host.session_id,
            ))
            .len();
            return Ok(failed(format!(
                "没有分支 {id}（目录里共 {known} 条）。id 形如 B-00007 / J-00003；\
                 用 context_index 查看目录。"
            )));
        };

        let (body, served_full) = archive::detail_view(&detail, full);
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

        let kind = entry.kind;
        let text = {
            let budget = host
                .budget
                .lock()
                .map(|b| b.clone())
                .unwrap_or_else(|_| crate::branch::recall::RecallBudget::new(0));
            recall::render_recall(&entry.id, kind, &body, served_full, &budget)
        };
        Ok(ok_text(text))
    }
}

/// All three, sharing one registry.
pub fn all_tools(registry: Arc<ContextBranchRegistry>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ContextArchiveTool::new(Arc::clone(&registry))),
        Arc::new(ContextIndexTool::new(Arc::clone(&registry))),
        Arc::new(ContextRecallTool::new(registry)),
    ]
}

/// `true` for the three branch tool names — the subagent runner uses this to
/// refuse handing a job the host's context management.
pub fn is_branch_tool(name: &str) -> bool {
    matches!(name, TOOL_ARCHIVE | TOOL_INDEX | TOOL_RECALL)
}

/// Kind of a branch id, for callers that need to label a recall.
pub fn kind_label(kind: BranchKind) -> &'static str {
    match kind {
        BranchKind::Archive => "对话段",
        BranchKind::Job => "作业",
    }
}