//! 三向兼容矩阵的 **Desk 侧真产物**（#91 矩阵 19）：新 Desk × 旧引擎。
//!
//! 夹具不是手写的「大概形状」，是 `nous-app 0.1.45`（build 07a93784，contract 1，
//! **没有 `agent` 块**）现抓的 `/v1/capabilities` 与一条真 SSE 流 —— 见
//! `crates/nous-engine/tests/fixtures/old-engine-0.1.45/README.md`。
//!
//! 为什么这一格必须单独验：`#79` 的矩阵写在 `wire.md` 里，但「新 Desk + 旧引擎」
//! 那一列此前只有手写的最小 `capabilities`（`capability.rs` 的
//! `missing_agent_block_disables_everything`）当证据 —— 那能证明「没 `agent` 块 = 全灰」，
//! 证明不了「真产物上的页面门 / 端点门 / **没有信封的帧**也照旧」。后者曾经是 bug：
//! `Live::ingest_frame` 把「这一帧没有 `sessionId`」（老引擎）当成「不是这条会话」
//! 整条丢弃 —— 新 Desk 连旧引擎时一帧都进不来（`旧引擎真产物_无信封的帧也进得来`）。
//!
//! 反过来那两格（旧 Desk × 新引擎 / 旧 Desk × 旧引擎）要跑旧客户端 GUI，
//! 机器判不了 —— `验证.md` 里记成「未验」，不写成绿。

use nous_engine::Capabilities;

use crate::capability::{
    CLIENT_CONTRACT, DATABASES_UNSUPPORTED, Feature, Gate, agent_gate, agent_gate_reason,
    attachments_disabled_reason, contract_mismatch, databases_disabled_reason, databases_enabled,
    endpoint_disabled_reason, endpoint_enabled, gate, gate_feature,
};
use crate::history;
use crate::live::Live;

/// 旧引擎 `GET /v1/capabilities` 原始回包（未重排）。
const OLD_CAPS: &str =
    include_str!("../../nous-engine/tests/fixtures/old-engine-0.1.45/capabilities.json");

/// 同一条会话的一帧真 SSE 流（`data:` 载荷，每行一帧；**都没有信封**）。
const OLD_FRAMES: &str =
    include_str!("../../nous-engine/tests/fixtures/old-engine-0.1.45/frames.ndjson");

fn old_caps() -> Capabilities {
    serde_json::from_str(OLD_CAPS).expect("0.1.45 真 capabilities 必须能解析（加法字段不算错）")
}

fn old_frames() -> Vec<nous_engine::Frame> {
    OLD_FRAMES
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("真帧解析失败：{e}\n{line}"))
        })
        .collect()
}

/// contract 1 ≠ 客户端认的 2 → 横幅。**不猜、不降级**：老引擎给不了快照九件，
/// 假装兼容就是让状态机拿空基线跑（`wire.md` §新旧 Desk × 新旧引擎）。
#[test]
fn 旧引擎真产物_contract_1_出横幅不猜() {
    let caps = old_caps();
    assert_eq!(caps.contract, 1, "0.1.45 报的是 contract 1");
    assert_eq!(CLIENT_CONTRACT, 2, "新 Desk 认 contract 2");
    assert!(
        contract_mismatch(&caps, CLIENT_CONTRACT),
        "contract 1 ≠ 2 必须出横幅"
    );
    assert!(caps.agent().is_none(), "0.1.45 没有 agent 块");
    assert_eq!(caps.server.version, "0.1.45");
    // 同一份 capability 表上客户端认的版本也是 2（`contract_mismatch` 只比 equal）。
    assert!(!contract_mismatch(&caps, 1), "旧 Desk 看它是对得上的");
}

/// 没有 `agent` 块 = 十项**全不可用**（`wire.md` 规则 1），且理由走同一条人话通道：
/// 「服务端未声明这个功能（服务端未声明）」。**不许**把「没声明」猜成「大概能用」。
#[test]
fn 旧引擎真产物_agent_十项全灰理由不空() {
    let caps = old_caps();
    for feature in Feature::AGENT {
        assert_eq!(
            agent_gate(&caps, *feature),
            Gate::Unknown,
            "{feature:?} 在旧引擎上必须灰"
        );
        let reason = agent_gate_reason(&caps, *feature).unwrap_or_else(|| {
            panic!("{feature:?} 灰着却没有理由 —— 用户点不动还不知道为什么")
        });
        assert!(
            reason.contains("服务端未声明"),
            "{feature:?} 的理由必须是引擎没声明，实际：{reason}"
        );
        // 分派只在一处：`gate_feature` 也必须落到同一结论（UI 与键盘 Action 共用）。
        assert_eq!(gate_feature(&caps, *feature), Gate::Unknown);
    }
}

/// 页面级门表 = 引擎的模块声明，一条不多一条不少。
///
/// 0.1.45 的 16 个模块**全 enabled**：Sessions / Presets / `Data_Archive` / Combos /
/// `Trigger_Core` / Skill / Prompts / Device / `Data_DataManager` / Extend / `Element_Core`
/// 都归到登记的页面上；**`Selection` 这一页 0.1.45 根本没有对应模块** → 灰。
///
/// 这一条同时是「改名归一」的回归：`Data_Archive` / `Data_DataManager` 靠尾段匹配、
/// `Element_Core` 靠全名，认错就会把归档 / 数据监控 / 元素库灰掉（真发生过）。
#[test]
fn 旧引擎真产物_页面门表就是引擎声明() {
    let caps = old_caps();
    let mut enabled = Vec::new();
    let mut grey = Vec::new();
    for feature in Feature::ALL {
        match gate(&caps, *feature) {
            Gate::Enabled => enabled.push(*feature),
            Gate::Unknown => grey.push(*feature),
            Gate::Disabled { code, reason } => {
                panic!("0.1.45 没有关掉的模块，{feature:?} 却是 {code:?}：{}", reason.message)
            }
            Gate::DisabledText { code, message } => {
                panic!("0.1.45 没有关掉的模块，{feature:?} 却是 {code:?}：{message}")
            }
        }
    }
    assert_eq!(
        enabled,
        vec![
            Feature::Sessions,
            Feature::Presets,
            Feature::Archive,
            Feature::Combos,
            Feature::Triggers,
            Feature::Skills,
            Feature::Prompts,
            Feature::Device,
            Feature::Stats,
            Feature::Ext,
            Feature::Elements,
        ],
        "0.1.45 声明了的十一页必须亮"
    );
    assert_eq!(grey, vec![Feature::Selection], "0.1.45 没有 selection 模块");
}

/// `#107`：旧引擎真产物（0.1.45）**没有** `capabilities.databases` 键 —— 库清单四门
/// 全灰 + 理由**逐字**「引擎版本不支持多库」。**不许从 `/v1/databases` 的 404 猜**：
/// 这份夹具里连那条路由都没有，猜出来的「能用」就是按钮亮着、点下去 404。
#[test]
fn 旧引擎真产物_多库四门全灰且理由逐字() {
    let caps = old_caps();
    assert!(
        caps.databases().is_none(),
        "0.1.45 的 capabilities 里没有 databases 键（能力位缺失）"
    );
    for feature in Feature::DATABASES {
        assert_eq!(
            gate_feature(&caps, *feature),
            Gate::Unknown,
            "{feature:?} 在旧引擎上必须灰"
        );
        assert!(
            !databases_enabled(&caps, *feature),
            "{feature:?} 的可用性必须与分派同一个结论"
        );
        assert_eq!(
            databases_disabled_reason(Some(&caps), *feature).as_deref(),
            Some(DATABASES_UNSUPPORTED),
            "{feature:?} 的理由必须逐字是那一句"
        );
        // 按路径判的出口（端点 / 死路径）说同一句话。
        let (method, path) = feature.probe_path();
        assert_eq!(
            endpoint_disabled_reason(&caps, method, path).as_deref(),
            Some(DATABASES_UNSUPPORTED),
            "{method} {path} 的灰理由不该换个说法"
        );
    }
    assert_eq!(DATABASES_UNSUPPORTED, "引擎版本不支持多库");
}

/// 端点级：引擎声明了的照常可用；**没声明的必须给理由，不靠 404 猜**。
///
/// 0.1.45 恰好是「一个功能的一半在、另一半不在」的现场：
/// `/v1/sessions/:id/entries`、`/v1/elements`、`PUT /v1/default` 都在；
/// `POST /v1/resources`（转附件）与 `POST /v1/sessions/:id/context/exclusions`
/// 都没有（实测 404）。
#[test]
fn 旧引擎真产物_端点按声明亮灰_不靠_404_猜() {
    let caps = old_caps();
    for (method, path) in [
        ("GET", "v1/sessions"),
        ("GET", "v1/sessions/{id}/entries"),
        ("GET", "v1/elements"),
        ("PUT", "v1/default"),
        ("GET", "v1/capabilities"),
    ] {
        assert!(
            endpoint_enabled(&caps, method, path),
            "{method} {path} 引擎声明了，必须算可用"
        );
        assert_eq!(
            endpoint_disabled_reason(&caps, method, path),
            None,
            "{method} {path} 能用就不给理由"
        );
    }
    for (method, path) in [
        ("POST", "v1/resources"),
        ("POST", "v1/sessions/{id}/context/exclusions"),
        ("POST", "v1/tasks/{id}/signal"),
    ] {
        assert!(
            !endpoint_enabled(&caps, method, path),
            "{method} {path} 0.1.45 没有声明（实测 404），不许算可用"
        );
        let reason = endpoint_disabled_reason(&caps, method, path)
            .unwrap_or_else(|| panic!("{method} {path} 灰着必须有理由"));
        assert!(!reason.is_empty(), "{method} {path} 的理由不许是空字符串");
    }
    // 「转附件」是两半门：引擎那半（`resources`）不在，客户端那半再新也不亮。
    let attach = attachments_disabled_reason(Some(&caps)).expect("旧引擎没有 POST /v1/resources");
    assert!(
        attach.contains("引擎没有 POST /v1/resources"),
        "转附件的理由要点名缺的那条端点，实际：{attach}"
    );
}

/// **判据（回归）**：老引擎的帧没有信封，绑了会话也照样进得来。
///
/// 曾经的样子：`ingest_frame` 写的是 `frame.session_id() != Some(bound)` —— 老引擎
/// 的 `None != Some(31)` 恒真，于是**每一帧**（包括首帧快照）都被当「别的会话」丢掉：
/// 新 Desk 连旧引擎时正文、历史、收尾一个字都不会动。会话隔离只该拦
/// 「信封说自己是别的会话」的帧；「没有信封」= 这条流没有身份（`wire.md` 写的就是
/// 「退回按到达顺序处理」）。
#[test]
fn 旧引擎真产物_无信封的帧也进得来() {
    let frames = old_frames();
    assert_eq!(frames.len(), 4, "夹具是 snapshot + 3 条增量");
    assert!(
        frames.iter().all(|frame| frame.session_id().is_none()),
        "这条流的每一帧都没有 sessionId —— 这正是 0.1.45 的形状"
    );

    let live = Live::new();
    live.bind_session(31); // 绑了会话（生产路径 `start_stream` 就是这么做的）
    for frame in &frames {
        live.ingest_frame(frame);
    }
    let d = live
        .drain()
        .expect("旧引擎的真帧必须归出状态（曾经是「整条丢光」）");

    // 快照的 4 条 entry（旧的在前交给历史）+ 随后那条 `entry_appended`。
    let history = d.history.expect("快照 + 增量都要进历史");
    let kinds: Vec<&str> = history.iter().map(|entry| entry.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["pi.user", "pi.assistant", "pi.user", "pi.user", "pi.user"],
        "顺序按 id 升序，一条都不许丢"
    );
    let last = history.last().unwrap();
    assert_eq!(last.text.as_deref(), Some("fixture 第四句"), "增量正文取到了");
    assert_eq!(last.id, serde_json::json!(79));

    // 老快照没有 `live` → 空基线：**不许假装在生成**（`run_active` 的真相）。
    assert!(d.state.run.is_none(), "0.1.45 的快照给不了 run");
    assert!(d.state.idle_snapshot, "没有 live / generation = 此刻没有生成");
    assert_eq!(d.state.last_seq, None, "没有信封就没有切点 seq");
    assert_eq!(live.stats().frames, 3, "三条增量算帧，快照是基线");
    assert!(live.take_resync().is_none(), "旧引擎的已知帧不该触发重拉");
}

/// 重连把**同一份**快照再推一遍（0.1.45 每次都推整份，逐字节相同）：历史按 durable id
/// 幂等合并，不多一条、顺序不翻。这条把矩阵 15「重连 snapshot 交叠」钉在真产物上。
#[test]
fn 旧引擎真产物_重放同一份快照不重复上屏() {
    let frames = old_frames();
    let live = Live::new();
    live.bind_session(31);
    live.ingest_frame(&frames[0]);
    let first = live.drain().expect("首帧快照").history.expect("快照带历史");
    assert_eq!(first.len(), 4, "0.1.45 的快照带 4 条 entry（新的在前 → 交出去旧的在前）");

    live.ingest_frame(&frames[0]);
    let again = live
        .drain()
        .expect("快照不去重：它是替换基线，重放也算一次变化")
        .history
        .expect("重放照样带历史");
    // UI 侧的动作就是 `history::merge`（app.rs 对 `entry_appended` / 分页 / 快照共用）。
    let mut shown = first.clone();
    let report = history::merge(&mut shown, &again);
    assert_eq!(shown.len(), 4, "同一个 id 不许出现两次");
    assert_eq!(report.added, 0, "一份没新增");
    assert_eq!(history::dedupe(&shown).len(), 4);
}
