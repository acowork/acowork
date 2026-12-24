//! 一只 bot 最近一次上报的用量快照（MQTT `acowork/agents/{id}/workload`）。
//!
//! Runtime 每 60s 上报一次自己的累计 token 与本周工时（各自读自己的
//! `private.sqlite`，见 `acowork-runtime/src/adapter/mqtt/workload_reporter.rs`），
//! Gateway 订阅后存在这里，`GET /api/dashboard/bot-workload` 只读这份缓存
//! —— 排行榜不再需要向每只 bot 扇出。

/// 快照多久没更新就当它不再代表这只 bot 的现状。
///
/// 上报是 60s 一轮，给 5 轮宽限：一次网络抖动不该让一只 bot 掉出排行，
/// 但停报五分钟（进程死了 / 机器关了）之后还挂着最后一组数字，读者会把它
/// 当成"现在"。
pub const STALE_AFTER_MS: u64 = 5 * 60 * 1000;

/// 快照本身。两个数字都由 Runtime 自己算好：Gateway 不做聚合，只排序分页。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotWorkloadSnapshot {
    /// 全期累计 token（input + output）。
    pub tokens: u64,
    /// 本自然周的工作时长（ms），按 Runtime 所在机器的本地日历切周。
    pub worked_ms: u64,
    /// Gateway 收到这条快照的时刻（Unix ms）。不是 Runtime 发的 —— 判断
    /// "还新鲜吗"要用收方的钟。
    pub received_at_ms: u64,
}

impl BotWorkloadSnapshot {
    /// 从线上形态落地，打上收到的时刻。
    pub fn received(wire: BotWorkloadSnapshotWire, now_ms: u64) -> Self {
        Self {
            tokens: wire.tokens,
            worked_ms: wire.worked_ms,
            received_at_ms: now_ms,
        }
    }

    /// 已经太久没更新 —— 排行里不该再出现它。
    pub fn is_stale(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.received_at_ms) > STALE_AFTER_MS
    }
}

/// 线上形态（Runtime 发的 JSON）。两个字段都是必填：缺一个就整条丢弃，
/// 而不是把缺的那个当成 0 —— 排行榜里一个假的 0 比一条缺失更糟。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BotWorkloadSnapshotWire {
    pub tokens: u64,
    pub worked_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_goes_stale_after_the_grace_window() {
        let wire = BotWorkloadSnapshotWire {
            tokens: 10,
            worked_ms: 20,
        };
        let snap = BotWorkloadSnapshot::received(wire, 1_000);
        assert_eq!((snap.tokens, snap.worked_ms, snap.received_at_ms), (10, 20, 1_000));
        // 4 轮没到就掉榜会让一次抖动变成一次消失；超过宽限才掉。
        assert!(!snap.is_stale(1_000 + STALE_AFTER_MS));
        assert!(snap.is_stale(1_000 + STALE_AFTER_MS + 1));
        // 收方的钟比快照还早（时钟回拨）不该判成"过期"。
        assert!(!snap.is_stale(0));
    }
}
