//! Desk#68 批量操作的**纯状态**判据：不建窗口、不发请求。
//!
//! 请求面在 `crates/nousdesk/tests/ext_batch.rs`（假引擎）；这里只钉住那些
//! 「哪一行能勾 / 全选算什么 / 换类别跳过几条 / 退出清不清」的状态机。
//! 照 demo/ext-batch 的镜头 1~7，逐条对应。

#[cfg(test)]
mod tests {
    use crate::ext_batch::*;
    use crate::resources::ExtKind;

    fn set(names: &[&str]) -> std::collections::BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// 镜头 1：浏览态零污染 —— 勾选框一个都不画。
    #[test]
    fn 浏览态不挂勾选框() {
        let st = BatchState::default();
        assert!(!st.mode, "默认是浏览态");
        assert!(st.sel.is_empty());
        assert!(st.result.is_none());
        for kind in [ExtKind::On, ExtKind::Builtin, ExtKind::Failed, ExtKind::Archived] {
            assert!(
                !shows_checkbox(&st, "tool-journal", kind),
                "浏览态不许画勾选框（{kind:?}）"
            );
        }
    }

    /// 镜头 3：核心三条永久禁用 —— 勾不上，而且要说清为什么（误点给 toast）。
    #[test]
    fn 核心扩展不被勾() {
        for core in ["nous", "skills", "prompts"] {
            assert!(!row_selectable(core, ExtKind::Builtin), "{core} 是核心");
            assert!(!row_selectable(core, ExtKind::On), "名字就够判，档位只是兜底");
        }
        assert!(row_selectable("tool-journal", ExtKind::On));
        assert!(!row_selectable("combo-panel", ExtKind::Builtin), "内置档（非核心名）也不给批量");

        let mut st = BatchState::default();
        st.enter();
        assert_eq!(st.toggle("nous", false), Toggle::Blocked);
        assert!(st.sel.is_empty(), "核心扩展勾不上");
        assert_eq!(st.toggle("tool-journal", true), Toggle::Added);
        assert_eq!(st.toggle("tool-journal", true), Toggle::Removed);
        assert!(st.sel.is_empty());
    }

    /// 镜头 3：全选三态只对可勾行生效（核心行不参与「全 / 部分」的计算）。
    #[test]
    fn 全选三态跨核心行计算() {
        let selectable = set(&["tool-journal", "combo-panel", "evil"]);
        assert_eq!(tri_state(&selectable, &set(&[])), Tri::None);
        assert_eq!(tri_state(&selectable, &set(&["tool-journal"])), Tri::Some);
        assert_eq!(
            tri_state(&selectable, &set(&["tool-journal", "combo-panel", "evil"])),
            Tri::All
        );
        // 选里混进核心名（历史脏数据）：不算「全」，也不算「部分」被它撑起来。
        assert_eq!(
            tri_state(&selectable, &set(&["tool-journal", "combo-panel", "evil", "nous"])),
            Tri::All
        );
        assert_eq!(tri_state(&set(&[]), &set(&[])), Tri::None);

        let mut st = BatchState::default();
        st.enter();
        st.select_all(&selectable);
        assert_eq!(st.selected_names(), selectable.iter().cloned().collect::<Vec<_>>());
        st.select_all(&selectable); // 再点一次 = 全清（demo 里那颗框是开关）
        assert!(st.sel.is_empty());
    }

    /// Desk-A9：新分出来的两档要能进批量 —— 已停止与需重编都是**源码根里的目录**
    /// （`file_backed`），归档 / 换类别 / 卸载对它们照旧成立。别再因新档位把可勾行
    /// 静默去掉（以前「已停止」还挤在 `Failed` 里，所以一直可勾）。
    #[test]
    fn 已停止与需重编进批量_内置旧_js变体不进() {
        for kind in [ExtKind::Stopped, ExtKind::Rebuild] {
            assert!(row_selectable("tool-journal", kind), "{kind:?} 可勾");
            let mut st = BatchState::default();
            st.enter();
            assert!(shows_checkbox(&st, "tool-journal", kind), "{kind:?} 选择模式要画框");
            assert_eq!(st.toggle("tool-journal", true), Toggle::Added);
        }
        for kind in [ExtKind::Builtin, ExtKind::Legacy, ExtKind::Variant] {
            assert!(!row_selectable("tool-journal", kind), "{kind:?} 不给批量");
        }
    }

    /// 镜头 4：换类别时「已是目标类别的跳过」要数得出来，且顺序跟选择一致。
    #[test]
    fn 换类别跳过计数() {
        let rows = vec![
            ("tool-journal".to_string(), Some("Basics · Logs".to_string())),
            ("combo-panel".to_string(), Some("Tools".to_string())),
            ("evil".to_string(), None),
            ("nameplate".to_string(), Some("Fun".to_string())),
        ];
        let (apply, skip) = plan_category(&rows, "Tools");
        assert_eq!(apply, vec!["tool-journal", "evil", "nameplate"]);
        assert_eq!(skip, vec!["combo-panel"], "已是 Tools 的不重复写 nous.json");

        let (apply, skip) = plan_category(&rows, "Fun");
        assert_eq!(apply, vec!["tool-journal", "combo-panel", "evil"]);
        assert_eq!(skip, vec!["nameplate"]);

        // 一条都没跳过时也要给两个空表（不是 `None`），UI 才能直接数长度。
        let (apply, skip) = plan_category(&rows, "Net");
        assert_eq!(apply.len(), 4);
        assert!(skip.is_empty());
    }

    /// Esc / 「退出」：退回浏览态、清空选择，**不动**任何数据与结果面板。
    #[test]
    fn 退出选择模式清空选择但不动数据() {
        let mut st = BatchState::default();
        st.enter();
        st.toggle("tool-journal", true);
        st.toggle("evil", true);
        assert!(st.mode);
        assert_eq!(st.sel.len(), 2);

        st.exit();
        assert!(!st.mode);
        assert!(st.sel.is_empty());
        assert!(st.picker.is_none(), "退出时弹层一起收");
    }

    /// 勾 0 条点动作：只 toast「先勾几条」，不发请求（UI 用 `empty_guard` 这一处判）。
    #[test]
    fn 勾零条点动作只给一句提示() {
        assert_eq!(empty_guard(0), Some("先勾几条"));
        assert_eq!(empty_guard(1), None);
        assert_eq!(empty_guard(7), None);

        let mut st = BatchState::default();
        st.enter();
        assert_eq!(st.selected_names().len(), 0);
    }

    /// 结果面板标题：「N 成功 · M 未变 · 共 K 项」—— 失败与跳过都算「未变」。
    #[test]
    fn 结果面板合计三档() {
        let r = BatchResult {
            op: BatchOpLabel::Archive,
            ok: vec!["a".into(), "b".into(), "c".into()],
            unchanged: vec![
                ("evil".into(), "403 · 核心扩展不能卸载".into()),
                ("nameplate".into(), "409 · 正在发布".into()),
            ],
        };
        assert_eq!(summary_line(&r), "3 成功 · 2 未变 · 共 5 项");

        let r = BatchResult {
            op: BatchOpLabel::Category("Tools".into()),
            ok: vec!["a".into()],
            unchanged: vec![("b".into(), skipped_line("Tools"))],
        };
        assert_eq!(summary_line(&r), "1 成功 · 1 未变 · 共 2 项");
        assert_eq!(skipped_line("Tools"), "已是「Tools」，跳过（没重复写）");
    }

    /// 评审 B4：换类别的 toast 照票面 ——「已把 N 项改为 X · M 项原本就是，跳过」。
    /// 以前是「换类别完成（X） · N 成功 · …」，把「几项跳过」埋在了合计里。
    #[test]
    fn 换类别toast照票面文案() {
        let r = BatchResult {
            op: BatchOpLabel::Category("Tools".into()),
            ok: vec!["a".into(), "b".into(), "c".into()],
            unchanged: vec![("d".into(), skipped_line("Tools"))],
        };
        assert_eq!(
            r.op.toast(&r),
            "已把 3 项改为「Tools」 · 1 项原本就是，跳过"
        );
        // 一条都没跳过：不画那半句（说了「0 项原本就是」等于多一句废话）。
        let all = BatchResult {
            op: BatchOpLabel::Category("Tools".into()),
            ok: vec!["a".into()],
            unchanged: vec![],
        };
        assert_eq!(all.op.toast(&all), "已把 1 项改为「Tools」");
        // 归档 / 恢复仍走合计那句（票面没改它们）。
        let arch = BatchResult {
            op: BatchOpLabel::Archive,
            ok: vec!["a".into()],
            unchanged: vec![("b".into(), "409 · 正在发布".into())],
        };
        assert_eq!(arch.op.toast(&arch), "归档完成 · 1 成功 · 1 未变 · 共 2 项");
    }

    /// 结果面板的每一行：成功 ✓ / 失败 ✕ + 引擎原文 / 跳过 – + 原因。
    #[test]
    fn 结果行逐条点名() {
        let r = BatchResult {
            op: BatchOpLabel::Archive,
            ok: vec!["tool-journal".into()],
            unchanged: vec![
                ("evil".into(), "403 · 加载失败的扩展不能归档".into()),
                ("nameplate".into(), "409 · 正在发布".into()),
            ],
        };
        let rows = result_rows(&r);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], ("✓".to_string(), "tool-journal".to_string(), String::new()));
        assert_eq!(rows[1].0, "✕");
        assert_eq!(rows[1].1, "evil");
        assert!(rows[1].2.contains("403"), "引擎原文逐字透出：{}", rows[1].2);
        assert!(rows[2].2.contains("409"), "两条失败都要在，不许合成一句");
    }

    /// 归档确认层要的引用计数：一条一句话，来自 `GET /v1/extensions/refs` 的条数。
    #[test]
    fn 归档确认层的引用计数口径() {
        let mut st = BatchState::default();
        st.enter();
        st.toggle("tool-journal", true);
        st.toggle("combo-panel", true);
        st.set_refs("tool-journal", 2);
        st.set_refs("combo-panel", 0);
        assert_eq!(st.refs_total(), 2);
        assert_eq!(st.refs_names(), vec!["tool-journal".to_string()]);
        // 404 / 没查到 = 不知道：不进计数，也不画「0 处引用」那种假话。
        st.set_refs_unknown("combo-panel");
        assert_eq!(st.refs_total(), 2);
        assert!(!st.refs_known("combo-panel"));
        assert!(st.refs_known("tool-journal"));
    }
}
