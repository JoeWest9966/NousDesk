//! 发消息（`POST /v1/sessions/:id/messages`）的**幂等锚**契约（Desk#61）。
//!
//! 两个外部行为缝：
//! - 请求体的键名必须是 `requestId` —— 内核 `SubmitBody` 是
//!   `#[serde(rename_all = "camelCase")]` 且没有 alias，发 `request_id` 会被静默丢掉，
//!   幂等分支根本不进（`wire.md` 写的也是 `requestId`）；
//! - 同一次用户动作重发（502 一次 → 再发）必须带**同一个** `requestId`，
//!   否则引擎会落第二条 `pi.user`；`EngineError::retryable()` 就是「该不该重发」的判据。
//!
//! 假服务只在本机监听，不连活引擎、不往真机写。
//!
//! 重试**循环**不在协议层（`client.rs` 保持哑：一次调用 = 一次 HTTP），所以这里
//! 自己扮演调用方：第一次拿到 502，判定 `retryable()`，再拿同一个锚重发一次。

use std::time::Duration;

use nous_engine::{EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

#[derive(Debug)]
struct Recorded {
    method: String,
    path: String,
    body: String,
    /// `Authorization` 头原样。缺了就是 `None`（`坑.md` 100：漏 token 就是 401）。
    auth: Option<String>,
}

/// 收一个完整请求（头 + `Content-Length` 那段 body），原样记下来。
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

/// 单请求的假引擎（最省事的那条）：收一个请求、回给定状态与回包。
async fn fake_once(status: u16, body: &'static str) -> (String, oneshot::Receiver<Recorded>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_request(&mut sock).await;
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(req);
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

fn client(base: &str) -> EngineClient {
    EngineClient::new(base, Duration::from_secs(3)).unwrap()
}

/// Desk#61 验收第 1 条：请求体里的键是 `requestId`（不是 `request_id`）。
#[tokio::test]
async fn send_message_posts_camel_case_request_id() {
    let (base, rx) = fake_once(202, r#"{"submissionId":"s-1","status":"queued"}"#).await;
    let sub = client(&base)
        .send_message(7, "帮我把周报导出成 Markdown", "desk-42-1234", None, None)
        .await
        .unwrap();
    assert_eq!(sub.status, "queued");
    let req = rx.await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/sessions/7/messages");
    // 没配 token 就不该带 Authorization；带了就必须是 Bearer（`坑.md` 100）。
    assert!(
        req.auth
            .as_deref()
            .is_none_or(|a| a.starts_with("Bearer ")),
        "Authorization 头形状不对：{:?}",
        req.auth
    );
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(body["content"], "帮我把周报导出成 Markdown");
    // 这两个断言是一件事的两面：内核只认 camelCase，snake 键会被静默丢掉。
    assert_eq!(body["requestId"], "desk-42-1234");
    assert!(
        body.get("request_id").is_none(),
        "body 里还有 snake 的 request_id：{body}"
    );
}

/// Desk#61 验收第 2 条：502 一次 → 用**同一个锚**再发一次就成功。
///
/// 这里扮演的是 `app.rs` 里的重试循环（协议层不自己循环）。两次请求的 `requestId`
/// 必须一模一样 —— 引擎靠它认出「这是同一次提交的重放」，不会落第二条。
#[tokio::test]
async fn retry_after_502_reuses_the_same_request_id() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx1, rx1) = oneshot::channel();
    let (tx2, rx2) = oneshot::channel();
    tokio::spawn(async move {
        for (i, (status, body, tx)) in [
            (502u16, r#"{"error":"bad gateway"}"#, tx1),
            (202, r#"{"submissionId":"s-2","status":"queued"}"#, tx2),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_request(&mut sock).await;
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(response.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
            let _ = tx.send((i, req));
        }
    });
    let base = format!("http://127.0.0.1:{port}/");
    let client = client(&base);

    let anchor = "desk-1700000000000000000-4242";
    let first = client.send_message(7, "hi", anchor, None, None).await.unwrap_err();
    assert!(
        matches!(first, EngineError::Engine { status: 502, .. }),
        "502 应该是 Engine{{status:502}}，不是 {first:?}"
    );
    // 判据在协议层：这一条错**值得**重发。
    assert!(first.retryable(), "502 该重试：{first}");

    let sub = client.send_message(7, "hi", anchor, None, None).await.unwrap();
    assert_eq!(sub.status, "queued");

    let (_, r1) = rx1.await.unwrap();
    let (_, r2) = rx2.await.unwrap();
    let b1: serde_json::Value = serde_json::from_str(&r1.body).unwrap();
    let b2: serde_json::Value = serde_json::from_str(&r2.body).unwrap();
    assert_eq!(b1["requestId"], anchor);
    assert_eq!(b2["requestId"], anchor, "重发换了锚 → 引擎会答两遍");
    assert_eq!(r1.path, r2.path);
}

/// Desk-A4（#83）：忙时语义按 Nous 契约发送 —— `whenBusy` / `onAbort` 进 body，
/// camelCase，未给的键**不出现**（缺席 = 引擎默认 `queue` / `withdraw`）。
/// 部署引擎收 `queue` / `interrupt` / `followUp`；`steer` / `reject` 会被 400
/// （那正是能力门要拦下的 —— 协议层只负责「按契约发」，不发就别发）。
#[tokio::test]
async fn send_message_posts_when_busy_and_on_abort_per_contract() {
    let (base, rx) = fake_once(202, r#"{"submissionId":"s-3","status":"queued"}"#).await;
    let sub = client(&base)
        .send_message(7, "插一句", "desk-43-1", Some("followUp"), Some("keep"))
        .await
        .unwrap();
    assert_eq!(sub.status, "queued");
    let req = rx.await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(body["whenBusy"], "followUp");
    assert_eq!(body["onAbort"], "keep");
    assert_eq!(body["requestId"], "desk-43-1");

    // 都不给：body 里不许多出两个键（缺席 = 引擎默认，显式发 null 会被当值）。
    let (base, rx) = fake_once(202, r#"{"submissionId":"s-4","status":"queued"}"#).await;
    client(&base)
        .send_message(7, "平常一句", "desk-43-2", None, None)
        .await
        .unwrap();
    let req = rx.await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert!(
        body.get("whenBusy").is_none() && body.get("onAbort").is_none(),
        "没给的键不该出现在 body：{body}"
    );
}

/// 4xx 是「问错了」，重发只会拿到同样的答案：不该重试。
#[tokio::test]
async fn not_found_is_not_retryable() {
    let (base, rx) = fake_once(404, r#"{"error":"没有这条会话"}"#).await;
    let err = client(&base).send_message(7, "hi", "desk-1", None, None).await.unwrap_err();
    assert!(matches!(err, EngineError::Engine { status: 404, .. }), "{err:?}");
    assert!(!err.retryable(), "404 不该重试：{err}");
    let _ = rx.await.unwrap();
}

/// 连不上（一个字节都没落地）也是「该重试」，但它走的是 `Http` 这条岔路。
#[tokio::test]
async fn connection_refused_is_retryable() {
    // 绑一个端口再立刻放掉：地址还是那个地址，但没人监听 → reqwest 直接 Err。
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let err = client(&format!("http://127.0.0.1:{port}/"))
        .send_message(7, "hi", "desk-1", None, None)
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Http(_)), "{err:?}");
    assert!(err.retryable(), "网络错该重试：{err}");
}
