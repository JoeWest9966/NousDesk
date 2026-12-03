//! Desk-A6（#85）：Reset / Handoff 的**请求与回包形状**（协议层，哑客户端）。
//!
//! 两个外部行为缝：
//! - 请求体 camelCase `handoff` / `requestId`：`requestId` 是幂等锚（同锚重放 =
//!   第一次的回执，version 不涨），键名错了引擎静默丢字段 —— 同 `send.rs` 那条
//!   Desk#61 的坑；
//! - 回包 `{submissionId, entryId, status}`：`entryId` 空闲落地时在场、忙时排队
//!   为 `null`（Nous durable `ResetOutcome` 的形状）。未知字段原样收着（协议哑）。
//!
//! 假服务只在本机监听，不连活引擎、不往真机写。

use std::time::Duration;

use nous_engine::{EngineClient, EngineError, ResetOutcome, ResetRequest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

#[derive(Debug)]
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
    Recorded {
        method,
        path,
        body,
        auth,
    }
}

/// 单请求的假引擎：收一个请求，回给定状态与回包。
async fn fake_once(
    status: u16,
    body: &'static str,
) -> (String, oneshot::Receiver<Recorded>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let recorded = read_request(&mut sock).await;
        let _ = tx.send(recorded);
        let resp = format!(
            "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(resp.as_bytes()).await.unwrap();
        sock.shutdown().await.unwrap();
    });
    (format!("http://{addr}/"), rx)
}

/// Desk-A6 判据 1：无 handoff 文本 = 从零开始。body 只带幂等锚，`handoff`
/// 缺席（不是 null、不是空串 —— 空串会被引擎当成交接说明正文）。
#[tokio::test]
async fn reset_无交接说明_只发幂等锚() {
    let (base, rx) = fake_once(
        202,
        r#"{"submissionId":91,"entryId":null,"status":"queued"}"#,
    )
    .await;
    let client = EngineClient::with_token(&base, Duration::from_secs(5), Some("tok")).unwrap();
    let outcome = client.reset_session(7, None, "req-reset-1").await.unwrap();
    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "POST");
    assert_eq!(recorded.path, "/v1/sessions/7/reset");
    assert_eq!(recorded.auth.as_deref(), Some("Bearer tok"));
    let body: serde_json::Value = serde_json::from_str(&recorded.body).unwrap();
    assert_eq!(body.get("handoff"), None, "无交接说明时 handoff 整个缺席");
    assert_eq!(body["requestId"], "req-reset-1");
    assert_eq!(outcome.submission_id.as_i64(), Some(91));
    assert_eq!(
        outcome.entry_id.as_ref().and_then(serde_json::Value::as_i64),
        None,
        "排队时还没有 entry"
    );
    assert_eq!(outcome.status, "queued");
}

/// Desk-A6 判据 1：带交接说明 = 带一段用户消息起新上下文。引擎把它写进
/// `pi.reset` entry 的 `model`（role user）—— Desk 不自己拼摘要。
#[tokio::test]
async fn reset_带交接说明_body_带正文() {
    let (base, rx) = fake_once(
        200,
        r#"{"submissionId":92,"entryId":13,"status":"done"}"#,
    )
    .await;
    let client = EngineClient::with_token(&base, Duration::from_secs(5), Some("tok")).unwrap();
    let outcome = client
        .reset_session(7, Some("继续做 Phase 2，先看测试"), "req-reset-2")
        .await
        .unwrap();
    let recorded = rx.await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&recorded.body).unwrap();
    assert_eq!(body["handoff"], "继续做 Phase 2，先看测试");
    assert_eq!(body["requestId"], "req-reset-2");
    assert_eq!(
        outcome.entry_id.as_ref().and_then(serde_json::Value::as_i64),
        Some(13),
        "空闲落地时 entry 在场"
    );
    assert_eq!(outcome.status, "done");
}

/// 回包形状：`entryId` 可 null（忙时排队）；未知字段原样收着（协议哑，
/// 不 deny_unknown_fields）。
#[test]
fn reset_回包_null_entry_与未知字段透传() {
    let raw = r#"{"submissionId":93,"entryId":null,"status":"queued","engineSays":"hi","changed":true}"#;
    let outcome: ResetOutcome = serde_json::from_str(raw).unwrap();
    assert_eq!(outcome.submission_id.as_i64(), Some(93));
    assert_eq!(outcome.entry_id, None);
    assert_eq!(outcome.status, "queued");
    assert_eq!(
        outcome
            .extra
            .get("engineSays")
            .and_then(serde_json::Value::as_str),
        Some("hi"),
        "未知字段原样收着"
    );
    assert!(outcome.extra.contains_key("changed"));
}

/// 请求形状与 Nous durable `ResetRequest` 逐键对齐（`{handoff?, request_id?}`，
/// camelCase）。序列化后拿引擎那侧的类型对照 —— 这里是 Desk 侧唯一的一份。
#[test]
fn reset_请求体形状与_durable_对齐() {
    let plain = ResetRequest {
        handoff: None,
        request_id: Some("req-1".into()),
    };
    let value = serde_json::to_value(&plain).unwrap();
    assert_eq!(value["requestId"], "req-1");
    assert!(value.get("handoff").is_none(), "None 缺席不是 null");

    let with_text = ResetRequest {
        handoff: Some("handoff: continue".into()),
        request_id: Some("req-2".into()),
    };
    let value = serde_json::to_value(&with_text).unwrap();
    assert_eq!(value["handoff"], "handoff: continue");
    assert_eq!(value["requestId"], "req-2");
}

/// 引擎回 4xx/5xx 时回包不是 ResetOutcome 的形状 —— 错误照 `EngineError`
/// 原文走，不把错误体硬解成「排队成功」。
#[tokio::test]
async fn reset_引擎拒了_走错误原文() {
    let (base, rx) = fake_once(404, r#"{"error":"session 7 not found"}"#).await;
    let client = EngineClient::with_token(&base, Duration::from_secs(5), Some("tok")).unwrap();
    let error = client.reset_session(7, None, "req-3").await.unwrap_err();
    assert!(matches!(error, EngineError::Engine { status: 404, .. }));
    // 断言假服务真的收到了请求（没发出去的话上面那条会因为连接没断而超时）。
    drop(rx.await.unwrap());
}
