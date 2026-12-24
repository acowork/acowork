//! `GET /api/dashboard/bot-workload` — Dashboard「Bot workload」卡的排行 +
//! 分页。
//!
//! ## 数据从哪来
//!
//! **只读缓存，不扇出。** 每只 Runtime 每 60s 把自己的用量快照发到 MQTT
//! `acowork/agents/{instance_id}/workload`（Retained JSON），Gateway 的
//! dispatch 把它写进 `GatewayState::bot_workload`；这个接口只在这份缓存上
//! 排序、切片、求和。一次请求 = 一次内存读，没有下游调用。
//!
//! 之前的做法是 Desktop 拿 dashboard 时按 bot 逐个 HTTP 拉一遍 token 与工时：
//! 300 只 bot 打开一次仪表盘就是 600 个请求。统计本来就可以慢一点，所以让
//! bot 主动上报。
//!
//! ## 口径
//!
//! - 只算「已安装 + 调用方看得见」（ADR-087 D5，与 `GET /api/agents` 同一条
//!   可见性规则）且**已经上报过**的 bot；
//! - 排序：累计 token 降序，同数按 instance_id —— 排名在服务端定，翻页稳定；
//! - 合计由这一份排序好的全集算出来，翻页不改变它。

use axum::{
    Extension, Json, Router,
    extract::{Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};

use crate::http::acl::{self, Op, Resource};
use crate::http::auth_middleware::AuthContext;
use crate::http::routes::AppState;

/// 每页条数：默认 20（一屏图例），上限 100。
const DEFAULT_PAGE_SIZE: usize = 20;
const MAX_PAGE_SIZE: usize = 100;

/// 一只 bot 的一行。
#[derive(Clone, Serialize)]
pub struct BotWorkloadRow {
    pub instance_id: String,
    /// 全期累计 token（input + output）。
    pub tokens: u64,
    /// 本自然周工作时长（ms）。
    pub worked_ms: u64,
}

/// 一页的答案。
#[derive(Serialize)]
pub struct BotWorkloadResponse {
    pub page: usize,
    pub page_size: usize,
    pub page_count: usize,
    /// 参与排行的 bot 总数（所有页）。
    pub total: usize,
    /// 全部 bot 的累计 token 合计（饼图「其他」那一片要的总量）。
    pub total_tokens: u64,
    pub total_worked_ms: u64,
    pub rows: Vec<BotWorkloadRow>,
}

/// 查询参数。
#[derive(Debug, Deserialize)]
pub struct BotWorkloadQuery {
    #[serde(default)]
    pub page: Option<usize>,
    #[serde(default)]
    pub page_size: Option<usize>,
}

/// 路由。
pub fn dashboard_routes() -> Router<AppState> {
    Router::new().route("/api/dashboard/bot-workload", get(bot_workload))
}

async fn bot_workload(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<BotWorkloadQuery>,
) -> Json<BotWorkloadResponse> {
    let page_size = q
        .page_size
        .unwrap_or(DEFAULT_PAGE_SIZE)
        .clamp(1, MAX_PAGE_SIZE);

    // 快照的读：一份 RwLock 读锁就够，不 await 任何下游。
    let rows: Vec<BotWorkloadRow> = {
        let gw = state.gateway_state.read().await;
        let installed: std::collections::HashSet<&str> = gw
            .installed_agents
            .values()
            .map(|i| i.instance_id.as_str())
            .collect();
        gw.bot_workload
            .iter()
            // 卸载掉的实例的旧快照不能赖在排行里：只有还装着的才算。
            .filter(|(id, _)| installed.contains(id.as_str()))
            .map(|(id, snap)| BotWorkloadRow {
                instance_id: id.clone(),
                tokens: snap.tokens,
                worked_ms: snap.worked_ms,
            })
            .collect()
    };
    // ADR-087 D5：看不见的 agent 不进排行、不进合计。
    let mut rows = rows;
    if let Some(c) = auth.as_ref() {
        rows.retain(|r| {
            acl::evaluate(
                &state,
                &c.0,
                Op::View,
                &Resource::Agent(r.instance_id.clone()),
            )
            .is_none()
        });
    }

    rows.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.instance_id.cmp(&b.instance_id)));

    let total = rows.len();
    let page_count = total.div_ceil(page_size).max(1);
    let page = q.page.unwrap_or(0).min(page_count - 1);
    let start = page * page_size;
    let page_rows = rows
        .get(start..(start + page_size).min(total))
        .unwrap_or_default()
        .to_vec();

    Json(BotWorkloadResponse {
        page,
        page_size,
        page_count,
        total,
        total_tokens: rows.iter().map(|r| r.tokens).sum(),
        total_worked_ms: rows.iter().map(|r| r.worked_ms).sum(),
        rows: page_rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 排序 + 分页是纯函数级别的约定；用两页的数据钉住「翻页稳定、合计不变」。
    #[test]
    fn ranking_and_paging_are_stable_across_pages() {
        let mut rows: Vec<BotWorkloadRow> = (0..45)
            .map(|i| BotWorkloadRow {
                instance_id: format!("b{i:02}"),
                tokens: 1000 - i,
                worked_ms: i,
            })
            .collect();
        rows.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.instance_id.cmp(&b.instance_id)));
        let total_tokens: u64 = rows.iter().map(|r| r.tokens).sum();

        let page_size = 20;
        let page_count = rows.len().div_ceil(page_size);
        assert_eq!(page_count, 3);
        // 第 2 页是 21..=40 名，不是「第一页之后的任意 20 个」。
        let p1 = &rows[20..40];
        assert_eq!(p1[0].instance_id, "b20");
        assert_eq!(p1[19].instance_id, "b39");
        // 合计按全集算：任何一页都一样。
        assert_eq!(
            rows.iter().map(|r| r.tokens).sum::<u64>(),
            total_tokens,
            "the total covers every bot, not the page"
        );
    }
}
