#!/usr/bin/env python3
"""假引擎（其实是转发代理 + 一条「静默」开关）：受控验证 60 秒读流上限。

用途（一次性验收，`验证.md` 2026-12-06 第 5 项）：
  1. 转发 Desk 的全部请求到真引擎（协议一字不改）；
  2. 用户在 Desk 里发一句话之后，**把这条 SSE 流掐哑**（不再转发任何帧，连接保持）；
  3. Desk 应当在 60 秒后自己判定「这一轮在等数据却没有帧」→ 主动断开 → 重连；
  4. 重连（第 2 条流）照常转发：新订阅必带 snapshot，回复从历史里画出来。

跑：python3 scripts/fake-silent-engine.py [监听端口] [上游] [静默秒数]
"""

import http.server
import os
import select
import sys
import time
import urllib.error
import urllib.request

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 4799
UPSTREAM = sys.argv[2] if len(sys.argv) > 2 else "http://192.168.1.7:4789"
# 静默多久：要比客户端的「等数据 60 秒」上限长，留 15 秒余量
MUTE_SECS = float(sys.argv[3]) if len(sys.argv) > 3 else 90.0
LOG_PATH = os.environ.get("FAKE_LOG", "/tmp/fake-silent-engine.log")

_log = open(LOG_PATH, "a", buffering=1)


def log(msg):
    now = time.time()
    stamp = time.strftime("%H:%M:%S", time.localtime(now))
    _log.write(f"{stamp}.{int(now * 1000) % 1000:03d} {msg}\n")


# 这条假引擎的状态：发了第几次消息 / 哪条流被掐哑 / 掐哑那轮结束没有
state = {"posts": 0, "muted": None, "mute_done": False, "events": 0}


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):  # 不要默认那行噪音
        pass

    # ── 把请求原样转发给真引擎 ──────────────────────────────
    def proxy(self):
        length = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(length) if length else None
        drop = {
            "host",
            "connection",
            "content-length",
            "accept-encoding",
            "transfer-encoding",
        }
        headers = {k: v for k, v in self.headers.items() if k.lower() not in drop}
        req = urllib.request.Request(
            UPSTREAM + self.path, data=body, method=self.command, headers=headers
        )
        try:
            with urllib.request.urlopen(req, timeout=30) as up:
                status = up.status
                data = up.read()
                ctype = up.headers.get("content-type", "application/json")
        except urllib.error.HTTPError as e:
            status = e.code
            data = e.read()
            ctype = e.headers.get("content-type", "application/json")
        if self.command == "POST" and self.path.endswith("/messages"):
            state["posts"] += 1
            log(f"POST {self.path} → {status}（第 {state['posts']} 次发送：从现在起掐哑这条流）")
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
        self.wfile.flush()

    def do_GET(self):
        if self.path.endswith("/events"):
            return self.events()
        return self.proxy()

    def do_POST(self):
        return self.proxy()

    def do_PUT(self):
        return self.proxy()

    def do_PATCH(self):
        return self.proxy()

    def do_DELETE(self):
        return self.proxy()

    # ── SSE：先转发，等到「已发消息」就把这条流掐哑 ──────────
    def events(self):
        state["events"] += 1
        n = state["events"]
        log(f"conn#{n} {self.path} 连上")
        req = urllib.request.Request(
            UPSTREAM + self.path,
            headers={
                "Authorization": self.headers.get("Authorization", ""),
                "Accept": "text/event-stream",
                "Cache-Control": "no-cache",
            },
        )
        try:
            up = urllib.request.urlopen(req, timeout=180)
        except Exception as e:  # 上游连不上：直接 502，别让 Desk 猜
            log(f"conn#{n} 上游连不上：{e}")
            self.send_response(502)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.flush()
        forwarded = 0
        muted_at = None
        while True:
            line = up.readline()
            if not line:
                log(f"conn#{n} 上游关流（已转发 {forwarded} 帧）")
                break
            # 掐哑判定：用户已经发过消息，而且这条流是第一条看见的
            if (
                state["posts"] > 0
                and state["muted"] is None
                and not state["mute_done"]
                and state["muted"] is not n
            ):
                state["muted"] = n
                muted_at = time.monotonic()
                log(f"conn#{n} 掐哑开始（已转发 {forwarded} 帧，之后一个字节都不给）")
                # 静默：不再转发，也不再读上游；只等客户端自己超时断开
                while time.monotonic() - muted_at < MUTE_SECS:
                    ready, _, _ = select.select([self.connection], [], [], 0.5)
                    if not ready:
                        continue
                    try:
                        peek = self.connection.recv(1, 0x2)  # MSG_PEEK
                    except OSError:
                        peek = b""
                    if not peek:
                        log(
                            f"conn#{n} 客户端自己断开（静默 {time.monotonic() - muted_at:.1f}s）"
                            "—— 这就是 60 秒读流上限干的"
                        )
                        state["mute_done"] = True
                        self.close_connection = True
                        return
                log(f"conn#{n} 静默期满 {MUTE_SECS:.0f}s 客户端还没断（异常）")
                state["mute_done"] = True
                break
            try:
                self.wfile.write(line)
                self.wfile.flush()
            except OSError:
                log(f"conn#{n} 客户端写失败（已转发 {forwarded} 帧）：退场")
                return
            if line.startswith(b"data:"):
                forwarded += 1
        self.close_connection = True


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True


if __name__ == "__main__":
    log(f"=== 假引擎启动：:{PORT} → {UPSTREAM}（静默 {MUTE_SECS:.0f}s）")
    Server(("127.0.0.1", PORT), Handler).serve_forever()
