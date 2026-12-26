//! 任务列表的查询语义：过滤（自由文本 / 多选）、排序（任意列）、分页（含
//! `with_subtasks` 的列根分页）。
//!
//! 这一层是**业务规则**，不属于任何一个 adapter：REST（`api::tasks`）与 MCP
//! （`mcp::pm_list_tasks`）问的是同一个问题，答案必须只有一份实现 —— 否则
//! "REST 能按标题排、MCP 排不了"这种分叉迟早出现。
//!
//! 顺序固定：过滤 → 排序 → 切页。`total` 因此始终是"过滤之后、切页之前"的条数。
//!
//! ponytail: 这一层在内存里筛 / 排 / 切。等值列条件已经由 `find_tasks` 在 SQL
//! 里收窄（见 `sqlite::task_column_where`），剩下的成本是"候选集仍然整体反序列化"
//! —— 天花板 = 单项目上万条任务时每次请求仍读一遍该项目全部 `props`；升级路径 =
//! 窄列扫描 + 在 SQL 里排 / 切页，然后只按本页 id 取完整行，调用方不用动。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};

use crate::error::Result;
use crate::store::contract::PmStore;
use crate::types::{Priority, SortOrder, Task, TaskFilter, TaskSort, TaskStatus, TaskType};

/// 逗号分隔的多选值 → 集合（缺省 / 全空 = 不筛）。
pub fn csv(raw: Option<&str>) -> Option<HashSet<String>> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// 线上拼写 → 枚举。解析不了的 token 直接丢掉：调用方点名了一个不存在的值，
/// 它想筛的集合里就不该多出一个匹配，结果集只可能更小，不会变成"没筛"。
fn typed<T: serde::de::DeserializeOwned + Eq + std::hash::Hash>(raw: &HashSet<String>) -> HashSet<T> {
    raw.iter()
        .filter_map(|s| serde_json::from_value(serde_json::Value::String(s.clone())).ok())
        .collect()
}

/// 各排序键"没传 order 时"的缺省方向 —— 与 store 侧那几个键的既有语义一致
/// （时间与优先级新的在前，队列类最早的在前）。
fn default_desc(key: TaskSort) -> bool {
    matches!(
        key,
        TaskSort::CreatedAt | TaskSort::UpdatedAt | TaskSort::Priority
    )
}

/// 结果集内的树事实：id → 子任务数、id → 父 id（父不在结果集里的两个都不记
/// —— "过滤先于排序"才成立）。
fn tree_facts(
    store: &dyn PmStore,
    rows: &[Task],
) -> (HashMap<String, usize>, HashMap<String, String>) {
    let present: HashSet<&str> = rows.iter().map(|t| t.id.as_str()).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut parents: HashMap<String, String> = HashMap::new();
    for t in rows {
        if let Some(p) = store.parent_of(&t.id)
            && present.contains(p.as_str())
        {
            *counts.entry(p.to_string()).or_default() += 1;
            parents.insert(t.id.to_string(), p.to_string());
        }
    }
    (counts, parents)
}

/// 一个排序键的比较值。统一成字符串（数字补零、缺值垫底），于是升降序都只需
/// 一次 `cmp` —— 与桌面 `lib/pm-list-columns.ts` 的「服务端排序键」同一套序。
fn sort_key(
    task: &Task,
    key: TaskSort,
    children: &HashMap<String, usize>,
    parents: &HashMap<String, String>,
    blocked: &HashMap<String, usize>,
) -> String {
    // '~' 排在字母数字之后：没有值的行在升序里垫底、降序里垫底。
    const NONE: &str = "~";
    let count = |m: &HashMap<String, usize>| {
        format!("{:06}", m.get(task.id.as_str()).copied().unwrap_or(0))
    };
    let time =
        |t: Option<DateTime<Utc>>| t.map(|v| v.to_rfc3339()).unwrap_or_else(|| NONE.to_string());
    match key {
        TaskSort::Title => task.title.to_lowercase(),
        TaskSort::Description => task.description.to_lowercase(),
        TaskSort::Id => task.id.to_string(),
        TaskSort::Status => format!(
            "{:02}",
            match task.status {
                TaskStatus::Pending => 0,
                TaskStatus::InProgress => 1,
                TaskStatus::Submitted => 2,
                TaskStatus::Done => 3,
                TaskStatus::Rejected => 4,
                TaskStatus::Cancelled => 5,
            }
        ),
        TaskSort::Priority => format!(
            "{:02}",
            match task.priority {
                Priority::Low => 0,
                Priority::Normal => 1,
                Priority::High => 2,
                Priority::Urgent => 3,
            }
        ),
        TaskSort::TaskType => task.task_type.wire_name().to_string(),
        TaskSort::Assignee => task.assignee.clone().unwrap_or_else(|| NONE.to_string()),
        TaskSort::CreatedBy => task.created_by.to_lowercase(),
        TaskSort::Origin => task
            .workflow_id
            .as_ref()
            .map(|w| w.to_string())
            .or_else(|| task.project_id.as_ref().map(|p| p.to_string()))
            .unwrap_or_else(|| NONE.to_string()),
        TaskSort::ReviewStatus => format!("{:?}", task.review_status).to_lowercase(),
        TaskSort::DueAt => time(task.due_at),
        TaskSort::StartAt => time(task.start_at),
        TaskSort::SubmittedAt => time(task.submitted_at),
        TaskSort::CreatedAt => task.created_at.to_rfc3339(),
        TaskSort::UpdatedAt => task.updated_at.to_rfc3339(),
        TaskSort::Dispatch => format!("{:06}", task.dispatch_attempts),
        TaskSort::Depends => format!("{:06}", task.depends_on.len()),
        TaskSort::Attachments => format!("{:06}", task.attachments.len()),
        TaskSort::Children => count(children),
        TaskSort::Blocked => count(blocked),
        // 桌面按"父 id"排：子任务因此聚在父下面，而不是散在列表里。
        TaskSort::Parent => parents
            .get(task.id.as_str())
            .cloned()
            .unwrap_or_else(|| NONE.to_string()),
    }
}

/// 过滤 + 任意列排序（分组键先排）。
pub async fn refine(
    store: &dyn PmStore,
    filter: &TaskFilter,
    tasks: Vec<Task>,
) -> Result<Vec<Task>> {
    let mut rows = tasks;

    // ── 1) 过滤 ──────────────────────────────────────────────────────────
    if let Some(needle) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let needle = needle.to_lowercase();
        rows.retain(|t| {
            t.title.to_lowercase().contains(&needle)
                || t.id.as_str().to_lowercase().contains(&needle)
                || t.description.to_lowercase().contains(&needle)
                || t.assignee
                    .as_deref()
                    .is_some_and(|a| a.to_lowercase().contains(&needle))
        });
    }
    if let Some(raw) = csv(filter.statuses.as_deref()) {
        let set: HashSet<TaskStatus> = typed(&raw);
        rows.retain(|t| set.contains(&t.status));
    }
    if let Some(raw) = csv(filter.priorities.as_deref()) {
        let set: HashSet<Priority> = typed(&raw);
        rows.retain(|t| set.contains(&t.priority));
    }
    if let Some(raw) = csv(filter.task_types.as_deref()) {
        let set: HashSet<TaskType> = typed(&raw);
        rows.retain(|t| set.contains(&t.task_type));
    }
    if let Some(raw) = csv(filter.assignees.as_deref()) {
        // `unassigned` 是"认领人为空"的线上拼写（桌面筛选面板里的同名项）。
        rows.retain(|t| raw.contains(t.assignee.as_deref().unwrap_or("unassigned")));
    }

    // ── 2) 排序 ──────────────────────────────────────────────────────────
    // 分组键先排、`sort` 再排：同一组的行因此连续，切页不会把一组劈成两半。
    let keys: Vec<TaskSort> = filter
        .group_by
        .into_iter()
        .chain(std::iter::once(filter.sort.unwrap_or_default()))
        .collect();
    // store 已经按这几个键排好、方向也还是缺省方向时，不必再排一遍。
    if filter.order.is_none()
        && filter.group_by.is_none()
        && keys.iter().all(|k| {
            matches!(
                k,
                TaskSort::CreatedAt | TaskSort::UpdatedAt | TaskSort::DueAt | TaskSort::Priority
            )
        })
    {
        return Ok(rows);
    }

    let (children, parents) = tree_facts(store, &rows);
    let mut blocked: HashMap<String, usize> = HashMap::new();
    if keys.contains(&TaskSort::Blocked) {
        // 每条一次读 —— 与 `respond()` 算派生字段同价，只在真要按它排时付。
        for t in &rows {
            blocked.insert(
                t.id.to_string(),
                store.compute_blocked_by(&t.id).await?.len(),
            );
        }
    }
    rows.sort_by(|a, b| {
        keys.iter()
            .map(|k| {
                let (ka, kb) = (
                    sort_key(a, *k, &children, &parents, &blocked),
                    sort_key(b, *k, &children, &parents, &blocked),
                );
                match filter.order {
                    Some(SortOrder::Asc) => ka.cmp(&kb),
                    Some(SortOrder::Desc) => kb.cmp(&ka),
                    None if default_desc(*k) => kb.cmp(&ka),
                    None => ka.cmp(&kb),
                }
            })
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(rows)
}

/// 切页：返回 `(本页行, total, has_more)`。
///
/// `with_subtasks` 时 `limit`/`offset` 数**列根**（每个列根连带它在本结果集里的
/// 整棵子树），`total` 与 `has_more` 也只数列根 —— 本页行数是列根 + 子树，比
/// 列根总数大，拿它算 `has_more` 会得出相反的结论。
pub fn page(store: &dyn PmStore, filter: &TaskFilter, tasks: Vec<Task>) -> (Vec<Task>, usize, bool) {
    let limit = acowork_core::list_page::resolve_limit(filter.limit);
    let offset = filter.offset;
    if filter.with_subtasks {
        let (rows, roots_total, page_roots) = roots_page(store, tasks, offset, limit);
        let has_more = offset.saturating_add(page_roots) < roots_total;
        (rows, roots_total, has_more)
    } else {
        let total = tasks.len();
        let rows: Vec<Task> = tasks.into_iter().skip(offset).take(limit).collect();
        let has_more = offset.saturating_add(rows.len()) < total;
        (rows, total, has_more)
    }
}

/// 列根分页：`limit`/`offset` 数列根，每个列根连带它在本结果集里的整棵子树。
///
/// "列根"与桌面 `boardStore.columnRoots` 同一个判定：父不存在（被过滤掉了）或
/// 父子不同列。判定只看本次过滤后的结果集，"过滤先于分页"才成立。
///
/// 返回 `(本页行, 列根总数, 本页列根数)`。
fn roots_page(
    store: &dyn PmStore,
    tasks: Vec<Task>,
    offset: usize,
    limit: usize,
) -> (Vec<Task>, usize, usize) {
    let status_of: HashMap<String, TaskStatus> =
        tasks.iter().map(|t| (t.id.to_string(), t.status)).collect();
    let parent_of: Vec<Option<String>> = tasks
        .iter()
        .map(|t| store.parent_of(&t.id).map(|p| p.to_string()))
        .collect();
    // 结果集内的父子表：父 → 子下标。子任务按 created_at 升序，与
    // `boardStore.childrenOf` 一致（store 的排序是列的排序，不是子树的排序）。
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let index_of: HashMap<&str, usize> = tasks
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.as_str(), i))
        .collect();
    let mut roots: Vec<usize> = Vec::new();
    for i in 0..tasks.len() {
        // 父在结果集里、且与本任务同列 → 它不是列根，跟着父走；其余都是列根
        // （无父 / 父被过滤掉 / 父在另一列 —— 与 `columnRoots` 同一判定）。
        match parent_of[i].as_deref().and_then(|p| index_of.get(p).copied()) {
            Some(p) if status_of[&tasks[p].id.to_string()] == tasks[i].status => {
                children.entry(p).or_default().push(i);
            }
            _ => roots.push(i),
        }
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| tasks[*a].created_at.cmp(&tasks[*b].created_at));
    }

    let mut order: Vec<usize> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let roots_total = roots.len();
    let page_roots: Vec<usize> = roots.into_iter().skip(offset).take(limit).collect();
    // 逆序压栈 → 出栈即先序，且同级保持 created_at 升序。
    for &root in page_roots.iter().rev() {
        stack.push(root);
        while let Some(i) = stack.pop() {
            order.push(i);
            if let Some(kids) = children.get(&i) {
                for &kid in kids.iter().rev() {
                    stack.push(kid);
                }
            }
        }
    }

    let page_root_count = page_roots.len();
    let mut slots: Vec<Option<Task>> = tasks.into_iter().map(Some).collect();
    let rows = order
        .into_iter()
        .filter_map(|i| slots[i].take())
        .collect::<Vec<_>>();
    (rows, roots_total, page_root_count)
}
