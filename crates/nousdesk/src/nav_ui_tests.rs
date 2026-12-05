//! 目录行标记的纯逻辑测试（Desk-A10 / #99）。
//!
//! 判据：compaction 与 reset 都是上下文边界，**同一形态的 chip、不同的字**；
//! 普通轮次没有边界 chip。标记序列是纯数据（[`row_marks`]），渲染层只负责画，
//! 所以这里能直接钉住「目录里到底该出现哪几个 chip」。
//!
//! 单独一个文件：`nav_ui.rs` 的 GPUI 元素宏已经把 `#[test]` 的展开顶到
//! recursion_limit 了（同 `nav_toggle_tests.rs` / `data_console_tests.rs`）。

use crate::history::BoundaryKind;
use crate::nav_ui::{Mark, row_marks};
use crate::session_nav::NavRound;

fn round(
    boundary: Option<BoundaryKind>,
    tools: usize,
    codes: usize,
    after_read: bool,
) -> NavRound {
    NavRound {
        index: 0,
        entry_index: 0,
        text: "这一轮问了什么".into(),
        at: None,
        tools,
        assistants: 1,
        writes: 0,
        codes,
        after_read,
        reset: boundary == Some(BoundaryKind::Reset),
        boundary,
        synthetic: false,
    }
}

/// 判据 1：compaction 边界在目录里画 chip，文案来自 `BoundaryKind::label()`
/// （和 reset 同形）。
#[test]
fn compaction_轮画边界_chip() {
    let marks = row_marks(&round(Some(BoundaryKind::Compaction), 2, 1, false));
    assert_eq!(
        marks,
        vec![Mark::Boundary("上下文已压缩"), Mark::Tools(2), Mark::Codes],
        "compaction 与 reset 同形不同字；工具 / 代码块标记顺序不变"
    );
}

/// reset 那轮的 chip 文案不变（A6 已落地的外观，不许因为改接线而漂）。
#[test]
fn reset_轮的_chip_文案不变() {
    assert_eq!(
        row_marks(&round(Some(BoundaryKind::Reset), 0, 0, false)),
        vec![Mark::Boundary("新上下文")]
    );
}

/// 没有边界的轮次一个边界 chip 都不画；未读红点照旧。
#[test]
fn 普通轮没有边界_chip() {
    let marks = row_marks(&round(None, 0, 0, true));
    assert_eq!(marks, vec![Mark::Unread]);
    assert!(
        !marks
            .iter()
            .any(|mark| matches!(mark, Mark::Boundary(_))),
        "普通轮次不该出现边界 chip：{marks:?}"
    );
}
