//! Desk#42：`GET /v1/extensions/refs?name=<name>` 的协议层钉子。
//!
//! 三档：两条引用（trigger/session 各一，未知字段原样收着）/ 空数组 / 404。
//! 路径、Bearer 头、错误原文都在 faux HTTP 缝上验，不碰 UI。

use std::time::Duration;

use nous_engine::{EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug)]
struct Recorded {
    method: String,
    path: String,
    auth: Option<String>,
}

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
        let auth = lines
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("authorization")
                    .then(|| v.trim().to_string())
            });
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(Recorded { method, path, auth });
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

#[tokio::test]
async fn refs_two_items_parse_and_keep_unknown_fields() {
    let (base, rx) = fake_engine(200, r#"{"refs":[{"kind":"trigger","name":"deploy-alert","detail":"每 09:00","future":42},{"kind":"session","name":"复盘","detail":"今天"}],"extraTop":"kept"}"#).await;
    let got = EngineClient::with_token(&base, Duration::from_secs(3), Some("t0ken"))
        .unwrap()
        .refs("nous")
        .await
        .unwrap();
    assert_eq!(got.refs.len(), 2);
    assert_eq!(got.refs[0].kind, "trigger");
    assert_eq!(got.refs[0].name, "deploy-alert");
    assert_eq!(got.refs[0].detail, "每 09:00");
    assert_eq!(got.refs[0].extra["future"], 42, "未知字段原样收着");
    assert_eq!(got.refs[1].kind, "session");
    assert_eq!(got.extra["extraTop"], "kept");

    let req = rx.await.unwrap();
    assert_eq!(req.method, "GET");
    assert_eq!(req.path, "/v1/extensions/refs?name=nous");
    assert_eq!(req.auth.as_deref(), Some("Bearer t0ken"), "token 必须发出去");
}

#[tokio::test]
async fn refs_empty_is_ok_not_an_error() {
    let (base, rx) = fake_engine(200, r#"{"refs":[]}"#).await;
    let got = EngineClient::with_token(&base, Duration::from_secs(3), Some("t0ken"))
        .unwrap()
        .refs("empty-ext")
        .await
        .unwrap();
    assert!(got.refs.is_empty(), "没有引用是 Ok(空)，不是错误");
    assert!(rx.await.unwrap().path.contains("name=empty-ext"));
}

#[tokio::test]
async fn refs_404_is_an_error_not_an_empty_list() {
    // 没装 / 已归档：404 → Err，调用方据此让整段消失，不画红也不画空表。
    let (base, rx) = fake_engine(404, r#"{"error":"没有这个扩展：gone"}"#).await;
    let err = EngineClient::with_token(&base, Duration::from_secs(3), Some("t0ken"))
        .unwrap()
        .refs("gone")
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert!(message.contains("gone"), "回包原文要透出来：{message}");
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/extensions/refs?name=gone");
}
