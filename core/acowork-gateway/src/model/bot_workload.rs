//! 一只 bot 最近一次上报的用量快照（MQTT `acowork/agents/{id}/workload`）。
//!
//! Runtime 每 60s 上报一次自己的累计 token 与本周工时（各自读自己的
//! `private.sqlite`，见 `acowork-runtime/src/adapter/http/server.rs`），
//! Gateway 订阅后存在这里，`GET /api/dashboard/bot-workload` 只读这份缓存
//! —— 排行榜不再需要向每只 bot 扇出。

/// 快照本身。两个数字都由 Runtime 自己算好：Gateway 不做聚合，只排序分页。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotWorkloadSnapshot {
    /// 全期累计 token（input + output）。
    pub tokens: u64,
    /// 本自然周的工作时长（ms），按 Runtime 所在机器的本地日历切周。
    pub worked_ms: u64,
}

/// 线上形态（Runtime 发的 JSON）。两个字段都是必填：缺一个就整条丢弃，
/// 而不是把缺的那个当成 0 —— 排行榜里一个假的 0 比一条缺失更糟。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BotWorkloadSnapshotWire {
    pub tokens: u64,
    pub worked_ms: u64,
}

impl From<BotWorkloadSnapshotWire> for BotWorkloadSnapshot {
    fn from(w: BotWorkloadSnapshotWire) -> Self {
        Self {
            tokens: w.tokens,
            worked_ms: w.worked_ms,
        }
    }
}
