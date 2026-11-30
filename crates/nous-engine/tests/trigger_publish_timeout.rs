//! 发布是**同步长请求**，不能挂「总超时」（Desk#41）。
//!
//! 症状（票面）：`TriggerClient` 只有一个 `timeout(30s)` 的 client，publish 用它 ——
//! 30 秒后 reqwest 掐连接，界面报「任务挂了」，而引擎还在跑、跑完照样 commit + push。
//!
//! 两个外部行为缝：
//! - **publish 走长通道**：总超时不管它，只掐「连不上」和「一直不来数据」；
//! - **其余端点照旧**：短通道的总超时还是那个口径（这里用同一个 client 的 `list` 反证）。
//!
//! 怎么用几秒钟证明「35 秒不该被掐」：`with_token` 的 `timeout` 是**可配置**的，
//! 这里把它压到 300ms、让假引擎睡 1.2s。短通道口径下必死（`list` 那条就是红的），
//! 长通道下活下来 —— 语义相同，只是把 30s/35s 同比例缩小，不用真等 35 秒。
//!
//! 第三条：publish 的 409 仍要原样带出 `stage`（Nous#109 的 busy 锁），
//! 界面靠它区分「正在发布」和「真失败」。

use std::time::Duration;

use nous_engine::{EngineError, TriggerClient};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug)]
struct Recorded {
    method: String,
    path: String,
}

/// 假引擎：**先睡 `delay` 再回话**，模拟「引擎还在跑 cargo check」。
async fn slow_engine(
    delay: Duration,
    status: u16,
    body: impl Into<String>,
) -> (String, oneshot::Receiver<Recorded>) {
    let body = body.into();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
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
        let mut parts = head.lines().next().unwrap_or("").split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        // 读掉 body（publish 带 `{name}`），不然对端 reset 会把「慢」盖成「断」。
        let len: usize = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse().ok())
                    .flatten()
            })
            .unwrap_or(0);
        let mut body_bytes = buf[header_end..].to_vec();
        while body_bytes.len() < len {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0, "body 没收完连接就断了");
            body_bytes.extend_from_slice(&tmp[..n]);
        }
        tokio::time::sleep(delay).await;
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(Recorded { method, path });
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

/// 总超时 300ms 的 client：短通道口径。publish 不该被它掐。
fn impatient(base: &str) -> TriggerClient {
    TriggerClient::with_token(base, Duration::from_millis(300), Some("t0ken")).unwrap()
}

#[tokio::test]
async fn publish_survives_a_slow_engine() {
    let (base, rx) = slow_engine(
        Duration::from_millis(1200),
        200,
        r#"{"committed":true,"pushed":true,"pushError":"","head":"8f3a1c2","branch":"main","ahead":0}"#,
    )
    .await;

    let got = impatient(&base).publish("repo-watch").await.unwrap();
    assert!(got.committed);
    assert!(got.pushed);
    assert_eq!(got.head.as_deref(), Some("8f3a1c2"));

    let req = rx.await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/trigger-projects/publish");
}

#[tokio::test]
async fn other_endpoints_still_have_the_total_timeout() {
    // 反证：同一个 client 的短通道端点还是 300ms 就死 —— 长通道只给 publish 用。
    let (base, _rx) = slow_engine(Duration::from_millis(1200), 200, r#"{"triggers":[]}"#).await;
    let err = impatient(&base).list().await.unwrap_err();
    assert!(
        matches!(err, EngineError::Http(_)),
        "短通道该在总超时上死，得到 {err:?}"
    );
}

#[tokio::test]
async fn publish_busy_lock_keeps_its_stage() {
    // Nous#109：同名发布互斥 → 409 + `stage:lock`。客户端原样带出，界面才有东西可接。
    let (base, rx) = slow_engine(
        Duration::from_millis(0),
        409,
        r#"{"error":"正在发布中：repo-watch","stage":"lock"}"#,
    )
    .await;

    let err = impatient(&base).publish("repo-watch").await.unwrap_err();
    match err {
        EngineError::Engine { status, message, body } => {
            assert_eq!(status, 409);
            assert!(message.contains("lock"), "stage 要带出来：{message}");
            let body = body.expect("409 的原文必须留着（界面要判 stage）");
            assert!(body.contains("lock"), "原文里 stage 不能丢：{body}");
        }
        other => panic!("409 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/trigger-projects/publish");
}
