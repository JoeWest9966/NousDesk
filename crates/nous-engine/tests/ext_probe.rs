//! Desk#43：`POST /v1/extensions/probe` 的哑协议层。
//!
//! 钉住三件事：
//! - 请求是 POST、body 是 `{name}`，路径与 `CLIENT_PATHS` 的登记一致；
//! - 200 的 `{steps, ok, elapsedMs}` 按 [`ProbeOut`] 解析，失败步 `detail` 是引擎原文；
//! - 409 busy 原文经 `EngineError::Engine` 逐字带出 —— 界面要靠这句红字告诉人「同名探针在跑」。

use std::time::Duration;

use nous_engine::{EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug)]
struct Recorded {
    method: String,
    path: String,
    body: String,
}

/// 单连接的 faux 引擎：读完请求头 + body 后回固定档位，并把请求录给断言。
async fn fake_engine(status: u16, body: impl Into<String>) -> (String, oneshot::Receiver<Recorded>) {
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
        let mut lines = head.lines();
        let request_line = lines.next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let len: usize = lines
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
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(Recorded {
            method,
            path,
            body: String::from_utf8_lossy(&body_bytes[..len]).to_string(),
        });
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

const FIVE_GREEN: &str = r#"{
  "steps": [
    {"step":"manifest","ok":true,"detail":"清单合法，capabilities 3 条"},
    {"step":"spawn","ok":true,"detail":"进程起得来（80ms）"},
    {"step":"handshake","ok":true,"detail":"帧协议握手：版本对上（0.3）"},
    {"step":"invoke","ok":true,"detail":"echo 工具一去一回"},
    {"step":"teardown","ok":true,"detail":"进程退干净，没留孤儿"}
  ],
  "ok": true, "elapsedMs": 620, "futureField": "照收不拒"
}"#;

const STALLED_AT_HANDSHAKE: &str = r#"{
  "steps": [
    {"step":"manifest","ok":true,"detail":"清单合法，capabilities 3 条"},
    {"step":"spawn","ok":true,"detail":"进程起得来（80ms）"},
    {"step":"handshake","ok":false,"detail":"handshake: handshake timeout 2000ms"}
  ],
  "ok": false, "elapsedMs": 2140
}"#;

#[tokio::test]
async fn probe_posts_name_and_parses_five_steps() {
    let (base, rx) = fake_engine(200, FIVE_GREEN).await;
    let out = EngineClient::with_token(&base, Duration::from_secs(3), Some("t0ken"))
        .unwrap()
        .probe("evil")
        .await
        .unwrap();
    assert!(out.ok);
    assert_eq!(out.elapsed_ms, 620);
    assert_eq!(out.steps.len(), 5);
    assert_eq!(out.steps[0].step, "manifest");
    assert_eq!(out.steps[4].step, "teardown");
    assert!(out.steps.iter().all(|s| s.ok));
    assert_eq!(out.extra["futureField"], "照收不拒", "未知字段原样透传");

    let req = rx.await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/extensions/probe");
    let sent: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(sent["name"], "evil");
}

#[tokio::test]
async fn probe_failed_step_stops_and_keeps_engine_wording() {
    // 失败即停：后面的步骤不出现；detail 要能直接摆进红字，不rewrite。
    let (base, _rx) = fake_engine(200, STALLED_AT_HANDSHAKE).await;
    let out = EngineClient::with_token(&base, Duration::from_secs(3), None)
        .unwrap()
        .probe("evil")
        .await
        .unwrap();
    assert!(!out.ok);
    assert_eq!(out.steps.len(), 3);
    assert_eq!(out.steps[2].step, "handshake");
    assert!(!out.steps[2].ok);
    assert_eq!(out.steps[2].detail, "handshake: handshake timeout 2000ms");
    assert_eq!(out.elapsed_ms, 2140);
}

#[tokio::test]
async fn probe_busy_409_keeps_the_verbatim_message() {
    let raw = r#"{"error":"probe already running: evil"}"#;
    let (base, _rx) = fake_engine(409, raw).await;
    let err = EngineClient::with_token(&base, Duration::from_secs(3), None)
        .unwrap()
        .probe("evil")
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, body } => {
            assert_eq!(status, 409);
            assert_eq!(message, "probe already running: evil");
            assert_eq!(body.as_deref(), Some(raw), "409 原文要整份留下");
        }
        other => panic!("409 应该报 Engine，得到 {other:?}"),
    }
}

#[test]
fn probe_path_is_registered_in_client_manifest() {
    assert!(
        nous_engine::CLIENT_PATHS.contains(&("POST", "v1/extensions/probe")),
        "新增一条客户端路径就得同步进 CLIENT_PATHS"
    );
}
