#!/usr/bin/env bash
# 上游（Skill_Github）的真仓验收：拿一个**真** GitHub 仓走完整套协议。
#
# 判据（README / decisions.md 的口径，逐条一个断言）：
#   1. preview 能数出「几条含 SKILL.md 的目录」，且**不写 sources.json、不留镜像**
#   2. 订阅写进 sources.json（技能仓根，是内容）
#   3. refresh 拉下镜像（只检出含 SKILL.md 的目录），tree 能列出来
#   4. 首拉写基线（version），check 报告远端 HEAD
#   5. adopt 落成一条普通技能目录，nous.json 里带 upstream 脚标
#   6. GET /v1/skills 的 skills[] 带 upstream 字段（列表行不为一颗 chip 再打一次盘）
#   7. files 给出逐文件 same/diff/missing
#   8. sync 把认的版本推到远端 HEAD，newer 归零
#   9. states 是**逐条**口径：导 1 条就只有 1 行（不是按源算 39 条）
#  10. 本地改一个字 → 那条的 local 变 drift
#
# 用法： scripts/check-upstream.sh [repo-url]
#   默认 https://github.com/mattpocock/skills
# 环境：
#   NOUS_APP_BIN   nous-app 产物（默认 ./target/debug/nous-app）
#   UPSTREAM_REPO  同上（默认 mattpocock/skills 的 https 地址）
#   SKIP=1         只打印判据、不跑（不算通过）
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NOUS_BIN="${NOUS_APP_BIN:-${CARGO_TARGET_DIR:-./target}/debug/nous-app}"
URL="${1:-${UPSTREAM_REPO:-https://github.com/mattpocock/skills}}"

if [[ "${SKIP:-0}" == "1" ]]; then
  echo "SKIP: 按 SKIP=1 跳过（这不是通过）"
  exit 0
fi
if [[ ! -x "$NOUS_BIN" ]]; then
  echo "SKIP: 没有 $NOUS_BIN（先在 Nous 仓 cargo build -p nous-server --bin nous-app）"
  exit 77
fi

WORK="$(mktemp -d /tmp/upstream-check.XXXXXX)"
SERVER_PID=""
cleanup() {
  [[ -n "$SERVER_PID" ]] && kill "$SERVER_PID" 2>/dev/null || true
  [[ -n "$SERVER_PID" ]] && wait "$SERVER_PID" 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

TOKEN="up-token-$(date +%s)-$$"
# 内核的监听地址环境变量就叫 `NOUS_LISTEN`（不是 PORT / BIND）。端口写 0 = 内核自己挑，
# 实际地址打在 stdout 的 `listening on` 那行 —— 这里固定一个不常用的端口，别去抢 4789。
LISTEN="${UPSTREAM_LISTEN:-127.0.0.1:4799}"
mkdir -p "$WORK/home/.config/nous" "$WORK/skills" "$WORK/data"
printf '%s\n' "$TOKEN" > "$WORK/home/.config/nous/token"
chmod 600 "$WORK/home/.config/nous/token"

# 技能私库要是个 git 仓（adopt 落的目录随后要能提交；引擎不自己 init）。
git -C "$WORK/skills" init -q
git -C "$WORK/skills" config user.email t@e
git -C "$WORK/skills" config user.name T
git -C "$WORK/skills" -c commit.gpgsign=false commit -q --allow-empty -m init || true

HOME="$WORK/home" NOUS_SKILLS="$WORK/skills" NOUS_DATA="$WORK/data" \
  NOUS_LISTEN="$LISTEN" \
  "$NOUS_BIN" > "$WORK/engine.log" 2>&1 &
SERVER_PID=$!

BASE="http://$LISTEN"
for _ in $(seq 1 60); do
  if curl -sf -H "Authorization: Bearer $TOKEN" "$BASE/v1/device" >/dev/null 2>&1; then break; fi
  sleep 0.25
done
curl -sf -H "Authorization: Bearer $TOKEN" "$BASE/v1/device" >/dev/null || {
  echo "FAIL: 引擎没起来（$BASE）"; tail -5 "$WORK/engine.log"; exit 1
}

api() { # api METHOD PATH [BODY]
  local method="$1" path="$2" body="${3:-}"
  if [[ -n "$body" ]]; then
    curl -sS -X "$method" -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
      -d "$body" "$BASE$path"
  else
    curl -sS -X "$method" -H "Authorization: Bearer $TOKEN" "$BASE$path"
  fi
}
jq_get() { python3 -c 'import json,sys; d=json.load(sys.stdin); print(eval("d"+sys.argv[1]))' "$1"; }
ok() { echo "ASSERT OK $1 | ${2:-}"; }
bad() { echo "ASSERT FAIL $1 | ${2:-}"; exit 1; }

echo "── 上游真仓验收：$URL ──"

# 1) preview：订前看货
BODY=$(python3 -c 'import json,sys; print(json.dumps({"url": sys.argv[1], "branch": "main"}))' "$URL")
PREV=$(api POST /v1/repos/skills/upstream/preview "$BODY")
ENTRIES=$(printf '%s' "$PREV" | jq_get '["entries"]' 2>/dev/null || echo 0)
[[ "$ENTRIES" =~ ^[0-9]+$ ]] && (( ENTRIES > 0 )) || bad "preview.entries" "$PREV"
ok "preview.entries" "$ENTRIES 条含 SKILL.md 的目录"
[[ -f "$WORK/skills/sources.json" ]] && bad "preview.no-write" "preview 写了 sources.json" || ok "preview.no-write" "没写 sources.json"
[[ -e "$WORK/data/upstream/preview" ]] && bad "preview.no-disk" "preview 留了镜像" || ok "preview.no-disk" "没留镜像"
HEAD0=$(printf '%s' "$PREV" | jq_get '["head"]')
ok "preview.head" "${HEAD0:0:7}"

# 2) 订阅
NAME="$(basename "$URL" | sed 's/\.git$//' | tr 'A-Z' 'a-z')"
SUB=$(python3 -c 'import json,sys; print(json.dumps({"sources":[{"name":sys.argv[1],"url":sys.argv[2],"branch":"main"}]}))' "$NAME" "$URL")
api POST /v1/repos/skills/sources "$SUB" >/dev/null
grep -q "$NAME" "$WORK/skills/sources.json" || bad "sources.written" "sources.json 里没有 $NAME"
ok "sources.written" "skills/sources.json · $NAME"

# 3) refresh → 镜像 + tree
REF=$(api POST /v1/repos/skills/upstream/refresh "{\"name\":\"$NAME\"}")
MIRROR=$(printf '%s' "$REF" | jq_get '["head"]')
[[ -n "$MIRROR" ]] || bad "refresh.head" "$REF"
ok "refresh.head" "${MIRROR:0:7}"
TREE=$(api GET "/v1/repos/skills/upstream/tree?name=$NAME&path=")
NHOMES=$(printf '%s' "$TREE" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(sum(1 for i in d["items"] if i["path"].endswith("/SKILL.md")))')
(( NHOMES > 0 )) || bad "tree.homes" "$TREE"
ok "tree.homes" "$NHOMES 个目录带 SKILL.md"

# 4) 首拉基线 + check
OV=$(api GET /v1/repos/skills/upstream)
PINNED=$(printf '%s' "$OV" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(d["sources"][0].get("pinned") or "")')
[[ "$PINNED" == "$MIRROR" ]] || bad "pin.baseline" "pinned=$PINNED mirror=$MIRROR"
ok "pin.baseline" "${PINNED:0:7}（首拉写基线）"
CHK=$(api POST /v1/repos/skills/upstream/check "{\"name\":\"$NAME\"}")
REMOTE=$(printf '%s' "$CHK" | jq_get '["checks"][0]["head"]')
[[ -n "$REMOTE" ]] || bad "check.head" "$CHK"
ok "check.head" "${REMOTE:0:7}"

# 5) adopt 第一条
HOME0=$(printf '%s' "$TREE" | python3 -c 'import json,sys;d=json.load(sys.stdin);print([i["path"] for i in d["items"] if i["path"].endswith("/SKILL.md")][0][:-len("/SKILL.md")])')
ADOPT=$(api POST /v1/repos/skills/upstream/adopt "{\"name\":\"$NAME\",\"path\":\"$HOME0\"}")
ANAME=$(printf '%s' "$ADOPT" | jq_get '["name"]')
[[ -d "$WORK/skills/$ANAME" ]] || bad "adopt.dir" "$ADOPT"
ok "adopt.dir" "skills/$ANAME"
FOOT=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1])).get("upstream",""))' "$WORK/skills/$ANAME/nous.json")
[[ "$FOOT" == "$NAME/"*"@"* ]] || bad "adopt.foot" "nous.json upstream=$FOOT"
ok "adopt.foot" "$FOOT"

# 6) GET /v1/skills 的 upstream 字段
SK=$(api GET /v1/skills)
GOT=$(printf '%s' "$SK" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(next((s.get("upstream") or "" for s in d["skills"] if s["name"]==sys.argv[1]), ""))' "$ANAME")
[[ "$GOT" == "$FOOT" ]] || bad "skills.upstream" "GET /v1/skills 里 $ANAME 的 upstream=$GOT"
ok "skills.upstream" "列表带上脚标（不必再打 nous.json）"

# 7) 逐文件三态
FILES=$(api GET "/v1/repos/skills/upstream/files?name=$NAME&path=$HOME0")
NF=$(printf '%s' "$FILES" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(len(d["files"]))')
(( NF > 0 )) || bad "files.states" "$FILES"
SAME=$(printf '%s' "$FILES" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(sum(1 for i in d["files"] if i["state"]=="same"))')
ok "files.states" "$NF 个文件 · $SAME 个 same"

# 8) sync → 认的推到远端
SY=$(api POST /v1/repos/skills/upstream/sync "{\"name\":\"$NAME\"}")
OV2=$(api GET /v1/repos/skills/upstream)
NEWER=$(printf '%s' "$OV2" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(d["sources"][0]["newer"])')
[[ "$NEWER" == "False" ]] || bad "sync.newer" "sync 后 newer=$NEWER"
ok "sync.newer" "sync 后 newer=false"

# 9) 逐条口径（states）：39 条里只导了一条，那条之外不该出现在「变了」
STATES=$(api GET /v1/repos/skills/upstream/states)
NSTATES=$(printf '%s' "$STATES" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(len(d["skills"]))')
[[ "$NSTATES" == "1" ]] || bad "states.only_imported" "导入 1 条，states 应该只有 1 行，实际 $NSTATES：$STATES"
REMOTE_ST=$(printf '%s' "$STATES" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(d["skills"][0]["remote"])')
LOCAL_ST=$(printf '%s' "$STATES" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(d["skills"][0]["local"])')
[[ "$REMOTE_ST" == "same" ]] || bad "states.remote_same" "sync 过、远端没再动，remote 应该是 same，实际 $REMOTE_ST"
[[ "$LOCAL_ST" == "same" ]] || bad "states.local_same" "刚 adopt 完、本地没改，local 应该是 same，实际 $LOCAL_ST"
ok "states.only_imported" "1 行（不按源算 39 条）"
ok "states.remote_same" "remote=same"
ok "states.local_same" "local=same"

# 10) 本地改一个字 → local 变 drift（逐条，不是按源）
SKDIR="$WORK/skills/$ANAME"
printf '\n本地补一句：这一条我要改。\n' >> "$SKDIR/SKILL.md"
STATES2=$(api GET /v1/repos/skills/upstream/states)
LOCAL2=$(printf '%s' "$STATES2" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(d["skills"][0]["local"])')
[[ "$LOCAL2" == "drift" ]] || bad "states.local_drift" "本地改过之后 local 应该是 drift，实际 $LOCAL2"
ok "states.local_drift" "本地改一个字 → drift"

echo "DONE: 上游真仓验收通过（$URL）"
