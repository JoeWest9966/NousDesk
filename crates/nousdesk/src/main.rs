//! NousDesk 入口。三栏布局、会话、输入、置顶都在 app.rs 里。
//
// 正式包不要控制台黑框：不加这句，Windows 会给进程配一个 console，
// GPUI 的 INFO 日志（字体/GPU/D3D feature level）就打在那个黑窗里。
// debug 构建保留控制台，方便本地看日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// 服务器页那几条单测把 `Result<(Option<Device>, Option<Capabilities>), EngineError>`
// 喂给 `Probe` 的分类函数，`#[test]` + 泛型的展开顶穿了默认的 128（CI 一直报
// 「recursion limit reached while expanding `#[test]`」，指到的行还是模块里第一个
// test —— 按那行查是白费功夫）。这个上限只影响编译期宏展开，不改变任何运行期行为。
#![recursion_limit = "256"]

mod app;
// Desk-A3（#82）：审批中心与 signal 投递（纯 reducer，UI 等 demo 定案）。
mod approval;
mod archive_confirm;
mod archive_menu;
mod archive_page;
mod attachments;
mod board;
mod board_art;
mod capability;
mod branches;
mod category;
// Linux 自绘标题栏（GNOME 不给 server-side decorations）。其它平台不挂这个文件。
#[cfg(target_os = "linux")]
mod chrome;
mod composer;
mod diff;
mod config;
mod config_panel;
mod data_console;
mod dead_paths;
mod delivery;
#[cfg(test)]
mod data_console_tests;
mod draft_store;
mod editor;
mod editor_presets;
// Desk#70 全文搜索：正文索引 / 词法 / 命中计算（UI 只做接线）。
mod ext_search;
#[cfg(test)]
mod ext_search_tests;
mod elements;
mod ext_history;
#[cfg(test)]
mod ext_history_tests;
#[cfg(test)]
mod elements_tests;
mod ext_batch;
#[cfg(test)]
mod ext_batch_tests;
mod export;
mod fonts;
// Desk-A10（#89）：历史 / 目录 / 导出 / 搜索对新增 entry 类型的一致口径。
mod history;
// Desk-A6R3（#95）：上下文条目级管理（挑选态 · 请求装配 · 回执口径）。
mod context_edit;
mod link_bar;
mod live;
mod list_action_icons;
mod local_store;
mod md;
mod nav_ui;
#[cfg(test)]
mod nav_toggle_tests;
#[cfg(test)]
mod nav_ui_tests;
mod new_entry;
// 发布结果桌面通知（Desk#71）。
mod notifier;
mod outbox;
// Desk#100：`/v1/entries` 的分页（自动拉旧页 + 滚动锚）。纯逻辑，不碰 HTTP / GPUI。
mod paging;
mod perf;
mod plugin_chain;
mod plugin_doc;
mod plugin_graph;
mod plugin_info;
mod plugin_page;
mod plugin_search;
mod plugin_state;
mod update_check;
mod version;
mod preset_confirm;
mod preview;
mod preset_menu;
mod trigger_menu;
mod rail_icons;
mod template_icons;
mod recent;
mod rename_box;
mod resource_write;
mod resources;
mod resync;
mod retry;
#[cfg(test)]
mod resources_probe_tests;
#[cfg(test)]
mod resources_tests;
mod search;
mod servers;
mod servers_page;
mod session_nav;
mod stop_state;
mod session_state;
mod stream_watch;
mod compaction_state;
mod compaction_ui;
mod commands;
// #91 矩阵 19：三向兼容矩阵的 Desk 侧真产物（旧引擎 0.1.45 现抓的 caps + SSE 帧）。
#[cfg(test)]
mod compat_tests;
mod settings;
mod sound;
mod slash;
mod states;
mod sync_state;
mod templates;
mod templates_graph;
mod text_clip;
mod theme;
// Desk-A2（#81）：工具时间线的呈现口径（状态 → 类别 / 耗时 / park 说法 / 父子分组）。
mod tool_ui;
mod trigger_history;
// 触发器「流水」宽层（Desk#65）：纯逻辑那一半（游标 / 筛选 / 展开 / 空态）。
mod trigger_fires;
// 触发器「引用」宽层（Desk#69）：纯逻辑那一半（反向投影 / 概览 / 影响面三列）。
mod trigger_refs;
mod trigger_validate;
// 触发器「试跑」宽层（Desk#40）：纯逻辑那一半（取值行 / 请求体 / 事件校验 / 显示行）。
mod trigger_test;
mod triggers;
mod upstream;
mod window_state;

use std::io::Write as _;
use std::sync::OnceLock;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

/// GPUI 的 executor 不是 tokio，而 nous-engine 的 HTTP 全在 tokio 上。
/// 所以起一个 tokio runtime，把 Handle 挂全局，UI 里要用 HTTP 就从这里 spawn。
pub static TOKIO: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// 日志：**落盘**，不再只怼控制台。
///
/// release 包是 GUI 子系统（`windows_subsystem = "windows"`），进程没有 console，
/// `eprintln!` 写进去等于丢进 null —— 真出「Failed to create D3D device」这种致命
/// 问题，界面上看不到、事后也没证据。所以统一写文件：
/// `%LOCALAPPDATA%\nousdesk\desktop.log`（Linux 是 `~/.local/share/nousdesk/`）。
///
/// 超过 2 MiB 就轮转一次（desktop.log → desktop.log.1）：留最近两次启动的日志，
/// 够查「刚才那次为什么没起来」。debug 构建照旧同时打控制台，本地开发看得见。
fn init_log() {
    struct FileLog {
        file: std::sync::Mutex<Option<std::fs::File>>,
        also_console: bool,
    }

    impl log::Log for FileLog {
        fn enabled(&self, meta: &log::Metadata) -> bool {
            meta.level() <= log::Level::Info
        }

        fn log(&self, record: &log::Record) {
            if !self.enabled(record.metadata()) {
                return;
            }
            let line = format!(
                "[{}] [{}] {} ({})\n",
                stamp(chrono::Local::now()),
                record.level(),
                record.args(),
                record.target()
            );
            if let Ok(mut slot) = self.file.lock()
                && let Some(file) = slot.as_mut()
            {
                let _ = file.write_all(line.as_bytes());
            }
            if self.also_console {
                let _ = std::io::stderr().write_all(line.as_bytes());
            }
        }

        fn flush(&self) {
            if let Ok(mut slot) = self.file.lock()
                && let Some(file) = slot.as_mut()
            {
                let _ = file.flush();
            }
        }
    }

    let _ = log::set_boxed_logger(Box::new(FileLog {
        file: std::sync::Mutex::new(open_log_file()),
        also_console: cfg!(debug_assertions),
    }));
    log::set_max_level(log::LevelFilter::Info);
}

/// 日志行的时间戳：`18:52:13.123`（本地时区，毫秒）。
///
/// 为什么非有不可：排查「帧到了 / 看门狗判收场」这类抢跑，秒级不够 —— 两件事
/// 常常只差几十毫秒，没时间戳就只能猜谁先到（坑 243 的最后一环就是卡在这里）。
fn stamp(now: chrono::DateTime<chrono::Local>) -> String {
    now.format("%H:%M:%S%.3f").to_string()
}

/// 打开日志文件。拿不到目录、没权限 → None：日志丢了也不能拦住启动。
fn open_log_file() -> Option<std::fs::File> {
    const MAX_BYTES: u64 = 2 * 1024 * 1024;

    let dir = dirs::data_local_dir()?.join(crate::config::APP_DIR);
    std::fs::create_dir_all(&dir).ok()?;
    // 默认 `desktop.log`；验证实例设了 `NOUS_INSTANCE` 就写自己的那份，
    // 不跟别人抢同一个文件（坑 84 / 84 的邻居：日志也该按实例分）。
    let path = dir.join(crate::config::log_file_name());
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > MAX_BYTES {
        let _ = std::fs::rename(&path, dir.join(crate::config::log_rotated_name()));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()
}

/// 把显示器清单打进日志（HiDPI / 多显示器排查用）。
///
/// 只记「有几块屏、每块逻辑尺寸和位置」，不记序列号之类的标识。GPUI 的
/// `PlatformDisplay` **不给每块屏的 scale_factor**（只有 `Window::scale_factor()`，
/// 而且它随窗口当前所在屏变），所以缩放单独在窗口里记，别在这儿猜。
/// 窗口最小尺寸（逻辑像素）。
///
/// 图标条 60 + 会话列表 253 + 输入区最小值：640 宽还能正常写字，再窄就只能看见
/// 半截输入框了。目录列在这个宽度下已经自己收起来（`NAV_COLUMN_MIN_W`）。
pub(crate) const MIN_WINDOW_W: f32 = 640.;
pub(crate) const MIN_WINDOW_H: f32 = 480.;

fn log_display_env(cx: &mut App) {
    let displays = cx.displays();
    log::info!("显示器：{} 块", displays.len());
    for d in displays {
        let b = d.bounds();
        log::info!(
            "  显示区域=({:.0},{:.0}) {:.0}×{:.0} 逻辑像素",
            b.origin.x.as_f32(),
            b.origin.y.as_f32(),
            b.size.width.as_f32(),
            b.size.height.as_f32(),
        );
    }
}

fn main() {
    init_log();

    let rt = tokio::runtime::Runtime::new().expect("起 tokio");
    TOKIO.set(rt.handle().clone()).ok();
    // enter 让 main 线程也在 runtime 上下文里；gpui run 会阻塞在这里，rt 一直活着。
    let _guard = rt.enter();

    // AllAssets 而不是 Assets：后者只嵌了 106 个「组件自用」的图标，图标名不在那
    // 106 个里就静静地什么都不画（踩过一次）。全量 1830 个 SVG 一共 2.8MB。
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            // 主题是唯一真相：先读 theme.toml 装成 Global，再把字体 / 明暗 /
            // 圆角 / 基础字号推给 gpui-component 的 Theme（Input / Textarea /
            // TitleBar 读的是它）。必须在开窗口之前做，否则第一帧会闪一下默认皮。
            // 先把随包字体注册进去，再装主题 —— 否则第一帧用到的族名还是未知的。
            crate::fonts::install_fonts(cx);
            let active = crate::theme::ActiveSkin::load();
            cx.set_global(active);
            active.skin.apply(cx);
            log::info!("主题：{}", active.name.label());
            // 显示环境打一行日志：缩放 / 多显示器出问题时，先知道当时有几块屏、
            // 各自的逻辑尺寸和位置，别靠猜。Wayland 下 scale_factor 由窗口所在屏决定，
            // 窗口拖到另一块屏会变 —— 这里记的是启动那一刻的主屏值。
            log_display_env(cx);
            // 窗口几何，三档优先级：
            //   1. `NOUS_WINDOW_SIZE=640x480` —— 验窄窗 / 脚本用，必须能覆盖一切；
            //   2. 上次关窗时记下的（`window_state`，详见那个文件为什么单独落盘）；
            //   3. 1280×800 居中 —— 从没开过（或状态读坏了）。
            //
            // **Linux 自画标题栏**（见 decisions.md）：GNOME 不给 server-side decorations，
            // 走 client 侧的话窗口就没标题栏/关闭按钮。所以拿 gpui-kit 的 `TitleBar` 自己画
            // 一条 —— 拖动、双击最大化、三个窗口按钮都是它自带的（Linux 上走点击，
            // Windows 上走 `window_control_area`）。Windows 那条线冻结了，仍用系统标题栏。
            // （Xvfb 里用 `xdotool windowsize` 改窗口大小会留下上一帧的旧像素，
            // 截图看着像「布局坏了」，见 坑.md 63。）
            let env_size = std::env::var("NOUS_WINDOW_SIZE")
                .ok()
                .and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))
                });
            let remembered = crate::window_state::WindowState::load();
            let start_bounds = match (env_size, remembered) {
                (Some((w, h)), _) => WindowBounds::centered(size(px(w), px(h)), cx),
                (None, Some(state)) => {
                    log::info!(
                        "窗口几何：读回上次的 {:.0}×{:.0}{}{}",
                        state.width,
                        state.height,
                        if state.maximized { " · 最大化" } else { "" },
                        match (state.x, state.y) {
                            (Some(x), Some(y)) => format!(" · 在 ({x:.0},{y:.0})"),
                            _ => " · 居中".to_string(),
                        },
                    );
                    state.to_window_bounds(cx)
                }
                (None, None) => WindowBounds::centered(size(px(1280.), px(800.)), cx),
            };
            let mut options = WindowOptions {
                window_bounds: Some(start_bounds),
                // 最小尺寸：再窄下去三栏（图标条 + 会话列表 + 聊天区）就装不下内容了。
                // 640x480 是「半屏」还能用的下限；窗口管理器从此不给缩得更小。
                window_min_size: Some(size(px(MIN_WINDOW_W), px(MIN_WINDOW_H))),
                ..TitleBar::window_options()
            };
            #[cfg(target_os = "linux")]
            {
                options.window_decorations = Some(WindowDecorations::Client);
                // 标题栏是我们自己画的，但**标题这个元数据还得给**：GNOME 的概览 / 任务栏
                // 读的是它，不是我们画的那行字。给空串的话窗口在任务栏里没有名字。
                options.titlebar = Some(TitlebarOptions {
                    title: Some(crate::chrome::BRAND.into()),
                    appears_transparent: true,
                    ..Default::default()
                });
            }
            #[cfg(not(target_os = "linux"))]
            {
                options.titlebar = Some(TitlebarOptions {
                    // 开发版和「装好的那份」窗口标题一样，任务栏里根本分不出来
                    // （这台机器上还同时开着别人工作区的构建）。debug 构建带上标记。
                    title: Some(if cfg!(debug_assertions) {
                        "NousDesk（开发版）".into()
                    } else {
                        "NousDesk".into()
                    }),
                    ..Default::default()
                });
            }
            gpui_kit::open_window(options, cx, |window, cx| {
                log::info!(
                    "窗口：缩放={:.2} 视口={:.0}×{:.0} 逻辑像素",
                    window.scale_factor(),
                    window.viewport_size().width.as_f32(),
                    window.viewport_size().height.as_f32(),
                );
                cx.new(|cx| app::Desktop::new(window, cx))
            })
            .expect("Failed to open window");
        });
}

#[cfg(test)]
mod stamp_tests {
    /// 毫秒必须真的在：秒级时间戳对不齐「帧到了」与「看门狗判收场」之间那几十毫秒
    /// （坑 243 的最后一环就是卡在这里，只能猜谁先到）。
    #[test]
    fn 时间戳带毫秒且是本地时分秒() {
        let text = super::stamp(chrono::Local::now());
        assert_eq!(text.len(), 12, "HH:MM:SS.mmm 恰好 12 个字符，拿到 {text}");
        assert_eq!(text.as_bytes()[2], b':');
        assert_eq!(text.as_bytes()[5], b':');
        assert_eq!(text.as_bytes()[8], b'.', "第 9 位是毫秒前的小数点");
        let ms: u32 = text[9..].parse().expect("毫秒是三位数字");
        assert!(ms < 1000, "毫秒不会超过 999，拿到 {ms}");
    }
}
