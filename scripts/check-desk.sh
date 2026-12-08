#!/usr/bin/env bash
# 一个地址 + capabilities 的自动验收：真 nous-app（faux / 回环 / 临时库）+ desk_probe。
# 0 通过；1 失败；77 跳过（没有 nous-app 二进制）。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NOUS_BIN="${NOUS_APP_BIN:-${CARGO_TARGET_DIR:-./target}/debug/nous-app}"
if [[ ! -x "$NOUS_BIN" ]]; then
  echo "SKIP: 没有 $NOUS_BIN（先在 Nous 仓里 cargo build -p nous-server --bin nous-app；或用 NOUS_APP_BIN 指定）"
  exit 77
fi

# 库文档（内核 #97 任务 A）：`GET /v1/plugins/{name}/readme` 读 `<产物目录>/docs/plugins`
# （或 `NOUS_DOCS_DIR`）。本地 `cargo build` 的产物不带这一份 —— 找得到就验，找不到就
# 打印 SKIP（不算通过），别把「没装文档」误读成「适配没做」。
DOCS_DIR="${NOUS_DOCS_DIR:-$(dirname "$NOUS_BIN")/docs/plugins}"
[[ -d "$DOCS_DIR" ]] || DOCS_DIR=""

WORK="$(mktemp -d /tmp/desk-check.XXXXXX)"
SERVER_PID=""
cleanup() {
  if [[ -n "$SERVER_PID" ]]; then kill "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$WORK"
}
trap cleanup EXIT

TOKEN="probe-token-$(date +%s)-$$"
# 这个文件是给**引擎**读的，不是给 Desk 的：nous-app 的默认 token 路径是
# `$HOME/.config/nous/token`（`auth::default_token_path()`），Desk 的兜底是
# `~/.config/nousdesk/token` —— 两个应用、两个目录。文件不写，服务端就是**无 token**
# 启动，于是负向哨兵里「错 token 必须 401」会 FAIL（实测踩过：删了这三行，哨兵立刻红）。
mkdir -p "$WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$WORK/home/.config/nous/token"
chmod 600 "$WORK/home/.config/nous/token"

# Desk#11：引擎 PresetStore 的根来自 NOUS_PRESETS。预置一条 roster 条目，
# 让 `GET /v1/presets/Session-Template` 返回 200 且 items 非空（判据 4）。
mkdir -p "$WORK/presets/Session-Template/probe"
# 形状要过 `nous-presets-admin` 的校验：`v` 必须是 1、`name` 等于目录名、`summary`
# 非空，且键只能是 PRESET_KEYS 里那 13 个（多一个 `spec` 就被判「不认识的键」，
# 那条 roster 断言从 2026-11-23 起一直是红的 —— 种子过期，不是端点坏了）。
printf '%s\n' '{"v":1,"name":"probe","summary":"探针模板","category":[]}' \
  > "$WORK/presets/Session-Template/probe/preset.json"
# #72：类别挪层级要能真验（词表按前缀改 + 每条预设的 `category` 跟着改）。
# 种子是**一层真实的两级路径**：`写作/周报` 挂在 `probe-cat` 上，拖到 `研究` 下面
# 应该变成 `研究/周报`。只给顶层类别的话，「整枝」这件事根本验不到。
mkdir -p "$WORK/presets/Session-Template/probe-cat"
printf '%s\n' '{"v":1,"name":"probe-cat","summary":"挂子类别的探针模板","category":["写作/周报"]}' \
  > "$WORK/presets/Session-Template/probe-cat/preset.json"
# 光有一条子类别验不到「整枝」：再加**一层后代**（`写作/周报/周末`）+ 一条挂着它的预设。
# 挪 `写作/周报` 之后 `研究/周报/周末` 必须跟着出现，这条断言才能真正变红。
mkdir -p "$WORK/presets/Session-Template/probe-deep"
printf '%s\n' '{"v":1,"name":"probe-deep","summary":"挂后代子类别的探针模板","category":["写作/周报/周末"]}' \
  > "$WORK/presets/Session-Template/probe-deep/preset.json"
printf '%s\n' '{"v":1,"categories":["研究","写作","写作/周报","写作/周报/周末"]}' \
  > "$WORK/presets/Session-Template/categories.json"

# 扩展页的三份数据要有东西可断言：临时源码根里放两条 —— 一条合法原生清单、
# 一条 TS 时代（`index.js` + 字符串 sections）的老清单。没有种子，`kind` 一栏
# 永远空着，`ext.items.kind.*` 两条断言就会变成「空也能过」。
mkdir -p "$WORK/extend/native-one" "$WORK/extend/old-js"
printf '%s\n' '{"name":"native-one","version":"0.1.0","protocol":1,"file":"native-one","entry":"native-one","sections":[{"key":"a","tag":"a"}],"summary":"探针种的原生扩展","category":"工具"}' \
  > "$WORK/extend/native-one/nous.json"
printf '%s\n' '{"name":"old-js","version":"0.1.0","file":"index.js","entry":"default","sections":["preamble"]}' \
  > "$WORK/extend/old-js/nous.json"

# 底部仓片（Desk#23）的三条判据要有真数据：把 extend 做成一个 git 仓 ——
# 分支 `feat/probe`（非 main）、**不加 remote**、脏。再放 2 处内容改动
# （dirty-a / dirty-b）+ 2 个仓级文件（artifacts/、deleted-extensions.json），
# 后两个必须被 `pending_unit_count` 排除，所以「处」= 2。
git -C "$WORK/extend" init -q
git -C "$WORK/extend" config user.email probe@nous.local
git -C "$WORK/extend" config user.name probe
git -C "$WORK/extend" config commit.gpgsign false
git -C "$WORK/extend" add -A
git -C "$WORK/extend" commit -qm seed
git -C "$WORK/extend" checkout -q -b feat/probe
mkdir -p "$WORK/extend/dirty-a" "$WORK/extend/dirty-b" "$WORK/extend/artifacts"
printf 'x\n' > "$WORK/extend/dirty-a/index.js"
printf 'x\n' > "$WORK/extend/dirty-b/index.js"
printf 'x\n' > "$WORK/extend/artifacts/keep.txt"
printf '%s\n' '[]' > "$WORK/extend/deleted-extensions.json"

# 元素库判据：删除必须**真的从私库盘上消失**。种子是一个临时 git 私库 ——
# 引擎写一次提交一次，仓不在或没配 user 就会 500，所以这里把 user 也配好。
mkdir -p "$WORK/elements/groups" "$WORK/elements/packages"
printf '%s\n' '{"id":"probe-group","name":"探针组","desc":"删掉我","packages":["probe-pack"]}' \
  > "$WORK/elements/groups/probe-group.json"
printf '%s\n' '{"id":"probe-pack","name":"探针包","kind":"prompt","body":"hi"}' \
  > "$WORK/elements/packages/probe-pack.json"
git -C "$WORK/elements" init -q
git -C "$WORK/elements" config user.email probe@nous.local
git -C "$WORK/elements" config user.name probe
# 这台机器可能开着全局 commit.gpgsign（CI / 开发机带签名钩子），临时私库签不了就
# 写不进提交 —— 这一步只影响临时库，不动任何人的全局配置。
git -C "$WORK/elements" config commit.gpgsign false
git -C "$WORK/elements" add -A
git -C "$WORK/elements" commit -qm seed

# 端口 0 由内核选；绑定行是 stdout 唯一一行，脚本靠它拿真实地址。
HOME="$WORK/home" NOUS_PROVIDER=faux NOUS_LISTEN=127.0.0.1:0 \
  NOUS_PRESETS="$WORK/presets" NOUS_DB="$WORK/nous.db" NOUS_PLUGINS_DB="$WORK/nous-plugins.db" \
  NOUS_EXTEND="$WORK/extend" NOUS_ELEMENTS="$WORK/elements" NOUS_DOCS_DIR="$DOCS_DIR" \
  "$NOUS_BIN" > "$WORK/server.out" 2> "$WORK/server.err" &
SERVER_PID=$!

ADDR=""
for _ in $(seq 1 200); do
  ADDR="$(sed -n 's/^listening on //p' "$WORK/server.out" | head -1)"
  [[ -n "$ADDR" ]] && break
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "FAIL: nous-app 没起来"; cat "$WORK/server.err"; exit 1
  fi
  sleep 0.05
done
if [[ -z "$ADDR" ]]; then echo "FAIL: 没等到 listening on"; cat "$WORK/server.err"; exit 1; fi
HOST="http://$ADDR"

# 临时 desktop.toml：只有 host + token（老 board 不写）。
cat > "$WORK/desktop.toml" <<EOF
host = "$HOST"
token = "$TOKEN"
EOF

run_probe() {
  local label="$1"; shift
  echo "── $label ──"
  # tee 打命中行；PIPESTATUS 保住 probe 的退出码。
  # HOME 只给服务端找 token 用；cargo / rustup 的工具链目录必须留在原处，
  # 否则 rustup 会在临时 HOME 下重装一整套 stable（离线机器上直接失败）。
  local rustup_home="${RUSTUP_HOME:-$HOME/.rustup}"
  local cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  NOUS_DESKTOP_CONFIG="$WORK/desktop.toml" HOME="$WORK/home" \
    RUSTUP_HOME="$rustup_home" CARGO_HOME="$cargo_home" \
    cargo run --quiet --manifest-path "$ROOT/Cargo.toml" -p nous-engine --example desk_probe -- \
      "$HOST" "$TOKEN" "$@" 2>&1 | tee "$WORK/$label.log"
  return "${PIPESTATUS[0]}"
}

# `--docs` 只声明「服务端拿到了 docs/plugins」；目录本身由上面那条 env 交给引擎。
run_probe positive --elements "$WORK/elements" ${DOCS_DIR:+--docs}
grep -E '^ASSERT OK' "$WORK/positive.log"
grep -q '^DONE$' "$WORK/positive.log" || { echo "FAIL: positive 没有 DONE"; exit 1; }

# 置顶往返（#10）：这几条都得真的验到，别让 probe 少跑一段还全绿。
# 写进去 → 跳到第一行且 pinned=true → 重放同锚不落第二条（version 不涨）→ 取消回原位
# → 不存在的会话 404（不静默降级）。
for pin_assert in pin.changed pin.jumps_to_top pin.pinned_true pin.replay.version_stable \
                  pin.unpinned_restored pin.missing.404; do
  grep -q "^ASSERT OK $pin_assert" "$WORK/positive.log" \
    || { echo "FAIL: 置顶往返少了一条断言：$pin_assert"; exit 1; }
done

# #12 判据 4：stats 200 + totals 在场；archive 200 且带 gens 数组。
# archive 原本钉的是「未实现就说未实现」（404）；Nous#67 把存档做出来之后，
# 钉的东西反过来：**必须真能拉到** —— 哪天它悄悄回 404，这条先红。
# 资源页（扩展段）的三份读面：清单分档、类别词表、归档区、变体表。
# 少一条就是「页面照常打开、那一行永远没有」——这种静默最费劲，所以钉死。
for assert_name in ext.items.kind.native ext.items.kind.legacy_js \
                  ext.categories.200 ext.archive.200 ext.variants.200 \
                  ext.probe.reachable ext.probe.failure_stops_early \
                  ext.probe.failure_detail_verbatim \
                  repo.status.branch.non_main repo.status.no_remote repo.pending.extend_count; do
  grep -q "^ASSERT OK $assert_name" "$WORK/positive.log" \
    || { echo "FAIL: 扩展段少了一条断言：$assert_name"; exit 1; }
done

# 内核 #97 / #99（模块改名 / vendor 重划）：探针无条件钉名字与胶囊值，
# 少一条就是适配断了。这一组是 #99 的判据：改名后的 16 个端点模块全名、七个旧名
# 必须消失（负向）、胶囊出 Settings / Template / Library、图节点与册页 vendor 跟着走。
for assert_name in kernel99.vendor.capsule.Settings kernel99.vendor.capsule.Template \
                  kernel99.vendor.capsule.Library kernel99.vendor.About_Modules \
                  kernel99.vendor.Presets kernel99.vendor.Prompts \
                  kernel99.capabilities.Sessions kernel99.capabilities.Prompts \
                  kernel99.capabilities.About_Modules \
                  kernel99.capabilities.old-name-gone.sessions \
                  kernel99.capabilities.old-name-gone.repo \
                  kernel99.capabilities.old-name-gone.presets \
                  kernel99.capabilities.old-name-gone.presets-admin \
                  kernel99.capabilities.old-name-gone.combos \
                  kernel99.capabilities.old-name-gone.Nous_Prompts \
                  kernel99.capabilities.old-name-gone.AboutME_ModuleRelationshipNetwork \
                  kernel99.graph.node.About_Modules kernel99.graph.node.Dispatcher \
                  kernel99.graph.vendor.durable kernel99.graph.edges.dangling; do
  grep -q "^ASSERT OK $assert_name" "$WORK/positive.log" \
    || { echo "FAIL: 内核 #99 适配少了一条断言：$assert_name"; exit 1; }
done

# 库文档：目录在就必须真读到（不能只看目录存在）；不在就照实 SKIP。
if [[ -n "$DOCS_DIR" ]]; then
  for assert_name in kernel99.readme.lib.chord kernel99.readme.module.Sessions \
                    kernel99.readme.module.About_Modules \
                    kernel99.readme.unknown.404.sessions \
                    kernel99.readme.unknown.404.__desk_probe_missing__; do
    grep -q "^ASSERT OK $assert_name" "$WORK/positive.log" \
      || { echo "FAIL: 库文档断言少了一条：$assert_name（NOUS_DOCS_DIR=$DOCS_DIR）"; exit 1; }
  done
else
  echo "SKIP: 没有 docs/plugins（设 NOUS_DOCS_DIR 指到产物里的文档目录）—— 库文档断言没跑，不算通过"
fi

for assert_name in stats.usage.200.totals archive.200.gens presets.enabled presets.roster.200 presets.roster.items.nonempty \
                  capabilities.elements.enabled catmove.baseline catmove.vocab.rewritten \
                  catmove.vocab.subtree_followed catmove.parent_first catmove.preset.category \
                  catmove.preset.subtree_category catmove.touched catmove.replay.vocab_stable \
                  catmove.replay.no_second_write catmove.replay.preset_unchanged; do
  grep -q "^ASSERT OK $assert_name" "$WORK/positive.log" \
    || { echo "FAIL: 缺了判据 4 的断言：$assert_name"; exit 1; }
done

# 元素库删除：删除必须真的从盘上消失，且过期 `base` 不许动文件。
# 2026-11-24 真机那个「删不掉」的坑就在这条缝上：协议层说清 409 语义，
# 客户端才敢「409 → 重读 → 再点一次」。——少一条就是那段回归又能滑过去。
for assert_name in elements.list.etag elements.stale-base.409 elements.stale-base.kept \
                  elements.delete.commit elements.delete.file-gone elements.delete.listed-gone \
                  elements.delete.replay-no-second-write elements.delete.replay-still-gone \
                  elements.delete.nobase; do
  grep -q "^ASSERT OK $assert_name" "$WORK/positive.log" \
    || { echo "FAIL: 元素库删除少了一条断言：$assert_name"; exit 1; }
done

# Desk#22：插件页的版本对照（`/v1/modules/updates`）。老引擎是 404、新引擎必须自洽：
# 两条里**必须有一条**命中 —— 一条都没有，说明探针根本没跑那一段（静默比红更费劲）。
if ! grep -qE '^ASSERT OK module_updates\.(old-engine-404|reachable)' "$WORK/positive.log"; then
  echo "FAIL: 版本对照没验到（module_updates.old-engine-404 / module_updates.reachable）"; exit 1
fi

# Desk#77：config 面板的两条对表 —— 灰账曾把 fs/dirs 与 sessions/config 记成假理由。
# 少一条就是「面板点了没用 / 目录页打不开」那类静默回归又能滑过去。
for assert_name in fs_dirs.start fs_dirs.enter config.skills.add config.skills.remove; do
  grep -q "^ASSERT OK $assert_name" "$WORK/positive.log" \
    || { echo "FAIL: config 面板对表少了一条断言：$assert_name"; exit 1; }
done

# Desk#79 / Nous#156：SSE 信封 + 完整快照基线。
#
# 少一条就是那一类静默回归又能滑过去：
# - `sse.snapshot.envelope.*` 掉了 → 快照没有切点，"快照到 N、另一个 GET 读到 N+10"
#   这种对不上账的局面没人发现；
# - `sse.frame.session` 掉了 → 帧可能挂到别的会话上，那是串会话；
# - `sse.snapshot.cut.seq` / `.live` 掉了 → 引擎声明了快照九件却没真给。
for assert_name in sse.snapshot sse.snapshot.envelope.session sse.snapshot.envelope.seq \
                  sse.snapshot.session sse.snapshot.cut.seq sse.snapshot.live \
                  sse.frame.session sse.message_start sse.entry_appended sse.message_end \
                  stop.receipt stop.settled stop.user-entry-kept stop.terminal-reason; do
  grep -q "^ASSERT OK $assert_name" "$WORK/positive.log" \
    || { echo "FAIL: SSE 信封 / 快照基线少了一条断言：$assert_name"; \
         echo "      （若是 SKIP：引擎没有 capabilities.agent —— Desk 认 contract 2，换新引擎再跑）"; \
         exit 1; }
done

# Desk-A6R1（#93）：上下文条目级排除的**对表**（同一个引擎实例，独立断言集）。
# 两条一起钉，少一条就是「引擎声明了却没挂路由（按钮亮着点下去 404）」或
# 「等票台账早该搬走却没人搬」这类静默回归又能滑过去。两条与引擎版本无关：
# 老引擎两条都缺席 = 对得上（入口灰），新引擎两条都在 = 也对得上。
# 端点上线后 `context.dead-path.not-live` 会红 —— 那不是回归，是提醒：
# 把 dead_paths.rs 那条从 DEAD_PATHS 搬进 ENGINE_ROUTES，重抓 routes.json /
# fixtures/agent/capabilities-agent.json，再把这条断言换成「真能写进去」。
run_probe context --context
grep -E '^ASSERT OK' "$WORK/context.log"
grep -q '^DONE$' "$WORK/context.log" || { echo "FAIL: context 没有 DONE"; exit 1; }
for assert_name in context.capability.matches-routes context.dead-path.not-live; do
  grep -q "^ASSERT OK $assert_name" "$WORK/context.log" \
    || { echo "FAIL: 上下文排除对表少了一条断言：$assert_name"; exit 1; }
done

# 负向哨兵：错 token 必须 401，且会话 / entries 条数不变。
# 若这里居然全绿，说明 401 闸门失效 —— 把 sentinel 反过来验一次：
# 探针自己会把「没被挡住」报 FAIL，脚本跟着红。
run_probe negative --negative
grep -E '^ASSERT OK' "$WORK/negative.log"
grep -q '^DONE$' "$WORK/negative.log" || { echo "FAIL: negative 没有 DONE"; exit 1; }

# Desk-A6（#85）：reset / handoff 场景 —— 独立的引擎实例（NOUS_FAUX_SCENARIO=
# reset-handoff），验 context 起点落在 pi.reset、旧 entry 仍在、run 继续、
# reset 能力声明为 false（入口灰）。
RESET_WORK="$(mktemp -d /tmp/desk-reset.XXXXXX)"
RESET_SERVER_PID=""
cleanup_reset() {
  if [[ -n "$RESET_SERVER_PID" ]]; then kill "$RESET_SERVER_PID" 2>/dev/null || true; wait "$RESET_SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$RESET_WORK"
}
trap 'cleanup; cleanup_reset' EXIT
mkdir -p "$RESET_WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$RESET_WORK/home/.config/nous/token"
chmod 600 "$RESET_WORK/home/.config/nous/token"
HOME="$RESET_WORK/home" NOUS_PROVIDER=faux NOUS_FAUX_SCENARIO=reset-handoff NOUS_LISTEN=127.0.0.1:0 \
  NOUS_PRESETS="$WORK/presets" NOUS_DB="$RESET_WORK/nous.db" NOUS_PLUGINS_DB="$RESET_WORK/nous-plugins.db" \
  NOUS_EXTEND="$WORK/extend" NOUS_ELEMENTS="$WORK/elements" \
  "$NOUS_BIN" > "$RESET_WORK/server.out" 2> "$RESET_WORK/server.err" &
RESET_SERVER_PID=$!
RESET_ADDR=""
for _ in $(seq 1 200); do
  RESET_ADDR="$(sed -n 's/^listening on //p' "$RESET_WORK/server.out" | head -1)"
  [[ -n "$RESET_ADDR" ]] && break
  if ! kill -0 "$RESET_SERVER_PID" 2>/dev/null; then
    echo "FAIL: reset 场景的 nous-app 没起来"; cat "$RESET_WORK/server.err"; exit 1
  fi
  sleep 0.05
done
if [[ -z "$RESET_ADDR" ]]; then echo "FAIL: 没等到 reset 场景的 listening on"; cat "$RESET_WORK/server.err"; exit 1; fi
cat > "$RESET_WORK/desktop.toml" <<EOF
host = "http://$RESET_ADDR"
token = "$TOKEN"
EOF
NOUS_DESKTOP_CONFIG="$RESET_WORK/desktop.toml" HOME="$RESET_WORK/home" \
  RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
  cargo run --quiet --manifest-path "$ROOT/Cargo.toml" -p nous-engine --example desk_probe -- \
  "http://$RESET_ADDR" "$TOKEN" --reset 2>&1 | tee "$WORK/reset.log"
for assert_name in reset.context.start reset.context.kind reset.context.head.self \
                  reset.entry.in.history reset.old-entry.kept reset.run.continues \
                  reset.sessions.last-not-live reset.entries.newest-is-reset \
                  reset.capability.declared; do
  grep -q "^ASSERT OK $assert_name" "$WORK/reset.log" \
    || { echo "FAIL: reset / handoff 场景少了一条断言：$assert_name"; exit 1; }
done

# Desk-A11（#90）：重同步场景 —— 独立的引擎实例（NOUS_FAUX_SCENARIO=
# slow-stream：40 token/s 的长回答），验「人为漏帧（读半截停读）→ 重连拿
# 新 snapshot → 字接得上、收尾到达」。全文等于 expected 的断言没放进来：实测
# 停读几秒后引擎把这一轮截停（每次同一位置）—— 引擎侧对「持续不排空的订阅
# 者」的行为，不是 Desk 侧能定的语义；Desk 侧「最终等于 snapshot」由 live.rs
# 单测钉住。
RESYNC_WORK="$(mktemp -d /tmp/desk-resync.XXXXXX)"
RESYNC_SERVER_PID=""
cleanup_resync() {
  if [[ -n "$RESYNC_SERVER_PID" ]]; then kill "$RESYNC_SERVER_PID" 2>/dev/null || true; wait "$RESYNC_SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$RESYNC_WORK"
}
trap 'cleanup; cleanup_reset; cleanup_resync' EXIT
mkdir -p "$RESYNC_WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$RESYNC_WORK/home/.config/nous/token"
chmod 600 "$RESYNC_WORK/home/.config/nous/token"
HOME="$RESYNC_WORK/home" NOUS_PROVIDER=faux NOUS_FAUX_SCENARIO=slow-stream NOUS_LISTEN=127.0.0.1:0 \
  NOUS_PRESETS="$WORK/presets" NOUS_DB="$RESYNC_WORK/nous.db" NOUS_PLUGINS_DB="$RESYNC_WORK/nous-plugins.db" \
  NOUS_EXTEND="$WORK/extend" NOUS_ELEMENTS="$WORK/elements" \
  "$NOUS_BIN" > "$RESYNC_WORK/server.out" 2> "$RESYNC_WORK/server.err" &
RESYNC_SERVER_PID=$!
RESYNC_ADDR=""
for _ in $(seq 1 200); do
  RESYNC_ADDR="$(sed -n 's/^listening on //p' "$RESYNC_WORK/server.out" | head -1)"
  [[ -n "$RESYNC_ADDR" ]] && break
  if ! kill -0 "$RESYNC_SERVER_PID" 2>/dev/null; then
    echo "FAIL: slow-stream 场景的 nous-app 没起来"; cat "$RESYNC_WORK/server.err"; exit 1
  fi
  sleep 0.05
done
if [[ -z "$RESYNC_ADDR" ]]; then echo "FAIL: 没等到 slow-stream 场景的 listening on"; cat "$RESYNC_WORK/server.err"; exit 1; fi
cat > "$RESYNC_WORK/desktop.toml" <<EOF
host = "http://$RESYNC_ADDR"
token = "$TOKEN"
EOF
NOUS_DESKTOP_CONFIG="$RESYNC_WORK/desktop.toml" HOME="$RESYNC_WORK/home" \
  RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
  cargo run --quiet --manifest-path "$ROOT/Cargo.toml" -p nous-engine --example desk_probe -- \
  "http://$RESYNC_ADDR" "$TOKEN" --resync 2>&1 | tee "$WORK/resync.log"
for assert_name in resync.first.snapshot resync.first.seq resync.prefix-nonempty \
                  resync.reconnect.snapshot resync.seq-non-decreasing resync.message-end-arrived \
                  resync.final-extends-prefix; do
  grep -q "^ASSERT OK $assert_name" "$WORK/resync.log" \
    || { echo "FAIL: 重同步场景少了一条断言：$assert_name"; exit 1; }
done

# Desk-A2（#81）：工具时间线场景 —— 独立的引擎实例（NOUS_FAUX_SCENARIO=nested），
# 钉「真引擎给的快照就是 Desk 归账的那份形状」：顶层槽 running 带输出、嵌套槽
# 两级身份（parentCallId）+ typed summary（isError / durationMs）、pi.tool 任务带
# intent checkpoint、能力声明 nestedTools.snapshot == true / events == false。
TOOLS_WORK="$(mktemp -d /tmp/desk-tools.XXXXXX)"
TOOLS_SERVER_PID=""
cleanup_tools() {
  if [[ -n "$TOOLS_SERVER_PID" ]]; then kill "$TOOLS_SERVER_PID" 2>/dev/null || true; wait "$TOOLS_SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$TOOLS_WORK"
}
trap 'cleanup; cleanup_reset; cleanup_resync; cleanup_tools' EXIT
mkdir -p "$TOOLS_WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$TOOLS_WORK/home/.config/nous/token"
chmod 600 "$TOOLS_WORK/home/.config/nous/token"
HOME="$TOOLS_WORK/home" NOUS_PROVIDER=faux NOUS_FAUX_SCENARIO=nested NOUS_LISTEN=127.0.0.1:0 \
  NOUS_PRESETS="$WORK/presets" NOUS_DB="$TOOLS_WORK/nous.db" NOUS_PLUGINS_DB="$TOOLS_WORK/nous-plugins.db" \
  NOUS_EXTEND="$WORK/extend" NOUS_ELEMENTS="$WORK/elements" \
  "$NOUS_BIN" > "$TOOLS_WORK/server.out" 2> "$TOOLS_WORK/server.err" &
TOOLS_SERVER_PID=$!
TOOLS_ADDR=""
for _ in $(seq 1 200); do
  TOOLS_ADDR="$(sed -n 's/^listening on //p' "$TOOLS_WORK/server.out" | head -1)"
  [[ -n "$TOOLS_ADDR" ]] && break
  if ! kill -0 "$TOOLS_SERVER_PID" 2>/dev/null; then
    echo "FAIL: nested 场景的 nous-app 没起来"; cat "$TOOLS_WORK/server.err"; exit 1
  fi
  sleep 0.05
done
if [[ -z "$TOOLS_ADDR" ]]; then echo "FAIL: 没等到 nested 场景的 listening on"; cat "$TOOLS_WORK/server.err"; exit 1; fi
cat > "$TOOLS_WORK/desktop.toml" <<EOF
host = "http://$TOOLS_ADDR"
token = "$TOKEN"
EOF
NOUS_DESKTOP_CONFIG="$TOOLS_WORK/desktop.toml" HOME="$TOOLS_WORK/home" \
  RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
  cargo run --quiet --manifest-path "$ROOT/Cargo.toml" -p nous-engine --example desk_probe -- \
  "http://$TOOLS_ADDR" "$TOKEN" --tools 2>&1 | tee "$WORK/tools.log"
for assert_name in tools.parent.slot tools.nested.count tools.nested.parent \
                  tools.nested.summary tools.task.checkpoint tools.capability.snapshot; do
  grep -q "^ASSERT OK $assert_name" "$WORK/tools.log" \
    || { echo "FAIL: 工具时间线场景少了一条断言：$assert_name"; exit 1; }
done

# Desk-A3（#82）：审批 / signal 场景 —— 独立的引擎实例（NOUS_FAUX_SCENARIO=approval），
# 钉两件事：① 待办的发现形状（`tasks[].state.signals` + `signals[]` 的 arrived 标志 +
# `live.tools` + `checkpoint {phase:"call"}` + `state.until` 的 deadline）；
# ② signal 投递的五个结果各出现一次（duplicate / invalid / closed / not_found /
# delivered）+ 同锚重放回 duplicate + 错 token 401。**404 不许当成功**（坑.md 98）。
APPROVAL_WORK="$(mktemp -d /tmp/desk-approval.XXXXXX)"
APPROVAL_SERVER_PID=""
cleanup_approval() {
  if [[ -n "$APPROVAL_SERVER_PID" ]]; then kill "$APPROVAL_SERVER_PID" 2>/dev/null || true; wait "$APPROVAL_SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$APPROVAL_WORK"
}
trap 'cleanup; cleanup_reset; cleanup_resync; cleanup_tools; cleanup_approval; cleanup_history' EXIT
mkdir -p "$APPROVAL_WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$APPROVAL_WORK/home/.config/nous/token"
chmod 600 "$APPROVAL_WORK/home/.config/nous/token"
HOME="$APPROVAL_WORK/home" NOUS_PROVIDER=faux NOUS_FAUX_SCENARIO=approval NOUS_LISTEN=127.0.0.1:0 \
  NOUS_PRESETS="$WORK/presets" NOUS_DB="$APPROVAL_WORK/nous.db" NOUS_PLUGINS_DB="$APPROVAL_WORK/nous-plugins.db" \
  NOUS_EXTEND="$WORK/extend" NOUS_ELEMENTS="$WORK/elements" \
  "$NOUS_BIN" > "$APPROVAL_WORK/server.out" 2> "$APPROVAL_WORK/server.err" &
APPROVAL_SERVER_PID=$!
APPROVAL_ADDR=""
for _ in $(seq 1 200); do
  APPROVAL_ADDR="$(sed -n 's/^listening on //p' "$APPROVAL_WORK/server.out" | head -1)"
  [[ -n "$APPROVAL_ADDR" ]] && break
  if ! kill -0 "$APPROVAL_SERVER_PID" 2>/dev/null; then
    echo "FAIL: approval 场景的 nous-app 没起来"; cat "$APPROVAL_WORK/server.err"; exit 1
  fi
  sleep 0.05
done
if [[ -z "$APPROVAL_ADDR" ]]; then echo "FAIL: 没等到 approval 场景的 listening on"; cat "$APPROVAL_WORK/server.err"; exit 1; fi
cat > "$APPROVAL_WORK/desktop.toml" <<EOF
host = "http://$APPROVAL_ADDR"
token = "$TOKEN"
EOF
NOUS_DESKTOP_CONFIG="$APPROVAL_WORK/desktop.toml" HOME="$APPROVAL_WORK/home" \
  RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
  cargo run --quiet --manifest-path "$ROOT/Cargo.toml" -p nous-engine --example desk_probe -- \
  "http://$APPROVAL_ADDR" "$TOKEN" --approval 2>&1 | tee "$WORK/approval.log"
for assert_name in approval.pending.task approval.pending.checkpoint approval.pending.deadline \
                  approval.pending.signals approval.pending.expired-absent approval.pending.slot \
                  approval.capability.signals approval.capability.approvals \
                  approval.signal.duplicate approval.signal.invalid approval.signal.closed \
                  approval.signal.not_found approval.signal.delivered \
                  approval.signal.replay.duplicate approval.signal.wrong-token-401; do
  grep -q "^ASSERT OK $assert_name" "$WORK/approval.log" \
    || { echo "FAIL: 审批 / signal 场景少了一条断言：$assert_name"; exit 1; }
done
# Desk-A10（#89）：历史一致性场景 —— 独立引擎实例（NOUS_FAUX_SCENARIO=compaction），
# 钉「context 边界是 pi.compaction（不是 reset）、摘要 entry 带 head、entries 只有
# 七种公开 kind（含 pi.context-edit）、未读水位由引擎算且重复标记不倒退」。
HISTORY_WORK="$(mktemp -d /tmp/desk-history.XXXXXX)"
HISTORY_SERVER_PID=""
cleanup_history() {
  if [[ -n "$HISTORY_SERVER_PID" ]]; then kill "$HISTORY_SERVER_PID" 2>/dev/null || true; wait "$HISTORY_SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$HISTORY_WORK"
}
trap 'cleanup; cleanup_reset; cleanup_resync; cleanup_tools; cleanup_approval; cleanup_history' EXIT
mkdir -p "$HISTORY_WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$HISTORY_WORK/home/.config/nous/token"
chmod 600 "$HISTORY_WORK/home/.config/nous/token"
HOME="$HISTORY_WORK/home" NOUS_PROVIDER=faux NOUS_FAUX_SCENARIO=compaction NOUS_LISTEN=127.0.0.1:0 \
  NOUS_PRESETS="$WORK/presets" NOUS_DB="$HISTORY_WORK/nous.db" NOUS_PLUGINS_DB="$HISTORY_WORK/nous-plugins.db" \
  NOUS_EXTEND="$WORK/extend" NOUS_ELEMENTS="$WORK/elements" \
  "$NOUS_BIN" > "$HISTORY_WORK/server.out" 2> "$HISTORY_WORK/server.err" &
HISTORY_SERVER_PID=$!
HISTORY_ADDR=""
for _ in $(seq 1 200); do
  HISTORY_ADDR="$(sed -n 's/^listening on //p' "$HISTORY_WORK/server.out" | head -1)"
  [[ -n "$HISTORY_ADDR" ]] && break
  if ! kill -0 "$HISTORY_SERVER_PID" 2>/dev/null; then
    echo "FAIL: compaction 场景的 nous-app 没起来"; cat "$HISTORY_WORK/server.err"; exit 1
  fi
  sleep 0.05
done
if [[ -z "$HISTORY_ADDR" ]]; then echo "FAIL: 没等到 compaction 场景的 listening on"; cat "$HISTORY_WORK/server.err"; exit 1; fi
cat > "$HISTORY_WORK/desktop.toml" <<EOF
host = "http://$HISTORY_ADDR"
token = "$TOKEN"
EOF
NOUS_DESKTOP_CONFIG="$HISTORY_WORK/desktop.toml" HOME="$HISTORY_WORK/home" \
  RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
  cargo run --quiet --manifest-path "$ROOT/Cargo.toml" -p nous-engine --example desk_probe -- \
  "http://$HISTORY_ADDR" "$TOKEN" --history 2>&1 | tee "$WORK/history.log"
# Desk#100：分页（`?limit=&cursor=`）—— 小 limit 逐页拉全 = 一次性拉全（顺序唯一，
# 所以 Desk 前插之后目录 `entry_index` 不会错位）；伪造游标 / limit=0 必须 400。
for assert_name in history.context.start history.context.boundary-entry history.context.kind history.context.head.first-kept \
                  history.entry.kinds.public history.compaction.entry history.compaction.summary \
                  history.compaction.head history.entries.desc history.last.public-kind \
                  history.frame.replay.idempotent history.export.no-internal-state \
                  history.unread.read-zero history.unread.monotonic history.unread.waterline \
                  history.page.pages history.page.first-has-next history.page.desc-per-page \
                  history.page.count history.page.no-duplicate history.page.concat-equals-full \
                  history.page.last-short history.page.oldest-public-kind history.page.limit-cap \
                  history.page.bad-cursor-400 history.page.zero-limit-400; do
  grep -q "^ASSERT OK $assert_name" "$WORK/history.log" \
    || { echo "FAIL: 历史一致性场景少了一条断言：$assert_name"; exit 1; }
done

# ── Desk#106（多库，Nous#180）：faux 多库场景 —— 独立引擎实例（NOUS_FAUX_SCENARIO=
# multi-db），验证 Desk 消费面：capabilities 四门 / scoped 路由 / 别名等价 /
# 隔离负向 / scoped SSE。库清单本身（GET /v1/databases）也在脚本层 curl 一次。
MULTIDB_WORK="$(mktemp -d /tmp/desk-multidb.XXXXXX)"
MULTIDB_SERVER_PID=""
cleanup_multidb() {
  if [[ -n "$MULTIDB_SERVER_PID" ]]; then kill "$MULTIDB_SERVER_PID" 2>/dev/null || true; wait "$MULTIDB_SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$MULTIDB_WORK"
}
trap 'cleanup; cleanup_reset; cleanup_resync; cleanup_multidb; cleanup_chaos' EXIT
mkdir -p "$MULTIDB_WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$MULTIDB_WORK/home/.config/nous/token"
chmod 600 "$MULTIDB_WORK/home/.config/nous/token"
HOME="$MULTIDB_WORK/home" NOUS_PROVIDER=faux NOUS_FAUX_SCENARIO=multi-db NOUS_LISTEN=127.0.0.1:0 \
  NOUS_PRESETS="$WORK/presets" NOUS_DB="$MULTIDB_WORK/nous.db" NOUS_PLUGINS_DB="$MULTIDB_WORK/nous-plugins.db" \
  NOUS_EXTEND="$WORK/extend" NOUS_ELEMENTS="$WORK/elements" \
  "$NOUS_BIN" > "$MULTIDB_WORK/server.out" 2> "$MULTIDB_WORK/server.err" &
MULTIDB_SERVER_PID=$!
MULTIDB_ADDR=""
for _ in $(seq 1 200); do
  MULTIDB_ADDR="$(sed -n 's/^listening on //p' "$MULTIDB_WORK/server.out" | head -1)"
  [[ -n "$MULTIDB_ADDR" ]] && break
  if ! kill -0 "$MULTIDB_SERVER_PID" 2>/dev/null; then
    echo "FAIL: 多库场景的 nous-app 没起来"; cat "$MULTIDB_WORK/server.err"; exit 1
  fi
  sleep 0.05
done
if [[ -z "$MULTIDB_ADDR" ]]; then echo "FAIL: 没等到多库场景的 listening on"; cat "$MULTIDB_WORK/server.err"; exit 1; fi
cat > "$MULTIDB_WORK/desktop.toml" <<EOF
host = "http://$MULTIDB_ADDR"
token = "$TOKEN"
EOF
# 库清单（脚本层判据）：GET /v1/databases 200，且 default / work 两个库都在。
MULTIDB_LIST_CODE=$(curl -sS --max-time 5 -o "$MULTIDB_WORK/databases.json" -w '%{http_code}' \
  -H "authorization: Bearer $TOKEN" "http://$MULTIDB_ADDR/v1/databases")
if [ "$MULTIDB_LIST_CODE" = '404' ] || [ "$MULTIDB_LIST_CODE" = '503' ]; then
  echo "SKIP: /v1/databases 还没挂载（引擎侧 #175/#177 装配缺失）：HTTP $MULTIDB_LIST_CODE" >&2
else
  [ "$MULTIDB_LIST_CODE" = '200' ] || { echo "FAIL: GET /v1/databases 回 $MULTIDB_LIST_CODE"; cat "$MULTIDB_WORK/databases.json"; exit 1; }
  MULTIDB_IDS=$(python3 -c 'import json,sys; print(sorted(d["id"] for d in json.load(open(sys.argv[1])).get("databases", [])))' "$MULTIDB_WORK/databases.json")
  [ "$MULTIDB_IDS" = "['default', 'work']" ] || { echo "FAIL: 库清单是 $MULTIDB_IDS（要 default + work）"; exit 1; }
  NOUS_DESKTOP_CONFIG="$MULTIDB_WORK/desktop.toml" HOME="$MULTIDB_WORK/home" \
    RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
    cargo run --quiet --manifest-path "$ROOT/Cargo.toml" -p nous-engine --example desk_probe -- \
    "http://$MULTIDB_ADDR" "$TOKEN" --multidb 2>&1 | tee "$WORK/multidb.log"
  for assert_name in multidb.capability.gates multidb.scoped.sessions multidb.alias.equal \
                      multidb.isolation.404 multidb.scoped.sse.snapshot; do
    grep -q "^ASSERT OK $assert_name" "$WORK/multidb.log" \
      || { echo "FAIL: 多库场景少了一条断言：$assert_name"; exit 1; }
  done
fi

# ── Desk-A12（#91）：chaos 段 —— 真 `kill -9`，不模拟 ────────────────────────
#
# 票面第 1/4 条：「generation 各相位 kill -9 引擎再恢复」+「杀 Desk / 杀整个引擎；
# 重开后 snapshot / 历史 / 工具 / inbox 一致」。机器能判的那一半在这里：
# 真进程、真 SIGKILL、真重启（同一个 NOUS_DB），然后核同一份状态。
#
# **不判**：「kill 那一瞬间正在跑的那一轮是否续跑」—— 那要引擎侧的任务矩阵
# （Nous 仓 `fixspec_e2e` / `g160_worker_kill` 已经在测），Desk 这边没有独立真相，
# 记进 `验证.md` 的待验清单，不写成绿。
CHAOS_WORK="$(mktemp -d /tmp/desk-chaos.XXXXXX)"
CHAOS_SERVER_PID=""
cleanup_chaos() {
  if [[ -n "$CHAOS_SERVER_PID" ]]; then kill -9 "$CHAOS_SERVER_PID" 2>/dev/null || true; wait "$CHAOS_SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$CHAOS_WORK"
}
trap 'cleanup; cleanup_reset; cleanup_resync; cleanup_multidb; cleanup_chaos' EXIT
mkdir -p "$CHAOS_WORK/home/.config/nous"
printf '%s\n' "$TOKEN" > "$CHAOS_WORK/home/.config/nous/token"
chmod 600 "$CHAOS_WORK/home/.config/nous/token"

start_chaos_engine() {
  HOME="$CHAOS_WORK/home" NOUS_PROVIDER=faux NOUS_LISTEN=127.0.0.1:0 \
    NOUS_PRESETS="$WORK/presets" NOUS_DB="$CHAOS_WORK/nous.db" NOUS_PLUGINS_DB="$CHAOS_WORK/nous-plugins.db" \
    NOUS_EXTEND="$WORK/extend" NOUS_ELEMENTS="$WORK/elements" \
    "$NOUS_BIN" > "$CHAOS_WORK/server.out" 2> "$CHAOS_WORK/server.err" &
  CHAOS_SERVER_PID=$!
  CHAOS_ADDR=""
  for _ in $(seq 1 200); do
    CHAOS_ADDR="$(sed -n 's/^listening on //p' "$CHAOS_WORK/server.out" | head -1)"
    [[ -n "$CHAOS_ADDR" ]] && break
    if ! kill -0 "$CHAOS_SERVER_PID" 2>/dev/null; then
      echo "FAIL: chaos 段的 nous-app 没起来"; cat "$CHAOS_WORK/server.err"; exit 1
    fi
    sleep 0.05
  done
  if [[ -z "$CHAOS_ADDR" ]]; then echo "FAIL: 没等到 chaos 段的 listening on"; cat "$CHAOS_WORK/server.err"; exit 1; fi
}

chaos_probe() {
  NOUS_DESKTOP_CONFIG="$CHAOS_WORK/desktop.toml" HOME="$CHAOS_WORK/home" \
    RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
    cargo run --quiet --manifest-path "$ROOT/Cargo.toml" -p nous-engine --example desk_probe -- \
    "http://$CHAOS_ADDR" "$TOKEN" "$@" 2>&1
}

start_chaos_engine
printf 'host = "http://%s"\ntoken = "%s"\n' "$CHAOS_ADDR" "$TOKEN" > "$CHAOS_WORK/desktop.toml"

# 1) 种现场：真建会话 + 真发两句（真准入、真提交），记下 id 与 entry 条数。
SEED_LOG="$CHAOS_WORK/seed.log"
chaos_probe --chaos-seed > "$SEED_LOG" 2>&1 || true
SEED_LINE="$(grep -E '^SEEDED ' "$SEED_LOG" | head -1)"
if [[ -z "$SEED_LINE" ]]; then
  echo "FAIL: chaos 种现场没打出 SEEDED"; cat "$SEED_LOG"; exit 1
fi
CHAOS_SESSION="$(sed -n 's/^SEEDED session=\([0-9]*\).*/\1/p' <<<"$SEED_LINE")"
CHAOS_ENTRIES="$(sed -n 's/.*entries=\([0-9]*\).*/\1/p' <<<"$SEED_LINE")"
echo "── chaos：种下会话 $CHAOS_SESSION（$CHAOS_ENTRIES 条 entry）"

# 2) 真 kill -9（不是 kill、不是 TERM）→ 同一个库重开。
kill -9 "$CHAOS_SERVER_PID" 2>/dev/null || true
wait "$CHAOS_SERVER_PID" 2>/dev/null || true
CHAOS_SERVER_PID=""
echo "── chaos：kill -9 已发，同一个 NOUS_DB 重开"
start_chaos_engine
printf 'host = "http://%s"\ntoken = "%s"\n' "$CHAOS_ADDR" "$TOKEN" > "$CHAOS_WORK/desktop.toml"

# 3) 重开后核同一份状态：会话还在、entries 只增不减、kind 仍公开、last 不是 pi.live、
#    重连首帧仍是 snapshot 且无重复 id。
chaos_probe --chaos-check "$CHAOS_SESSION" "$CHAOS_ENTRIES" > "$WORK/chaos.log" 2>&1 || true
grep -E '^ASSERT OK' "$WORK/chaos.log"
grep -q '^DONE$' "$WORK/chaos.log" || { echo "FAIL: chaos 段没有 DONE"; cat "$WORK/chaos.log"; exit 1; }
for assert_name in chaos.entries-survived chaos.entries-public-kinds chaos.last-not-live \
                  chaos.reconnect.snapshot chaos.snapshot-no-duplicate; do
  grep -q "^ASSERT OK $assert_name" "$WORK/chaos.log" \
    || { echo "FAIL: chaos 段少了一条断言：$assert_name"; cat "$WORK/chaos.log"; exit 1; }
done

echo "DONE"
