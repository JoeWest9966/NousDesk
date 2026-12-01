//! 单行截断：四处同款各写了一遍（`trigger_validate` 的气泡、`trigger_fires` 的参数列、
//! `trigger_refs` 的参数行、`triggers` 的摘要），口径还差一个字 —— 收到这里一处。
//!
//! 口径：`max` 是**显示出来的字符数上限（含省略号）**。不截的原样返回（不重新分配
//! 一个等价的 String 也无所谓：调用方都要 `child(...)` 一个 String）。
//!
//! 为什么是字符不是字节：中文 / emoji 一个字顶 3–4 字节，按字节截会把字劈成半个，
//! 直接 panic 或吐乱码。

/// 截到 `max` 个字符（含末尾那个 `…`）。`max == 0` → 空串。
pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_untouched() {
        assert_eq!(clip("repo-watch", 20), "repo-watch");
        assert_eq!(clip("", 5), "");
    }

    #[test]
    fn exactly_at_the_limit_is_untouched() {
        assert_eq!(clip("abcde", 5), "abcde", "刚好装下就不加省略号");
    }

    #[test]
    fn long_text_ends_with_one_ellipsis_and_fits_the_limit() {
        let got = clip("abcdefghij", 5);
        assert_eq!(got, "abcd…");
        assert_eq!(got.chars().count(), 5, "上限含省略号");
        assert!(!got.ends_with("……"), "只加一个省略号");
    }

    #[test]
    fn degenerate_limits_do_not_panic() {
        assert_eq!(clip("abcdef", 0), "");
        assert_eq!(clip("abcdef", 1), "…");
    }

    #[test]
    fn counts_characters_not_bytes() {
        let got = clip("每天早上按昨天的日志起一条复盘", 5);
        assert_eq!(got.chars().count(), 5);
        assert_eq!(got, "每天早上…", "中文按字截，不劈字节");
    }
}
