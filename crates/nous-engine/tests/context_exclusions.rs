//! Desk-A6R1（#93）：上下文条目级排除的**协议层**（内核 Nous#167 的哑客户端）。
//!
//! `#![allow(non_snake_case)]`：判据名用中文陈述句（本仓约定），`snake_case` 警告不适用。
#![allow(non_snake_case)]
//! 外部行为缝只有一个：`EngineClient::set_context_exclusions` 打出去的那个 HTTP 请求，
//! 以及它把回包 / 错误体解成什么。判据逐条对着内核 `wire.md` 的
//! `POST /v1/sessions/:id/context/exclusions` 一节：
//!
//! 1. 请求 `{action:"exclude"|"restore", entryIds, requestId}` —— 键名是 camelCase
//!    （发 `request_id` / `entry_ids` 会被引擎静默丢掉，幂等分支根本不进 —— Desk#61 同款坑）；
//! 2. 回执 `{requestId, status, entryId, entryIds}`，未知字段原样收着（协议哑）；
//! 3. 400（含工具组 `gaps`）/ 404 / 409 各自可辨认；**忙时 409 不排队、不可重试**；
//! 4. 客户端**不排序、不去重、不计算排除状态** —— `entryIds` 按调用方给的顺序原样发，
//!    规范顺序是引擎的事（它去重后按升序落库与回执）。
//!
//! 假服务只在本机监听，不连活引擎、不往真机写。

use std::time::Duration;

use nous_engine::{ContextAction, ContextRefusalKind, EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    body: String,
    auth: Option<String>,
}

/// 收一个完整请求（头 + `Content-Length` 那段 body），原样记下来（同 `send.rs`）。
async fn read_request(sock: &mut TcpStream) -> Recorded {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = sock.read(&mut tmp).await.unwrap();
        assert!(n > 0, "header 没收完连接就断了");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let len = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while buf.len() < header_end + len {
        let n = sock.read(&mut tmp).await.unwrap();
        assert!(n > 0, "body 没收完连接就断了");
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..header_end + len]).to_string();
    let auth = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("authorization")
            .then(|| v.trim().to_string())
    });
    let first = head.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    Recorded { method, path, body, auth }
}

/// 假引擎：按给定脚本逐条回包（`(状态, 回包体)`），请求原样记进 channel。
async fn fake_engine(steps: Vec<(u16, &'static str)>) -> (String, mpsc::UnboundedReceiver<Recorded>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        for (status, body) in steps {
            let (mut sock, _) = listener.accept().await.unwrap();
            let recorded = read_request(&mut sock).await;
            let _ = tx.send(recorded);
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
        }
    });
    (format!("http://{addr}/"), rx)
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("tok-93")).unwrap()
}

/// 判据 1：请求走 `POST /v1/sessions/:id/context/exclusions`，body 键是
/// `action` / `entryIds` / `requestId`（camelCase），`entryIds` **按调用方给的顺序
/// 原样发**（客户端不排序、不去重 —— 规范顺序是引擎的事）。
#[tokio::test]
async fn 排除请求是_camelCase_且_entryIds_原样发() {
    let (base, mut rx) = fake_engine(vec![(
        200,
        r#"{"requestId":"ctx-8f21","status":"done","entryId":57,"entryIds":[42,43]}"#,
    )])
    .await;
    let receipt = client(&base)
        .set_context_exclusions(7, ContextAction::Exclude, &[43, 42], "ctx-8f21")
        .await
        .unwrap();
    let req = rx.recv().await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/sessions/7/context/exclusions");
    assert_eq!(req.auth.as_deref(), Some("Bearer tok-93"));
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(body["action"], "exclude", "action 是封闭的小写字面量");
    assert_eq!(body["entryIds"], serde_json::json!([43, 42]), "客户端不排序、不去重");
    assert_eq!(body["requestId"], "ctx-8f21");
    assert!(
        body.get("request_id").is_none() && body.get("entry_ids").is_none(),
        "snake_case 会被引擎静默丢掉：{body}"
    );

    // 回执照单收下。
    assert_eq!(receipt.request_id, "ctx-8f21");
    assert_eq!(receipt.status, "done");
    assert_eq!(receipt.entry_id, 57);
    assert_eq!(receipt.entry_ids, vec![42, 43]);
}

/// 判据 1：`restore` 是同一个端点的另一个封闭值，body 只差 `action` 一个字。
#[tokio::test]
async fn 恢复只差_action_一个字() {
    let (base, mut rx) = fake_engine(vec![(
        200,
        r#"{"requestId":"ctx-r1","status":"done","entryId":58,"entryIds":[42]}"#,
    )])
    .await;
    client(&base)
        .set_context_exclusions(7, ContextAction::Restore, &[42], "ctx-r1")
        .await
        .unwrap();
    let req = rx.recv().await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(body["action"], "restore");
    assert_eq!(body["entryIds"], serde_json::json!([42]));
    assert_eq!(body["requestId"], "ctx-r1");
}

/// 判据 2：同 `requestId` 重放是**同一件事的第二次** —— 客户端这一层的职责是
/// 让两次的字节完全相同：同一个锚、同一批 id、同一个 action。引擎回的是第一次的回执
/// （幂等分支在读锁里先命中锚，不新增 entry），所以两次回执也逐字段相等。
///
/// 这一条同时钉住「键名不对」的旧坑：`requestId` 一变成 `request_id`，引擎会把它
/// 当**新的一次写**（多一条 `pi.context-edit`），而两边的断言都在这一条上变红。
#[tokio::test]
async fn 同锚重放两次_发出去的字节完全相同() {
    let receipt_body = r#"{"requestId":"ctx-8f21","status":"done","entryId":57,"entryIds":[42,43]}"#;
    let (base, mut rx) = fake_engine(vec![(200, receipt_body), (200, receipt_body)]).await;
    let client = client(&base);
    let first = client
        .set_context_exclusions(7, ContextAction::Exclude, &[42, 43], "ctx-8f21")
        .await
        .unwrap();
    let second = client
        .set_context_exclusions(7, ContextAction::Exclude, &[42, 43], "ctx-8f21")
        .await
        .unwrap();
    let a = rx.recv().await.unwrap();
    let b = rx.recv().await.unwrap();
    assert_eq!(a.path, b.path);
    assert_eq!(a.body, b.body, "重放必须是同一个请求字节流，否则引擎当新的一次写");
    assert_eq!(first, second, "重放回的是第一次的回执（含 entryId 57，不是 0）");
}

/// 判据 2：回执未知字段原样收着（协议哑，引擎加字段不许让 Desk 解析炸）；
/// `entryId: 0` = 这一批没有状态变化（没铸审计 entry），照收不特殊处理。
#[test]
fn 回执透传未知字段_且_entryId_零表示没有变化() {
    let raw = r#"{"requestId":"ctx-1","status":"done","entryId":0,"entryIds":[45],"changed":false,
                  "engineSays":"hi"}"#;
    let receipt: nous_engine::ContextExclusionsReceipt = serde_json::from_str(raw).unwrap();
    assert_eq!(receipt.request_id, "ctx-1");
    assert_eq!(receipt.status, "done");
    assert_eq!(receipt.entry_id, 0, "0 = 没有铸 entry，不是「第一条」");
    assert_eq!(receipt.entry_ids, vec![45]);
    assert_eq!(
        receipt.extra.get("engineSays").and_then(|v| v.as_str()),
        Some("hi")
    );
    assert!(receipt.extra.contains_key("changed"));
}

/// 判据 3：400 里**工具组只选了一半**是机器可读的 `gaps`，不去解析 `error` 字符串。
/// `error` 原文照显示（UI 逐字给用户看），`gaps` 给「补选哪一条」用。
#[tokio::test]
async fn 四百_工具组缺口按结构化读_不解析错误文案() {
    let body = r#"{"error":"tool call groups must be excluded or restored together",
                   "gaps":[{"callId":"call-1","selectedEntryId":11,"missingEntryId":12}]}"#;
    let (base, mut rx) = fake_engine(vec![(400, body)]).await;
    let err = client(&base)
        .set_context_exclusions(7, ContextAction::Exclude, &[11], "ctx-bad")
        .await
        .unwrap_err();
    drop(rx.recv().await.unwrap());
    let refusal = nous_engine::refusal_of(&err).expect("400 要能拆包");
    assert_eq!(refusal.kind(), ContextRefusalKind::Invalid);
    assert_eq!(
        refusal.message,
        "tool call groups must be excluded or restored together",
        "引擎原文照抄，不翻译"
    );
    assert_eq!(refusal.gaps.len(), 1);
    let gap = &refusal.gaps[0];
    assert_eq!(gap.call_id, "call-1");
    assert_eq!(gap.selected_entry_id, 11, "这一批选了的那一半");
    assert_eq!(gap.missing_entry_id, 12, "同组还缺的那一半");
    assert!(!refusal.wait_for_idle(), "改请求是人的事，等不会好");
    assert!(refusal.extra.is_empty(), "error / gaps 之外没有别的键");
}

/// 判据 3：400 但**没有** `gaps`（body 不合法 / 目标不在窗口）不许编一条缺口出来 ——
/// 空数组就是「这件事没有缺口表」，UI 只说 `error` 那一句。
#[tokio::test]
async fn 四百_没有缺口表时不编缺口() {
    let (base, mut rx) = fake_engine(vec![(400, r#"{"error":"entryIds must not be empty"}"#)]).await;
    let err = client(&base)
        .set_context_exclusions(7, ContextAction::Exclude, &[], "ctx-empty")
        .await
        .unwrap_err();
    drop(rx.recv().await.unwrap());
    let refusal = nous_engine::refusal_of(&err).expect("400 要能拆包");
    assert_eq!(refusal.kind(), ContextRefusalKind::Invalid);
    assert!(refusal.gaps.is_empty(), "没给缺口表就是没有，不猜");
    assert_eq!(refusal.message, "entryIds must not be empty");
}

/// 判据 3：404 = 会话不存在。**不许当成功**（回执里没有 entryId 可以假装）。
#[tokio::test]
async fn 四百零四_会话不存在不是成功() {
    let (base, mut rx) = fake_engine(vec![(404, r#"{"error":"session 7 not found"}"#)]).await;
    let err = client(&base)
        .set_context_exclusions(7, ContextAction::Restore, &[42], "ctx-404")
        .await
        .unwrap_err();
    drop(rx.recv().await.unwrap());
    // 原始错误照旧是 Engine{status:404}（别的调用点按它判「会话没了」）。
    assert!(matches!(err, EngineError::Engine { status: 404, .. }));
    let refusal = nous_engine::refusal_of(&err).expect("404 要能拆包");
    assert_eq!(refusal.kind(), ContextRefusalKind::MissingSession);
    assert_eq!(refusal.message, "session 7 not found");
    assert!(!refusal.wait_for_idle());
}

/// 判据 3：**忙时 409，不排队**。三条一起钉：
/// 1. 拆成 `Busy`（UI 说「等这一轮跑完再发」，不是「你写错了」）；
/// 2. `EngineError::retryable()` 是 **false** —— 4xx 里 409 不自动重试（无条件退避
///    重发会把「现在很忙」变成三倍等待，引擎那边一条都不落）；
/// 3. `wait_for_idle()` 是 true —— 同一个请求（同一个 `requestId`）晚点再来是**对的**，
///    与「失败就放弃」区分开。
#[tokio::test]
async fn 四百零九_忙时不排队_且不自动重试() {
    let body = r#"{"error":"conversation 7 is busy: context edits are only accepted while it is idle"}"#;
    let (base, mut rx) = fake_engine(vec![(409, body)]).await;
    let err = client(&base)
        .set_context_exclusions(7, ContextAction::Exclude, &[42], "ctx-busy")
        .await
        .unwrap_err();
    drop(rx.recv().await.unwrap());
    assert!(!err.retryable(), "409 不许自动退避重试（首版不排队）");
    let refusal = nous_engine::refusal_of(&err).expect("409 要能拆包");
    assert_eq!(refusal.kind(), ContextRefusalKind::Busy);
    assert!(refusal.wait_for_idle(), "等这一轮跑完，同一个锚可以复用");
    assert!(
        refusal.message.contains("busy"),
        "理由说人话的那一半在引擎文案里：{}",
        refusal.message
    );
}

/// 判据 3：**不是** 400 / 404 / 409 的错误不许被说成「请求写错了」——
/// 401（token 错）与 500（引擎坏了）一律 `None`，往上层原样走。
#[test]
fn 别的状态码不拆成请求拒绝() {
    for status in [401u16, 403, 500, 502] {
        let err = EngineError::Engine {
            status,
            message: "x".into(),
            body: Some(r#"{"error":"x"}"#.into()),
        };
        assert!(
            nous_engine::refusal_of(&err).is_none(),
            "{status} 不该被拆成 ContextRefusal"
        );
    }
    // 网络错也不是「请求写错了」。
    let http = EngineError::Engine {
        status: 409,
        message: String::new(),
        body: None,
    };
    assert_eq!(
        nous_engine::refusal_of(&http).map(|r| r.kind()),
        Some(ContextRefusalKind::Busy),
        "409 没 body 也还是「忙」，只是没有原文"
    );
}

/// 判据（能力声明）：`agent.features.contextExclusions` 是**加法键**，
/// 读法是「缺省即否」—— 没声明 ≠ 大概能用（老引擎一律不可用）。
/// 键名走 `rename_all = "camelCase"`，线上是 `contextExclusions`（不是 snake）。
#[test]
fn 能力声明_contextExclusions_缺省即否() {
    let declared = caps_with_features(serde_json::json!({ "contextExclusions": true }));
    assert!(declared.agent().expect("agent 块").context_exclusions());

    let refused = caps_with_features(serde_json::json!({ "contextExclusions": false }));
    assert!(!refused.agent().expect("agent 块").context_exclusions(), "声明了 false 就是不行");

    let absent = caps_with_features(serde_json::json!({ "signals": true }));
    assert!(
        !absent.agent().expect("agent 块").context_exclusions(),
        "没声明 = 不可用（今天部署的 0.1.50 就是这个形状）"
    );
    // 未知键仍原样收在 `features.extra` 里：引擎加字段不许让 Desk 解析炸。
    let extra = caps_with_features(serde_json::json!({ "futureThing": { "a": 1 } }));
    let features = extra.agent().expect("agent 块");
    assert!(!features.context_exclusions());
    assert_eq!(
        features.features.extra.get("futureThing"),
        Some(&serde_json::json!({ "a": 1 }))
    );
}

/// 判据（读面投影）：`/v1/entries` 与首帧快照的 `entries[]` 上，被排除的目标是
/// `contextExcluded: true` + `contextExcludedBy: <审计 entry 的 id>`；restore 之后
/// 回到 `false` / `null`。老引擎两个字段都缺席 → 「没排除」（缺省即否）。
///
/// 这两个字段是**引擎算完的结论**：客户端只读、不推导（不拿本地集合、也不从
/// 审计 entry 的 `edits` 反算）。
#[test]
fn 条目投影字段_contextExcluded_读得出来() {
    use nous_engine::types::Entry;

    let excluded: Entry = serde_json::from_str(
        r#"{"id":42,"kind":"pi.user","text":"hi","parent":10,
            "contextExcluded":true,"contextExcludedBy":57,"future":1}"#,
    )
    .unwrap();
    assert!(excluded.context_excluded());
    assert_eq!(excluded.context_excluded_by(), Some(57), "谁排除的：审计 entry id");
    assert_eq!(excluded.extra.get("future"), Some(&serde_json::json!(1)));

    let restored: Entry = serde_json::from_str(
        r#"{"id":42,"kind":"pi.user","text":"hi","parent":10,
            "contextExcluded":false,"contextExcludedBy":null}"#,
    )
    .unwrap();
    assert!(!restored.context_excluded(), "restore 之后回到 false");
    assert_eq!(restored.context_excluded_by(), None, "null = 没有被排除");

    let old_engine: Entry =
        serde_json::from_str(r#"{"id":43,"kind":"pi.assistant","text":"ok","parent":42}"#).unwrap();
    assert!(!old_engine.context_excluded(), "老引擎没有这个字段 = 没排除");
    assert_eq!(old_engine.context_excluded_by(), None);
}

/// 最小 `capabilities`（只留 `agent.features` 那一格），形状照 0.1.50 的现抓值。
fn caps_with_features(features: serde_json::Value) -> nous_engine::Capabilities {
    serde_json::from_value(serde_json::json!({
        "contract": 2,
        "server": { "name": "nous", "version": "0.1.50" },
        "modules": [{ "name": "Sessions", "enabled": true,
                      "endpoints": ["POST /v1/sessions/:id/context/exclusions"] }],
        "runtime": { "provider": { "configured": true, "kind": "real" } },
        "agent": { "contract": 2, "features": features }
    }))
    .expect("caps 形状")
}
