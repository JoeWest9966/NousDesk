//! Desk#67：发布历史 / 一键回滚的**请求面**（faux 引擎，不建窗口）。
//!
//! 断言的是客户端真会打的那两条，以及四种回包各自怎么落地：
//! - 干净回滚：`GET /v1/repos/extend/history` → `POST /v1/repos/extend/rollback`
//!   （body 只有 `{name, hash}`，**没有 requestId**：checkout 天然幂等）；
//! - 有草稿：确认层那条路读 `GET /v1/repos/extend/pending` 的 `paths[]`，
//!   两条路径原样点名（`M <ext>/index.js`），不丢不合并；
//! - 404 `该版本不存在` / 409 `正在发布`：回包原文透出，不许当成功。
//!
//! GPUI 没有 headless 元素树 —— 这里验状态机与请求，像素由真机那一眼兜。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nous_engine::{EngineClient, EngineError, RepoPending};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 假引擎的回包表：`(method, path)` → `(status, body)`。
type Fixture = Vec<((&'static str, &'static str), (u16, String))>;

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    auth: Option<String>,
    body: String,
}

/// 假引擎：每个连接一次往返，按 `(method, path)` 查固定回包（path 不含 query）。
/// 收请求原样存起来 —— 每个用例都断言 Bearer（`坑.md` 100：漏 token 就是 401）。
async fn fake_engine(responses: Fixture) -> (String, Arc<Mutex<Vec<Recorded>>>) {
    let table: HashMap<(&'static str, &'static str), (u16, String)> =
        responses.into_iter().collect();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut header_end = None;
            while let Ok(n) = sock.read(&mut tmp).await {
                if n == 0 {
                    break;
                }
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
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let first = head.lines().next().unwrap_or("");
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let raw_path = parts.next().unwrap_or("").to_string();
            // 查表只看路径（query 在拼装那侧另有断言）。
            let path_only = raw_path.split('?').next().unwrap_or("").to_string();
            let (status, body) = table
                .iter()
                .find(|((m, p), _)| *m == method && *p == path_only)
                .map(|(_, v)| v.clone())
                .unwrap_or((404, r#"{"error":"no fixture"}"#.to_string()));
            let auth = head.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("authorization")
                    .then(|| v.trim().to_string())
            });
            let response = format!(
                "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.flush().await;
            sink.lock().unwrap().push(Recorded {
                method,
                path: raw_path,
                auth,
                body: String::from_utf8_lossy(&buf[header_end..header_end + len]).to_string(),
            });
        }
    });
    (format!("http://127.0.0.1:{port}/"), seen)
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

const HISTORY: &str = r#"{"items":[
  {"hash":"aaaaaaa1111111","at":"2026-12-05T09:14:00+08:00","actor":"JoeWest",
   "message":"tool-journal: 追加模式写日志","version":"v1.2.0"},
  {"hash":"bbbbbbb2222222","at":"2026-11-28T21:40:00+08:00","actor":"JoeWest",
   "message":"修：盘满时不再静默丢行","version":"v1.1.0"}
]}"#;

/// 干净态：这个扩展**没有** unit（盘上跟已发布一致）。
const PENDING_CLEAN: &str = r#"{"units":[
  {"name":"artifacts","state":"untracked","aheadCommits":0,"paths":["artifacts/"]}
]}"#;

/// 有草稿：两条路径（demo 的「2 处改动」那一档）。
const PENDING: &str = r#"{"units":[
  {"name":"tool-journal","state":"tracked","aheadCommits":0,
   "paths":["tool-journal/index.js","tool-journal/nous.json"]},
  {"name":"artifacts","state":"untracked","aheadCommits":0,"paths":["artifacts/"]}
]}"#;

#[allow(clippy::type_complexity)]
fn fixture() -> Fixture {
    vec![
        (("GET", "/v1/repos/extend/history"), (200, HISTORY.to_string())),
        (("GET", "/v1/repos/extend/pending"), (200, PENDING_CLEAN.to_string())),
        (
            ("POST", "/v1/repos/extend/rollback"),
            (
                200,
                r#"{"name":"tool-journal","hash":"bbbbbbb2222222","head":"bbbbbbb",
                    "filesChanged":["tool-journal/index.js","tool-journal/nous.json"]}"#
                    .to_string(),
            ),
        ),
    ]
}

#[tokio::test]
async fn clean_rollback_reads_history_then_posts_name_and_hash() {
    let (base, seen) = fake_engine(fixture()).await;
    let engine = client(&base);

    // ① 进详情：拉一次历史（详情段 + 整页共用这一份）。
    let history = engine.repo_history("extend", "tool-journal", 50).await.unwrap();
    assert_eq!(history.items.len(), 2);
    assert_eq!(history.items[0].label(), "v1.2.0");
    // ② 干净态：`pending` 里这个扩展没有 unit → 确认层按绿按钮画。
    let pending: RepoPending = engine.repo_pending("extend").await.unwrap();
    let draft: Vec<String> = pending
        .units
        .iter()
        .filter(|u| u.name == "tool-journal")
        .flat_map(|u| u.paths.iter().cloned())
        .collect();
    assert!(draft.is_empty(), "干净态不该点名任何草稿：{draft:?}");
    // ③ 点「回到这版」。
    let out = engine
        .rollback("extend", "tool-journal", &history.items[1].hash)
        .await
        .unwrap();
    assert_eq!(out.name, "tool-journal");
    assert_eq!(out.files_changed.len(), 2);

    let reqs = seen.lock().unwrap().clone();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0].path, "/v1/repos/extend/history?name=tool-journal&limit=50");
    assert_eq!(reqs[1].path, "/v1/repos/extend/pending");
    assert_eq!(reqs[2].method, "POST");
    assert_eq!(reqs[2].path, "/v1/repos/extend/rollback");
    for req in &reqs {
        assert_eq!(
            req.auth.as_deref(),
            Some("Bearer t0ken"),
            "{} {} 漏了 Authorization（坑.md 100）",
            req.method,
            req.path
        );
    }
    let sent: serde_json::Value = serde_json::from_str(&reqs[2].body).unwrap();
    assert_eq!(sent["name"], "tool-journal");
    assert_eq!(sent["hash"], "bbbbbbb2222222");
    assert!(sent.get("requestId").is_none(), "回滚天然幂等，不带 requestId：{sent}");
}

#[tokio::test]
async fn draft_paths_are_named_one_by_one_from_pending() {
    // 有草稿那条路：确认层红框点名 `repo_pending` 的 paths[]，逐条、不合并、不丢。
    let mut f = fixture();
    f.retain(|((m, p), _)| !(*m == "GET" && *p == "/v1/repos/extend/pending"));
    f.push((("GET", "/v1/repos/extend/pending"), (200, PENDING.to_string())));
    let (base, seen) = fake_engine(f).await;
    let engine = client(&base);
    let pending = engine.repo_pending("extend").await.unwrap();
    let draft: Vec<String> = pending
        .units
        .iter()
        .filter(|u| u.name == "tool-journal")
        .flat_map(|u| u.paths.iter().cloned())
        .collect();
    assert_eq!(
        draft,
        vec![
            "tool-journal/index.js".to_string(),
            "tool-journal/nous.json".to_string()
        ],
        "两条路径都要点名（`M <ext>/index.js` 那种）"
    );
    // 仓级簿记（artifacts/）不该被这条回滚吓到。
    assert!(!draft.iter().any(|p| p.starts_with("artifacts")));
    // 有草稿也照样能回滚 —— 只是按钮变红（判定在 ext_history 的纯函数里）。
    let out = engine
        .rollback("extend", "tool-journal", "bbbbbbb2222222")
        .await
        .unwrap();
    assert_eq!(out.files_changed.len(), 2);
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn unknown_version_is_a_404_with_the_engine_text() {
    let (base, seen) = fake_engine(vec![
        (("GET", "/v1/repos/extend/history"), (200, HISTORY.to_string())),
        (
            ("POST", "/v1/repos/extend/rollback"),
            (404, r#"{"error":"该版本不存在：deadbee"}"#.to_string()),
        ),
    ])
    .await;
    let err = client(&base)
        .rollback("extend", "tool-journal", "deadbee")
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert_eq!(message, "该版本不存在：deadbee", "回包原文不许改写");
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
    assert_eq!(seen.lock().unwrap()[0].path, "/v1/repos/extend/rollback");
}

#[tokio::test]
async fn publishing_in_flight_is_a_409_with_the_engine_text() {
    let (base, _seen) = fake_engine(vec![(
        ("POST", "/v1/repos/extend/rollback"),
        (409, r#"{"error":"正在发布：tool-journal","stage":"lock"}"#.to_string()),
    )])
    .await;
    let err = client(&base)
        .rollback("extend", "tool-journal", "bbbbbbb2222222")
        .await
        .unwrap_err();
    match err {
        EngineError::Engine { status, message, body } => {
            assert_eq!(status, 409);
            assert_eq!(message, "正在发布：tool-journal");
            // 409 的整份回包（含 stage）也留着：确认层下面那句红字只取 `error`。
            assert!(body.unwrap_or_default().contains("lock"));
        }
        other => panic!("409 应该报 Engine，得到 {other:?}"),
    }
}

#[tokio::test]
async fn history_404_is_an_error_not_an_empty_list() {
    // 404 不许当空历史：界面会写「这个目录还没有提交」，而真相是这条扩展不在私库里。
    let (base, _seen) = fake_engine(vec![(
        ("GET", "/v1/repos/extend/history"),
        (404, r#"{"error":"该扩展不在私库里：gone"}"#.to_string()),
    )])
    .await;
    let err = client(&base).repo_history("extend", "gone", 50).await.unwrap_err();
    match err {
        EngineError::Engine { status, message, .. } => {
            assert_eq!(status, 404);
            assert!(message.contains("gone"));
        }
        other => panic!("404 应该报 Engine，得到 {other:?}"),
    }
}
