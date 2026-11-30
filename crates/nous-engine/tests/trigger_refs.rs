//! 触发器「引用」宽层的协议半边（Desk#69，引擎半边 Nous#117）。
//!
//! 契约钉五件事：
//! - `GET /v1/trigger-projects` 的每条新增 `templateRef`（`{kind, ref}`，`ref` 是关键字 →
//!   serde rename）与 `firesAllowedBy`（**字符串数组**，形状 `<kind>:<id>`）；
//! - **老引擎缺这两个字段照收**：`None` / 空数组，不许整条清单解析失败（那会让整页打不开）；
//! - `firesAllowedBy` 原样透传：客户端不解析 `<kind>:<id>`、不排序、不去重；
//! - `GET /v1/trigger-projects/{name}/preflight` 回 `{name, affected:[{combo,params,reason}]}`，
//!   名字是**路径段**（不是 query）；判定全在引擎，客户端不重算；
//! - **`affected: null` ≠ `[]`**：null = 组合根没装配、判不了（界面不许说「没人坏」）；
//!   `[]` = 引擎明确说没人受影响；字段缺席 = 老引擎（同样不许折成「没人受影响」）。

use std::time::Duration;

use nous_engine::triggers::{TriggerHistory, TriggerItem, TriggerList, TriggerPreflight};
use nous_engine::TriggerClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

fn item(raw: serde_json::Value) -> TriggerItem {
    serde_json::from_value(raw).unwrap()
}

/// 正向：模板 ref 是对象 `{kind, ref}` —— `ref` 是 Rust 关键字，解析不靠字段顺序。
#[test]
fn trigger_item_carries_the_template_ref_and_the_fire_list() {
    let got = item(serde_json::json!({
        "name": "repo-watch", "version": "v12", "summary": "盯仓",
        "templateRef": { "kind": "preset", "ref": "nightly" },
        "firesAllowedBy": ["system:cron", "human:joe"]
    }));
    let tpl = got.template_ref.expect("templateRef 在场就该是 Some");
    assert_eq!(tpl.kind, "preset");
    assert_eq!(tpl.ref_name, "nightly");
    assert_eq!(got.fires_allowed_by, vec!["system:cron", "human:joe"]);
}

/// 老引擎（#117 之前）：两个字段都不在 → `None` / 空，不许整条解析失败。
#[test]
fn old_payload_without_the_new_fields_still_parses() {
    let got = item(serde_json::json!({
        "name": "repo-watch", "version": "v12", "summary": "盯仓"
    }));
    assert!(got.template_ref.is_none(), "缺 templateRef 就是「引擎没给」");
    assert!(got.fires_allowed_by.is_empty(), "缺 firesAllowedBy 就是「名单空」");

    // `templateRef: null`（库里有这个 code 但没有定义行）也是「没给」，不是解析错。
    let got = item(serde_json::json!({
        "name": "repo-watch", "version": "v12", "summary": "盯仓", "templateRef": null
    }));
    assert!(got.template_ref.is_none());
}

/// `firesAllowedBy` 是**字符串数组**：客户端原样透传，不解析 `<kind>:<id>`、不排序。
#[test]
fn fires_allowed_by_is_passed_through_verbatim() {
    let raw = serde_json::json!({
        "triggers": [{
            "name": "repo-watch", "version": "v12", "summary": "盯仓",
            // 引擎顺序就是定义里的顺序；认不认识的 kind 都要留着（界面照原文显示）。
            "firesAllowedBy": ["human:joe", "system:cron", "webhook:github", "mystery:x"]
        }]
    });
    let list: TriggerList = serde_json::from_value(raw).unwrap();
    assert_eq!(
        list.triggers[0].fires_allowed_by,
        vec!["human:joe", "system:cron", "webhook:github", "mystery:x"]
    );
}

/// 引擎以后给 `templateRef` 加字段（`path` / `version`）不许把整条解析打坏。
#[test]
fn template_ref_keeps_unknown_fields() {
    let got = item(serde_json::json!({
        "name": "repo-watch", "version": "v12", "summary": "盯仓",
        "templateRef": { "kind": "preset", "ref": "nightly", "version": 3 }
    }));
    let tpl = got.template_ref.unwrap();
    assert_eq!(tpl.ref_name, "nightly");
    assert!(tpl.extra.contains_key("version"), "未知字段原样留着透传");
}

/// 发布前的影响面：`{name, affected:[{combo, params, reason}]}` 原样解析。
#[test]
fn preflight_parses_the_affected_rows() {
    let got: TriggerPreflight = serde_json::from_value(serde_json::json!({
        "name": "repo-watch",
        "affected": [
            { "combo": "team-review", "params": { "mode": "digest" }, "reason": "参数「flag」新版没有了" }
        ]
    }))
    .unwrap();
    assert_eq!(got.name, "repo-watch");
    let rows = got.affected.expect("有 affected 就该是 Some");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].combo, "team-review");
    assert_eq!(rows[0].reason, "参数「flag」新版没有了");
}

/// **判不了 ≠ 没人坏**：`affected: null`（组合根没装配）是 `None`，不是空数组。
#[test]
fn preflight_null_affected_is_none_not_an_empty_list() {
    let got: TriggerPreflight =
        serde_json::from_value(serde_json::json!({ "name": "repo-watch", "affected": null })).unwrap();
    assert!(got.affected.is_none(), "null = 判不了，界面不许画成「没人受影响」");

    // 字段整个缺席（老引擎没有 preflight 的这种回包）也是 `None`。
    let got: TriggerPreflight =
        serde_json::from_value(serde_json::json!({ "name": "repo-watch" })).unwrap();
    assert!(got.affected.is_none());

    // 引擎明确说没人受影响 → `Some(vec![])`。两者不许混。
    let got: TriggerPreflight =
        serde_json::from_value(serde_json::json!({ "name": "repo-watch", "affected": [] })).unwrap();
    assert_eq!(got.affected.map(|v| v.len()), Some(0));
}

// ── 线上行为（faux 引擎）────────────────────────────────────────────

#[derive(Debug)]
struct Recorded {
    method: String,
    path: String,
}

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
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        let _ = tx.send(Recorded { method, path });
    });
    (format!("http://127.0.0.1:{port}/"), rx)
}

fn client(base: &str) -> TriggerClient {
    TriggerClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

/// 名字是**路径段**：`/v1/trigger-projects/{name}/preflight`，不是 `?name=`。
#[tokio::test]
async fn preflight_asks_the_name_path_and_parses_the_reply() {
    let (base, rx) = fake_engine(
        200,
        r#"{"name":"repo-watch","affected":[
             {"combo":"team-review","params":null,"reason":"删掉的参数 epoch 还在用"}]}"#,
    )
    .await;
    let got = client(&base).preflight("repo-watch").await.unwrap();
    assert_eq!(got.name, "repo-watch");
    assert_eq!(got.affected.unwrap().len(), 1);

    let req = rx.await.unwrap();
    assert_eq!(req.method, "GET");
    assert_eq!(req.path, "/v1/trigger-projects/repo-watch/preflight");
}

/// 工程不存在 → 404 变 `Err`（原文透出）；不许折成「没人受影响」。
#[tokio::test]
async fn preflight_404_is_an_error_not_an_empty_list() {
    let (base, _rx) = fake_engine(404, r#"{"error":"没有这个触发器：nope"}"#).await;
    let err = client(&base).preflight("nope").await.unwrap_err();
    assert!(err.to_string().contains("没有这个触发器"), "{err}");
}

/// 发布历史的参数快照现在是**类型字段**（`params`），不再靠 `extra` 捞；
/// 老形状（缺 `params`）照收成 `None`。
#[test]
fn history_entries_expose_the_params_snapshot() {
    let raw = serde_json::json!({
        "history": [
            { "version": 12, "params": [{ "name": "repo" }, { "name": "mode" }] },
            { "version": 11 }
        ]
    });
    let got: TriggerHistory = serde_json::from_value(raw).unwrap();
    let params = got.history[0].params.as_ref().expect("params 快照要能读出来");
    assert_eq!(params[1]["name"], "mode");
    assert!(got.history[1].params.is_none(), "缺快照就是 None，不编一份空数组");
}
