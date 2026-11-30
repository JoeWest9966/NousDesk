//! 触发器「试跑」（Desk#40，引擎半边 Nous#108）。
//!
//! 契约钉四件事：
//! - 打 `POST /v1/trigger-projects/test`（与 `publish` 平级），body 是
//!   `{name, event, params}` 三格，`params` 是**对象**（名 → 值），原样透传；
//! - 回包六格 `{ok, exitCode, stdout, stderr, result, elapsedMs}` 原样解析成
//!   [`TriggerTestOut`]；`result` 缺席 / `null` 都是 `None`（界面据此不画 RESULT 盒）；
//! - **产物自己失败是 200 + `ok:false`** —— 那是「跑完了，它退出了非 0」这个**结果**，
//!   不是协议错。把它折成 `Err` 会让界面把正常的一次试跑画成红错、丢掉 stdout；
//! - trigger 不存在 → **404**；同名触发器正在发布 → **409 + `stage:"lock"`**。两条都是
//!   `Err`，原文透出、不美化 —— 404 当成功等于告诉人「跑过了」，409 当成功更是撒谎。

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
async fn test_posts_name_event_and_params() {
    let (base, rx) = fake_engine(
        200,
        r#"{"ok":true,"exitCode":0,"stdout":"收到事件 git.push\n开新会话 s-1041\n","stderr":"","result":{"session":"s-1041","entries":1},"elapsedMs":812}"#,
    )
    .await;
    let out = client(&base)
        .test(
            "repo-watch",
            &serde_json::json!({ "type": "git.push", "repo": "nous" }),
            &serde_json::json!({ "repo": "nous", "mode": "single-shot" }),
        )
        .await
        .unwrap();
    assert!(out.ok);
    assert_eq!(out.exit_code, 0);
    assert!(out.stdout.contains("s-1041"));
    assert_eq!(out.stderr, "");
    assert_eq!(
        out.result.as_ref().and_then(|r| r.get("session")).and_then(|v| v.as_str()),
        Some("s-1041")
    );
    assert_eq!(out.elapsed_ms, 812);

    let req = rx.await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/trigger-projects/test");
    let sent: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(sent["name"], "repo-watch");
    assert_eq!(sent["event"], serde_json::json!({ "type": "git.push", "repo": "nous" }));
    assert_eq!(
        sent["params"],
        serde_json::json!({ "repo": "nous", "mode": "single-shot" })
    );
}

#[tokio::test]
async fn failed_product_is_a_200_not_an_error() {
    // 产物自己退出非 0：200 + ok:false 是**结果**，不是协议错。
    let (base, rx) = fake_engine(
        200,
        r#"{"ok":false,"exitCode":2,"stdout":"","stderr":"参数校验失败：mode = \"singl-shot\"\n","result":null,"elapsedMs":340}"#,
    )
    .await;
    let out = client(&base)
        .test("repo-watch", &serde_json::json!({}), &serde_json::json!({}))
        .await
        .expect("ok:false 不许折成 Err");
    assert!(!out.ok);
    assert_eq!(out.exit_code, 2);
    assert!(out.stderr.contains("参数校验失败"), "stderr 原文要留下来：{}", out.stderr);
    assert!(out.result.is_none());
    assert_eq!(out.elapsed_ms, 340);
    assert_eq!(rx.await.unwrap().path, "/v1/trigger-projects/test");
}

#[tokio::test]
async fn unknown_trigger_is_a_404_error() {
    let (base, rx) = fake_engine(404, r#"{"error":"没有这个触发器：gone"}"#).await;
    let err = client(&base)
        .test("gone", &serde_json::json!({}), &serde_json::json!({}))
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert!(message.contains("gone"), "回包原文要透出来：{message}");
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/trigger-projects/test");
}

#[tokio::test]
async fn publishing_lock_is_a_409_not_a_success() {
    // 409 + stage:"lock"：这一趟没跑，别当成功、更别当「跑完了没问题」。
    let (base, rx) = fake_engine(
        409,
        r#"{"error":"这个触发器正在发布，等这一趟跑完再试","stage":"lock"}"#,
    )
    .await;
    let err = client(&base)
        .test("repo-watch", &serde_json::json!({}), &serde_json::json!({}))
        .await
        .unwrap_err();
    match &err {
        EngineError::Engine { status, message, body } => {
            assert_eq!(*status, 409);
            assert!(message.contains("正在发布"), "引擎原文要透出来：{message}");
            assert!(
                body.as_deref().unwrap_or_default().contains("\"lock\""),
                "stage 要留在 body 里（界面按它认 busy）：{body:?}"
            );
        }
        other => panic!("409 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/trigger-projects/test");
}
