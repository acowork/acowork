//! 项目文档目录同步：把「项目 id + 当前 roster」推给 doc 域。
//!
//! ## 为什么是中间件
//!
//! 和 [`crate::group_chat`] 同一层、同一理由：项目 / 工作流的写入口散落在
//! REST（`api::projects`）与 MCP（`mcp::tools`）两个业务面，把「推给 doc」写进
//! 任一表现层，另一个面就得反向依赖它。本模块只依赖数据模型和
//! [`crate::gateway_client`]，两个面各自向下调用。
//!
//! ## 推什么、不推什么
//!
//! doc 侧认三件事：目录叫 `项目管理/<project_id>`（**目录名恒等于 id**，
//! 否则已落地的 `doc_refs` 全部失效）、显示标签是项目标题（`display_name`，
//! 重命名只换标签不动路径）、ACL 是这一次推送的 roster。
//!
//! ## roster 的唯一实现
//!
//! 「参与者 = owner ∪ members」这条规则已经有且只有一份实现
//! （[`crate::group_chat::GroupChatSpec::for_project`]，群聊也是靠它收敛的），
//! 文档 ACL 直接复用它的结果：owner 转让后不需要额外一次推送，成员增删也
//! 不会出现「群里有、文档没权限」这种两套口径。
//!
//! best-effort：PM 是项目与 roster 的唯一真值，doc 侧下一次推送会收敛；
//! 失败只记日志，不影响项目写入本身（目录缺了下次启动的回填会补）。

use crate::group_chat::GatewayHandle;
use crate::types::Project;

/// 一次推送所需的项目事实。
#[derive(Debug, Clone)]
pub(crate) struct ProjectDocsSpec {
    pub project_id: String,
    /// 项目标题 —— doc 侧存成目录的 `display_name`，前端据此把
    /// `p-1a2b3c` 显示成 `ACowork`，路径仍是 `项目管理/p-1a2b3c`。
    pub title: String,
    /// 拿到 `edit` 的主体（owner ∪ members，见模块注释）。
    pub members: Vec<String>,
}

impl ProjectDocsSpec {
    pub(crate) fn for_project(project: &Project) -> Self {
        Self {
            project_id: project.id.as_str().to_string(),
            title: project.title.clone(),
            members: crate::group_chat::GroupChatSpec::for_project(project).participants,
        }
    }
}

/// 把一批项目推给 doc 域（批量：启动回填是一次请求，不是每项目一次）。
///
/// 返回 doc 是否全部收敛成功 —— 回填循环用它决定要不要继续重试；单点写路径
/// 忽略返回值（下一次必然再推）。
pub(crate) async fn push(gateway: &GatewayHandle, specs: &[ProjectDocsSpec]) -> bool {
    let Some((gw_url, token)) = gateway else {
        return true; // 无 Gateway（独立/测试模式）：没有 doc 域可推，不算失败
    };
    if specs.is_empty() {
        return true;
    }
    let client = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
    let payload: Vec<crate::gateway_client::ProjectDocPush> = specs
        .iter()
        .map(|s| crate::gateway_client::ProjectDocPush {
            project_id: s.project_id.clone(),
            title: s.title.clone(),
            members: s.members.clone(),
        })
        .collect();
    client.sync_project_docs(&payload).await
}

/// 收敛一个项目的目录（创建 / 改 owner / 成员增删 / 改名后的统一入口）。
pub(crate) fn sync_for(gateway: &GatewayHandle, project: &Project) {
    sync(gateway, ProjectDocsSpec::for_project(project));
}

/// 推送单个项目（[`sync_for`] 的实现，供批量路径复用）。
fn sync(gateway: &GatewayHandle, spec: ProjectDocsSpec) {
    if gateway.is_none() {
        return;
    }
    let gateway = gateway.clone();
    tokio::spawn(async move {
        push(&gateway, &[spec]).await;
    });
}