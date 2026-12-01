//! Desk#70 全文搜索的**请求面**：真发一次拉取，断言打到的是哪些路径、带没带 token。
//!
//! 纯逻辑（词法 / 命中行 / 混排 / 空态）在 `src/ext_search_tests.rs`；这里只验两件
//! 集成测试才看得见的事：
//!
//! 1. 首次搜索确实用**既有端点**（`GET /v1/{kind}/files` + `/file`）把正文拉回来，
//!    且每条都带 `Authorization`（`坑.md` 100：漏 token 就是 401）；
//! 2. 缓存拉齐之后**一个请求都不再发**（etag 命中的意思就是「不重拉」）。
//!
//! 假引擎是本机 `TcpListener`，按 `(method, path含query)` 回固定 JSON，绝不连真机、
//! 绝不读 `~/.config/nousdesk/token`。零新端点：本文件里出现的路径全部是既有那两个。
//!
//! 为什么用 `#[path]` 而不是 `include!`：`nousdesk` 是 **bin crate**（没有 lib），
//! 每个 `tests/*.rs` 会各自被当成独立 crate 编译、拿不到 `crate::ext_search`。
//! `#[path]` 把 `src/ext_search.rs` 当一个模块编译进来 —— 跟 `nousdesk` 自己编的是
//! **同一个文件**，不是复制一份逻辑。

// `allow(dead_code)`：这个测试目标只用得上模块的一部分（UI 侧的 `merge_rows` /
// `empty_text` / `highlight` 在 `src/ext_search_tests.rs` 里测），其余方法在这里是死的。
#[path = "../src/ext_search.rs"]
#[allow(dead_code)]
mod ext_search;

use std::collections::HashMap;
use std::time::Duration;

use ext_search::{BodyIndex, pull_bodies, tokens, unit_hits};
use nous_engine::EngineClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

/// 请求记录：方法 + 路径（含 query）+ 认证头。
#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    auth: Option<String>,
}

async fn fake_engine(
    responses: HashMap<(&'static str, &'static str), (u16, String)>,
    tx: UnboundedSender<Recorded>,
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
            let path = parts.next().unwrap_or("").to_string();
            let (status, body) = responses
                .iter()
                .find(|((m, p), _)| *m == method && *p == path)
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
            let _ = tx.send(Recorded { method, path, auth });
        }
    });
    format!("http://127.0.0.1:{port}/")
}

fn client(base: &str) -> EngineClient {
    EngineClient::with_token(base, Duration::from_secs(3), Some("t0ken")).unwrap()
}

/// 一条扩展的文件面：`files` 列两个文件，`file` 各回一段正文 + etag。
fn ext_fixture() -> HashMap<(&'static str, &'static str), (u16, String)> {
    HashMap::from([
        (
            ("GET", "/v1/extensions/files?name=tool-journal"),
            (
                200,
                r#"{"name":"tool-journal","files":[{"path":"index.js","size":120},{"path":"nous.json","size":40}]}"#
                    .to_string(),
            ),
        ),
        (
            ("GET", "/v1/extensions/file?name=tool-journal&path=index.js"),
            (
                200,
                r#"{"name":"tool-journal","path":"index.js","text":"// 上次写的正则\nconst RE = /^ok$/i;\n// 盘满，跳过这一行\n","etag":"sha-index"}"#
                    .to_string(),
            ),
        ),
        (
            ("GET", "/v1/extensions/file?name=tool-journal&path=nous.json"),
            (
                200,
                r#"{"name":"tool-journal","path":"nous.json","text":"{\"name\":\"tool-journal\"}","etag":"sha-nous"}"#
                    .to_string(),
            ),
        ),
    ])
}

fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Recorded>) -> Vec<Recorded> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

#[tokio::test]
async fn 首次搜索用既有端点把正文拉回来并记下etag() {
    let (tx, mut rx) = unbounded_channel();
    let base = fake_engine(ext_fixture(), tx).await;
    let engine = client(&base);

    let names = vec!["tool-journal".to_string()];
    let mut index = BodyIndex::default();
    assert!(index.needs_pull(&names), "第一次输入：缓存还没拉齐");

    let generation = index.begin_pull(names.len());
    assert_eq!(index.progress_text().as_deref(), Some("读正文… 0/1"));

    let mut done = 0usize;
    pull_bodies(&engine, "extensions", &names, |name, body| {
        done += 1;
        assert_eq!(name, "tool-journal");
        index.put(name.to_string(), body.expect("files + file 都该成功"));
        index.progress(generation, done);
    })
    .await;
    index.end_pull();

    assert_eq!(index.progress_text(), None, "拉齐后进度条消失");
    assert!(!index.needs_pull(&names), "拉齐后输入即搜，不再发请求");

    let body = index.cached("tool-journal").expect("正文进了缓存");
    assert_eq!(body.files["index.js"].etag, "sha-index", "etag 就是缓存锚");
    assert_eq!(body.files["nous.json"].etag, "sha-nous");
    assert_eq!(body.files.len(), 2);

    // 命中计算吃的是这份缓存：两个词都在同一行才中。
    let hits = unit_hits(body, &tokens("盘满 跳过"));
    assert_eq!(hits.total(), 1);
    assert_eq!(hits.first().map(|(p, h)| (p, h.line)), Some(("index.js", 3)));
    // 清单垫后：预览不该是 nous.json。
    let re = unit_hits(body, &tokens("正则"));
    assert_eq!(re.first().map(|(p, _)| p), Some("index.js"));

    // 请求面：只打既有端点，每条都带 token。
    let reqs = drain(&mut rx);
    assert_eq!(reqs.len(), 3, "1 次 files + 2 次 file：{reqs:?}");
    for req in &reqs {
        assert_eq!(req.method, "GET");
        assert!(
            req.path.starts_with("/v1/extensions/files?")
                || req.path.starts_with("/v1/extensions/file?"),
            "只许既有端点，实际打到 {}",
            req.path
        );
        assert_eq!(
            req.auth.as_deref(),
            Some("Bearer t0ken"),
            "{} 漏了 Authorization（坑.md 100）",
            req.path
        );
    }
}

#[tokio::test]
async fn etag缓存命中时一个请求都不发() {
    let (tx, mut rx) = unbounded_channel();
    let base = fake_engine(ext_fixture(), tx).await;
    let engine = client(&base);

    let names = vec!["tool-journal".to_string()];
    let mut index = BodyIndex::default();
    pull_bodies(&engine, "extensions", &names, |name, body| {
        index.put(name.to_string(), body.expect("第一次该成功"))
    })
    .await;
    let first = drain(&mut rx);
    assert_eq!(first.len(), 3);

    // 第二次输入：可见清单没变 → 不缺任何一条 → 不再发请求（也不该再起一趟拉取）。
    assert!(index.missing(&names).is_empty());
    assert!(!index.needs_pull(&names));
    pull_bodies(&engine, "extensions", &index.missing(&names), |name, body| {
        index.put(name.to_string(), body.expect("不该被调用"))
    })
    .await;
    assert!(drain(&mut rx).is_empty(), "缓存命中就该零请求");
}

#[tokio::test]
async fn 拉不到的一条记下来不再反复问() {
    let (tx, mut rx) = unbounded_channel();
    // 只有 `ok` 这条有正文；`gone` 一律 404。
    let mut fixture = ext_fixture();
    fixture.insert(
        ("GET", "/v1/extensions/files?name=ok"),
        (200, r#"{"name":"ok","files":[{"path":"index.js","size":3}]}"#.to_string()),
    );
    fixture.insert(
        ("GET", "/v1/extensions/file?name=ok&path=index.js"),
        (
            200,
            r#"{"name":"ok","path":"index.js","text":"正则","etag":"sha-ok"}"#.to_string(),
        ),
    );
    let base = fake_engine(fixture, tx).await;
    let engine = client(&base);

    let names = vec!["ok".to_string(), "gone".to_string()];
    let mut index = BodyIndex::default();
    pull_bodies(&engine, "extensions", &names, |name, body| match body {
        Some(b) => index.put(name.to_string(), b),
        None => index.mark_failed(name),
    })
    .await;

    assert!(index.cached("ok").is_some());
    assert!(index.cached("gone").is_none(), "拉不到不写成「没有正文」");
    assert!(index.missing(&names).is_empty(), "404 的那条不再算「缺」");
    assert!(!index.needs_pull(&names), "不反复重问同一个 404");
    // 空态那句「扫过 N 条」只数真读到正文的。
    assert_eq!(index.scanned(), 1);

    let reqs = drain(&mut rx);
    assert!(
        reqs.iter().any(|r| r.path == "/v1/extensions/files?name=gone"),
        "至少问过一次：{reqs:?}"
    );
    for req in &reqs {
        assert_eq!(req.auth.as_deref(), Some("Bearer t0ken"), "{}", req.path);
    }
}
