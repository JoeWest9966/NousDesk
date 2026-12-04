//! 权威重拉的闸门（Desk-A11 / #90）：**冷却 + 同一条 seq 只认一次**。
//!
//! `#79` 在 `app.rs` 里内联了一份 `(seq, 上次重连时刻)`，A11 把它拎成纯结构：
//! 判定「这一条重拉请求该不该真的去断流重连」是纯算术，跟 IO 没关系，单独钉得住
//! 单元测试（同 `nous_engine::link` 的分工：状态机在这层，驱动在 UI 层）。
//!
//! ## 两条规则（`wire.md`「合同外调用」之前、`#79` 落地时的原语义，A11 不动它）
//!
//! - **同一条 `seq` 只认一次**：同一份提交重放 = 逐字节相同的帧（#156），
//!   `run_end` 这类关键帧重放一次不该再断一次流。
//! - **冷却 3 秒**：引擎若每次提交都发一条我们不认识的关键帧，不冷却就是
//!   重连风暴（一次重连 = 一次完整 snapshot，几十 KB）。
//!
//! 不同 `seq` 的关键帧**不受冷却压**（每条都是一次新的、真的看不懂的变化，
//! 压掉它就是界面说谎）；同 `seq` 的重放在 3 秒内一律跳过。

use std::time::{Duration, Instant};

/// 重连冷却窗口。
pub const COOLDOWN: Duration = Duration::from_secs(3);

/// 「这一条重拉请求该不该真的去断流重连」的闸门。
///
/// 只认 `(seq, 时刻)`：不存事件内容、不存会话 —— 会话归属在 `Live` 那边
/// （信封 `sessionId` 对不上的帧在进这里之前就被丢了）。
#[derive(Debug, Clone, Default)]
pub struct ResyncGate {
    /// 上一次**真的**触发重连的 `(seq, 时刻)`。
    last: Option<(i64, Instant)>,
}

impl ResyncGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 这一条 `(seq, now)` 要不要真的去断流重连。
    ///
    /// 返回 `true` = 触发（并记下这一刻）；`false` = 冷却 / 重放窗口内，跳过。
    pub fn should_trigger(&mut self, seq: i64, now: Instant) -> bool {
        let stale = self
            .last
            .is_some_and(|(last_seq, at)| last_seq == seq && now.duration_since(at) < COOLDOWN);
        if !stale {
            self.last = Some((seq, now));
        }
        !stale
    }
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    fn t(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    /// 第一条请求永远触发：没触发过就没有「冷却」这回事。
    #[test]
    fn 第一条永远触发() {
        let mut gate = ResyncGate::new();
        assert!(gate.should_trigger(11, t(0)));
    }

    /// 同一条 seq 的重放（#156：逐字节相同的帧）在冷却窗口内一律跳过 ——
    /// 否则一次重连回来重放一串旧帧就是 N 次重连。
    #[test]
    fn 同seq重放在冷却窗口内跳过() {
        let mut gate = ResyncGate::new();
        assert!(gate.should_trigger(11, t(0)));
        assert!(!gate.should_trigger(11, t(1_000)), "3 秒内同 seq = 重放，跳过");
        assert!(!gate.should_trigger(11, t(2_999)));
    }

    /// 冷却窗口一过，同一条 seq 的新请求**又**认 —— 那不是重放，是新的看不懂的变化。
    #[test]
    fn 冷却窗口过后再触发() {
        let mut gate = ResyncGate::new();
        assert!(gate.should_trigger(11, t(0)));
        assert!(!gate.should_trigger(11, t(2_999)));
        assert!(gate.should_trigger(11, t(3_000)), "过了 3 秒，同 seq 也再认一次");
    }

    /// 不同 seq 不受冷却压：每条都是一次新的、真的看不懂的变化，压掉就是界面说谎。
    #[test]
    fn 不同seq不受冷却压() {
        let mut gate = ResyncGate::new();
        assert!(gate.should_trigger(11, t(0)));
        assert!(gate.should_trigger(12, t(100)), "新 seq 立刻触发");
        assert!(gate.should_trigger(13, t(200)));
    }

    /// 触发之后闸门记的是**最后一次触发**的 `(seq, 时刻)`：同 seq 的重放
    /// 与最后一条记录比对，不是与第一条。
    #[test]
    fn 触发记录跟着最后一次走() {
        let mut gate = ResyncGate::new();
        gate.should_trigger(11, t(0));
        gate.should_trigger(12, t(1_000));
        // seq 12 的重放：与最后一条记录（seq 12 @1s）比 → 窗口内跳过。
        assert!(!gate.should_trigger(12, t(3_500)), "seq 12 在 1s 触发过，3.5s 仍在 3s 窗口内");
        // seq 11 的重放在这中间：与 seq 12 的记录比 → 不命中，照常触发。
        assert!(gate.should_trigger(11, t(3_600)), "seq 11 与最后一条记录（seq 12）不同 seq");
        assert!(gate.should_trigger(12, t(4_001)), "窗口一过，同 seq 也再认一次");
    }
}
