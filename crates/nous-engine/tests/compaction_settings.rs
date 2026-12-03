//! Desk-A7（#86）判据：`POST /v1/sessions/:id/config` 的 `compaction` 键 ——
//! 会话自己的压缩设置（spec §8.7，D2 #151）。
//!
//! 真引擎（`nous-app-main`，Nous main 自建产物）验过的两条形状：
//! - **请求体**：`{ enabled?, reserveTokens?, keepRecentTokens?, backgroundTokens?,
//!   modelOverrides? }`，整值替换（第二次只发 `modelOverrides` 时，上一份的
//!   enabled / reserveTokens 整块消失 —— 不是逐键合并）。
//! - **回包**：生效值原样回（`{ id, compaction: {…} }`），客户端拿它覆盖本地。
//!
//! 校验（非整数 / 负数 token → 400）由引擎做，Desk 只转发（票面：不在客户端算阈值）。

use std::time::Duration;

use nous_engine::types::{
    CompactionSettings, ConfigPatch, ModelRef, SessionConfig,
};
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

/// 真引擎回包形状（`nous-app-main`，`POST /v1/sessions/101/config` 实测）：
/// 生效值原样回，`modelOverrides` 按 `"provider/modelId"` 精确键挂。
const EFFECTIVE_BODY: &str = r#"{
  "id": 101,
  "compaction": {
    "modelOverrides": {
      "faux/echo": { "enabled": true, "reserveTokens": 4000, "keepRecentTokens": 1000, "backgroundTokens": 20000 }
    }
  }
}"#;

/// 改压缩设置：body 里 `compaction` 是**整值对象**（不是差集 —— 压缩设置没有
/// 相对改法那一套，引擎整块覆盖）。
#[tokio::test]
async fn compaction_settings_sent_as_whole_value_object() {
    let (base, recorded) = fake_engine(EFFECTIVE_BODY).await;
    let settings = CompactionSettings {
        enabled: Some(true),
        reserve_tokens: Some(8000),
        keep_recent_tokens: Some(2000),
        background_tokens: Some(50000),
        model_overrides: None,
    };
    let patch = ConfigPatch {
        compaction: Some(settings),
        ..Default::default()
    };
    client(&base).config(101, &patch).await.expect("回包能解析");
    let body = recorded.await.unwrap();

    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    let compaction = &value["compaction"];
    assert_eq!(compaction["enabled"], serde_json::json!(true));
    assert_eq!(compaction["reserveTokens"], serde_json::json!(8000));
    assert_eq!(compaction["keepRecentTokens"], serde_json::json!(2000));
    assert_eq!(compaction["backgroundTokens"], serde_json::json!(50000));
    // 没给的键不发（`skip_serializing_if`），别拿 None 冒充「明确关掉」。
    assert!(compaction.get("modelOverrides").is_none());
}

/// 没动压缩设置时，`compaction` 键整个省略（跟其它 Option 字段一个纪律）。
#[tokio::test]
async fn compaction_absent_from_patch_when_none() {
    let (base, recorded) = fake_engine(EFFECTIVE_BODY).await;
    let patch = ConfigPatch {
        model: Some(ModelRef::new("faux", "echo")),
        ..Default::default()
    };
    client(&base).config(101, &patch).await.expect("回包能解析");
    let body = recorded.await.unwrap();
    assert!(
        !body.contains("\"compaction\""),
        "没动它就不该发这个键：{}",
        body
    );
}

/// 回包是**生效值**：`compaction` 原样收下（真引擎形状），未知键原样留着。
#[tokio::test]
async fn effective_compaction_is_parsed_from_response() {
    let (base, _) = fake_engine(EFFECTIVE_BODY).await;
    let got = client(&base).config(101, &Default::default()).await.expect("回包能解析");
    let compaction = got.compaction.as_ref().expect("回包带生效值");
    let overrides = compaction
        .model_overrides
        .as_ref()
        .expect("modelOverrides 生效值");
    let echo = overrides
        .get("faux/echo")
        .expect("精确键 \"provider/modelId\"");
    assert_eq!(echo.enabled, Some(true));
    assert_eq!(echo.reserve_tokens, Some(4000));
    assert_eq!(echo.keep_recent_tokens, Some(1000));
    assert_eq!(echo.background_tokens, Some(20000));

    // 整份没压缩设置（老引擎 / 没配过）→ None，不编一个空对象出来。
    let (base, _) = fake_engine(
        r#"{ "id": 1, "skills": [], "model": "p/m", "thinkingLevel": "off" }"#,
    )
    .await;
    let got = client(&base).config(1, &Default::default()).await.expect("回包能解析");
    assert!(got.compaction.is_none(), "没给就是没有");
}

/// 四层取值的**展示**只读生效值（Desk 不重写规则）：这里钉住「回包说什么，
/// 本地就存什么」—— 换模型后阈值变化只能从引擎回包拿。
#[test]
fn effective_value_round_trips_through_json() {
    let settings = CompactionSettings {
        enabled: Some(false),
        reserve_tokens: Some(3000),
        keep_recent_tokens: None,
        background_tokens: Some(0),
        model_overrides: Some({
            let mut map = std::collections::HashMap::new();
            map.insert(
                "volc-ark/deepseek-v3".into(),
                CompactionSettings {
                    enabled: Some(true),
                    reserve_tokens: Some(12000),
                    ..Default::default()
                },
            );
            map
        }),
    };
    let text = serde_json::to_string(&settings).unwrap();
    let back: CompactionSettings = serde_json::from_str(&text).unwrap();
    assert_eq!(back.enabled, Some(false));
    assert_eq!(back.reserve_tokens, Some(3000));
    assert_eq!(back.background_tokens, Some(0));
    assert_eq!(
        back.model_overrides.unwrap().get("volc-ark/deepseek-v3").unwrap().reserve_tokens,
        Some(12000)
    );

    // `SessionConfig` 那一半：回包形状（含 id 在最前）要能整份解。
    let config: SessionConfig =
        serde_json::from_str(EFFECTIVE_BODY).unwrap();
    assert_eq!(config.id, 101);
    assert!(config.compaction.is_some());
}
