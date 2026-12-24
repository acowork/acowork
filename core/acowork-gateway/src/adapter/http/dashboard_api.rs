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
//!
//! ponytail: 缓存只在 Gateway 进程内存里 —— 重启后要等每只 Runtime 下一个
//! 60s 上报周期才有数据（这段时间排行榜是空的，不是错数）。要「重启即有」
//! 就得把它落到 sqlite，代价是多一份持久化；现在的上限是有意的。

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
    let now_ms = now_ms();
    let mut rows: Vec<BotWorkloadRow> = {
        let gw = state.gateway_state.read().await;
        let installed: std::collections::HashSet<&str> = gw
            .installed_agents
            .values()
            .map(|i| i.instance_id.as_str())
            .collect();
        gw.bot_workload
            .iter()
            // 卸载掉的实例的旧快照不能赖在排行里；停报太久的那份数字也已经
            // 不代表这只 bot 的现状了。两种都当它不是排行的一员。
            .filter(|(id, snap)| installed.contains(id.as_str()) && !snap.is_stale(now_ms))
            .map(|(id, snap)| BotWorkloadRow {
                instance_id: id.clone(),
                tokens: snap.tokens,
                worked_ms: snap.worked_ms,
            })
            .collect()
    };

    // ADR-087 D5：看不见的 agent 不进排行、不进合计。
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

    Json(rank_and_page(rows, q.page, page_size))
}

/// 排行 + 分页：排序在前、切片在后，合计按**整个排行**算。
///
/// 抽成纯函数是为了能被钉住 —— handler 只负责读缓存与过滤可见性。
fn rank_and_page(
    mut rows: Vec<BotWorkloadRow>,
    page: Option<usize>,
    page_size: usize,
) -> BotWorkloadResponse {
    rows.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.instance_id.cmp(&b.instance_id)));

    let total = rows.len();
    let page_count = total.div_ceil(page_size).max(1);
    // 越界的页码夹回最后一页：换账号 / 数据变少时前端手上的旧页码不该报错。
    let page = page.unwrap_or(0).min(page_count - 1);
    let start = page * page_size;
    let page_rows = rows
        .get(start..(start + page_size).min(total))
        .unwrap_or_default()
        .to_vec();

    BotWorkloadResponse {
        page,
        page_size,
        page_count,
        total,
        total_tokens: rows.iter().map(|r| r.tokens).sum(),
        total_worked_ms: rows.iter().map(|r| r.worked_ms).sum(),
        rows: page_rows,
    }
}

/// Unix ms —— 只用来判断快照是否还新鲜。
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, tokens: u64) -> BotWorkloadRow {
        BotWorkloadRow {
            instance_id: id.to_string(),
            tokens,
            worked_ms: tokens / 10,
        }
    }

    fn ids(page: &BotWorkloadResponse) -> Vec<&str> {
        page.rows.iter().map(|r| r.instance_id.as_str()).collect()
    }

    #[test]
    fn pages_are_slices_of_one_stable_ranking() {
        let rows: Vec<BotWorkloadRow> =
            (0..45).map(|i| row(&format!("b{i:02}"), 1000 - i)).collect();

        let p0 = rank_and_page(rows.clone(), None, 20);
        let p1 = rank_and_page(rows.clone(), Some(1), 20);
        let p2 = rank_and_page(rows.clone(), Some(2), 20);

        assert_eq!((p0.page, p0.page_count, p0.total), (0, 3, 45));
        // 第 2 页是 21..=40 名，不是「第一页之后的任意 20 个」。
        assert_eq!(ids(&p1)[0], "b20");
        assert_eq!(ids(&p1)[19], "b39");
        assert_eq!(ids(&p2), vec!["b40", "b41", "b42", "b43", "b44"]);
        // 合计按全集算：每一页给的都是同一个数。
        assert_eq!(p0.total_tokens, p1.total_tokens);
        assert_eq!(p0.total_tokens, rows.iter().map(|r| r.tokens).sum::<u64>());
        assert_eq!(p0.total_worked_ms, p2.total_worked_ms);
    }

    #[test]
    fn equal_token_counts_rank_by_id_and_never_drift_across_pages() {
        let rows = vec![row("z", 5), row("a", 5), row("m", 5)];
        let p0 = rank_and_page(rows.clone(), Some(0), 2);
        let p1 = rank_and_page(rows, Some(1), 2);
        assert_eq!(ids(&p0), vec!["a", "m"]);
        assert_eq!(ids(&p1), vec!["z"]);
    }

    #[test]
    fn a_page_past_the_end_clamps_instead_of_answering_empty() {
        let rows: Vec<BotWorkloadRow> = (0..3).map(|i| row(&format!("b{i}"), 10)).collect();
        let page = rank_and_page(rows, Some(9), 20);
        assert_eq!(page.page, 0);
        assert_eq!(page.rows.len(), 3);
    }

    #[test]
    fn an_empty_ranking_still_answers_one_page() {
        let page = rank_and_page(Vec::new(), Some(4), 20);
        assert_eq!((page.page, page.page_count, page.total), (0, 1, 0));
        assert!(page.rows.is_empty());
        assert_eq!(page.total_tokens, 0);
    }
}
