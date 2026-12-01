//! NousDesk#76：候选清单（看货 / 挑选）必须是**可滚动且能收缩**的容器。
//!
//! 病根是容器只有光杆 `flex_1()`：行一多就按内容高度顶出父容器，最后一行压在底部
//! 脚注上（两段文字相交，`docs/shots/upstream-real0-bottom-overlap.png` 为证）。
//! 光靠真机截图守不住（没人每次改布局都去量像素），所以这里做一条源码级哨兵：
//! 容器必须同时有 **稳定 id**（滚动位置不随切源/刷新回跳）、**`min_h`**（可收缩到 0）、
//! **`overflow_y_scroll`**（超出裁剪并可滚）。
//!
//! 这是「属性链」的守卫，不是像素判据 —— 像素那半（脚注位置不随行数变、任何滚动位置
//! 都不相交）仍然只在真机上量（票面判据 1/2）。

use std::path::Path;

fn upstream_src() -> String {
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/upstream.rs"));
    std::fs::read_to_string(path).expect("读不到 crates/nousdesk/src/upstream.rs")
}

/// 从 `ElementId::Name("<id>")` 出现处向后取一段属性链，断言三件事齐备。
fn assert_scrollable(src: &str, id: &str, required: &[&str]) {
    let needle = format!("\"{id}\"");
    let at = src
        .find(&needle)
        .unwrap_or_else(|| panic!("找不到滚动容器 `{id}` —— 票 #76：候选清单必须有稳定 id"));
    // 属性链就在这个 `div()` 上，取 400 字符足够覆盖（id/flex/min_h/overflow）。
    let end = (at + 400).min(src.len());
    // 回溯到这段容器开始处之前的最近 `div()`，避免窗口从 id 中间开始。
    let window = &src[at..end];
    for attr in required {
        assert!(
            window.contains(attr),
            "容器 `{id}` 缺 `{attr}` —— 票 #76 要求候选清单 `.flex_1().min_h(0.).overflow_y_scroll()` \
             三件齐备（只有 flex_1 会顶出父容器压住脚注）。实际属性链：\n{window}"
        );
    }
}

#[test]
fn browse_list_scrolls() {
    assert_scrollable(&upstream_src(), "up-browse-scroll", &["flex_1", "min_h", "overflow_y_scroll"]);
}

#[test]
fn pick_list_scrolls() {
    assert_scrollable(&upstream_src(), "up-pick-scroll", &["flex_1", "min_h", "overflow_y_scroll"]);
}

/// 反面对照：`preview_column` 早就有滚动（票面拿来当参照的那份），
/// 它的 id / flex_1 / 滚动必须在 —— 免得哪天连它一起被改掉还浑然不觉。
/// 它用 `h_full()` 定高（不需要 `min_h`），所以这里只要求两件。
#[test]
fn preview_column_keeps_its_scroll() {
    assert_scrollable(&upstream_src(), "up-preview-scroll", &["flex_1", "overflow_y_scroll"]);
}
