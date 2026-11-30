//! 订阅源头像的协议测试（票 #30）。
//! 外部行为缝只有一个：`UpstreamClient::avatar(owner)` 的请求形状 / 回包语义 ——
//! `GET /v1/repos/skills/upstream/avatar?owner=…`，带 token 头，回 `image/png` 字节流。
//! 字段解析（`avatar` 可选键）在 `src/upstream.rs` 的单测里，这里只打 HTTP。
//!
//! 假服务只在本机监听一次，不连活引擎、不打 GitHub。

use std::time::Duration;

use nous_engine::upstream::{UpstreamClient, UpstreamError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 一次性的假引擎：收一个请求，回一段（可能是二进制的）正文。
/// 请求行 + 头原样交回去，让测试断言路径 / query / token 头。
/// 回执是 oneshot —— 请求发出去之后再等（在返回前等会把测试挂在「没人请求」上）。
async fn fake_engine(
    status: u16,
    content_type: &str,
    body: Vec<u8>,
) -> (
    String,
    tokio::sync::oneshot::Receiver<Recorded>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let content_type = content_type.to_string();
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
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut out = response.into_bytes();
        out.extend_from_slice(&body);
        sock.write_all(&out).await.unwrap();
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

/// 最小合法 PNG 头 + 一段尾巴：客户端不解析它，只搬运字节；
/// 但回包必须按**字节**（不是 lossy 的文本）原样到达。
fn png_bytes() -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    v.extend_from_slice(&[0xff, 0x00, 0xab, 0x5c]);
    v
}

#[tokio::test]
async fn avatar_打到固定模板_带_token_回字节原样() {
    let (addr, rx) = fake_engine(200, "image/png", png_bytes()).await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let bytes = client.avatar("mattpocock").await.unwrap();
    assert_eq!(bytes, png_bytes(), "PNG 字节必须原样搬运，不许走 lossy 文本");

    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "GET");
    assert_eq!(
        recorded.path, "/v1/repos/skills/upstream/avatar?owner=mattpocock",
        "只认固定模板拼接，owner 只进 query"
    );
    assert_eq!(recorded.auth.as_deref(), Some("Bearer s3cret"));
}

#[tokio::test]
async fn avatar_内核回_404_是_engine_错不是空图() {
    let (addr, _rx) =
        fake_engine(404, "application/json", br#"{"error":"no such owner"}"#.to_vec()).await;
    let client = UpstreamClient::new(&addr, Duration::from_secs(5)).unwrap();
    let err = client.avatar("ghost").await.unwrap_err();
    match err {
        UpstreamError::Engine { status, message } => {
            assert_eq!(status, 404);
            assert_eq!(message, "no such owner");
        }
        other => panic!("该是 Engine 错，实际是 {other:?}"),
    }
}

#[tokio::test]
async fn avatar_拿不到图_不是_png_也按字节搬运() {
    // 内核代理兜底失败时可能回空体 / 别的内容：客户端不在这里当裁判，
    // 解码失败留给 UI 层（解码不了就落首字母方块）。
    let (addr, _rx) = fake_engine(200, "image/png", vec![]).await;
    let client = UpstreamClient::new(&addr, Duration::from_secs(5)).unwrap();
    let bytes = client.avatar("x").await.unwrap();
    assert!(bytes.is_empty());
}
