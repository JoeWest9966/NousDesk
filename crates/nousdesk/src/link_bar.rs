//! 连接状态条（Desk#62，demo 05-B **方案 B**：状态条 + 倒计时 + 立即重试）。
//!
//! ## 它是什么，不是什么
//!
//! 聊天区顶部（48px 标题栏**下面**）的一整条：
//!
//! - 断了 / 正在等重连 → 红条：`⚠ 与引擎的连接中断 · 7s 后自动重连 · 立即重试`；
//! - 刚重连回来 → 绿条 `↻ 已重连`，~1.2 秒一闪即隐（定时器在 `app.rs` 的 `flash_link`）。
//!
//! **不是第三条错误通道**。仓里已经两条（`error` 左栏 / `turn_error` 红条），
//! 这条只说「连不上引擎」这件事本身，也**不碰 `notify`**（那是 4 秒自动收的轻提示）。
//!
//! ## 什么时候画
//!
//! 只在**不在线**时画 —— 但 `Link::Offline`（还没连过 / 刚换会话）不画：
//! 没断过的事不能说成「连接中断」。断过之后状态一定是 `Waiting`，不会回到 `Offline`。
//!
//! ## 倒计时谁来走
//!
//! **不在 `render` 里点火**（仓里踩过「重画 → 再点火」的死循环）。走表的是
//! `app.rs` 里 `start_stream` 那条**只在 `Waiting` 期间跑**的 250ms 循环：
//! 每片喂 `Link::tick`，秒数变了才 `cx.notify()` —— 一秒一次重绘，不是 250ms 一次。

use gpui_kit::*;
use nous_engine::link::Link;

use crate::app::Desktop;

// 主题接线：颜色 / 字号 / 间距全走语义槽，别写字面量。
fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

/// 这一帧状态条画什么。**纯函数**，单测直接钉（不碰 GPUI）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bar {
    /// 断了 / 正在等重连：红条 + 倒计时（秒）。
    Down { secs: u64 },
    /// 刚连回来：绿条一闪。
    Up,
}

/// 断线那一整句。**一句话只有一个出处**：`render` 与单测都从这里取。
pub(crate) fn down_text(secs: u64) -> String {
    format!("⚠ 与引擎的连接中断 · {secs}s 后自动重连")
}

/// 重连成功的文案。
pub(crate) const UP_TEXT: &str = "↻ 已重连";

/// 这一帧画不画、画哪种。
///
/// `flash` = 「刚重连回来」的绿条还在场（`Desktop::link_flash`）——
/// 它压过一切：重连成功那一刻状态已经是 `Online`，光看 `link` 是看不出该闪的。
pub(crate) fn bar(link: &Link, flash: bool) -> Option<Bar> {
    if flash {
        return Some(Bar::Up);
    }
    match link {
        // 只认 Waiting：Offline 是「还没连过 / 主动换会话」，说「中断」是撒谎；
        // Online 更不用说。
        Link::Waiting { .. } => Some(Bar::Down {
            secs: link.countdown_secs().unwrap_or(1),
        }),
        _ => None,
    }
}

/// 画那一条。整条通栏（不缩进），跟标题栏一起把聊天区顶住。
pub(crate) fn render(bar: Bar, cx: &mut Context<Desktop>) -> AnyElement {
    let (bg, fg) = match bar {
        Bar::Down { .. } => (t().p.danger_soft, t().p.danger_fg),
        Bar::Up => (t().p.accent_soft, t().p.ok_fg),
    };
    let mut row = div()
        .id("link-bar")
        .flex()
        .items_center()
        .gap(t().d(6.))
        .flex_none()
        .w_full()
        .px(t().d(12.))
        .py(t().d(8.))
        .bg(rgb(bg))
        .text_size(t().fs(12.))
        .text_color(rgb(fg));

    match bar {
        Bar::Down { secs } => {
            row = row
                // 整句从 `down_text` 来（纯函数，单测钉住形状），别在这里现拼。
                .child(down_text(secs))
                .child(div().w(t().d(8.)))
                .child(
                    div()
                        .id("link-retry")
                        .flex_shrink_0()
                        .px(t().d(6.))
                        .py(t().d(1.))
                        .rounded(t().r(4.))
                        .text_size(t().fs(12.))
                        .text_color(rgb(fg))
                        .underline()
                        // 悬停不改底色：红条上再叠一层红块像「可点区域塌了」，
                        // 下划线 + 手型已经够说明它是能点的。
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.retry_link_now(cx)
                        }))
                        .child("立即重试"),
                );
        }
        Bar::Up => {
            row = row.child(UP_TEXT);
        }
    }
    row.into_any_element()
}

// 测试名用中文写：读起来就是那句断言。非 snake_case 的告警在这里关掉。
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    // 别写 `use super::*;` —— 那会把 `gpui_kit::*` 也带进来，
    // `#[test]` 展开时会在它的宏里撞上 recursion limit（`rename_box.rs` 踩过）。
    use super::{Bar, bar, down_text};
    use nous_engine::link::Link;
    use std::time::Duration;

    fn waiting(next_in_ms: u64) -> Link {
        Link::Waiting {
            attempt: 1,
            next_in: Duration::from_millis(next_in_ms),
        }
    }

    #[test]
    fn 还没连过不画条() {
        // 刚启动 / 刚换会话：没断过，不能说「连接中断」。
        assert_eq!(bar(&Link::Offline, false), None);
    }

    #[test]
    fn 在线不画条() {
        let link = Link::Online {
            rtt: Some(Duration::from_millis(12)),
            since: Duration::ZERO,
        };
        assert_eq!(bar(&link, false), None);
    }

    #[test]
    fn 断线画红条_倒计时向上取整成整秒() {
        assert_eq!(bar(&waiting(3200), false), Some(Bar::Down { secs: 4 }));
        assert_eq!(bar(&waiting(10000), false), Some(Bar::Down { secs: 10 }));
        assert_eq!(
            bar(&waiting(0), false),
            Some(Bar::Down { secs: 1 }),
            "掐到 0 也别写「0s 后」"
        );
    }

    #[test]
    fn 刚重连回来压过一切_画绿条() {
        let online = Link::Online {
            rtt: None,
            since: Duration::ZERO,
        };
        assert_eq!(bar(&online, true), Some(Bar::Up));
        // 绿条在场时就算是 Waiting（又断了）也先让绿条那一帧过去 ——
        // 下一次 `cx.notify()` 就换回红条，不值得两条叠着闪。
        assert_eq!(bar(&waiting(800), true), Some(Bar::Up));
    }

    #[test]
    fn 断线文案带上秒数() {
        assert_eq!(down_text(7), "⚠ 与引擎的连接中断 · 7s 后自动重连");
        assert_eq!(down_text(1), "⚠ 与引擎的连接中断 · 1s 后自动重连");
    }
}
