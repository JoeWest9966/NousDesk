#!/usr/bin/env bash
# 上游死链的自动验收（Desk#31 + 内核 #102/#100）：
# 真 nous-app（faux / 临时库）+ 两个真 git 仓（git daemon 供）+ 一个永远 404 的
# HTTP 上游（mock「仓库没了」）。0 通过；1 失败；77 跳过（没有 nous-app 二进制）。
#
# 验的是**协议层的四件事**（UI 那半看 `upstream.rs` 的单测 + 真桌面肉眼）：
#   1. 镜像还在 → refresh 撞 404 → overview 里 `dead:true, dead_reason:"repo-gone"`；
#   2. 死链但镜像在 → 已导入技能的 `states.remote` 是 `unknown`（不冒充 same），
#      候选 `tree` 照常能读（库存不受影响）；
#   3. 换地址 → check 一次 → 红线消失（健康记录清零）、旧镜像 purge 掉、refresh 用新地址成功；
#   4. 删订阅的顺序（先 purge → 写表 → 摘脚标）：技能正文还在、脚标没了。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NOUS_BIN="${NOUS_APP_BIN:-${CARGO_TARGET_DIR:-./target}/debug/nous-app}"
if [[ ! -x "$NOUS_BIN" ]]; then
  echo "SKIP: 没有 $NOUS_BIN（先用 NOUS_APP_BIN 指到内核产物）"
  exit 77
fi
command -v git-daemon >/dev/null 2>&1 || command -v git >/dev/null 2>&1 || {
  echo "SKIP: 没有 git"; exit 77; }

WORK="$(mktemp -d /tmp/upstream-dead.XXXXXX)"
SERVER_PID=""
DAEMON_PID=""
HTTP_PID=""
cleanup() {
  for pid in "$SERVER_PID" "$DAEMON_PID" "$HTTP_PID"; do
    [[ -n "$pid" ]] && { kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; }
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

FAILS=0
assert() {
  local ok="$1" label="$2" detail="${3:-}"
  if [[ "$ok" == "1" ]]; then
    echo "ASSERT OK $label | $detail"
  else
    echo "ASSERT FAIL $label | $detail"
    FAILS=$((FAILS + 1))
  fi
}

TOKEN="dead-probe-$(date +%s)-$$"
mkdir -p "$WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$WORK/home/.config/nous/token"
chmod 600 "$WORK/home/.config/nous/token"

# ── 两个真上游仓（含 SKILL.md 的目录才算一条候选）─────────────────
mk_repo() { # name skill
  local name="$1" skill="$2"
  local src="$WORK/src-$name"
  mkdir -p "$src/$skill"
  printf -- '---\nname: %s\ndescription: 探针技能\n---\n\n# %s\n' "$skill" "$skill" > "$src/$skill/SKILL.md"
  git -C "$src" init -q
  git -C "$src" config user.email probe@nous.local
  git -C "$src" config user.name probe
  git -C "$src" config commit.gpgsign false
  git -C "$src" add -A
  git -C "$src" commit -qm seed
  git -C "$src" branch -M main
  mkdir -p "$WORK/daemon" "$WORK/http"
  git clone -q --bare "$src" "$WORK/daemon/$name.git"
  git clone -q --bare "$src" "$WORK/http/$name.git"
}
mk_repo a alpha
mk_repo b beta

# 技能私库（sources.json / 导入的技能都住这里）——引擎写文件，git 只是仓片需要。
mkdir -p "$WORK/skills"
git -C "$WORK/skills" init -q
git -C "$WORK/skills" config user.email probe@nous.local
git -C "$WORK/skills" config user.name probe
git -C "$WORK/skills" config commit.gpgsign false

PORT=$(python3 - <<'PY'
import socket
s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()
PY
)
HTTP_PORT=$(python3 - <<'PY'
import socket
s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()
PY
)
git daemon --base-path="$WORK/daemon" --export-all --reuseaddr \
  --listen=127.0.0.1 --port="$PORT" > "$WORK/daemon.log" 2>&1 &
DAEMON_PID=$!
# 真的 git smart-http 服务：仓目录一删，git 拿到的是 404（不是「网络抖」）。
python3 - "$WORK/http" "$HTTP_PORT" > "$WORK/http.log" 2>&1 <<'PY' &
import http.server, os, subprocess, sys, urllib.parse
root, port = sys.argv[1], int(sys.argv[2])
class H(http.server.BaseHTTPRequestHandler):
    def run(self):
        parsed = urllib.parse.urlparse(self.path)
        repo = parsed.path.lstrip("/").split("/")[0]
        if not repo or not os.path.exists(os.path.join(root, repo)):
            self.send_error(404, "Not Found")
            return
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        env = dict(os.environ)
        env.update({
            "GIT_PROJECT_ROOT": root, "GIT_HTTP_EXPORT_ALL": "1",
            "REQUEST_METHOD": self.command, "PATH_INFO": parsed.path,
            "QUERY_STRING": parsed.query, "REMOTE_ADDR": self.client_address[0],
            "CONTENT_TYPE": self.headers.get("Content-Type", ""),
            "CONTENT_LENGTH": str(length), "GATEWAY_INTERFACE": "CGI/1.1",
        })
        p = subprocess.run(["git", "http-backend"], input=body, env=env, capture_output=True)
        head, _, payload = p.stdout.partition(b"\r\n\r\n")
        status, headers = 200, []
        for line in head.split(b"\r\n"):
            if line.lower().startswith(b"status:"):
                status = int(line.split(b":", 1)[1].strip().split()[0])
            elif line:
                headers.append(line.decode())
        self.send_response(status)
        for h in headers:
            k, _, v = h.partition(":")
            self.send_header(k, v.strip())
        self.end_headers()
        self.wfile.write(payload)
    do_GET = run
    do_POST = run
    def log_message(self, *a): pass
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
PY
HTTP_PID=$!


# `LC_ALL=C` 是判据的一部分：内核按 git 的错误文本分类 dead_reason，git 一本地化
# （「仓库 '…' 未找到」）就认不出 `not found`，于是判不死（坑.md 2026-12-04）。
HOME="$WORK/home" LANG=C LC_ALL=C NOUS_PROVIDER=faux NOUS_LISTEN=127.0.0.1:0 \
  NOUS_SKILLS="$WORK/skills" NOUS_DATA="$WORK/data" NOUS_DB="$WORK/nous.db" \
  NOUS_PLUGINS_DB="$WORK/nous-plugins.db" \
  "$NOUS_BIN" > "$WORK/server.out" 2> "$WORK/server.err" &
SERVER_PID=$!
ADDR=""
for _ in $(seq 1 200); do
  ADDR="$(sed -n 's/^listening on //p' "$WORK/server.out" | head -1)"
  [[ -n "$ADDR" ]] && break
  kill -0 "$SERVER_PID" 2>/dev/null || { echo "FAIL: nous-app 没起来"; cat "$WORK/server.err"; exit 1; }
  sleep 0.05
done
[[ -n "$ADDR" ]] || { echo "FAIL: 没等到 listening on"; cat "$WORK/server.err"; exit 1; }
API="http://$ADDR/v1"

# api METHOD PATH [JSON] → stdout 回包；状态码写 $WORK/last.status。
api() {
  local method="$1" path="$2" body="${3:-}"
  local args=(-s -o "$WORK/last.body" -w '%{http_code}' -X "$method" "$API$path"
              -H "Authorization: Bearer $TOKEN")
  [[ -n "$body" ]] && args+=(-H 'content-type: application/json' -d "$body")
  curl "${args[@]}" > "$WORK/last.status"
  cat "$WORK/last.body"
}
status() { cat "$WORK/last.status"; }
jget() { python3 -c 'import json,sys; d=json.load(open(sys.argv[1]));
for k in sys.argv[2].split("."):
    if k: d = d[int(k)] if k.lstrip("-").isdigit() else d[k]
print(d)' "$WORK/last.body" "$1" 2>/dev/null || true; }

GIT_A="http://127.0.0.1:$HTTP_PORT/a.git"
GIT_B="git://127.0.0.1:$PORT/b.git"

# 两个上游服务都是后台起的：等到真能应答再开测，别把启动竞态当成「仓库没了」。
for _ in $(seq 1 200); do
  code="$(curl -s -o /dev/null -w '%{http_code}' "$GIT_A/info/refs?service=git-upload-pack")"
  [[ "$code" == 200 ]] && break
  sleep 0.05
done
[[ "$code" == 200 ]] || { echo "FAIL: git smart-http 没起来（$code）"; cat "$WORK/http.log"; exit 1; }
for _ in $(seq 1 200); do
  git ls-remote "$GIT_B" >/dev/null 2>&1 && break
  sleep 0.05
done
git ls-remote "$GIT_B" >/dev/null 2>&1 || { echo "FAIL: git daemon 没起来"; cat "$WORK/daemon.log"; exit 1; }

echo "── 1. 订 a → refresh 成功（镜像 ready，先让库里有东西）"
api POST /repos/skills/sources "{\"sources\":[{\"name\":\"a\",\"url\":\"$GIT_A\",\"branch\":\"main\"}]}" >/dev/null
assert "$([[ "$(status)" == 200 ]] && echo 1 || echo 0)" sources.write "$(status)"
api POST /repos/skills/upstream/refresh '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" == 200 && -d "$WORK/data/upstream/a/.git" ]] && echo 1 || echo 0)" refresh.first "$(status)"
api GET /repos/skills/upstream >/dev/null
assert "$([[ "$(jget 'sources.0.mirror')" == "ready" ]] && echo 1 || echo 0)" overview.mirror-ready "$(jget 'sources.0.mirror')"

echo "── 2. 导入一条技能（删除时它变自建；死链时 states 要报 unknown）"
api POST /repos/skills/upstream/adopt '{"name":"a","path":"alpha"}' >/dev/null
assert "$([[ "$(status)" == 200 && -f "$WORK/skills/alpha/nous.json" ]] && echo 1 || echo 0)" adopt.alpha "$(status)"
api POST /repos/skills/upstream/check '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" == 200 ]] && echo 1 || echo 0)" check.first "$(status)"

echo "── 3. 仓库从上游消失（HTTP 404）→ refresh 一次死"
rm -rf "$WORK/http/a.git"
api POST /repos/skills/upstream/refresh '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" != 200 ]] && echo 1 || echo 0)" refresh.404-fails "$(status)"
api GET /repos/skills/upstream >/dev/null
assert "$([[ "$(jget 'sources.0.dead')" == "True" ]] && echo 1 || echo 0)" dead.true "$(jget 'sources.0.dead')"
assert "$([[ "$(jget 'sources.0.dead_reason')" == "repo-gone" ]] && echo 1 || echo 0)" dead.reason.repo-gone "$(jget 'sources.0.dead_reason')"
assert "$([[ "$(jget 'sources.0.mirror')" == "ready" ]] && echo 1 || echo 0)" dead.mirror-ready "$(jget 'sources.0.mirror')"

echo "── 4. 死的是远端，不是库存：tree 照常、states 报 unknown"
api GET "/repos/skills/upstream/tree?name=a&path=" >/dev/null
assert "$([[ "$(status)" == 200 ]] && echo 1 || echo 0)" dead.tree.readable "$(status)"
api GET /repos/skills/upstream/states >/dev/null
assert "$([[ "$(jget 'skills.0.remote')" == "unknown" ]] && echo 1 || echo 0)" dead.states.unknown "$(jget 'skills.0.remote')"

echo "── 5. 换地址 → check 通了红线消失 → purge 旧镜像 → refresh 用新地址成功"
api POST /repos/skills/sources "{\"sources\":[{\"name\":\"a\",\"url\":\"$GIT_B\",\"branch\":\"main\"}]}" >/dev/null
api POST /repos/skills/upstream/check '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" == 200 ]] && echo 1 || echo 0)" change-url.check-ok "$(status)"
api GET /repos/skills/upstream >/dev/null
assert "$([[ "$(jget 'sources.0.dead')" == "False" ]] && echo 1 || echo 0)" change-url.red-gone "$(jget 'sources.0.dead')"
api POST /repos/skills/upstream/purge '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" == 200 && "$(jget 'removed')" == "True" ]] && echo 1 || echo 0)" purge.old-mirror "$(jget 'removed')"
api POST /repos/skills/upstream/refresh '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" == 200 ]] && echo 1 || echo 0)" refresh.new-url "$(status)"
api GET /repos/skills/upstream >/dev/null
assert "$([[ "$(jget 'sources.0.dead')" == "False" && "$(jget 'sources.0.mirror')" == "ready" ]] && echo 1 || echo 0)" new-url.healthy "$(jget 'sources.0.dead')/$(jget 'sources.0.mirror')"

echo "── 6. 删订阅的顺序：先 purge（源还在表里才删得掉）→ 写表 → 摘脚标"
api POST /repos/skills/upstream/purge '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" == 200 && "$(jget 'removed')" == "True" ]] && echo 1 || echo 0)" delete.purge "$(jget 'removed')"
api POST /repos/skills/upstream/purge '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" == 200 && "$(jget 'removed')" == "False" ]] && echo 1 || echo 0)" purge.idempotent "$(jget 'removed')"
assert "$([[ ! -d "$WORK/data/upstream/a" ]] && echo 1 || echo 0)" purge.mirror-gone "$WORK/data/upstream/a"
api POST /repos/skills/sources '{"sources":[]}' >/dev/null
assert "$([[ "$(status)" == 200 ]] && echo 1 || echo 0)" delete.write-table "$(status)"
api POST /repos/skills/upstream/purge '{"name":"a"}' >/dev/null
assert "$([[ "$(status)" == 404 ]] && echo 1 || echo 0)" purge.missing-source-404 "$(status)"
# 摘脚标（Desk 用 GET/PUT file 做；这里按同一套端点验一遍）。
api GET "/skills/file?name=alpha&path=nous.json" >/dev/null
ETAG="$(jget 'etag')"
python3 - "$WORK/last.body" "$WORK/nous.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
d["text"] = json.dumps({k: v for k, v in json.loads(d["text"]).items() if k != "upstream"})
json.dump(d, open(sys.argv[2], "w"))
PY
TEXT="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(json.dumps(d["text"]))' "$WORK/nous.json")"
api PUT /skills/file "{\"name\":\"alpha\",\"path\":\"nous.json\",\"text\":$TEXT,\"base\":\"$ETAG\"}" >/dev/null
assert "$([[ "$(status)" == 200 ]] && echo 1 || echo 0)" delete.strip-foot "$(status)"
assert "$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(0 if "upstream" in d else 1)' "$WORK/skills/alpha/nous.json")" delete.foot-gone "$(cat "$WORK/skills/alpha/nous.json")"
assert "$([[ -f "$WORK/skills/alpha/SKILL.md" ]] && echo 1 || echo 0)" delete.body-kept "$WORK/skills/alpha/SKILL.md"

echo "── 结果"
if [[ "$FAILS" -ne 0 ]]; then
  echo "FAIL: $FAILS 条断言红了"
  exit 1
fi
echo "DONE"