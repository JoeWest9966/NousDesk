//! #34 版本管理的协议测试（镜像 `upstream_adopt.rs` 的形状）。
//! 外部行为缝：`UpstreamClient::{tags, check_latest, pin_version}` 的请求形状 /
//! 回包语义 —— `GET /v1/repos/skills/upstream/:id/{tags,check}`、`POST …/pin`
//! 带 `pin`+`tag`+`requestId`；400 BadTag 时回包的现有 tag 清单要能拿到
//! （`UpstreamError::BadTag`）。字段解析的缺键兜底在 `src/upstream.rs` 的单测里，
//! 这里只打 HTTP：带 token 头、路径对、字段原样透传不丢。
//!
//! 假服务只在本机监听，不连活引擎、不连 GitHub。

use std::time::Duration;

use nous_engine::upstream::{UpstreamClient, UpstreamError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 一次性的假引擎（oneshot）：收一个请求，回一段 JSON。
/// 请求行 + 头 + body 原样交回去，让测试断言路径 / query / token 头 / 请求体。
async fn fake_engine(
    status: u16,
    body: &'static str,
) -> (String, tokio::sync::oneshot::Receiver<Recorded>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let (tx, rx) = tokio::sync::oneshot::channel();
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
        let content_length = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().to_string())
            })
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut rest = buf[header_end..].to_vec();
        while rest.len() < content_length {
            let n = sock.read(&mut tmp).await.unwrap();
            rest.extend_from_slice(&tmp[..n]);
        }
        let first = head.lines().next().unwrap_or("");
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let auth = head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("authorization").then(|| v.trim().to_string())
        });
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(Recorded { method, path, auth, body: rest });
    });
    (addr, rx)
}

struct Recorded {
    method: String,
    path: String,
    auth: Option<String>,
    body: Vec<u8>,
}

/// #34 ①：`GET …/upstream/:id/tags` —— 镜像里 `git tag` 现查的清单原样透传。
#[tokio::test]
async fn tags_端点路径与清单透传() {
    let (addr, rx) = fake_engine(
        200,
        r#"{"mirror":"ready","mirror_head":"2d8cafe",
            "tags":[{"t":"v2.4.0","sha":"2d8cafe","date":"2026-11-28"},
                    {"t":"v2.3.0","sha":"7f3a1c2"}]}"#,
    )
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let list = client.tags("mattpocock").await.unwrap();
    assert_eq!(list.mirror, "ready");
    assert_eq!(list.mirror_head.as_deref(), Some("2d8cafe"));
    assert_eq!(list.tags.len(), 2);
    assert_eq!(list.tags[0].t, "v2.4.0");
    assert_eq!(list.tags[0].sha, "2d8cafe");
    assert_eq!(list.tags[0].date.as_deref(), Some("2026-11-28"));

    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "GET");
    assert_eq!(recorded.path, "/v1/repos/skills/upstream/mattpocock/tags");
    assert_eq!(recorded.auth.as_deref(), Some("Bearer s3cret"));
}

/// #34 ②：`GET …/upstream/:id/check` —— 轻量探测（只查不拉），`unreachable` 透传。
#[tokio::test]
async fn check_latest_端点路径与回包() {
    let (addr, rx) = fake_engine(
        200,
        r#"{"latest":"v2.4.0","latest_sha":"2d8cafe","behind":1,
            "checked_at":"2026-11-28T10:00:00Z"}"#,
    )
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let check = client.check_latest("mattpocock").await.unwrap();
    assert_eq!(check.latest.as_deref(), Some("v2.4.0"));
    assert_eq!(check.latest_sha.as_deref(), Some("2d8cafe"));
    assert_eq!(check.behind, 1);
    assert_eq!(check.unreachable, None);

    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "GET");
    assert_eq!(recorded.path, "/v1/repos/skills/upstream/mattpocock/check");
    assert_eq!(recorded.auth.as_deref(), Some("Bearer s3cret"));
}

/// #34 ③：`POST …/pin` 的完整形状 —— `pin` + `tag` + `requestId` 三个键都在 body 里，
/// 回执的 `pin`/`tag`/`version`/`checked_out` 原样读出（Desk 确认层与通知靠它们）。
#[tokio::test]
async fn pin_version_的请求体与回执() {
    let (addr, rx) = fake_engine(
        200,
        r#"{"ok":true,"name":"mattpocock","commit":"2d8cafe","pin":"2d8cafe",
            "tag":"v2.4.0","version":3,"checked_out":true,"requestId":"desk-34-1"}"#,
    )
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let receipt = client
        .pin_version("mattpocock", Some("2d8cafe"), Some("v2.4.0"), Some("desk-34-1"))
        .await
        .unwrap();
    assert_eq!(receipt.pin.as_deref(), Some("2d8cafe"));
    assert_eq!(receipt.tag.as_deref(), Some("v2.4.0"));
    assert_eq!(receipt.version, Some(3));
    assert_eq!(receipt.checked_out, Some(true));

    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "POST");
    assert_eq!(recorded.path, "/v1/repos/skills/upstream/pin");
    assert_eq!(recorded.auth.as_deref(), Some("Bearer s3cret"));
    let body: serde_json::Value = serde_json::from_slice(&recorded.body).unwrap();
    assert_eq!(body["name"], "mattpocock");
    assert_eq!(body["pin"], "2d8cafe");
    assert_eq!(body["tag"], "v2.4.0");
    assert_eq!(body["requestId"], "desk-34-1");
}

/// #34 ④：`pin` 400 BadTag —— 引擎把现有 tag 清单一起回了，客户端要拿得到
/// （[`UpstreamError::BadTag`]），确认层就地展示，不是一句干巴巴的 error。
#[tokio::test]
async fn pin_badtag_带现有清单() {
    let (addr, rx) = fake_engine(
        400,
        r#"{"error":"mattpocock: tag「v9.9.9」不在镜像 tag 清单里","tags":
            [{"t":"v2.4.0","sha":"2d8cafe"},{"t":"v2.3.0","sha":"7f3a1c2"}],
            "tag":"v9.9.9","source":"mattpocock"}"#,
    )
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let err = client
        .pin_version("mattpocock", Some("0000000"), Some("v9.9.9"), None)
        .await
        .unwrap_err();
    match err {
        UpstreamError::BadTag { tags, .. } => {
            assert_eq!(tags.len(), 2, "现有清单要整份到，丢字段 = 确认层没法就地展示");
            assert_eq!(tags[0].t, "v2.4.0");
        }
        other => panic!("400 带 tags 键要挑成 BadTag，不是 {other:?}"),
    }

    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "POST");
    assert_eq!(recorded.path, "/v1/repos/skills/upstream/pin");
}

/// #34 ⑤：别的 400（不带 `tags` 键）照旧是 `Engine` 变体 —— BadTag 只对
/// 「真的带了清单」的回包生效，不把普通校验错误吞成另一种形状。
#[tokio::test]
async fn 普通_400_不带清单_照旧是_engine() {
    let (addr, _rx) = fake_engine(400, r#"{"error":"名字不合法"}"#).await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let err = client.pin_version("!bad", None, None, None).await.unwrap_err();
    match err {
        UpstreamError::Engine { status: 400, message } => {
            assert_eq!(message, "名字不合法");
        }
        other => panic!("不带 tags 的 400 该是 Engine：{other:?}"),
    }
}
