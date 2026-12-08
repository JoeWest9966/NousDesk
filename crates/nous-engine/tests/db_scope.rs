//! 库维度（Desk#106）：scoped 路由、`:db` 404/503 形状、SSE 按库。
//!
//! 只打本机假引擎，绝不连活引擎。引擎合同（Nous#177）：
//!
//! - 会话语义那批端点在 `/v1/databases/:db/*` 各挂一份，旧路径是 `default` 的薄别名；
//! - 库不在清单 → **404 `{error}`**；库在清单里但打不开 → **503 `{error}`**；
//! - SSE 的 `Hub` 每库一份，`Lagged` 语义不变（关流 → 重连拿新快照，不 `continue`）。

use std::time::Duration;

use nous_engine::{EngineClient, EngineError, PinClient, SignalClient, StatsClient, TriggerClient};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug)]
struct Recorded {
    method: String,
    path: String,
    auth: Option<String>,
}

/// 一条应答的假引擎：收一次请求，记下请求行与 Bearer，按给定状态 / 正文回。
async fn fake(
    status: u16,
    content_type: &'static str,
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
        // POST（signal）有 body：不读完就回，客户端那边可能看到连接被 reset。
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
        let auth = head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("authorization")
                .then(|| v.trim().to_string())
        });
        let first = head.lines().next().unwrap_or("");
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(Recorded { method, path, auth });
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

fn engine(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("tok-106")).unwrap()
}

/// 会话列表按库：路径是 `/v1/databases/work/sessions`，Bearer 照旧。
#[tokio::test]
async fn sessions_are_listed_from_the_selected_database() {
    let (base, rx) = fake(200, "application/json", r#"{"items":[]}"#).await;
    let out = engine(&base).with_db("work").sessions().await.unwrap();
    assert!(out.items.is_empty());
    let got = rx.await.unwrap();
    assert_eq!(got.method, "GET");
    assert_eq!(got.path, "/v1/databases/work/sessions");
    assert_eq!(got.auth.as_deref(), Some("Bearer tok-106"));
}

/// 不带库 = 旧别名（引擎绑 default，逐字节等价）—— Desk 不做双写。
#[tokio::test]
async fn the_alias_path_is_untouched_without_a_database() {
    let (base, rx) = fake(200, "application/json", r#"{"items":[]}"#).await;
    let _ = engine(&base).sessions().await.unwrap();
    assert_eq!(rx.await.unwrap().path, "/v1/sessions");
}

/// 全局件即使挂在带库的客户端上也不前缀（`device` 不按库乘）。
#[tokio::test]
async fn global_probes_stay_global_on_a_scoped_client() {
    let (base, rx) = fake(200, "application/json", r#"{"os":"linux"}"#).await;
    let _ = engine(&base).with_db("work").device().await;
    assert_eq!(rx.await.unwrap().path, "/v1/device");
}

/// SSE 按库：连的是 `/v1/databases/work/sessions/7/events`，帧照常解析。
#[tokio::test]
async fn the_stream_subscribes_to_the_selected_database() {
    let (base, rx) = fake(
        200,
        "text/event-stream",
        "data: {\"type\":\"task_failed\",\"message\":\"boom\"}\n\n",
    )
    .await;
    let client = engine(&base).with_db("work");
    let mut stream = client.events(7).await.unwrap();
    use futures_util::StreamExt as _;
    let frame = stream.next().await.expect("一帧").expect("解得动");
    assert_eq!(frame.event.type_name(), "task_failed");
    let got = rx.await.unwrap();
    assert_eq!(got.path, "/v1/databases/work/sessions/7/events");
}

/// 库不存在 → 404 原样：**不是成功**，也不值得重发。
#[tokio::test]
async fn a_missing_database_is_a_404_not_an_empty_list() {
    let (base, _rx) = fake(404, "application/json", r#"{"error":"库不存在: work"}"#).await;
    let err = engine(&base).with_db("work").sessions().await.unwrap_err();
    match &err {
        EngineError::Engine {
            status,
            message,
            body,
        } => {
            assert_eq!(*status, 404);
            assert_eq!(message, "库不存在: work", "引擎原话照传");
            assert_eq!(
                body.as_deref(),
                Some(r#"{"error":"库不存在: work"}"#),
                "原文留着"
            );
        }
        other => panic!("该是 Engine 错误，实际 {other:?}"),
    }
}

/// 库在清单里但打不开 → 503：值得退避重试（迁移中 / 刚建完还没重启）。
#[tokio::test]
async fn a_database_that_is_not_open_yet_is_a_retryable_503() {
    let (base, _rx) = fake(
        503,
        "application/json",
        r#"{"error":"库 work 打开中或不可用"}"#,
    )
    .await;
    let err = engine(&base).with_db("work").sessions().await.unwrap_err();
    match &err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(*status, 503, "503 不许折叠成 404");
            assert_eq!(message, "库 work 打开中或不可用");
        }
        other => panic!("该是 Engine 错误，实际 {other:?}"),
    }
    assert!(err.retryable(), "503 是「等会儿再来」，不是问错了");
}

/// 四条自建客户端也都按库：置顶 / 统计 / signal / 触发器。
/// 一个请求一条假引擎，路径逐条对。
#[tokio::test]
async fn every_small_client_is_scoped_the_same_way() {
    // 置顶读清单。
    let (base, rx) = fake(200, "application/json", r#"{"items":[]}"#).await;
    let pins = PinClient::with_token(&base, Duration::from_secs(3), None)
        .unwrap()
        .with_db("work");
    assert!(pins.pinned_ids().await.unwrap().is_empty());
    assert_eq!(rx.await.unwrap().path, "/v1/databases/work/sessions");

    // 统计。
    let (base, rx) = fake(200, "application/json", r#"{"byState":{},"active":0}"#).await;
    let stats = StatsClient::with_token(&base, Duration::from_secs(3), None)
        .unwrap()
        .with_db("work");
    let _ = stats.tasks().await.unwrap();
    assert_eq!(rx.await.unwrap().path, "/v1/databases/work/stats/tasks");

    // signal。
    let (base, rx) = fake(200, "application/json", r#"{"result":"delivered"}"#).await;
    let signal = SignalClient::with_token(&base, Duration::from_secs(3), None)
        .unwrap()
        .with_db("work");
    let receipt = signal
        .deliver("t-1", "approval", "k", serde_json::json!(true), None, None)
        .await
        .unwrap();
    assert_eq!(receipt.result, "delivered");
    assert_eq!(
        rx.await.unwrap().path,
        "/v1/databases/work/tasks/t-1/signal"
    );

    // 触发器清单。
    let (base, rx) = fake(200, "application/json", r#"{"triggers":[]}"#).await;
    let triggers = TriggerClient::with_token(&base, Duration::from_secs(3), None)
        .unwrap()
        .with_db("work");
    let _ = triggers.list().await.unwrap();
    assert_eq!(
        rx.await.unwrap().path,
        "/v1/databases/work/trigger-projects"
    );
}
