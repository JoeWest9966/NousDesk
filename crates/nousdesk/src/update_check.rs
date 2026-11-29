//! 插件页的「版本对照」：一次拉取的状态机 + 每个模块「怎么说」的唯一判定。
//!
//! 原料是内核 `GET /v1/modules/updates`（「这个产物装着什么 vs 仓库 `main` 上是什么」）。
//! 这一层**不碰 UI、不碰 HTTP**（HTTP 在 `EngineClient::module_updates`），只做三件事：
//!
//! 1. **状态机**：进插件页拉一次；`?refresh=1` 穿透引擎那 6 小时缓存；老引擎 404 当
//!    「没有这条端点」，和「加载失败」分开说 —— 没有端点就**整块不出现**，不写「都是最新」。
//! 2. **比较**：调 [`crate::version`] 的纯函数。这里只决定「拿哪两列去比」：
//!    只有 `currentSource == "module"`（清单自己写了版本）才比 —— 否则 `current` 是
//!    回落值（内核现在给 `null`，老引擎可能给发行版号），拿它跟模块清单比
//!    会把「某个模块落后」说成「引擎落后」。
//! 3. **说人话**：每种情形一句话（[`Story`]），UI 只负责画，不许自己再写一套 if。
//!
//! 不算的东西：不做自动检查（进页面一次 + 用户点「检查更新」）、不轮询、不把
//! `latest` 写盘（内核那边有 6h 缓存，客户端再存一份就是第二个真相）。

use nous_engine::types::{UpdateModule, Updates};
use nous_engine::EngineError;

use crate::version;

/// 一次拉取的状态。
#[derive(Debug, Clone, PartialEq, Default)]
pub enum State {
    /// 还没拉过（进插件页才会开始）。
    #[default]
    Idle,
    /// 请求在路上。
    Loading,
    /// 有回包。**回包本身可能 `available: false`** —— 那不是错误，见 [`Story`]。
    ///
    /// `Box` 是给 clippy 的 `large_enum_variant` 让路：`Updates` 比另外四个变体大得多，
    /// 而它们共享同一个 `State` 值。
    Ready(Box<Updates>),
    /// 引擎没有这条端点（内核 0.2.0 之前的产物）：整块不显示，不解释。
    NoEndpoint,
    /// 网络 / 5xx / 回包不像话。可以点「重试」。
    Failed(String),
}

/// 一个模块的「版本怎么说」。UI 按变体画，不读字段组合。
///
/// **`stale`（这次没拉到新的、回的是上次缓存）不在这里** —— 它是「这份数据有多新」，
/// 不是「这个模块比得了吗」。混进变体里会让一次上游超时绕过下面所有规则
/// （真发生过：`Stale{latest}` 无条件挂徽标，把没写自报版本的模块也说成「有新版」）。
/// 数据新旧由 [`UpdateCheck::stale`] 单独给，UI 在两处标注。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Story<'a> {
    /// 还没拉 / 正在拉。
    Loading,
    /// 引擎没有这条端点 —— 整块不出现（连「最新版本」那一行都没有）。
    NoEndpoint,
    /// 一次都没拿到上游（没网 / 上游 404 / 清单坏了）。**不是「全都是最新」**。
    Unavailable,
    /// 上游清单里没有这个模块 —— 不许当「最新」。
    NotInManifest { latest: Option<&'a str> },
    /// 这个模块没有自报版本（`plugin.toml` 没写 / 不是 `X.Y.Z`）：不能比，只能报仓库值。
    NoOwnVersion { latest: &'a str },
    /// 版本号不是 `X.Y.Z`（比不了）。不猜。
    Unparsable { current: &'a str, latest: &'a str },
    UpToDate { current: &'a str },
    Outdated { current: &'a str, latest: &'a str },
}

impl Story<'_> {
    /// 列表行要不要挂徽标：只有「确实比装着的新」才挂。
    ///
    /// 数据是旧的（`stale`）也照挂：那是「最后一次已知为真」的结论，藏起来等于假装没落后。
    /// 但「旧」不改变结论 —— 比不了（没自报版本 / 不在清单里 / 解析不了）仍然不挂。
    pub fn badge(&self) -> Option<&str> {
        match self {
            Story::Outdated { latest, .. } => Some(*latest),
            _ => None,
        }
    }
}

/// 列表顶部的汇总（只在能算出结论时给）。
///
/// 只放**列表上真要显示**的数字。`missing` / `onlyInManifest` 不在这里：前者在详情里
/// 由每个模块那句「仓库清单里没有这个模块」说清（[`Story::NotInManifest`]），后者由
/// [`UpdateCheck::only_in_manifest`] 的名字列表说清 —— 268px 的汇总行放第二件事就折行。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    pub updatable: usize,
}

/// 一次拉取的状态机 + 缓存。和 `plugin_graph` 同一套规矩：只请求一次、代次过期就丢。
#[derive(Debug, Default)]
pub struct UpdateCheck {
    state: State,
    epoch: u64,
}

impl UpdateCheck {
    pub fn state(&self) -> &State {
        &self.state
    }

    /// 拿这份对照的入口。
    ///
    /// - `Idle` / `Failed` → 去拉（`Failed` 是用户点「重试」）。
    /// - `Ready` / `NoEndpoint` → 只有 `force`（用户点「检查更新」）才重新拉。
    /// - `Loading` → 什么都不做（在路上）。
    pub fn begin(&mut self, force: bool) -> Option<u64> {
        match self.state {
            State::Idle | State::Failed(_) => {}
            State::Loading => return None,
            State::Ready(_) | State::NoEndpoint if !force => return None,
            State::Ready(_) | State::NoEndpoint => {}
        }
        self.state = State::Loading;
        self.epoch += 1;
        Some(self.epoch)
    }

    pub fn finish(&mut self, epoch: u64, result: Result<Updates, EngineError>) {
        if epoch != self.epoch {
            return;
        }
        self.state = match result {
            Ok(updates) => State::Ready(Box::new(updates)),
            // axum 的空 404 = 路由不存在（老引擎），不是「模块不认识」。
            Err(EngineError::Engine { status: 404, .. }) => State::NoEndpoint,
            Err(e) => State::Failed(e.to_string()),
        };
    }

    /// 不走 HTTP 的失败（没连上引擎 / tokio 没起 / 任务挂了）。
    pub fn fail(&mut self, epoch: u64, message: String) {
        if epoch != self.epoch {
            return;
        }
        self.state = State::Failed(message);
    }

    /// 换引擎后清空：对照的一半是「这个产物装着什么」，另一半是仓库；换了引擎就得重拉。
    pub fn reset(&mut self) {
        self.epoch += 1;
        self.state = State::Idle;
    }

    /// 最近一次成功拉取的时刻（epoch 毫秒）。没有就给 `None`。
    pub fn checked_at(&self) -> Option<i64> {
        match &self.state {
            State::Ready(updates) => updates.checked_at,
            _ => None,
        }
    }

    /// 这次给的是上次缓存（上游没拉到），UI 要标出来。
    pub fn stale(&self) -> bool {
        matches!(&self.state, State::Ready(updates) if updates.stale)
    }

    /// 失败原因（网络 / 5xx / 任务挂了）。`available:false` 时引擎自己给的那句也在这里。
    pub fn error(&self) -> Option<&str> {
        match &self.state {
            State::Failed(message) => Some(message),
            State::Ready(updates) if !updates.available => updates.error.as_deref(),
            _ => None,
        }
    }

    /// 仓库里有、这个产物里没有的模块（引擎比仓库旧）。
    pub fn only_in_manifest(&self) -> &[String] {
        match &self.state {
            State::Ready(updates) => &updates.only_in_manifest,
            _ => &[],
        }
    }

    /// 列表顶部的汇总；还没有可用数据时给 `None`（UI 不显示「0 可更新」这种假结论）。
    pub fn summary(&self) -> Option<Summary> {
        let State::Ready(updates) = &self.state else {
            return None;
        };
        if !updates.available {
            return None;
        }
        let mut summary = Summary::default();
        for module in &updates.modules {
            if story_of(updates, module.name.as_str()).badge().is_some() {
                summary.updatable += 1;
            }
        }
        Some(summary)
    }

    /// 这个模块「版本怎么说」。**唯一判定处** —— 列表徽标与详情条都消费它。
    pub fn story<'a>(&'a self, name: &'a str) -> Story<'a> {
        match &self.state {
            State::Idle | State::Loading => Story::Loading,
            State::NoEndpoint => Story::NoEndpoint,
            State::Failed(_) => Story::Unavailable,
            State::Ready(updates) => {
                if !updates.available {
                    return Story::Unavailable;
                }
                // `updates.stale` **不参与判定**：旧数据照样按同一套规则比，
                // 「这是上次的数据」由 `UpdateCheck::stale()` 单独标注（见 `Story` 的文档）。
                story_of(updates, name)
            }
        }
    }
}

fn module_of<'a>(updates: &'a Updates, name: &str) -> Option<&'a UpdateModule> {
    updates.modules.iter().find(|module| module.name == name)
}

/// 单个模块的判定（不含 `stale` 的全包处理）。
fn story_of<'a>(updates: &'a Updates, name: &str) -> Story<'a> {
    let Some(module) = module_of(updates, name) else {
        // 端点没提这个模块（引擎比仓库旧 / 名字对不上）：不比，也不说「最新」。
        return Story::Unavailable;
    };
    // 只有「清单自己写了版本」才比：`currentSource` 不是 `module` 时，`current` 是回落值
    // （内核给 `null`，老引擎可能给发行版号）—— 两种都不拿来比。
    if module.current_source.as_deref() != Some("module") {
        return match module.latest.as_deref() {
            Some(latest) => Story::NoOwnVersion { latest },
            None => Story::NotInManifest { latest: None },
        };
    }
    let (Some(current), Some(latest)) = (module.current.as_deref(), module.latest.as_deref()) else {
        return Story::NotInManifest {
            latest: module.latest.as_deref(),
        };
    };
    match version::compare(latest, current) {
        Some(std::cmp::Ordering::Greater) => Story::Outdated { current, latest },
        Some(_) => Story::UpToDate { current },
        None => Story::Unparsable { current, latest },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updates(modules: serde_json::Value) -> Updates {
        serde_json::from_value(serde_json::json!({
            "available": true,
            "checkedAt": 1_700_000_000_000i64,
            "source": "https://example.invalid/plugin-versions.json",
            "stale": false,
            "server": { "current": "0.1.41", "latest": "0.1.41" },
            "modules": modules,
            "missing": ["telemetry"],
            "onlyInManifest": ["Data_Import"],
            "error": null
        }))
        .expect("回包形状")
    }

    fn ready(modules: serde_json::Value) -> UpdateCheck {
        let mut check = UpdateCheck::default();
        let epoch = check.begin(false).expect("第一次要请求");
        check.finish(epoch, Ok(updates(modules)));
        check
    }

    fn module(name: &str, current: Option<&str>, latest: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "name": name,
            "current": current,
            "currentSource": if current.is_some() { "module" } else { "release" },
            "latest": latest,
        })
    }

    #[test]
    fn begins_once_and_force_refetches() {
        let mut check = UpdateCheck::default();
        let epoch = check.begin(false).expect("Idle 要请求");
        assert_eq!(check.begin(false), None, "在路上不重复请求");
        assert_eq!(check.begin(true), None, "在路上 force 也不重复");
        check.finish(
            epoch,
            Err(EngineError::Engine {
                status: 500,
                message: "boom".into(),
                body: None,
            }),
        );
        assert!(matches!(check.state(), State::Failed(_)));
        let epoch = check.begin(false).expect("失败可以重试");
        check.finish(epoch, Ok(updates(serde_json::json!([]))));
        assert_eq!(check.begin(false), None, "Ready 不再自动重拉");
        assert!(check.begin(true).is_some(), "用户点「检查更新」才重拉");
    }

    #[test]
    fn old_engine_404_is_no_endpoint_and_not_retried() {
        let mut check = UpdateCheck::default();
        let epoch = check.begin(false).unwrap();
        check.finish(
            epoch,
            Err(EngineError::Engine {
                status: 404,
                message: String::new(),
                body: Some(String::new()),
            }),
        );
        assert_eq!(*check.state(), State::NoEndpoint);
        assert_eq!(check.begin(false), None, "没端点就不再问第二次");
        assert_eq!(check.story("Device"), Story::NoEndpoint);
        assert!(check.summary().is_none(), "还没拿到上游就不给汇总（不显示 0 可更新）");
    }

    #[test]
    fn reset_drops_late_replies() {
        let mut check = UpdateCheck::default();
        let epoch = check.begin(false).unwrap();
        check.reset();
        check.finish(epoch, Ok(updates(serde_json::json!([]))));
        assert_eq!(*check.state(), State::Idle, "代次过期，回包丢弃");
    }

    #[test]
    fn outdated_needs_a_real_version_bump() {
        let check = ready(serde_json::json!([
            module("Device", Some("0.11.0"), Some("0.12.0")),
            module("Extend", Some("0.10.0"), Some("0.10.0")),
            module("Skill", Some("0.4.0"), Some("0.3.9")),
        ]));
        assert_eq!(
            check.story("Device"),
            Story::Outdated { current: "0.11.0", latest: "0.12.0" }
        );
        assert_eq!(check.story("Extend"), Story::UpToDate { current: "0.10.0" });
        assert_eq!(check.story("Skill"), Story::UpToDate { current: "0.4.0" });
        assert_eq!(check.story("Device").badge(), Some("0.12.0"));
        assert_eq!(check.story("Extend").badge(), None);
        assert_eq!(check.summary().map(|s| s.updatable), Some(1));
    }

    /// 没有自报版本的模块：不许拿回落值比 —— 只报仓库值，不出徽标。
    #[test]
    fn release_fallback_is_not_comparable() {
        let check = ready(serde_json::json!([
            module("fixture", None, Some("0.9.9")),
            module("telemetry", None, None),
        ]));
        assert_eq!(
            check.story("fixture"),
            Story::NoOwnVersion { latest: "0.9.9" }
        );
        assert_eq!(check.story("fixture").badge(), None);
        assert_eq!(check.story("telemetry"), Story::NotInManifest { latest: None });
        assert_eq!(check.summary().map(|s| s.updatable), Some(0));
        // 清单里没有的模块不进口汇行：详情里那句「仓库清单里没有这个模块」已经说了。
        assert_eq!(check.summary(), Some(Summary { updatable: 0 }));
    }

    #[test]
    fn unparsable_versions_are_unknown_never_latest() {
        let check = ready(serde_json::json!([
            module("Device", Some("0.11.0"), Some("newest")),
            module("Extend", Some("v0.10.0"), Some("0.11.0")),
        ]));
        assert_eq!(
            check.story("Device"),
            Story::Unparsable { current: "0.11.0", latest: "newest" }
        );
        assert_eq!(check.story("Device").badge(), None);
        assert_eq!(check.story("Extend").badge(), None);
        assert_eq!(check.summary().map(|s| s.updatable), Some(0));
    }

    /// 上游没拿到（200 + available:false）：整块是「检查不可用」，不是「都是最新」。
    #[test]
    fn unavailable_is_not_all_up_to_date() {
        let mut check = UpdateCheck::default();
        let epoch = check.begin(false).unwrap();
        check.finish(
            epoch,
            Ok(serde_json::from_value(serde_json::json!({
                "available": false,
                "modules": [],
                "error": "拉 https://… 失败：timed out"
            }))
            .unwrap()),
        );
        assert_eq!(check.story("Device"), Story::Unavailable);
        assert_eq!(check.error(), Some("拉 https://… 失败：timed out"));
        assert!(check.summary().is_none());
    }

    /// 有旧数据但这次失败（stale）：数据照给、结论照算，但 UI 要标「旧」。
    #[test]
    fn stale_data_is_flagged_and_still_shown() {
        let mut check = UpdateCheck::default();
        let epoch = check.begin(false).unwrap();
        check.finish(
            epoch,
            Ok(serde_json::from_value(serde_json::json!({
                "available": true,
                "stale": true,
                "checkedAt": 1i64,
                "error": "上游 500",
                "modules": [module("Device", Some("0.11.0"), Some("0.12.0"))]
            }))
            .unwrap()),
        );
        assert!(check.stale());
        assert_eq!(
            check.story("Device"),
            Story::Outdated { current: "0.11.0", latest: "0.12.0" },
            "旧数据也按同一套规则比，结论与新鲜时一致"
        );
        assert_eq!(
            check.story("Device").badge(),
            Some("0.12.0"),
            "旧数据仍然挂着「最后一次已知落后」，详情条负责说数据是旧的"
        );
    }

    /// 旧数据**不许**绕过「比不了就不比」：没写自报版本的模块在 stale 时也不能挂徽标
    /// （2026-11-28 审查抓到的真 bug：`Story::Stale` 无条件给 `latest`）。
    #[test]
    fn stale_does_not_bypass_the_rules() {
        let mut check = UpdateCheck::default();
        let epoch = check.begin(false).unwrap();
        check.finish(
            epoch,
            Ok(serde_json::from_value(serde_json::json!({
                "available": true,
                "stale": true,
                "checkedAt": 1i64,
                "modules": [
                    module("fixture", None, Some("0.9.9")),
                    module("Device", Some("0.11.0"), Some("newest")),
                    module("Extend", Some("0.10.0"), Some("0.10.0")),
                ]
            }))
            .unwrap()),
        );
        assert!(check.stale());
        assert_eq!(
            check.story("fixture"),
            Story::NoOwnVersion { latest: "0.9.9" },
            "没有自报版本 → 不比（stale 不是例外）"
        );
        assert_eq!(check.story("fixture").badge(), None);
        assert_eq!(check.story("Device").badge(), None, "解析不了 → 不比");
        assert_eq!(check.story("Extend").badge(), None, "一样新 → 不挂");
        assert_eq!(check.summary().map(|s| s.updatable), Some(0));
    }

    /// 端点上没提这个模块（引擎比仓库旧 / 名字对不上）：不比，也不说「最新」。
    #[test]
    fn module_absent_from_the_endpoint_is_unavailable_not_fresh() {
        let check = ready(serde_json::json!([]));
        assert_eq!(check.story("Device"), Story::Unavailable);
        assert_eq!(check.story("Device"), Story::Unavailable, "端点没提它就不给结论");
    }
}