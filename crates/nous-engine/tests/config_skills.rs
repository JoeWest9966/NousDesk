//! `#77` 判据：`POST /v1/sessions/:id/config` 的 `skills` 必须是**相对改法**
//! （`{add:[…], remove:[…]}` 对象），不是完整数组 —— 数组会被引擎 `filter(is_object)`
//! 静默跳过（回包原样、界面弹回）。
//!
//! 这里起一个本地假引擎，**直接捕获请求体**断言形状，不走纯函数自证。

use std::time::Duration;

use nous_engine::types::{ConfigPatch, ModelRef, RelativeChange};
use nous_engine::EngineClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// 假引擎把请求体原样回给 `_BODY` 之外，只负责把 **收到的 body 字符串** 交回测试。
async fn fake_engine(body: &'static str) -> (String, oneshot::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        // 读到 header 结束，再按 Content-Length 收满 body。
        let header_end = loop {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0, "header 没收完连接就断了");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_len: usize = head
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let n = sock.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let request_body = String::from_utf8_lossy(&buf[header_end..]).to_string();

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(request_body);
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

const SESSION_CONFIG_BODY: &str = r#"{
  "id": 1,
  "skills": ["keep", "added"],
  "model": "p/m",
  "thinkingLevel": "off",
  "template": null,
  "readOnly": false,
  "cwd": null
}"#;

/// 勾上一个技能：body 里 `skills` 是对象 `{add:["added"], remove:[]}`，**不是数组**。
#[tokio::test]
async fn skills_change_is_sent_as_relative_object_not_array() {
    let (base, recorded) = fake_engine(SESSION_CONFIG_BODY).await;
    let patch = ConfigPatch {
        skills: Some(RelativeChange {
            add: vec!["added".into()],
            remove: vec!["dropped".into()],
        }),
        ..Default::default()
    };
    client(&base).config(1, &patch).await.expect("回包能解析");

    let raw = recorded.await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&raw).expect("请求体是合法 JSON");

    // 关键判据：是相对改法对象，不是数组。
    let skills = body.get("skills").expect("body 里必须有 skills 字段");
    assert!(
        skills.is_object(),
        "`skills` 必须是 `{{add, remove}}` 对象，不许是数组：{raw}"
    );
    assert!(!skills.is_array(), "`skills` 发成了数组 = 引擎会静默跳过：{raw}");
    assert_eq!(skills["add"], serde_json::json!(["added"]));
    assert_eq!(skills["remove"], serde_json::json!(["dropped"]));
}

/// 只 add 不发数组；空数组键也带上（形状固定为 `{add, remove}`）。
#[tokio::test]
async fn add_only_still_has_both_keys() {
    let (base, recorded) = fake_engine(SESSION_CONFIG_BODY).await;
    let patch = ConfigPatch {
        skills: Some(RelativeChange {
            add: vec!["added".into()],
            remove: vec![],
        }),
        ..Default::default()
    };
    client(&base).config(1, &patch).await.expect("回包能解析");
    let body: serde_json::Value = serde_json::from_str(&recorded.await.unwrap()).unwrap();
    assert_eq!(body["skills"]["add"], serde_json::json!(["added"]));
    assert_eq!(body["skills"]["remove"], serde_json::json!([]));
}

/// 增删都空 → 整个 `skills` 字段省略（别发 `{add:[], remove:[]}` 空对象）。
#[tokio::test]
async fn empty_change_omits_skills_field() {
    let (base, recorded) = fake_engine(SESSION_CONFIG_BODY).await;
    let patch = ConfigPatch {
        model: Some(ModelRef::new("p", "m")),
        skills: Some(RelativeChange::default()),
        ..Default::default()
    };
    client(&base).config(1, &patch).await.expect("回包能解析");
    let body: serde_json::Value = serde_json::from_str(&recorded.await.unwrap()).unwrap();
    assert!(
        body.get("skills").is_none(),
        "增删都空时整个 skills 字段该省略：{body}"
    );
    // 发的是对象（引擎 config 契约），不是字符串。
    assert_eq!(
        body["model"],
        serde_json::json!({ "provider": "p", "modelId": "m" }),
        "model 必须是 {{provider, modelId}} 对象：{body}"
    );
}
