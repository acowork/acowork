//! 状态转换 → 工作时长账本（工作台 P2-A 的中间件层）。
//!
//! ## 为什么挂在这里，而不是挂在一个工具里
//!
//! 「在干活」是**会话状态**的事实，不是某次工具调用的事实：一个只在读文件的
//! agent 和一个在跑 20 分钟命令的 agent，对用户都是"正在干"。ADR-014 已经把
//! 状态的唯一真相放在 `SessionState`，`transition_status` 是它唯一的漏斗 ——
//! 在漏斗上记一次，比在任何一处业务里记都全。
//!
//! ## 失败绝不影响主流程
//!
//! 账本写不进去（磁盘满、迁移没跑、锁等待）只该少一个数字，不该让一次对话
//! 卡住或报错。所以这里吞掉错误、只留一条 warn：可观测性的故障永远不该升级
//! 成业务故障。

use std::path::Path;

use crate::middleware::domain::conversation::ConversationSession;

/// 一段开口区间最多的可信长度。
///
/// 进程被杀时没人记下结束时刻，重启后只能给它一个上界。取 15 分钟：这是
/// 「在干活」判定的粒度（前端 idle→working 的显示也在这个量级），长任务
/// 本来就会被状态转换切成很多段，所以截断丢掉的是"死亡前最后一小段"，
/// 而不是一整段工作。
const STALE_CAP_MS: i64 = 15 * 60 * 1000;

/// 一次状态转换对账本的意义：进入 working 开一段，离开收一段。
///
/// 只认「跨越 working 边界」的转换 —— `Thinking → LlmStreaming` 这类内部
/// 搬家不再开一段，否则一个回合会被切成七八段，账本变成事件日志。
pub(crate) fn record_transition(conv: &ConversationSession, entered_working: bool) {
    let store = match crate::middleware::domain::conversation::working_time_store(conv.conversations_dir()) {
        Ok(store) => store,
        Err(e) => {
            tracing::warn!(session_id = conv.session_id(), error = %e, "working-time store unavailable");
            return;
        }
    };
    let now = chrono::Utc::now().timestamp_millis();
    let outcome = if entered_working {
        store.begin(conv.session_id(), conv.agent_id(), now).map(|_| ())
    } else {
        store.end(conv.session_id(), now).map(|_| ())
    };
    if let Err(e) = outcome {
        tracing::warn!(
            session_id = conv.session_id(),
            entered_working,
            error = %e,
            "working-time ledger write failed"
        );
    }
}

/// 进程启动时把上一个进程遗留的开口区间收口。
///
/// 不调用它就等于把"被杀那一刻"永久记成"还在干"：下一次汇总会把那段一直算
/// 到现在，隔一夜就凭空多出几个小时。
pub(crate) fn close_stale_intervals(conversations_dir: &Path) {
    let store = match crate::middleware::domain::conversation::working_time_store(conversations_dir) {
        Ok(store) => store,
        Err(e) => {
            tracing::warn!(error = %e, "working-time store unavailable at startup");
            return;
        }
    };
    let now = chrono::Utc::now().timestamp_millis();
    match store.close_stale(now, STALE_CAP_MS) {
        Ok(0) => {}
        Ok(closed) => {
            tracing::info!(closed, "closed working intervals left open by a previous process")
        }
        Err(e) => tracing::warn!(error = %e, "failed to close stale working intervals"),
    }
}

#[cfg(test)]
mod tests {
    /// 上限必须比"一次长任务"短、比"一次状态转换"长：太短会把正在跑的任务
    /// 记成没在工作，太长会让崩溃后的空转变成工作时长。
    #[test]
    fn the_stale_cap_is_fifteen_minutes() {
        assert_eq!(super::STALE_CAP_MS, 900_000);
    }
}