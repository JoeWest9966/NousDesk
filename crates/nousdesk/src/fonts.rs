//! 随包字体：注册一次，之后 `Skin.font` 才认得那些族名。

/// 随包发的字体。**为什么要有这一层**：`Skin.font` 只能是 GPUI 认得的
/// 真实族名，而 Tesla 那几套皮用的是 Inter / Manrope / Archivo / JetBrains Mono。
/// 系统里没装这些名字时，`font_family("Inter")` 会静静退回默认字体 ——
/// 换皮就只换了颜色。所以把它们嵌进二进制、启动时 `add_fonts` 注册一遍。
///
/// 只嵌**拉丁子集**（每套 2–5 个真字重，合计 1.2 MB）；中文走系统的
/// Noto Sans CJK，cosmic_text 会自动做字形回退。
///
/// **来源与许可证**（都在上游 SIL OFL 1.1 下，原文见 `assets/fonts/OFL-*.txt`，
/// 打包脚本随包发；改过的字体只做子集化与内部改名，不动文件里的版权行）：
/// - Inter（rsms/inter）· Manrope（googlefonts/manrope）
/// - Archivo（Omnibus-Type/Archivo）· JetBrains Mono（JetBrains/JetBrainsMono）
///
/// 取的是 Google Fonts 的**可变字体**（一个文件带全部字重），再用 fontTools
/// 在每一档重量上实例化 + 拉丁子集化，得到下面这批 static ttf。
/// 改字体时照这一步重做一次（构建期不引字体工具链，二进制里只放成品）。
/// **别用 woff2**：fontdb 不认 brotli 压缩的 sfnt。
///
/// 曾经随包的 IBM Plex Sans 已删除：那套上游带 `Reserved Font Name "Plex"`，
/// 子集化后沿用原名属于违规，而没有任何皮肤用到它。
const BUNDLED_FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/archivo-400.ttf"),
    include_bytes!("../../../assets/fonts/archivo-500.ttf"),
    include_bytes!("../../../assets/fonts/archivo-600.ttf"),
    include_bytes!("../../../assets/fonts/archivo-700.ttf"),
    include_bytes!("../../../assets/fonts/inter-300.ttf"),
    include_bytes!("../../../assets/fonts/inter-400.ttf"),
    include_bytes!("../../../assets/fonts/inter-500.ttf"),
    include_bytes!("../../../assets/fonts/inter-600.ttf"),
    include_bytes!("../../../assets/fonts/inter-700.ttf"),
    include_bytes!("../../../assets/fonts/jetbrainsmono-400.ttf"),
    include_bytes!("../../../assets/fonts/jetbrainsmono-500.ttf"),
    include_bytes!("../../../assets/fonts/manrope-400.ttf"),
    include_bytes!("../../../assets/fonts/manrope-500.ttf"),
    include_bytes!("../../../assets/fonts/manrope-600.ttf"),
    include_bytes!("../../../assets/fonts/manrope-700.ttf"),
];

/// 把随包字体注册进 GPUI 的文本系统。启动时调一次；失败只记日志（字体没了
/// 不该挡住启动，最坏是那套皮的字回退成系统字体）。
pub fn install_fonts(cx: &gpui_kit::App) {
    let fonts: Vec<std::borrow::Cow<'static, [u8]>> = BUNDLED_FONTS
        .iter()
        .map(|bytes| std::borrow::Cow::Borrowed(*bytes))
        .collect();
    match cx.text_system().add_fonts(fonts) {
        Ok(()) => log::info!("字体：注册了 {} 个（Inter / Manrope / Archivo / JetBrainsMono）", BUNDLED_FONTS.len()),
        Err(e) => log::warn!("字体注册失败（换皮时会回退到系统字体）：{e}"),
    }
}
