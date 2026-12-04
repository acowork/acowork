//! 审批人（reviewer）规则：**一处实现，三面共用**。
//!
//! ## 为什么是一个独立中间件模块
//!
//! 「谁验收这个任务」原先根本不是一个事实：`Task` 上没有字段，`submit_task`
//! 把每一次提交写成 `review_status=pending`（ADR-125 D6），`review_task` 只
//! 记录**点按钮的是谁**、不判「该由谁点」。于是"默认项目 owner"只是每个人
//! 脑子里的约定 —— 换一个人点、或者两个人同时点，服务端都认。
//!
//! 这份规则一旦写进某个面，就会立刻长出第二份：store 写路径要校验、REST 响应
//! 要返回生效值、通知链路要知道 @ 谁。分层规则与 [`crate::group_chat`] 相同：
//! `types`（数据模型）→ **本模块（中间件）** → `store` / `api` / `mcp`（业务）。
//! 本模块只依赖数据模型与错误类型，任何面都不需要认识另一个面。
//!
//! ## 两条规则
//!
//! 1. **默认值不物化**：`Task::reviewer_id == None` 表示"跟随容器 owner"，
//!    生效值由 [`effective`] 现算。把 owner 抄进每个任务，一次所有权转让就会
//!    留下整批还指向旧 owner 的任务 —— 而"转让后审批人跟着走"正是这条默认值
//!    的全部意义。
//! 2. **显式值必须是容器的人类成员**：验收是一道人工闸，一个不在群里的 agent
//!    身份既没有界面点"批准"，也没有「在卡片上看到这条提交」的资格。

use crate::error::{PmError, Result};
use crate::store::contract::PmStore;
use crate::types::{MemberKind, Task};

/// 生效审批人 = 显式指定 ?? 容器 owner。
///
/// 空串按"没指定"处理：前端把下拉框清回默认值时发的是 `""`，而 `""` 作为
/// 审批人既不能显示也不能 @ —— 它在语义上就是 `None`，只允许有一个读法。
pub(crate) fn effective<'a>(explicit: Option<&'a str>, owner: &'a str) -> &'a str {
    match explicit.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => v,
        None => owner,
    }
}

/// 写路径的归一化：`Some("")` / 纯空白 → `None`（= 恢复默认）。
pub(crate) fn normalize(explicit: Option<String>) -> Option<String> {
    explicit
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// 任务的**生效审批人**（读路径）：取容器 owner 后交给 [`effective`]。
///
/// store 只在这里出现一次，API 响应层与 MCP 两个面都调它 —— 派生口径只有
/// 一份，加一个"审批人还能怎么来"的来源时不需要在两个投影里各记一次。
/// 容器已不在（任务持有悬空 id）时只回显式值。
pub(crate) async fn effective_for(store: &dyn PmStore, task: &Task) -> Result<Option<String>> {
    let owner = if let Some(pid) = &task.project_id {
        store.get_project(pid).await?.map(|p| p.owner().to_string())
    } else if let Some(wid) = &task.workflow_id {
        store
            .get_workflow(wid)
            .await?
            .map(|w| w.owner().to_string())
    } else {
        None
    };
    let explicit = task.reviewer_id.as_deref();
    Ok(match owner {
        Some(owner) => Some(effective(explicit, &owner).to_string()),
        None => explicit.map(str::to_string),
    })
}

/// 校验一个**显式**审批人：必须是容器的成员，且是人类账号。
///
/// `kind_of` 由调用方（store）从容器成员表提供 —— 本模块不持有成员表，也不
/// 反向依赖 store，所以同一条规则对 `Project` 与 `Workflow` 都成立。
///
/// 默认值（容器 owner）**不**过这道闸：它是用户/系统的选择，不是一个待校验的
/// 输入。owner 若恰好是 agent 身份，那是容器自身的配置问题，静默改写默认值
/// 只会把问题藏起来（谁也没被告知审批人变了）。
pub(crate) fn ensure_assignable(
    explicit: &str,
    container_id: &str,
    kind_of: impl Fn(&str) -> Option<MemberKind>,
) -> Result<()> {
    let id = explicit.trim();
    if id.is_empty() {
        // 归一化之后不该走到这里；宁可当"没指定"而不是报一个用户看不懂的成员错。
        return Ok(());
    }
    match kind_of(id) {
        Some(MemberKind::User) => Ok(()),
        Some(MemberKind::Agent) => Err(PmError::ReviewerNotHuman {
            reviewer: id.to_string(),
        }),
        None => Err(PmError::ReviewerNotContainerMember {
            reviewer: id.to_string(),
            container_id: container_id.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 容器成员的假事实表：`kind_of` 的测试替身。
    fn roster(entries: &'static [(&'static str, MemberKind)]) -> impl Fn(&str) -> Option<MemberKind> {
        move |id| {
            entries
                .iter()
                .find(|(member, _)| *member == id)
                .map(|(_, kind)| *kind)
        }
    }

    #[test]
    fn explicit_wins_over_the_owner() {
        assert_eq!(effective(Some("u-alice"), "u-owner"), "u-alice");
    }

    /// 没有显式值就是 owner —— 转让后自动跟着走，不需要回填任何任务。
    #[test]
    fn absent_falls_back_to_the_owner() {
        assert_eq!(effective(None, "u-owner"), "u-owner");
    }

    /// `""` 与纯空白必须读成"没指定"：前端清空下拉框发的就是空串。
    #[test]
    fn blank_reads_as_unset() {
        assert_eq!(effective(Some(""), "u-owner"), "u-owner");
        assert_eq!(effective(Some("   "), "u-owner"), "u-owner");
        assert_eq!(normalize(Some("  ".into())), None);
        assert_eq!(normalize(None), None);
        assert_eq!(normalize(Some(" u-x ".into())), Some("u-x".to_string()));
    }

    #[test]
    fn a_human_member_is_assignable() {
        let kind = roster(&[("u-alice", MemberKind::User)]);
        assert!(ensure_assignable("u-alice", "p-1", kind).is_ok());
    }

    /// 成员但是 agent：拒绝，而且错误码要能让调用方分辨"邀请一个人"与
    /// "他不是人"。
    #[test]
    fn an_agent_member_is_not_an_approver() {
        let kind = roster(&[("inst-9", MemberKind::Agent)]);
        let err = ensure_assignable("inst-9", "p-1", kind).unwrap_err();
        assert_eq!(err.error_code(), "reviewer_not_human");
    }

    #[test]
    fn a_non_member_is_refused() {
        let kind = roster(&[]);
        let err = ensure_assignable("u-bob", "p-1", kind).unwrap_err();
        assert_eq!(err.error_code(), "reviewer_not_member");
    }
}