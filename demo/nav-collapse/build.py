#!/usr/bin/env python3
"""生成 demo/nav-collapse/preview.html —— 单文件、字体 base64 内嵌、双击就开。

只讲一件事：**「你问过的」目录列（240px）怎么收起来，收起来之后从哪儿再打开。**

骨架照着 `crates/nousdesk/src/app.rs` 的真实结构抄：rail 56 → 会话列 280 →
目录列 240 → 聊天区（1280 窗口下聊天区余下 704）。尺寸、字号、色值来自
`theme.rs` 的 `Skin::INDUSTRIAL`（density 1.05、全直角、Manrope 12px、1px 黑线）。

**默认展示的是「已收起」的状态**（两列），每套旁边标着「怎么收起 / 怎么再打开」。
顶部那颗开关可以把「收起前 / 收起后」来回切，方便看聊天区多出来多少宽。

按钮功能全是占位：点了只改视觉，不存任何东西。
"""
import base64
import pathlib

ROOT = pathlib.Path(__file__).resolve().parents[2]
FONTS = ROOT / "assets" / "fonts"
OUT = pathlib.Path(__file__).resolve().parent / "preview.html"


def b64(p: pathlib.Path) -> str:
    return base64.b64encode(p.read_bytes()).decode()


ICONS = {
    "chats": '<path d="M5.4 8.4a6.6 6.6 0 0 1 13.2 0v7.2a3.6 3.6 0 0 1-3.6 3.6H9a3.6 3.6 0 0 1-3.6-3.6V8.4Z"/><circle cx="9.6" cy="11.6" r="1.05" fill="currentColor" stroke="none"/><circle cx="14.2" cy="11.6" r="1.05" fill="currentColor" stroke="none"/><path d="M9.4 15.6h5.2" opacity="0.6"/><path d="M20.2 10.6h1.6v3.4h-1.6" stroke-width="1.5" opacity="0.75"/>',
    "templates": '<rect x="6.4" y="6.4" width="11.2" height="11.2" stroke-width="1.6"/><path d="M4.5 9.2H6.4M17.6 9.2H19.5M4.5 12H6.4M17.6 12H19.5M4.5 14.8H6.4M17.6 14.8H19.5" stroke-width="1.6"/><circle cx="12" cy="12" r="1.5" fill="currentColor" stroke="none"/>',
    "triggers": '<circle cx="6.4" cy="12" r="2.6"/><path d="M10.4 8.2a5.4 5.4 0 0 1 0 7.6" opacity="0.9"/><path d="M13.6 6a9 9 0 0 1 0 12" opacity="0.7"/><path d="M16.8 3.8a12.6 12.6 0 0 1 0 16.4" opacity="0.45"/>',
    "resources": '<rect x="4" y="3.6" width="16" height="16.8"/><path d="M4 9.2h16M4 14.8h16"/><circle cx="6.6" cy="6.4" r="0.75" fill="currentColor" stroke="none"/><circle cx="6.6" cy="12" r="0.75" fill="currentColor" stroke="none"/><circle cx="6.6" cy="17.6" r="0.75" fill="currentColor" stroke="none"/><path d="M10 6.4h7M10 12h7M10 17.6h4.6" stroke-width="1.3" opacity="0.55"/>',
    "elements": '<circle cx="9" cy="9" r="4"/><circle cx="9" cy="9" r="2.25"/><path d="M12.9 9h1.35" stroke-width="2.8"/><path d="M11.43 12.05l.84 1.05" stroke-width="2.8"/><path d="M8.13 12.8l-.3 1.32" stroke-width="2.8"/><path d="M5.49 10.69l-1.22.59" stroke-width="2.8"/><path d="M5.49 7.31l-1.22-.59" stroke-width="2.8"/><path d="M8.13 5.2l-.3-1.32" stroke-width="2.8"/><path d="M11.43 5.95l.84-1.05" stroke-width="2.8"/><path d="M15.4 12.6l4 4"/><circle cx="20.4" cy="17.6" r="2.2" stroke-width="1.5"/>',
    "data": '<path d="M12 3.4c4.6 0 8.2 1.3 8.2 3s-3.6 3-8.2 3-8.2-1.3-8.2-3 3.6-3 8.2-3Z"/><path d="M3.8 6.4v11.2c0 1.7 3.6 3 8.2 3s8.2-1.3 8.2-3V6.4"/><path d="M3.8 12c0 1.7 3.6 3 8.2 3s8.2-1.3 8.2-3"/>',
    "search": '<circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/>',
    "plus": '<path d="M12 5v14M5 12h14"/>',
    "menu": '<path d="M4 7h16M4 12h16M4 17h16"/>',
    "branch": '<circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="8" r="2"/><path d="M6 7v10M18 10c0 4-3 4-6 4"/>',
    "history": '<circle cx="12" cy="12" r="8"/><path d="M12 8v4l3 2"/>',
    "pin": '<path d="M12 17v5"/><path d="M9 10.76V7a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v3.76a2 2 0 0 0 .59 1.42l1.3 1.3A1 1 0 0 1 16.53 15H7.47a1 1 0 0 1-.7-1.71l1.3-1.3A2 2 0 0 0 9 10.76Z"/>',
    "filter": '<path d="M4 5h16l-6.4 7.6V19l-3.2-1.8v-4.6Z"/>',
    "archive": '<rect x="3" y="4" width="18" height="4"/><path d="M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8"/><path d="M10 12h4"/>',
    "clock": '<circle cx="12" cy="12" r="8"/><path d="M12 8v4l3 2"/>',
    "sliders": '<path d="M4 8h10M18 8h2M4 16h4M12 16h8"/><circle cx="16" cy="8" r="2"/><circle cx="10" cy="16" r="2"/>',
    "layers": '<path d="M12 3l8 4.5-8 4.5-8-4.5Z"/><path d="M4 12l8 4.5 8-4.5"/><path d="M4 16.5L12 21l8-4.5"/>',
    "star": '<path d="M12 3.6l2.6 5.4 5.9.8-4.3 4.1 1 5.9-5.2-2.8-5.2 2.8 1-5.9L3.5 9.8l5.9-.8Z"/>',
    "list": '<path d="M4 6h16M4 12h16M4 18h10"/>',
    "panel": '<rect x="4" y="4" width="16" height="16"/><path d="M9 4v16"/>',
    "chevL": '<path d="M15 5l-7 7 7 7"/>',
    "chevR": '<path d="M9 5l7 7-7 7"/>',
    "x": '<path d="M6 6l12 12M18 6L6 18"/>',
    "sidebar": '<rect x="3" y="4.5" width="18" height="15"/><path d="M9.2 4.5v15"/>',
}


def svg(name: str, size: float = 15.0, w: float = 1.7) -> str:
    return (
        f'<svg width="{size}" height="{size}" viewBox="0 0 24 24" fill="none" '
        f'stroke="currentColor" stroke-width="{w}" stroke-linecap="round" '
        f'stroke-linejoin="round">{ICONS[name]}</svg>'
    )


ROWS = [
    dict(id=2, name="真模型", prev="", pin=True, unread=0, when="6 天前", busy=False),
    dict(id=389, name="qrd3wh 部署验证", prev="镜像拉完了，systemd 起来之后 cooldown 还是 5 秒…", pin=False, unread=2, when="2 分钟前", busy=True),
    dict(id=377, name="对话 377", prev="", pin=False, unread=0, when="", busy=False),
    dict(id=371, name="对话 371", prev="", pin=False, unread=0, when="", busy=False),
    dict(id=366, name="scratch 11-13 19:16", prev="", pin=False, unread=0, when="", busy=False),
    dict(id=364, name="scratch 11-13 18:02", prev="", pin=False, unread=0, when="", busy=False),
    dict(id=358, name="对话 358", prev="", pin=False, unread=0, when="", busy=False),
    dict(id=352, name="灯带固件回滚", prev="把 v0.9.28 的 disp 分支拉回来重新打了一次…", pin=False, unread=1, when="昨天", busy=False),
    dict(id=344, name="对话 344", prev="", pin=False, unread=0, when="", busy=False),
    dict(id=338, name="j1900 迁移", prev="旧库还在 /var/backups 里，tar 解开对比过 schema 一致", pin=False, unread=0, when="3 天前", busy=False),
    dict(id=331, name="对话 331", prev="", pin=False, unread=0, when="", busy=False),
    dict(id=325, name="模板：只读巡检", prev="", pin=False, unread=0, when="", busy=False),
]


def session_rows() -> str:
    out = []
    for i, r in enumerate(ROWS):
        cls = "row" + (" on" if i == 1 else "")
        pin = f'<span class="pin">{svg("pin", 13.6, 1.9)}</span>' if r["pin"] else ""
        when = f'<span class="tm">{r["when"]}</span>' if r["when"] else ""
        if r["busy"]:
            line2 = '<div class="l2"><div class="p busy"><i></i>正在输入…</div></div>'
        elif r["prev"]:
            line2 = f'<div class="l2"><div class="p">{r["prev"]}</div></div>'
        else:
            line2 = '<div class="l2"><div class="p dim">#%d · deepseek-v4-flash · map/qrd3wh</div></div>' % r["id"]
        unread = f'<span class="badge">{r["unread"]}</span>' if r["unread"] else ""
        out.append(
            f'<div class="{cls}"><div class="l1">{pin}<span class="nm">{r["name"]}</span>{when}</div>'
            f'{line2}{unread}</div>'
        )
    return "".join(out)


def nav_column(extra_head: str = "") -> str:
    """目录列本体。`extra_head` 是各套方案塞进列头的那颗收起按钮。"""
    def group(label, n, items):
        rows = "".join(
            f'<div class="nrow{" cur" if c else ""}"><span class="dot"></span><span class="nt">{t}</span></div>'
            for t, c in items
        )
        return (
            f'<div class="ngroup"><div class="nhead"><span class="caret">▾</span>'
            f'<span class="nlabel">{label}</span><span class="ncount">{n}</span></div>{rows}</div>'
        )

    return (
        '<div class="nav" data-nav>'
        f'<div class="nhead-bar"><span class="nt2">你问过的</span><span class="nsub">按天 · 12 条</span>{extra_head}</div>'
        '<div class="ntoggles"><span class="tg">折叠旧组</span><span class="tg on">自动展开</span><span class="tg on">悬停预览</span></div>'
        + group("今天", 3, [("部署完之后 cooldown 还是 5 秒", False), ("镜像拉完了，systemd 起来", True), ("先把 faux 引擎跑起来", False)])
        + group("昨天", 2, [("灯带固件回滚", False), ("旧库还在 /var/backups 里", False)])
        + group("11-20", 2, [("模板：只读巡检", False), ("对话 344", False)])
        + "</div>"
    )


def chat_pane(head_right: str = "", history_btn: str = "") -> str:
    bub = lambda me, text: (
        f'<div class="msg {"me" if me else ""}"><div class="bubble {"bme" if me else "bot"}">{text}</div></div>'
    )
    return (
        '<div class="chat">'
        '<div class="chead">'
        '<span class="ctitle">qrd3wh 部署验证</span>'
        '<span class="cbrief">deepseek-v4-flash · 5 技能 ›</span>'
        '<span class="cinfo">主视图最近 6 条</span>'
        '<span class="cgrow"></span>'
        f'<span class="cbtn">{svg("branch", 15)} 2 分支</span>'
        f'<span class="cbtn only">{svg("panel", 15)}</span>'
        + head_right
        + (history_btn or f'<span class="cbtn">{svg("history", 15)} 历史与目录</span>')
        + "</div>"
        '<div class="cbody">'
        + bub(True, "把 j1900 上那版镜像重新拉一遍，然后看 cooldown 到底是多少。")
        + bub(False, "镜像拉完了，冷启动 4.2 秒。cooldown 现在是 5 秒 —— 这个值在 /var/lib/nous/config.toml 里，不在镜像里，所以重拉不会变。")
        + '<div class="msg"><div class="tool"><div class="tool-h"><span class="tt">bash</span><span class="tc">hostname; pwd; systemctl is-active nous-app</span></div><div class="tool-b">j1900<br>/var/lib/nous<br>active</div></div></div>'
        + bub(True, "那就直接把 cooldown 改成 2 秒，重启服务再看。")
        + bub(False, "改完了，重启之后 cooldown=2s 生效。下一次触发会快 3 秒。")
        + "</div>"
        '<div class="composer">'
        '<div class="ccard">'
        '<div class="cwell">改完了，重启之后…</div>'
        '<div class="ctools">'
        f'<span class="cicon on">{svg("sliders", 18, 1.6)}</span>'
        f'<span class="cicon">{svg("layers", 18, 1.6)}</span>'
        f'<span class="cicon">{svg("archive", 18, 1.6)}</span>'
        f'<span class="cicon">{svg("star", 18, 1.6)}</span>'
        '<span class="cgrow"></span>'
        f'<span class="cicon">{svg("menu", 18, 1.6)}</span>'
        '<span class="send">发送</span>'
        "</div></div></div></div>"
    )


def ico(n, s=15.0, w=1.7):
    return svg(n, s, w)


# ── 10 套方案 ─────────────────────────────────────────────────────────────
# 每套：(短名, 一句话想干什么, 目录列头上的收起按钮, 聊天区头上的重开按钮)
PLANS = {}

PLANS["1"] = (
    "列头小箭头",
    "收起键就在它收的那一列头上（最右端一颗 ‹），收起来之后同一位置浮一颗 ›。只动几何，不加新东西。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    f'<span class="cbtn fa open-a">{ico("chevR", 15, 2)}</span>',
)

PLANS["2"] = (
    "会话列头常驻",
    "开关钉在会话列表的搜索行上，永远在同一个地方，开/关都是它，图标变一下。跟「面板」这个动作的字面意思对齐。",
    "",
    f'<span class="head-open">{ico("sidebar", 15)}</span>',
)

PLANS["3"] = (
    "聊天区顶栏带字",
    "跟「历史与目录」并排的一颗，带字「目录」，收起时变淡并加一道斜杠。最容易被新用户找到，代价是顶栏再长一格。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    f'<span class="cbtn navbtn">{ico("sidebar", 15)} 目录</span>',
)

PLANS["4"] = (
    "细边把手",
    "收起来后在聊天区左边缘留一条 6px 的竖边，鼠标上去展开箭头。把「被收起来的东西」画成一道缝，最不占地方。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    "",
)

PLANS["5"] = (
    "图标条多一颗",
    "目录降级成图标条上的一颗图标（跟会话 / 模板同一排），点一下把列唤回来。语义上承认它是「一个页面」。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    "",
)

PLANS["6"] = (
    "分隔线上那颗",
    "把边界本身做成按钮：两列之间那道 1px 竖线，中点浮一颗 18px 的小方块，点它收 / 点它开。位置就是「这条线」。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    "",
)

PLANS["7"] = (
    "跟抽屉同一颗",
    "不新开入口：直接复用聊天区顶栏那颗「历史与目录」。点了开抽屉，抽屉顶上给「目录列」一个开关。一个动作一个门。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    f'<span class="cbtn navbtn">{ico("history", 15)} 历史与目录</span>',
)

PLANS["8"] = (
    "窄条替代",
    "收起不是消失：240 收成 40px 的一条，只剩「今天 / 昨天 / 11-20」三个日期字母竖排。信息还在，宽度还给聊天区。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    "",
)

PLANS["9"] = (
    "悬停滑出",
    "默认收起，会话列右缘留一条 3px 热区：鼠标靠过去 240px 滑出来盖在聊天区上（overlay，不挤宽度），移开就滑回去。把鼠标放到那条线上试。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    "",
)

PLANS["10"] = (
    "键盘优先",
    "界面上只留一颗极小的 › 提示（11px，灰），主入口是快捷键 Ctrl+\\，键帽直接印在按钮右边。给「知道自己在干什么」的人。",
    f'<span class="tg-ico" title="收起目录">{ico("chevL", 14, 2)}</span>',
    f'<span class="cbtn fa open-a kb-hint">{ico("chevR", 15, 2)}'
    f'<span class="kb">Ctrl+\\</span></span>',
)


BASE_CSS = """
:root{
  --sidebar:#e9e6e0; --sidebar-hover:#dedad3; --row-hover:#eeebe5; --sidebar-open:#d6d2c9;
  --list-bg:#f4f2ee; --chat-bg:#f4f2ee; --panel:#ffffff; --panel-alt:#efece7;
  --bubble-me:#efece7; --bubble-other:#ffffff;
  --text:#14150f; --text2:#5f5d55; --muted:#8d8a82; --faint:#b9b6ad;
  --line:#14150f; --line2:#d8d5cd;
  --hover:#efece7; --selected:#e6e2da; --accent:#14150f; --accent-hover:#2a2b22;
  --danger:#a8281c; --ok:#1d6b46;
}
*{box-sizing:border-box}
*::-webkit-scrollbar{width:8px;height:8px}
*::-webkit-scrollbar-track{background:transparent}
*::-webkit-scrollbar-thumb{background:rgba(20,21,15,.20)}
*::-webkit-scrollbar-thumb:hover{background:rgba(20,21,15,.34)}
html,body{margin:0;height:100%}
body{background:#cfcbc3;color:var(--text);font-family:manrope,"Noto Sans CJK SC","PingFang SC",sans-serif;
  font-size:12px;-webkit-font-smoothing:antialiased;display:flex;flex-direction:column;height:100vh;overflow:hidden}
svg{display:block;flex:none}

/* 顶部切换条（不属于被审的页面） */
.topbar{flex:none;background:var(--panel);border-bottom:1px solid var(--line2);
  padding:9px 14px;display:flex;flex-wrap:wrap;gap:8px 14px;align-items:center;z-index:9}
.topbar h1{font-size:12.5px;font-weight:600;margin:0;white-space:nowrap}
.vchips{display:flex;flex-wrap:wrap;gap:4px}
.vchips button{font:inherit;font-size:11px;padding:3.15px 7.35px;border:1px solid var(--line2);
  background:transparent;color:var(--text2);cursor:pointer;white-space:nowrap}
.vchips button.on{background:var(--text);color:#fff;border-color:var(--text)}
.vstate{display:flex;gap:4px;margin-left:auto;align-items:center}
.vstate span{font-size:11px;color:var(--muted);margin-right:2px}
.vstate button{font:inherit;font-size:11px;padding:3.15px 9px;border:1px solid var(--line2);
  background:transparent;color:var(--text2);cursor:pointer;white-space:nowrap}
.vstate button.on{background:var(--text);color:#fff;border-color:var(--text)}
.legend{flex:none;padding:7px 14px;background:var(--panel-alt);border-bottom:1px solid var(--line2);
  font-size:11.5px;color:var(--text2);display:flex;gap:8px;align-items:baseline;flex-wrap:wrap}
.legend b{color:var(--text);font-weight:600}
.legend .w{color:var(--text);font-variant-numeric:tabular-nums}
.legend .w em{font-style:normal;color:var(--ok);font-weight:600}

/* 被审的窗口 */
.stage{flex:1;min-height:0;display:flex;justify-content:center;align-items:flex-start;
  padding:14px;overflow:auto}
.win{width:1280px;height:100%;min-height:640px;max-height:820px;display:flex;overflow:hidden;
  background:var(--chat-bg);border:1px solid #a8a49b;
  box-shadow:0 16px 44px rgba(0,0,0,.22);flex:none;position:relative}

/* rail */
.rail{width:56px;flex:none;background:var(--sidebar);display:flex;flex-direction:column;
  align-items:center;padding:10.5px 0;gap:6.3px}
.rail .rb{width:40px;height:40px;display:grid;place-items:center;color:var(--muted);cursor:pointer}
.rail .rb.on{background:var(--sidebar-open);color:var(--text)}
.rail .rb:hover{background:var(--sidebar-hover);color:var(--text)}
.rail .grow{flex:1}

/* 会话列 */
.col{width:280px;flex:none;display:flex;flex-direction:column;min-height:0;background:var(--list-bg)}
.head{display:flex;align-items:center;gap:6.3px;padding:12.6px 12.6px 8.4px;min-width:0}
.box{flex:1;min-width:0;display:flex;align-items:center;gap:6.3px;height:28.35px;
  padding:0 8.4px;border:1px solid var(--line2);background:var(--panel);color:var(--faint)}
.box .q{flex:1;min-width:0;font-size:12px;color:var(--text2);overflow:hidden;
  text-overflow:ellipsis;white-space:nowrap}
.box .n{flex:none;font-size:11px;color:var(--muted);font-variant-numeric:tabular-nums}
.plus{flex:none;width:28.35px;height:28.35px;display:grid;place-items:center;
  color:var(--text2);cursor:pointer}
.plus:hover{background:var(--hover);color:var(--text)}
/* 方案 2：搜索行右侧常驻的开关（替换那颗 +） */
.head-open{flex:none;width:28.35px;height:28.35px;display:grid;place-items:center;
  color:var(--text2);cursor:pointer;border:1px solid var(--line2);background:var(--panel)}
.head-open:hover{background:var(--hover);color:var(--text);border-color:var(--text)}

.list{flex:1;min-height:0;overflow-y:auto;overflow-x:hidden}
.list::-webkit-scrollbar{width:8px}
.list::-webkit-scrollbar-thumb{background:rgba(20,21,15,.18)}
.row{display:flex;flex-direction:column;justify-content:center;min-height:58.8px;
  padding:6.3px 10.5px 6.3px 8.4px;gap:2.1px;border-left:2.1px solid transparent;
  border-bottom:1.05px solid var(--line);cursor:pointer;position:relative}
.row.on{background:var(--selected)}
.row:hover:not(.on){background:var(--row-hover);border-left-color:var(--text)}
.l1{display:flex;align-items:center;gap:6.3px;width:100%;min-width:0}
.pin{flex:none;display:grid;place-items:center;color:var(--ok)}
.nm{flex:1;min-width:0;font-size:13px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.tm{flex:none;font-size:11px;color:var(--muted);font-variant-numeric:tabular-nums}
.l2{display:flex;align-items:center;gap:6.3px;width:100%;min-width:0}
.l2 .p{flex:1;min-width:0;font-size:12px;color:var(--muted);overflow:hidden;
  text-overflow:ellipsis;white-space:nowrap}
.l2 .p.dim{color:var(--faint);font-family:mono;font-size:10.5px}
.l2 .p.busy{color:var(--text);display:flex;align-items:center;gap:4.2px}
.l2 .p.busy i{width:6.3px;height:6.3px;background:var(--text);flex:none}
.badge{position:absolute;right:10.5px;bottom:9px;min-width:14.7px;height:14.7px;
  background:var(--danger);color:#fff;font-size:10px;display:grid;place-items:center;
  padding:0 3px;line-height:1}

/* 目录列 */
.nav{width:240px;flex:none;display:flex;flex-direction:column;min-height:0;
  background:var(--panel-alt);border-right:1px solid var(--line2);overflow-y:auto}
.nhead-bar{display:flex;align-items:center;gap:6.3px;padding:8.4px 12.6px;
  border-bottom:1px solid var(--line2)}
.nt2{font-size:11.5px;color:var(--text2)}
.nsub{font-size:11px;color:var(--muted)}
/* 列头那颗收起键（方案 1/3/4/5/6/7/8/9/10 共用） */
.tg-ico{margin-left:auto;width:20px;height:20px;display:grid;place-items:center;
  color:var(--muted);cursor:pointer;border:1px solid transparent}
.tg-ico:hover{color:var(--text);border-color:var(--line2);background:var(--panel)}
.ntoggles{display:flex;flex-wrap:wrap;gap:5.25px;padding:6.3px 8.4px;
  border-bottom:1px solid var(--line2)}
.tg{font-size:10.5px;color:var(--muted);border:1px solid var(--line2);padding:1.05px 5.25px}
.tg.on{color:var(--text);border-color:var(--text2);background:var(--panel)}
.ngroup{margin-bottom:4.2px;padding-top:4.2px}
.nhead{display:flex;align-items:center;gap:6.3px;padding:6.3px 8.4px;cursor:pointer}
.nhead:hover{background:var(--hover)}
.caret{font-size:10px;color:var(--muted)}
.nlabel{font-size:11.5px;color:var(--muted)}
.ncount{margin-left:auto;font-size:10.5px;color:var(--faint)}
.nrow{display:flex;align-items:flex-start;gap:6.3px;padding:4.2px 8.4px 4.2px 14.7px;
  cursor:pointer}
.nrow:hover{background:var(--hover)}
.nrow .dot{width:4.2px;height:4.2px;background:var(--faint);flex:none;margin-top:5.25px}
.nt{font-size:11.5px;color:var(--text2);overflow:hidden;text-overflow:ellipsis;
  display:-webkit-box;-webkit-line-clamp:1;line-height:1.45}
.nrow.cur{background:var(--selected)}
.nrow.cur .dot{background:var(--text)}
.nrow.cur .nt{color:var(--text)}

/* 聊天区 */
.chat{flex:1;min-width:0;display:flex;flex-direction:column;background:var(--chat-bg);min-height:0;position:relative}
.chead{height:50.4px;flex:none;display:flex;align-items:center;gap:9.45px;padding:0 12.6px;
  background:var(--list-bg);min-width:0}
.ctitle{font-size:12.5px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;flex:none;max-width:200px}
.cbrief{flex:none;font-size:11px;color:var(--muted);padding:2.1px 6.3px;max-width:200px;
  white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.cbrief:hover{background:var(--panel);color:var(--text)}
.cinfo{flex:none;font-size:11px;color:var(--muted);white-space:nowrap}
.cgrow{flex:1;min-width:0}
.cbtn{flex:none;display:flex;align-items:center;gap:5.25px;height:29.4px;padding:0 10.5px;
  border:1px solid var(--line);background:var(--panel);font-size:12px;color:var(--text2);
  white-space:nowrap;cursor:pointer}
.cbtn:hover{background:var(--hover)}
.cbtn.only{padding:0 8.4px}
.cbtn.navbtn{color:var(--text);border-color:var(--text2)}
.cbtn.fa{padding:0 8.4px;overflow:visible}
.kb{flex:none;white-space:nowrap;font-family:mono;font-size:9px;padding:0 3px;
  line-height:15px;height:15px;border:1px solid var(--line2);color:var(--muted);margin-left:2px}
.cbody{flex:1;min-height:0;overflow-y:auto;padding:8.4px 0}
.cbody::-webkit-scrollbar{width:8px}
.cbody::-webkit-scrollbar-thumb{background:rgba(20,21,15,.18)}
.msg{display:flex;padding:4.2px 12.6px}
.msg.me{justify-content:flex-end}
.bubble{max-width:504px;padding:8.4px 12.6px;font-size:12.5px;line-height:1.55;
  border:1px solid var(--line2)}
.bme{background:var(--bubble-me);border-color:var(--line2)}
.bot{background:var(--bubble-other);border-color:var(--line2)}
.tool{border:1px solid var(--line);max-width:504px;background:var(--panel)}
.tool-h{display:flex;gap:8.4px;align-items:center;padding:3.15px 8.4px;
  border-bottom:1px solid var(--line2);font-family:mono;font-size:10.5px}
.tt{color:var(--text);flex:none}
.tc{color:var(--muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.tool-b{padding:6.3px 8.4px;font-family:mono;font-size:10.5px;color:var(--text2);line-height:1.6}

/* 输入区 */
.composer{flex:none;background:var(--hover);padding:8.4px 10.5px 10.5px}
.ccard{background:var(--panel);border:1px solid rgba(0,0,0,.05);
  box-shadow:0 1px 3px rgba(0,0,0,.08)}
.cwell{padding:10.5px 12.6px 4.2px;font-size:13.5px;line-height:20px;color:var(--faint);min-height:44px}
.ctools{display:flex;align-items:center;gap:2.1px;padding:2.1px 8.4px 8.4px}
.cicon{width:29.4px;height:29.4px;display:grid;place-items:center;color:var(--muted)}
.cicon.on{color:var(--text)}
.cicon:hover{background:var(--hover);color:var(--text)}
.send{height:27.3px;padding:0 12.6px;display:grid;place-items:center;background:var(--text);
  color:#fff;font-size:12.5px;margin-left:6.3px}

/* 收起后的状态（body[data-open="0"] 生效） */
body[data-open="0"] .nav{display:none}
body[data-open="0"] .rail .rb.navpage{display:none}

/* 聊天区顶栏那几颗「只在收起后出现」的键 */
.open-a,.navbtn .lbl{display:none}
body[data-open="0"] .open-a{display:flex}
body[data-open="0"][data-v="3"] .navbtn .lbl{display:inline}

/* 方案 1：收起后浮在左边缘那颗 */
body[data-open="0"][data-v="1"] .open-a{order:-1;color:var(--text2)}

/* 方案 3：顶栏那颗收起后变淡、加一道斜杠（还在原地） */
body[data-open="0"][data-v="3"] .navbtn{color:var(--faint);border-color:var(--line2)}
.navbtn .lbl::after{content:" \203A";color:var(--muted)}
body[data-open="0"][data-v="3"] .navbtn:hover{color:var(--text);border-color:var(--text)}

/* 方案 4：细边把手 */
.edge{display:none}
body[data-open="0"][data-v="4"] .edge{display:flex;position:absolute;left:336px;top:0;bottom:0;width:7px;
  background:var(--panel-alt);border-right:1px solid var(--line2);cursor:pointer;z-index:3;
  align-items:center;justify-content:center;color:var(--faint)}
body[data-open="0"][data-v="4"] .edge:hover{color:var(--text);background:var(--panel)}

/* 方案 5：图标条上多出来的那颗 */
.rail .rb.navpage{display:none}
body[data-open="0"][data-v="5"] .rail .rb.navpage{display:grid;color:var(--text);
  background:var(--sidebar-open)}

/* 方案 6：分隔线上那颗 */
.seam{display:none}
body[data-open="0"][data-v="6"] .seam{display:grid;position:absolute;left:calc(56px + 280px - 9px);
  top:50%;transform:translateY(-50%);width:18px;height:18px;place-items:center;
  background:var(--panel);border:1px solid var(--line2);color:var(--muted);cursor:pointer;z-index:4}
body[data-open="0"][data-v="6"] .seam:hover{color:var(--text);border-color:var(--text)}

/* 方案 8：收成 40px 日期窄条 */
.strip{display:none}
body[data-open="0"][data-v="8"] .strip{display:flex;width:40px;flex:none;flex-direction:column;
  align-items:center;gap:10.5px;padding:10.5px 0;background:var(--panel-alt);
  border-right:1px solid var(--line2);cursor:pointer}
.strip .sd{writing-mode:vertical-rl;font-size:11px;color:var(--muted);letter-spacing:.06em}
.strip .sd.on{color:var(--text);font-weight:500}
.strip:hover .sd{color:var(--text)}

/* 方案 9：左边缘热区 + 滑出 */
.hot{display:none}
body[data-open="0"][data-v="9"] .hot{display:block;position:absolute;left:336px;top:0;bottom:0;width:3px;
  background:var(--line2);z-index:5}
body[data-open="0"][data-v="9"] .hot:hover{background:var(--text)}
.slider{display:none}
body[data-open="0"][data-v="9"] .slider{display:flex;position:absolute;left:-240px;top:0;bottom:0;
  width:240px;transition:left .16s ease-out;z-index:6;box-shadow:2px 0 14px rgba(0,0,0,.16)}
/* 滑出用 JS 的 .show 切，不用 :hover —— 截图/无鼠标环境里得稳定停在收起态。 */
body[data-open="0"][data-v="9"] .slider.show{left:336px}
body[data-open="0"][data-v="9"] .hot::after{content:"";position:absolute;inset:0}
body[data-open="0"][data-v="9"] .slider .nav{display:flex;width:240px;height:100%}

/* 方案 10：键盘提示那颗 */
body[data-open="0"][data-v="10"] .kb-hint{color:var(--muted);border-color:var(--line2)}
body[data-open="0"][data-v="10"] .kb-hint:hover{color:var(--text);border-color:var(--text)}
"""


JS = """
const PLANS = __PLANS__;
const body = document.body;
const chips = document.getElementById('vchips');
const win = document.getElementById('win');

function paint(v){
  body.dataset.v = v;
  win.innerHTML = PLANS[v].html;
  document.getElementById('lname').textContent = v + ' · ' + PLANS[v].name;
  document.getElementById('ldesc').textContent = PLANS[v].desc;
  [...chips.children].forEach(b => b.classList.toggle('on', b.dataset.v === v));
  wire();
}

function wire(){
  // 方案 9：鼠标靠到会话列右缘那条线上才滑出目录（overlay，不挤宽度）。
  const hot = win.querySelector('.hot');
  const slider = win.querySelector('.slider');
  if (hot && slider){
    let t = 0;
    hot.addEventListener('mouseenter', () => { clearTimeout(t); slider.classList.add('show'); });
    hot.addEventListener('mouseleave', () => { t = setTimeout(() => slider.classList.remove('show'), 120); });
    slider.addEventListener('mouseenter', () => clearTimeout(t));
    slider.addEventListener('mouseleave', () => slider.classList.remove('show'));
  }
  // 方案自己的收起键 / 重开键，全部只切 body[data-open]，不存任何东西。
  win.querySelectorAll('[data-fold]').forEach(el => {
    el.addEventListener('click', e => { e.stopPropagation(); setOpen(false); });
  });
  win.querySelectorAll('[data-open]').forEach(el => {
    el.addEventListener('click', e => { e.stopPropagation(); setOpen(true); });
  });
}

function setOpen(on){
  body.dataset.open = on ? '1' : '0';
  document.querySelectorAll('.vstate button').forEach(b =>
    b.classList.toggle('on', (b.dataset.open === '1') === on));
  const w = on ? 704 : 944;
  document.getElementById('wval').innerHTML = w + 'px' + (on ? '' : ' <em>+240</em>');
}

function mkChips(){
  Object.keys(PLANS).forEach(v => {
    const b = document.createElement('button');
    b.dataset.v = v;
    b.textContent = v + ' · ' + PLANS[v].name;
    b.onclick = () => paint(v);
    chips.appendChild(b);
  });
}

mkChips();
// 支持 #v=3&open=0，方便单独截图审某一套（不影响双击直接打开）。
const hp = new URLSearchParams(location.hash.replace(/^#/, ''));
paint(PLANS[hp.get('v')] ? hp.get('v') : '1');
setOpen(hp.get('open') === '1');
"""


def build_plan(no: str) -> str:
    """一套方案的完整窗口 HTML。"""
    name, desc, fold_btn, open_btn = PLANS[no]
    rail_icons = "".join(
        f'<span class="rb{" on" if n == "chats" else ""}">{svg(n, 24, 1.7)}</span>'
        for n in ["chats", "templates", "triggers", "resources", "elements", "data"]
    )
    # 方案 5 把目录做成图标条上的一颗
    navpage = f'<span class="rb navpage" data-open="1">{svg("history", 22, 1.7)}</span>'
    rail = (
        rail_icons[: len(rail_icons) // 2]  # 不精确切分，下面重排更稳
    )
    icons = ["chats", "templates", "triggers", "resources", "elements", "data"]
    rail = "".join(
        f'<span class="rb{" on" if n == "chats" else ""}">{svg(n, 24, 1.7)}</span>'
        + (navpage if n == "chats" else "")
        for n in icons
    ) + f'<span class="grow"></span><span class="rb">{svg("menu", 20, 1.8)}</span>'

    # 方案 2 的开关钉在搜索行（那颗 + 旁边再加一颗，不顶掉新建入口）
    head_right = f'<span class="plus">{svg("plus", 15, 2)}</span>'
    if no == "2":
        head_right += (
            f'<span class="head-open" data-open="1" title="目录列">{svg("sidebar", 15)}</span>'
        )

    # 目录列头那颗收起键：只有方案 2 没有（它的开关在会话列头上）
    nav_head_btn = fold_btn.replace('<span class="tg-ico"', '<span class="tg-ico" data-fold="1"') if fold_btn else ""

    # 聊天区顶栏的重开键
    chat_open = ""
    if no == "1":
        # 收起后浮在左边缘（原目录列的位置），收起前不出现 —— 收起键在列头上。
        chat_open = f'<span class="cbtn fa open-a" data-open="1" title="展开目录">{svg("chevR", 15, 2)}</span>'
    elif no == "3":
        chat_open = (
            f'<span class="cbtn navbtn" data-open="1">{svg("sidebar", 15)}'
            f'<span class="lbl">目录</span></span>'
        )
    elif no == "7":
        # 不新开入口：复用顶栏那颗（点开抽屉，抽屉顶上有目录列开关）。
        chat_open = (
            f'<span class="cbtn navbtn" data-open="1" title="点开抽屉，抽屉顶上给目录列一个开关">'
            f'{svg("history", 15)} 历史与目录</span>'
        )
    elif no == "10":
        chat_open = (
            f'<span class="cbtn fa kb-hint" data-open="1">{svg("chevR", 15, 2)}'
            f'<span class="kb">Ctrl+\\</span></span>'
        )

    # 方案 7 把顶栏那颗「历史与目录」本身换成可点的，不再多画一颗。
    pane = chat_pane("" if no == "7" else chat_open, chat_open if no == "7" else "")

    # `before_chat`：挤进版的窄条要占在目录列的位置（flex 顺序里在聊天区前面）。
    # `overlay`：absolute，挂在窗口/聊天区上面，不参与排布。
    before_chat = ""
    overlay = ""
    if no == "4":
        overlay = f'<div class="edge" data-open="1">{svg("chevR", 12, 2)}</div>'
    if no == "6":
        overlay = f'<div class="seam" data-open="1">{svg("chevR", 12, 2)}</div>'
    if no == "8":
        before_chat = (
            '<div class="strip" data-open="1">'
            '<span class="sd on">今天</span><span class="sd">昨天</span><span class="sd">11-20</span>'
            "</div>"
        )
    if no == "9":
        overlay = '<div class="hot"></div><div class="slider">' + nav_column(nav_head_btn) + "</div>"

    return (
        f'<div class="rail">{rail}</div>'
        '<div class="col"><div class="head">'
        f'<div class="box">{svg("search", 14, 2)}<span class="q">搜索会话</span><span class="n">12</span></div>'
        f"{head_right}</div>"
        f'<div class="list">{session_rows()}</div></div>'
        + nav_column(nav_head_btn)
        + before_chat
        + pane
        + overlay
    )


def main() -> None:
    fonts = dict(
        M400=b64(FONTS / "manrope-400.ttf"),
        M500=b64(FONTS / "manrope-500.ttf"),
        M700=b64(FONTS / "manrope-700.ttf"),
        J400=b64(FONTS / "jetbrainsmono-400.ttf"),
    )
    fonts_css = "".join(
        f"@font-face{{font-family:{fam};src:url(data:font/ttf;base64,{fonts[key]}) format('truetype');font-weight:{w};font-style:normal}}\n"
        for key, fam, w in [
            ("M400", "manrope", 400),
            ("M500", "manrope", 500),
            ("M700", "manrope", 700),
            ("J400", "mono", 400),
        ]
    )

    plans_js = "{"
    for v, (name, desc, _f, _o) in PLANS.items():
        h = build_plan(v).replace("\\", "\\\\").replace("`", "\\`").replace("${", "\\${")
        plans_js += f'"{v}":{{name:`{name}`,desc:`{desc}`,html:`{h}`}},'
    plans_js += "}"

    first = PLANS["1"]

    html = f"""<!doctype html>
<html lang="zh-CN" data-open="0" data-v="1">
<head>
<meta charset="utf-8">
<title>「你问过的」目录列怎么收起来 · 10 套</title>
<style>
{fonts_css}
{BASE_CSS}
</style>
</head>
<body data-v="1" data-open="0">

<div class="topbar">
  <h1>目录列（你问过的 · 240px）折叠 · 10 套</h1>
  <div class="vchips" id="vchips"></div>
  <div class="vstate">
    <span>状态</span>
    <button data-open="1" onclick="setOpen(true)">收起前（三列）</button>
    <button data-open="0" onclick="setOpen(false)">收起后（两列）</button>
  </div>
</div>
<div class="legend">
  <b id="lname">1 · {first[0]}</b>
  <span id="ldesc">{first[1]}</span>
  <span>· 聊天区宽 <span class="w" id="wval">944px <em>+240</em></span>（1280 窗口）</span>
</div>

<div class="stage">
  <div class="win" id="win"></div>
</div>

<script>
{JS.replace("__PLANS__", plans_js)}
</script>
</body>
</html>
"""
    OUT.write_text(html, encoding="utf-8")
    print(f"写出 {OUT}  {len(html) / 1024:.0f} KB")


if __name__ == "__main__":
    main()
