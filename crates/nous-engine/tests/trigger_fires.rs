//! 触发流水（Desk#65，引擎半边 Nous#114）：老端点 `GET /v1/triggers/{code}/fires` 扩回包。
//!
//! 契约钉四件事：
//! - `fires` 打的是**老路径** `GET /v1/triggers/{code}/fires`（不是 `/v1/trigger-projects/…`），
//!   名字是路径段、不是 query；`limit` / `since` 走 query，`since` 是 `fire_at` 游标；
//! - 回包 `{code, counts:{done,skipped,orphaned,pending}, fires:[{fireAt,state,firedBy,event,
//!   params,note,requestId,paramsTruncated}]}` 解析成 [`FiresPage`]；
//! - **老引擎（#114 之前）回 null 字段照收**：`firedBy` / `event` / `params` 全 `Option`，
//!   `counts` 缺省全 0 —— 账本半空的触发器照常显示，不灰层、不炸；
//! - 不存在的 code → **404 变 `Err`**（原文透出），不许折成空账本（界面会说「还没被敲过」）。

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

fn client(base: &str) -> TriggerClient {
    TriggerClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

/// 老路径 + 两个 query：`limit` 与 `since` 都到线上，一个都不许吞。
#[tokio::test]
async fn fires_asks_the_old_path_with_limit_and_since() {
    let (base, rx) = fake_engine(
        200,
        r#"{
            "code": "repo-watch",
            "counts": {"done": 3, "skipped": 1, "orphaned": 1, "pending": 0},
            "fires": [
              {"fireAt": 1774738320000, "state": "done", "firedBy": "webhook:github",
               "event": "git.push", "params": "{\"repo\":\"nous\"}", "note": null,
               "requestId": "trigger:repo-watch:1774738320000", "paramsTruncated": false},
              {"fireAt": 1774652640000, "state": "orphaned", "firedBy": "tick:09:00",
               "event": null, "params": null, "note": "产物不存在",
               "requestId": "trigger:repo-watch:1774652640000", "paramsTruncated": false}
            ]
        }"#,
    )
    .await;

    let page = client(&base).fires("repo-watch", 20, Some(1763281200000)).await.unwrap();
    assert_eq!(page.code, "repo-watch");
    assert_eq!(page.counts.done, 3);
    assert_eq!(page.counts.skipped, 1);
    assert_eq!(page.counts.orphaned, 1);
    assert_eq!(page.counts.pending, 0);
    assert_eq!(page.fires.len(), 2);

    let first = &page.fires[0];
    assert_eq!(first.fire_at, 1774738320000);
    assert_eq!(first.state, "done");
    assert_eq!(first.fired_by.as_deref(), Some("webhook:github"));
    assert_eq!(first.event.as_deref(), Some("git.push"));
    assert_eq!(first.params.as_deref(), Some("{\"repo\":\"nous\"}"));
    assert_eq!(first.note, None);
    assert!(!first.params_truncated);
    assert_eq!(first.request_id.as_deref(), Some("trigger:repo-watch:1774738320000"));

    let req = rx.await.unwrap();
    assert_eq!(req.method, "GET");
    // 老路径：`{code}` 是路径段，query 只有 limit + since。
    assert_eq!(
        req.path,
        "/v1/triggers/repo-watch/fires?limit=20&since=1763281200000"
    );
}

/// 第一页没有游标：`since` 不许发一个空串或者 0（0 会当成「比 0 小」，翻出空页）。
#[tokio::test]
async fn fires_without_a_cursor_sends_only_the_limit() {
    let (base, rx) = fake_engine(200, r#"{"code":"repo-watch","counts":{},"fires":[]}"#).await;
    let page = client(&base).fires("repo-watch", 20, None).await.unwrap();
    assert!(page.fires.is_empty());
    assert_eq!(page.counts.done, 0);
    assert_eq!(rx.await.unwrap().path, "/v1/triggers/repo-watch/fires?limit=20");
}

/// 老引擎（#114 之前）：`firedBy` / `event` / `params` 全是 null，`counts` 整个缺 ——
/// 照收成 `None` / 全 0，不许整条解析失败（那会让整个流水层打不开）。
#[tokio::test]
async fn old_engine_null_columns_are_received_not_rejected() {
    let (base, _rx) = fake_engine(
        200,
        r#"{"fires":[{"fireAt":1763281200000,"state":"done","note":null,
                      "requestId":"trigger:repo-watch:1763281200000"}]}"#,
    )
    .await;
    let page = client(&base).fires("repo-watch", 20, None).await.unwrap();
    assert_eq!(page.fires.len(), 1);
    let row = &page.fires[0];
    assert_eq!(row.fired_by, None);
    assert_eq!(row.event, None);
    assert_eq!(row.params, None);
    assert!(!row.params_truncated, "缺字段 = 没截断过");
    // 顶层 `code` 也缺：退回空串，界面拿卡片上的名字顶上。
    assert_eq!(page.code, "");
    assert_eq!(page.counts.done, 0);
}

/// 不存在的 code → 404 → `Err`（原文透出）。折成空账本 = 骗人「这触发器没被敲过」。
#[tokio::test]
async fn unknown_code_is_a_404_not_an_empty_ledger() {
    let (base, rx) = fake_engine(404, r#"{"error":"trigger gone-watch not found"}"#).await;
    let err = client(&base).fires("gone-watch", 20, None).await.unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert!(message.contains("gone-watch"), "回包原文要透出来：{message}");
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/triggers/gone-watch/fires?limit=20");
}

/// 触发器名字当路径段要转义（名字来自盘上的目录名）。
#[tokio::test]
async fn fires_encodes_the_code_segment() {
    let (base, rx) = fake_engine(200, r#"{"fires":[]}"#).await;
    client(&base).fires("a b", 20, None).await.unwrap();
    assert_eq!(rx.await.unwrap().path, "/v1/triggers/a%20b/fires?limit=20");
}
