//! `EngineClient::module_updates` 的三个外部行为缝：路径（含 `?refresh=1`）、
//! `Authorization` 头、以及「老引擎 404 是一条可辨认的错误」。只打本地假引擎。

use std::time::Duration;

use nous_engine::{EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug)]
struct Recorded {
    path: String,
    auth: Option<String>,
}

const BODY: &str = r#"{
  "available": true,
  "checkedAt": 1764661200000,
  "source": "https://example.invalid/plugin-versions.json",
  "stale": false,
  "server": { "current": "0.1.41", "latest": "0.1.41" },
  "modules": [
    { "name": "Device", "current": "0.11.0", "currentSource": "module", "latest": "0.12.0" }
  ],
  "missing": ["telemetry"],
  "onlyInManifest": [],
  "error": null
}"#;

async fn fake_engine(status: u16, body: &'static str) -> (String, oneshot::Receiver<Recorded>) {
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
        let auth = head.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("authorization")
                .then(|| v.trim().to_string())
        });
        let path = head
            .lines()
            .next()
            .unwrap_or("")
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_string();
        let payload = if status == 200 { body } else { "" };
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(Recorded { path, auth });
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

#[tokio::test]
async fn updates_shape_lands_in_the_type() {
    let (base, recorded) = fake_engine(200, BODY).await;
    let updates = client(&base).module_updates(false).await.expect("回包能解析");
    assert!(updates.available);
    assert_eq!(updates.checked_at, Some(1_764_661_200_000));
    assert!(!updates.stale);
    assert_eq!(updates.missing, ["telemetry"]);
    let device = &updates.modules[0];
    assert_eq!(device.name, "Device");
    assert_eq!(device.current.as_deref(), Some("0.11.0"));
    assert_eq!(device.current_source.as_deref(), Some("module"));
    assert_eq!(device.latest.as_deref(), Some("0.12.0"));

    let got = recorded.await.unwrap();
    assert_eq!(got.path, "/v1/modules/updates", "不带 refresh 就不带查询参数");
    assert_eq!(got.auth.as_deref(), Some("Bearer t0ken"));
}

#[tokio::test]
async fn refresh_sets_the_query_flag() {
    let (base, recorded) = fake_engine(200, BODY).await;
    client(&base).module_updates(true).await.expect("回包能解析");
    assert_eq!(recorded.await.unwrap().path, "/v1/modules/updates?refresh=1");
}

#[tokio::test]
async fn old_engine_404_is_a_recognisable_error() {
    let (base, _recorded) = fake_engine(404, "").await;
    match client(&base).module_updates(false).await {
        Err(EngineError::Engine { status: 404, .. }) => {}
        other => panic!("404 要原样带出来（调用方据此判「老引擎」）：{other:?}"),
    }
}

/// 上游没拿到时是 **200 + `available:false`**：不是错误，但也不是「全都最新」。
#[tokio::test]
async fn unavailable_is_ok_and_says_so() {
    let body: &'static str = r#"{
      "available": false, "stale": false, "modules": [], "missing": [],
      "onlyInManifest": [], "error": "拉 https://… 失败：timed out"
    }"#;
    let (base, _recorded) = fake_engine(200, body).await;
    let updates = client(&base)
        .module_updates(false)
        .await
        .expect("这不是错误，是「检查不可用」");
    assert!(!updates.available);
    assert_eq!(updates.error.as_deref(), Some("拉 https://… 失败：timed out"));
    assert!(updates.modules.is_empty());
}