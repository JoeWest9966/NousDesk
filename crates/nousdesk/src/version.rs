//! 版本比较：只回答一件事 —— **仓库里那个版本比装着的这个新吗**。
//!
//! 内核的 `GET /v1/modules/updates` 只给两列事实（`current` / `latest`），**不给结论**；
//! 「谁新」在这里算，因为它是个纯函数（可穷举测试），而不是又一个从网络来的状态。
//!
//! 规则（语义化版本 2.0.0 的**保守子集**）：
//!
//! - 只认 `MAJOR.MINOR.PATCH`（数字），多一段 / 少一段 / 带 `v` 前缀 / 带空格 → 返回
//!   `None`（「不知道」，不是「不是新版」）。
//! - `-pre` 预发布段按 semver 比：**预发布 < 正式版**；两侧都有预发布时逐段比
//!   （数字段按数值、字母段按字典序、前缀相同则段数多的大）。
//! - `+build` 构建元数据**不参与比较**（semver 就是这么规定的）。
//!
//! 为什么不猜：把 `None` 当成 `false`（「不是新版」），界面上就会对着一串不是版本的字符串
//! 显示「已是最新」——那比不显示更糟。调用方必须把 `None` 单独画（见 `update_check`）。

use std::cmp::Ordering;

/// 一个能比的版本号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version<'a> {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// `-` 之后那一段（不含 `-`）。`None` = 正式版。
    pub pre: Option<&'a str>,
}

/// 解析 `X.Y.Z[-pre][+build]`。不合规就 `None`（不补默认值、不截断）。
pub fn parse(text: &str) -> Option<Version<'_>> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // 构建元数据先甩掉（`1.2.3-rc.1+build.5` → `1.2.3-rc.1`）
    let core = text.split('+').next()?;
    let (numbers, pre) = match core.split_once('-') {
        Some((numbers, pre)) if !pre.is_empty() => (numbers, Some(pre)),
        // `1.2.3-` 这种尾巴是空的：不认（比一个空预发布段更容易是手滑）
        Some(_) => return None,
        None => (core, None),
    };
    let mut parts = numbers.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    // 四段（`1.2.3.4`）不算 semver：宁可说「不知道」。
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
        pre,
    })
}

/// 比较两个版本号。任一解析不了 → `None`（「不知道」，不是「相等」也不是「更新」）。
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (a, b) = (parse(a)?, parse(b)?);
    Some(
        (a.major, a.minor, a.patch)
            .cmp(&(b.major, b.minor, b.patch))
            .then_with(|| compare_pre(a.pre, b.pre)),
    )
}

/// 预发布段比较：**没有预发布 = 更大**（`1.0.0 > 1.0.0-rc.1`）。
fn compare_pre(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let (mut a, mut b) = (a.split('.'), b.split('.'));
            loop {
                match (a.next(), b.next()) {
                    (None, None) => return Ordering::Equal,
                    // 前缀相同、段数更多 → 更大（`rc.1.1 > rc.1`）
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(x), Some(y)) => match compare_identifier(x, y) {
                        Ordering::Equal => continue,
                        other => return other,
                    },
                }
            }
        }
    }
}

/// 一段标识符：纯数字按数值比（`10 > 9`，不是字符串比），否则按字典序；
/// 数字段 < 字母段（semver 的「数字标识符优先级更低」）。
fn compare_identifier(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试里常用的问法：「仓库那版比装着的新吗」。`None` = 比不了。
    fn is_newer(latest: &str, current: &str) -> Option<bool> {
        compare(latest, current).map(|ordering| ordering == Ordering::Greater)
    }

    #[test]
    fn plain_versions_compare_by_number_not_string() {
        assert_eq!(compare("0.12.0", "0.11.0"), Some(Ordering::Greater));
        assert_eq!(compare("0.2.0", "0.10.0"), Some(Ordering::Less), "10 > 2");
        assert_eq!(compare("1.0.0", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(is_newer("0.12.0", "0.11.0"), Some(true));
        assert_eq!(is_newer("0.11.0", "0.12.0"), Some(false));
        assert_eq!(is_newer("0.11.0", "0.11.0"), Some(false));
    }

    #[test]
    fn prerelease_is_older_than_the_release() {
        assert_eq!(compare("1.0.0-rc.1", "1.0.0"), Some(Ordering::Less));
        assert_eq!(compare("1.0.0", "1.0.0-rc.1"), Some(Ordering::Greater));
        assert_eq!(compare("1.0.0-rc.2", "1.0.0-rc.1"), Some(Ordering::Greater));
        assert_eq!(compare("1.0.0-rc.10", "1.0.0-rc.9"), Some(Ordering::Greater), "数字段按数值");
        assert_eq!(compare("1.0.0-rc.1.1", "1.0.0-rc.1"), Some(Ordering::Greater), "段多的大");
        assert_eq!(compare("1.0.0-beta", "1.0.0-rc"), Some(Ordering::Less));
        assert_eq!(compare("1.0.0-1", "1.0.0-alpha"), Some(Ordering::Less), "数字段优先级更低");
    }

    #[test]
    fn build_metadata_does_not_participate() {
        assert_eq!(compare("0.1.41+build.7", "0.1.41"), Some(Ordering::Equal));
        assert_eq!(compare("0.1.42+abc", "0.1.41+def"), Some(Ordering::Greater));
        assert_eq!(is_newer("0.12.0+sha", "0.11.0"), Some(true));
    }

    #[test]
    fn what_is_not_a_version_is_unknown_not_false() {
        for bad in ["", " ", "v0.1.0", "0.1", "0.1.0.0", "0.1.x", "0.1.0-", "-1.0.0"] {
            assert_eq!(parse(bad), None, "{bad:?} 不该被认成版本");
        }
        assert_eq!(is_newer("yellow", "0.1.0"), None);
        assert_eq!(is_newer("0.2.0", ""), None);
        assert_eq!(compare("0.1.0-rc.1", "不是版本"), None);
    }

    #[test]
    fn leading_whitespace_is_trimmed() {
        assert_eq!(compare("  0.2.0\t", "0.1.0"), Some(Ordering::Greater));
    }

    /// 这组是「界面会说人话」的前提：真实内核里的版本长这样（`plugin.toml` 的 `X.Y.Z`）。
    #[test]
    fn real_kernel_versions_compare() {
        // (装着的那版, 仓库那版, 仓库的更新吗)
        let pairs = [
            ("0.11.0", "0.12.0", Some(true)),
            ("0.12.0", "0.12.0", Some(false)),
            ("0.4.0", "0.4.1", Some(true)),
            ("0.7.0", "0.3.0", Some(false)),
            ("0.2.0", "0.2.1", Some(true)),
        ];
        for (current, latest, want) in pairs {
            assert_eq!(is_newer(latest, current), want, "{latest} vs {current}");
        }
    }
}