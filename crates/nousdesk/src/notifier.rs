//! 发布结果的桌面通知（Desk#71）。
//!
//! ## 为什么要有这一层
//!
//! 发布是**同步长请求**（30s–6 分钟，Desk#41 之后合法更长），job 化已否决 —— 人必然切走窗口。
//! 转圈和计时只在人盯着时有用；通知把「不在场时间」补上：回来之前就知道成败。
//!
//! ## 三条规则（`decisions.md` 2026-12-04 钉死）
//!
//! 1. **失败必报**（不管前台与否）—— 发布失败是 `publish_error`，用户不看到就以为还在转。
//! 2. **成功且 >15s 且非前台才报** —— 3 秒的小发布不吵人。
//! 3. **只在发布开始时非前台才报** —— 发布中途切回来的，回来看到 notice 就够，别双份。
//!
//! 判定全部收在 [`publish_notice`] 这一个纯函数里（不碰窗口、不碰 DBus），
//! 平台相关的那一半（[`deliver`]）只负责把已经决定好的 [`Notice`] 送出去。
//!
//! ## 发不出去不算错误
//!
//! 没有 DBus session（headless / 杀掉总线 / 无桌面环境）时**静默降级**：不通知，
//! 日志一行，不弹横幅、不 panic。通知是叶子能力（跟 `sound.rs` 同一条口径）。
//!
//! ## 不许 spawn `notify-send`
//!
//! 客户端不开进程创建口子（全系统的进程创建点只有引擎 `run_capture_async` 一个）。
//! 所以走 `zbus` 直连 `org.freedesktop.Notifications` 的 `Notify` 方法。

use nous_engine::EngineError;

/// 成功也值得打断人的门槛：比这短的小发布，人还没走开。
pub(crate) const SLOW_PUBLISH_SECS: u64 = 15;

/// 一条要弹出去的通知：标题 + 一行正文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    pub summary: String,
    pub body: String,
}

/// 这一趟发布的结果（只取通知需要的部分）。
///
/// 自己持有字符串而不是借：这个值要跨出 `match` 分支才送到 `deliver`，
/// 借用版本会在「分支里的临时量先 drop」上卡住（编译器直接不让过）。
#[derive(Debug, Clone)]
pub(crate) enum Outcome {
    /// 失败，带**引擎原文**（不美化不翻译）。
    Failed(String),
    /// 成功，带 HEAD（长哈希，文案里截 7 位）。
    Published { head: Option<String> },
}

/// 判定要用的三个事实，全是调用方在发布开始 / 完成那一刻量到的。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts {
    /// 发布**开始时**窗口是不是在前台。
    pub started_in_background: bool,
    /// 发布**完成时**窗口是不是在前台。
    pub active_now: bool,
    /// 这一趟用了多少秒（`publish_elapsed`）。
    pub elapsed_secs: Option<u64>,
}

/// 三条规则 + 文案。`None` = 这一趟不该吵人。
pub(crate) fn publish_notice(name: &str, outcome: Outcome, facts: Facts) -> Option<Notice> {
    let name = name.trim();
    match outcome {
        // 规则 1：失败必报，不管前台与否。原文不美化不翻译。
        Outcome::Failed(original) => Some(Notice {
            summary: format!("{name} 发布失败"),
            body: one_line(&original),
        }),
        // 规则 2 + 3：成功要同时满足「够慢」「开始时不在前台」「现在也不在前台」。
        Outcome::Published { head } => {
            let slow = facts.elapsed_secs.is_some_and(|s| s > SLOW_PUBLISH_SECS);
            if !slow || !facts.started_in_background || facts.active_now {
                return None;
            }
            Some(Notice {
                summary: format!("{name} 已发布"),
                body: head.map(|h| short_head(&h)).unwrap_or_default(),
            })
        }
    }
}

/// HEAD 的短哈希：git 习惯的 7 位。给了更长的就截，没有就空着（不编）。
fn short_head(head: &str) -> String {
    let head = head.trim();
    head.chars().take(7).collect()
}

/// 引擎错误里的**原文**。
///
/// `EngineError::Engine` 的 `Display` 会加「引擎 422：」这种壳，那是给红错栏看的；
/// 通知要的是引擎自己那句话（既有规矩：错误原文不美化不翻译）。
pub(crate) fn engine_original(err: &EngineError) -> String {
    match err {
        EngineError::Engine { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

/// 一行化：通知正文只能一行，`\n` 折成空格（其余一个字都不动）。
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 送出去。**发不出去不算错误** —— 只记一行日志。
pub(crate) fn deliver(notice: Option<Notice>) {
    let Some(notice) = notice else { return };
    #[cfg(target_os = "linux")]
    {
        let Some(handle) = crate::TOKIO.get().cloned() else {
            log::info!("通知：没有运行时，跳过「{}」", notice.summary);
            return;
        };
        // 不占 UI 线程：DBus 那边再怎么慢也不该拖住一次重绘。
        handle.spawn(async move {
            match send(&notice).await {
                Ok(()) => log::info!("通知：已发「{}」", notice.summary),
                Err(e) => log::info!("通知：发不出去（不当作错误）{e}"),
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        log::info!("通知：本平台不做桌面通知，跳过「{}」", notice.summary);
    }
}

#[cfg(target_os = "linux")]
async fn send(notice: &Notice) -> Result<(), String> {
    send_at(zbus::Address::session().map_err(|e| e.to_string())?, notice).await
}

/// 指定总线地址发一条（测试用这个缝：给个不存在的 socket 就该 `Err`，不许 panic）。
#[cfg(target_os = "linux")]
async fn send_at(bus: zbus::Address, notice: &Notice) -> Result<(), String> {
    use std::collections::HashMap;

    let conn = zbus::connection::Builder::address(bus)
        .map_err(|e| e.to_string())?
        .method_timeout(std::time::Duration::from_secs(5))
        .build()
        .await
        .map_err(|e| e.to_string())?;
    let hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    let actions: Vec<&str> = Vec::new();
    conn.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        "Notify",
        &(
            "NousDesk",
            0u32,
            "nousdesk",
            notice.summary.as_str(),
            notice.body.as_str(),
            actions,
            hints,
            5000i32,
        ),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(started_in_background: bool, active_now: bool, elapsed: u64) -> Facts {
        Facts {
            started_in_background,
            active_now,
            elapsed_secs: Some(elapsed),
        }
    }

    /// 规则 1：失败必报 —— 前台也报（票面写死「不管前台与否」）。
    #[test]
    fn failure_always_notifies_even_in_foreground() {
        let n = publish_notice(
            "repo-watch",
            Outcome::Failed("[build] 编不过：main.rs:12".into()),
            facts(false, true, 3),
        )
        .expect("失败必报");
        assert_eq!(n.summary, "repo-watch 发布失败");
        assert_eq!(n.body, "[build] 编不过：main.rs:12");
    }

    /// 规则 2：3 秒的小发布不吵人。
    #[test]
    fn quick_success_is_silent() {
        assert!(
            publish_notice(
                "repo-watch",
                Outcome::Published { head: Some("8517477".into()) },
                facts(true, false, 3)
            )
            .is_none()
        );
        // 15s 整也还不算「>15s」。
        assert!(
            publish_notice(
                "repo-watch",
                Outcome::Published { head: Some("8517477".into()) },
                facts(true, false, SLOW_PUBLISH_SECS)
            )
            .is_none()
        );
    }

    /// 规则 2：>15s 且全程后台才报。
    #[test]
    fn slow_success_in_background_notifies() {
        let n = publish_notice(
            "repo-watch",
            Outcome::Published { head: Some("8517477deadbeef".into()) },
            facts(true, false, 16),
        )
        .expect(">15s 且非前台要报");
        assert_eq!(n.summary, "repo-watch 已发布");
        assert_eq!(n.body, "8517477", "只带短 head");
    }

    /// 规则 3：中途切回来的人已经看到 notice 了，别双份。
    #[test]
    fn success_silent_when_user_came_back_midway() {
        assert!(
            publish_notice(
                "repo-watch",
                Outcome::Published { head: Some("8517477".into()) },
                facts(true, true, 200)
            )
            .is_none()
        );
    }

    /// 规则 3 的另一半：发布开始时人就在看，跑完了他切走了也不报。
    #[test]
    fn success_silent_when_started_in_foreground() {
        assert!(
            publish_notice(
                "repo-watch",
                Outcome::Published { head: Some("8517477".into()) },
                facts(false, false, 200)
            )
            .is_none()
        );
    }

    /// 没量到用时（理论上不该发生）就当「不够慢」，不吵人。
    #[test]
    fn unknown_elapsed_does_not_notify() {
        assert!(
            publish_notice(
                "repo-watch",
                Outcome::Published { head: None },
                Facts { started_in_background: true, active_now: false, elapsed_secs: None }
            )
            .is_none()
        );
    }

    /// 成功但引擎没给 head：正文空着，标题照旧，不编一个假哈希。
    #[test]
    fn success_without_head_keeps_body_empty() {
        let n = publish_notice(
            "repo-watch",
            Outcome::Published { head: None },
            facts(true, false, 30),
        )
        .expect("够慢就要报");
        assert_eq!(n.summary, "repo-watch 已发布");
        assert_eq!(n.body, "");
    }

    /// 引擎原文：`EngineError` 的「引擎 422：」壳不进通知。
    #[test]
    fn engine_original_drops_the_display_shell() {
        let err = EngineError::Engine {
            status: 422,
            message: "[build] 编不过：main.rs:12".into(),
            body: None,
        };
        assert_eq!(engine_original(&err), "[build] 编不过：main.rs:12");
    }

    /// 正文一行：多行 stderr 折成空格，其余原样。
    #[test]
    fn body_collapses_to_one_line() {
        assert_eq!(
            one_line("error[E0308]: mismatched types\n  --> src/main.rs:12:5\n"),
            "error[E0308]: mismatched types --> src/main.rs:12:5"
        );
    }

    /// 验收 3：DBus 不可用 → 静默降级（这里只钉「返回 Err 而不是 panic」，
    /// 调用方 `deliver` 把它记成一行日志）。
    #[cfg(target_os = "linux")]
    #[test]
    fn unreachable_bus_returns_error_without_panicking() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let bus = zbus::Address::try_from("unix:path=/tmp/nousdesk-no-such-bus-71")
            .expect("地址本身合法");
        let notice = Notice {
            summary: "repo-watch 发布失败".into(),
            body: "编不过".into(),
        };
        let got = rt.block_on(send_at(bus, &notice));
        assert!(got.is_err(), "没有总线就该是 Err，好让上层只记日志");
    }
}
