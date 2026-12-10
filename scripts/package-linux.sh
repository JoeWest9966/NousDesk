#!/usr/bin/env bash
#
# 出 Linux 包。产物全在 dist/：
#   nousdesk-<版本>-linux-<架构>.tar.gz   便携包（解压即用，二进制旁边带 desktop.toml 就生效）
#   nousdesk_<版本>_<架构>.deb            装到 /usr/bin，带 .desktop 和图标
#
# 用法：
#   scripts/package-linux.sh               # 编译 release + 出两个包
#   scripts/package-linux.sh --no-build    # 复用已有的 target/release/nousdesk
#
# 环境变量：
#   NOUS_HOST   有值就把它写进便携包的 desktop.toml（内网地址不该进公库，所以走环境变量）
#   NOUS_HOST_<口味>  同一件事、只给某个口味用（`NOUS_HOST_BOX`）。口味包连的是第二个
#               内核实例（4799），端口和生产那个不一样：一份 NOUS_HOST 写不出两个地址。
#   NOUS_BOARD  同上，默认 new1
#   NOUS_PKG_FLAVOR  口味名（如 box）：设了就出 `box/` 目录 + `nousdesk-box-…` 的包名，
#                    好与 main 的正式包并排装、并排试，互不覆盖。不设 = 与以前完全相同。
#
# 为什么不用 cargo-packager：它现在只把 Linux 当实验格式，msi/nsis 才是它的主场。
# tar.gz + dpkg-deb 是两段各二十行、能读懂的 shell，比多一个工具链好维护。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

BUILD=1
for arg in "$@"; do
  case "$arg" in
    --no-build) BUILD=0 ;;
    -h|--help) sed -n '2,17p' "$0"; exit 0 ;;
    *) echo "不认识的参数：$arg" >&2; exit 2 ;;
  esac
done

# 版本只有一个来源：workspace 的 [workspace.package] version。
VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
[ -n "$VERSION" ] || { echo "读不到 Cargo.toml 的 workspace version" >&2; exit 1; }

ARCH_DEB="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
case "$ARCH_DEB" in
  amd64) ARCH_TAR=x64 ;;
  arm64) ARCH_TAR=aarch64 ;;
  *) ARCH_TAR="$(uname -m)" ;;
esac

# 口味：只影响产物名字与便携包里那个目录名，二进制还是同一个。
FLAVOR="${NOUS_PKG_FLAVOR:-}"
SUFFIX=""
[ -n "$FLAVOR" ] && SUFFIX="-$FLAVOR"

BIN="$ROOT/target/release/nousdesk"
STAGE="$ROOT/dist/stage"
DIST="$ROOT/dist"

if [ "$BUILD" = 1 ]; then
  cargo build --release -p nousdesk
fi
[ -x "$BIN" ] || {
  echo "没有 $BIN —— 先跑 cargo build --release -p nousdesk（或去掉 --no-build）" >&2
  exit 1
}

rm -rf "$STAGE"
mkdir -p "$STAGE"

# ── 便携包：一个目录 = 一份安装，`cp -a` 走就是搬家 ─────────────────────────
PKG="$STAGE/${FLAVOR:-nousdesk}"
mkdir -p "$PKG"
install -m755 "$BIN" "$PKG/nousdesk"
install -m644 README.md LICENSE "$PKG/"
# 随包字体的 OFL 原文：字体嵌在二进制里，许可副本得跟着安装包走（OFL 1.1 §一）。
install -m644 assets/fonts/OFL-*.txt "$PKG/"
install -m644 assets/nousdesk.desktop "$PKG/nousdesk.desktop"
install -m644 assets/icon.png "$PKG/nousdesk.png"

# 口味包优先用 `NOUS_HOST_<口味>`：同一个仓库里两个内核实例（4789 / 4799）时，
# 一份 NOUS_HOST 写不出两个地址，抄过去就是「连上了、但 401」（token 是另一把）。
FLAVOR_HOST=""
if [ -n "$FLAVOR" ]; then
  UPPER="$(printf '%s' "$FLAVOR" | tr '[:lower:]' '[:upper:]')"
  eval "FLAVOR_HOST=\${NOUS_HOST_$UPPER:-}"
fi
HOST_VALUE="${FLAVOR_HOST:-${NOUS_HOST:-}}"

if [ -n "$HOST_VALUE" ]; then
  # 一个地址就够：`board` 在 #8 之后已废弃（老配置只警告、不拦启动）。
  # token 不写进来：它随实例不同、也不该进公库的产物（部署脚本 `--token` 打出来再抄）。
  printf 'host = "%s"\n' "$HOST_VALUE" > "$PKG/desktop.toml"
else
  # 不塞死某个人的内网地址：给一份能照着改的样例，用户复制成 desktop.toml 就行。
  cat > "$PKG/desktop.toml.example" <<'TOML'
# 复制成 desktop.toml（和 nousdesk 同一个目录）就是这份安装的配置。
# 客户端和引擎不在同一台机器：host 写引擎那台（不是 127.0.0.1），端口默认 4789。
# token 取值顺序：NOUS_DESK_TOKEN → 本文件 token = "..." → ~/.config/nousdesk/token（0600）。
# 引擎回 401 就是 token 不对或没给：同一个仓库里两个实例（4789 / 4799）各有一把，别混用。
host = "http://127.0.0.1:4789"
TOML
fi

TARBALL="$DIST/nousdesk$SUFFIX-$VERSION-linux-$ARCH_TAR.tar.gz"
tar -C "$STAGE" -czf "$TARBALL" "${FLAVOR:-nousdesk}"

# ── .deb ─────────────────────────────────────────────────────────────────
DEB="$STAGE/deb"
mkdir -p "$DEB/DEBIAN" \
         "$DEB/usr/bin" \
         "$DEB/usr/share/applications" \
         "$DEB/usr/share/icons/hicolor/256x256/apps" \
         "$DEB/usr/share/doc/nousdesk"

install -m755 "$BIN" "$DEB/usr/bin/nousdesk"
install -m644 assets/nousdesk.desktop "$DEB/usr/share/applications/nousdesk.desktop"
install -m644 assets/icon.png "$DEB/usr/share/icons/hicolor/256x256/apps/nousdesk.png"
install -m644 README.md "$DEB/usr/share/doc/nousdesk/README.md"
install -m644 LICENSE "$DEB/usr/share/doc/nousdesk/LICENSE"
install -m644 assets/fonts/OFL-*.txt "$DEB/usr/share/doc/nousdesk/"

# Installed-Size 的单位是 KiB 且按 1KiB 向上取整 —— dpkg-deb 自己不查，lintian 会。
INSTALLED_KIB="$(( ($(du -sk "$DEB/usr" | cut -f1)) ))"

# 运行期依赖分两类，别混在一起手抄：
#
# 1) 二进制直接 NEEDED 的共享库 —— 交给 dpkg-shlibdeps 从二进制现算。它会按 symbols
#    文件精确到「哪个符号、最低哪个版本」，而且跟着依赖走。手抄的列表一定漂：这一版
#    手抄就漏了 libssl3t64（GPUI 的 TLS 走 openssl，readelf -d 里明晃晃的 libssl.so.3），
#    装到没装 libssl3 的最小系统上直接起不来；同时多抄了并不需要的 libstdc++6 / libxcb-xkb1。
#
# 2) 运行时才 dlopen 的 —— dpkg-shlibdeps 看不见（没进 NEEDED），只能手写。
#    libvulkan / libEGL / libwayland 属于这一类：缺了不报错，只是白屏或没有窗口，
#    所以按 Depends 写死，宁多勿漏。换 GPUI 后端时记得回头改这一行。
RUNTIME_DLOPEN_DEPS="libvulkan1, libegl1, libgl1, libwayland-client0"

command -v dpkg-shlibdeps >/dev/null || {
  echo "缺 dpkg-shlibdeps（Debian/Ubuntu 上装 dpkg-dev）—— 依赖不能靠手抄" >&2
  exit 1
}

SHLIBS_TMP="$(mktemp -d)"
trap 'rm -rf "$SHLIBS_TMP"' EXIT
mkdir -p "$SHLIBS_TMP/debian"
# dpkg-shlibdeps 要在有 debian/control 的目录里跑；这份 control 只是给它定位 shlibs/symbols。
printf 'Source: nousdesk\n\nPackage: nousdesk\nArchitecture: any\n' > "$SHLIBS_TMP/debian/control"
SHLIBS_DEPS="$(cd "$SHLIBS_TMP" && dpkg-shlibdeps -O -e"$BIN" 2>/dev/null | sed -n 's/^shlibs:Depends=//p')"
[ -n "$SHLIBS_DEPS" ] || { echo "dpkg-shlibdeps 算不出 $BIN 的依赖" >&2; exit 1; }
DEPENDS="$SHLIBS_DEPS, $RUNTIME_DLOPEN_DEPS"

cat > "$DEB/DEBIAN/control" <<CONTROL
Package: nousdesk
Version: $VERSION
Architecture: $ARCH_DEB
Maintainer: JoeWest9966 <JoeWest9966@users.noreply.github.com>
Installed-Size: $INSTALLED_KIB
Depends: $DEPENDS
Recommends: fonts-noto-cjk
Section: net
Priority: optional
Homepage: https://github.com/JoeWest9966/NousDesk
Description: NousDesk — Nous 桌面客户端
 Nous 的桌面客户端：三栏布局、会话、输入、置顶、New Manual 盘面。
 原生 GPUI 应用，不是网页；引擎地址来自 desktop.toml 的 host（一个地址 + Bearer token）。
CONTROL

DEBFILE="$DIST/nousdesk${SUFFIX}_${VERSION}_${ARCH_DEB}.deb"
dpkg-deb --root-owner-group --build "$DEB" "$DEBFILE" >/dev/null

echo
echo "出包完成（$VERSION / $ARCH_DEB）："
ls -lh "$TARBALL" "$DEBFILE" | sed 's/^/  /'
echo
echo "便携：  tar -xzf $(basename "$TARBALL") && ./${FLAVOR:-nousdesk}/nousdesk"
echo "安装：  sudo apt install ./$(basename "$DEBFILE")"
