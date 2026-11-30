//! Desk#67 发布历史 + 一键回滚的**纯函数 / 纯状态**测试（不建窗口）。
//!
//! 断言的是「用户看得见的那几个字符串与那几个判定」：
//! - 历史行：版本号（无 tag 回落短 sha）/ 时间 / commit 文案 / 「当前」「工作区」chip /
//!   行尾能不能点「回到这版」；
//! - 确认层：干净态是绿按钮「回到这版」，有草稿是红框点名两条路径 + 「仍然回滚」；
//! - 回滚后横幅：「已回到 vX（未发布）—— 引擎跑的还是 vY」；
//! - 整页：默认选中上一版、底部条那句「已选 …」、Esc 返回。
//!
//! 渲染（元素树）不在这一层：GPUI 没有 headless 元素树，颜色/像素由 demo 与真机那一眼兜。

#[cfg(test)]
mod 发布历史与回滚 {
    use crate::ext_history::*;
    use nous_engine::{HistoryItem, RepoPending, RepoPendingUnit};

    fn item(hash: &str, at: &str, msg: &str, version: Option<&str>) -> HistoryItem {
        HistoryItem {
            hash: hash.to_string(),
            at: Some(at.to_string()),
            actor: Some("JoeWest".to_string()),
            message: msg.to_string(),
            version: version.map(str::to_string),
            summary: None,
            extra: Default::default(),
        }
    }

    /// 六版，跟 demo 同一个形状（最新那版是「当前」）。
    fn six() -> Vec<HistoryItem> {
        vec![
            item("aaaaaaa1111111", "2026-12-05T09:14:00+08:00", "tool-journal: 追加模式写日志", Some("v1.2.0")),
            item("bbbbbbb2222222", "2026-11-28T21:40:00+08:00", "修：盘满时不再静默丢行", Some("v1.1.0")),
            item("ccccccc3333333", "2026-11-25T14:02:00+08:00", "去掉对 /var/log 的直接读，改走 env", Some("v1.0.3")),
            item("ddddddd4444444", "2026-11-21T11:37:00+08:00", "类别改成 Basics · Logs", Some("v1.0.2")),
            item("eeeeeee5555555", "2026-11-18T16:05:00+08:00", "补 capabilities 声明", Some("v1.0.1")),
            // 没打 tag 的老提交：版本号那一格回落短 sha（7 位），不造「v?」。
            item("fffffff6666666", "2026-11-16T10:00:00+08:00", "初版：工具调用逐条落会话日志", None),
        ]
    }

    #[test]
    fn 历史行_版本号时间文案与两个chip() {
        let rows = history_rows(&six(), None);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].label, "v1.2.0");
        assert_eq!(rows[0].message, "tool-journal: 追加模式写日志");
        assert_eq!(rows[0].chip, Some(HistChip::Current), "最新一版挂「当前」");
        assert!(!rows[0].can_rollback, "当前版行尾是「—」，不可点");
        assert_eq!(rows[1].chip, None);
        assert!(rows[1].can_rollback, "其余每一版都能点「回到这版」");
        // 没 tag：回落短 sha，仍然可点（回滚按 hash 走，不按版本号）。
        assert_eq!(rows[5].label, "fffffff");
        assert!(rows[5].can_rollback);
    }

    #[test]
    fn 回滚后_目标版挂工作区chip且当前chip让位() {
        let rolled = Rolled {
            to_label: "v1.1.0".into(),
            to_hash: "bbbbbbb2222222".into(),
            from_label: "v1.2.0".into(),
            from_hash: "aaaaaaa1111111".into(),
            files: vec!["tool-journal/index.js".into()],
        };
        let rows = history_rows(&six(), Some(&rolled));
        assert_eq!(rows[1].chip, Some(HistChip::Workspace), "回滚到的这一版挂「工作区」");
        assert!(rows[0].chip.is_none(), "工作区不是最新版了 —— 最新那行不再挂「当前」");
        assert!(
            rows[0].can_rollback,
            "最新那行这时可以点：它就是「撤销（回到 vY）」那条路"
        );
        assert!(!rows[1].can_rollback, "工作区那一版点它等于原地回滚，不给");
    }

    #[test]
    fn 时间列_今天给钟点_更早给月日() {
        use chrono::{Local, TimeZone as _};
        let now = Local.with_ymd_and_hms(2026, 12, 5, 15, 30, 0).unwrap();
        assert_eq!(short_time_with(Some("2026-12-05T09:14:00+08:00"), now), "今天 09:14");
        assert_eq!(short_time_with(Some("2026-11-28T21:40:00+08:00"), now), "11-28 21:40");
        // 引擎没给时间：给「—」，不拿别的时间填（跟会话列表那一格同规矩）。
        assert_eq!(short_time_with(None, now), "—");
        assert_eq!(short_time_with(Some("不是时间"), now), "—");
    }

    #[test]
    fn 段头与段脚文案() {
        assert_eq!(section_title(6), "发布历史 · 6 版 ›");
        assert_eq!(section_title(1), "发布历史 · 1 版 ›");
        // 段脚那句话是「只列动过这个目录的 commit」—— 基准口径要写在脸上。
        assert!(section_note().contains("只列动过这个目录"));
        // 详情段只画最近 3 行。
        assert_eq!(section_rows(&six()).len(), 3);
        assert_eq!(section_rows(&six())[2].label(), "v1.0.3");
        assert!(section_rows(&[]).is_empty());
    }

    #[test]
    fn 整页底部条_已选版本时间文案() {
        let rows = history_rows(&six(), None);
        assert_eq!(page_foot(&rows[1]), "已选 v1.1.0 · 11-28 21:40 · 修：盘满时不再静默丢行");
    }

    #[test]
    fn 回滚后横幅_点名未发布与引擎还在跑的版本() {
        let rolled = Rolled {
            to_label: "v1.1.0".into(),
            to_hash: "bbbbbbb2222222".into(),
            from_label: "v1.2.0".into(),
            from_hash: "aaaaaaa1111111".into(),
            files: vec!["tool-journal/index.js".into(), "tool-journal/nous.json".into()],
        };
        assert_eq!(
            roll_banner(&rolled),
            "已回到 v1.1.0（未发布）—— 引擎跑的还是 v1.2.0"
        );
    }

    fn pending(units: &[(&str, &[&str])]) -> RepoPending {
        RepoPending {
            units: units
                .iter()
                .map(|(name, paths)| RepoPendingUnit {
                    name: name.to_string(),
                    state: "tracked".to_string(),
                    ahead_commits: 0,
                    paths: paths.iter().map(|p| p.to_string()).collect(),
                    extra: Default::default(),
                })
                .collect(),
            extra: Default::default(),
        }
    }

    #[test]
    fn 草稿路径_只点名这个扩展的_仓级簿记不算() {
        let p = pending(&[
            ("tool-journal", &["tool-journal/index.js", "tool-journal/nous.json"]),
            ("combo-panel", &["combo-panel/index.js"]),
            ("artifacts", &["artifacts/"]),
        ]);
        assert_eq!(
            draft_paths(&p, "tool-journal"),
            vec![
                "tool-journal/index.js".to_string(),
                "tool-journal/nous.json".to_string()
            ]
        );
        assert!(draft_paths(&p, "nothing").is_empty());
    }

    #[test]
    fn 确认层_干净时绿按钮回到这版() {
        let rows = history_rows(&six(), None);
        let plan = roll_confirm_plan(&rows[1], "v1.2.0", vec![]);
        assert_eq!(roll_yes_label(&plan), "回到这版");
        assert!(!roll_is_danger(&plan), "没有草稿 = 绿按钮，不是危险色");
        assert!(plan.draft_paths.is_empty());
        // 三行影响：落点 / 引擎 / 连带 —— 三句都要说人话，且都在这份 plan 里。
        let impact = roll_impact_lines(&plan, "tool-journal");
        assert_eq!(impact.len(), 3);
        assert_eq!(impact[0].0, "落点");
        assert!(impact[0].1.contains("不 commit、不 push"), "{}", impact[0].1);
        assert!(impact[0].1.contains("v1.1.0"), "{}", impact[0].1);
        assert_eq!(impact[1].0, "引擎");
        assert!(impact[1].1.contains("v1.2.0"), "{}", impact[1].1);
        assert_eq!(impact[2].0, "连带");
    }

    #[test]
    fn 确认层_有草稿时红框点名两条路径且按钮变仍然回滚() {
        let rows = history_rows(&six(), None);
        let draft = vec![
            "tool-journal/index.js".to_string(),
            "tool-journal/nous.json".to_string(),
        ];
        let plan = roll_confirm_plan(&rows[1], "v1.2.0", draft.clone());
        assert_eq!(roll_yes_label(&plan), "仍然回滚");
        assert!(roll_is_danger(&plan), "有草稿 = 红按钮");
        assert_eq!(plan.draft_paths, draft);
        // 红框那三行：标题点名「N 处改动会被覆盖」+ 每条路径 + 「没有自动 stash」。
        let (head, lines, note) = draft_box(&plan);
        assert_eq!(head, "你的 2 处改动会被这一版的快照覆盖，找不回来");
        assert_eq!(lines, draft);
        assert!(note.contains("没有自动 stash"), "{note}");
        assert!(note.contains("发布"), "要告诉人先发布或拷出去：{note}");
    }

    #[test]
    fn 回滚后态_旧回包按名字丢弃() {
        let mut st = ExtHistoryState::default();
        st.begin("tool-journal");
        assert!(st.loading && st.items.is_none());
        assert!(st.finish("tool-journal", Ok(six())), "名字对得上才落地");
        assert_eq!(st.items.as_ref().unwrap().len(), 6);
        // 切走之后旧回包才到：丢弃（不然详情画的是别人家的历史）。
        st.begin("other");
        assert!(!st.finish("tool-journal", Ok(six())), "名字不对的回包要丢");
        assert!(st.items.is_none());
    }

    #[test]
    fn 整页_默认选中上一版_esc_返回() {
        let mut st = ExtHistoryState::default();
        st.begin("tool-journal");
        st.finish("tool-journal", Ok(six()));
        st.open_page();
        assert!(st.page);
        assert_eq!(st.selected().map(|r| r.label), Some("v1.1.0".to_string()), "默认选上一版");
        st.select("ccccccc3333333");
        assert_eq!(st.selected().map(|r| r.label), Some("v1.0.3".to_string()));
        assert!(st.close_page(), "Esc 关掉整页");
        assert!(!st.page);
        assert!(!st.close_page(), "已经不在整页上：Esc 归下一层");
        // 只有一版时默认选它自己（没有「上一版」可选）。
        let mut one = ExtHistoryState::default();
        one.begin("x");
        one.finish("x", Ok(vec![item("aaaaaaa1", "2026-12-05T09:14:00+08:00", "初版", Some("v1.0.0"))]));
        one.open_page();
        assert_eq!(one.selected().map(|r| r.label), Some("v1.0.0".to_string()));
    }

    #[test]
    fn 回滚后不重复插行_历史只认引擎给的_发布后横幅消失() {
        // 客户端不自己往历史里插一条「回滚」：下一次 history 拉到才算（decisions 2026-12-05）。
        let mut st = ExtHistoryState::default();
        st.begin("tool-journal");
        st.finish("tool-journal", Ok(six()));
        let before = st.items.as_ref().unwrap().len();
        st.rolled = Some(Rolled {
            to_label: "v1.1.0".into(),
            to_hash: "bbbbbbb2222222".into(),
            from_label: "v1.2.0".into(),
            from_hash: "aaaaaaa1111111".into(),
            files: vec![],
        });
        assert_eq!(st.items.as_ref().unwrap().len(), before);
        // 发布之后横幅消失（`rolled` 清空），历史等下一次拉。
        st.clear_rolled();
        assert!(st.rolled.is_none());
    }

    #[test]
    fn 错误原文透出_404与409都不改写() {
        let mut st = ExtHistoryState::default();
        st.begin("gone");
        assert!(st.finish("gone", Err("该版本不存在：deadbee".to_string())));
        assert_eq!(st.error.as_deref(), Some("该版本不存在：deadbee"));
        assert!(st.items.is_none());
        let mut st2 = ExtHistoryState::default();
        st2.begin("busy");
        st2.finish("busy", Err("正在发布：busy".to_string()));
        assert_eq!(st2.error.as_deref(), Some("正在发布：busy"));
    }
}
