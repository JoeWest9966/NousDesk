//! #38 adopt 确认层两行新信息的协议测试（镜像 `upstream_avatar.rs` 的形状）。
//! 外部行为缝：`UpstreamClient::tree(name, path)` 与 `UpstreamClient::adopt(name, path, to)`
//! 的请求形状 / 回包语义 —— tree 回包带 `history`（内核 #106），adopt 回包带
//! `neighbors:[{skill,present}]`。字段解析的缺键兜底在 `src/upstream.rs` 的单测里，
//! 这里只打 HTTP：带 token 头、路径对、字段原样透传不丢。
//!
//! 假服务只在本机监听，不连活引擎、不连 GitHub。

use std::time::Duration;

use nous_engine::upstream::UpstreamClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 一次性的假引擎（oneshot）：收一个请求，回一段 JSON。
/// 请求行 + 头原样交回去，让测试断言路径 / query / token 头。
async fn fake_engine(status: u16, body: &'static str) -> (String, tokio::sync::oneshot::Receiver<Recorded>) {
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
        let _ = tx.send(Recorded { method, path, auth });
    });
    (addr, rx)
}

struct Recorded {
    method: String,
    path: String,
    auth: Option<String>,
}

/// #38 ①：tree 回包带 `history`（确认层亮「上次 11-02 adopt · 11-20 删除」那一行）。
/// 请求照旧问 `?name=&path=`，历史是顺手带回的，不多开一次请求。
#[tokio::test]
async fn tree_回包顺手带回导入历史_透传不丢() {
    let (addr, rx) = fake_engine(
        200,
        r#"{"items":[{"path":"demo/SKILL.md","sha":"a1","mode":"100644","size":10}],
            "history":[{"skill":"demo","source":"skills","sha":"a1",
                "adopted_at":"2026-11-02T10:00:00Z","removed_at":"2026-11-20T09:00:00Z"}]}"#,
    )
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let tree = client.tree("skills", "demo").await.unwrap();
    assert_eq!(tree.items.len(), 1);
    assert_eq!(tree.history.len(), 1, "历史要跟着 tree 一起到，丢字段 = 确认层那行不亮");
    assert_eq!(tree.history[0].adopted_at, "2026-11-02T10:00:00Z");
    assert_eq!(tree.history[0].removed_at.as_deref(), Some("2026-11-20T09:00:00Z"));

    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "GET");
    assert_eq!(recorded.path, "/v1/repos/skills/upstream/tree?name=skills&path=demo");
    assert_eq!(recorded.auth.as_deref(), Some("Bearer s3cret"));
}

/// #38 ②：adopt 回包带 `neighbors` —— 缺的（`present:false`）就是「一起导入」的
/// 待办清单。请求形状照旧 `POST` + `{name, path}`（`to` 不传就是仓根同名）。
#[tokio::test]
async fn adopt_回包带缺的邻居_只报不代做() {
    let (addr, rx) = fake_engine(
        200,
        r#"{"name":"demo","files":["SKILL.md"],"foot":"skills/demo@a1",
            "neighbors":[{"skill":"grill","present":false},{"skill":"tdd","present":true}]}"#,
    )
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let adopted = client.adopt("skills", "demo", None).await.unwrap();
    assert_eq!(adopted.name, "demo");
    assert_eq!(adopted.neighbors.len(), 2, "邻居清单要整包到，缺一条 = 半残导入不自知");
    assert!(!adopted.neighbors[0].present, "grill 缺着");
    assert!(adopted.neighbors[1].present, "tdd 已在");

    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "POST");
    assert_eq!(recorded.path, "/v1/repos/skills/upstream/adopt");
    assert_eq!(recorded.auth.as_deref(), Some("Bearer s3cret"));
}
