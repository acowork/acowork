//! `SqliteWorkingTimeStore` — the working-time ledger (工作台 P2-A).
//!
//! ## 为什么记区间，而不是"每天累计多少毫秒"
//!
//! 卡片上的「本周」是**用户本地**的自然周，而服务端只认识 UTC。如果这里存
//! 的是 `(day, ms)` 的累计桶，那一天该落在哪一天就已经在写入时定死了 ——
//! 换时区、跨夏令时、或者用户出差，桶都切不回来。存**区间**（`started_at`,
//! `ended_at`）则把"切成哪一天"留到查询时做：`summarize` 是纯函数，接受任意
//! 时区偏移，同一份数据能给出任意时区的分桶。
//!
//! ## 一条不变式，交给数据库
//!
//! 一个会话**最多一段开口区间**（`ended_at IS NULL`）。用「部分唯一索引」
//! 表达而不是靠调用方的 if：进程被杀、并发两次转换、重复 resume，都不该
//! 让一段 working 变成两段。
//!
//! ## 与 `chat_token_usage` 的区别
//!
//! 那张表是**累计**（每会话一行、只增不减），这张表是**流水**（一段一行）。
//! 累计信息可以由流水算出来，反过来不行 —— 这正是「窗口内」之前算不出来的
//! 原因。

use std::collections::BTreeMap;
use std::sync::Arc;

use acowork_core::error::{AcoworkError, Result as AcoworkResult};
use chrono::{DateTime, Datelike, Utc};
use rusqlite::params;
use serde::Serialize;

use crate::SqliteStore;

/// 一天的毫秒数 —— 分桶的除法基。
pub const DAY_MS: i64 = 86_400_000;

/// 一段 working（UTC 毫秒）。`ended_at = None` = 还在进行。
///
/// 不对应数据库行：区间是**值**，DAO 只负责搬运。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkingInterval {
    pub started_at: i64,
    pub ended_at: Option<i64>,
}

/// 一个趋势桶（本地日，`YYYY-MM-DD`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkingBucket {
    pub bucket: String,
    pub working_ms: i64,
}

/// 汇总窗口，按**调用方本地时间**切。
///
/// 与 PM `StatsWindow` 名字像、语义不同，因此没有合并成一个共享枚举：
/// PM 那边切的是任务的 `updated_at`，`all` 还要按**月**分桶；这边切的是
/// 区间，永远按**日**分桶。共用一个枚举只会让两边互相牵制（改一边的分桶
/// 规则要动另一边），所以各自持有自己的两行 `match`，各自测自己的边界。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingWindow {
    /// 本自然周（周一起）。默认值 = 卡片默认显示的窗口。
    #[default]
    Week,
    /// 本自然月（1 号起）。
    Month,
    /// 不限。
    All,
}

impl WorkingWindow {
    /// 窗口起点（UTC 毫秒）；`All` 无起点。
    ///
    /// 先把 `now_ms` 平移到本地时间，在本地日历上算周一/1 号，再平移回
    /// UTC —— 反过来做（在 UTC 日历上算）会让 UTC+8 的用户在周一凌晨看到
    /// 上周的数据。
    pub fn since_ms(self, now_ms: i64, tz_offset_minutes: i32) -> Option<i64> {
        let offset = i64::from(tz_offset_minutes.clamp(-12 * 60, 14 * 60)) * 60_000;
        let local_now = now_ms + offset;
        let today = local_now.div_euclid(DAY_MS);
        let start_day = match self {
            Self::All => return None,
            Self::Week => {
                // 1970-01-01 是周四；+3 让周一对齐到 0。
                let weekday_from_monday = (today + 3).rem_euclid(7);
                today - weekday_from_monday
            }
            Self::Month => {
                let ts = (today * DAY_MS).div_euclid(1000);
                let date = DateTime::from_timestamp(ts, 0)?.date_naive();
                let first = date.with_day(1)?;
                first.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis() / DAY_MS
            }
        };
        Some(start_day * DAY_MS - offset)
    }
}

/// 工作时长汇总：窗口内总量 + 按本地日分桶。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WorkingStats {
    /// 窗口起点的本地日期；`None` = 不限（`all`）。
    pub since: Option<String>,
    pub total_ms: i64,
    pub buckets: Vec<WorkingBucket>,
}

/// 把区间裁进 `[since_ms, now_ms]` 并按**本地**日分桶。
///
/// 三条裁剪规则，各自都有理由：
/// - 起点早于窗口 → 只计窗口内的那部分（跨周的一段不能整段算进本周）；
/// - 还没有 `ended_at` → 计到 `now_ms`（正在干的那一段也是工作时长）；
/// - `ended_at` 晚于 `now_ms`（时钟回拨 / 客户端时间）→ 截到 `now_ms`，
///   不让一次时间跳变造出"未来已工作 3 小时"。
pub fn summarize(
    intervals: &[WorkingInterval],
    since_ms: Option<i64>,
    now_ms: i64,
    tz_offset_minutes: i32,
) -> WorkingStats {
    // 与 PM 的 `/stats` 同一条边界：UTC−12:00 … UTC+14:00。
    let offset = i64::from(tz_offset_minutes.clamp(-12 * 60, 14 * 60)) * 60_000;
    let mut buckets: BTreeMap<i64, i64> = BTreeMap::new();
    let mut total_ms: i64 = 0;

    for interval in intervals {
        let start = match since_ms {
            Some(since) => interval.started_at.max(since),
            None => interval.started_at,
        };
        let end = interval.ended_at.unwrap_or(now_ms).min(now_ms);
        if end <= start {
            continue;
        }
        // 一段可以跨本地午夜：按日边界切开，每片各自入桶。
        let mut cursor = start;
        while cursor < end {
            let day = (cursor + offset).div_euclid(DAY_MS);
            let day_end_utc = (day + 1) * DAY_MS - offset;
            let segment_end = end.min(day_end_utc);
            let span = segment_end - cursor;
            *buckets.entry(day).or_insert(0) += span;
            total_ms += span;
            cursor = segment_end;
        }
    }

    WorkingStats {
        since: since_ms.map(|ms| local_day(ms, offset)),
        total_ms,
        buckets: buckets
            .into_iter()
            .filter_map(|(day, working_ms)| {
                Some(WorkingBucket {
                    bucket: day_to_string(day)?,
                    working_ms,
                })
            })
            .collect(),
    }
}

/// epoch 毫秒 → 该时刻的本地日期字符串。
fn local_day(ms: i64, offset_ms: i64) -> String {
    day_to_string((ms + offset_ms).div_euclid(DAY_MS)).unwrap_or_default()
}

/// epoch 日序号 → `YYYY-MM-DD`。
fn day_to_string(day: i64) -> Option<String> {
    let ts = (day.checked_mul(DAY_MS)?).checked_div(1000)?;
    let dt: DateTime<Utc> = DateTime::from_timestamp(ts, 0)?;
    Some(dt.format("%Y-%m-%d").to_string())
}

fn to_acowork_sqlite(e: rusqlite::Error) -> AcoworkError {
    AcoworkError::Memory(format!("sqlite: {e}"))
}

/// SQLite 实现。`Clone` 很便宜 —— 持一个 `Arc<SqliteStore>`，连接锁在 store 里。
#[derive(Clone)]
pub struct SqliteWorkingTimeStore {
    store: Arc<SqliteStore>,
}

impl SqliteWorkingTimeStore {
    /// 复用工作区那一个 `private.sqlite` 连接（与 `sessions` / `token_stats`
    /// 同一个文件、同一把锁，ADR-082 §4）。
    pub fn new(store: Arc<SqliteStore>) -> Self {
        Self { store }
    }

    /// 开始一段：已经有开口区间就**不**再开一段（部分唯一索引兜底）。
    ///
    /// 返回 `true` = 这次真的开了。调用方在每次状态转换后调用它，重复调用
    /// 是正常情况（同一状态重复推送），不是错误。
    pub fn begin(&self, session_id: &str, agent_id: &str, at_ms: i64) -> AcoworkResult<bool> {
        let conn = self.store.lock();
        let changed = conn
            .execute(
                "INSERT OR IGNORE INTO session_working_intervals (session_id, agent_id, started_at) \
                 VALUES (?1, ?2, ?3)",
                params![session_id, agent_id, at_ms],
            )
            .map_err(to_acowork_sqlite)?;
        Ok(changed > 0)
    }

    /// 收一段：没有开口区间就返回 `false`（同样不是错误）。
    ///
    /// `ended_at` 用 `MAX(?1, started_at)` 收口 —— 时钟回拨时宁可记 0 也不
    /// 制造负时长。
    pub fn end(&self, session_id: &str, at_ms: i64) -> AcoworkResult<bool> {
        let conn = self.store.lock();
        let changed = conn
            .execute(
                "UPDATE session_working_intervals \
                 SET ended_at = MAX(?1, started_at) \
                 WHERE session_id = ?2 AND ended_at IS NULL",
                params![at_ms, session_id],
            )
            .map_err(to_acowork_sqlite)?;
        Ok(changed > 0)
    }

    /// 进程启动时收尾：把上一个进程留下的开口区间按 `cap_ms` 截断。
    ///
    /// 真值已经无从得知（进程死了，没人记下结束时刻），所以取"最多算
    /// `cap_ms`"这个上界，而不是假设它一直干到现在 —— 后者会让一台隔夜
    /// 休息的机器凭空多出 8 小时工作时长。
    ///
    /// 返回被收尾的区间数。
    pub fn close_stale(&self, now_ms: i64, cap_ms: i64) -> AcoworkResult<usize> {
        let conn = self.store.lock();
        let changed = conn
            .execute(
                "UPDATE session_working_intervals \
                 SET ended_at = MIN(started_at + ?1, ?2) \
                 WHERE ended_at IS NULL",
                params![cap_ms.max(0), now_ms],
            )
            .map_err(to_acowork_sqlite)?;
        Ok(changed)
    }

    /// 一个 agent 的全部区间（顺序由 `started_at` 决定，`summarize` 不依赖它）。
    pub fn intervals(&self, agent_id: &str) -> AcoworkResult<Vec<WorkingInterval>> {
        let conn = self.store.lock();
        let mut stmt = conn
            .prepare(
                "SELECT started_at, ended_at FROM session_working_intervals \
                 WHERE agent_id = ?1 ORDER BY started_at",
            )
            .map_err(to_acowork_sqlite)?;
        let rows = stmt
            .query_map(params![agent_id], |row| {
                Ok(WorkingInterval {
                    started_at: row.get(0)?,
                    ended_at: row.get(1)?,
                })
            })
            .map_err(to_acowork_sqlite)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(to_acowork_sqlite)
    }

    /// 窗口内的汇总（窗口裁剪与分桶都在 [`summarize`] 里，这里只搬数据）。
    pub fn stats(
        &self,
        agent_id: &str,
        since_ms: Option<i64>,
        now_ms: i64,
        tz_offset_minutes: i32,
    ) -> AcoworkResult<WorkingStats> {
        // 只取可能落进窗口的那些：结束早于窗口起点的区间一定贡献 0。
        let conn = self.store.lock();
        let mut stmt = conn
            .prepare(
                "SELECT started_at, ended_at FROM session_working_intervals \
                 WHERE agent_id = ?1 AND (ended_at IS NULL OR ended_at >= ?2 OR ?2 IS NULL) \
                 ORDER BY started_at",
            )
            .map_err(to_acowork_sqlite)?;
        let rows = stmt
            .query_map(params![agent_id, since_ms], |row| {
                Ok(WorkingInterval {
                    started_at: row.get(0)?,
                    ended_at: row.get(1)?,
                })
            })
            .map_err(to_acowork_sqlite)?;
        let intervals = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(to_acowork_sqlite)?;
        Ok(summarize(&intervals, since_ms, now_ms, tz_offset_minutes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;
    /// 2026-03-05T00:00:00Z —— 测试里的"某天零点"。
    const DAY0: i64 = 1_772_668_800_000;

    fn iv(started_at: i64, ended_at: Option<i64>) -> WorkingInterval {
        WorkingInterval {
            started_at,
            ended_at,
        }
    }

    /// 本地日历切窗口：UTC+8 的周一 00:30 属于本周，而同一时刻在 UTC 还是
    /// 周日 —— 这就是必须按偏移量切、不能在 UTC 日历上切的原因。
    #[test]
    fn a_week_starts_on_local_monday() {
        // 2026-03-05T00:00:00Z = 周四；本地 +8:00 的周一零点 = 2026-03-01T16:00:00Z
        // （UTC 的周一零点再往回 8 小时）。
        let now = DAY0 + 12 * HOUR; // 周四 12:00Z
        let since = WorkingWindow::Week
            .since_ms(now, 480)
            .expect("week has a start");
        assert_eq!(
            since,
            DAY0 - 3 * DAY_MS - 8 * HOUR,
            "local Monday 00:00 (+08:00) is 2026-03-01T16:00:00Z"
        );
        // 同一时刻按 UTC 切，起点是 UTC 周一零点，比本地晚 8 小时。
        let utc_since = WorkingWindow::Week.since_ms(now, 0).unwrap();
        assert_eq!(utc_since, DAY0 - 3 * DAY_MS);
    }

    /// 月初跨年也要对：12 月的"本月"不能算成上个月。
    #[test]
    fn a_month_starts_on_the_first_local_day() {
        // 2026-01-15T00:00:00Z
        let now = DAY0 + 316 * DAY_MS;
        let since = WorkingWindow::Month.since_ms(now, 0).unwrap();
        assert_eq!(since, DAY0 + 302 * DAY_MS, "2026-01-01T00:00:00Z");
    }

    #[test]
    fn all_has_no_start() {
        assert_eq!(WorkingWindow::All.since_ms(DAY0, 480), None);
    }

    /// 偏移量超界时夹到 UTC−12…UTC+14，不让一个坏参数把窗口甩到未来。
    #[test]
    fn an_out_of_range_offset_is_clamped() {
        let clamped = WorkingWindow::Week.since_ms(DAY0, 99_999).unwrap();
        assert_eq!(clamped, WorkingWindow::Week.since_ms(DAY0, 14 * 60).unwrap());
    }

    #[test]
    fn one_interval_inside_one_day_is_one_bucket() {
        let stats = summarize(
            &[iv(DAY0 + HOUR, Some(DAY0 + 3 * HOUR))],
            None,
            DAY0 + DAY_MS,
            0,
        );
        assert_eq!(stats.total_ms, 2 * HOUR);
        assert_eq!(stats.buckets.len(), 1);
        assert_eq!(stats.buckets[0].bucket, "2026-03-05");
        assert_eq!(stats.buckets[0].working_ms, 2 * HOUR);
    }

    /// 跨本地午夜的区间必须被切开：整段记在起始日会让"今天"看起来少算了几个小时。
    #[test]
    fn an_interval_crossing_local_midnight_is_split() {
        // 15:00 UTC + 东八区 = 当天 23:00 本地；跑到 17:00 UTC = 次日 01:00 本地。
        let start = DAY0 + 15 * HOUR;
        let stats = summarize(&[iv(start, Some(start + 2 * HOUR))], None, start + 3 * HOUR, 480);
        assert_eq!(stats.total_ms, 2 * HOUR);
        let by_day: Vec<_> = stats
            .buckets
            .iter()
            .map(|b| (b.bucket.as_str(), b.working_ms))
            .collect();
        assert_eq!(by_day, vec![("2026-03-05", HOUR), ("2026-03-06", HOUR)]);
    }

    #[test]
    fn an_open_interval_counts_up_to_now() {
        let stats = summarize(&[iv(DAY0, None)], None, DAY0 + 90 * 60_000, 0);
        assert_eq!(stats.total_ms, 90 * 60_000);
    }

    /// 时钟跳变不能造出未来：`ended_at` 晚于 `now` 时截到 `now`。
    #[test]
    fn an_interval_ending_in_the_future_is_clipped() {
        let stats = summarize(&[iv(DAY0, Some(DAY0 + 10 * HOUR))], None, DAY0 + HOUR, 0);
        assert_eq!(stats.total_ms, HOUR);
    }

    /// 跨窗口起点的一段只计窗口内的那部分。
    #[test]
    fn an_interval_starting_before_the_window_is_clipped() {
        let since = DAY0 + 5 * HOUR;
        let stats = summarize(
            &[iv(DAY0 + 4 * HOUR, Some(DAY0 + 6 * HOUR))],
            Some(since),
            DAY0 + 7 * HOUR,
            0,
        );
        assert_eq!(stats.total_ms, HOUR);
        assert_eq!(stats.since.as_deref(), Some("2026-03-05"));
    }

    #[test]
    fn intervals_outside_the_window_contribute_nothing() {
        let since = DAY0 + 5 * HOUR;
        let stats = summarize(
            &[iv(DAY0 + HOUR, Some(DAY0 + 2 * HOUR))],
            Some(since),
            DAY0 + 7 * HOUR,
            0,
        );
        assert_eq!(stats.total_ms, 0);
        assert!(stats.buckets.is_empty());
    }

    #[test]
    fn several_intervals_accumulate_into_the_same_day() {
        let stats = summarize(
            &[
                iv(DAY0 + HOUR, Some(DAY0 + 2 * HOUR)),
                iv(DAY0 + 3 * HOUR, Some(DAY0 + 3 * HOUR + 30 * 60_000)),
            ],
            None,
            DAY0 + DAY_MS,
            0,
        );
        assert_eq!(stats.total_ms, HOUR + 30 * 60_000);
        assert_eq!(stats.buckets.len(), 1);
    }

    // ── DAO ──────────────────────────────────────────────────────────────

    fn store() -> (tempfile::TempDir, Arc<SqliteStore>) {
        let tmp = tempfile::tempdir().unwrap();
        let db = SqliteStore::open_dim_agnostic(tmp.path().join("private.sqlite")).unwrap();
        (tmp, Arc::new(db))
    }

    #[test]
    fn begin_started_twice_keeps_one_open_interval() {
        let (_tmp, db) = store();
        let wt = SqliteWorkingTimeStore::new(db);

        assert!(wt.begin("s1", "agent-1", DAY0).unwrap());
        assert!(
            !wt.begin("s1", "agent-1", DAY0 + HOUR).unwrap(),
            "第二段不能被开出来"
        );
        assert_eq!(wt.intervals("agent-1").unwrap().len(), 1);
    }

    #[test]
    fn end_closes_the_open_interval_and_is_idempotent() {
        let (_tmp, db) = store();
        let wt = SqliteWorkingTimeStore::new(db);

        wt.begin("s1", "agent-1", DAY0).unwrap();
        assert!(wt.end("s1", DAY0 + HOUR).unwrap());
        assert!(!wt.end("s1", DAY0 + 2 * HOUR).unwrap(), "已经收过口了");

        let stats = wt.stats("agent-1", None, DAY0 + DAY_MS, 0).unwrap();
        assert_eq!(stats.total_ms, HOUR);
    }

    /// 时钟回拨：`ended_at` 不能小于 `started_at`（负时长会让汇总变成一个黑洞）。
    #[test]
    fn end_never_records_a_negative_duration() {
        let (_tmp, db) = store();
        let wt = SqliteWorkingTimeStore::new(db);

        wt.begin("s1", "agent-1", DAY0 + HOUR).unwrap();
        wt.end("s1", DAY0).unwrap();

        let stats = wt.stats("agent-1", None, DAY0 + DAY_MS, 0).unwrap();
        assert_eq!(stats.total_ms, 0);
    }

    /// 上一个进程被杀留下的开口区间：按上限截断，而不是算到"现在"。
    #[test]
    fn stale_intervals_are_capped_not_stretched_to_now() {
        let (_tmp, db) = store();
        let wt = SqliteWorkingTimeStore::new(db);

        wt.begin("s1", "agent-1", DAY0).unwrap();
        let closed = wt.close_stale(DAY0 + 8 * HOUR, 15 * 60_000).unwrap();
        assert_eq!(closed, 1);

        let stats = wt.stats("agent-1", None, DAY0 + 8 * HOUR, 0).unwrap();
        assert_eq!(stats.total_ms, 15 * 60_000);
    }

    #[test]
    fn stats_are_scoped_to_one_agent() {
        let (_tmp, db) = store();
        let wt = SqliteWorkingTimeStore::new(db);

        wt.begin("s1", "agent-1", DAY0).unwrap();
        wt.end("s1", DAY0 + HOUR).unwrap();
        wt.begin("s2", "agent-2", DAY0).unwrap();
        wt.end("s2", DAY0 + 3 * HOUR).unwrap();

        assert_eq!(
            wt.stats("agent-1", None, DAY0 + DAY_MS, 0).unwrap().total_ms,
            HOUR
        );
        assert_eq!(
            wt.stats("agent-2", None, DAY0 + DAY_MS, 0).unwrap().total_ms,
            3 * HOUR
        );
        assert_eq!(wt.stats("nobody", None, DAY0 + DAY_MS, 0).unwrap().total_ms, 0);
    }
}