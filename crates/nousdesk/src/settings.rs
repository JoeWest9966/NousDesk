//! 左栏底部的「≡ 更多」菜单，和它打开的设置页（占右栏整页）。
//!
//! 菜单只放**真能点**的条目：设置 / 重新连接 / 打开配置文件夹 / 版本信息。
//! 不出「消息通知」「快捷键」「退出登录」这种假入口 —— 没实现的东西摆在那儿，
//! 用户点一次就等于被晃一次。
//!
//! 设置里只有 `host` 一个可编辑项。引擎地址**就这一个**，不再从别处解析。
//! token 走环境变量 / 配置文件 / token 文件，见 README。

// 主题接线：所有硬编码色 / 尺寸都走这里。`t()` 取的是 `Desktop::render`
// 每帧从 `ActiveSkin` 拍下来的帧内快照，不是第二个真相。
fn t() -> crate::theme::Skin { crate::theme::cur() }

/// Desk#17：设置页「默认模型」这一行的**纯状态**（渲染和点击都读它）。
/// `models` = `GET /v1/models` 的结果；`gate_reason` = capability 给的人话理由原文
/// （来自 `Desktop::endpoint_disabled_reason` 通道，UI 不自己判 code）。
pub(crate) struct DefaultModelRow {
    pub enabled: bool,
    /// 当前默认模型 key `provider/modelId`（`None` = 编目里没指）。
    pub current: Option<String>,
    /// 可选项，同样是 key。空 = 编目空。
    pub items: Vec<String>,
    /// 不可用时给人看的一句人话；可用时 `None`。
    pub reason: Option<String>,
}

pub(crate) fn default_model_row(
    models: Option<&nous_engine::types::Models>,
    gate_reason: Option<String>,
) -> DefaultModelRow {
    if let Some(reason) = gate_reason {
        return DefaultModelRow {
            enabled: false,
            current: None,
            items: vec![],
            reason: Some(reason),
        };
    }
    let Some(models) = models else {
        return DefaultModelRow {
            enabled: false,
            current: None,
            items: vec![],
            reason: Some("没连上引擎，读不到模型编目".into()),
        };
    };
    let items: Vec<String> = models
        .items
        .iter()
        .map(|m| format!("{}/{}", m.provider, m.model_id))
        .collect();
    if items.is_empty() {
        return DefaultModelRow {
            enabled: false,
            current: None,
            items,
            reason: Some("引擎没有模型编目".into()),
        };
    }
    DefaultModelRow {
        enabled: true,
        current: models.default_key(),
        items,
        reason: None,
    }
}

/// 连接页那句查找顺序。Linux 只做 Linux，这里只写用户真正会遇到的路径。
pub(crate) const CONFIG_PATH_HINT: &str =
    "查找顺序：NOUS_DESKTOP_CONFIG → exe 旁 desktop.toml → ~/.config/nousdesk/";

use gpui_kit::assets::IconName;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
// 用 gpui-base 那个原始 TextView（和 app.rs 同一套），不是兼容包装。
use gpui_kit::base::text::TextView;

use nous_engine::media::ColorMode;

use crate::app::Desktop;
use crate::config::Config;


/// 关于页的二级菜单。默认「概览」，插件页独立成页（demo 01）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AboutTab {
    Overview,
    Plugins,
}

/// 原 `MUTED = 0x999999`；由 muted 这个语义槽接管。
fn muted() -> u32 { t().p.muted }
/// 原 `FAINT = 0xaaaaaa`；由 faint 这个语义槽接管。
fn faint() -> u32 { t().p.faint }
/// 原 `BAD = 0xd32f2f`；由 danger 这个语义槽接管。
fn bad() -> u32 { t().p.danger }
/// 原 `GOOD = 0x079c50`；由 ok 这个语义槽接管。
fn good() -> u32 { t().p.ok }
/// 原 `RAIL_DARK = 0x2e2e2e`；由 sidebar 这个语义槽接管。
fn rail_dark() -> u32 { t().p.sidebar }

/// 设置页左边那几项。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    Connection,
    /// 一套皮。现在只有「默认」，卡片由 `theme::ThemeName::ALL` 生成。
    Theme,
    /// 哪些事该响。走的是 `sound.rs` 的 `Prefs`，落盘在 `sound.toml`。
    Sound,
    /// 头像长什么样：图层组合 + 逐层配色。素材在元素库（`avatar.rs`），
    /// 偏好落盘在 `avatar.toml`。
    Avatar,
    About,
}

impl Desktop {
    // ── 菜单状态 ────────────────────────────────────────────

    pub(crate) fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_open = !self.menu_open;
        cx.notify();
    }

    pub(crate) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu_open {
            self.menu_open = false;
            cx.notify();
        }
    }

    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.menu_open = false;
        self.archive_open = false;
        self.settings_open = true;
        self.settings_msg = None;
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.settings_msg = None;
        // 文档跟着引擎版本走：关掉设置页就把缓存清了，换引擎重连后不会读到上一版的正文。
        self.plugin_doc.reset();
        // 关系图同理：图是「某个引擎 release 的产物」，跨引擎不能复用。
        self.plugin_graph.reset();
        cx.notify();
    }

    // ── 菜单 ────────────────────────────────────────────────

    /// 菜单浮层：一层透明罩子（点空白收起）+ 菜单本体。
    ///
    /// 罩子必须排在菜单**之前**画，GPUI 是后者盖前者。
    pub(crate) fn render_menu_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let scrim = div()
            .id(ElementId::Name("menu-scrim".into()))
            .absolute()
            .inset_0()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_menu(cx)));

        div()
            .absolute()
            .inset_0()
            .child(scrim)
            .child(self.menu_body(cx))
            .into_any_element()
    }

    fn menu_body(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            .left(t().d(58.))
            .bottom(t().d(14.))
            .w(t().d(266.))
            .flex()
            .flex_col()
            .bg(rgb(t().p.panel))
            .rounded(t().r(9.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line))
            .shadow_lg()
            .overflow_hidden()
            .child(self.menu_header())
            .child(
                div()
                    .p(t().d(6.))
                    .child(group_label("应用"))
                    .child(menu_row(
                        "menu-settings",
                        IconName::Settings,
                        "设置",
                        true,
                        cx.listener(|this, _: &ClickEvent, _, cx| this.open_settings(cx)),
                    ))
                    .children(
                        self.disabled_reason(crate::capability::Feature::Presets)
                            .map(|reason| {
                                menu_row(
                                    "menu-templates-disabled",
                                    IconName::BookUser,
                                    format!("模板 · {reason}"),
                                    false,
                                    |_, _, _| {},
                                )
                            }),
                    )
                    .children(
                        self.disabled_reason(crate::capability::Feature::Triggers)
                            .map(|reason| {
                                menu_row(
                                    "menu-triggers-disabled",
                                    IconName::Bolt,
                                    format!("触发器 · {reason}"),
                                    false,
                                    |_, _, _| {},
                                )
                            }),
                    )
                    // `needs_credentials` 是四个 code 里唯一要人去做事的：
                    // 给一个真能点的「去设置」，别只写一句人话让人自己找。
                    .children(
                        [
                            crate::capability::Feature::Presets,
                            crate::capability::Feature::Archive,
                            crate::capability::Feature::Combos,
                            crate::capability::Feature::Triggers,
                        ]
                        .into_iter()
                        .any(|f| {
                            self.disabled_code(f)
                                == Some(nous_engine::ReasonCode::NeedsCredentials)
                        })
                        .then(|| {
                            menu_row(
                                "menu-needs-credentials",
                                IconName::Settings,
                                "去设置凭证",
                                true,
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.settings_tab = SettingsTab::Connection;
                                    this.open_settings(cx);
                                }),
                            )
                        }),
                    )
                    .child(menu_row(
                        "menu-archive",
                        IconName::Archive,
                        self.disabled_reason(crate::capability::Feature::Archive)
                            .map(|r| format!("归档库 · {r}"))
                            .unwrap_or_else(|| "归档库".to_string()),
                        self.feature_enabled(crate::capability::Feature::Archive),
                        cx.listener(|this, _: &ClickEvent, _, cx| this.open_archive(cx)),
                    )),
            )
            .child(
                div()
                    .p(t().d(6.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(group_label("连接"))
                    .child(menu_row(
                        "menu-reconnect",
                        IconName::RefreshCw,
                        if self.loading {
                            "连接中…"
                        } else {
                            "重新连接"
                        },
                        !self.loading,
                        cx.listener(|this, _: &ClickEvent, _, cx| this.connect(cx)),
                    ))
                    .child(menu_row(
                        "menu-reveal-config",
                        IconName::FolderOpen,
                        "打开配置文件夹",
                        true,
                        |_, _, _| reveal_config(),
                    )),
            )
            .child(
                div()
                    .p(t().d(6.))
                    .border_t(t().d(1.))
                    .border_color(rgb(t().p.line_soft))
                    .child(group_label("关于"))
                    .child(info_row("版本", format!("v{}", env!("CARGO_PKG_VERSION"))))
                    .child(info_row(
                        "引擎",
                        self.engine_node.clone().unwrap_or_else(|| "未知".into()),
                    ))
                    .child(info_row(
                        "服务",
                        self.caps
                            .as_ref()
                            .map(|c| c.server.name.clone())
                            .unwrap_or_else(|| "未知".into()),
                    ))
                    .child(info_row(
                        "引擎版本",
                        self.caps
                            .as_ref()
                            .map(|c| c.server.version.clone())
                            .unwrap_or_else(|| "未知".into()),
                    ))
                    .child(info_row(
                        "合同",
                        self.caps
                            .as_ref()
                            .map(|c| format!("v{}", c.contract))
                            .unwrap_or_else(|| "未知".into()),
                    )),
            )
            .into_any_element()
    }

    fn menu_header(&self) -> AnyElement {
        let (text, color) = if self.loading {
            ("连接中…".to_string(), muted())
        } else if self.error.is_some() {
            ("连不上 · 去设置看看".to_string(), bad())
        } else {
            ("已连接".to_string(), good())
        };

        div()
            .flex()
            .items_center()
            .gap(t().d(10.))
            .p(t().d(14.))
            .bg(rgb(t().p.list_bg))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(t().d(36.))
                    .rounded(t().r(6.))
                    .bg(rgb(rail_dark()))
                    .text_color(rgb(t().p.on_accent))
                    .child("N"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(t().d(2.))
                    .child(div().text_size(t().fs(13.)).child("NousDesk"))
                    .child(div().text_size(t().fs(11.)).text_color(rgb(color)).child(text)),
            )
            .into_any_element()
    }

    // ── 设置页（右栏整页） ──────────────────────────────────

    pub(crate) fn render_settings(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .bg(rgb(t().p.panel))
            .child(self.settings_header(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(t().d(0.))
                    .child(self.settings_nav(cx))
                    .child(self.settings_pane(window, cx)),
            )
            .into_any_element()
    }

    fn settings_header(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(t().d(10.))
            .h(t().d(48.))
            .flex_none()
            .px(t().d(14.))
            .bg(rgb(t().p.list_bg))
            .border_b(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .child(
                // 返回：回到聊天区。左栏列表一直在，这里只收起右栏这一页。
                div()
                    .id(ElementId::Name("settings-back".into()))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_settings(cx)))
                    .flex()
                    .items_center()
                    .gap(t().d(4.))
                    .px(t().d(6.))
                    .py(t().d(4.))
                    .rounded(t().r(5.))
                    .text_size(t().fs(12.))
                    .text_color(rgb(t().p.text_2))
                    .hover(|el| el.bg(rgb(t().p.line_soft)))
                    .child(Icon::new(IconName::ArrowLeft).with_size(Size::Size(t().d(14.))))
                    .child("返回聊天"),
            )
            .child(div().w(t().d(8.)))
            .child(div().text_size(t().fs(13.)).child("设置"))
            .child(div().flex_1())
            .into_any_element()
    }

    fn settings_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        // 「头像」在主题后：两者都是「长什么样」，跟声音（响不响）分开。
        let mut tabs = vec![
            (SettingsTab::Connection, "连接"),
            (SettingsTab::Theme, "主题"),
            (SettingsTab::Avatar, "头像"),
            (SettingsTab::Sound, "声音"),
            (SettingsTab::About, "关于"),
        ];
        // 右上的版本开关允许把「头像」挪到最后（只在这次运行里重排，偏好照样记下来）。
        if self.avatar_prefs.rail_last {
            let avatar = tabs.remove(2);
            tabs.push(avatar);
        }
        let items: Vec<AnyElement> = tabs
            .into_iter()
            .map(|(tab, label)| {
                let on = self.settings_tab == tab;
                div()
                    .id(ElementId::Name(format!("settings-tab-{label}").into()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.settings_tab = tab;
                        cx.notify();
                    }))
                    .px(t().d(10.))
                    .py(t().d(8.))
                    .rounded(t().r(6.))
                    .text_size(t().fs(12.5))
                    .when(on, |el| {
                        el.bg(rgb(t().p.accent_soft))
                            .text_color(rgb(t().p.accent))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!on, |el| {
                        el.text_color(rgb(t().p.text_2)).hover(|h| h.bg(rgb(t().p.line_soft)))
                    })
                    .child(label)
                    .into_any_element()
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap(t().d(2.))
            .w(t().d(170.))
            .flex_none()
            .p(t().d(10.))
            .bg(rgb(t().p.panel_alt))
            .border_r(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .children(items)
            .into_any_element()
    }

    fn settings_pane(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // 窄窗（半屏）时右栏只剩一百多像素：内边距收一收，别让「卡片最小宽 + 内边距」
        // 又把页面撑出窗口（坑.md 57）。
        let narrow = window.viewport_size().width.as_f32() < 900.;
        let viewport_w = window.viewport_size().width.as_f32();
        let pad = if narrow { t().d(14.) } else { t().d(22.) };
        let body: AnyElement = match self.settings_tab {
            SettingsTab::Connection => self.connection_pane(cx),
            SettingsTab::Theme => self.theme_pane(cx),
            SettingsTab::Sound => self.sound_pane(cx),
            SettingsTab::Avatar => self.avatar_pane(cx),
            SettingsTab::About => self.about_pane(narrow, viewport_w, cx),
        };

        div()
            // `on_hover` 挂在 `Stateful` 上：先给 id。
            .id(ElementId::Name("settings-viewport".into()))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(t().d(0.))
            // 鼠标在这块内容上 → 滚动条出现（和会话列表/聊天区同一套：平时一条线都没有）。
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.bar_hover(crate::app::Bar::Settings, *hovered, cx)
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .min_w(t().d(0.))
                    .id(ElementId::Name("settings-scroll".into()))
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_scroll)
                    .p(pad)
                    .child(body),
            )
            .child(crate::app::scrollbar::overlay(
                "settings-scrollbar",
                &self.settings_scroll,
                self.bar(crate::app::Bar::Settings).0,
                self.bar(crate::app::Bar::Settings).1,
            ))
            .children(self.plugin_copy_overlay(cx))
            .into_any_element()
    }

    /// Desk#25 · 复制插件信息：预览 → 复制。只复制客户端已知字段；
    /// 三条出口（关掉 / Esc / 点遮罩）由 `close_plugin_copy` 统一收。
    fn plugin_copy_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let name = self.plugin_copy.as_deref()?;
        let t = t();
        let module = self.caps.as_ref()?.modules.iter().find(|m| m.name == name)?;
        let enabled = *self
            .caps
            .as_ref()
            .and_then(|caps| caps.modules.iter().find(|m| m.name == name))
            .map(|m| &m.enabled)
            .unwrap_or(&module.enabled);
        let text = crate::plugin_info::plugin_info_text(
            module,
            enabled,
            &self.update_check.story(name),
            &self.caps.as_ref()?.server.version,
            self.caps.as_ref()?.contract,
        );
        let scrim = div()
            .id(ElementId::Name("about-copy-scrim".into()))
            .absolute()
            .inset_0()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_plugin_copy(cx)));
        let copy = text.clone();
        Some(
            div()
                .absolute()
                .inset_0()
                .child(scrim)
                .child(
                    div()
                        .id(ElementId::Name("about-copy-modal".into()))
                        .absolute()
                        .left(t.d(50.))
                        .top(t.d(50.))
                        .w(t.d(560.))
                        .max_w(t.d(560.))
                        .p(t.d(20.))
                        .bg(rgb(t.p.panel))
                        .border(t.d(1.))
                        .border_color(rgb(t.p.line))
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.stop_propagation()))
                        .flex()
                        .flex_col()
                        .gap(t.d(12.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(div().text_size(t.fs(15.)).child("复制插件信息"))
                                .child(
                                    div()
                                        .id(ElementId::Name("about-copy-close".into()))
                                        .px(t.d(8.))
                                        .py(t.d(3.))
                                        .text_size(t.fs(12.))
                                        .text_color(rgb(muted()))
                                        .hover(|h| h.bg(rgb(t.p.line_soft)))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.close_plugin_copy(cx)
                                        }))
                                        .child("✕"),
                                ),
                        )
                        .child(
                            div()
                                .text_size(t.fs(11.))
                                .text_color(rgb(faint()))
                                .child("贴到 issue 或对话里。只含客户端已知字段。"),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(t.d(280.))
                                .p(t.d(10.))
                                .bg(rgb(t.p.code_bg))
                                .border(t.d(1.))
                                .border_color(rgb(t.p.line_soft))
                                .child(
                                    TextView::markdown(
                                        ElementId::Name("about-copy-text".into()),
                                        text.clone(),
                                    )
                                    .selectable(true)
                                    .text_size(t.fs(11.5))
                                    .text_color(rgb(t.p.text_2))
                                    .style(crate::md::md_style()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(t.d(8.))
                                .child(
                                    div()
                                        .id(ElementId::Name("about-copy-cancel".into()))
                                        .px(t.d(10.))
                                        .py(t.d(4.))
                                        .border(t.d(1.))
                                        .border_color(rgb(t.p.line_soft))
                                        .text_size(t.fs(11.5))
                                        .text_color(rgb(t.p.text_2))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.close_plugin_copy(cx)
                                        }))
                                        .child("关掉"),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name("about-copy-now".into()))
                                        .px(t.d(12.))
                                        .py(t.d(4.))
                                        .bg(rgb(t.p.accent))
                                        .text_color(rgb(t.p.on_accent))
                                        .text_size(t.fs(11.5))
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                            cx.write_to_clipboard(
                                                gpui::ClipboardItem::new_string(copy.clone()),
                                            );
                                            this.close_plugin_copy(cx);
                                            cx.notify();
                                        }))
                                        .child("复制这段"),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn close_plugin_copy(&mut self, cx: &mut Context<Self>) {
        if self.plugin_copy.take().is_some() {
            cx.notify();
        }
    }

    /// 「头像」页：一套图层组合 + 两种模式（随机整张同色 / 逐层配色）。
    ///
    /// 版面照 demo 选中的那一版（`demo/avatar-settings`）：顶上状态条（端点 + 公式 + 自检），
    /// 中间是大头像与设计串，下面按层铺缩略图，底部是落到会话行的样子。
    /// 数据全走 `avatar.rs` 的缓存；这里只画、只发起请求。
    fn avatar_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = t();
        // 元素库还没读过 → 拉一次（只走一次 GET，元素页共用同一份数据与缓存）。
        if self.elements_state.data.is_none() && !self.elements_state.loading {
            self.load_elements(false, cx);
        }
        let sets = self.avatar_set_ids();
        let package = self.avatar_prefs.set_id(&sets).to_string();
        let mode = if self.avatar_prefs.per_layer { ColorMode::Layer } else { ColorMode::Whole };
        let seed = self.avatar_seed.to_string();

        if !package.is_empty() && !self.avatars.asked(&package) {
            self.avatar_load_package(package.clone(), cx);
        }
        let picked = crate::avatar::preview_layers(&self.avatars, &package, &seed, mode, &self.avatar_picks);
        if let Some(picked) = picked.as_deref() {
            self.avatar_load_layers(package.clone(), picked.to_vec(), cx);
        }
        let info = self.avatars.package(&package).cloned();
        let design = picked
            .as_deref()
            .map(|p| crate::avatar::AvatarCache::design(&package, p))
            .unwrap_or_else(|| {
                if package.is_empty() {
                    "（元素库里还没有 imagery 组）".into()
                } else if self.avatars.asked(&package) && info.is_none() {
                    format!("{package}：这个包没有可用的图层")
                } else {
                    format!("{package} 载入中…")
                }
            });

        div()
            .flex()
            .flex_col()
            .gap(t.d(14.))
            .min_w(t.d(0.))
            .max_w(t.d(640.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(t.d(10.))
                    .child(div().text_size(t.fs(15.)).child("头像"))
                    .child(div().flex_1())
                    .child(self.avatar_rail_toggle(cx)),
            )
            .child(
                div()
                    .text_size(t.fs(11.5))
                    .text_color(rgb(t.p.muted))
                    .child("对话、模板、触发器、扩展共用同一套图像集；挑图只写「种子」，不存图片文件。每一层可以各自一个颜色。"),
            )
            .child(self.avatar_status(&package, info.as_ref()))
            .child(self.avatar_mode_row(cx))
            .child(self.avatar_hero_card(&package, &seed, mode, picked.as_deref(), &design, cx))
            .child(self.avatar_layers(&package, picked.as_deref(), cx))
            .child(self.avatar_sets(&sets, &package, cx))
            .child(self.avatar_inbox(&seed, mode))
            .children(self.message_view(t))
            .child(
                div()
                    .text_size(t.fs(10.5))
                    .text_color(rgb(t.p.faint))
                    .child("图层来自元素库 imagery 组；这一页的选择存在 ~/.config/nousdesk/avatar.toml。"),
            )
            .into_any_element()
    }

    /// 元素库 imagery 组里那些套的包 id（顺序照引擎回包，不重排）。
    pub(crate) fn avatar_set_ids(&self) -> Vec<String> {
        self.elements_state
            .data
            .as_ref()
            .and_then(|data| data.groups.iter().find(|g| g.id == "imagery"))
            .and_then(|g| g.fields.as_ref())
            .and_then(|fields| fields.get("packages"))
            .and_then(|packages| packages.as_array())
            .map(|packages| {
                packages
                    .iter()
                    .filter_map(|id| id.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 左轨顺序的开关（demo 的右上角那对）。
    fn avatar_rail_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t();
        let mut row = div()
            .flex()
            .items_center()
            .p(t.d(2.))
            .gap(t.d(2.))
            .rounded(t.r(6.))
            .bg(rgb(t.p.surface))
            .border(t.d(1.))
            .border_color(rgb(t.p.line_soft))
            .child(div().px(t.d(6.)).text_size(t.fs(10.5)).text_color(rgb(t.p.faint)).child("左轨顺序"));
        for (last, label) in [(false, "头像在主题后"), (true, "头像在最后")] {
            let on = self.avatar_prefs.rail_last == last;
            row = row.child(
                div()
                    .id(ElementId::Name(format!("avatar-rail-{last}").into()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.avatar_prefs.rail_last = last;
                        this.avatar_save_prefs(cx);
                    }))
                    .px(t.d(8.))
                    .py(t.d(3.))
                    .rounded(t.r(5.))
                    .text_size(t.fs(11.))
                    .when(on, |el| {
                        el.bg(rgb(t.p.accent_soft))
                            .text_color(rgb(t.p.accent_fg))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!on, |el| {
                        el.text_color(rgb(t.p.text_2)).hover(|h| h.bg(rgb(t.p.line_soft)))
                    })
                    .child(label),
            );
        }
        row.into_any_element()
    }

    /// 状态条：端点 + 公式版本 + 金矢量自检（跑真公式，不是写死的 7/7）。
    fn avatar_status(&self, package: &str, info: Option<&crate::avatar::PackageInfo>) -> AnyElement {
        let t = t();
        let (passed, total) = crate::avatar::self_check();
        let layers = info.map(|i| i.layers.len()).unwrap_or(0);
        let shapes: u32 = info
            .map(|i| i.layers.iter().flat_map(|l| l.shapes.iter()).map(|s| s.count).sum())
            .unwrap_or(0);
        div()
            .flex()
            .flex_col()
            .gap(t.d(3.))
            .p(t.d(9.))
            .rounded(t.r(7.))
            .bg(rgb(t.p.surface))
            .border(t.d(1.))
            .border_color(rgb(t.p.line_soft))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(t.d(10.))
                    .text_size(t.fs(10.5))
                    .text_color(rgb(t.p.muted))
                    .child("引擎端点 /v1/elements/packages/{id}/media · …/media/{layer}/[{color}/]{name}")
                    .child(format!("公式 v{}", nous_engine::media::PICK_VERSION))
                    .child(
                        div()
                            .px(t.d(5.))
                            .rounded(t.r(4.))
                            .bg(rgb(if passed == total { t.p.ok_fg } else { t.p.danger }))
                            .text_color(rgb(t.p.panel))
                            .child(format!("金矢量自检 {passed}/{total}")),
                    ),
            )
            .child(
                div()
                    .text_size(t.fs(10.5))
                    .text_color(rgb(t.p.faint))
                    .child(format!("{package} · {layers} 层 / {shapes} 张")),
            )
            .into_any_element()
    }

    /// 两种模式 + 一句当前口径。
    fn avatar_mode_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t();
        let mut row = div().flex().items_center().gap(t.d(10.));
        for (per_layer, label) in [(false, "随机组合"), (true, "人工挑选")] {
            let on = self.avatar_prefs.per_layer == per_layer;
            row = row.child(
                div()
                    .id(ElementId::Name(format!("avatar-mode-{per_layer}").into()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.avatar_prefs.per_layer = per_layer;
                        this.avatar_save_prefs(cx);
                    }))
                    .px(t.d(10.))
                    .py(t.d(5.))
                    .rounded(t.r(5.))
                    .text_size(t.fs(12.))
                    .when(on, |el| {
                        el.bg(rgb(t.p.accent_soft))
                            .text_color(rgb(t.p.accent))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!on, |el| {
                        el.text_color(rgb(t.p.text_2)).hover(|h| h.bg(rgb(t.p.line_soft)))
                    })
                    .child(label),
            );
        }
        row.child(
            div()
                .text_size(t.fs(10.5))
                .text_color(rgb(t.p.faint))
                .child(if self.avatar_prefs.per_layer {
                    "逐层配色：每层各自一个颜色"
                } else {
                    "整张同色：对齐 robohash.org"
                }),
        )
        .into_any_element()
    }

    /// 大头像卡片：图 + 设计串 + 换一张 / 复制。
    fn avatar_hero_card(
        &mut self,
        package: &str,
        seed: &str,
        mode: ColorMode,
        picked: Option<&[nous_engine::media::Picked]>,
        design: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t();
        let (show, source) = crate::avatar::HERO;
        let image = picked.and_then(|picked| crate::avatar::image(&mut self.avatars, package, picked, source));
        let tile: AnyElement = match image {
            Some(image) => img(ImageSource::Render(crate::avatar::render_image(&image.rgba)))
                .w(t.d(show as f32))
                .h(t.d(show as f32))
                .rounded(t.r(10.))
                .into_any_element(),
            None => div()
                .flex_none()
                .w(t.d(show as f32))
                .h(t.d(show as f32))
                .rounded(t.r(10.))
                .bg(rgb(t.p.surface))
                .border(t.d(1.))
                .border_color(rgb(t.p.line_soft))
                .flex()
                .items_center()
                .justify_center()
                .text_size(t.fs(28.))
                .text_color(rgb(t.p.muted))
                .child(
                    package
                        .chars()
                        .next()
                        .map(|c| c.to_uppercase().to_string())
                        .unwrap_or_default(),
                )
                .into_any_element(),
        };
        let design_owned = design.to_string();
        div()
            .flex()
            .gap(t.d(16.))
            .p(t.d(12.))
            .rounded(t.r(9.))
            .bg(rgb(t.p.panel))
            .border(t.d(1.))
            .border_color(rgb(t.p.line_soft))
            .child(tile)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(t.d(8.))
                    .flex_1()
                    .min_w(t.d(0.))
                    .child(
                        div()
                            .text_size(t.fs(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(set_title(package)),
                    )
                    .child(
                        div()
                            .p(t.d(6.))
                            .rounded(t.r(5.))
                            .bg(rgb(t.p.surface))
                            .text_size(t.fs(11.))
                            .text_color(rgb(t.p.text_2))
                            .child(design.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(t.d(8.))
                            .child(
                                div()
                                    .id(ElementId::Name("avatar-shuffle".into()))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.avatar_shuffle(cx);
                                    }))
                                    .px(t.d(10.))
                                    .py(t.d(5.))
                                    .rounded(t.r(5.))
                                    .bg(rgb(t.p.accent))
                                    .text_color(rgb(t.p.panel))
                                    .text_size(t.fs(11.5))
                                    .hover(|h| h.bg(rgb(t.p.accent_hover)))
                                    .child("换一张"),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name("avatar-copy".into()))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.settings_msg =
                                            Some((format!("设计串：{design_owned}"), false));
                                        cx.notify();
                                    }))
                                    .px(t.d(10.))
                                    .py(t.d(5.))
                                    .rounded(t.r(5.))
                                    .bg(rgb(t.p.hover))
                                    .text_color(rgb(t.p.text_2))
                                    .text_size(t.fs(11.5))
                                    .hover(|h| h.bg(rgb(t.p.line_soft)))
                                    .child("复制设计串"),
                            )
                            .child(
                                div()
                                    .text_size(t.fs(10.5))
                                    .text_color(rgb(t.p.faint))
                                    .child(format!("种子 {seed} · 取源 {source}px")),
                            ),
                    )
                    .when(picked.is_some(), |el| {
                        el.child(
                            div()
                                .text_size(t.fs(10.5))
                                .text_color(rgb(t.p.faint))
                                .child("同一个种子 + 同一套 → 永远同一张脸；换套 / 换某层的颜色会得到另一张。"),
                        )
                    }),
            )
            .into_any_element()
    }

    /// 逐层缩略图：每层一行，行首是配色点，后面是该配色下的形状。
    fn avatar_layers(
        &self,
        package: &str,
        picked: Option<&[nous_engine::media::Picked]>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t();
        let Some(info) = self.avatars.package(package) else {
            return div().into_any_element();
        };
        let mut rows = Vec::new();
        for (i, layer) in info.layers.iter().enumerate() {
            let selected = picked.and_then(|p| p.get(i));
            let color = selected.and_then(|p| p.color.clone());
            let index = selected.map(|p| p.index).unwrap_or(0);
            let dots: Vec<AnyElement> = layer
                .shapes
                .iter()
                .filter_map(|s| s.color.clone())
                .map(|c| {
                    let on = color.as_deref() == Some(c.as_str());
                    let swatch = palette_color(&c);
                    div()
                        .id(ElementId::Name(format!("avatar-dot-{i}-{c}").into()))
                        .on_click(cx.listener({
                            let package = package.to_string();
                            let c = c.clone();
                            move |this, _: &ClickEvent, _, cx| {
                                this.avatar_pick_layer(&package, i as u32, index, Some(c.clone()), cx);
                            }
                        }))
                        .w(t.d(16.))
                        .h(t.d(16.))
                        .rounded_full()
                        .bg(rgb(swatch))
                        .when(on, |el| el.border(t.d(2.)).border_color(rgb(t.p.accent)))
                        .into_any_element()
                })
                .collect();
            let count = layer
                .shapes
                .iter()
                .find(|s| s.color == color)
                .map(|s| s.count)
                .unwrap_or(0);
            let mut opts = div().flex().gap(t.d(4.)).flex_wrap();
            for shape in 0..count {
                let on = shape == index;
                opts = opts.child(
                    div()
                        .id(ElementId::Name(format!("avatar-shape-{i}-{shape}").into()))
                        .on_click(cx.listener({
                            let package = package.to_string();
                            let c = color.clone();
                            move |this, _: &ClickEvent, _, cx| {
                                this.avatar_pick_layer(&package, i as u32, shape, c.clone(), cx);
                            }
                        }))
                        .w(t.d(30.))
                        .h(t.d(30.))
                        .rounded(t.r(5.))
                        .bg(rgb(t.p.surface))
                        .border(t.d(1.))
                        .border_color(rgb(if on { t.p.accent } else { t.p.line_soft }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(t.fs(9.))
                        .text_color(rgb(t.p.faint))
                        .child(format!("{shape:02}")),
                );
            }
            rows.push(
                div()
                    .flex()
                    .items_start()
                    .gap(t.d(10.))
                    .py(t.d(5.))
                    .child(
                        div()
                            .w(t.d(52.))
                            .flex_none()
                            .text_size(t.fs(11.))
                            .text_color(rgb(t.p.muted))
                            .child(layer.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(t.d(5.))
                            .flex_1()
                            .min_w(t.d(0.))
                            .when(!dots.is_empty(), |el| {
                                el.child(div().flex().gap(t.d(5.)).children(dots))
                            })
                            .child(opts),
                    ),
            );
        }
        div().flex().flex_col().children(rows).into_any_element()
    }

    /// 换套：一排胶囊，点一下换图集。
    fn avatar_sets(&self, sets: &[String], current: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = t();
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap(t.d(6.))
            .child(div().w_full().text_size(t.fs(10.5)).text_color(rgb(t.p.faint)).child("图像集"));
        for id in sets {
            let on = id == current;
            let id_for_click = id.clone();
            row = row.child(
                div()
                    .id(ElementId::Name(format!("avatar-set-{id}").into()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.avatar_prefs.choose_set(&id_for_click);
                        this.avatar_picks.clear();
                        this.avatar_save_prefs(cx);
                    }))
                    .px(t.d(10.))
                    .py(t.d(4.))
                    .rounded(t.r(999.))
                    .border(t.d(1.))
                    .border_color(rgb(if on { t.p.accent } else { t.p.line_soft }))
                    .bg(rgb(if on { t.p.accent_soft } else { t.p.panel }))
                    .text_color(rgb(if on { t.p.accent } else { t.p.text_2 }))
                    .text_size(t.fs(11.))
                    .child(set_title(&id)),
            );
        }
        row.into_any_element()
    }

    /// 会话行预览：同一张脸放进列表的样子（28px，取 56 源）。
    fn avatar_inbox(&mut self, seed: &str, mode: ColorMode) -> AnyElement {
        let t = t();
        let rows: [(&str, &str, &str); 3] = [
            ("重构元素库的媒体目录", "把 media/<包 id>/ 的命名定成 0000.png…，别再加前缀。", "14:02"),
            ("模板编辑器 · 收尾", "终极模板里那个「来源」字段还要一行说明。", "11:47"),
            ("触发器测试回来 3 条", "sandbox 里 /tmp 构建又撞了，先记坑，不着急修。", "昨天"),
        ];
        let package = self.avatar_prefs.set_id(&self.avatar_set_ids()).to_string();
        let items: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(k, (name, preview, when))| {
                let picked = crate::avatar::preview_layers(
                    &self.avatars,
                    &package,
                    &format!("{seed}-{k}"),
                    mode,
                    &[],
                );
                let rgba = picked.as_deref().and_then(|picked| {
                    crate::avatar::image(&mut self.avatars, &package, picked, crate::avatar::INBOX.1)
                });
                let tile: AnyElement = match rgba {
                    Some(image) => img(ImageSource::Render(crate::avatar::render_image(&image.rgba)))
                        .w(t.d(crate::avatar::INBOX.0 as f32))
                        .h(t.d(crate::avatar::INBOX.0 as f32))
                        .flex_none()
                        .rounded(t.r(8.))
                        .into_any_element(),
                    None => div()
                        .flex_none()
                        .w(t.d(crate::avatar::INBOX.0 as f32))
                        .h(t.d(crate::avatar::INBOX.0 as f32))
                        .rounded(t.r(8.))
                        .bg(rgb(t.p.surface))
                        .border(t.d(1.))
                        .border_color(rgb(t.p.line_soft))
                        .into_any_element(),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(t.d(9.))
                    .px(t.d(10.))
                    .py(t.d(7.))
                    .border_b(t.d(1.))
                    .border_color(rgb(t.p.line_soft))
                    .child(tile)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(t.d(0.))
                            .child(div().text_size(t.fs(12.)).child(name))
                            .child(div().text_size(t.fs(10.5)).text_color(rgb(t.p.muted)).child(preview)),
                    )
                    .child(div().text_size(t.fs(10.5)).text_color(rgb(t.p.faint)).child(when))
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .rounded(t.r(8.))
            .border(t.d(1.))
            .border_color(rgb(t.p.line_soft))
            .bg(rgb(t.p.panel))
            .child(
                div()
                    .px(t.d(10.))
                    .pt(t.d(8.))
                    .text_size(t.fs(10.5))
                    .text_color(rgb(t.p.faint))
                    .child("会话行预览"),
            )
            .children(items)
            .into_any_element()
    }

    /// 头像那个小客户端：地址就是 `desktop.toml` 那一个，token 走 `auth` 同一个注入点。
    fn avatar_client(&self) -> Option<nous_engine::media::MediaClient> {
        let url = url::Url::parse(&self.conn.host).ok()?;
        let token = self.conn.resolve_token();
        match nous_engine::media::MediaClient::new(url, token.as_deref()) {
            Ok(client) => Some(client),
            Err(e) => {
                log::warn!("头像客户端建不起来：{e}");
                None
            }
        }
    }

    /// 偏好落盘：先写，成功了再认（与 `set_sound` 一个规矩）。
    fn avatar_save_prefs(&mut self, cx: &mut Context<Self>) {
        match self.avatar_prefs.save() {
            Ok(_) => self.settings_msg = None,
            Err(e) => self.settings_msg = Some((format!("头像设置没写进去：{e}"), true)),
        }
        cx.notify();
    }

    /// 「换一张」：种子轮一圈（偏好只存模式与套装，不存这张脸）。
    fn avatar_shuffle(&mut self, cx: &mut Context<Self>) {
        self.avatar_seed = self.avatar_seed.wrapping_add(1);
        cx.notify();
    }

    /// 点一层的一个形状 / 一个配色：记进 `avatar_picks` 并切到逐层配色。
    fn avatar_pick_layer(
        &mut self,
        _package: &str,
        layer: u32,
        index: u32,
        color: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match self.avatar_picks.iter_mut().find(|(i, _, _)| *i == layer) {
            Some((_, slot_index, slot_color)) => {
                *slot_index = index;
                if color.is_some() {
                    *slot_color = color;
                }
            }
            None => self.avatar_picks.push((layer, index, color)),
        }
        self.avatar_picks.sort_by_key(|(i, _, _)| *i);
        // 人工挑选 = 逐层配色：点一下就切过去（用户挑的就是「这一层这个颜色」）。
        self.avatar_prefs.per_layer = true;
        cx.notify();
    }

    /// 问一次包的清单（后台，回来 `cx.notify`）。
    fn avatar_load_package(&mut self, package: String, cx: &mut Context<Self>) {
        let Some(client) = self.avatar_client() else {
            self.avatars.set_package(&package, None);
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let listing = {
                let client = client.clone();
                let package = package.clone();
                handle.spawn(async move { client.listing(&package).await }).await
            };
            let _ = this.update(cx, |this, cx| {
                match listing {
                    Ok(Ok(listing)) => {
                        let info = (listing.declared && !listing.layers.is_empty()).then(|| {
                            crate::avatar::PackageInfo {
                                format: listing.format.clone(),
                                layers: listing.layers.clone(),
                                colors: listing.colors.clone(),
                            }
                        });
                        if info.is_none() {
                            log::info!("头像：{package} 没有可用的图层");
                        }
                        this.avatars.set_package(&package, info);
                    }
                    Ok(Err(e)) => {
                        log::info!("头像清单取不到：{package} {e}");
                        this.avatars.set_package(&package, None);
                    }
                    Err(e) => {
                        log::info!("头像清单任务挂了：{package} {e}");
                        this.avatars.set_package(&package, None);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 取缺的图层字节（一张一张来，回来 `cx.notify`）。
    fn avatar_load_layers(
        &mut self,
        package: String,
        picked: Vec<nous_engine::media::Picked>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.avatar_client() else { return };
        let missing: Vec<nous_engine::media::Picked> = picked
            .into_iter()
            .filter(|p| {
                let key = format!("{package}/{}", p.path);
                self.avatars.blob(&package, &p.path).is_none() && !self.avatar_flying.contains(&key)
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        for p in &missing {
            self.avatar_flying.insert(format!("{package}/{}", p.path));
        }
        for layer in missing {
            let key = format!("{package}/{}", layer.path);
            let name = layer
                .path
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let client = client.clone();
            let package = package.clone();
            cx.spawn(async move |this, cx| {
                let Some(handle) = crate::TOKIO.get().cloned() else { return };
                let image = {
                    let client = client.clone();
                    let package = package.clone();
                    let layer = layer.clone();
                    let name = name.clone();
                    handle
                        .spawn(async move {
                            client
                                .bytes(&package, &layer.layer, layer.color.as_deref(), &name, None)
                                .await
                        })
                        .await
                };
                let _ = this.update(cx, |this, cx| {
                    this.avatar_flying.remove(&key);
                    match image {
                        Ok(Ok(image)) => this.avatars.set_blob(&package, &layer.path, image.bytes),
                        Ok(Err(e)) => log::info!("头像图层取不到：{package}/{} {e}", layer.path),
                        Err(e) => log::info!("头像图层任务挂了：{package}/{} {e}", layer.path),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn connection_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let target = Config::save_target()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|e| e);

        let msg = self.message_view(crate::theme::cur());

        div()
            .flex()
            .flex_col()
            .gap(t().d(14.))
            .min_w(t().d(0.))
            .max_w(t().d(460.))
            .child(div().text_size(t().fs(15.)).child("连接"))
            .child(
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(muted()))
                    .child("改完保存会写到下面那个文件，然后重新连一次。"),
            )
            .child(field("引擎地址 host", Input::new(&self.host_input)))
            .child(readonly(
                "当前连接",
                self.engine_url
                    .clone()
                    .unwrap_or_else(|| "未连接 —— 保存后会重连".into()),
                "一个地址 + /v1/capabilities，不再从别处解析。",
            ))
            .child(readonly(
                "配置文件（保存写这里）",
                target,
                CONFIG_PATH_HINT,
            ))
            .child(self.default_model_row(cx))
            .children(msg)
            .child(
                div()
                    .flex()
                    .gap(t().d(8.))
                    .child(pill(
                        "settings-save",
                        "保存并重连",
                        true,
                        cx.listener(|this, _: &ClickEvent, _, cx| this.save_settings(cx)),
                    ))
                    .child(pill(
                        "settings-reconnect",
                        if self.loading {
                            "连接中…"
                        } else {
                            "重新连接"
                        },
                        false,
                        cx.listener(|this, _: &ClickEvent, _, cx| this.connect(cx)),
                    )),
            )
            .into_any_element()
    }

    /// 设置页「引擎」这一节里的「默认模型」行。
    /// 有编目 → 一颗下拉按钮列 `models.items`，选中即 `PUT /v1/default`；
    /// 编目空 / 能力灰 / 没连引擎 → 整行禁用 + 人话理由（只消费 `endpoint_disabled_reason`）。
    fn default_model_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let gate_reason = self.endpoint_disabled_reason("PUT", "/v1/default");
        let row = default_model_row(self.default_models.as_ref(), gate_reason);
        let button: AnyElement = if row.enabled {
            let weak = cx.weak_entity();
            let items = row.items.clone();
            Button::new("settings-default-model")
                .small()
                .label(row.current.clone().unwrap_or_else(|| "选择默认模型".into()))
                .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _window, _cx| {
                    let mut menu = menu.min_w(t().d(220.));
                    for key in &items {
                        let key = key.clone();
                        let weak = weak.clone();
                        menu = menu.item(PopupMenuItem::new(key.clone()).on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.set_default_model(key.clone(), cx));
                        }));
                    }
                    menu
                })
                .into_any_element()
        } else {
            Button::new("settings-default-model-disabled")
                .small()
                .label(row.current.clone().unwrap_or_else(|| "默认模型不可用".into()))
                .disabled(true)
                .into_any_element()
        };
        let note = row.reason.unwrap_or_else(|| "改动立刻写回引擎编目，重启 Desk 仍然生效。".into());
        div()
            .flex()
            .flex_col()
            .gap(t().d(5.))
            .w_full()
            .min_w(t().d(0.))
            .child(
                div()
                    .text_size(t().fs(11.5))
                    .text_color(rgb(t().p.muted))
                    .child("默认模型"),
            )
            .child(button)
            .child(div().text_size(t().fs(10.5)).text_color(rgb(faint())).child(note))
            .into_any_element()
    }

    /// 设置页底部那行反馈。连接页和主题页都要显示，所以抽出来。
    fn message_view(&self, t: crate::theme::Skin) -> Option<AnyElement> {
        self.settings_msg.as_ref().map(|(text, bad)| {
            div()
                .text_size(t.fs(11.5))
                .text_color(rgb(if *bad { t.p.danger } else { t.p.ok }))
                .child(text.clone())
                .into_any_element()
        })
    }

    /// 「主题」页：把 `ThemeName::ALL` 铺成卡片。加一套皮只改 `theme.rs`，这里不动。
    fn theme_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = crate::theme::cur();
        let cards: Vec<AnyElement> = crate::theme::ThemeName::ALL
            .iter()
            .copied()
            .map(|name| self.theme_card(name, t, cx))
            .collect();

        div()
            .flex()
            .flex_col()
            .gap(t.d(14.))
            .min_w(t.d(0.))
            .max_w(t.d(600.))
            .child(div().text_size(t.fs(15.)).child("主题"))
            .child(
                div()
                    .text_size(t.fs(11.5))
                    .text_color(rgb(t.p.muted))
                    .child("一套主题就是一整套配色与排版。点一下即生效；新皮做好会长在下面。"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .min_w(t.d(0.))
                    .gap(t.d(12.))
                    .children(cards),
            )
            .children(self.message_view(t))
            .child(
                div()
                    .text_size(t.fs(10.5))
                    .text_color(rgb(t.p.faint))
                    .child("主题存在 ~/.config/nousdesk/theme.toml，不写进 desktop.toml。"),
            )
            .into_any_element()
    }

    fn theme_card(
        &self,
        name: crate::theme::ThemeName,
        skin: crate::theme::Skin,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card = name.skin();
        let on = self.theme_name == name;

        div()
            .id(ElementId::Name(format!("theme-card-{}", name.id()).into()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_theme(name, cx)))
            .flex()
            .flex_col()
            .gap(skin.d(8.))
            // 理想宽 196，放不下就缩（最窄 88）。**不能写成 `flex_1`**：那会让一排塞
            // 满六七张、每张只剩八九十宽，宽窗下反而更难挑（第一版就是这么错的）。
            .w(skin.d(196.))
            .flex_shrink(1.)
            .min_w(skin.d(88.))
            .p(skin.d(10.))
            .rounded(skin.r(8.))
            .bg(rgb(skin.p.panel))
            .border(skin.d(2.))
            .border_color(rgb(if on { card.p.accent } else { skin.p.line_soft }))
            .hover(move |el| {
                el.border_color(rgb(if on { card.p.accent } else { skin.p.line_strong }))
            })
            .child(theme_thumb(card, skin))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(skin.d(6.))
                    .child(div().text_size(skin.fs(12.)).child(name.label()))
                    .child(div().flex_1())
                    .children(if on {
                        Some(
                            div()
                                .text_size(skin.fs(10.5))
                                .text_color(rgb(card.p.ok))
                                .child("使用中"),
                        )
                    } else {
                        None
                    }),
            )
            .into_any_element()
    }

    /// 选一套皮：落盘 → 换 Global（会刷新所有窗口）。
    /// 写不进去就只报错、不换 —— 否则重启又跳回去，比不换更糟。
    pub(crate) fn pick_theme(&mut self, name: crate::theme::ThemeName, cx: &mut Context<Self>) {
        match name.save() {
            Ok(path) => {
                self.theme_name = name;
                crate::theme::ActiveSkin::set(cx, name);
                self.settings_msg = Some((
                    format!("主题：{}（写入 {}）", name.label(), path.display()),
                    false,
                ));
            }
            Err(e) => self.settings_msg = Some((e, true)),
        }
        cx.notify();
    }

    /// 声音页。版面照 `demo/sound-settings` 选中的 **02「两组分块」**：
    /// **提醒**（你不在看的时候叫你）和**手感**（你正在操作时的回执）是两个浅底卡片。
    ///
    /// 两组分开摆不是为了好看 —— 它们的判据本来就不同：提醒要判焦点（前台不响），
    /// 手感永远响（手刚离开回车）。合成一个开关会让这两种意思糊成一团。
    fn sound_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = crate::theme::cur();
        let p = self.sound;

        let path = crate::sound::Prefs::path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "（拿不到配置目录）".into());

        div()
            .flex()
            .flex_col()
            .gap(t.d(14.))
            .min_w(t.d(0.))
            .max_w(t.d(520.))
            .child(div().text_size(t.fs(15.)).child("声音"))
            .child(div().text_size(t.fs(11.5)).text_color(rgb(t.p.muted)).child(
                "屏幕上的事归屏幕，屏幕外的事归这一声。手机端不跟着响 —— 这是桌面自己的偏好。",
            ))
            // 总开关：单独一块，它管的是全部
            .child(sound_card(vec![sound_row(
                t,
                "sound-master",
                "声音提示",
                "关掉之后一个都不响。未读红点、列表顺序照旧。",
                // 总开关自己不是一种声音：试听给的是最常用的那一声。
                crate::sound::Cue::Done,
                Some(p.master),
                cx.listener(|this, on: &bool, _w, cx| {
                    let mut next = this.sound;
                    next.master = *on;
                    this.set_sound(next, cx);
                }),
            )]))
            .child(sound_section_label(t, "提醒 · 你没在看的时候"))
            .child(sound_card(vec![
                sound_row(
                    t,
                    "sound-done",
                    "一轮生成完成",
                    "会话跑完了，而窗口不在前台。",
                    crate::sound::Cue::Done,
                    Some(p.done),
                    cx.listener(|this, on: &bool, _w, cx| {
                        let mut next = this.sound;
                        next.set(crate::sound::Cue::Done, *on);
                        this.set_sound(next, cx);
                    }),
                ),
                sound_row(
                    t,
                    "sound-error",
                    "生成出错",
                    "模型报错、工具失败、引擎断线 —— 不用分开，都算「白等了」。",
                    crate::sound::Cue::Error,
                    Some(p.error),
                    cx.listener(|this, on: &bool, _w, cx| {
                        let mut next = this.sound;
                        next.set(crate::sound::Cue::Error, *on);
                        this.set_sound(next, cx);
                    }),
                ),
                // 这一行照 demo 留着，但**不画开关**：引擎没有「等你拍板」这个信号，
                // 摆一个点得动的开关等于骗人。有信号了再把它换成 `sound_row`。
                sound_row_pending(
                    t,
                    "轮到你拍板",
                    "工具等你批准、问题等你回答。引擎目前没有这个信号，所以没有开关。",
                ),
            ]))
            .child(sound_section_label(t, "手感 · 你在操作的时候"))
            .child(sound_card(vec![
                sound_row(
                    t,
                    "sound-send",
                    "发送一条消息",
                    "很短的一声，和气泡出现同时。",
                    crate::sound::Cue::Send,
                    Some(p.send),
                    cx.listener(|this, on: &bool, _w, cx| {
                        let mut next = this.sound;
                        next.set(crate::sound::Cue::Send, *on);
                        this.set_sound(next, cx);
                    }),
                ),
                sound_row(
                    t,
                    "sound-stop",
                    "停止生成",
                    "一声往下落的「落定」。默认关 —— 停止是少做事，不需要回执。",
                    crate::sound::Cue::Stop,
                    Some(p.stop),
                    cx.listener(|this, on: &bool, _w, cx| {
                        let mut next = this.sound;
                        next.set(crate::sound::Cue::Stop, *on);
                        this.set_sound(next, cx);
                    }),
                ),
            ]))
            .child(sound_note(t))
            .children(self.message_view(t))
            .child(
                div()
                    .text_size(t.fs(10.5))
                    .text_color(rgb(t.p.faint))
                    .child(format!("声音存在 {path}，不写进 desktop.toml。")),
            )
            .into_any_element()
    }

    /// 改一份声音偏好：**先落盘，成功了才改内存**。
    ///
    /// 和 `pick_theme` 一个规矩：写不进去就报错、开关弹回原位 —— 装成功重启又跳回去，
    /// 比不改更让人恼火。
    pub(crate) fn set_sound(&mut self, next: crate::sound::Prefs, cx: &mut Context<Self>) {
        match next.save() {
            Ok(_) => {
                self.sound = next;
                self.settings_msg = None;
            }
            Err(e) => self.settings_msg = Some((format!("声音设置没写进去：{e}"), true)),
        }
        cx.notify();
    }

    /// 关于页：顶部二级 segmented + 概览 / 插件两页（demo 01）。
    fn about_pane(&mut self, narrow: bool, viewport_w: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = t();
        let module_count = self.caps.as_ref().map(|c| c.modules.len()).unwrap_or(0);
        let head = div()
            .flex()
            .items_center()
            .gap(t.d(12.))
            .pb(t.d(2.))
            .child(div().text_size(t.fs(15.)).child("关于"))
            .child({
                let tabs = [
                    (AboutTab::Overview, "概览".to_string()),
                    (AboutTab::Plugins, format!("插件 {module_count}")),
                ];
                let mut row = div()
                    .flex()
                    .items_center()
                    .p(t.d(2.))
                    .gap(t.d(2.))
                    .rounded(t.r(6.))
                    .bg(rgb(t.p.surface))
                    .border(t.d(1.))
                    .border_color(rgb(t.p.line_soft));
                for (tab, label) in tabs {
                    let on = self.about_tab == tab;
                    row = row.child(
                        div()
                            .id(ElementId::Name(format!("about-tab-{tab:?}").into()))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.about_tab = tab;
                                cx.notify();
                            }))
                            .px(t.d(10.))
                            .py(t.d(4.))
                            .rounded(t.r(5.))
                            .text_size(t.fs(11.5))
                            .when(on, |el| {
                                el.bg(rgb(t.p.accent_soft))
                                    .text_color(rgb(t.p.accent_fg))
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(!on, |el| {
                                el.text_color(rgb(t.p.text_2))
                                    .hover(|h| h.bg(rgb(t.p.line_soft)))
                            })
                            .child(label),
                    );
                }
                row
            });

        let body = match self.about_tab {
            AboutTab::Overview => self.about_overview(),
            AboutTab::Plugins => self.about_plugins(narrow, viewport_w, cx),
        };
        div()
            .flex()
            .flex_col()
            .gap(t.d(14.))
            .min_w(t.d(0.))
            .child(head)
            .child(body)
            .into_any_element()
    }

    /// 概览页：概览保留现有键值，外加 provider（caps.runtime.provider）。
    /// `services` 只在 extra 里，按票面不做、不在 UI 猜。
    fn about_overview(&self) -> AnyElement {
        let t = t();
        let log_path = dirs::data_local_dir()
            .map(|d| {
                d.join(crate::config::APP_DIR)
                    .join("desktop.log")
                    .display()
                    .to_string()
            })
            .unwrap_or_else(|| "（拿不到日志目录）".into());
        let cfg_path = Config::path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "（没有配置文件，用的是默认值）".to_string());
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let facts = device_facts(self.device.as_ref(), now_ms as i128);
        let unknown = || "未知".to_string();
        let service = self
            .caps
            .as_ref()
            .map(|c| c.server.version.clone())
            .unwrap_or_else(unknown);
        let provider = self
            .caps
            .as_ref()
            .map(|c| {
                let p = &c.runtime.provider;
                if p.message.is_empty() {
                    p.kind.clone()
                } else {
                    format!("{} · {}", p.kind, p.message)
                }
            })
            .unwrap_or_else(|| "未知".into());

        div()
            .flex()
            .flex_col()
            .gap(t.d(14.))
            .min_w(t.d(0.))
            .max_w(t.d(520.))
            .child(
                div()
                    .text_size(t.fs(11.5))
                    .text_color(rgb(muted()))
                    .child("引擎信息来自 GET /v1/device —— 出问题先对版本和构建号。"),
            )
            .child(kv("客户端", format!("v{}", env!("CARGO_PKG_VERSION"))))
            .child(kv("引擎（node）", facts.node.clone().unwrap_or_else(unknown)))
            .child(kv("引擎版本", service))
            .child(kv("合同", format!("v{}", crate::capability::CLIENT_CONTRACT)))
            .child(kv(
                "路由",
                match self.route_count {
                    Some(n) => format!(
                        "引擎 {n} 条 / 客户端认识 {} 条{}",
                        crate::dead_paths::ENGINE_ROUTES.len(),
                        if self.route_drift.is_empty() { String::new() } else { format!(" · 漂移 {} 条", self.route_drift.len()) }
                    ),
                    None => "未抓到 /v1/_routes（不影响使用）".into(),
                },
            ))
            .child(kv("provider", provider))
            .child(kv("构建（build）", facts.build.clone().unwrap_or_else(unknown)))
            .child(kv("目标（target）", facts.target.clone().unwrap_or_else(unknown)))
            .child(kv("已运行", facts.started_at.clone().unwrap_or_else(unknown)))
            .child(kv("默认模型", facts.model.clone().unwrap_or_else(unknown)))
            .child(kv("可用模型", format!("{} 个", facts.available)))
            .child(kv(
                "数据来源",
                match facts.faux {
                    Some(true) => "演示数据（faux）".into(),
                    Some(false) => "真实引擎".into(),
                    None => unknown(),
                },
            ))
            .child(kv(
                "引擎地址",
                self.engine_url.clone().unwrap_or_else(|| "未连接".into()),
            ))
            .child(kv("配置文件", cfg_path))
            .child(kv("日志", log_path))
            .into_any_element()
    }

    /// 插件页：左列表 + 右详情；窄窗退化成互斥的两屏（详情顶部「← 插件」）。
    ///
    /// 列表分段、条目分类、行文案都在 `plugin_page.rs`（纯函数）；这里只负责摆。
    /// 两段：`capabilities.modules`（端点模块，引擎顺序）+ 关系图里多出来的依赖层
    /// （库按被依赖数降序，未登记单独一段）。点哪一条都是同一套详情。
    fn about_plugins(&mut self, narrow: bool, viewport_w: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = t();
        // 关系图 / 版本对照都只拉一次；进插件页才拉（不在启动路径上白花一次往返）。
        // 先拉再借 `caps`：`ensure` 要 `&mut self`，`caps` 一借住就没法再借。
        self.ensure_plugin_graph(cx);
        self.ensure_updates(cx);
        let Some(caps) = self.caps.as_ref() else {
            return div()
                .text_size(t.fs(11.5))
                .text_color(rgb(muted()))
                .child("没有 capabilities —— 先到「连接」页连上引擎。")
                .into_any_element();
        };

        // 图没到 / 老引擎 404：库这一段不出现（`Index` 只有模块那一层）。
        let rel = match self.plugin_graph.state() {
            crate::plugin_graph::State::Ready(rel) => Some(rel),
            _ => None,
        };
        let index = crate::plugin_page::Index::build(&caps.modules, rel);
        let server_version = caps.server.version.as_str();

        // 01 搜索 + 02 只看有问题的：搜索索引每帧重建一次（capabilities 才变），
        // 判定复用 `update_check::Story` 与 `plugin_state::flags`，不写第二套。
        let query = self.plugin_search.read(cx).value().to_string();
        let module_indexes: Vec<crate::plugin_search::SearchIndex> = caps
            .modules
            .iter()
            .map(|m| {
                crate::plugin_search::SearchIndex::new(
                    &m.name, m.vendor.as_deref(), m.crate_name.as_deref(),
                    m.description.as_deref(), &m.endpoints,
                )
            })
            .collect();
        let flags: Vec<crate::plugin_state::ModuleFlags> = caps
            .modules
            .iter()
            .map(|m| crate::plugin_state::flags(m, &self.update_check.story(&m.name)))
            .collect();
        let module_visible: Vec<bool> = (0..caps.modules.len())
            .map(|i| module_indexes[i].matches(&query)
                && (!self.plugin_only_problems || flags[i].problematic()))
            .collect();
        // 库 / 未登记只有名字（和包名），没有 Story / 状态 —— 「有问题」的筛选对它们
        // 没有意义，只在有搜索词时按名字匹配，筛选开时保持可见。
        let name_matches = |name: &str| -> bool {
            query.is_empty() || name.to_lowercase().contains(&query.trim().to_lowercase())
        };
        let visible_len = caps.modules.iter().enumerate().filter(|(i, _)| module_visible[*i]).count()
            + index.libs().iter().filter(|n| name_matches(n)).count()
            + index.unregistered().iter().filter(|n| name_matches(n)).count();

        // 选中项：模块 / 库 / 未登记都按名字找；被筛掉的回落到第一条可见项。
        let selected: Option<String> = self
            .about_selected
            .as_deref()
            .filter(|name| {
                if index.kind(name).is_none() { return false; }
                // 模块必须没被筛掉；库 / 未登记只需匹配搜索词。
                match caps.modules.iter().position(|m| m.name == *name) {
                    Some(i) => module_visible[i],
                    None => name_matches(name),
                }
            })
            .map(str::to_string)
            .or_else(|| {
                caps.modules.iter().enumerate()
                    .find(|(i, _)| module_visible[*i])
                    .map(|(_, m)| m.name.clone())
            })
            .or_else(|| index.libs().iter().find(|n| name_matches(n)).cloned())
            .or_else(|| index.unregistered().iter().find(|n| name_matches(n)).cloned());
        let show_detail = !narrow || self.about_detail_open;

        let mut list = div().flex().flex_col().gap(t.d(2.));
        if !(narrow && show_detail) {
            let mut any = false;
            for (i, module) in caps.modules.iter().enumerate() {
                if !module_visible[i] { continue; }
                any = true;
                let view = crate::plugin_page::View::module(module, server_version);
                let on = selected.as_deref() == Some(view.name);
                list = list.child(plugin_row(&view, on, self.update_check.story(&module.name).badge(), cx));
            }
            for (title, names) in [
                ("依赖层 · 库", index.libs()),
                ("未登记", index.unregistered()),
            ] {
                let shown: Vec<&String> = names.iter().filter(|n| name_matches(n)).collect();
                if shown.is_empty() { continue; }
                any = true;
                list = list.child(section_head(title, shown.len()));
                for name in shown {
                    let Some(view) = index.view(name.as_str(), caps) else { continue };
                    let on = selected.as_deref() == Some(name.as_str());
                    list = list.child(plugin_row(&view, on, None, cx));
                }
            }
            if !any {
                list = list.child(
                    div().px(t.d(10.)).py(t.d(14.))
                        .text_size(t.fs(11.)).text_color(rgb(faint()))
                        .child(if query.is_empty() {
                            "没有问题的模块：禁用 0 · 有新版 0 · 不在清单 0。".to_string()
                        } else {
                            format!("没有匹配「{query}」的模块。")
                        }),
                );
            }
        }
        let list = div()
            .flex()
            .flex_col()
            .gap(t.d(10.))
            .min_w(t.d(0.))
            .when(!narrow, |el| el.w(t.d(268.)))
            .child(self.updates_head(caps, &flags, cx))
            .child(
                div()
                    .px(t.d(10.))
                    .pt(t.d(6.))
                    .child(
                        Input::new(&self.plugin_search)
                            .small()
                            .cleanable(true)
                            .prefix(
                                Icon::new(IconName::Search)
                                    .text_color(rgb(t.p.faint))
                                    .size(t.d(14.)),
                            )
                            .suffix(
                                div()
                                    .flex_none()
                                    .text_size(t.fs(11.))
                                    .text_color(rgb(muted()))
                                    .child(format!("{}", visible_len)),
                            ),
                    ),
            )
            .child(list);

        if !show_detail {
            return list.into_any_element();
        }
        // 一个模块都没有（caps 空）：列表自己就是全部，不开详情，不 panic。
        let Some(view) = selected
            .as_deref()
            .and_then(|name| index.view(name, caps))
        else {
            return list.into_any_element();
        };
        // 阅读列给模块和库（#97：引擎的 readme 白名单扩到盘上 plugin.toml 全集）；
        // 未登记的模块引擎不认识，不挂这一列。
        let reading = view.has_readme() && self.plugin_doc.opened() == Some(view.name);
        let pane = if reading {
            self.plugin_reader(view.name, cx)
        } else {
            let pane_w = plugin_pane_width(viewport_w, narrow);
            self.about_plugin_detail(&view, &index, narrow, pane_w, cx)
        };
        if narrow {
            pane
        } else {
            div()
                .flex()
                .gap(t.d(18.))
                .min_w(t.d(0.))
                .child(list)
                .child(
                    div()
                        .flex_1()
                        .min_w(t.d(0.))
                        .border_l(t.d(1.))
                        .border_color(rgb(t.p.line_soft))
                        .pl(t.d(18.))
                        .child(pane),
                )
                .into_any_element()
        }
    }

    /// Desk#25 · 14：详情「状态」那一行的开关。判定只有 `plugin_state::toggle_state`
    /// （required / 老引擎），UI 只画；点击后写穿端点、回来重拉 capabilities，不自造第二份真相。
    fn plugin_toggle_row(
        &self,
        module: &nous_engine::Module,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::plugin_state::{ToggleState, module_toggle_supported, toggle_state};
        let t = t();
        // 端点在 capabilities 里归到哪个模块不假设（真内核归 Device，老 faux 归 server）。
        // 只看「有没有人声明」；老引擎没有 → 灰开关，不试打 404 再猜。
        let supported = self
            .caps
            .as_ref()
            .is_some_and(module_toggle_supported);
        let state = toggle_state(module, supported);
        let flying = self.plugin_toggle_flying.as_deref() == Some(module.name.as_str());
        let (on, clickable) = match state {
            ToggleState::On(v) => (v, !flying),
            ToggleState::Required | ToggleState::Unsupported => (module.enabled, false),
        };
        let mut row = div().flex().items_center().gap(t.d(10.));
        if clickable {
            let name = module.name.clone();
            row = row.child(
                div()
                    .id(ElementId::Name(format!("about-plugin-toggle-{name}").into()))
                    .w(t.d(32.))
                    .h(t.d(17.))
                    .rounded_full()
                    .bg(rgb(if on { t.p.accent } else { t.p.line_soft }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_module(name.clone(), !on, cx);
                    }))
                    .child(
                        div()
                            .ml(if on { t.d(15.) } else { t.d(2.) })
                            .mt(t.d(2.))
                            .w(t.d(13.))
                            .h(t.d(13.))
                            .rounded_full()
                            .bg(rgb(if on { t.p.on_accent } else { t.p.muted })),
                    ),
            );
        } else {
            // 灰开关：不挂点击（灰了还能点是最烦的 bug）。
            row = row.child(
                div()
                    .w(t.d(32.))
                    .h(t.d(17.))
                    .rounded_full()
                    .opacity(0.4)
                    .bg(rgb(if on { t.p.accent } else { t.p.line_soft }))
                    .child(
                        div()
                            .ml(if on { t.d(15.) } else { t.d(2.) })
                            .mt(t.d(2.))
                            .w(t.d(13.))
                            .h(t.d(13.))
                            .rounded_full()
                            .bg(rgb(if on { t.p.on_accent } else { t.p.muted })),
                    ),
            );
        }
        row.child(
            div()
                .text_size(t.fs(11.5))
                .text_color(rgb(if clickable { t.p.text_2 } else { t.p.faint }))
                .child(if flying {
                    "切换中…".to_string()
                } else if let Some(reason) = state.reason() {
                    format!("{} · {reason}", crate::capability::module_state_label(on))
                } else {
                    crate::capability::module_state_label(on).to_string()
                }),
        )
        .into_any_element()
    }

    /// Desk#25 · 09：`Feature 声明 → probe 端点 → gate 结论`。
    /// 照 demo 定稿画**三条固定示例**：设备一路绿；元素库断在③；选择断在③。
    /// 三步状态全部来自 `plugin_chain::chain`（判定只有 capability.rs 一份），
    /// 这里只把它们画成带箭头的行，断在哪步哪步红。
    fn plugin_chain_block(&self, caps: &nous_engine::Capabilities) -> AnyElement {
        use crate::capability::Feature;
        use crate::plugin_chain::{Step, chain, gate_detail, probe_label};
        let t = t();
        let colored = |step: Step, text: String| {
            div()
                .px(t.d(4.))
                .h(t.d(16.))
                .flex()
                .items_center()
                .rounded(t.r(3.))
                .border(t.d(1.))
                .border_color(rgb(if step == Step::Pass { t.p.ok } else { t.p.danger }))
                .text_size(t.fs(9.5))
                .text_color(rgb(if step == Step::Pass { t.p.ok } else { t.p.danger }))
                .child(text)
        };
        let arrow = || div().text_size(t.fs(10.)).text_color(rgb(faint())).child("→");
        let mut rows = div().flex().flex_col().gap(t.d(4.));
        for feature in [Feature::Device, Feature::Elements, Feature::Selection] {
            let c = chain(caps, feature);
            let mut row = div()
                .flex()
                .items_center()
                .gap(t.d(4.))
                .flex_wrap()
                .child(colored(
                    c.declared,
                    format!("① Feature::{}", feature.label()),
                ))
                .child(arrow())
                .child(colored(c.probe, format!("② probe {}", probe_label(feature))))
                .child(arrow())
                .child(colored(
                    c.gate,
                    match crate::capability::gate_feature(caps, feature) {
                        crate::capability::Gate::Enabled => "③ Enabled".to_string(),
                        crate::capability::Gate::Disabled { .. } => "③ Disabled".to_string(),
                        crate::capability::Gate::Unknown => "③ Unknown（16 行里没有）".to_string(),
                    },
                ));
            if c.broken_at() == Some(3) {
                let why = gate_detail(caps, feature);
                if !why.is_empty() {
                    row = row.child(
                        div()
                            .text_size(t.fs(9.5))
                            .text_color(rgb(faint()))
                            .child(format!("断在③：{why}")),
                    );
                }
            }
            rows = rows.child(row);
        }
        div()
            .flex()
            .flex_col()
            .gap(t.d(6.))
            .child(
                div()
                    .text_size(t.fs(9.5))
                    .text_color(rgb(faint()))
                    .child("能力链路 · Feature 声明 → probe 端点 → gate 结论 · 断在哪一步哪一步变红"),
            )
            .child(rows)
            .into_any_element()
    }

    /// Desk#25 · 14：写穿 `POST /v1/modules/:name/enabled`，成功后重拉 capabilities。
    /// 404 且 body 没有 `error` = 老引擎没这条端点：静默退回灰开关，不弹错误横幅。
    fn toggle_module(&mut self, name: String, enabled: bool, cx: &mut Context<Self>) {
        if self.plugin_toggle_flying.is_some() {
            return;
        }
        let Some(engine) = self.engine.clone() else { return };
        let Some(handle) = crate::TOKIO.get().cloned() else { return };
        let name_for_task = name.clone();
        let request_id = format!(
            "desk-module-{name}-{}-{}",
            enabled,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        self.plugin_toggle_flying = Some(name.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let got = handle
                .spawn(async move { engine.set_module_enabled(&name_for_task, enabled, &request_id).await })
                .await;
            let old_engine = match &got {
                Ok(Err(nous_engine::EngineError::Engine { status: 404, body, .. })) => {
                    crate::plugin_state::old_engine_404(body.as_deref())
                }
                _ => false,
            };
            let failed = match &got {
                Ok(Err(nous_engine::EngineError::Engine { status: 404, .. })) if old_engine => None,
                Ok(Err(e)) => Some(e.to_string()),
                Err(e) => Some(format!("任务挂了：{e}")),
                Ok(Ok(_)) => None,
            };
            let _ = this.update(cx, |this, cx| {
                this.plugin_toggle_flying = None;
                if old_engine {
                    // 老引擎：不弹横幅、不改 capabilities；下一帧开关自己变灰。
                    log::info!("插件启停：{name} 端点不存在（老引擎），退回灰开关");
                } else if let Some(e) = failed.as_ref() {
                    this.settings_msg = Some((format!("启停没写进去：{name} —— {e}"), true));
                }
                cx.notify();
            });
            // 写穿后重拉 capabilities：状态、圆点、汇总、筛选都从这一份对齐。
            if !old_engine && failed.is_none() {
                let _ = this.update(cx, |this, cx| this.connect(cx));
            }
        })
        .detach();
    }

    /// 列表顶部：模块口径 + 「检查更新」+ 检查时间（demo `plugin-updates` 的左边那一块）。
    ///
    /// 老引擎没有 `/v1/modules/updates` → **只留原来的口径**，不加按钮、不加说明
    /// （和关系块一样：老引擎用户不需要知道新端点）。
    fn updates_head(
        &self,
        caps: &nous_engine::Capabilities,
        flags: &[crate::plugin_state::ModuleFlags],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::update_check::State;
        // 这条函数自己不再画元素（`updates_button` / `note_band` 各自取一次快照），
        // 所以只剩「老引擎」那条早退分支要用 `t`。
        let t = t();
        let base = format!(
            "{} 个模块 · {} 启用 · {} 未启用 · {} 端点",
            caps.modules.len(),
            caps.modules.iter().filter(|m| m.enabled).count(),
            caps.modules.iter().filter(|m| !m.enabled).count(),
            caps.modules.iter().map(|m| m.endpoints.len()).sum::<usize>(),
        );
        if matches!(self.update_check.state(), State::NoEndpoint) {
            return div()
                .text_size(t.fs(11.5))
                .text_color(rgb(muted()))
                .child(base)
                .into_any_element();
        }

        // 有结论才说「几 个可更新」；没有结论（在路上 / 没拿到）就不编数字。
        // 268px 一行放得下的只有一件事：`N 可更新`（真机上多塞一句就折行，
        // 「· 1 不在清单里」会跑到第二行）。`missing` 在详情里逐个模块说
        // （`Story::NotInManifest`），`onlyInManifest` 是详情顶上那条 `repo_newer_banner`。
        let summary = match self.update_check.summary() {
            Some(summary) if summary.updatable > 0 => {
                format!("{base} · {} 可更新", summary.updatable)
            }
            _ => base,
        };

        let unavailable = matches!(self.update_check.state(), State::Failed(_))
            || matches!(self.update_check.state(), State::Ready(u) if !u.available);
        let loading = matches!(self.update_check.state(), State::Idle | State::Loading);
        let (label, note) = if loading {
            ("检查中…", None)
        } else if unavailable {
            ("重试", Some("版本对照没拿到（不影响使用）".to_string()))
        } else {
            let when = self
                .update_check
                .checked_at()
                .map(|ms| format!("检查于 {}", crate::resource_write::stamp_label(ms.max(0) as u64)))
                .unwrap_or_default();
            let stale = if self.update_check.stale() { " · 上次的数据" } else { "" };
            ("检查更新", Some(format!("{when}{stale}")))
        };

        let button = updates_button("about-updates-refresh", label, !loading, cx);

        let mut act = div().flex().items_center().gap(t.d(8.)).child(button);
        if let Some(note) = note {
            act = act.child(
                div()
                    .min_w(t.d(0.))
                    .text_size(t.fs(10.5))
                    .text_color(rgb(if unavailable { t.p.warn } else { t.p.faint }))
                    .child(note),
            );
        }

        // 02 只看有问题的：开关 + 三个数（禁用 / 有新版 / 不在清单）。
        // 开关是本地视图，不写盘、不改 capabilities。
        let f = flags.iter().fold((0usize, 0usize, 0usize), |(d, o, m), x| {
            (d + usize::from(x.disabled), o + usize::from(x.outdated), m + usize::from(x.missing))
        });
        let on = self.plugin_only_problems;
        let filter = div()
            .flex()
            .items_center()
            .gap(t.d(7.))
            .child(
                div()
                    .id(ElementId::Name("about-plugin-only-problems".into()))
                    .w(t.d(26.))
                    .h(t.d(14.))
                    .rounded_full()
                    .bg(rgb(if on { t.p.accent } else { t.p.line_soft }))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.plugin_only_problems = !this.plugin_only_problems;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .ml(if on { t.d(12.) } else { t.d(2.) })
                            .mt(t.d(2.))
                            .w(t.d(10.))
                            .h(t.d(10.))
                            .rounded_full()
                            .bg(rgb(if on { t.p.on_accent } else { t.p.muted })),
                    ),
            )
            .child(
                div()
                    .min_w(t.d(0.))
                    .text_size(t.fs(10.5))
                    .text_color(rgb(faint()))
                    .child(format!("只看有问题的 · 禁用 {} · 有新版 {} · 不在清单 {}", f.0, f.1, f.2)),
            );

        div()
            .flex()
            .flex_col()
            .gap(t.d(5.))
            .child(div().text_size(t.fs(11.5)).text_color(rgb(muted())).child(summary))
            .child(act)
            .child(filter)
            .into_any_element()
    }

    /// 「仓库里有这个引擎没有的模块」那条提示。
    ///
    /// 它不是某个模块的属性（`missing` 是「清单里没有这个模块」，方向相反），
    /// 所以只在详情里说一次，不进列表。
    fn repo_newer_banner(&self) -> Option<AnyElement> {
        let names = self.update_check.only_in_manifest();
        if names.is_empty() {
            return None;
        }
        let t = t();
        Some(
            note_band(false)
                .text_size(t.fs(11.))
                .text_color(rgb(t.p.text_2))
                .child(format!(
                    "仓库里还有这个引擎没有的模块：{} —— 引擎比仓库旧。",
                    names.join(" · ")
                ))
                .into_any_element(),
        )
    }

    /// 详情里那条结论（D2「更新条」）。`None` = 没什么可说（整块不出现的情形）。
    ///
    /// 文案只在这里拼一次 —— 列表徽标和它消费的是同一个 [`crate::update_check::Story`]。
    fn updates_bar(
        &self,
        story: &crate::update_check::Story<'_>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use crate::update_check::Story;
        let t = t();
        let (text, warn) = match story {
            Story::NoEndpoint => return None,
            Story::Loading => ("正在向仓库要版本清单…".to_string(), false),
            Story::Unavailable => (
                match self.update_check.error() {
                    Some(reason) => format!("检查不可用：{reason}"),
                    None => "检查不可用".to_string(),
                },
                true,
            ),
            Story::NotInManifest { .. } => ("仓库清单里没有这个模块，没法比较。".to_string(), false),
            Story::NoOwnVersion { latest } => (
                format!("清单没写自报版本，不做比较；仓库里是 v{latest}。"),
                false,
            ),
            Story::Unparsable { current, latest } => (
                format!("版本号不是 X.Y.Z，比不了（本机 {current}，仓库 {latest}）。"),
                false,
            ),
            // 「已是最新」不出条：下面「当前 / 最新」两行已经说清，多一条只是噪音。
            Story::UpToDate { .. } => return None,
            Story::Outdated { current, latest } => (
                format!("有新版：{current} → {latest}"),
                false,
            ),
        };
        // 「这份数据是上次的」对**任何**结论都成立，所以是后缀而不是一个变体
        // （见 `Story` 的文档：`stale` 不是一种「怎么说」，是数据有多新）。
        let text = if self.update_check.stale() {
            format!("{text}（上次检查的数据，这次没拉到新的）")
        } else {
            text
        };

        Some(
            note_band(warn)
                .child(
                    div()
                        .min_w(t.d(0.))
                        .flex_1()
                        .text_size(t.fs(11.5))
                        .text_color(rgb(if warn { t.p.warn } else { t.p.text_2 }))
                        .child(text),
                )
                .when(warn, |el| {
                    el.child(updates_button("about-updates-retry", "重试", true, cx))
                })
                .into_any_element(),
        )
    }

    /// 进插件页拉一次（`force = false`），`Async` 里带代次回来。
    fn ensure_updates(&mut self, cx: &mut Context<Self>) {
        self.fetch_updates(false, cx);
    }

    /// 用户点「检查更新」：`?refresh=1` 穿透引擎那 6 小时缓存。
    pub(crate) fn refresh_updates(&mut self, cx: &mut Context<Self>) {
        self.fetch_updates(true, cx);
    }

    fn fetch_updates(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(epoch) = self.update_check.begin(force) else {
            return;
        };
        cx.notify();
        let Some(engine) = self.engine.clone() else {
            self.update_check.fail(epoch, "没连上引擎".into());
            cx.notify();
            return;
        };
        let Some(handle) = crate::TOKIO.get().cloned() else {
            self.update_check.fail(epoch, "tokio 没起".into());
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let got = handle
                .spawn(async move { engine.module_updates(force).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                match got {
                    Ok(result) => this.update_check.finish(epoch, result),
                    Err(e) => this.update_check.fail(epoch, format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 打开插件文档阅读列（demo 03）。已缓存就直接开，不重复请求。
    pub(crate) fn open_plugin_doc(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(epoch) = self.plugin_doc.open(&name) else {
            cx.notify();
            return;
        };
        cx.notify();
        let Some(engine) = self.engine.clone() else { return };
        let Some(handle) = crate::TOKIO.get().cloned() else {
            self.plugin_doc.finish(
                epoch,
                &name,
                crate::plugin_doc::Doc::Failed("tokio 没起".into()),
            );
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let req_name = name.clone();
            let got = handle
                .spawn(async move { engine.plugin_readme(&req_name).await })
                .await;
            let doc = match got {
                Ok(result) => crate::plugin_doc::Doc::from_result(result),
                Err(e) => crate::plugin_doc::Doc::Failed(format!("任务挂了：{e}")),
            };
            let _ = this.update(cx, |this, cx| {
                this.plugin_doc.finish(epoch, &name, doc);
                cx.notify();
            });
        })
        .detach();
    }

    /// 关系图只请求一次。状态机在 `plugin_graph.rs`（不碰 UI、不碰 HTTP）。
    ///
    /// 挂在渲染路径上：进插件页才拉一次，不在启动路径上白花一个往返；`begin()` 抢不到
    /// 代次就什么都不做（在路上 / 已有结论）。
    fn ensure_plugin_graph(&mut self, cx: &mut Context<Self>) {
        let Some(epoch) = self.plugin_graph.begin() else {
            return;
        };
        let Some(engine) = self.engine.clone() else {
            self.plugin_graph.fail(epoch, "没连上引擎".into());
            return;
        };
        let Some(handle) = crate::TOKIO.get().cloned() else {
            self.plugin_graph.fail(epoch, "tokio 没起".into());
            return;
        };
        cx.spawn(async move |this, cx| {
            let got = handle
                .spawn(async move { engine.module_graph().await })
                .await;
            let _ = this.update(cx, |this, cx| {
                match got {
                    Ok(result) => this.plugin_graph.finish(epoch, result),
                    Err(e) => this.plugin_graph.fail(epoch, format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 「关系」块：它依赖谁 / 谁依赖它。
    ///
    /// 大屏画 02 迷你图（左依赖 / 中本模块 / 右被依赖，连线走 canvas）；挤的那两档
    /// 换 M2 竖排（`依赖 ↓ 本模块 ↑ 被依赖`）。判据只有 `graph_fits()` 一条。
    /// 图里的节点分三类（模块实心 / 库空心 / 未登记琥珀），分类走 `plugin_page.rs`。
    ///
    /// 没有这张图（老引擎 404）就**整块不出现** —— 不拿「空」冒充「没有依赖」。
    fn plugin_relations(
        &self,
        view: &crate::plugin_page::View<'_>,
        index: &crate::plugin_page::Index,
        narrow: bool,
        pane_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::plugin_graph::State;
        let t = t();
        let name = view.name;
        let label = |extra: String| {
            div()
                .flex()
                .items_baseline()
                .gap(t.d(8.))
                .child(div().text_size(t.fs(10.)).text_color(rgb(faint())).child("关系"))
                .child(div().text_size(t.fs(10.5)).text_color(rgb(muted())).child(extra))
        };

        match self.plugin_graph.state() {
            State::Idle | State::Loading => {
                label("读依赖图…".into()).into_any_element()
            }
            // 老引擎没有这条端点：整块不出现，也不解释 —— 老引擎用户不需要知道新端点。
            State::NoEndpoint => div().into_any_element(),
            State::Failed(msg) => div()
                .flex()
                .items_center()
                .justify_between()
                .gap(t.d(10.))
                .p(t.d(8.))
                .rounded(t.r(5.))
                .bg(rgb(t.p.warn_soft))
                .child(
                    div()
                        .min_w(t.d(0.))
                        .text_size(t.fs(11.))
                        .text_color(rgb(t.p.text_2))
                        .child(format!("关系图没拉到：{msg}")),
                )
                .child(
                    div()
                        .id(ElementId::Name("about-graph-retry".into()))
                        .flex_none()
                        .px(t.d(8.))
                        .py(t.d(3.))
                        .rounded(t.r(4.))
                        .border(t.d(1.))
                        .border_color(rgb(t.p.line_soft))
                        .text_size(t.fs(11.))
                        .text_color(rgb(t.p.text_2))
                        .hover(|h| h.bg(rgb(t.p.line_soft)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.ensure_plugin_graph(cx);
                            cx.notify();
                        }))
                        .child("重试"),
                )
                .into_any_element(),
            State::Ready(rel) => {
                // 图比 capabilities 旧 / 新：这个条目不在图里。说实话，不画空图。
                if !rel.contains(name) {
                    return label(format!(
                        "这张图里没有这个插件（引擎 {} 生成的图）",
                        if rel.generated_for.is_empty() {
                            "未知版本"
                        } else {
                            rel.generated_for.as_str()
                        }
                    ))
                    .into_any_element();
                }
                let deps = rel.deps(name);
                let inn = rel.dependents(name);
                let mut body = div().flex().flex_col().gap(t.d(6.));
                body = body.child(label(format!(
                    "依赖 {} · 被依赖 {}",
                    deps.len(),
                    inn.len()
                )));
                if !rel.unmapped.is_empty() {
                    body = body.child(
                        div()
                            .text_size(t.fs(10.))
                            .text_color(rgb(faint()))
                            .child(format!(
                                "另有 {} 个包没有对应模块：{}",
                                rel.unmapped.len(),
                                rel.unmapped.join("、")
                            )),
                    );
                }
                let wide = !narrow && graph_fits(pane_w);
                body = if wide {
                    body.child(relation_graph(view, index, deps, inn, cx))
                } else {
                    body.child(relation_column(view, index, deps, inn, cx))
                };
                body.into_any_element()
            }
        }
    }

    /// 插件文档阅读列（demo 03）：**替换**右栏，左边的模块列表还在。
    ///
    /// 不做滑入动画：GPUI 里这块没有现成的 60fps 过渡，而且设置页整页在滚动容器里 ——
    /// 绝对定位的「滑出层」拿不到视口高度，只会变成一条半截浮条。原地替换与 demo 的
    /// 差别只在过渡那一百来毫秒，信息结构一模一样。
    fn plugin_reader(&self, name: &str, cx: &mut Context<Self>) -> AnyElement {
        use crate::plugin_doc::Doc;
        let t = t();
        let name = name.to_string();
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(t.d(12.))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(t.d(8.))
                    .child(div().text_size(t.fs(10.)).text_color(rgb(muted())).child("文档"))
                    .child(
                        div()
                            .text_size(t.fs(10.))
                            .text_color(rgb(faint()))
                            .child(name.clone()),
                    ),
            )
            .child(
                div()
                    .id(ElementId::Name("about-plugin-readme-close".into()))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if this.plugin_doc.close() {
                            cx.notify();
                        }
                    }))
                    .px(t.d(6.))
                    .py(t.d(3.))
                    .rounded(t.r(4.))
                    .text_size(t.fs(11.))
                    .text_color(rgb(t.p.text_2))
                    .hover(|h| h.bg(rgb(t.p.line_soft)))
                    .child("✕ 关闭"),
            );

        let (body, foot): (AnyElement, Option<String>) = match self.plugin_doc.doc(&name) {
            Some(Doc::Ready { markdown, .. }) => {
                let cn = markdown
                    .chars()
                    .filter(|c| matches!(*c, '\u{4e00}'..='\u{9fff}'))
                    .count();
                (
                    TextView::markdown(
                        ElementId::Name(format!("plugin-readme-{name}").into()),
                        markdown.clone(),
                    )
                    .selectable(true)
                    .text_size(t.fs(13.5))
                    .text_color(rgb(t.p.text))
                    // 文档不是聊天：段落之间要能看出「换了一节」（聊天那条 0.42rem 太紧）。
                    .style(crate::md::md_style().with_paragraph_gap(rems(1.05)))
                    .code_block_actions(crate::md::code_copy_button)
                    .shared_code_block_highlighter(crate::md::code_highlighter())
                    .into_any_element(),
                    Some(format!("{cn} 汉字 · docs/plugins/{name}.md")),
                )
            }
            Some(Doc::Missing) => (
                doc_notice(
                    t,
                    "这份文档没随产物发布",
                    "引擎认识这个模块，但产物目录里没有这份 README。在部署机上跑一次下面这条即可 —— 不用重编译、不用重启。",
                    Some("scripts/deploy.sh --docs-only"),
                ),
                None,
            ),
            Some(Doc::UnknownModule) => (
                doc_notice(
                    t,
                    "引擎不认识这个模块名",
                    "模块名单由引擎给。名字对不上，或者引擎比客户端旧 —— 库的文档要内核 #97 及以后（名单从 16 个端点模块扩到盘上 plugin.toml 全集）。",
                    None,
                ),
                None,
            ),
            Some(Doc::UnknownEndpoint) => (
                doc_notice(
                    t,
                    "这个引擎还没有插件文档",
                    "文档端点是 Nous 0.1.25 起的。先把内核产物部署上去，再回来点一次。",
                    Some("GET /v1/plugins/{name}/readme"),
                ),
                None,
            ),
            Some(Doc::Failed(e)) => (doc_notice(t, "文档没读出来", e, None), None),
            Some(Doc::Loading) | None => (
                div()
                    .text_size(t.fs(12.))
                    .text_color(rgb(muted()))
                    .child("读取中…")
                    .into_any_element(),
                None,
            ),
        };

        let mut col = div()
            .flex()
            .flex_col()
            .gap(t.d(14.))
            .min_w(t.d(0.))
            .max_w(t.d(600.))
            .child(head)
            .child(body);
        if let Some(foot) = foot {
            col = col.child(
                div()
                    .pt(t.d(10.))
                    .text_size(t.fs(10.5))
                    .text_color(rgb(faint()))
                    .child(foot),
            );
        }
        col.into_any_element()
    }

    /// 单个模块详情（demo 01 右栏）。缺省字段按票面降级：
    /// 版本 = caps.server.version，类型 / 层 = —，crate / 说明 = —。
    fn about_plugin_detail(
        &self,
        view: &crate::plugin_page::View<'_>,
        index: &crate::plugin_page::Index,
        narrow: bool,
        pane_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::plugin_page::Kind;
        let t = t();
        let unknown = "—";
        let kind = view.kind;
        // 库 / 未登记没有在 capabilities 里的版本：不给回落（回落会变成一句假话）。
        let version = view.version.unwrap_or(unknown);
        let type_field = view.type_field.unwrap_or(unknown);
        let layer = view.layer.unwrap_or(unknown);
        let required = match view.required {
            Some(true) => "是",
            Some(false) => "否",
            None => unknown,
        };
        let crate_name = view.crate_name.unwrap_or(unknown);
        let registered = crate::capability::module_feature(view.name);
        let label = crate::capability::plugin_title(view.name).to_string();

        // 状态文案只走 disabled_text()：不在这里写第二套 if enabled。
        // 库不在 capabilities 里 → 没有状态（`—`），不是「未启用」。
        let reason = registered
            .and_then(|f| self.feature_gate(f))
            .map(|g| match g {
                crate::capability::Gate::Enabled => None,
                crate::capability::Gate::Disabled { code, reason } => {
                    Some(crate::capability::disabled_text(code, &reason.message))
                }
                crate::capability::Gate::Unknown => Some(crate::capability::disabled_text(
                    nous_engine::ReasonCode::Unknown,
                    "服务端未声明这个功能",
                )),
            })
            .unwrap_or_else(|| {
                if view.enabled == Some(true) {
                    None
                } else {
                    view.reason
                        .map(|r| crate::capability::disabled_text(r.code, &r.message))
                }
            });
        let state = match view.enabled {
            Some(on) => crate::capability::module_state_label(on),
            None => unknown,
        };

        // 版本对照的结论先算出来（更新条与「当前 / 最新」两行都吃它，判定只有一处）。
        let story = self.update_check.story(view.name);
        // 模块才在 capabilities 里 —— 启停 / 复制 / 版本对照只对模块有意义。
        let module = self.caps.as_ref()
            .and_then(|c| c.modules.iter().find(|m| m.name == view.name));

        // 方案 03：详情保持密度，文档走右上角这一颗 —— 点击后右栏换成阅读列。
        // 模块和依赖层的库都挂这一颗（#97 起库的 README 也能读）；未登记的模块引擎不认识，不挂。
        let readme_btn = view.has_readme().then(|| {
            let name = view.name.to_string();
            div()
                .id(ElementId::Name("about-plugin-readme".into()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_plugin_doc(name.clone(), cx)
                }))
                .flex_none().px(t.d(9.)).py(t.d(4.)).rounded(t.r(5.))
                .border(t.d(1.)).border_color(rgb(t.p.line_soft))
                .text_size(t.fs(11.5)).text_color(rgb(t.p.text_2))
                .hover(|h| h.bg(rgb(t.p.line_soft)))
                .child("读文档")
                .into_any_element()
        });
        // 复制插件信息：只复制客户端已知字段；库没有 capabilities 行，不挂这一颗。
        let copy_btn = module.is_some().then(|| {
            let name = view.name.to_string();
            div()
                .id(ElementId::Name("about-plugin-copy".into()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.plugin_copy = Some(name.clone());
                    cx.notify();
                }))
                .flex_none().px(t.d(9.)).py(t.d(4.)).rounded(t.r(5.))
                .border(t.d(1.)).border_color(rgb(t.p.line))
                .text_size(t.fs(11.5)).text_color(rgb(t.p.text))
                .hover(|h| h.bg(rgb(t.p.line_soft)))
                .child("复制信息")
                .into_any_element()
        });

        let mut detail = div()
            .flex()
            .flex_col()
            .gap(t.d(10.))
            .min_w(t.d(0.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(t.d(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(t.d(4.))
                            .child(div().text_size(t.fs(15.)).child(label))
                            .child(
                                div()
                                    .text_size(t.fs(10.5))
                                    .text_color(rgb(muted()))
                                    .child(
                                        crate::capability::vendor_label(view.vendor)
                                            .to_string(),
                                    ),
                            ),
                    )
                    .children(readme_btn.into_iter().chain(copy_btn))
            );
        // 仓库里有、这个产物里没有的模块 = 引擎比仓库旧；单独一条说清楚。
        if let Some(banner) = self.repo_newer_banner() {
            detail = detail.child(banner);
        }
        // 版本对照结论条（demo D2）：紧跟标题。「已是最新」不出条。
        if let Some(bar) = self.updates_bar(&story, cx).filter(|_| module.is_some()) {
            detail = detail.child(bar);
        }
        // #19：状态 / 版本两行。模块状态行是真开关（14）；库 / 未登记没有 capabilities
        // 行，只能照 main 的结构显示文本「—」。
        if let Some(m) = module {
            let toggle = self.plugin_toggle_row(m, cx);
            detail = detail.child(plugin_meta_el("状态", toggle));
            if matches!(story, crate::update_check::Story::NoEndpoint) {
                detail = detail.child(plugin_meta("版本", version.to_string()));
            } else {
                detail = detail.child(plugin_meta("当前版本", version.to_string()));
                detail = detail.child(plugin_meta("最新版本", latest_text(&story)));
            }
        } else {
            detail = detail
                .child(plugin_meta("状态", state.to_string()))
                .child(plugin_meta("版本", version.to_string()));
        }
        if let Some(reason) = reason {
            detail = detail.child(
                div()
                    .p(t.d(8.))
                    .rounded(t.r(5.))
                    .bg(rgb(t.p.warn_soft))
                    .text_size(t.fs(11.))
                    .text_color(rgb(t.p.text_2))
                    .child(reason),
            );
        }
        // Desk#25 · 09 能力链路：判定仍只有 capability.rs 一份，这里只画三条固定链。
        if let Some(caps) = self.caps.as_ref() {
            detail = detail.child(self.plugin_chain_block(caps));
        }
        detail = detail
            .child(plugin_meta("类型", type_field.to_string()))
            .child(plugin_meta("层", layer.to_string()))
            .child(plugin_meta("必需", required.to_string()))
            .child(plugin_meta("来源 crate", crate_name.to_string()))
            .child(plugin_meta(
                "客户端登记",
                match kind {
                    Kind::Module => match registered {
                        Some(_) => "已登记 capability.rs".to_string(),
                        None => "未登记".to_string(),
                    },
                    // 库没有入口，也没什么可登记的：这不是漏项。
                    Kind::Lib => "库（无入口）".to_string(),
                    Kind::Unregistered => "未登记".to_string(),
                },
            ));
        if let Some(description) = view.description.filter(|d| !d.is_empty()) {
            detail = detail.child(
                div()
                    .text_size(t.fs(10.5))
                    .text_color(rgb(faint()))
                    .child(description.to_string()),
            );
        }

        // 端点：模块列清单；库**不硬撑一份空列表**，一句话说完，
        // 真正的内容在下面那张关系图（它被谁用 / 它用谁）。
        let mut eps = div().flex().flex_col().gap(t.d(1.));
        match kind {
            Kind::Module => {
                eps = eps.child(
                    div()
                        .text_size(t.fs(10.))
                        .text_color(rgb(faint()))
                        .child(format!("端点 {}", view.endpoints.len())),
                );
                for endpoint in view.endpoints {
                    let (method, path) = crate::capability::split_endpoint(endpoint)
                        .unwrap_or((endpoint.as_str(), ""));
                    eps = eps.child(
                        div()
                            .flex()
                            .gap(t.d(8.))
                            .text_size(t.fs(10.5))
                            .child(
                                div()
                                    .w(t.d(38.))
                                    .flex_none()
                                    .text_color(rgb(if method == "POST" {
                                        t.p.accent_fg
                                    } else {
                                        muted()
                                    }))
                                    .child(method.to_string()),
                            )
                            .child(div().text_color(rgb(t.p.text_2)).child(path.to_string())),
                    );
                }
            }
            Kind::Lib => {
                eps = eps.child(
                    div()
                        .text_size(t.fs(10.5))
                        .text_color(rgb(faint()))
                        .child("库不提供端点"),
                );
            }
            Kind::Unregistered => {
                eps = eps.child(
                    div()
                        .text_size(t.fs(10.5))
                        .text_color(rgb(t.p.warn))
                        .child("端点没进引擎的清单（未登记）"),
                );
            }
        }
        detail = detail.child(eps);
        // 关系（它依赖谁 / 谁依赖它）：大屏画图，挤的那两档换竖排 —— 见
        // `demo/plugin-relations/`（02 迷你图）与 `demo/plugin-relations-narrow/`（M2 竖排）。
        detail = detail.child(self.plugin_relations(view, index, narrow, pane_w, cx));

        if narrow {
            div()
                .flex()
                .flex_col()
                .gap(t.d(10.))
                .child(
                    div()
                        .id(ElementId::Name("about-plugin-back".into()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.about_detail_open = false;
                            cx.notify();
                        }))
                        .px(t.d(6.))
                        .py(t.d(4.))
                        .text_size(t.fs(12.))
                        .text_color(rgb(t.p.text_2))
                        .hover(|h| h.bg(rgb(t.p.line_soft)))
                        .child("← 插件"),
                )
                .child(detail)
                .into_any_element()
        } else {
            detail.into_any_element()
        }
    }

    // ── 保存 ────────────────────────────────────────────────

    /// 把输入框里的 host 写回配置文件，然后重连。
    ///
    /// 校验只挡「一定错」的：空值、host 不带协议。剩下的交给连接时报 ——
    /// 客户端猜地址对不对就等于有了第二个真相。
    pub(crate) fn save_settings(&mut self, cx: &mut Context<Self>) {
        let host = self.host_input.read(cx).value().trim().to_string();

        let bad = |msg: String| Some((msg, true));
        let problem = if host.is_empty() {
            bad("host 不能为空".into())
        } else if !(host.starts_with("http://") || host.starts_with("https://")) {
            bad("host 要以 http:// 或 https:// 开头".into())
        } else {
            None
        };
        if let Some(msg) = problem {
            self.settings_msg = Some(msg);
            cx.notify();
            return;
        }

        let next = Config { host, token: self.conn.token.clone() };
        match next.save() {
            Ok(path) => {
                self.conn = next;
                self.settings_msg = Some((format!("已写入 {}", path.display()), false));
                self.connect(cx);
            }
            Err(e) => {
                self.settings_msg = Some((e, true));
                cx.notify();
            }
        }
    }
}

// ── 小件 ────────────────────────────────────────────────────

// ── 声音页的小件 ────────────────────────────────────────────

/// 组标签（「提醒 · 你没在看的时候」这种）。10.5px + 淡色 + 一点字距，
/// 靠字号和留白分区，不靠色块 —— 这是皮里的规矩。
fn sound_section_label(t: crate::theme::Skin, text: &'static str) -> AnyElement {
    div()
        .mt(t.d(6.))
        .px(t.d(2.))
        .text_size(t.fs(10.5))
        .text_color(rgb(t.p.faint))
        .child(text)
        .into_any_element()
}

/// 一组浅底卡片。里面几行由调用方给，行间的发丝线由 `sound_row` 自己画
/// （最后一行不画 —— 卡片内边距下面紧跟一条线会像「还有内容」）。
fn sound_card(rows: Vec<AnyElement>) -> AnyElement {
    let t = t();
    // 行间的发丝线由这里插，不让每一行自己判断"我是不是最后一行" ——
    // 那要多一个参数，而且加一行就得改上一行。
    let mut body: Vec<AnyElement> = Vec::with_capacity(rows.len() * 2);
    for (i, row) in rows.into_iter().enumerate() {
        if i > 0 {
            body.push(
                div()
                    .flex_none()
                    .h(t.d(1.))
                    .w_full()
                    .bg(rgb(t.p.line_soft))
                    .into_any_element(),
            );
        }
        body.push(row);
    }
    div()
        .flex()
        .flex_col()
        .px(t.d(12.))
        .py(t.d(2.))
        .rounded(t.r(8.))
        .bg(rgb(t.p.surface))
        .children(body)
        .into_any_element()
}

/// 一行：名字 + 说明 + [试听][开关]。
///
/// `checked == None` 表示**引擎还没有这个信号** —— 那时不画开关，只把行压成灰的。
/// 摆一个点得动的开关等于骗人（`settings.rs` 开头那条规矩）。
fn sound_row(
    t: crate::theme::Skin,
    id: &'static str,
    name: &'static str,
    desc: &'static str,
    cue: crate::sound::Cue,
    checked: Option<bool>,
    on_switch: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(t.d(14.))
        .py(t.d(9.))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(t.d(0.))
                .child(div().text_size(t.fs(13.)).child(name))
                .child(
                    div()
                        .mt(t.d(2.))
                        .text_size(t.fs(11.5))
                        .text_color(rgb(t.p.muted))
                        .child(desc),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(t.d(10.))
                .flex_none()
                .child(try_button(t, id, cue))
                .child(sound_switch(
                    t,
                    id,
                    checked.unwrap_or(false),
                    // 点一下 = 取反。"变成什么值"只在这里算一次，调用方那五处
                    // 全都写的是 `set(cue, *on)`，不用各自记得取反。
                    move |_ev, w, cx| on_switch(&!checked.unwrap_or(false), w, cx),
                )),
        )
        .into_any_element()
}

/// 开关。**自己搭，不用组件库的 `Switch`。**
///
/// 组件那个取的是 `theme()` 里的 `tokens.primary`，而 `theme.rs` 只推了
/// `colors.primary`（实测出来是黑的）；它的圆角又直接吃 `theme.radius`，
/// 换到「单色」这种直角皮上整个控件会退化成两个方块。这个项目的皮本来就是
/// div 手搭的（`pill` / `nav_toggle` 都是），开关也照这个来：颜色和圆角都从
/// 当前皮拿，没有第二种真相。
///
/// 不做动画：状态变化立刻可见就够（皮的规矩是"短、直、有目的"）。
fn sound_switch(
    t: crate::theme::Skin,
    id: &'static str,
    on: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let track_h = t.d(20.);
    let knob = t.d(16.);
    div()
        .id(ElementId::Name(format!("{id}-sw").into()))
        .on_click(handler)
        .flex()
        .items_center()
        .flex_none()
        .w(t.d(36.))
        .h(track_h)
        .p(t.d(2.))
        .rounded(t.r(10.))
        .bg(rgb(if on { t.p.accent } else { t.p.disabled }))
        .cursor_pointer()
        .when(on, |el| el.justify_end())
        .hover(|el| el.opacity(0.85))
        .child(
            div()
                .flex_none()
                .w(knob)
                .h(knob)
                .rounded(t.r(8.))
                .bg(rgb(t.p.panel)),
        )
        .into_any_element()
}

/// 「引擎还没有这个信号」的那一行：不画开关、不画试听，整行压灰。
fn sound_row_pending(t: crate::theme::Skin, name: &'static str, desc: &'static str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(t.d(14.))
        .py(t.d(9.))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(t.d(0.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t.d(8.))
                        .child(
                            div()
                                .text_size(t.fs(13.))
                                .text_color(rgb(t.p.faint))
                                .child(name),
                        )
                        .child(
                            div()
                                .px(t.d(5.))
                                .py(t.d(1.))
                                .rounded(t.r(3.))
                                .border(t.d(1.))
                                .border_color(rgb(t.p.line))
                                .text_size(t.fs(10.))
                                .text_color(rgb(t.p.faint))
                                .child("无此信号"),
                        ),
                )
                .child(
                    div()
                        .mt(t.d(2.))
                        .text_size(t.fs(11.5))
                        .text_color(rgb(t.p.faint))
                        .child(desc),
                ),
        )
        .into_any_element()
}

/// 「试听」。**穿过偏好**：这一行现在是关的也能听 —— 点它的人就是想知道那是什么声。
fn try_button(t: crate::theme::Skin, id: &'static str, cue: crate::sound::Cue) -> AnyElement {
    div()
        .id(ElementId::Name(format!("sound-try-{id}").into()))
        .on_click(move |_: &ClickEvent, _w, _cx| crate::sound::preview(cue))
        .flex()
        .items_center()
        .gap(t.d(5.))
        .h(t.d(24.))
        .px(t.d(9.))
        .rounded(t.r(5.))
        .border(t.d(1.))
        .border_color(rgb(t.p.line_strong))
        .text_size(t.fs(11.5))
        .text_color(rgb(t.p.text_2))
        .hover(move |el| {
            el.bg(rgb(t.p.accent_soft))
                .border_color(rgb(t.p.accent))
                .text_color(rgb(t.p.accent_fg))
        })
        .child("试听")
        .child(Icon::new(IconName::Play).with_size(Size::Size(t.d(10.))))
        .into_any_element()
}

/// 页脚那条"这不是开关，是规则"。写死在版面上，不给开关 —— 少一个设置项就是赚。
fn sound_note(t: crate::theme::Skin) -> AnyElement {
    div()
        .flex()
        .gap(t.d(8.))
        .pt(t.d(2.))
        .child(
            Icon::new(IconName::Info)
                .size(t.d(13.))
                .text_color(rgb(t.p.faint)),
        )
        .child(
            div()
                .flex_1()
                // 少了这一行，长句不换行、直接顶出卡片右边 —— flex 子项的 min-width
                // 默认是内容宽，不是零（`settings_pane` 里那些 `min_w(0)` 是同一个坑）。
                .min_w(t.d(0.))
                .text_size(t.fs(11.5))
                .text_color(rgb(t.p.muted))
                .child(
                    // 不能写成 `\` 续行：续行只吃掉换行，**后面那行开头的缩进会原样
                    // 进字符串**，界面上就会看到一大段空白。宁可这一行长着，也别断。
                    concat!(
                        "完成和出错只在窗口不在前台时响：你正看着它跑完，视觉反馈就够了。",
                        "发送和停止是你刚动过手，永远响。同一件事两秒内不重复，音量跟系统走。",
                    ),
                ),
        )
        .into_any_element()
}

/// 设置页的按钮。不用 `component::button::Button` —— 它的 variant 会把自定义底色
/// 压成淡色（实测 `#07c160` 出来是 20% 透明的一层淡绿），而这个项目的皮本来
/// 就是 div 手搭的，颜色自己拿着更省事。
/// 主题卡片里那张缩略图：最左图标条 + 会话列表 + 聊天区两个气泡。
///
/// 全部颜色从 `Theme` 取 —— 这是主题色目前唯一真正被用到的地方（渲染层还没接），
/// 所以加一套皮时，这张图就是第一眼能看出区别的东西。
fn theme_thumb(card: crate::theme::Skin, t: crate::theme::Skin) -> AnyElement {
    let p = card.p;
    div()
        .flex()
        .w_full()
        .h(t.d(84.))
        .rounded(t.r(4.))
        .overflow_hidden()
        .child(div().w(t.d(14.)).h_full().bg(rgb(p.sidebar)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t.d(3.))
                .w(t.d(52.))
                .h_full()
                .p(t.d(5.))
                .bg(rgb(p.list_bg))
                .child(div().h(t.d(4.)).w_full().rounded(t.r(2.)).bg(rgb(p.line)))
                .child(div().h(t.d(4.)).w_full().rounded(t.r(2.)).bg(rgb(p.line)))
                .child(div().h(t.d(4.)).w(t.d(28.)).rounded(t.r(2.)).bg(rgb(p.accent))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t.d(5.))
                .flex_1()
                .h_full()
                .p(t.d(6.))
                .bg(rgb(p.chat_bg))
                .child(
                    div()
                        .h(t.d(10.))
                        .w(t.d(36.))
                        .rounded(t.r(4.))
                        .bg(rgb(p.bubble_other)),
                )
                .child(
                    div()
                        .h(t.d(10.))
                        .w(t.d(30.))
                        .rounded(t.r(4.))
                        .bg(rgb(p.bubble_me)),
                ),
        )
        .into_any_element()
}

/// 一套图的显示名：包 id 去掉 `robohash-` 前缀的中文名（引擎不给 title 时用）。
/// 真名在包 JSON 的 `name` 里，这里只在读不到时兜底 —— 不另开一份词表。
fn set_title(package: &str) -> String {
    match package.strip_prefix("robohash-") {
        Some("robots") => "经典机器人".into(),
        Some("monsters") => "怪物".into(),
        Some("heads") => "机械头".into(),
        Some("cats") => "猫".into(),
        Some("humans") => "人类技师".into(),
        Some("apes") => "星际猿".into(),
        Some(other) if !other.is_empty() => other.to_string(),
        _ => package.to_string(),
    }
}

/// 上游 set1 的十个配色名 → 色值（只用于设置页那排色点；图片本身是原色）。
fn palette_color(color: &str) -> u32 {
    match color {
        "blue" => 0x5a8fd6,
        "brown" => 0x8a6244,
        "green" => 0x5aa86a,
        "grey" => 0x9aa0a6,
        "orange" => 0xe2913c,
        "pink" => 0xe78bb0,
        "purple" => 0x8b7ad0,
        "red" => 0xd4594f,
        "white" => 0xe9e9e9,
        "yellow" => 0xe6c84f,
        _ => 0xcccccc,
    }
}

fn pill(
    id: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, fg, hover) = if primary {
        (t().p.accent, t().p.panel, t().p.accent_hover)
    } else {
        (t().p.hover, t().p.text_2, t().p.line_soft)
    };
    div()
        .id(ElementId::Name(id.into()))
        .on_click(handler)
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(30.))
        .px(t().d(14.))
        .rounded(t().r(5.))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(t().fs(12.))
        .hover(move |el| el.bg(rgb(hover)))
        .child(label.into())
        .into_any_element()
}

fn group_label(text: &'static str) -> AnyElement {
    div()
        .px(t().d(10.))
        .pt(t().d(4.))
        .pb(t().d(5.))
        .text_size(t().fs(10.))
        .text_color(rgb(faint()))
        .child(text)
        .into_any_element()
}

fn menu_row(
    id: &'static str,
    icon: IconName,
    label: impl Into<SharedString>,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(ElementId::Name(id.into()))
        .when(enabled, |el| el.on_click(handler))
        .when(enabled, |el| el.hover(|h| h.bg(rgb(t().p.hover))))
        .flex()
        .items_center()
        .gap(t().d(10.))
        .h(t().d(32.))
        .px(t().d(10.))
        .rounded(t().r(6.))
        .when(!enabled, |el| el.opacity(0.45))
        .child(
            Icon::new(icon)
                .with_size(Size::Size(t().d(15.)))
                .text_color(rgb(t().p.muted)),
        )
        .child(div().text_size(t().fs(12.5)).child(label.into()))
        .into_any_element()
}

fn info_row(label: &'static str, value: String) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .h(t().d(30.))
        .px(t().d(10.))
        .text_size(t().fs(12.))
        .child(div().text_color(rgb(t().p.text_2)).child(label))
        .child(div().flex_1())
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child(value),
        )
        .into_any_element()
}

fn field(label: &'static str, input: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(t().d(5.))
        .w_full()
        .min_w(t().d(0.))
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.muted))
                .child(label),
        )
        .child(div().w_full().min_w(t().d(0.)).child(input))
        .into_any_element()
}

/// 详情里「最新版本」那一格的字。**只给值** —— 结论（有新版 / 已是最新 / 比不了）
/// 由 `updates_bar` 说；这里给 `—` 的情形一律是「没有可比的最新值」。
fn latest_text(story: &crate::update_check::Story<'_>) -> String {
    use crate::update_check::Story;
    match story {
        Story::Outdated { latest, .. } => latest.to_string(),
        Story::UpToDate { current } => current.to_string(),
        _ => "—".to_string(),
    }
}

/// 插件页的一行。点击选中并进入详情（窄窗由 `about_detail_open` 控制）。
///
/// 模块和库走**同一副骨架**（名字 + vendor 胶囊；右边两行字），行高不跳：
/// 模块右边是 `v{版本} 状态 {启用}` / `{n} 端点`，库是 `库` / `零端点` —
/// 文案的判定全在 `plugin_page::row_meta`，这里只上色。
///
/// `badge`: 仓库里的新版本号（只有确实比装着的新才给 `Some`；见
/// `update_check::Story::badge`）。没有就一个像素都不多 —— 行高与文案位置不变。
/// 只有模块有 badge，库 / 未登记传 `None`。
fn plugin_row(
    view: &crate::plugin_page::View<'_>,
    selected: bool,
    badge: Option<&str>,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    use crate::plugin_page::Kind;
    let t = t();
    let name = view.name.to_string();
    let label = crate::capability::plugin_title(&name).to_string();
    // 方案 C：第二行是供应商胶囊；老引擎 / 没有 plugin.toml 的模块给「—」，行高不变。
    // 库不在 capabilities 里，没有 vendor → 也是「—」。
    let vendor = crate::capability::vendor_label(view.vendor).to_string();
    let meta = crate::plugin_page::row_meta(view);
    // 圆点颜色：模块跟启用状态走；库是「没有状态」= faint；未登记用琥珀。
    let color = match view.kind {
        Kind::Module => {
            if view.enabled == Some(true) {
                t.p.ok
            } else {
                t.p.muted
            }
        }
        Kind::Lib => t.p.faint,
        Kind::Unregistered => t.p.warn,
    };
    div()
        .id(ElementId::Name(format!("about-plugin-{name}").into()))
        .on_click(cx.listener({
            let name = name.clone();
            move |this, _: &ClickEvent, _, cx| {
                this.about_selected = Some(name.clone());
                this.about_detail_open = true;
                cx.notify();
            }
        }))
        .flex()
        .items_center()
        .gap(t.d(8.))
        .px(t.d(8.))
        .py(t.d(7.))
        .rounded(t.r(5.))
        .when(selected, |el| el.bg(rgb(t.p.accent_soft)))
        .when(!selected, |el| el.hover(|h| h.bg(rgb(t.p.row_hover))))
        .child(
            div()
                .w(t.d(6.))
                .h(t.d(6.))
                .flex_none()
                .rounded_full()
                .bg(rgb(color)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t.d(2.))
                .min_w(t.d(0.))
                .flex_1()
                // 名字行尾的新版本徽标（demo `plugin-updates` 的 M3）：实心 accent 块 +
                // `on_accent` 字。它只回答「这行落后了、落后到哪一版」，不解释理由（详情里有）。
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(t.d(6.))
                        .min_w(t.d(0.))
                        .child(
                            div()
                                .text_size(t.fs(12.))
                                .text_color(rgb(if selected { t.p.accent_fg } else { t.p.text }))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(label),
                        )
                        .when_some(badge, |el, badge| {
                            el.child(
                                div()
                                    .flex_none()
                                    .px(t.d(5.))
                                    .h(t.d(15.))
                                    .flex()
                                    .items_center()
                                    .rounded(t.r(3.))
                                    .bg(rgb(t.p.accent))
                                    .text_color(rgb(t.p.on_accent))
                                    .text_size(t.fs(9.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(badge.to_string()),
                            )
                        }),
                )
                .child(
                    div().flex().child(
                        div()
                            .px(t.d(4.))
                            .h(t.d(15.))
                            .flex()
                            .items_center()
                            .border(t.d(1.))
                            .border_color(rgb(t.p.line_soft))
                            .text_size(t.fs(9.5))
                            .text_color(rgb(muted()))
                            .child(vendor),
                    ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(t.d(2.))
                .flex_none()
                .child(
                    // #19：`v{版本} 状态 {值}` —— 标签 muted，值跟上那个圆点同色。
                    // 库没有状态（不在 capabilities），上行只有「库」两个字。
                    div()
                        .flex()
                        .gap(t.d(4.))
                        .child(
                            div()
                                .text_size(t.fs(10.5))
                                .text_color(rgb(muted()))
                                .child(meta.top_label),
                        )
                        .when_some(meta.top_value, |el, value| {
                            el.child(div().text_size(t.fs(10.5)).text_color(rgb(color)).child(value))
                        }),
                )
                .child(
                    div()
                        .text_size(t.fs(10.))
                        .text_color(rgb(faint()))
                        .child(meta.bottom),
                ),
        )
        .into_any_element()
}

/// 列表分段标题：左边名字、右边条数（`依赖层 · 库` / `16`）。
///
/// 分段是「图里有、capabilities 里没有」的那一层 —— 数不是硬写的，是推导出来的。
fn section_head(title: &'static str, count: usize) -> AnyElement {
    let t = t();
    div()
        .flex()
        .items_baseline()
        .justify_between()
        .gap(t.d(8.))
        .pt(t.d(10.))
        .pb(t.d(2.))
        .px(t.d(8.))
        .child(div().text_size(t.fs(10.5)).text_color(rgb(muted())).child(title))
        .child(div().text_size(t.fs(10.)).text_color(rgb(faint())).child(count.to_string()))
        .into_any_element()
}

/// 阅读列的空 / 错状态：一句标题 + 一段人话。不用警示红 —— 文档没装不是错误。
fn doc_notice(
    t: crate::theme::Skin,
    title: &'static str,
    detail: &str,
    command: Option<&str>,
) -> AnyElement {
    let mut box_ = div()
        .flex()
        .flex_col()
        .gap(t.d(6.))
        .p(t.d(12.))
        .bg(rgb(t.p.surface))
        .border(t.d(1.))
        .border_color(rgb(t.p.line_soft))
        .child(div().text_size(t.fs(12.5)).text_color(rgb(t.p.text)).child(title))
        .child(
            div()
                .text_size(t.fs(11.5))
                .text_color(rgb(muted()))
                .child(detail.to_string()),
        );
    if let Some(command) = command {
        box_ = box_.child(
            div()
                .mt(t.d(4.))
                .font_family("JetBrainsMono")
                .text_size(t.fs(11.))
                .text_color(rgb(t.p.accent_fg))
                .child(command.to_string()),
        );
    }
    box_.into_any_element()
}

// ── 模块关系图（插件页详情）──────────────────────────────────────────────
//
// 大屏是 demo `plugin-relations` 的 02 迷你图；挤的两档是 demo `plugin-relations-narrow`
// 的 M2 竖排。几何量全部在这里写死一份 —— canvas 画线用的是**同一组常量**，
// 不是二次测量（测量要等布局，画线等不到）。

/// 图里两侧列的宽（`t.d` 之前的值）。
const G_COL: f32 = 132.;
/// 中间那块「本模块」的宽。
const G_HUB: f32 = 168.;
/// 每个节点一行的高、行间隙。
const G_ROW: f32 = 19.;
const G_GAP: f32 = 4.;
/// 每侧最多画几个，多的写 `+N`。
const G_MAX: usize = 6;
/// 图的最小可用宽：两列 + hub + 两个 8px 缝。
const G_MIN: f32 = G_COL * 2. + G_HUB + 16.;

/// 插件页详情右栏能用的宽度（内容宽，不含内边距）。
///
/// 骨架的真值都在 `about_plugins` / `settings_pane` 里：导航 170、内容内边距 22
/// （窄窗 14）、列表 268、详情的左边线 1 + 左内边距 18。**这是一个估算**：它只用来
/// 决定「图画不画得下」，不影响布局本身（布局由 flex 说了算）。
pub(crate) fn plugin_pane_width(viewport_w: f32, narrow: bool) -> f32 {
    plugin_pane_width_at(viewport_w, narrow, t().density)
}

/// 同上，但密度是显式参数（单测用得上：判据不能跟着当前皮漂）。
pub(crate) fn plugin_pane_width_at(viewport_w: f32, narrow: bool, density: f32) -> f32 {
    let chrome = if narrow {
        170. + 2. * 14.
    } else {
        170. + 2. * 22. + 268. + 1. + 18.
    };
    (viewport_w - chrome * density).max(0.)
}

/// 这点宽度放得下 02 那张图吗。960–1000 这条缝最常见（两栏都在、详情只有四百多）。
///
/// 两边都乘密度：图里的 132/168 也是走 `t.d()`，所以判据要跟皮一起缩，
/// 否则密度 1.05 的皮会被判成「放得下」而实际差十几像素。
pub(crate) fn graph_fits(pane_w: f32) -> bool {
    graph_fits_at(pane_w, t().density)
}

pub(crate) fn graph_fits_at(pane_w: f32, density: f32) -> bool {
    pane_w >= (G_MIN + 12.) * density
}

/// 一个可点的插件胶囊（点了换到那个条目）。
///
/// 三类节点一眼分得开（票面钉死）：模块实心边框、库**空心**（虚线 + 更暗的字）、
/// 未登记琥珀。同屏 31 个名字里有 17 个是库，不画空心就会被当成「点不开的模块」。
fn rel_chip(
    name: &str,
    kind: Option<crate::plugin_page::Kind>,
    height: Option<f32>,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    use crate::plugin_page::Kind;
    let t = t();
    let id = format!("rel-chip-{name}");
    let click_name = name.to_string();
    let kind = kind.unwrap_or(Kind::Module);
    let (border, text) = match kind {
        Kind::Module => (t.p.line_soft, t.p.text_2),
        Kind::Lib => (t.p.line_soft, t.p.faint),
        Kind::Unregistered => (t.p.warn, t.p.warn),
    };
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .items_center()
        .flex_none()
        .max_w_full()
        .when_some(height, |el, h| el.h(px(h)))
        .px(t.d(7.))
        .when(height.is_none(), |el| el.py(t.d(1.)))
        .border(t.d(1.))
        .border_color(rgb(border))
        .when(kind == Kind::Lib, |el| el.border_dashed())
        .text_size(t.fs(11.))
        .font_family("JetBrainsMono")
        .text_color(rgb(text))
        .hover(|h| h.bg(rgb(t.p.line_soft)).text_color(rgb(t.p.text)))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.about_selected = Some(click_name.clone());
            this.about_detail_open = true;
            cx.notify();
        }))
        .child(div().min_w(t.d(0.)).truncate().child(name.to_string()))
        .into_any_element()
}

/// 本模块 / 本库那块（图中间 / 竖排中间同一副长相）。
///
/// 第二行：模块用 capabilities 的 `crate`，库用包的 `via` 反推的包名；
/// 两样都没有时给个种类字（`库` / `未登记`），不拿 `—` 把人扔在半空。
fn rel_hub(view: &crate::plugin_page::View<'_>, width: Option<f32>) -> AnyElement {
    let t = t();
    let subtitle = view.crate_name.unwrap_or_else(|| view.kind.type_text());
    div()
        .flex()
        .flex_col()
        .gap(t.d(2.))
        .flex_none()
        .when_some(width, |el, w| el.w(px(w)))
        .px(t.d(10.))
        .py(t.d(8.))
        .border(t.d(1.))
        .border_color(rgb(t.p.line))
        .bg(rgb(t.p.panel_alt))
        .child(
            div()
                .min_w(t.d(0.))
                .truncate()
                .text_size(t.fs(12.5))
                .font_family("JetBrainsMono")
                .child(view.name.to_string()),
        )
        .child(
            div()
                .min_w(t.d(0.))
                .truncate()
                .text_size(t.fs(10.))
                .text_color(rgb(faint()))
                .font_family("JetBrainsMono")
                .child(subtitle.to_string()),
        )
        .into_any_element()
}

/// canvas 画线要的那点几何量。
#[derive(Clone, Copy)]
struct Fan {
    col: f32,
    hub: f32,
    row: f32,
    gap: f32,
    shown_l: usize,
    rows_l: usize,
    shown_r: usize,
    rows_r: usize,
}

/// 02 迷你图：左依赖 / 中本模块 / 右被依赖，折线在 hub 的左右两侧汇成一条竖线。
fn relation_graph(
    view: &crate::plugin_page::View<'_>,
    index: &crate::plugin_page::Index,
    deps: &[crate::plugin_graph::Edge],
    dependents: &[crate::plugin_graph::Edge],
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let t = t();
    let row = f32::from(t.d(G_ROW));
    let gap = f32::from(t.d(G_GAP));
    let col = f32::from(t.d(G_COL));
    let hub = f32::from(t.d(G_HUB));
    let shown_l = deps.len().min(G_MAX);
    let shown_r = dependents.len().min(G_MAX);
    let rows_l = shown_l + usize::from(deps.len() > G_MAX);
    let rows_r = shown_r + usize::from(dependents.len() > G_MAX);
    let rows = rows_l.max(rows_r).max(1);
    // 只有一行时也留出 hub 的高度，不然中间那块会顶出图外。
    let h = (rows as f32 * (row + gap) - gap).max(f32::from(t.d(44.)));

    let column = |edges: &[crate::plugin_graph::Edge],
                  shown: usize,
                  left: bool,
                  cx: &mut Context<Desktop>| {
        let mut c = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(gap))
            .w(px(col))
            .h(px(h))
            .justify_center()
            .when(left, |el| el.items_start())
            .when(!left, |el| el.items_end());
        if shown == 0 {
            c = c.child(
                div()
                    .text_size(t.fs(10.))
                    .text_color(rgb(faint()))
                    .child(if left { "没声明依赖" } else { "没人依赖它" }),
            );
        }
        for edge in edges.iter().take(shown) {
            c = c.child(rel_chip(&edge.module, index.kind(&edge.module), Some(row), cx));
        }
        if edges.len() > G_MAX {
            c = c.child(
                div()
                    .text_size(t.fs(10.))
                    .text_color(rgb(faint()))
                    .child(format!("+{}", edges.len() - G_MAX)),
            );
        }
        c
    };

    let fan = Fan {
        col,
        hub,
        row,
        gap,
        shown_l,
        rows_l,
        shown_r,
        rows_r,
    };
    let wire = rgb(t.p.line_soft);
    let lines = div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h_full()
        .child(
            canvas(
                move |_, _, _| fan,
                move |bounds, fan, window, _| {
                    // `paint_path` 吃绝对坐标：canvas 原点不一定是 (0,0)（坑 34）。
                    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                    let (w, h) = (
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                    );
                    let at = |x: f32, y: f32| point(px(ox + x), px(oy + y));
                    let hub_x0 = (w - fan.hub) / 2.;
                    let hub_x1 = hub_x0 + fan.hub;
                    let hub_y = h / 2.;
                    let step = fan.row + fan.gap;
                    let col_h = |rows: usize| {
                        if rows == 0 {
                            0.
                        } else {
                            rows as f32 * step - fan.gap
                        }
                    };
                    let mid_y = |rows: usize, i: usize| {
                        (h - col_h(rows)) / 2. + i as f32 * step + fan.row / 2.
                    };

                    // 左边：从胶囊右沿横到中线，竖着落到 hub 中线，再横进 hub。
                    let mx_l = (fan.col + hub_x0) / 2.;
                    for i in 0..fan.shown_l {
                        let y = mid_y(fan.rows_l, i);
                        let mut b = PathBuilder::stroke(px(1.));
                        b.move_to(at(fan.col, y));
                        b.line_to(at(mx_l, y));
                        b.line_to(at(mx_l, hub_y));
                        b.line_to(at(hub_x0, hub_y));
                        if let Ok(path) = b.build() {
                            window.paint_path(path, wire);
                        }
                    }
                    // 右边：镜像。
                    let mx_r = (hub_x1 + (w - fan.col)) / 2.;
                    for i in 0..fan.shown_r {
                        let y = mid_y(fan.rows_r, i);
                        let mut b = PathBuilder::stroke(px(1.));
                        b.move_to(at(hub_x1, hub_y));
                        b.line_to(at(mx_r, hub_y));
                        b.line_to(at(mx_r, y));
                        b.line_to(at(w - fan.col, y));
                        if let Ok(path) = b.build() {
                            window.paint_path(path, wire);
                        }
                    }
                },
            )
            .size_full(),
        );

    div()
        .relative()
        .w_full()
        .h(px(h))
        .child(lines)
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .h_full()
                .child(column(deps, shown_l, true, cx))
                .child(rel_hub(view, Some(hub)))
                .child(column(dependents, shown_r, false, cx)),
        )
        .into_any_element()
}

/// M2 竖排：`依赖 ↓ 本模块 ↑ 被依赖`。窄窗（<900 单栏）和挤的两档都用这套。
fn relation_column(
    view: &crate::plugin_page::View<'_>,
    index: &crate::plugin_page::Index,
    deps: &[crate::plugin_graph::Edge],
    dependents: &[crate::plugin_graph::Edge],
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let t = t();
    let seg = |title: String,
               edges: &[crate::plugin_graph::Edge],
               empty: &'static str,
               cx: &mut Context<Desktop>| {
        let mut s = div().flex().flex_col().gap(t.d(5.)).child(
            div()
                .text_size(t.fs(10.))
                .text_color(rgb(faint()))
                .child(title),
        );
        if edges.is_empty() {
            s = s.child(
                div()
                    .text_size(t.fs(11.))
                    .text_color(rgb(faint()))
                    .child(empty),
            );
        } else {
            s = s.child(
                div().flex().flex_wrap().gap(t.d(4.)).children(
                    edges
                        .iter()
                        .map(|e| rel_chip(&e.module, index.kind(&e.module), None, cx))
                        .collect::<Vec<_>>(),
                ),
            );
        }
        s
    };
    let arrow = |glyph: &'static str, hint: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(t.d(8.))
            .py(t.d(3.))
            .child(div().text_size(t.fs(10.)).text_color(rgb(faint())).child(glyph))
            .child(div().h(t.d(1.)).flex_1().bg(rgb(t.p.line_soft)))
            .child(div().text_size(t.fs(10.)).text_color(rgb(faint())).child(hint))
    };

    div()
        .flex()
        .flex_col()
        .min_w(t.d(0.))
        .child(seg(
            format!("依赖 {}", deps.len()),
            deps,
            "plugin.toml 没声明依赖",
            cx,
        ))
        .child(arrow("↓", "往下走"))
        .child(rel_hub(view, None))
        .child(arrow("↑", "往上看"))
        .child(seg(
            format!("被依赖 {}", dependents.len()),
            dependents,
            "没有模块声明依赖它",
            cx,
        ))
        .into_any_element()
}

/// 版本对照那颗小按钮（「检查更新」/「重试」）。两处同一副长相、同一个动作，
/// 只有 id 与文案不同 —— 分开写迟早一处改了另一处没改。
///
/// `enabled = false` 是「正在查」：灰掉、不挂点击（灰了还能点是最烦的那种 bug）。
fn updates_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let t = t();
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .px(t.d(8.))
        .py(t.d(3.))
        .rounded(t.r(4.))
        .border(t.d(1.))
        .border_color(rgb(if enabled { t.p.line } else { t.p.line_soft }))
        .text_size(t.fs(11.))
        .text_color(rgb(if enabled { t.p.text_2 } else { t.p.faint }))
        .when(enabled, |el| {
            el.hover(|h| h.bg(rgb(t.p.line_soft))).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| this.refresh_updates(cx),
            ))
        })
        .child(label)
        .into_any_element()
}

/// 详情里那几条「带子」（更新条 / 仓库更新的提示）的公共壳：底、边、圆角、内边距。
///
/// 只在这里写一次 —— 两处带子的边框与底色必须同调（真机上一条有边一条没边，
/// 看起来像两种情况）；`warn` 是「这一条在说坏消息」（黄底、无边框）。
fn note_band(warn: bool) -> Div {
    let t = t();
    div()
        .flex()
        .items_center()
        .gap(t.d(10.))
        .p(t.d(8.))
        .rounded(t.r(5.))
        .when(warn, |el| el.bg(rgb(t.p.warn_soft)))
        .when(!warn, |el| {
            el.bg(rgb(t.p.panel_alt))
                .border(t.d(1.))
                .border_color(rgb(t.p.line_soft))
        })
}

fn plugin_meta(label: &'static str, value: String) -> AnyElement {
    let t = t();
    div()
        .flex()
        .gap(t.d(10.))
        .text_size(t.fs(11.5))
        .child(
            div()
                .w(t.d(72.))
                .flex_none()
                .text_color(rgb(muted()))
                .child(label),
        )
        .child(div().min_w(t.d(0.)).text_color(rgb(t.p.text_2)).child(value))
        .into_any_element()
}

/// 同 `plugin_meta`，但值本身是元素（启停开关那一行）。
fn plugin_meta_el(label: &'static str, value: AnyElement) -> AnyElement {
    let t = t();
    div()
        .flex()
        .items_center()
        .gap(t.d(10.))
        .text_size(t.fs(11.5))
        .child(
            div()
                .w(t.d(72.))
                .flex_none()
                .text_color(rgb(muted()))
                .child(label),
        )
        .child(div().min_w(t.d(0.)).child(value))
        .into_any_element()
}

fn readonly(label: &'static str, value: String, note: &'static str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(t().d(5.))
        .w_full()
        .min_w(t().d(0.))
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.muted))
                .child(label),
        )
        .child(
            div()
                .w_full()
                .min_w(t().d(0.))
                .p(t().d(8.))
                .rounded(t().r(5.))
                .bg(rgb(t().p.surface))
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .text_size(t().fs(11.))
                .text_color(rgb(t().p.text_2))
                // 引擎地址 / 配置文件路径都是不可断行的长串：窄窗下截断，不撑宽页面。
                .truncate()
                .child(value),
        )
        .child(div().text_size(t().fs(10.5)).text_color(rgb(faint())).child(note))
        .into_any_element()
}

/// `GET /v1/device` 的字段明细，About 面板直接画这些行。
/// 缺字段就不编造 —— 一律 `None`，界面显示「未知」。
#[derive(Debug, Clone, Default)]
pub(crate) struct DeviceFacts {
    pub node: Option<String>,
    pub build: Option<String>,
    pub target: Option<String>,
    pub started_at: Option<String>,
    pub model: Option<String>,
    pub faux: Option<bool>,
    pub available: usize,
}

/// 七个字段的归属表：判据 4 要「每个字段有主」，这里写死谁在哪一屏呈现。
/// `extra` 里那几个字段不进界面，也得写明「不用」的原因。
#[cfg(test)]
pub(crate) fn device_field_owners() -> &'static [(&'static str, &'static str)] {
    &[
        ("node", "设置页 / 关于：引擎版本"),
        ("build", "设置页 / 关于：构建号"),
        ("target", "设置页 / 关于：编译目标"),
        ("startedAt", "设置页 / 关于：引擎已运行 X"),
        ("model", "设置页 / 关于：默认模型"),
        ("available", "设置页 / 关于：可用模型数"),
        ("faux", "设置页 / 关于：演示数据 + 标题栏 DEMO 角标"),
        ("self", "不用：实例名只做服务端寻址，界面已有引擎地址"),
        ("origin", "不用：请求源地址不面向用户"),
        ("data", "不用：引擎侧数据目录，桌面端不碰"),
        ("catalog", "不用：模型目录内容由 /v1/models 提供"),
    ]
}

/// `startedAt` 是 epoch 毫秒，不是时长。客户端只做一次减法显示「引擎已运行 X」，
/// 不缓存、不当真相源；拿不到 / 不是数字就返回 `None`（About 显示「未知」）。
fn started_text(v: Option<&serde_json::Value>, now_ms: i128) -> Option<String> {
    let started = v?.as_i64()? as i128;
    let secs = (now_ms - started).max(0) / 1000;
    if secs < 60 {
        Some(format!("已运行 {secs} 秒"))
    } else if secs < 3600 {
        Some(format!("已运行 {} 分钟", secs / 60))
    } else if secs < 86400 {
        Some(format!("已运行 {} 小时", secs / 3600))
    } else {
        Some(format!("已运行 {} 天", secs / 86400))
    }
}

/// 把 `Device` 压成 About 面板要显示的那几行。纯函数，好钉判据 4。
/// `now_ms` 由调用方给（`std::time::SystemTime`），测试给固定值。
pub(crate) fn device_facts(device: Option<&nous_engine::types::Device>, now_ms: i128) -> DeviceFacts {
    let Some(d) = device else { return DeviceFacts::default() };
    let str_of = |v: Option<&serde_json::Value>| -> Option<String> {
        v.and_then(|v| v.as_str()).map(str::to_string)
    };
    let model = d.model.as_ref().and_then(|m| {
        let provider = str_of(m.get("provider"))?;
        let id = str_of(m.get("modelId"))?;
        Some(format!("{provider}/{id}"))
    });
    DeviceFacts {
        node: d.node.clone(),
        build: str_of(d.extra.get("build")),
        target: str_of(d.extra.get("target")),
        started_at: started_text(d.started_at.as_ref(), now_ms),
        model,
        faux: d.faux,
        available: d.available.len(),
    }
}

fn kv(label: &'static str, value: String) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(t().d(3.))
        .pb(t().d(8.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.muted))
                .child(label),
        )
        .child(div().text_size(t().fs(12.)).child(value))
        .into_any_element()
}

/// 在文件管理器里打开配置文件所在目录。Windows 只发便携包，`explorer` 够用；
/// explorer 的退出码不可靠（成功也常常非 0），一律不看结果。
fn reveal_config() {
    let Ok(path) = Config::save_target() else {
        return;
    };
    let Some(dir) = path.parent().map(|d| d.to_path_buf()) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(&dir).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(&dir).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
}

#[cfg(test)]
mod tests {
    // 不 `use super::*`：gpui 重导出的宏再展开一层会撞递归上限。
    use super::{
        CONFIG_PATH_HINT, default_model_row, device_facts, device_field_owners, graph_fits,
        graph_fits_at, plugin_pane_width, plugin_pane_width_at,
    };
    use nous_engine::types::{Device, ModelRef, Models};

    fn device() -> Device {
        serde_json::from_value(serde_json::json!({
            "node": "0.1.2",
            "build": "abc123",
            "target": "x86_64-unknown-linux-gnu",
            "startedAt": 1_700_000_000_000i64,
            "model": {"provider": "volc-ark", "modelId": "deepseek-v3"},
            "faux": true,
            "data": "/var/lib/nous",
            "catalog": null,
            "available": ["a/b", "c/d"],
            "self": "engine-1",
            "origin": "http://127.0.0.1:4789",
        }))
        .unwrap()
    }

    /// Desk#17：默认模型行的「能不能选 + 理由」纯状态。
    /// 编目空 = 禁用 + 人话；能力灰 = 禁用 + 引擎原文；有编目 = 可选。
    #[test]
    fn default_model_row_state() {
        let models: Models = serde_json::from_value(serde_json::json!({
            "default": {"provider":"p","modelId":"one"},
            "items": [{"provider":"p","modelId":"one","name":"一","thinkingLevels":[]}],
        })).unwrap();
        let row = default_model_row(Some(&models), None);
        assert!(row.enabled);
        assert_eq!(row.current.as_deref(), Some("p/one"));
        assert_eq!(row.items.len(), 1);
        assert!(row.reason.is_none());

        let empty: Models = serde_json::from_value(serde_json::json!({
            "default": null, "items": [],
        })).unwrap();
        let row = default_model_row(Some(&empty), None);
        assert!(!row.enabled);
        assert_eq!(row.reason.as_deref(), Some("引擎没有模型编目"));

        let row = default_model_row(None, None);
        assert!(!row.enabled);
        assert!(row.reason.as_deref().is_some_and(|r| r.contains("没连上引擎")));

        let row = default_model_row(
            Some(&models),
            Some("默认模型还没做（#17 哨兵）".to_string()),
        );
        assert!(!row.enabled);
        assert!(row.reason.as_deref().is_some_and(|r| r.contains("默认模型还没做（#17 哨兵）")));

        // 负向哨兵：回包 default 抄进本地状态（调用方拿它覆盖 Models.default）。
        let receipt_default = ModelRef {
            provider: "p".into(), model_id: "two".into(), extra: Default::default(),
        };
        assert_eq!(receipt_default.key(), "p/two");
    }

    /// 判据 4：七个字段每一个都有主（展示 / 明确不用）。哨兵删一个字段就红。
    #[test]
    fn every_device_field_has_an_owner() {
        let facts = device_facts(Some(&device()), 1_700_000_060_000);
        assert_eq!(facts.node.as_deref(), Some("0.1.2"));
        assert_eq!(facts.build.as_deref(), Some("abc123"));
        assert_eq!(facts.target.as_deref(), Some("x86_64-unknown-linux-gnu"));
        assert!(facts.started_at.unwrap().contains("已运行"));
        assert_eq!(facts.model.as_deref(), Some("volc-ark/deepseek-v3"));
        assert_eq!(facts.available, 2);
        assert_eq!(facts.faux, Some(true));
        let owners = device_field_owners();
        for key in ["node", "build", "target", "startedAt", "model", "available", "faux"] {
            assert!(owners.iter().any(|(k, _)| *k == key), "{key} 没有渲染点 / 不用注释");
        }
        for key in ["self", "origin", "data", "catalog"] {
            assert!(owners.iter().any(|(k, why)| *k == key && why.contains("不用")), "{key} 没有交代");
        }
        let none = device_facts(None, 0);
        assert!(none.node.is_none() && none.faux.is_none() && none.started_at.is_none());
    }

    /// 判据 2：连接页那句人话不许再提 Windows 的路径变量。
    #[test]
    fn connection_hint_never_says_windows_env_var() {
        assert!(!CONFIG_PATH_HINT.contains('%'));
        assert!(CONFIG_PATH_HINT.contains("NOUS_DESKTOP_CONFIG"));
    }
    /// 详情右栏宽度这条估算得跟骨架对得上，否则「980 到底画图还是竖排」会随手改。
    ///
    /// 密度两个极端都钉住：mono（1.05）下 980 那档只剩 ~454，判「放不下」→ 竖排；
    /// 默认皮（1.0）下同一档有 479，够 460 的图 → 画图。这就是 demo 里看到的那条缝。
    #[test]
    fn 关系图放不放得下按详情宽算() {
        // 两栏骨架：170 + 44 + 268 + 1 + 18 = 501；单栏：170 + 28 = 198。
        assert_eq!(plugin_pane_width_at(1200., false, 1.), 699.);
        assert_eq!(plugin_pane_width_at(880., true, 1.), 682.);
        assert!(plugin_pane_width_at(700., false, 1.) < plugin_pane_width_at(700., true, 1.));

        // mono（density 1.05）：980 是最挤的一档，画不下 → 竖排。
        assert!(!graph_fits_at(plugin_pane_width_at(980., false, 1.05), 1.05));
        // 默认皮（density 1.0）：同一档反而放得下，所以判据必须带密度。
        assert!(graph_fits_at(plugin_pane_width_at(980., false, 1.), 1.));
        // 1024 / 1200 两种皮都画图；单栏（<900）宽度富裕，画图也不挤。
        for density in [1., 1.05] {
            assert!(graph_fits_at(plugin_pane_width_at(1024., false, density), density));
            assert!(graph_fits_at(plugin_pane_width_at(1200., false, density), density));
            assert!(graph_fits_at(plugin_pane_width_at(880., true, density), density));
        }
        // 真实皮取的就是 `t().density`（单测里没开帧 → 默认皮）。
        let density = crate::theme::cur().density;
        assert_eq!(plugin_pane_width(1200., false), plugin_pane_width_at(1200., false, density));
        assert_eq!(graph_fits(600.), graph_fits_at(600., density));
    }

}
