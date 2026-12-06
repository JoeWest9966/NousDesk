//! 读流侧的「这一轮在等帧，可它一帧都不来」判定。
//!
//! 踩过的现场（2026-12-06，会话 139294）：发一句「你好」→ 引擎那边已经答完落库，
//! 界面永远停在「生成中」；日志里 `PERF SSE … 60s 帧 6` 十六分钟一行都不涨，却
//! **一条断线日志都没有** —— 读流任务卡在 `stream.next().await` 里，引擎既不关流、
//! 也不发心跳（`GET /v1/sessions/:id/events` 连上只来一帧 `snapshot` 就静了），
//! `nous-engine` 那条 `read_timeout(180s)` 在长连接没点火。于是没有人重连、没有
//! 人拿新快照：回复在库里，界面上没有。
//!
//! 这里只有两个数，各管一段，别混：
//! - **等数据**（这一轮发出去、还没结算）：短。超了就当流哑了，主动断开重连。
//! - **闲着**（没有在等）：长。只用来戳破「半死连接还说自己在线」。
//!
//! 重连不是补救动作本身 —— 新订阅必带一帧 `snapshot`，那一帧才是权威答案
//! （这一轮到底在不在跑 / 回复落库没有），`live.rs` 与 `app.rs` 的既有归账
//! （快照是替换基线 + 历史按 id 合并）负责把它画出来。
//!
//! 纯函数：不碰 tokio 时间源、不碰 UI，单测直接喂 `Duration`。

use std::time::Duration;

/// 「这一轮在等数据」时两帧之间最多静默多久。
///
/// 为什么不是 180（传输层那条）：引擎在这一轮开场就发 `entry_appended` /
/// `message_start`，模型慢也只慢在**第一帧之后**；真正「一小分钟一帧都没有」
/// 只剩三种可能 —— 流哑了、会话被引擎丢了、连接半死，三种都只能靠重连自证。
/// 早一点重连，比让用户盯着一动不动的「生成中」强。
pub const WAIT_FRAME_LIMIT: Duration = Duration::from_secs(60);

/// 没在等的时候的静默上限：只为戳破半死连接，长到人感觉不到（15 分钟）。
pub const IDLE_LIMIT: Duration = Duration::from_secs(15 * 60);

/// 这一次 `stream.next()` 最多等多久。
///
/// **不返回 `Option`**：两条路都要有上限（闲着的那条只是长）。没有上限的读
/// 就是这次 bug 的形状 —— 卡住之后没有人知道卡住了。
pub fn frame_wait(awaiting: bool) -> Duration {
    if awaiting { WAIT_FRAME_LIMIT } else { IDLE_LIMIT }
}

/// 读流那边多久复核一次静默。
///
/// 上限**不能只在 `await` 开始那一刻采样**：一次等待可能挂上十几分钟，而这十几分钟里
/// 「在不在等数据」会变。2026-12-06 两头都抓到过（`坑.md` 246）：
/// 一轮发出去时挂着的还是空闲期的 900 秒，真哑了要等 14 分钟；
/// 反过来 60 秒挂上去、这一轮 2 秒就收场了，刀不撤，60 秒后又白断一次。
/// 一秒一拍，代价可以忽略，换的是「上限永远按此刻的状态算」。
pub const SILENCE_TICK: Duration = Duration::from_secs(1);

/// 静了 `silence` 这么久，是不是该按**此刻**的状态断流重连。
pub fn overdue(silence: Duration, awaiting: bool) -> bool {
    silence >= frame_wait(awaiting)
}

/// 「这一轮已收场」的静默阈值（UI 侧看门狗，与上面那条**读流上限分家**）。
///
/// 三个输入，两档数：
/// - `saw_run`（见过 `run`）或 `in_flight`（我们自己的提交回执还在路上）→ 8 秒：
///   这两件事都说明「引擎正忙 / 字可能已经在路上」，判早了会清掉刚画好的回答；
/// - 都没见过 → 2 秒：订阅时就已经答完的秒回场景，短短确认一下就行。
pub fn settle_after(saw_run: bool, in_flight: bool) -> Duration {
    if saw_run || in_flight {
        Duration::from_secs(8)
    } else {
        Duration::from_secs(2)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        IDLE_LIMIT, SILENCE_TICK, WAIT_FRAME_LIMIT, frame_wait, overdue, settle_after,
    };
    use std::time::Duration;

    #[test]
    fn 等数据时用短上限() {
        assert_eq!(frame_wait(true), WAIT_FRAME_LIMIT);
        assert_eq!(WAIT_FRAME_LIMIT, Duration::from_secs(60));
    }

    #[test]
    fn 闲着时用长上限_但也要有上限() {
        assert_eq!(frame_wait(false), IDLE_LIMIT);
        assert_eq!(IDLE_LIMIT, Duration::from_secs(15 * 60));
    }

    /// 两条不能写反：等着数据的手松、闲着的手长，反过来就是「每 15 分钟才肯承认
    /// 这一轮哑了」和「什么也没干也每分钟重连一次」。
    #[test]
    fn 短的那条一定比长的那条短() {
        assert!(WAIT_FRAME_LIMIT < IDLE_LIMIT);
        assert!(frame_wait(true) < frame_wait(false));
    }

    /// 上限按**此刻**的状态判，不按「开始等那一刻」采样（`坑.md` 246）。
    #[test]
    fn 静默上限跟着此刻的状态走() {
        // 等数据：59 秒不算，60 秒算。
        assert!(!overdue(Duration::from_secs(59), true));
        assert!(overdue(Duration::from_secs(60), true));
        // 同一段时间，闲着不算 —— 这一轮已经收场了，那把 60 秒的刀就该过期。
        assert!(!overdue(Duration::from_secs(60), false));
        assert!(!overdue(Duration::from_secs(180), false));
        // 真·半死连接还是要断（15 分钟）。
        assert!(overdue(IDLE_LIMIT, false));
        // 复核间隔必须比短上限小一个量级，不然「60 秒」实际会是 60~120 秒。
        assert!(SILENCE_TICK * 5 <= WAIT_FRAME_LIMIT);
    }

    /// 收场看门狗的两档：见过 run / 回执在路上都走 8 秒；秒回才用 2 秒。
    /// 真机教训（`坑.md` 244）：这档数本身没错，错的是「静默计时带着上一段的残值」。
    #[test]
    fn 收场看门狗按_见过run_与_回执在路上_分档() {
        assert_eq!(settle_after(false, false), Duration::from_secs(2));
        assert_eq!(settle_after(false, true), Duration::from_secs(8));
        assert_eq!(settle_after(true, false), Duration::from_secs(8));
        assert_eq!(settle_after(true, true), Duration::from_secs(8));
    }
}
