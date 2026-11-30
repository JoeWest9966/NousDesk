//! 连接状态机：**现在连上没有 / 下次重连还有多久**（Desk#62，demo 05-B）。
//!
//! ## 为什么这层是纯状态机
//!
//! 真正的重连**循环**在 `crates/nousdesk/src/app.rs` 的 `start_stream` 里 ——
//! 只有它知道「会话切没切走 / 窗口在前台没有 / 该给谁 notify」，`client.rs` 那一层
//! 拿不到这些。而「断了第几次、下次等多久、到点了没有」是纯算术，跟 IO 一点关系都没有，
//! 单独拎出来才钉得住单元测试。所以：**状态机在这层，驱动在 UI 层**。
//!
//! ## 三条规矩
//!
//! - **不碰 IO**：连上 / 断开由调用方告诉它（[`Link::on_connected`] / [`Link::on_disconnected`]）。
//! - **不读墙钟**：时间一律由调用方注入（[`Link::tick`] 的 `elapsed`、
//!   [`Link::on_connected`] 的 `now`）。单测因此能一秒跑完一小时的退避，
//!   也不会因为系统时间跳变而算错。
//! - **不 notify、不存 UI 状态**：它只回答「现在什么状态」。画不画条、闪不闪绿是 UI 的事。
//!
//! ## 退避数列
//!
//! [`backoff`]：0.8s → 1.6s → 3.2s → 6.4s → 封顶 10s（[`CAP`]）。连上过一次就清零。

use std::time::Duration;

/// 第一次重连等多久。照 demo 05-B 的数列。
pub const BASE: Duration = Duration::from_millis(800);

/// 退避的天花板：一直连不上也不能等到天荒地老 —— 引擎回来时最多 10 秒就发现。
pub const CAP: Duration = Duration::from_secs(10);

/// 第 `attempt` 次重连之前等多久（`attempt` 从 0 开始）。
///
/// 0.8s → 1.6s → 3.2s → 6.4s → 10s → 10s → …（12.8s 已经越过天花板）。
pub fn backoff(attempt: u32) -> Duration {
    // u64 里 800ms × 2^n 到 n=4 就是 12.8s，已经在天花板外了；再往后只能更久。
    // `min(4)` 顺手把 `u32::MAX` 那种离谱输入挡在移位溢出之前。
    let factor: u64 = 1 << attempt.min(4);
    (BASE * factor as u32).min(CAP)
}

/// 一条 SSE 订阅的连接状态。
///
/// - [`Link::Offline`]：还没连过（刚启动 / 刚换会话）。**这不是「断了」**，
///   界面别画「连接中断」—— 没断过的事不能说得像断过。
/// - [`Link::Online`]：连着的。`rtt` 是握手耗时（拿不到就是 `None`），
///   `since` 是连上那一刻的**逻辑时钟读数**（调用方注入，不是墙钟）。
/// - [`Link::Waiting`]：断了，正在等第 `attempt` 次重连；`next_in` 随时间递减到 0。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Link {
    /// 还没连过 / 主动断开（换会话）。
    #[default]
    Offline,
    /// 连着。
    Online {
        rtt: Option<Duration>,
        since: Duration,
    },
    /// 断了，正在倒计时。
    Waiting { attempt: u32, next_in: Duration },
}

impl Link {
    /// 现在连着没有。UI 的看门狗靠它决定「要不要判这一轮没输出」——
    /// 流断着的时候没输出不是模型的错。
    pub fn is_online(&self) -> bool {
        matches!(self, Self::Online { .. })
    }

    /// 连上了。`rtt` 是握手耗时，`now` 是调用方的逻辑时钟读数。
    ///
    /// 返回 `true` = 这一次是**重连回来**（之前是 `Waiting`），绿条该闪一下。
    /// 首连（之前是 `Offline`）不算重连，不闪。
    pub fn on_connected(&mut self, rtt: Option<Duration>, now: Duration) -> bool {
        let again = matches!(self, Self::Waiting { .. });
        // 连上就清零：下一次断开又从 0.8s 开始数。
        *self = Self::Online { rtt, since: now };
        again
    }

    /// 断了 / 连不上。返回这一次要等多久（[`backoff`] 的第几次由内部计数决定）。
    ///
    /// 从 `Online` 或 `Offline` 掉下来算第 1 次；连续掉就往后数。
    pub fn on_disconnected(&mut self) -> Duration {
        let attempt = match *self {
            // 同一轮断线里再失败一次：往后数一格。
            Self::Waiting { attempt, .. } => attempt.saturating_add(1),
            _ => 1,
        };
        let next_in = backoff(attempt - 1);
        *self = Self::Waiting { attempt, next_in };
        next_in
    }

    /// 「立即重试」：把倒计时掐到 0，驱动方下一片就去连。
    ///
    /// 只有 `Waiting` 有事可做（返回 `true`）；`Online` / `Offline` 是空操作。
    pub fn retry_now(&mut self) -> bool {
        match self {
            Self::Waiting { next_in, .. } => {
                // 次数不动：这还是同一轮断线里的「手动催一下」。
                *next_in = Duration::ZERO;
                true
            }
            _ => false,
        }
    }

    /// 时间过了一小片（驱动方按 250ms 喂）。返回 `true` = 到点了，该去连了。
    ///
    /// 只在 `Waiting` 时递减；`Online` / `Offline` 什么都不做（也就永远返回 `false`）。
    pub fn tick(&mut self, elapsed: Duration) -> bool {
        match self {
            Self::Waiting { next_in, .. } => {
                *next_in = next_in.saturating_sub(elapsed);
                next_in.is_zero()
            }
            _ => false,
        }
    }

    /// 倒计时该显示几秒（给 UI 用）。**向上取整、最小 1**：
    /// 还剩 0.2s 时说「1s 后自动重连」，不能说「0s 后」。
    pub fn countdown_secs(&self) -> Option<u64> {
        match self {
            Self::Waiting { next_in, .. } => {
                let ms = next_in.as_millis() as u64;
                // 向上取整 + 最小 1：还剩 0.2s 时说「1s 后」，到点了也不说「0s 后」。
                Some(ms.div_ceil(1000).max(1))
            }
            _ => None,
        }
    }

    /// 正在等第几次重连（0 = 没在等）。
    pub fn attempt(&self) -> u32 {
        match *self {
            Self::Waiting { attempt, .. } => attempt,
            // 连着的 / 没连过的都不在「等第几次重连」里。
            _ => 0,
        }
    }
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn 退避从_800ms_起翻倍_封顶_10s() {
        assert_eq!(backoff(0), ms(800));
        assert_eq!(backoff(1), ms(1600));
        assert_eq!(backoff(2), ms(3200));
        assert_eq!(backoff(3), ms(6400));
        // 12.8s 越过天花板：从这里开始一直是 10s，不再涨。
        assert_eq!(backoff(4), CAP);
        assert_eq!(backoff(5), CAP);
        assert_eq!(backoff(99), CAP);
        assert_eq!(backoff(u32::MAX), CAP, "再离谱的数字也只能等 10 秒");
    }

    #[test]
    fn 一开始是没连过的_offline() {
        let link = Link::default();
        assert_eq!(link, Link::Offline);
        assert!(!link.is_online(), "没连过就不算在线");
        assert_eq!(link.countdown_secs(), None, "没在等重连，没有倒计时");
        assert_eq!(link.attempt(), 0);
    }

    #[test]
    fn 连上之后记得_rtt_和连上的时刻() {
        let mut link = Link::default();
        let again = link.on_connected(Some(ms(12)), ms(5000));
        assert!(!again, "首连不是「重连回来」，不该闪绿条");
        assert!(link.is_online());
        assert_eq!(
            link,
            Link::Online {
                rtt: Some(ms(12)),
                since: ms(5000),
            }
        );
        assert_eq!(link.countdown_secs(), None, "在线的时候没有倒计时");
    }

    #[test]
    fn 第一次断开等_800ms() {
        let mut link = Link::default();
        link.on_connected(None, ms(0));
        assert_eq!(link.on_disconnected(), ms(800));
        assert_eq!(
            link,
            Link::Waiting {
                attempt: 1,
                next_in: ms(800),
            }
        );
        assert!(!link.is_online());
        assert_eq!(link.attempt(), 1);
    }

    #[test]
    fn 连续断开一次比一次久_封顶_10s() {
        let mut link = Link::default();
        // 「等到了 → 去连 → 还是连不上 → 再断」：次数一路往后数，不清零。
        let waits: Vec<Duration> = (0..6).map(|_| link.on_disconnected()).collect();
        assert_eq!(
            waits,
            vec![ms(800), ms(1600), ms(3200), ms(6400), CAP, CAP],
            "退避数列就是票面那一行"
        );
        assert_eq!(link.attempt(), 6);
    }

    #[test]
    fn 连上就清零_下次断开又从_800ms_开始() {
        let mut link = Link::default();
        link.on_disconnected();
        link.on_disconnected();
        assert_eq!(link.attempt(), 2);
        let again = link.on_connected(None, ms(100));
        assert!(again, "从 Waiting 回来就是「重连」");
        assert_eq!(
            link,
            Link::Online {
                rtt: None,
                since: ms(100)
            }
        );
        assert_eq!(link.attempt(), 0, "连上之后次数必须清零");
        assert_eq!(link.on_disconnected(), ms(800), "再断一次从头数");
    }

    #[test]
    fn tick_递减倒计时_到点才算该去连() {
        let mut link = Link::Waiting {
            attempt: 2,
            next_in: ms(3200),
        };
        assert!(!link.tick(ms(1000)));
        assert_eq!(link.countdown_secs(), Some(3), "还剩 2.2s，向上取整是 3");
        assert!(!link.tick(ms(1000)));
        assert_eq!(link.countdown_secs(), Some(2), "还剩 1.2s");
        assert!(!link.tick(ms(1000)), "还剩 0.2s，还没到点");
        assert_eq!(link.countdown_secs(), Some(1), "0.2s 也要说 1s，不能说 0s");
        assert!(link.tick(ms(250)), "这一片把 0.2s 走完了，该去连了");
        assert_eq!(link.countdown_secs(), Some(1), "到点了也别显示 0s");
        assert_eq!(link.attempt(), 2, "tick 不改次数");
        // 到点之后再 tick 还是「到点了」：驱动方多喂一片不会把它变回「还早」。
        assert!(link.tick(ms(250)));
    }

    #[test]
    fn 立即重试把倒计时掐到_0_下一次_tick_立刻到点() {
        let mut link = Link::Waiting {
            attempt: 4,
            next_in: CAP,
        };
        assert!(link.retry_now(), "Waiting 才有事可做");
        assert_eq!(
            link,
            Link::Waiting {
                attempt: 4,
                next_in: Duration::ZERO
            },
            "次数不动：这是同一轮断线里的手点重连"
        );
        assert!(link.tick(Duration::ZERO), "掐到 0 之后一片都不用等");
    }

    #[test]
    fn 在线或没连过的时候点立即重试是空操作() {
        let mut online = Link::Offline;
        online.on_connected(None, ms(0));
        assert!(!online.retry_now(), "连着呢，没有什么可重试的");
        assert_eq!(
            online,
            Link::Online {
                rtt: None,
                since: ms(0)
            }
        );

        let mut offline = Link::Offline;
        assert!(!offline.retry_now(), "还没连过：这不是「重连」，别假装在等");
        assert_eq!(offline, Link::Offline);
    }

    #[test]
    fn 在线时_tick_不动状态() {
        let mut link = Link::default();
        link.on_connected(Some(ms(8)), ms(0));
        assert!(!link.tick(Duration::from_secs(30)));
        assert!(link.is_online(), "tick 是「等重连」的时钟，不该把在线的踢下线");
        assert_eq!(
            link,
            Link::Online {
                rtt: Some(ms(8)),
                since: ms(0)
            }
        );
    }

    #[test]
    fn 倒计时向上取整且最小一秒() {
        let cases = [
            (ms(10000), 10),
            (ms(6400), 7),
            (ms(3201), 4),
            (ms(3200), 4),
            (ms(1000), 1),
            (ms(1), 1),
            (ms(0), 1),
        ];
        for (next_in, want) in cases {
            let link = Link::Waiting {
                attempt: 1,
                next_in,
            };
            assert_eq!(link.countdown_secs(), Some(want), "next_in={next_in:?}");
        }
    }
}
