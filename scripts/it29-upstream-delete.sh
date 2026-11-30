#!/usr/bin/env bash
# Desk#29 的协议层验收（真引擎 faux）：订两个源 → 导入技能 → 删一个（purge + 写表 + 摘脚标）
# → states 的 orphan。图形界面那一眼仍需人验。
#
# 用法：NOUS_APP_BIN=/path/to/nous-app bash scripts/it29-upstream-delete.sh
set -euo pipefail

NOUS_BIN="${NOUS_APP_BIN:-${CARGO_TARGET_DIR:-./target}/debug/nous-app}"
if [[ ! -x "$NOUS_BIN" ]]; then
  echo "SKIP: 没有 $NOUS_BIN（用 NOUS_APP_BIN 指定）"
  exit 77
fi

WORK="$(mktemp -d /tmp/it29.XXXXXX)"
SERVER_PID=""
cleanup() {
  if [[ -n "$SERVER_PID" ]]; then kill "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$WORK"
}
trap cleanup EXIT

ok() { echo "OK: $*"; }
die() { echo "FAIL: $*" >&2; exit 1; }

# 两个上游仓（本地路径就能 clone，内核测试也这么做）。
for repo in a b; do
  mkdir -p "$WORK/up/$repo/skills"
  git -C "$WORK/up/$repo" init -q
  git -C "$WORK/up/$repo" config user.email probe@nous.local
  git -C "$WORK/up/$repo" config user.name probe
  git -C "$WORK/up/$repo" config commit.gpgsign false
done
mkdir -p "$WORK/up/a/skills/alpha" "$WORK/up/b/skills/beta"
printf '%s\n' '---' 'name: alpha' 'description: 来自 a 的技能' '---' '正文 a' \
  > "$WORK/up/a/skills/alpha/SKILL.md"
printf '%s\n' '---' 'name: beta' 'description: 来自 b 的技能' '---' '正文 b' \
  > "$WORK/up/b/skills/beta/SKILL.md"
for repo in a b; do
  git -C "$WORK/up/$repo" add -A
  git -C "$WORK/up/$repo" commit -qm seed
done

# 技能私库（adopt / 摘脚标都写它）。
mkdir -p "$WORK/skills"
git -C "$WORK/skills" init -q
git -C "$WORK/skills" config user.email probe@nous.local
git -C "$WORK/skills" config user.name probe
git -C "$WORK/skills" config commit.gpgsign false

TOKEN="it29-token-$$"
mkdir -p "$WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$WORK/home/.config/nous/token"
chmod 600 "$WORK/home/.config/nous/token"

mkdir -p "$WORK/data"
HOME="$WORK/home" NOUS_PROVIDER=faux NOUS_LISTEN=127.0.0.1:0 \
  NOUS_SKILLS="$WORK/skills" NOUS_DATA="$WORK/data" NOUS_DB="$WORK/nous.db" NOUS_PLUGINS_DB="$WORK/nous-plugins.db" \
  "$NOUS_BIN" > "$WORK/server.out" 2> "$WORK/server.err" &
SERVER_PID=$!

ADDR=""
for _ in $(seq 1 200); do
  ADDR="$(sed -n 's/^listening on //p' "$WORK/server.out" | head -1)"
  [[ -n "$ADDR" ]] && break
  kill -0 "$SERVER_PID" 2>/dev/null || { cat "$WORK/server.err"; die "nous-app 没起来"; }
  sleep 0.05
done
[[ -n "$ADDR" ]] || die "没等到 listening on"
B="http://$ADDR"

api() { # method path [json]
  local method="$1" path="$2" body="${3:-}"
  local out status payload
  if [[ -n "$body" ]]; then
    out="$(curl -sS -w '\n%{http_code}' -X "$method" -H "Authorization: Bearer $TOKEN" \
      -H 'content-type: application/json' --data "$body" "$B$path")"
  else
    out="$(curl -sS -w '\n%{http_code}' -X "$method" -H "Authorization: Bearer $TOKEN" "$B$path")"
  fi
  status="${out##*$'\n'}"
  payload="${out%$'\n'*}"
  if [[ "$status" -ge 400 ]]; then
    echo "HTTP $status $method $path: $payload" >&2
    return 1
  fi
  printf '%s' "$payload"
}

# ① 订两个源
api POST /v1/repos/skills/sources \
  "{\"sources\":[{\"name\":\"a\",\"url\":\"$WORK/up/a\",\"branch\":\"main\"},{\"name\":\"b\",\"url\":\"$WORK/up/b\",\"branch\":\"main\"}]}" \
  > /dev/null
api POST /v1/repos/skills/upstream/refresh '{"name":"a"}' > /dev/null
api POST /v1/repos/skills/upstream/refresh '{"name":"b"}' > /dev/null
ok "两个源订好、镜像拉下来"

# ② 各导入一条
api POST /v1/repos/skills/upstream/adopt '{"name":"a","path":"skills/alpha"}' > /dev/null
api POST /v1/repos/skills/upstream/adopt '{"name":"b","path":"skills/beta"}' > /dev/null
SKILLS="$(api GET /v1/skills)"
python3 - "$SKILLS" <<'PY' || die "导入后脚标没写进 nous.json"
import json,sys
d=json.loads(sys.argv[1]); rows={s["name"]:s.get("upstream") for s in d["skills"]}
assert rows.get("alpha","").startswith("a/skills/alpha@"), rows
assert rows.get("beta","").startswith("b/skills/beta@"), rows
PY
ok "两条技能都带 upstream 脚标"

# ③ 删 a（勾「连镜像一起删」）：purge → 一次写表 → 摘脚标
SOURCES_BEFORE="$(api GET /v1/repos/skills/sources)"
PURGED="$(api POST /v1/repos/skills/upstream/purge '{"name":"a"}')"
python3 - "$PURGED" <<'PY' || die "purge 没真删"
import json,sys
v=json.loads(sys.argv[1]); assert v["ok"] is True and v["removed"] is True and v["bytes"]>0, v
PY
[[ ! -d "$WORK/data/upstream/a" ]] || die "镜像目录还在"
[[ -d "$WORK/data/upstream/b" ]] || die "不该动 b 的镜像"
api GET /v1/repos/skills/sources > "$WORK/src_after_purge.json"
[[ "$(cat "$WORK/src_after_purge.json")" == "$SOURCES_BEFORE" ]] || die "purge 顺手改了订阅表"
ok "purge 只删镜像（订阅表逐字节不变、b 的镜像还在）"

BODY="$(python3 - "$WORK/src_after_purge.json" <<'PY'
import json,sys
doc=json.load(open(sys.argv[1]))
print(json.dumps({"sources":[s for s in doc["sources"] if s["name"]!="a"]},ensure_ascii=False))
PY
)"
api POST /v1/repos/skills/sources "$BODY" > /dev/null
api GET /v1/repos/skills/sources | python3 -c 'import json,sys; d=json.load(sys.stdin); assert [s["name"] for s in d["sources"]]==["b"], d'
ok "一次 write_sources 整份替换（只剩 b）"

# 读 → 去 upstream → 带 base 写回（Desk 摘脚标走的就是这两步）。
FILE="$(api GET '/v1/skills/file?name=alpha&path=nous.json')"
NEW="$(python3 - "$FILE" <<'PY'
import json,sys
v=json.loads(sys.argv[1]); doc=json.loads(v["text"]); doc.pop("upstream",None)
print(json.dumps({"text":json.dumps(doc,ensure_ascii=False,indent=2)+"\n","base":v["etag"]}))
PY
)"
api PUT /v1/skills/file \
  "$(python3 -c 'import json,sys; p=json.loads(sys.argv[1]); print(json.dumps({"name":"alpha","path":"nous.json","text":p["text"],"base":p["base"]},ensure_ascii=False))' "$NEW")" \
  > /dev/null
SKILLS="$(api GET /v1/skills)"
python3 - "$SKILLS" <<'PY' || die "摘脚标没落盘"
import json,sys
rows={s["name"]:s.get("upstream") for s in json.loads(sys.argv[1])["skills"]}
assert rows.get("alpha") is None, rows
assert rows.get("beta","").startswith("b/skills/beta@"), rows
PY
ok "删掉的那条变自建（upstream 键没了、正文还在），b 那条脚标保留"

# ④ 再把 b 也从订阅表里摘掉：states 必须报 orphan，不许静默蒸发。
api POST /v1/repos/skills/sources '{"sources":[]}' > /dev/null
STATES="$(api GET /v1/repos/skills/upstream/states)"
python3 - "$STATES" <<'PY' || die "orphan 口径不对"
import json,sys
rows={s["name"]:s for s in json.loads(sys.argv[1])["skills"]}
assert "beta" in rows, rows
assert rows["beta"]["remote"] == "orphan", rows
PY
ok "源删了脚标还在 → states 报 orphan（不静默蒸发）"

echo DONE