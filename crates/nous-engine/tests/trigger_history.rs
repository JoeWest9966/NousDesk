//! 触发器的发布历史 + 一键回滚（Desk#36）。
//!
//! 两个哑方法，钉四件事：
//! - `history` 打的是 `GET /v1/trigger-projects/history?name=…`（名字走 query，
//!   **不是** `/v1/trigger-projects/:name/history` 路径段 —— 与 `publish`/`archive` 同款拓扑），
//!   回包解析成 `TriggerHistory`；
//! - `rollback` 打 `POST /v1/trigger-projects/rollback`，body 里 `name` / `toVersion` /
//!   `requestId` 一个不少（`requestId` 是幂等锚，缺了引擎会 400）；
//! - `toVersion` 不存在 → 404 变 `Err`，回包原文透出（不许当成功：界面会显示「已回滚」
//!   而盘上还是新版本）；
//! - 正在发布中 → 409 同上。

use std::time::Duration;

use nous_engine::{EngineError, TriggerClient};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug)]
struct Recorded {
    method: String,
    path: String,
    body: String,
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

fn client(base: &str) -> TriggerClient {
    TriggerClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

#[tokio::test]
async fn history_asks_by_query_and_parses_entries() {
    let (base, rx) = fake_engine(
        200,
        r#"{"history":[
            {"version":12,"commit":"a91f3c2","time":"2026-12-04T14:32:11Z","summary":"新增 mode 参数，默认 single-shot"},
            {"version":11,"commit":"7bd0e41","time":"2026-12-04T11:08:03Z","summary":"修：空事件时不再重复触发"}
        ]}"#,
    )
    .await;
    let got = client(&base).history("repo-watch").await.unwrap();
    assert_eq!(got.history.len(), 2);
    assert_eq!(got.history[0].version, 12);
    assert_eq!(got.history[0].commit.as_deref(), Some("a91f3c2"));
    assert_eq!(got.history[0].time.as_deref(), Some("2026-12-04T14:32:11Z"));
    assert_eq!(got.history[0].summary, "新增 mode 参数，默认 single-shot");
    assert_eq!(got.history[1].version, 11);

    let req = rx.await.unwrap();
    assert_eq!(req.method, "GET");
    // 名字走 query，**不是**路径段：`/history` 平级、没有 `:name`。
    assert_eq!(req.path, "/v1/trigger-projects/history?name=repo-watch");
}

#[tokio::test]
async fn history_name_is_url_encoded() {
    // 触发器名字来自盘上的目录名，理论上可以有怪字符；拼 query 时必须转义。
    let (base, rx) = fake_engine(200, r#"{"history":[]}"#).await;
    client(&base).history("a b").await.unwrap();
    assert_eq!(rx.await.unwrap().path, "/v1/trigger-projects/history?name=a%20b");
}

#[tokio::test]
async fn rollback_posts_name_target_and_request_id() {
    let (base, rx) = fake_engine(
        200,
        r#"{"committed":true,"pushed":true,"pushError":"","head":"7bd0e41","branch":"main","ahead":0}"#,
    )
    .await;
    let got = client(&base)
        .rollback("repo-watch", 11, "rb-0001")
        .await
        .unwrap();
    assert!(got.committed);
    assert!(got.pushed);
    assert_eq!(got.head.as_deref(), Some("7bd0e41"));

    let req = rx.await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/trigger-projects/rollback");
    let sent: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(sent["name"], "repo-watch");
    assert_eq!(sent["toVersion"], 11);
    // 幂等锚必填：缺了这个字段引擎回 400，重放也就不可能拿回第一次的回执。
    assert_eq!(sent["requestId"], "rb-0001");
}

#[tokio::test]
async fn unknown_version_is_a_404_not_a_success() {
    let (base, rx) = fake_engine(404, r#"{"error":"没有第 99 版：repo-watch"}"#).await;
    let err = client(&base)
        .rollback("repo-watch", 99, "rb-0002")
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert!(message.contains("99"), "回包原文要透出来：{message}");
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/trigger-projects/rollback");
}

#[tokio::test]
async fn publishing_in_flight_is_a_409_not_a_success() {
    // Nous#109 的 busy 锁：发布中回滚 → 409，界面该说「正在发布」，不许当成功。
    let (base, rx) = fake_engine(409, r#"{"error":"正在发布中：repo-watch"}"#).await;
    let err = client(&base)
        .rollback("repo-watch", 11, "rb-0003")
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 409);
            assert!(message.contains("正在发布"), "回包原文要透出来：{message}");
        }
        other => panic!("409 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/trigger-projects/rollback");
}

#[tokio::test]
async fn history_unknown_name_is_an_error() {
    // 历史也有 404（项目不存在）：不许当空历史 —— 界面会显示「还没发布过」。
    let (base, _rx) = fake_engine(404, r#"{"error":"没有这个触发器项目：gone"}"#).await;
    let err = client(&base).history("gone").await.unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert!(message.contains("gone"), "回包原文要透出来：{message}");
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
}
