//! Desk#73：`POST /v1/resources` 的协议层判据 —— 真 `EngineClient` + 本地假引擎（`TcpListener`）。
//!
//! 外部行为缝：URL / query 里的原文件名（含空格、中文、`+`、`&`、`#`）、Bearer、裸字节 body、
//! 201 回包解析，以及 413 / 400 / 503 的错误原样带出。不 mock 客户端内部。

use std::time::Duration;

use nous_engine::{EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 假引擎记下这一次请求的起始行、headers、body。
#[derive(Debug)]
struct Recorded {
    request_line: String,
    headers: String,
    body: Vec<u8>,
}

/// 起一个只接一次的假引擎。status / body 由调用方定，回包带 `Content-Length`。
async fn fake_engine(
    status: u16,
    reply: &'static str,
) -> (String, tokio::sync::oneshot::Receiver<Recorded>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let head_end = loop {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0, "header 没收完连接就断了");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let content_length = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        while buf.len() < head_end + content_length {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0, "body 没收完连接就断了");
            buf.extend_from_slice(&tmp[..n]);
        }
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(Recorded {
            request_line: head.lines().next().unwrap_or("").to_string(),
            headers: head,
            body: buf[head_end..head_end + content_length].to_vec(),
        });
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("tok-73")).unwrap()
}

const CREATED: &str = r#"{"id":"r-1","name":"deploy.log","bytes":3,"sha256":"abcd","createdAt":1796058667823,"future":true}"#;

#[tokio::test]
async fn resource_upload_sends_encoded_name_bare_bytes_and_bearer() {
    let (base, recorded) = fake_engine(201, CREATED).await;
    let bytes = b"\x00\xff\nhello".to_vec(); // 含 NUL / 非 UTF-8：裸字节，不做文本转换
    let ref_ = client(&base)
        .resource_upload("我的 日志+a&b#c.txt", &bytes)
        .await
        .expect("201 该解析成 ResourceRef");
    assert_eq!(ref_.id, "r-1");
    assert_eq!(ref_.name, "deploy.log");
    assert_eq!(ref_.bytes, 3);
    assert_eq!(ref_.sha256, "abcd");
    assert_eq!(ref_.created_at, 1_796_058_667_823);
    assert_eq!(ref_.extra["future"], true, "未知字段原样透传");

    let got = recorded.await.unwrap();
    assert!(
        got.request_line.starts_with("POST /v1/resources?name="),
        "起始行：{}", got.request_line
    );
    // `url::Url::query_pairs_mut().append_pair` 用 form-urlencoded：空格是 `+`（服务端
    // `Query` 按 form 解回空格）、中文 UTF-8 百分号编码、`+` → %2B（不与空格混）、
    // `&` → %26、`#` → %23。
    let query = got.request_line.split('?').nth(1).unwrap().split_whitespace().next().unwrap();
    assert_eq!(
        query,
        "name=%E6%88%91%E7%9A%84+%E6%97%A5%E5%BF%97%2Ba%26b%23c.txt",
        "query 必须 URL-encode：{query}"
    );
    assert!(
        got.headers.to_lowercase().contains("authorization: bearer tok-73"),
        "token 注入只有一处：{headers}", headers = got.headers
    );
    assert!(
        got.headers.to_lowercase().contains("content-type: application/octet-stream"),
        "裸字节用 application/octet-stream：{headers}", headers = got.headers
    );
    assert_eq!(got.body, bytes, "body 是裸字节，一个字节都不许改");
}

#[tokio::test]
async fn resource_upload_carries_engine_error_verbatim() {
    for (status, reply, want) in [
        (413, r#"{"error":"单文件超过 10MB"}"#, "单文件超过 10MB"),
        (400, r#"{"error":"name 含路径分隔符（不静默改名，换一个名字）"}"#, "name 含路径分隔符（不静默改名，换一个名字）"),
        (503, r#"{"error":"这个进程没有装配附件存储"}"#, "这个进程没有装配附件存储"),
    ] {
        let (base, _recorded) = fake_engine(status, reply).await;
        match client(&base).resource_upload("x.txt", b"x").await {
            Err(EngineError::Engine { status: got, message, body }) => {
                assert_eq!(got, status);
                assert_eq!(message, want, "{status} 的 {error} 原文带出", error = reply);
                assert!(body.as_deref().is_some_and(|b| b.contains(want)));
            }
            other => panic!("{status} 该原样带出，实际 {other:?}"),
        }
    }
}
