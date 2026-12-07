//! 目录两行账本的纯逻辑测试（Desk-A10 / #99 边界 chip + #101 外观定案）。
//!
//! 判据（票 #101 选 demo 01「目录账本」）：
//! - **第一行**：序号 + 问题 + （未读）红点。红点是唯一的未读形态，不进第二行 chip。
//! - **第二行**：计数 chip，顺序照 demo `roundMarks()`：边界 → 续跑 → N 段 → N 工具 → 写 N。
//!   边界文案只有 [`BoundaryKind::label`] 一处（compile/reset 同形不同字）。
//! - 计数口径：assistants **> 1** 才画段数，tools / writes **> 0** 才画。
//! - 时刻：`NavRound.at` 有才画 `%H:%M`，没有就不画（不编）。
//!
//! 两份序列都是纯数据（[`row_marks`] / [`row_chips`]），渲染层只负责画，所以这里能
//! 直接钉住「目录里到底该出现哪几个 chip、红点在哪一行」。
//!
//! 单独一个文件：`nav_ui.rs` 的 GPUI 元素宏已经把 `#[test]` 的展开顶到
//! recursion_limit 了（同 `nav_toggle_tests.rs` / `data_console_tests.rs`）。

use crate::history::BoundaryKind;
use crate::nav_ui::{Mark, at_hhmm, band_runs, row_chips, row_marks};
use crate::session_nav::NavRound;

fn round() -> NavRound {
    NavRound {
        index: 0,
        entry_index: 0,
        text: "这一轮问了什么".into(),
        at: None,
        tools: 0,
        assistants: 1,
        writes: 0,
        codes: 0,
        after_read: false,
        boundary: None,
        synthetic: false,
        gray: None,
        gray_segment: None,
        excluded: 0,
    }
}

fn with_boundary(boundary: BoundaryKind) -> NavRound {
    NavRound {
        boundary: Some(boundary),
        ..round()
    }
}

/// 判据 1：compaction 边界画 chip，文案来自 `BoundaryKind::label()`（和 reset 同形）。
#[test]
fn compaction_轮画边界_chip() {
    let chips = row_chips(&with_boundary(BoundaryKind::Compaction));
    assert_eq!(
        chips,
        vec![Mark::Boundary("上下文已压缩")],
        "compaction 的文案口径只认 BoundaryKind::label()"
    );
}

/// 判据 2：reset 那轮的 chip 文案不变（A6 已落地的外观，不许因为改接线而漂）。
#[test]
fn reset_轮的_chip_文案不变() {
    assert_eq!(
        row_chips(&with_boundary(BoundaryKind::Reset)),
        vec![Mark::Boundary("新上下文")]
    );
}

/// 判据 3：没有边界的轮次一个边界 chip 都不画。
#[test]
fn 普通轮没有边界_chip() {
    let chips = row_chips(&round());
    assert!(
        !chips.iter().any(|mark| matches!(mark, Mark::Boundary(_))),
        "普通轮次不该出现边界 chip：{chips:?}"
    );
    assert!(chips.is_empty(), "空轮次第二行没有 chip：{chips:?}");
}

/// 判据 4：边界排第一 —— 就算同时有续跑 / 段数 / 工具 / 写入。
#[test]
fn chip_顺序照_demo_round_marks() {
    let r = NavRound {
        tools: 3,
        assistants: 2,
        writes: 1,
        synthetic: true,
        ..with_boundary(BoundaryKind::Reset)
    };
    assert_eq!(
        row_chips(&r),
        vec![
            Mark::Boundary("新上下文"),
            Mark::Synthetic,
            Mark::Assistants(2),
            Mark::Tools(3),
            Mark::Writes(1),
        ],
        "顺序：边界 → 续跑 → N 段 → N 工具 → 写 N"
    );
}

/// 判据 5：`continue` 起的一轮标「续跑」（没有用户消息，目录不新开一行）。
#[test]
fn 续跑轮画续跑_chip() {
    let r = NavRound {
        synthetic: true,
        text: "（续跑）".into(),
        ..round()
    };
    assert_eq!(row_chips(&r), vec![Mark::Synthetic]);
}

/// 判据 6：一段回答是常态，不画段数；两段才画「N 段」。
#[test]
fn 一段回答不画段数_chip() {
    let r = NavRound {
        assistants: 1,
        ..round()
    };
    assert!(
        !row_chips(&r)
            .iter()
            .any(|mark| matches!(mark, Mark::Assistants(_))),
        "assistants == 1 是常态，不该占一个 chip"
    );
}

/// 判据 7：两段回答画「2 段」。
#[test]
fn 两段回答画_2_段() {
    let r = NavRound {
        assistants: 2,
        ..round()
    };
    assert_eq!(row_chips(&r), vec![Mark::Assistants(2)]);
}

/// 判据 8：工具 0 次不画；有才画（目录显示工具计数）。
#[test]
fn 工具计数_chip() {
    assert!(row_chips(&round()).is_empty(), "0 工具不画");
    let r = NavRound {
        tools: 4,
        ..round()
    };
    assert_eq!(row_chips(&r), vec![Mark::Tools(4)]);
}

/// 判据 9：写入 0 条不画；有才画「写 N」（票面待拍板项 1：目录显示 writes）。
#[test]
fn 写入计数_chip() {
    assert!(row_chips(&round()).is_empty(), "0 写入不画");
    let r = NavRound {
        writes: 2,
        ..round()
    };
    assert_eq!(row_chips(&r), vec![Mark::Writes(2)]);
}

/// 判据 10：未读红点只在**第一行**（票面待拍板项 2：B 组圆点形态）。
#[test]
fn 未读红点在第一行_不进_chip() {
    let r = NavRound {
        after_read: true,
        tools: 2,
        writes: 1,
        ..round()
    };
    assert_eq!(row_marks(&r), vec![Mark::Unread], "第一行只有红点");
    assert!(
        !row_chips(&r).iter().any(|m| matches!(m, Mark::Unread)),
        "第二行 chip 里不许出现未读：{:?}",
        row_chips(&r)
    );
}

/// 判据 11：不在水位之后就没有红点（未读只认引擎水位 `after_read`）。
#[test]
fn 未读只认_after_read() {
    assert!(row_marks(&round()).is_empty());
}

/// 判据 12：时刻有才算 —— `at` 是 epoch ms，画当地 `%H:%M`；没有就返回 None。
#[test]
fn 时刻没有就不画() {
    assert_eq!(at_hhmm(None), None, "引擎没给时刻就不编一个");
    let at = at_hhmm(Some(1_764_000_000_000)).expect("有 at 就该有时刻");
    assert_eq!(at.len(), 5, "`%H:%M` 是 5 个字符：{at}");
    assert_eq!(at.as_bytes()[2], b':', "`%H:%M` 中间是冒号：{at}");
    // 同一毫秒换个时区还是同一时刻，不该 panic / 变空（比的是本地钟面，不比绝对）。
    assert_eq!(at_hhmm(Some(1_764_000_000_000)).as_deref(), Some(at.as_str()));
}

// ── Desk-A6R4（#95 收口，D 方案）：灰带切段 ────────────────────────────────
//
// 判据只有一条：`gray_segment` 变就断（段号由 #94 的 `gray_segment` 编好；非灰轮是
// `None`）。成因不同 **不许并** —— `Excluded` 能 restore、`Reset` 只能 fork，
// 并成一条会给出一个做不成的「恢复整段」按钮。

fn seg(index: usize, gray_segment: Option<usize>) -> NavRound {
    let mut r = round();
    r.index = index;
    r.gray_segment = gray_segment;
    r.gray = gray_segment.map(|_| crate::session_nav::GrayCause::Excluded);
    r
}

#[test]
fn 连续同成因的灰轮并成一条带() {
    // 1(正常) 2,3(灰) 4(正常) 5,6,7(灰)
    let runs = band_runs(&[
        seg(0, None),
        seg(1, Some(0)),
        seg(2, Some(0)),
        seg(3, None),
        seg(4, Some(1)),
        seg(5, Some(1)),
        seg(6, Some(1)),
    ]);
    assert_eq!(
        runs,
        vec![
            (None, 0, 1),
            (Some(0), 1, 3),
            (None, 3, 4),
            (Some(1), 4, 7),
        ]
    );
}

#[test]
fn 中间夹一轮非灰就断段() {
    let runs = band_runs(&[seg(0, Some(0)), seg(1, None), seg(2, Some(1))]);
    assert_eq!(runs, vec![(Some(0), 0, 1), (None, 1, 2), (Some(1), 2, 3)]);
}

#[test]
fn 成因一换就断段_不许并成一条带() {
    let mut excluded = seg(0, Some(0));
    excluded.gray = Some(crate::session_nav::GrayCause::Excluded);
    let mut reset = seg(1, Some(1));
    reset.gray = Some(crate::session_nav::GrayCause::Reset);
    // 段号不同（#94 按成因分段），所以这里是两条 —— 断言钉的就是这个契约。
    assert_eq!(band_runs(&[excluded, reset]), vec![(Some(0), 0, 1), (Some(1), 1, 2)]);
}

#[test]
fn 全灰的一天只有一条带() {
    let runs = band_runs(&[seg(0, Some(0)), seg(1, Some(0))]);
    assert_eq!(runs, vec![(Some(0), 0, 2)]);
}

#[test]
fn 没有灰轮就一轮一行() {
    let runs = band_runs(&[seg(0, None), seg(1, None)]);
    assert_eq!(runs, vec![(None, 0, 1), (None, 1, 2)]);
}

#[test]
fn 空目录不切段() {
    assert!(band_runs(&[]).is_empty());
}
