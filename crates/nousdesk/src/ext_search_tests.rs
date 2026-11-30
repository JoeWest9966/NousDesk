//! Desk#70 全文搜索的纯逻辑：词法 / 命中行 / 缓存 / 混排 / 空态。
//!
//! 全部是**纯函数与状态**，不建窗口、不发请求（请求面在 `crates/nousdesk/tests/ext_search.rs`）。
//! 断言只看「用户看到什么」：哪一行被保留、预览行是哪一条、空态那句话说的是不是实话。

use crate::ext_search::*;

/// 一份正文：`(路径, 内容)`。
fn body(files: &[(&str, &str)]) -> UnitBody {
    let mut b = UnitBody::default();
    for (path, text) in files {
        b.files.insert(
            (*path).to_string(),
            CachedFile { text: (*text).to_string(), etag: format!("etag-{path}") },
        );
    }
    b
}

#[test]
fn 词法_空格切词_去空_转小写() {
    assert_eq!(tokens("  盘满   跳过 "), vec!["盘满".to_string(), "跳过".to_string()]);
    assert_eq!(tokens("Regex AND"), vec!["regex".to_string(), "and".to_string()]);
    assert!(tokens("   ").is_empty(), "只有空格 = 没有词");
    assert!(tokens("").is_empty());
}

#[test]
fn 多词必须落在同一行才算命中() {
    let text = "// 盘满时记一条 warn\n// 不是工具调用就跳过\n";
    let t = tokens("盘满 跳过");
    // 两个词各在一行 → 哪一行都不算命中（AND 是行内 AND，不是文件内 AND）。
    assert!(file_hits(text, &t).is_empty());
    let text = "// 盘满，跳过这一行\n// 盘满\n";
    let hits = file_hits(text, &t);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].line, 1, "行号从 1 起");
    assert_eq!(hits[0].text, "// 盘满，跳过这一行");
}

#[test]
fn 大小写不敏感_中文照旧() {
    let t = tokens("regex");
    assert!(!file_hits("const RE = /^OK$/i; // Regex", &t).is_empty());
    assert!(!file_hits("Regex", &tokens("REGEX")).is_empty());
    let t = tokens("正则");
    assert!(!file_hits("上次写的正则", &t).is_empty());
    assert!(file_hits("上次写的规则", &t).is_empty());
}

#[test]
fn 命中行按行序_行号连续() {
    let text = "a\nhit 1\nb\nhit 2\nhit 3";
    let hits = file_hits(text, &tokens("hit"));
    assert_eq!(hits.iter().map(|h| h.line).collect::<Vec<_>>(), vec![2, 4, 5]);
    assert_eq!(hits[0].text, "hit 1");
    assert_eq!(hits[2].text, "hit 3", "末行没有换行也是最后一行");
}

#[test]
fn 多文件命中_预览取第一个文件的首行_其余文件列名字() {
    let b = body(&[
        ("index.js", "// 盘满，跳过\nconst a = 1;\n// 盘满\n"),
        ("nous.json", "{}"),
        ("lib/notes.md", "盘满时跳过\n"),
    ]);
    let hits = unit_hits(&b, &tokens("盘满 跳过"));
    assert_eq!(hits.total(), 2, "index.js 与 notes.md 各一行");
    assert_eq!(hits.first().map(|(p, h)| (p, h.line)), Some(("index.js", 1)));
    assert_eq!(hits.more_files(), vec!["lib/notes.md"], "只有真有命中的文件才算");
    assert!(hits.files.iter().all(|f| f.path != "nous.json"));
}

#[test]
fn 没有命中就是空_不冒充命中() {
    let b = body(&[("index.js", "const a = 1;\n")]);
    let hits = unit_hits(&b, &tokens("kubernetes"));
    assert!(hits.is_empty());
    assert_eq!(hits.total(), 0);
    assert_eq!(hits.first(), None);
    assert!(hits.more_files().is_empty());
}

#[test]
fn 缓存缺一条就要拉_拉齐后不再拉() {
    let mut idx = BodyIndex::default();
    let names = vec!["a".to_string(), "b".to_string()];
    assert!(idx.needs_pull(&names));
    assert_eq!(idx.missing(&names), vec!["a", "b"]);

    idx.put("a".to_string(), body(&[("index.js", "x")]));
    assert_eq!(idx.missing(&names), vec!["b"], "只补缺的那条");
    assert_eq!(idx.scanned(), 1);

    idx.put("b".to_string(), body(&[("index.js", "y")]));
    assert!(!idx.needs_pull(&names), "拉齐后输入即搜，不再发请求");
    assert!(idx.missing(&names).is_empty());
    assert_eq!(idx.scanned(), 2);
}

#[test]
fn 清单还没到时不许断言搜过了() {
    let mut idx = BodyIndex::default();
    // 可见集合空（清单还没拉到）：不能宣称「扫过 0 条所以不在」。
    assert!(!idx.scanned_all(&[]));
    idx.put("a".to_string(), body(&[("index.js", "正则")]));
    // 有缓存、清单也到了 → 可以说「扫过了」。
    assert!(idx.scanned_all(&["a".to_string()]));
    // 清单里还有一条没拉 → 又不能说。
    assert!(!idx.scanned_all(&["a".to_string(), "b".to_string()]));
}

#[test]
fn 拉取进度记在缓存上_结束清零() {
    let mut idx = BodyIndex::default();
    assert_eq!(idx.progress_text(), None, "没在拉就不画进度条");
    let g = idx.begin_pull(7);
    assert_eq!(idx.progress_text().as_deref(), Some("读正文… 0/7"));
    idx.progress(g, 3);
    assert_eq!(idx.progress_text().as_deref(), Some("读正文… 3/7"));
    idx.end_pull();
    assert_eq!(idx.progress_text(), None);
}

#[test]
fn 取消回浏览态_不是故障() {
    let mut idx = BodyIndex::default();
    let g = idx.begin_pull(7);
    idx.progress(g, 2);
    idx.cancel_pull();
    assert_eq!(idx.progress_text(), None, "取消后进度条消失");
    assert!(!idx.is_current(g), "取消后那一趟的进度不再算数");
    // 取消不算「拉齐」：下次输入还得重拉，但不算错误。
    assert!(idx.needs_pull(&["a".to_string()]));
}

#[test]
fn 写回后按新etag更新_没给etag就丢掉这条() {
    let mut idx = BodyIndex::default();
    idx.put("a".to_string(), body(&[("index.js", "旧正文")]));
    idx.after_write("a", "index.js", "新正文 正则", Some("etag-new"));
    let f = &idx.cached("a").unwrap().files["index.js"];
    assert_eq!(f.text, "新正文 正则");
    assert_eq!(f.etag, "etag-new", "写端点回的新 etag 顺带换掉");

    idx.after_write("a", "index.js", "新正文 正则", None);
    assert!(idx.cached("a").is_none(), "拿不到新 etag 就整条失效，下次搜再拉");
}

#[test]
fn 混排保持原顺序_名字命中与正文命中并存只加预览() {
    // 基础行按名字排序（列表原顺序），搜索不许重排。
    let base = vec![
        ("alpha", false, None),                                  // 都不命中 → 丢
        ("bravo", true, Some(("index.js", 1, "盘满，跳过"))),      // 名字 + 正文
        ("charlie", false, Some(("index.js", 3, "盘满，跳过"))),   // 只有正文
        ("delta", true, None),                                   // 只有名字
    ];
    let probe = |r: &(&str, bool, Option<(&str, u32, &str)>)| {
        let (_, name_hit, body_hit) = *r;
        let hits = body_hit.map(|(path, line, text)| UnitHits {
            files: vec![FileHits {
                path: path.to_string(),
                hits: vec![LineHit { line, text: text.to_string() }],
            }],
        });
        (name_hit, hits)
    };
    let rows = merge_rows(base, probe);
    let names: Vec<&str> = rows.iter().map(|(r, _)| r.0).collect();
    assert_eq!(names, vec!["bravo", "charlie", "delta"], "原 name 顺序，不把正文命中提前");
    assert!(matches!(rows[0].1, RowHit::Body(_)), "有正文命中就画预览，不再标「名字命中」");
    assert!(matches!(rows[1].1, RowHit::Body(_)));
    assert_eq!(rows[2].1, RowHit::NameOnly);
}

#[test]
fn 空态要说实话_与未输入区分() {
    let (head, why) = empty_text("kubernetes", 7, 12);
    assert!(head.contains("kubernetes"), "把词原样带回去：{head}");
    assert!(head.contains("名字") && head.contains("摘要") && head.contains("正文"), "{head}");
    assert!(why.contains("不是没搜"), "空态必须说清扫过了：{why}");
    assert!(why.contains('7') && why.contains("12"), "扫过 N 条 / M 个文件：{why}");
}

#[test]
fn 只搜可见条目_不可见的名字不进拉取清单() {
    // 拉取清单由调用方给（`visible_*` 算出来的可见名），缓存只认这些名字：
    // 垃圾站 / 被类别筛掉的名字即使有缓存也不该被算进「扫过 N 条」。
    let mut idx = BodyIndex::default();
    idx.put("visible-one".to_string(), body(&[("index.js", "正则")]));
    let visible = vec!["visible-one".to_string(), "visible-two".to_string()];
    assert_eq!(idx.scanned(), 1);
    assert_eq!(idx.missing(&visible), vec!["visible-two"]);
    assert_eq!(idx.hits("trash-one", &tokens("正则")), None, "没缓存的名字不冒充命中");
    assert_eq!(idx.hits("visible-one", &tokens("正则")).map(|h| h.total()), Some(1));
}

#[test]
fn 命中行高亮切段_命中词包成em() {
    let segs = highlight("// 盘满，跳过 这一行", &tokens("盘满 跳过"));
    let hot: Vec<&str> = segs.iter().filter(|(_, h)| *h).map(|(t, _)| t.as_str()).collect();
    assert_eq!(hot, vec!["盘满", "跳过"], "每个词各高亮一段");
    let joined: String = segs.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(joined, "// 盘满，跳过 这一行", "拼回去等于原文，不许丢字");
}
