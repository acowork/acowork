//! 与存储格式无关的业务规则 / 路径规则。
//!
//! 这些函数不依赖任何后端实例，SQLite 后端直接使用；把它们放在 `store`
//! 根层，避免运行代码反向依赖某个具体实现文件。

use std::path::{Component, Path};

use crate::error::{PmError, Result};
use crate::types::{
    Dependency, DependencyGate, DependencyKind, Priority, ReviewStatus, Task, TaskActivity, TaskId,
    TaskStatus, WorkflowDefinition,
};

/// 校验 ID 格式：`{prefix}{suffix}`，suffix 字符集 `[a-zA-Z0-9-]`，长度 3-64。
pub fn validate_id_format(id: &str, prefix: &str, kind: &str) -> Result<()> {
    if id.len() < 3 || id.len() > 64 || !id.starts_with(prefix) {
        return Err(PmError::InvalidId(format!("{}: {}", kind, id)));
    }
    let suffix = &id[prefix.len()..];
    if !suffix
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(PmError::InvalidId(format!("{}: {}", kind, id)));
    }
    Ok(())
}

/// 实体 ID 不得占用数据文件 / 目录的保留名。
pub const TASK_DIR_RESERVED: &[&str] = &[
    "task.json",
    "activity.json",
    "attachments",
    "result.json",
    "notes.jsonl",
    "checklist.json",
];

pub fn check_not_reserved(id: &str) -> Result<()> {
    if TASK_DIR_RESERVED.contains(&id) {
        return Err(PmError::ReservedId(id.to_string()));
    }
    Ok(())
}

pub fn parse_task_id(s: &str) -> Result<TaskId> {
    validate_id_format(s, "t-", "task")?;
    check_not_reserved(s)?;
    TaskId::parse(s).map_err(|_| PmError::InvalidId(format!("task: {}", s)))
}

/// 状态流转合法校验（对齐设计文档 §4 状态机图）。
pub fn validate_transition(from: TaskStatus, to: TaskStatus, task_id: &TaskId) -> Result<()> {
    let legal = from.legal_successors();
    if legal.contains(&to) {
        return Ok(());
    }
    let allowed = if legal.is_empty() {
        "(none — terminal status)".to_string()
    } else {
        legal
            .iter()
            .map(|s| s.board_column())
            .collect::<Vec<_>>()
            .join(", ")
    };
    Err(PmError::InvalidStateTransition {
        task_id: task_id.to_string(),
        from: from.board_column().to_string(),
        to: to.board_column().to_string(),
        allowed,
    })
}

/// **创建审批闸门**（ADR-125 修订，2026-12；agent 权限收窄修订续）：Agent
/// 创建的任务在人类批准开工前，不得进入 `in_progress`。挂在所有进入该状态
/// 的写路径上（claim / update_task）。
///
/// **单点判据**：从未交活（`submitted_at.is_none()`）的卡，只有
/// `review_status ∈ {Approved, NotRequired}` 才可开工。覆盖：
/// - 待批开工（`Pending`）与创建驳回后重开再入闸（Strategy B 重置为 `Pending`）；
/// - 创建驳回未重排（`Rejected`），含 `update_task` 只拨 `status`、未同步
///   `review_status` 留下的不一致态（`Rejected` + 仍为 `Pending`）。
///
/// **不**二次入闸（ADR-125 §10.3 不变量 1）：已交活过的卡（结果驳回 /
/// 级联重排）`submitted_at.is_some()`，本谓词直接放行；Strategy A /
/// `rearm_invalidated_consumers` 另把 `review_status` 清成 `NotRequired`。
pub fn ensure_creation_approved(task: &Task) -> Result<()> {
    if task.submitted_at.is_none()
        && !matches!(
            task.review_status,
            ReviewStatus::Approved | ReviewStatus::NotRequired
        )
    {
        return Err(PmError::ReviewNotApproved {
            task_id: task.id.to_string(),
        });
    }
    Ok(())
}

/// MCP 面不得驱动的状态跃迁——**face policy**（仅 `pm_update_task` 调用；
/// REST / Desktop 看板仍可 PATCH，那是人类面）。
///
/// 人类独占：验收与创建驳回、以及从 done 退回。其余 FSM 合法边对
/// assignee ∪ creator ∪ owner 放行。
pub fn ensure_mcp_may_drive_status(from: TaskStatus, to: TaskStatus, task_id: &TaskId) -> Result<()> {
    let human_only = matches!(
        (from, to),
        (_, TaskStatus::Done)
            | (TaskStatus::Pending, TaskStatus::Rejected)
            | (TaskStatus::Submitted, TaskStatus::Rejected)
            | (TaskStatus::Done, TaskStatus::InProgress)
    );
    if human_only {
        return Err(PmError::Forbidden(format!(
            "task {task_id}: `{from}` → `{to}` is a human review/board transition; MCP cannot drive it — use the Desktop review/board surface",
            from = from.board_column(),
            to = to.board_column(),
        )));
    }
    Ok(())
}

/// When `update_task` writes `status=Rejected`, keep `review_status` in lockstep
/// with the human `review` path. Without this, a status-only reject leaves
/// `review_status=Pending` and pairs inconsistently with `status=Rejected`.
pub fn sync_review_status_on_reject(task: &mut Task, to: TaskStatus) {
    if to == TaskStatus::Rejected {
        task.review_status = ReviewStatus::Rejected;
    }
}

/// 驳回后重开时的 `review_status` 策略（与 [`ensure_creation_approved`] 配套）。
///
/// - **Strategy B**（从未交活 = 创建驳回）：`rejected → pending` 时重置为
///   `Pending`，再次进入创建审批闸。
/// - **Strategy A**（已交活 = 结果驳回）：重开到 `pending` / `in_progress`
///   时清成 `NotRequired`，不再挡开工；验收闸仍在下一次 `submit` 之后。
///
/// 返回是否改写了 `review_status`。
pub fn apply_reopen_review_policy(task: &mut Task, to: TaskStatus) -> bool {
    if task.status != TaskStatus::Rejected {
        return false;
    }
    if task.submitted_at.is_none() {
        if to == TaskStatus::Pending && task.review_status != ReviewStatus::Pending {
            task.review_status = ReviewStatus::Pending;
            return true;
        }
        return false;
    }
    if matches!(to, TaskStatus::Pending | TaskStatus::InProgress)
        && task.review_status == ReviewStatus::Rejected
    {
        task.review_status = ReviewStatus::NotRequired;
        return true;
    }
    false
}

/// **The** dependency-release predicate (ADR-125 D3).
///
/// One definition, three consumers — `claim_task`, `compute_blocked_by` (which
/// also feeds `is_blocked` / `only_blocked`) and `dispatch_blocked` (the
/// scanner). A second copy of the status literals is a regression: the copies
/// this replaced drifted out of sight of each other, and a gate only the claim
/// path honours looks unblocked while nobody wakes the consumer.
///
/// `None` = the upstream is gone. **Blocked** (fail-closed), which is what both
/// copies did before they were merged and what `a_dependency_on_a_missing_task_
/// is_refused` documents: a gate that silently opens when its evidence vanishes
/// is how "the prerequisite was deleted" turns into work built on nothing.
/// Known residual, unchanged here: `delete_task` does not clean inbound edges,
/// so deleting a prerequisite does brick its consumers (ADR-125 §4.5).
pub fn dependency_satisfied(upstream: Option<&Task>, gate: DependencyGate) -> bool {
    let Some(upstream) = upstream else {
        return false;
    };
    match upstream.status {
        TaskStatus::Done | TaskStatus::Cancelled => true,
        // The artifact exists; the human's acceptance happens in parallel.
        TaskStatus::Submitted => gate == DependencyGate::Submitted,
        TaskStatus::Pending | TaskStatus::InProgress | TaskStatus::Rejected => false,
    }
}

/// ADR-125 D7: an edge MUST NOT release a consumer on the raw submission of an
/// upstream whose type exists *because* a human has to look at it.
///
/// The pure half of the rule; the IO half (reading the upstream) belongs to
/// `store::sqlite::validate_dependency_graph`, the same split
/// [`normalize_dependencies`] already has.
pub fn edge_gate_allowed(upstream: &Task, gate: DependencyGate) -> Result<()> {
    if gate == DependencyGate::Approved || !upstream.task_type.requires_review() {
        return Ok(());
    }
    Err(PmError::DependencyGateNotAllowed {
        upstream: upstream.id.to_string(),
        task_type: upstream.task_type.wire_name().to_string(),
    })
}

/// ADR-125 D9: what a rejection does to a consumer that was released by the
/// rejected submission. **Policy, not IO** — this is the four-bucket table, and
/// it lives here so it can be read and tested without a database.
///
/// Why each bucket is what it is:
/// - [`CascadeAction::Withdraw`] — a `submitted` consumer's output was built on
///   something a human has just ruled out; leaving it in the acceptance queue
///   would ask the same human to accept work on a basis they rejected.
/// - [`CascadeAction::MarkOnly`] — `in_progress` / `done`. Killing a running
///   session or reopening finished work is a human decision, not a side effect
///   of clicking reject on a different card.
/// - [`CascadeAction::None`] — `pending` is still held by the gate and
///   `rejected` / `cancelled` are already terminal; marking them would only
///   repeat what the dependency list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CascadeAction {
    Withdraw,
    MarkOnly,
    None,
}

pub fn cascade_action(status: TaskStatus) -> CascadeAction {
    match status {
        TaskStatus::Submitted => CascadeAction::Withdraw,
        TaskStatus::InProgress | TaskStatus::Done => CascadeAction::MarkOnly,
        TaskStatus::Pending | TaskStatus::Rejected | TaskStatus::Cancelled => CascadeAction::None,
    }
}

/// 文本字段上限，按 **字符**（码点）计，与 MCP schema 的 `maxLength` 同义
/// （JSON Schema 数码点，不是字节，一段中文不能按 3 倍算）。
///
/// `BRIEF_MAX_CHARS` 管 `Task.description`：这段文本会被派发扫描器**原样**
/// 变成执行者收到的消息（`build_dispatch_message`），所以它是简报不是文档。
/// 上限存在的意义是让"写长了"当场失败，而不是写进库以后才发现没人读。
pub const BRIEF_MAX_CHARS: usize = 4000;
/// `BRIEF_MAX_CHARS` 的兄弟：`pm_add_activity` 的备注（`add_task_comment`）。
pub const NOTE_MAX_CHARS: usize = 2000;

/// 超长即拒：这段文本的落点不是存储，是**另一个人读的一屏**。
/// `field` 用 MCP schema 的字段名，调用方从错误码 + 字段名就知道该改哪个参数。
pub fn ensure_text_len(field: &'static str, text: &str, max: usize) -> Result<()> {
    let len = text.chars().count();
    if len > max {
        return Err(PmError::TextTooLong { field, len, max });
    }
    Ok(())
}

pub fn priority_rank(p: Priority) -> u8 {
    match p {
        Priority::Urgent => 0,
        Priority::High => 1,
        Priority::Normal => 2,
        Priority::Low => 3,
    }
}

/// Validate a workflow canvas definition (design 36 §2.3).
///
/// Pure half: unique node ids, edge endpoints on this graph, no self-edges,
/// DAG (Kahn). Member / template existence needs IO and belongs on the write
/// path that calls this.
pub fn validate_workflow_definition(def: &WorkflowDefinition) -> Result<()> {
    let mut seen_nodes = std::collections::HashSet::new();
    for node in &def.nodes {
        validate_id_format(&node.id, "n-", "workflow node")?;
        if !seen_nodes.insert(node.id.as_str()) {
            return Err(PmError::BadRequest(format!(
                "duplicate workflow node id: {}",
                node.id
            )));
        }
        if node.title.trim().is_empty() {
            return Err(PmError::BadRequest(format!(
                "workflow node {} has an empty title",
                node.id
            )));
        }
        ensure_text_len("description", &node.description, BRIEF_MAX_CHARS)?;
    }

    let mut seen_edges = std::collections::HashSet::new();
    let mut outgoing: std::collections::HashMap<&str, Vec<&str>> = std::collections::HashMap::new();
    let mut indegree: std::collections::HashMap<&str, usize> =
        seen_nodes.iter().map(|id| (*id, 0usize)).collect();

    for edge in &def.edges {
        validate_id_format(&edge.id, "e-", "workflow edge")?;
        if !seen_edges.insert(edge.id.as_str()) {
            return Err(PmError::BadRequest(format!(
                "duplicate workflow edge id: {}",
                edge.id
            )));
        }
        if edge.from == edge.to {
            return Err(PmError::DependencyCycle(edge.from.clone()));
        }
        if !seen_nodes.contains(edge.from.as_str()) {
            return Err(PmError::BadRequest(format!(
                "workflow edge {} from unknown node {}",
                edge.id, edge.from
            )));
        }
        if !seen_nodes.contains(edge.to.as_str()) {
            return Err(PmError::BadRequest(format!(
                "workflow edge {} to unknown node {}",
                edge.id, edge.to
            )));
        }
        outgoing
            .entry(edge.from.as_str())
            .or_default()
            .push(edge.to.as_str());
        *indegree.entry(edge.to.as_str()).or_default() += 1;
    }

    // Kahn: if we cannot drain every node, the graph has a cycle.
    let mut queue: std::collections::VecDeque<&str> = indegree
        .iter()
        .filter_map(|(id, deg)| (*deg == 0).then_some(*id))
        .collect();
    let mut visited = 0usize;
    while let Some(id) = queue.pop_front() {
        visited += 1;
        if let Some(nexts) = outgoing.get(id) {
            for &n in nexts {
                let deg = indegree.get_mut(n).expect("node in indegree");
                *deg -= 1;
                if *deg == 0 {
                    queue.push_back(n);
                }
            }
        }
    }
    if visited != def.nodes.len() {
        return Err(PmError::DependencyCycle(
            "workflow definition has a cycle".into(),
        ));
    }
    Ok(())
}

/// Apply **one** incremental canvas edit, then re-validate the whole graph.
///
/// Pure half of [`crate::types::DefinitionEdit`]: no IO, so the interesting
/// cases (a cycle introduced by one edge, deleting a node that an edge still
/// points at, a patch on a node that is not there) are unit-testable without a
/// database. Member / template existence still needs IO and stays on the write
/// path, which calls this and then [`validate_workflow_definition`] again —
/// one validator, not a second one that would only cover the delta.
///
/// The incremental checks exist to answer the caller **about the field it
/// sent** (`node n-abc not found`) instead of the whole-graph phrasing
/// (`duplicate / unknown endpoint`), which is unactionable when the caller
/// believes the node exists.
pub fn apply_definition_edit(
    def: &mut WorkflowDefinition,
    edit: crate::types::DefinitionEdit,
) -> Result<()> {
    use crate::types::DefinitionEdit;

    let has_node = |def: &WorkflowDefinition, id: &str| def.nodes.iter().any(|n| n.id == id);

    match edit {
        DefinitionEdit::AddNode(node) => {
            if has_node(def, &node.id) {
                return Err(PmError::BadRequest(format!(
                    "workflow already has a node with id {}; omit node_id to let the server mint one",
                    node.id
                )));
            }
            def.nodes.push(node);
        }
        DefinitionEdit::UpdateNode { node_id, patch } => {
            let node = def
                .nodes
                .iter_mut()
                .find(|n| n.id == node_id)
                .ok_or_else(|| {
                    PmError::BadRequest(format!(
                        "workflow has no node {node_id}; call workflow_get_definition to list node ids"
                    ))
                })?;
            if let Some(title) = patch.title {
                if title.trim().is_empty() {
                    return Err(PmError::BadRequest(format!(
                        "node {node_id}: title must not be empty"
                    )));
                }
                node.title = title;
            }
            if let Some(description) = patch.description {
                node.description = description;
            }
            if let Some(t) = patch.task_type {
                node.task_type = t;
            }
            if let Some(p) = patch.priority {
                node.priority = p;
            }
            if let Some(a) = patch.assignee {
                node.assignee = a;
            }
            if let Some(ap) = patch.approval {
                node.approval = ap;
            }
            if let Some(t) = patch.template_id {
                node.template_id = t;
            }
            if let Some(x) = patch.x {
                node.x = x;
            }
            if let Some(y) = patch.y {
                node.y = y;
            }
        }
        DefinitionEdit::DeleteNode { node_id } => {
            if !has_node(def, &node_id) {
                return Err(PmError::BadRequest(format!(
                    "workflow has no node {node_id}; call workflow_get_definition to list node ids"
                )));
            }
            def.nodes.retain(|n| n.id != node_id);
            // Edges die with their endpoint: a dangling edge is not a graph.
            def.edges.retain(|e| e.from != node_id && e.to != node_id);
        }
        DefinitionEdit::AddEdge(edge) => {
            if def.edges.iter().any(|e| e.id == edge.id) {
                return Err(PmError::BadRequest(format!(
                    "workflow already has an edge with id {}; omit edge_id to let the server mint one",
                    edge.id
                )));
            }
            def.edges.push(edge);
        }
        DefinitionEdit::DeleteEdge { edge_id } => {
            if !def.edges.iter().any(|e| e.id == edge_id) {
                return Err(PmError::BadRequest(format!(
                    "workflow has no edge {edge_id}; call workflow_get_definition to list edge ids"
                )));
            }
            def.edges.retain(|e| e.id != edge_id);
        }
    }
    Ok(())
}

/// Deep-copy a shared template into a canvas node (design 36 D3: 拖入画布
/// 只生成该工作流自己的实例节点，模板本身不变）。
///
/// Callers apply explicit overrides on top of the copy — what the caller asked
/// for beats the template's default, and this function stays a pure mapping.
pub fn instance_node_from_template(
    template: &crate::types::NodeTemplate,
    id: String,
    x: f64,
    y: f64,
) -> crate::types::WorkflowInstanceNode {
    crate::types::WorkflowInstanceNode {
        id,
        template_id: Some(template.id.clone()),
        x,
        y,
        title: template.title.clone(),
        description: template.description.clone(),
        task_type: template.task_type,
        priority: template.priority,
        assignee: template.default_assignee.clone(),
        approval: template.approval,
    }
}

/// 由 `task.result` 衍生出来的历史条目：提交历史能力上线前的存量任务，
/// 读历史时把 `result` 补种成一条 `Submitted`（确定性 ID）。
pub fn seeded_activity(record: &Task) -> Vec<TaskActivity> {
    let Some(result) = record.result.as_ref() else {
        return Vec::new();
    };
    let mut activity = TaskActivity::submitted(result);
    activity.id = TaskActivity::seeded_id(&record.id);
    vec![activity]
}

/// `depends_on` 的规范化与**纯规则**校验：格式、种类、自引用、去重。
///
/// 这是"依赖是什么"的唯一实现处（与存储无关的那一半）；需要 IO 的那一半
/// （目标必须存在、新边不能闭成环）在 `store::sqlite` 的
/// `validate_dependency_graph`，两者由创建/更新两条写路径同时调用。
///
/// 三条规则，各有它防的事：
/// 1. **只接受 [`DependencyKind::Blocks`]** —— 依赖就是阻塞。`relates` /
///    `duplicates` 不参与任何闸门，收下它们等于收下一句"我声明了但没人管"，
///    依赖缺口继续藏着。宁可 400，也不静默改写成 `blocks`。
/// 2. **拒绝自引用** —— 最短的环。
/// 3. **去重**（同一条边只留第一次出现）—— 重复边不改变语义，但会让
///    `blocked_by` 把同一个前置报两次，读起来像两条独立缺口。
pub fn normalize_dependencies(task_id: &TaskId, deps: Vec<Dependency>) -> Result<Vec<Dependency>> {
    let mut out: Vec<Dependency> = Vec::with_capacity(deps.len());
    for dep in deps {
        parse_task_id(dep.task_id.as_str())?;
        if dep.kind != DependencyKind::Blocks {
            return Err(PmError::UnsupportedDependencyKind {
                kind: dep.kind.wire_name().to_string(),
            });
        }
        if &dep.task_id == task_id {
            return Err(PmError::DependencyCycle(task_id.to_string()));
        }
        if out.iter().any(|d| d.task_id == dep.task_id) {
            continue;
        }
        out.push(dep);
    }
    Ok(out)
}

/// 只由普通组件构成的相对路径。`contains("..")` 不够：`PathBuf::join`
/// 遇到绝对路径会整体替换 base，所以根前缀也必须拒绝。
pub fn safe_rel(path: &str) -> bool {
    let p = Path::new(path);
    !path.is_empty()
        && !p.is_absolute()
        && p.components().all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_id_rejects_reserved_names_and_bad_shapes() {
        assert!(parse_task_id("t-abc123").is_ok());
        assert!(parse_task_id("task.json").is_err());
        assert!(parse_task_id("t-a/b").is_err());
        assert!(parse_task_id("p-abc").is_err());
    }

    /// 依赖的唯一语义是阻塞：别的种类不是"弱依赖"，是漏洞，写入即拒。
    #[test]
    fn dependency_kind_is_blocks_only() {
        let me = parse_task_id("t-me").unwrap();
        let ok = normalize_dependencies(
            &me,
            vec![Dependency {
                task_id: parse_task_id("t-a").unwrap(),
                kind: DependencyKind::Blocks,
                unblocks_on: DependencyGate::Submitted,
            }],
        )
        .unwrap();
        assert_eq!(ok.len(), 1);

        for kind in [DependencyKind::Relates, DependencyKind::Duplicates] {
            let err = normalize_dependencies(
                &me,
                vec![Dependency {
                    task_id: parse_task_id("t-a").unwrap(),
                    kind,
                    unblocks_on: DependencyGate::Submitted,
                }],
            )
            .unwrap_err();
            assert!(
                matches!(err, PmError::UnsupportedDependencyKind { .. }),
                "kind {kind:?} must be rejected, got {err:?}"
            );
        }
    }

    #[test]
    fn dependency_rejects_self_reference_and_duplicates() {
        let me = parse_task_id("t-me").unwrap();
        assert!(matches!(
            normalize_dependencies(
                &me,
                vec![Dependency {
                    task_id: me.clone(),
                    kind: DependencyKind::Blocks,
                    unblocks_on: DependencyGate::Submitted,
                }]
            ),
            Err(PmError::DependencyCycle(_))
        ));

        let a = parse_task_id("t-a").unwrap();
        let deduped = normalize_dependencies(
            &me,
            vec![
                Dependency {
                    task_id: a.clone(),
                    kind: DependencyKind::Blocks,
                    unblocks_on: DependencyGate::Submitted,
                },
                Dependency {
                    task_id: a.clone(),
                    kind: DependencyKind::Blocks,
                    unblocks_on: DependencyGate::Submitted,
                },
            ],
        )
        .unwrap();
        assert_eq!(deduped.len(), 1, "the same edge twice is still one edge");
    }

    /// ADR-125 D9 的四档表：这是**策略**，所以它在没有数据库的地方也能被钉住。
    /// 之前它写在 `store/sqlite` 的 match 里，只能靠"真的驳回一次"来验证 ——
    /// 一条策略的边界要靠 IO 才看得见，就是分层没站对。
    #[test]
    fn cascade_action_is_the_four_bucket_table() {
        assert_eq!(
            cascade_action(TaskStatus::Submitted),
            CascadeAction::Withdraw
        );
        assert_eq!(
            cascade_action(TaskStatus::InProgress),
            CascadeAction::MarkOnly
        );
        assert_eq!(cascade_action(TaskStatus::Done), CascadeAction::MarkOnly);
        assert_eq!(cascade_action(TaskStatus::Pending), CascadeAction::None);
        assert_eq!(cascade_action(TaskStatus::Rejected), CascadeAction::None);
        assert_eq!(cascade_action(TaskStatus::Cancelled), CascadeAction::None);
    }

    fn sample_task(status: TaskStatus, review: ReviewStatus, submitted: bool) -> Task {
        Task {
            id: parse_task_id("t-sample01").unwrap(),
            project_id: None,
            workflow_id: None,
            run_id: None,
            definition_node_id: None,
            title: "t".into(),
            description: String::new(),
            task_type: crate::types::TaskType::Task,
            status,
            review_status: review,
            priority: Priority::Normal,
            assignee: None,
            reviewer_id: None,
            due_at: None,
            start_at: None,
            dispatched_at: None,
            dispatch_message_id: None,
            dispatch_attempts: 0,
            dispatch_error: None,
            depends_on: vec![],
            consumed_inputs: vec![],
            basis_invalid: None,
            attachments: vec![],
            result: None,
            created_by: "agent".into(),
            source_session_id: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            claimed_at: None,
            submitted_at: submitted.then(chrono::Utc::now),
        }
    }

    #[test]
    fn creation_gate_blocks_never_submitted_until_approved_or_not_required() {
        let awaiting = sample_task(TaskStatus::Pending, ReviewStatus::Pending, false);
        assert!(matches!(
            ensure_creation_approved(&awaiting),
            Err(PmError::ReviewNotApproved { .. })
        ));

        let creation_rejected =
            sample_task(TaskStatus::Rejected, ReviewStatus::Rejected, false);
        assert!(matches!(
            ensure_creation_approved(&creation_rejected),
            Err(PmError::ReviewNotApproved { .. })
        ));

        // Status-only reject without syncing review_status — must still gate.
        let inconsistent =
            sample_task(TaskStatus::Rejected, ReviewStatus::Pending, false);
        assert!(matches!(
            ensure_creation_approved(&inconsistent),
            Err(PmError::ReviewNotApproved { .. })
        ));

        let result_rejected = sample_task(TaskStatus::Rejected, ReviewStatus::Rejected, true);
        assert!(ensure_creation_approved(&result_rejected).is_ok());

        let approved = sample_task(TaskStatus::Pending, ReviewStatus::Approved, false);
        assert!(ensure_creation_approved(&approved).is_ok());

        let human = sample_task(TaskStatus::Pending, ReviewStatus::NotRequired, false);
        assert!(ensure_creation_approved(&human).is_ok());
    }

    #[test]
    fn sync_review_status_on_reject_keeps_axes_aligned() {
        let mut task = sample_task(TaskStatus::Pending, ReviewStatus::Pending, false);
        sync_review_status_on_reject(&mut task, TaskStatus::Rejected);
        assert_eq!(task.review_status, ReviewStatus::Rejected);
        // Non-reject targets leave review alone.
        let mut keep = sample_task(TaskStatus::Pending, ReviewStatus::Pending, false);
        sync_review_status_on_reject(&mut keep, TaskStatus::InProgress);
        assert_eq!(keep.review_status, ReviewStatus::Pending);
    }

    #[test]
    fn reopen_review_policy_b_resets_creation_reject_a_clears_result_reject() {
        let mut creation = sample_task(TaskStatus::Rejected, ReviewStatus::Rejected, false);
        assert!(apply_reopen_review_policy(
            &mut creation,
            TaskStatus::Pending
        ));
        assert_eq!(creation.review_status, ReviewStatus::Pending);
        // Direct start path must not quietly clear the rejection.
        let mut creation2 = sample_task(TaskStatus::Rejected, ReviewStatus::Rejected, false);
        assert!(!apply_reopen_review_policy(
            &mut creation2,
            TaskStatus::InProgress
        ));
        assert_eq!(creation2.review_status, ReviewStatus::Rejected);

        let mut result = sample_task(TaskStatus::Rejected, ReviewStatus::Rejected, true);
        assert!(apply_reopen_review_policy(&mut result, TaskStatus::Pending));
        assert_eq!(result.review_status, ReviewStatus::NotRequired);
        let mut result2 = sample_task(TaskStatus::Rejected, ReviewStatus::Rejected, true);
        assert!(apply_reopen_review_policy(
            &mut result2,
            TaskStatus::InProgress
        ));
        assert_eq!(result2.review_status, ReviewStatus::NotRequired);
    }

    #[test]
    fn mcp_human_only_status_transitions_are_refused() {
        let id = parse_task_id("t-sample01").unwrap();
        assert!(matches!(
            ensure_mcp_may_drive_status(TaskStatus::Submitted, TaskStatus::Done, &id),
            Err(PmError::Forbidden(_))
        ));
        assert!(matches!(
            ensure_mcp_may_drive_status(TaskStatus::Pending, TaskStatus::Rejected, &id),
            Err(PmError::Forbidden(_))
        ));
        assert!(matches!(
            ensure_mcp_may_drive_status(TaskStatus::Submitted, TaskStatus::Rejected, &id),
            Err(PmError::Forbidden(_))
        ));
        assert!(matches!(
            ensure_mcp_may_drive_status(TaskStatus::Done, TaskStatus::InProgress, &id),
            Err(PmError::Forbidden(_))
        ));
        assert!(
            ensure_mcp_may_drive_status(TaskStatus::Rejected, TaskStatus::Pending, &id).is_ok()
        );
        assert!(
            ensure_mcp_may_drive_status(TaskStatus::Pending, TaskStatus::Cancelled, &id).is_ok()
        );
    }

    #[test]
    fn safe_rel_rejects_absolute_and_traversal_paths() {
        assert!(safe_rel("attachments/a-1/original.png"));
        assert!(!safe_rel(""));
        assert!(!safe_rel("../pm.sqlite"));
        assert!(!safe_rel("a/../../b"));
        assert!(!safe_rel("/etc/passwd"));
    }

    fn sample_node(id: &str) -> crate::types::WorkflowInstanceNode {
        crate::types::WorkflowInstanceNode {
            id: id.into(),
            template_id: None,
            x: 0.0,
            y: 0.0,
            title: id.into(),
            description: String::new(),
            task_type: crate::types::TaskType::Task,
            priority: Priority::Normal,
            assignee: None,
            approval: crate::types::NodeApproval::Auto,
        }
    }

    #[test]
    fn workflow_definition_rejects_cycles_and_dangling_edges() {
        let ok = WorkflowDefinition {
            nodes: vec![sample_node("n-aaaa1111"), sample_node("n-bbbb2222")],
            edges: vec![crate::types::WorkflowEdge {
                id: "e-edge0001".into(),
                from: "n-aaaa1111".into(),
                to: "n-bbbb2222".into(),
            }],
        };
        validate_workflow_definition(&ok).unwrap();

        let cycle = WorkflowDefinition {
            nodes: vec![sample_node("n-aaaa1111"), sample_node("n-bbbb2222")],
            edges: vec![
                crate::types::WorkflowEdge {
                    id: "e-edge0001".into(),
                    from: "n-aaaa1111".into(),
                    to: "n-bbbb2222".into(),
                },
                crate::types::WorkflowEdge {
                    id: "e-edge0002".into(),
                    from: "n-bbbb2222".into(),
                    to: "n-aaaa1111".into(),
                },
            ],
        };
        assert!(matches!(
            validate_workflow_definition(&cycle),
            Err(PmError::DependencyCycle(_))
        ));

        let dangling = WorkflowDefinition {
            nodes: vec![sample_node("n-aaaa1111")],
            edges: vec![crate::types::WorkflowEdge {
                id: "e-edge0001".into(),
                from: "n-aaaa1111".into(),
                to: "n-missing1".into(),
            }],
        };
        assert!(matches!(
            validate_workflow_definition(&dangling),
            Err(PmError::BadRequest(_))
        ));
    }
}
