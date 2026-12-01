//! Desk#75 的协议测试：`GET /v1/repos/skills/upstream/diff?name=&from=&to=`。
//!
//! 外部行为缝只有一条：`UpstreamClient::diff()` 的**请求形状**与**回包语义**。
//! 字段解析的缺键兜底在 `src/upstream.rs` 的单测里；这里只打 HTTP —— 路径与 query
//! 对不对、带不带 token、二进制行有没有被编成 0、未知字段是不是原样透传、
//! 老引擎（没这条端点）的 404 是不是一个能显示的 `Engine` 错误。
//!
//! 假服务只在本机监听，不连活引擎、不连 GitHub。

use std::time::Duration;

use nous_engine::upstream::{UpstreamClient, UpstreamError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 一次性的假引擎（oneshot）：收一个请求，回一段 JSON。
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
        let first = head.lines().next().unwrap_or("");
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let auth = head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("authorization").then(|| v.trim().to_string())
        });
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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

/// Desk#75 判据 2 的协议半边：回包的 `summary/files/truncated` 原样到，
/// 二进制行 `added/deleted` 是 `None`（不是被编成 0），未知字段透传不丢。
#[tokio::test]
async fn diff_端点路径与回包透传() {
    let (addr, rx) = fake_engine(
        200,
        r#"{"name":"mattpocock",
            "from":{"ref":"v2.3.0","sha":"7f3a1c2aa"},
            "to":{"ref":"v2.4.0","sha":"2d8cafebb"},
            "summary":{"files":4,"added":340,"deleted":88},
            "files":[
              {"path":"research/SKILL.md","state":"modified","added":12,"deleted":3},
              {"path":"new/SKILL.md","state":"added","added":40,"deleted":0},
              {"path":"old/SKILL.md","state":"deleted","added":0,"deleted":88},
              {"path":"img/x.png","state":"modified","binary":true}],
            "truncated":false,
            "engine_note":"未知字段要透传"}"#,
    )
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("s3cret")).unwrap();
    let report = client.diff("mattpocock", "v2.3.0", Some("v2.4.0")).await.unwrap();

    assert_eq!(report.name, "mattpocock");
    assert_eq!(report.from.reference, "v2.3.0");
    assert_eq!(report.to.sha, "2d8cafebb");
    assert_eq!(report.summary.files, 4);
    assert_eq!((report.summary.added, report.summary.deleted), (340, 88));
    assert!(!report.truncated);
    assert_eq!(report.files.len(), 4);
    let states: Vec<&str> = report.files.iter().map(|f| f.state.as_str()).collect();
    assert_eq!(states, ["modified", "added", "deleted", "modified"]);
    let bin = &report.files[3];
    assert!(bin.binary);
    assert_eq!(bin.added, None, "二进制不带行数 —— 不许编成 0");
    assert_eq!(bin.deleted, None);
    assert_eq!(report.files[0].added, Some(12));
    assert!(report.extra.contains_key("engine_note"), "未知字段要原样透传");

    let recorded = rx.await.unwrap();
    assert_eq!(recorded.method, "GET");
    assert_eq!(
        recorded.path,
        "/v1/repos/skills/upstream/diff?name=mattpocock&from=v2.3.0&to=v2.4.0"
    );
    assert_eq!(recorded.auth.as_deref(), Some("Bearer s3cret"));
}

/// `to` 缺省 = 镜像当前 HEAD（引擎自己解）：客户端**不补**这个 query 键。
#[tokio::test]
async fn diff_不带_to_时_query_里没有它() {
    let (addr, rx) = fake_engine(200, r#"{"name":"m","from":{"ref":"a","sha":"a"},
        "to":{"ref":"HEAD","sha":"b"},"summary":{"files":0,"added":0,"deleted":0},
        "files":[],"truncated":false}"#)
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("t")).unwrap();
    let report = client.diff("m", "a", None).await.unwrap();
    assert!(report.files.is_empty());
    assert_eq!(report.to.reference, "HEAD");
    assert_eq!(rx.await.unwrap().path, "/v1/repos/skills/upstream/diff?name=m&from=a");
}

/// Desk#75 判据 1 的协议半边：老引擎没有 `diff` 端点 → 404；客户端把它变成一条
/// **能显示**的错误（`Engine{status:404, message}`），确认层据此退化，不算崩。
#[tokio::test]
async fn diff_老引擎_404_是能显示的_engine_错误() {
    let (addr, _rx) = fake_engine(404, r#"{"error":"没有这条端点"}"#).await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("t")).unwrap();
    let err = client.diff("m", "v2.3.0", Some("v2.4.0")).await.unwrap_err();
    match err {
        UpstreamError::Engine { status: 404, message } => assert_eq!(message, "没有这条端点"),
        other => panic!("老引擎 404 该是 Engine 变体：{other:?}"),
    }
}

/// ref 解析不出来 → 400（内核 #125 与 pin 的 BadTag 同口径：body 里带 tag 清单）。
/// diff 这条腿**不做就地重选**，所以即便 body 里有 `tags`，也照旧是 `Engine`
/// —— 别把 pin 的 BadTag 语义串到 diff 上（确认层的标签是另一处）。
#[tokio::test]
async fn diff_的_400_即便带_tag_清单也照旧是_engine() {
    let (addr, _rx) = fake_engine(
        400,
        r#"{"error":"from「v9.9.9」不在镜像里","tags":[{"t":"v2.4.0","sha":"2d8cafe"}]}"#,
    )
    .await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("t")).unwrap();
    let err = client.diff("m", "v9.9.9", None).await.unwrap_err();
    match err {
        UpstreamError::Engine { status: 400, message } => {
            assert!(message.contains("v9.9.9"), "把人话带出来：{message}");
        }
        other => panic!("diff 的 400 该是 Engine，不是 pin 的 BadTag：{other:?}"),
    }
}

/// `truncated:true` + 正好 500 条：客户端不补数、不截断第二遍，原样交给 UI。
#[tokio::test]
async fn diff_truncated_原样透传() {
    let mut rows = Vec::new();
    for i in 0..500 {
        rows.push(format!(r#"{{"path":"f{i}.md","state":"modified","added":1,"deleted":0}}"#));
    }
    let body: &'static str = Box::leak(
        format!(
            r#"{{"name":"m","from":{{"ref":"a","sha":"a"}},"to":{{"ref":"b","sha":"b"}},
            "summary":{{"files":537,"added":10,"deleted":2}},"files":[{}],"truncated":true}}"#,
            rows.join(",")
        )
        .into_boxed_str(),
    );
    let (addr, _rx) = fake_engine(200, body).await;
    let client = UpstreamClient::with_token(&addr, Duration::from_secs(5), Some("t")).unwrap();
    let report = client.diff("m", "a", Some("b")).await.unwrap();
    assert!(report.truncated);
    assert_eq!(report.files.len(), 500);
    assert_eq!(report.summary.files, 537, "总数是回包的 summary，不是 files.len()");
}