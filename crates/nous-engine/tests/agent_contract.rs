//! `#79` 判据 5 / 6：`capabilities.agent` 的**声明**与 Desk 的**消费**逐格对齐。
//!
//! 三份东西必须说同一件事：
//!
//! 1. `wire.md` 里 `<!-- agent-capabilities:start -->` … `end` 之间的那段 JSON
//!    （文档 —— 给人看的，也是「文档不是散文」的机器可测那一半）；
//! 2. `crates/nous-engine/tests/fixtures/agent/capabilities-agent.json`
//!    （`nous-app 0.1.50` 现抓的 `agent` 键，逐字节）；
//! 3. `crates/nous-engine/src/capabilities.rs` 的 `AgentCapabilities` 解析出来的值。
//!
//! 三者任何一处漂了，这里就红。**不改夹具去迁就实现**：夹具是引擎抓的，实现是要改的那边。

use nous_engine::Capabilities;

/// 现抓的 `agent` 块（`_provenance` 之类的元数据在 `extra` 里，比对时只看 `agent` 键）。
fn captured_agent() -> serde_json::Value {
    let raw = include_str!("fixtures/agent/capabilities-agent.json");
    let fixture: serde_json::Value = serde_json::from_str(raw).expect("夹具是合法 JSON");
    fixture["agent"].clone()
}

/// `wire.md` 里那段被 `<!-- agent-capabilities:start/end -->` 包起来的 JSON。
fn wire_md_agent() -> serde_json::Value {
    let raw = include_str!("../../../wire.md");
    let start = raw
        .find("<!-- agent-capabilities:start -->")
        .expect("wire.md 缺 agent-capabilities 起点标记");
    let rest = &raw[start..];
    let end = rest
        .find("<!-- agent-capabilities:end -->")
        .expect("wire.md 缺 agent-capabilities 终点标记");
    let block = &rest[..end];
    let json_start = block.find("```json").expect("标记之间没有 ```json") + "```json".len();
    let json_end = block[json_start..]
        .find("```")
        .expect("```json 没有闭合")
        + json_start;
    serde_json::from_str(block[json_start..json_end].trim()).expect("wire.md 里那段是合法 JSON")
}

/// 文档那段与引擎现抓的那份**逐字段相等**。
#[test]
fn wire_md_agent_block_matches_the_captured_declaration() {
    assert_eq!(
        wire_md_agent(),
        captured_agent(),
        "wire.md 的 agent 块与 nous-app 0.1.50 现抓的对不上 —— 文档不是散文"
    );
}

/// 解析出来的值也逐格对得上（不是「能解就行」）。
#[test]
fn parsed_agent_capabilities_match_the_captured_declaration() {
    let mut caps: Capabilities = serde_json::from_value(serde_json::json!({
        "contract": 2,
        "server": { "name": "nous", "version": "0.1.50" },
        "modules": [],
        "runtime": { "provider": { "configured": false } },
    }))
    .expect("caps");
    caps.extra
        .insert("agent".into(), captured_agent());

    let agent = caps.agent().expect("agent 块");
    assert_eq!(agent.contract, Some(2));
    assert!(agent.snapshot_cut_is_seq());
    assert!(agent.slow_consumer_disconnects());
    let events = agent.events.as_ref().expect("events");
    assert_eq!(events.run_identity.as_deref(), Some("live.run.taskId"));
    for key in [
        "sessionId",
        "seq",
        "taskId",
        "submissionId",
        "requestId",
        "callId",
        "parentCallId",
        "messageId",
        "entryId",
    ] {
        assert!(events.has_identity(key), "{key} 是身份键");
    }
    let seq = events.seq.as_ref().expect("seq");
    assert_eq!(seq.last.as_deref(), Some("seq"));
    assert_eq!(seq.first.as_deref(), Some("seqFrom"));
    assert!(seq.gaps_are_lossless, "seq 跳号必须是无损的（一条提交可以产 0 帧）");

    // 快照九件：`fields` 收齐，别的都不许自称「快照里有」。
    let snapshot = agent.snapshot.as_ref().expect("snapshot");
    for field in [
        "session",
        "generation",
        "live",
        "entries",
        "tasks",
        "submissions",
        "documents",
        "signals",
        "context",
    ] {
        assert!(snapshot.has(field), "快照该内嵌 {field}");
    }
    assert!(!snapshot.has("runId"), "run 不是快照的独立一件（它住在 live.run）");

    // 功能位逐格。
    assert!(agent.signals());
    assert!(!agent.approvals(), "审批门还没接（Nous#146），声明是 false");
    assert!(!agent.steer());
    assert!(agent.follow_up());
    assert!(!agent.reset());
    assert!(!agent.handoff());
    // Desk-A6R1（#93）：`contextExclusions` 是加法键。2026-12-09 重抓夹具时
    // 内核 Nous#167 已落活，声明翻成 true（上一版 0.1.50 f555d43a 时还没有）。
    // 夹具永远是引擎抓的 —— 不许为了让判据变绿去手改它。
    assert!(agent.context_exclusions(), "0.1.50 build bb04cfac 已声明 contextExclusions");
    let compaction = agent.compaction();
    assert!(compaction.configure, "配置面可用（`POST …/config`）");
    assert!(!compaction.manual && !compaction.auto);
    assert!(compaction.triggers.is_empty(), "没有触发器就等于没有自动压缩");
    let nested = agent.nested_tools();
    assert!(nested.snapshot, "嵌套工具进快照");
    assert!(!nested.events, "嵌套工具的事件投影还没落地（Nous#141 的事件那一半）");
    let tasks = agent.background_tasks();
    assert!(tasks.observe && tasks.signal);
    assert!(!tasks.abort, "没有逐任务 abort 端点");

    // 扩展那几格。
    let extensions = agent.extensions.as_ref().expect("extensions");
    assert_eq!(extensions.protocol, Some(4));
    assert_eq!(extensions.state_document.as_deref(), Some("pi.ext"));
    assert_eq!(extensions.registry_refresh.as_deref(), Some("reload"));
}

/// `whenBusy` 的三个清单都是封闭的，且**别名与不支持项不重叠**。
///
/// `#156` 的原话：`steer` / `reject` 明确 400，「不静默换成排队 —— 那会把一句插话变成
/// 另一种行为」。这里把这个约束钉成断言。
#[test]
fn when_busy_has_no_value_in_two_lists_at_once() {
    let agent = {
        let mut caps: Capabilities = serde_json::from_value(serde_json::json!({
            "contract": 2,
            "server": { "name": "nous", "version": "0.1.50" },
            "modules": [],
            "runtime": { "provider": { "configured": false } },
        }))
        .unwrap();
        caps.extra.insert("agent".into(), captured_agent());
        caps.agent().expect("agent 块")
    };
    let when_busy = agent.when_busy.as_ref().expect("whenBusy");
    for accepted in &when_busy.accepted {
        assert!(
            !when_busy.is_unsupported(accepted),
            "{accepted} 既在 accepted 又在 unsupported —— 一个值两个行为"
        );
    }
    for (alias, target) in &when_busy.aliases {
        assert!(
            when_busy.accepted.contains(alias),
            "{alias} 是别名但不在 accepted 里（那就发不出去）"
        );
        assert!(
            when_busy.accepted.contains(target),
            "{alias} 指向的 {target} 不在 accepted 里"
        );
        assert!(!when_busy.is_unsupported(alias), "{alias} 是别名就不该同时说不支持");
    }
    // `followUp` 必须是 `queue` 的别名 —— 上游 `followUp` 就是「排在 run 之后」。
    assert_eq!(agent.when_busy_alias("followUp"), Some("queue"));
    assert!(when_busy.is_unsupported("steer"));
    assert!(when_busy.is_unsupported("reject"));
}

/// 老引擎（无 `agent`）与坏声明（`agent: 42`）都解成 `None`，不是「有但全 false」。
#[test]
fn a_missing_or_broken_block_is_none_not_all_false() {
    let mut caps: Capabilities = serde_json::from_value(serde_json::json!({
        "contract": 1,
        "server": { "name": "nous", "version": "0.1.21" },
        "modules": [],
        "runtime": { "provider": { "configured": false } },
    }))
    .unwrap();
    assert!(caps.agent().is_none());
    // 不是对象 → 也是 None（说不清的声明不许当成「有」）。
    caps.extra.insert("agent".into(), serde_json::json!(42));
    assert!(caps.agent().is_none());
    caps.extra
        .insert("agent".into(), serde_json::json!("signals: true"));
    assert!(caps.agent().is_none());
}
