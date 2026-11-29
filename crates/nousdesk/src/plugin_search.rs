//! Desk#25 · 01 列表搜索：纯客户端索引。
//!
//! 匹配 名字 / vendor / crate / 描述 / 端点路径；端点路径把 `{id}` 与 `:id`
//! 归一成同一个词形（`{id}/:id` 只是模板写法不同，不是两条端点）。
//! 纯函数、不碰 GPUI、不碰 HTTP —— 输入是 `Module` 的字段切片，输出只有命中与否。

/// `{id}` 与 `:id` 同形：去掉花括号与冒号再比（小写）。
/// `/v1/sessions/{id}/pin` → `v1/sessions/id/pin`，和 `:id` 写法归一后相等。
pub fn normalize_path_for_search(path: &str) -> String {
    path.trim()
        .trim_start_matches('/')
        .to_lowercase()
        .chars()
        .filter(|c| *c != '{' && *c != '}' && *c != ':')
        .collect()
}

/// 一条模块的搜索索引。进插件页 / capabilities 刷新时重建一次，不逐帧重建。
#[derive(Debug, Clone, Default)]
pub struct SearchIndex {
    /// 名字 + vendor + crate + 描述，小写拼一起（都只用来 `contains`）。
    fields: String,
    /// 端点路径（归一后）。
    endpoints: Vec<String>,
}

impl SearchIndex {
    pub fn new(
        name: &str,
        vendor: Option<&str>,
        crate_name: Option<&str>,
        description: Option<&str>,
        endpoints: &[String],
    ) -> Self {
        let fields = [
            name,
            vendor.unwrap_or_default(),
            crate_name.unwrap_or_default(),
            description.unwrap_or_default(),
        ]
        .join(" ")
        .to_lowercase();
        Self {
            fields,
            endpoints: endpoints.iter().map(|e| normalize_path_for_search(e)).collect(),
        }
    }

    /// 空词全命中。端点条件要求归一后长度 > 1，避免搜 `/` 把每个模块都捞出来。
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        if self.fields.contains(&q) {
            return true;
        }
        let ep = normalize_path_for_search(&q);
        ep.len() > 1 && self.endpoints.iter().any(|path| path.contains(&ep))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brace_and_colon_are_the_same_shape() {
        assert_eq!(
            normalize_path_for_search("/v1/sessions/{id}/pin"),
            normalize_path_for_search("v1/sessions/:id/pin")
        );
        assert_eq!(normalize_path_for_search("{id}"), "id");
    }

    #[test]
    fn searches_all_five_fields() {
        let ep = vec!["POST /v1/sessions/{id}/pin".to_string()];
        let idx = SearchIndex::new(
            "sessions",
            Some("Nous"),
            Some("nous-sessions"),
            Some("最小轮次与取消收敛"),
            &ep,
        );
        for q in ["sessions", "nous", "nous-sessions", "取消收敛", "/v1/sessions/:id/pin", "{id}/pin"] {
            assert!(idx.matches(q), "{q} 没匹配上");
        }
        assert!(!idx.matches("无关词"));
        assert!(idx.matches(""), "空词全命中");
    }

    /// 内核 #99 把四个模块改成首字母大写（`Sessions` …）。搜的时候用户不会记得大小写：
    /// `fields` 两边都小写，所以 `sessions` 照样命中 `Sessions`。
    #[test]
    fn lowercase_query_hits_capitalised_module_name() {
        let idx = SearchIndex::new("Sessions", Some("Nous"), Some("nous-sessions"), None, &[]);
        for q in ["sessions", "Sessions", "SESSIONS"] {
            assert!(idx.matches(q), "{q} 没命中 `Sessions`");
        }
    }

    #[test]
    fn bare_slash_does_not_match_every_module() {
        let idx = SearchIndex::new("Device", None, None, None, &["GET /v1/device".into()]);
        assert!(!idx.matches("/"));
        assert!(!idx.matches("{}"));
    }
}
