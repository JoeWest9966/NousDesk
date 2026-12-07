//! Desk fork（从某条 entry 开分支）的协议层。
//!
//! 外部行为缝只有一个：`EngineClient::fork` 打出去的那个请求。判据对着内核
//! `wire.md`「POST /v1/sessions/:id/fork」：
//!
//! 1. body 键是 **`entryId`（驼峰）** —— 发 `entry_id` 引擎当作没给，`at` 永远落在最后一条，
//!    「从这条开分支」等于没做（2026-12-17 实测：`entry_id:139797 → at:139810`，
//!    `entryId:139797 → at:139797`）；
//! 2. `entry_id: None` 时**整键缺席**（不是 `null`）：引擎按「没给」处理 = 从最后一条分叉；
//! 3. 回执 `{id, at}`，`at` 就是分叉点那条 entry（可见范围 `id <= at`，含它）；
//! 4. 会话忙 → 409 `{error}`，原话带出来，客户端不重试、不改写成「网络错误」。
//!
//! 假服务只在本机监听，不连活引擎、不往真机写。
//!
//! `#![allow(non_snake_case)]`：判据名用中文陈述句（本仓约定），`snake_case` 警告不适用。
#![allow(non_snake_case)]

use std::time::Duration;

use nous_engine::{EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    body: String,
}

async fn read_request(sock: &mut TcpStream) -> Recorded {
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
    let body = String::from_utf8_lossy(&buf[header_end..header_end + len]).to_string();
    let first = head.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    Recorded {
        method: parts.next().unwrap_or("").to_string(),
        path: parts.next().unwrap_or("").to_string(),
        body,
    }
}

async fn fake_engine(steps: Vec<(u16, &'static str)>) -> (String, mpsc::UnboundedReceiver<Recorded>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        for (status, body) in steps {
            let (mut sock, _) = listener.accept().await.unwrap();
            let recorded = read_request(&mut sock).await;
            let _ = tx.send(recorded);
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
        }
    });
    (format!("http://{addr}/"), rx)
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("tok-fork")).unwrap()
}

/// 判据 1：分叉点的键是 `entryId`（驼峰），带名字时 `name` 一起发；
/// 回执 `{id, at}` 的 `at` 原样读出来。
#[tokio::test]
async fn 从指定_entry_分叉_键名是_camelCase() {
    let (base, mut rx) = fake_engine(vec![(201, r#"{"id":139811,"at":139797}"#)]).await;
    let forked = client(&base)
        .fork(139651, Some(139797), Some("从 npm view 开的分支"))
        .await
        .unwrap();
    let req = rx.recv().await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/sessions/139651/fork");
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(body["entryId"], 139797, "键是 entryId，不是 entry_id");
    assert_eq!(body["name"], "从 npm view 开的分支");
    assert!(
        body.get("entry_id").is_none(),
        "snake_case 会被引擎静默丢掉，分叉点永远落在最后一条：{body}"
    );
    assert_eq!(forked.id, 139811);
    assert_eq!(forked.at_id(), Some(139797));
}

/// 判据 2：不给分叉点 = **整键缺席**（`null` 也能被引擎当 None，但缺席才是 wire.md 的写法），
/// 名字也不给时两个键都不出现。
#[tokio::test]
async fn 不给分叉点就整键缺席() {
    let (base, mut rx) = fake_engine(vec![(201, r#"{"id":139812,"at":139810}"#)]).await;
    let forked = client(&base).fork(139651, None, None).await.unwrap();
    let req = rx.recv().await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert!(body.get("entryId").is_none(), "省略 = 从最后一条分叉：{body}");
    assert!(body.get("name").is_none(), "{body}");
    assert_eq!(forked.at_id(), Some(139810));
}

/// 判据 3：会话在跑 → 引擎回 409 原话；客户端带回原文，不当网络错误、不重试。
#[tokio::test]
async fn 忙时_409_原话带出来() {
    let (base, mut rx) = fake_engine(vec![(
        409,
        r#"{"error":"session is busy; fork after it settles"}"#,
    )])
    .await;
    let err = client(&base).fork(139651, Some(139801), None).await.unwrap_err();
    let _ = rx.recv().await.unwrap();
    let text = format!("{err}");
    assert!(
        text.contains("session is busy; fork after it settles"),
        "引擎原话要能看见（不改写、不吞）：{text}"
    );
    assert!(
        matches!(err, EngineError::Engine { status: 409, .. }),
        "409 要能辨认出来：{err:?}"
    );
}
