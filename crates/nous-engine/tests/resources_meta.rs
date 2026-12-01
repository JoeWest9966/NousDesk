//! D4（评审）：`GET /v1/resources/:id` 从「没人调」变成真调用点后的协议层判据。
//!
//! 外部行为缝：路径 / Bearer / 200 JSON 解析出 `bytes` 与 `mime`（气泡 resource 卡片用）。
//! 不 mock 客户端内部，用本地 `TcpListener` 假引擎。

use std::time::Duration;

use nous_engine::EngineClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn resource_meta_sends_bearer_and_parses_bytes_and_mime() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let reply = r#"{"id":"r-1","name":"deploy.log","bytes":6214,"sha256":"abc","mime":"text/plain","createdAt":1796058667823,"future":true}"#;
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let head_end = loop {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0, "header 没收完连接就断了");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        assert!(head.starts_with("GET /v1/resources/r-1 "), "元数据路径：{head}");
        assert!(
            head.to_lowercase().contains("authorization: bearer tok-d4"),
            "token 注入只有一处：{head}"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
    });

    let client = EngineClient::with_token(
        &format!("http://127.0.0.1:{port}/"),
        Duration::from_secs(3),
        Some("tok-d4"),
    )
    .unwrap();
    let meta = client.resource_meta("r-1").await.unwrap();
    assert_eq!(meta["id"], "r-1");
    assert_eq!(meta["name"], "deploy.log");
    assert_eq!(meta["bytes"], 6214);
    assert_eq!(meta["mime"], "text/plain");
    assert_eq!(meta["future"], true, "未知字段原样透传");
}
