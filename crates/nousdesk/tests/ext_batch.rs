//! Desk#68 请求面判据：批量 = **客户端对既有单条端点并发 N 次**，不是新端点。
//!
//! 这里验三件事（都在 faux HTTP 缝上，不碰真机）：
//! 1. N 个名字 → N 次 `POST /v1/repos/extend/archive`，各自带 `requestId` 与 `name`；
//! 2. 每条的成败**逐条**带回来：403 / 409 的引擎原文一字不改，不合一句「部分失败」；
//! 3. 空名单一个请求都不打（勾 0 条点动作是客户端的事，不该白打引擎）。
//!
//! 没有新端点：路径就是既有那两条（`archive` / `category`），所以
//! `CLIENT_PATHS` / `dead_paths.rs::ENGINE_ROUTES` / `routes.json` 都不用加行。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use nous_engine::{EngineClient, EngineError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    auth: Option<String>,
    body: String,
}

/// 按**名字**回不同结果的假引擎：批量里每条成败不同，只按 (method, path) 分不出来。
/// `answers` 是「名字 → (状态码, 回包)」；名字不在表里就是 200 空对象。
async fn name_aware_engine(
    path: &'static str,
    answers: Vec<(&'static str, u16, String)>,
    log: Arc<Mutex<Vec<Recorded>>>,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut header_end = None;
            while let Ok(n) = sock.read(&mut tmp).await {
                if n == 0 { break }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    break;
                }
            }
            let Some(header_end) = header_end else { continue };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            while buf.len() < header_end + len {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 { break }
                buf.extend_from_slice(&tmp[..n]);
            }
            let body = String::from_utf8_lossy(&buf[header_end..]).to_string();
            let first = head.lines().next().unwrap_or("");
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let got_path = parts.next().unwrap_or("").to_string();
            let auth = head.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("authorization")
                    .then(|| v.trim().to_string())
            });
            log.lock().unwrap().push(Recorded {
                method,
                path: got_path.clone(),
                auth,
                body: body.clone(),
            });
            let name = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v["name"].as_str().map(str::to_string))
                .unwrap_or_default();
            let (status, payload) = answers
                .iter()
                .find(|(n, _, _)| *n == name)
                .map(|(_, s, b)| (*s, b.clone()))
                .unwrap_or((200, "{}".to_string()));
            let (status, payload) = if got_path == path {
                (status, payload)
            } else {
                (404, r#"{"error":"no fixture"}"#.to_string())
            };
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.flush().await;
        }
    });
    format!("http://127.0.0.1:{port}/")
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

/// 批量归档：3 条里 1 条 403、1 条 409 —— 两条原文都要回来，不许合成一句。
#[tokio::test]
async fn batch_archive_reports_every_failure_verbatim() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let base = name_aware_engine(
        "/v1/repos/extend/archive",
        vec![
            ("evil", 403, r#"{"error":"加载失败的扩展不能归档"}"#.to_string()),
            ("nameplate", 409, r#"{"error":"正在发布"}"#.to_string()),
        ],
        log.clone(),
    )
    .await;

    let names = vec![
        "tool-journal".to_string(),
        "evil".to_string(),
        "nameplate".to_string(),
    ];
    let results = client(&base)
        .repo_op_many("extend", "archive", &names, "desk-batch-archive")
        .await;

    assert_eq!(results.len(), 3, "三条各一个结果，顺序跟名单一致");
    assert!(results[0].1.is_ok(), "tool-journal 成功");
    match &results[1].1 {
        Err(EngineError::Engine { status, message, .. }) => {
            assert_eq!(*status, 403);
            assert_eq!(message, "加载失败的扩展不能归档", "引擎原文一字不改");
        }
        other => panic!("evil 该是 403，实际 {other:?}"),
    }
    match &results[2].1 {
        Err(EngineError::Engine { status, message, .. }) => {
            assert_eq!(*status, 409);
            assert_eq!(message, "正在发布");
        }
        other => panic!("nameplate 该是 409，实际 {other:?}"),
    }

    let reqs = log.lock().unwrap().clone();
    assert_eq!(reqs.len(), 3, "N 条 = N 次单条端点，没有新端点");
    for req in &reqs {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/repos/extend/archive", "全用既有端点");
        assert_eq!(req.auth.as_deref(), Some("Bearer t0ken"), "每条都要带 token");
    }
    let bodies: Vec<serde_json::Value> = reqs
        .iter()
        .map(|r| serde_json::from_str(&r.body).expect("body 是 JSON"))
        .collect();
    for (i, name) in names.iter().enumerate() {
        assert_eq!(bodies[i]["name"], serde_json::json!(name), "第 {i} 条打的是自己的名字");
        let rid = bodies[i]["request_id"].as_str().unwrap_or_default();
        assert!(!rid.is_empty(), "每条都要带幂等锚：{rid:?}");
        assert!(rid.ends_with(name.as_str()), "锚里要能认出是哪一条：{rid}");
    }
    // 三条锚互不相同（否则重放会互相顶掉）。
    let rids: Vec<&str> = bodies.iter().map(|b| b["request_id"].as_str().unwrap()).collect();
    let mut uniq = rids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), 3, "每条一个锚：{rids:?}");
}

/// 批量换类别：打的是既有的 `POST /v1/extensions/category`，一条失败不影响别的。
#[tokio::test]
async fn batch_category_hits_the_existing_endpoint_per_name() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let base = name_aware_engine(
        "/v1/extensions/category",
        vec![("locked", 409, r#"{"error":"正在发布，先等它结束"}"#.to_string())],
        log.clone(),
    )
    .await;

    let names = vec!["tool-journal".to_string(), "locked".to_string()];
    let results = client(&base)
        .ext_category_many(&names, Some("Tools"), "desk-batch-category")
        .await;

    assert_eq!(results.len(), 2);
    assert!(results[0].1.is_ok());
    match &results[1].1 {
        Err(EngineError::Engine { status, message, .. }) => {
            assert_eq!(*status, 409);
            assert_eq!(message, "正在发布，先等它结束");
        }
        other => panic!("locked 该是 409，实际 {other:?}"),
    }

    let reqs = log.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    for req in &reqs {
        assert_eq!(req.path, "/v1/extensions/category", "既有端点，没加新的");
        assert_eq!(req.auth.as_deref(), Some("Bearer t0ken"));
        let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["category"], serde_json::json!("Tools"));
        // 类别端点（`CategoryBody`）只收 `{name, category}`：**不带锚**。
        // 以前塞一个 `request_id` 再注释「形状先对上」—— 那只是把「锚白带」伪装成
        // 「有锚」（评审 B3）。写入同一个值本身是幂等的，这里没有要防的重放。
        assert!(body.get("request_id").is_none(), "这个端点不收锚，别塞");
        assert!(body.get("requestId").is_none(), "别发驼峰");
    }
}

/// 勾 0 条：一个请求都不打。空名单不该在引擎那边留下一条空提交。
#[tokio::test]
async fn empty_selection_sends_no_request() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let base = name_aware_engine("/v1/repos/extend/archive", vec![], log.clone()).await;
    let results = client(&base)
        .repo_op_many("extend", "archive", &[], "desk-batch-archive")
        .await;
    assert!(results.is_empty());
    assert!(log.lock().unwrap().is_empty(), "空名单零请求");
}

/// 评审 B1/B2：三条批量走**同一个** `run_many`，且**每条 restore 都带锚**。
///
/// 以前恢复那条自己拼 `{"name"}` 直发：归档带锚、恢复不带 —— 「批量」长出了两种口径。
/// 这条断言把三条钉在同一张判据上：N 个名字 → N 次既有单条端点、每条一个
/// snake_case `request_id`，锚里能认出是哪一条。
#[tokio::test]
async fn batch_restore_carries_an_anchor_for_every_name() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let base = name_aware_engine(
        "/v1/extensions/install",
        vec![("bad", 400, r#"{"error":"这份源码目录已经不在垃圾站里了"}"#.to_string())],
        log.clone(),
    )
    .await;

    let names = vec!["tool-journal".to_string(), "bad".to_string(), "combo-panel".to_string()];
    let results = client(&base)
        .ext_install_many(&names, "desk-batch-restore")
        .await;

    assert_eq!(results.len(), 3, "三条各一个结果，顺序跟名单一致");
    assert!(results[0].1.is_ok());
    match &results[1].1 {
        Err(EngineError::Engine { status, message, .. }) => {
            assert_eq!(*status, 400);
            assert_eq!(message, "这份源码目录已经不在垃圾站里了", "引擎原文一字不改");
        }
        other => panic!("bad 该是 400，实际 {other:?}"),
    }
    assert!(results[2].1.is_ok());

    let reqs = log.lock().unwrap().clone();
    assert_eq!(reqs.len(), 3, "N 条 = N 次既有单条端点，没有新端点");
    let mut rids = Vec::new();
    for (i, req) in reqs.iter().enumerate() {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/extensions/install", "恢复走既有端点");
        assert_eq!(req.auth.as_deref(), Some("Bearer t0ken"), "每条都要带 token");
        let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["name"], serde_json::json!(names[i]), "第 {i} 条打的是自己的名字");
        let rid = body["request_id"]
            .as_str()
            .unwrap_or_else(|| panic!("第 {i} 条没带锚：{}", req.body));
        assert!(rid.ends_with(names[i].as_str()), "锚里要能认出是哪一条：{rid}");
        assert!(body.get("requestId").is_none(), "别发驼峰：内核认不出，锚会白带");
        rids.push(rid.to_string());
    }
    // 三条锚互不相同（否则重放会互相顶掉）。
    rids.sort_unstable();
    rids.dedup();
    assert_eq!(rids.len(), 3, "每条一个锚");
}

/// 评审 B3：换类别**不带**内核不认的 `request_id`。
///
/// `/v1/extensions/category` 的 `CategoryBody` 只收 `{name, category}`；塞一个
/// `request_id` 只是把「锚白带」伪装成「有锚」—— 注释还写着「形状先对上」。
#[tokio::test]
async fn batch_category_sends_no_anchor() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let base = name_aware_engine("/v1/extensions/category", vec![], log.clone()).await;
    let names = vec!["tool-journal".to_string(), "combo-panel".to_string()];
    let results = client(&base)
        .ext_category_many(&names, Some("Tools"), "desk-batch-category")
        .await;
    assert_eq!(results.len(), 2);
    let reqs = log.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    for req in &reqs {
        let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["category"], serde_json::json!("Tools"));
        assert!(
            body.get("request_id").is_none(),
            "这个端点不收锚，别塞一个内核不认的键：{}",
            req.body
        );
        assert!(body.get("requestId").is_none());
    }
}
