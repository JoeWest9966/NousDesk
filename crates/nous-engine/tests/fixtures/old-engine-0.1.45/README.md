# 旧引擎真产物夹具：`nous-app 0.1.45`（contract 1）

Desk #91 矩阵 19「三向兼容矩阵」的**旧引擎那一格**。不是手写的「大概形状」，
是 `/opt/nd65bin/nous-app`（2026-11-30 构建）现抓的字节。

| 文件 | 是什么 | sha256 |
| --- | --- | --- |
| `capabilities.json` | `GET /v1/capabilities` 原始回包（未重排、未美化） | `caddba2c88bbba285daa0d768f7f9b4e5a85c4c1ad4bb0d78114132bbfa3968b` |
| `frames.ndjson` | 一条真 SSE 流按到达顺序的 `data:` 载荷（每行一帧，未重新序列化） | `9d7380efd85b8c897791921129dbe2bbf524cf82826b691d009187ffaf16145b` |

## 产物

```
nous-app 0.1.45 (build 07a93784, x86_64-unknown-linux-gnu)
GET /v1/device → node 0.1.45 / build 07a93784 / provider faux
contract = 1        agent 块 = 没有        modules = 16 条（全 enabled）
resources 键 = 没有（没有 POST /v1/resources，实测 404）
```

`frames.ndjson` 是同一会话（id 31）的 4 帧：`snapshot`（3 条 entry，新的在前）→
`message_start`（user）→ `entry_appended`（`pi.user` 原始 record）→ `submission`
（`{status:"unanswered", reason:"model_error"}`）。**四帧都没有信封**（没有
`sessionId` / `seq`）—— 那正是这一格要验的东西。

## 怎么重抓

```bash
mkdir -p /tmp/old/home/.config/nous && printf 'tok\n' > /tmp/old/home/.config/nous/token
HOME=/tmp/old/home NOUS_PROVIDER=faux NOUS_LISTEN=127.0.0.1:0 NOUS_DB=/tmp/old/nous.db \
  /opt/nd65bin/nous-app            # stdout 第一行 `listening on <addr>`
curl -s -H 'Authorization: Bearer tok' http://<addr>/v1/capabilities > capabilities.json
# 订阅在前、发消息在后，否则会漏掉 message_start / entry_appended：
( sleep 0.5; curl -s -H 'Authorization: Bearer tok' -H 'content-type: application/json' \
    -X POST http://<addr>/v1/sessions/<id>/messages -d '{"content":"…","requestId":"…"}' >/dev/null ) &
curl -sN -H 'Authorization: Bearer tok' http://<addr>/v1/sessions/<id>/events | head -20
```

`frames.ndjson` 里只留 `data: ` 后面那段 JSON，**不要用 jq 重排**（重排之后
「逐字节」这句话就没法说了）。

## 谁在读

- `crates/nousdesk/src/compat_tests.rs`：契约横幅、十项 agent 门全灰且理由非空、
  页面级门表、端点级灰理由、**没有信封的帧照样进得来**（这条曾经是 bug：
  `Live::ingest_frame` 把「没信封」当成「不是这条会话」，旧引擎一帧都进不来）。
