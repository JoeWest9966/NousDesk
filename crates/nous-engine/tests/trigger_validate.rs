//! 清单校验（Desk#66，引擎半边 Nous#115）。
//!
//! 契约钉四件事：
//! - `validate` 打 `POST /v1/trigger-projects/validate`（与 `publish` 平级，**不是**
//!   `/publish/validate`），body 是 `{name, manifest}` —— `manifest` 是**草稿**，不读盘；
//! - 回包 `{ok, issues:[{field, problem, line}]}` 原样解析成 [`TriggerValidation`]，
//!   `line` 是草稿文本里的行号（1 起），行内标红靠它；
//! - 引擎收对象也收**原文**：传字符串时它自己解析并按原文算行号 —— 编辑器要行号，
//!   所以 Desk 传的是 `Value::String(草稿原文)`，客户端不替引擎解析、不算行号；
//! - 老内核没有这条端点 → **404 变 `Err`**（不是空 issues）：Desk 据此静默降级，
//!   不标红、不拦保存。把它折成「校验通过」是撒谎。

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
async fn validate_posts_the_draft_manifest_and_parses_issues() {
    let (base, rx) = fake_engine(
        200,
        r#"{"ok":false,"issues":[
            {"field":"params[0].type","problem":"不认识：date","line":7},
            {"field":"summary","problem":"缺字段或为空：summary","line":1},
            {"field":"name","problem":"name 必须等于目录名 repo-watch","line":3}
        ]}"#,
    )
    .await;
    // 草稿原文走 `Value::String`：引擎据此算行号，客户端不解析、不算。
    let draft = serde_json::Value::String("{\n  \"name\": \"repo\"\n}\n".to_string());
    let got = client(&base).validate("repo-watch", &draft).await.unwrap();

    assert!(!got.ok);
    assert_eq!(got.issues.len(), 3);
    assert_eq!(got.issues[0].field, "params[0].type");
    assert_eq!(got.issues[0].problem, "不认识：date");
    assert_eq!(got.issues[0].line, 7);
    assert_eq!(got.issues[1].line, 1);
    assert_eq!(got.issues[2].field, "name");

    let req = rx.await.unwrap();
    assert_eq!(req.method, "POST");
    // 与 publish 平级，不是 `/publish/validate`。
    assert_eq!(req.path, "/v1/trigger-projects/validate");
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(body["name"], "repo-watch");
    // 字符串原样透传（不是被客户端解析成对象 —— 那样行号就全丢了）。
    assert_eq!(body["manifest"], serde_json::json!("{\n  \"name\": \"repo\"\n}\n"));
}

#[tokio::test]
async fn validate_forwards_an_object_manifest_untouched() {
    // 引擎也收对象（自己按第 1 行报）；客户端不改造、不加字段。
    let (base, rx) = fake_engine(200, r#"{"ok":true,"issues":[]}"#).await;
    let draft = serde_json::json!({ "name": "repo-watch", "version": "0.1.0" });
    let got = client(&base).validate("repo-watch", &draft).await.unwrap();
    assert!(got.ok);
    assert!(got.issues.is_empty());
    let req = rx.await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(body["manifest"], draft);
}

#[tokio::test]
async fn clean_manifest_is_ok_with_no_issues() {
    let (base, _rx) = fake_engine(200, r#"{"ok":true,"issues":[]}"#).await;
    let got = client(&base)
        .validate("repo-watch", &serde_json::Value::String("{}".into()))
        .await
        .unwrap();
    assert!(got.ok);
    assert!(got.issues.is_empty());
}

#[tokio::test]
async fn old_kernel_404_is_an_error_not_a_clean_bill() {
    // 老内核没这条端点：axum 的空 404。折成 `Ok(issues:[])` 等于告诉界面「清单没问题」。
    let (base, _rx) = fake_engine(404, "").await;
    let err = client(&base)
        .validate("repo-watch", &serde_json::Value::String("{}".into()))
        .await
        .expect_err("404 必须是 Err，Desk 侧才谈得上降级");
    match err {
        EngineError::Engine { status, .. } => assert_eq!(status, 404),
        other => panic!("期望 Engine 错误，得到 {other:?}"),
    }
}

#[tokio::test]
async fn issues_keep_unknown_fields() {
    // 引擎以后给每条加字段（比如 `severity`）不许把整条打坏。
    let (base, _rx) = fake_engine(
        200,
        r#"{"ok":false,"issues":[{"field":"version","problem":"缺字段或为空：version","line":2,"severity":"error"}],"elapsedMs":3}"#,
    )
    .await;
    let got = client(&base)
        .validate("repo-watch", &serde_json::Value::String("{}".into()))
        .await
        .unwrap();
    assert!(got.issues[0].extra.contains_key("severity"));
    assert!(got.extra.contains_key("elapsedMs"));
}
