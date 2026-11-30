//! 扩展的发布历史 + 一键回滚（Desk#67，引擎半边 Nous#116）。
//!
//! 两个哑方法，钉四件事：
//! - `repo_history` 打的是 `GET /v1/repos/extend/history?name=…&limit=…`（名字走 query，
//!   **不是** `/v1/repos/extend/:name/history` 路径段 —— 与 `pending` / `status` 同款拓扑），
//!   回包解析成 `RepoHistory`，每条带 `version` / `summary` 两个可选字段；
//! - `rollback` 打 `POST /v1/repos/extend/rollback`，body 只有 `{name, hash}` ——
//!   **没有 requestId**：checkout 同一版两次结果相同，回滚天然幂等（decisions 2026-12-05）；
//! - 目标 hash 不存在 → 404 变 `Err`，回包原文透出（不许当成功：界面会显示「已回到 vX」
//!   而盘上没动）；
//! - 同名正在发布 → 409 同上（Nous#109 的发布锁）。
//!
//! 另外两条回包形状的坑：
//! - 老引擎的 `history` 只有 `{hash,at,actor,message}`：缺 `version` / `summary` 不许解析失败
//!   （那会让整条历史消失）；
//! - `rollback` 的 `filesChanged` 是**相对仓根**的路径（`<ext>/index.js`），原样画进红框。

use std::time::Duration;

use nous_engine::{EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug)]
struct Recorded {
    method: String,
    path: String,
    auth: Option<String>,
    body: String,
}

/// 假引擎：一次连接一次往返，回固定 `(status, body)`，把请求原样记下来。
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
        let auth = lines
            .clone()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("authorization")
                    .then(|| v.trim().to_string())
            });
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
            auth,
            body: String::from_utf8_lossy(&body_bytes[..len]).to_string(),
        });
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

#[tokio::test]
async fn history_asks_by_query_and_parses_version_and_summary() {
    let (base, rx) = fake_engine(
        200,
        r#"{"items":[
            {"hash":"a91f3c2d4e5f60718293a4b5c6d7e8f901234567","at":"2026-12-04T14:32:11+08:00",
             "actor":"JoeWest","message":"tool-journal: 追加模式写日志","version":"v1.2.0",
             "summary":"把每次工具调用写进会话日志（追加模式）"},
            {"hash":"7bd0e41aaabbbcccdddeeefff000111222333444","at":"2026-11-28T21:40:02+08:00",
             "actor":"JoeWest","message":"修：盘满时不再静默丢行"}
        ]}"#,
    )
    .await;
    let got = client(&base).repo_history("extend", "tool-journal", 3).await.unwrap();
    assert_eq!(got.items.len(), 2);
    assert_eq!(got.items[0].version.as_deref(), Some("v1.2.0"));
    assert_eq!(
        got.items[0].summary.as_deref(),
        Some("把每次工具调用写进会话日志（追加模式）")
    );
    assert_eq!(got.items[0].hash, "a91f3c2d4e5f60718293a4b5c6d7e8f901234567");
    // 老引擎那条没有 version / summary：缺字段不是错误（那会让整条历史消失）。
    assert_eq!(got.items[1].version, None);
    assert_eq!(got.items[1].summary, None);

    let req = rx.await.unwrap();
    assert_eq!(req.method, "GET");
    // 名字走 query，limit 也在：`/history` 平级，没有 `:name` 路径段。
    assert_eq!(req.path, "/v1/repos/extend/history?name=tool-journal&limit=3");
    assert_eq!(req.auth.as_deref(), Some("Bearer t0ken"));
}

#[tokio::test]
async fn history_name_is_url_encoded() {
    // 扩展名来自盘上的目录名，理论上可以有空格 / 怪字符；拼 query 时必须转义。
    // `query_pairs_mut` 出的是 form 编码（空格 → `+`），axum 的 `Query` 按同一套解回来 ——
    // 与 `refs` / `file` 那几条同款，不自造第二种编码。
    let (base, rx) = fake_engine(200, r#"{"items":[]}"#).await;
    client(&base).repo_history("extend", "a b", 50).await.unwrap();
    assert_eq!(
        rx.await.unwrap().path,
        "/v1/repos/extend/history?name=a+b&limit=50"
    );
}

#[tokio::test]
async fn history_unknown_name_is_an_error() {
    // 404 不许当空历史 —— 界面会显示「还没发布过」，而真相是这条扩展不在私库里。
    let (base, _rx) = fake_engine(404, r#"{"error":"该扩展不在私库里：gone"}"#).await;
    let err = client(&base).repo_history("extend", "gone", 3).await.unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert!(message.contains("gone"), "回包原文要透出来：{message}");
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
}

#[tokio::test]
async fn rollback_posts_name_and_hash_only() {
    let (base, rx) = fake_engine(
        200,
        r#"{"name":"tool-journal","hash":"7bd0e41aaabbbcccdddeeefff000111222333444",
            "head":"7bd0e41","filesChanged":["tool-journal/index.js","tool-journal/nous.json"]}"#,
    )
    .await;
    let got = client(&base)
        .rollback("extend", "tool-journal", "7bd0e41aaabbbcccdddeeefff000111222333444")
        .await
        .unwrap();
    assert_eq!(got.name, "tool-journal");
    assert_eq!(got.head.as_deref(), Some("7bd0e41"));
    assert_eq!(
        got.files_changed,
        vec![
            "tool-journal/index.js".to_string(),
            "tool-journal/nous.json".to_string()
        ]
    );

    let req = rx.await.unwrap();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/repos/extend/rollback");
    assert_eq!(req.auth.as_deref(), Some("Bearer t0ken"));
    let sent: serde_json::Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(sent["name"], "tool-journal");
    assert_eq!(sent["hash"], "7bd0e41aaabbbcccdddeeefff000111222333444");
    // 没有 requestId：回滚天然幂等（checkout 同一版两次结果相同），decisions 2026-12-05。
    assert!(sent.get("requestId").is_none(), "回滚不该带 requestId：{sent}");
}

#[tokio::test]
async fn unknown_version_is_a_404_not_a_success() {
    let (base, rx) = fake_engine(404, r#"{"error":"该版本不存在：deadbee"}"#).await;
    let err = client(&base)
        .rollback("extend", "tool-journal", "deadbee")
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert!(message.contains("该版本不存在"), "回包原文要透出来：{message}");
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/repos/extend/rollback");
}

#[tokio::test]
async fn publishing_in_flight_is_a_409_not_a_success() {
    // Nous#109 的 busy 锁：同名 unit 正在发布 → 409，界面该说「正在发布」，不许当成功。
    let (base, rx) = fake_engine(409, r#"{"error":"正在发布：tool-journal","stage":"lock"}"#).await;
    let err = client(&base)
        .rollback("extend", "tool-journal", "7bd0e41")
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 409);
            assert!(message.contains("正在发布"), "回包原文要透出来：{message}");
        }
        other => panic!("409 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(rx.await.unwrap().path, "/v1/repos/extend/rollback");
}

#[tokio::test]
async fn unknown_repo_is_rejected_before_any_http() {
    // 白名单在发请求之前：拼错的仓名不许打出一个引擎不认识的地址还假装成功。
    let (base, _rx) = fake_engine(200, r#"{"items":[]}"#).await;
    let err = client(&base).repo_history("extensions", "x", 3).await.unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 400);
            assert!(message.contains("extensions"), "{message}");
        }
        other => panic!("未知仓应该 400，得到 {other:?}"),
    }
}
