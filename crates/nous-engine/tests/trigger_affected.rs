//! 发布 / 回滚回执里的「谁受影响」（`affected`，引擎半边 Nous#117）。
//!
//! 契约钉三件事：
//! - `affected: [{combo, params, reason}]` 原样解析成 [`TriggerAffected`]，判定全在引擎，
//!   客户端**不算 diff**、不重排、不翻译 `reason`；
//! - **字段缺席 ≠ 空数组**：老引擎 / Nous#117 未落地时回执里根本没有 `affected`，
//!   这时是 `None`（界面据此**不画**这一节，而不是画「没人受影响」）；
//! - 多出来的未知字段照收（`extra`），不因为引擎加字段就整条解析失败。
//!
//! 发布和回滚是**同一个类型**：两边回执同形状（一处实现两个时刻共用）。

use nous_engine::triggers::TriggerPublish;

#[test]
fn receipt_parses_affected_rows() {
    let raw = serde_json::json!({
        "committed": true, "pushed": true, "head": "8f3a1c2",
        "affected": [
            { "combo": "team-review", "params": { "mode": "digest", "epoch": 1767000000 },
              "reason": "新增必填参数 mode，这个组合没传" },
            { "combo": "nightly-archive", "params": null, "reason": "删掉的参数 epoch 还在用" }
        ]
    });
    let out: TriggerPublish = serde_json::from_value(raw).unwrap();
    let rows = out.affected.expect("有 affected 就该是 Some");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].combo, "team-review");
    assert_eq!(rows[0].params.as_ref().unwrap()["mode"], "digest");
    // 引擎算的 reason 原样透出，客户端一个字都不改。
    assert_eq!(rows[0].reason, "新增必填参数 mode，这个组合没传");
    assert_eq!(rows[1].combo, "nightly-archive");
    assert!(rows[1].params.is_none(), "params 是 null 就是 None");
}

#[test]
fn missing_affected_is_none_not_empty() {
    // 老引擎 / Nous#117 未落地：字段缺席 → `None`。界面不许把它画成「没人受影响」。
    let out: TriggerPublish =
        serde_json::from_value(serde_json::json!({ "committed": true })).unwrap();
    assert!(out.affected.is_none());
}

#[test]
fn empty_affected_is_some_empty() {
    // 引擎明确说「没人受影响」→ `Some(vec![])`。这和「字段缺席」是两件事。
    let out: TriggerPublish =
        serde_json::from_value(serde_json::json!({ "committed": true, "affected": [] })).unwrap();
    assert_eq!(out.affected.map(|v| v.len()), Some(0));
}

#[test]
fn affected_rows_keep_unknown_fields() {
    // 引擎以后给每行加字段（比如 `lastRun`）不许把整条打坏。
    let raw = serde_json::json!({
        "committed": true,
        "affected": [{ "combo": "c1", "reason": "r", "lastRun": "2026-12-04T10:00:00Z" }]
    });
    let out: TriggerPublish = serde_json::from_value(raw).unwrap();
    let rows = out.affected.unwrap();
    assert_eq!(rows[0].combo, "c1");
    assert!(rows[0].params.is_none());
    assert!(rows[0].extra.contains_key("lastRun"));
}
