//! 群聊同步：把「项目 / 工作流」的群事实推给 chat 域（design 27 §8.3）。
//!
//! ## 为什么是一个独立中间件模块
//!
//! 这份逻辑原先住在 `api::projects` / `api::workflows` 里，于是任何**不是**
//! HTTP 的入口都得反向依赖表现层：pm 面的 `pm_add_project_member` 和 workflow
//! 面的 `workflow_create` / `workflow_add_member` 都在 `use crate::api::…`。
//! 依赖方向因此变成「业务 → 表现层」，而 `api` 一旦引入 axum 类型（`ApiState`
//! / `Json`），MCP 面就会被一起拖进 HTTP 层。
//!
//! 分层规则：`types`（数据模型）→ **本模块（中间件）** → `api` / `workflow_mcp`
//! / `mcp`（业务）。middleware 只依赖数据模型与 `gateway_client`，两个面各自
//! 向下调用它，谁也不需要认识谁。
//!
//! ## 一条同步路径，两个容器
//!
//! 项目的成员集合与工作流的成员集合形状相同（`instance_id` + `owner()`），
//! 所以「参与者 = owner ∪ members」这条规则只该有一份实现：
//! [`GroupChatSpec::for_project`] / [`GroupChatSpec::for_workflow`] 把两种容器
//! 收敛成同一个 [`GroupChatSpec`]，[`sync`] 只认这个 spec。重复实现的下场是
//! 某天只有一边把 owner 算进参与者，而 `sync_group` 是**收敛**语义 ——
//! 少算 owner 就等于把人类 owner 踢出群聊（还顺手翻转会话的
//! `has_human_participant` 事实）。

use crate::types::{Project, Workflow};

/// Gateway 地址 + 内部服务 token；`None` = 无 Gateway（独立/测试模式），同步
/// 直接 no-op。
pub(crate) type GatewayHandle = Option<(String, Option<String>)>;

/// 一次群聊收敛所需的事实。
///
/// 结构化而不是四个位置参数：`sync(id, title, participants, owner)` 的
/// `participants` / `owner` 顺序一旦接反，类型检查看不出来，症状是 owner 被
/// 从群里挤掉。
#[derive(Debug, Clone)]
pub(crate) struct GroupChatSpec {
    pub id: String,
    pub title: String,
    pub owner: String,
    pub participants: Vec<String>,
}

impl GroupChatSpec {
    /// 项目 → spec（owner 取 `Project::owner`，转让后以 `owner_id` 为准）。
    pub(crate) fn for_project(project: &Project) -> Self {
        Self::new(
            project.id.as_str(),
            &project.title,
            project.owner(),
            project.members.iter().map(|m| m.instance_id.as_str()),
        )
    }

    /// 工作流 → spec（与项目同一套规则，见模块注释）。
    pub(crate) fn for_workflow(workflow: &Workflow) -> Self {
        Self::new(
            workflow.id.as_str(),
            &workflow.title,
            workflow.owner(),
            workflow.members.iter().map(|m| m.instance_id.as_str()),
        )
    }

    fn new<'a>(
        id: &str,
        title: &str,
        owner: &str,
        members: impl Iterator<Item = &'a str>,
    ) -> Self {
        // Participants are a **converged** set: `sync_group` replaces the roster
        // with exactly this list, so the owner must be in it even when the
        // members table does not carry them.
        let mut participants: Vec<String> = std::iter::once(owner.to_string())
            .chain(members.map(str::to_string))
            .collect();
        participants.sort();
        participants.dedup();
        Self {
            id: id.to_string(),
            title: title.to_string(),
            owner: owner.to_string(),
            participants,
        }
    }
}

/// 把 spec 推给 chat 域。best-effort：PM 是唯一真值，下一次调用会收敛。
pub(crate) fn sync(gateway: &GatewayHandle, spec: GroupChatSpec) {
    let Some((gw_url, token)) = gateway else {
        return;
    };
    let provisioner = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
    tokio::spawn(async move {
        provisioner
            .sync_group(&spec.id, &spec.title, &spec.participants, &spec.owner)
            .await;
    });
}

/// 告诉 chat 域「这个容器已删除」。
///
/// 与 [`sync`] 不同，这一条**必须到达**：user service 的删除闸门把它当作硬
/// 前置条件，而删除不会再被重放（`sync` 只为存活的容器跑）。所以在同一段
/// 预热窗口（约 2 分钟，覆盖 Gateway / user service 启动）内重试；窗口尽头
/// 仍是 best-effort —— 丢一次的代价是一个谁也删不掉的群聊，而不是删不掉的
/// 容器。
pub(crate) fn mark_deleted(gateway: &GatewayHandle, id: &str) {
    let Some((gw_url, token)) = gateway else {
        return;
    };
    let client = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
    let id = id.to_string();
    tokio::spawn(async move {
        // ~0/10/30/60/100s — the same cumulative ~2min warm-up window the
        // group-chat backfill uses, for the same reason.
        let backoffs = [0u64, 10, 20, 30, 40];
        for (attempt, &delay) in backoffs.iter().enumerate() {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            }
            if client.mark_group_deleted(&id).await {
                return;
            }
            tracing::warn!(container_id = %id, attempt, "group delete-mark push failed — retrying within the warm-up window");
        }
        tracing::error!(
            container_id = %id,
            "group delete-mark never landed — the container's group chat stays owner-undeletable"
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        MemberKind, Project, ProjectId, ProjectMember, Workflow, WorkflowId, WorkflowMember,
        WorkflowStatus,
    };

    fn member(id: &str) -> ProjectMember {
        ProjectMember {
            instance_id: id.to_string(),
            kind: MemberKind::Agent,
            added_at: chrono::Utc::now(),
        }
    }

    fn project(owner_id: Option<&str>, created_by: &str, members: &[&str]) -> Project {
        Project {
            id: ProjectId::generate(),
            title: "proj".into(),
            description: String::new(),
            status: crate::types::ProjectStatus::Active,
            created_by: created_by.into(),
            owner_id: owner_id.map(str::to_string),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            metadata: Default::default(),
            members: members.iter().map(|id| member(id)).collect(),
        }
    }

    fn workflow(owner_id: Option<&str>, created_by: &str, members: &[&str]) -> Workflow {
        Workflow {
            id: WorkflowId::generate(),
            title: "wf".into(),
            description: String::new(),
            status: WorkflowStatus::Draft,
            created_by: created_by.into(),
            owner_id: owner_id.map(str::to_string),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            metadata: Default::default(),
            members: members
                .iter()
                .map(|id| WorkflowMember {
                    instance_id: (*id).to_string(),
                    kind: MemberKind::Agent,
                    added_at: chrono::Utc::now(),
                })
                .collect(),
            schedule: None,
            definition: Default::default(),
            doc_path: None,
        }
    }

    /// The owner is always a participant — `sync_group` converges the roster, so
    /// a members-only list evicts the human owner from their own group.
    #[test]
    fn participants_always_include_the_owner() {
        let spec = GroupChatSpec::for_project(&project(None, "u-owner", &[]));
        assert_eq!(spec.participants, vec!["u-owner".to_string()]);
        assert_eq!(spec.owner, "u-owner");

        let spec = GroupChatSpec::for_project(&project(None, "u-owner", &["a1", "u-owner"]));
        assert_eq!(
            spec.participants,
            vec!["a1".to_string(), "u-owner".to_string()],
            "sorted and deduped"
        );
    }

    /// A transferred container's group is governed by the new owner, not the
    /// creator.
    #[test]
    fn transfer_wins_over_creator() {
        let spec = GroupChatSpec::for_project(&project(Some("u-new"), "u-old", &["u-old"]));
        assert_eq!(spec.owner, "u-new");
        assert!(
            spec.participants.contains(&"u-new".to_string()),
            "the new owner must be in the roster"
        );
    }

    /// Workflows follow the same rule, so the two containers cannot drift.
    #[test]
    fn workflow_spec_matches_the_project_rule() {
        let w = workflow(Some("u-new"), "u-old", &["a1"]);
        let spec = GroupChatSpec::for_workflow(&w);
        assert_eq!(spec.owner, "u-new");
        assert_eq!(spec.id, w.id.as_str());
        assert_eq!(spec.title, "wf");
        assert_eq!(
            spec.participants,
            vec!["a1".to_string(), "u-new".to_string()]
        );
    }

    /// No Gateway (standalone / tests) ⇒ both pushes are no-ops, not panics.
    #[test]
    fn without_a_gateway_the_pushes_are_no_ops() {
        let p = project(None, "u-owner", &[]);
        sync(&None, GroupChatSpec::for_project(&p));
        mark_deleted(&None, p.id.as_str());
    }
}
