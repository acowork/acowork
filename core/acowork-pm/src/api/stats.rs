//! 任务统计 handler（工作台 Dashboard，P1）。内部路径 `/stats`，公开路径
//! `/api/pm/stats`。
//!
//! 为什么是**查询参数**而不是三个 REST 路径（`/agents/{id}/stats` 等）：
//! 同一个数据集（`tasks` 表）三种筛选口径，路由只为参数服务会带来三份
//! 一样的 handler；其中 `assignee` 还可以同时是人和 agent，按资源建路径
//! 反而要说清"谁是谁"。

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;

use crate::error::PmError;
use crate::types::{ProjectId, StatsScope, StatsWindow, TaskStats, TaskStatsQuery, WorkflowId};

use super::ApiState;

/// `GET /stats` 的查询串。
///
/// 全部字段按字符串进、在这里解析 —— 非法值必须是 `400`，而不是 axum 的
/// 反序列化 `422`：调用方（桌面端）要的是"你传错了"这一个事实。
#[derive(Debug, Deserialize)]
pub struct StatsParams {
    /// `assignee` | `project` | `workflow`
    scope: String,
    scope_id: String,
    /// `week` | `month` | `all`，默认 `week`
    #[serde(default)]
    window: Option<String>,
    /// 调用方时区，东八区 = `480`
    #[serde(default)]
    tz_offset_minutes: Option<i32>,
}

fn parse_scope(scope: &str, scope_id: &str) -> Result<StatsScope, PmError> {
    match scope {
        // `me` / `agent` 是同一件事：指派给某个 actor，不区分人还是 agent。
        "assignee" | "me" | "agent" => Ok(StatsScope::Assignee(scope_id.to_string())),
        "project" => ProjectId::parse(scope_id)
            .map(StatsScope::Project)
            .map_err(|id| PmError::BadRequest(format!("invalid project id: {id}"))),
        "workflow" => WorkflowId::parse(scope_id)
            .map(StatsScope::Workflow)
            .map_err(|id| PmError::BadRequest(format!("invalid workflow id: {id}"))),
        other => Err(PmError::BadRequest(format!(
            "unknown scope '{other}', expected assignee|project|workflow"
        ))),
    }
}

fn parse_window(window: Option<&str>) -> Result<StatsWindow, PmError> {
    match window.unwrap_or("week") {
        "week" => Ok(StatsWindow::Week),
        "month" => Ok(StatsWindow::Month),
        "all" => Ok(StatsWindow::All),
        other => Err(PmError::BadRequest(format!(
            "unknown window '{other}', expected week|month|all"
        ))),
    }
}

impl StatsParams {
    pub fn into_query(self) -> Result<TaskStatsQuery, PmError> {
        Ok(TaskStatsQuery {
            scope: parse_scope(&self.scope, &self.scope_id)?,
            window: parse_window(self.window.as_deref())?,
            tz_offset_minutes: self.tz_offset_minutes.unwrap_or(0),
        })
    }
}

/// `GET /stats?scope=…&scope_id=…&window=…&tz_offset_minutes=…`
#[tracing::instrument(skip(state, params))]
pub async fn stats(
    State(state): State<ApiState>,
    Query(params): Query<StatsParams>,
) -> Result<Json<TaskStats>, PmError> {
    let query = params.into_query()?;
    Ok(Json(state.store.task_stats(query).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_aliases_resolve_to_assignee() {
        for scope in ["assignee", "me", "agent"] {
            assert_eq!(
                parse_scope(scope, "human").unwrap(),
                StatsScope::Assignee("human".into())
            );
        }
    }

    #[test]
    fn project_and_workflow_ids_are_validated() {
        assert!(parse_scope("project", "p-abc123").is_ok());
        assert!(parse_scope("project", "not-a-project").is_err());
        assert!(parse_scope("workflow", "w-abc123").is_ok());
        assert!(parse_scope("workflow", "p-abc123").is_err());
    }

    #[test]
    fn unknown_scope_and_window_are_bad_requests() {
        assert!(parse_scope("everything", "x").is_err());
        assert!(parse_window(Some("year")).is_err());
        assert_eq!(parse_window(None).unwrap(), StatsWindow::Week);
    }
}
