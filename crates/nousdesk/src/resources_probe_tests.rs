//! Desk#43 探针卡的纯函数测试：文字形状由引擎 `steps` 原文决定，
//! 客户端只拼 `✓/✗ step — detail` 与末行合计，不装进度帧、不改写错误文案。

#[cfg(test)]
mod probe_card_tests {
    use crate::resources::{
        probe_error_line, probe_error_text, probe_step_line, probe_summary, ExtProbeState,
    };
    use nous_engine::types::{ProbeOut, ProbeStep};
    use nous_engine::PROBE_STEPS;

    fn step(step: &str, ok: bool, detail: &str) -> ProbeStep {
        ProbeStep {
            step: step.to_string(),
            ok,
            detail: detail.to_string(),
            extra: Default::default(),
        }
    }

    fn out(steps: Vec<ProbeStep>, ok: bool, elapsed_ms: u64) -> ProbeOut {
        ProbeOut {
            steps,
            ok,
            elapsed_ms,
            extra: Default::default(),
        }
    }

    #[test]
    fn probe_step_line_keeps_original_detail() {
        let s = step("handshake", false, "handshake: handshake timeout 2000ms");
        assert_eq!(
            probe_step_line(&s),
            "✗ handshake — handshake: handshake timeout 2000ms",
            "失败原文要一字不改摆进红字"
        );
        assert!(!s.ok);
        let good = step("spawn", true, "进程起得来（80ms）");
        assert_eq!(probe_step_line(&good), "✓ spawn — 进程起得来（80ms）");
        assert!(good.ok);
    }

    #[test]
    fn probe_summary_all_green_and_failed_step() {
        let green = out(
            PROBE_STEPS
                .iter()
                .map(|s| step(s, true, "ok"))
                .collect(),
            true,
            620,
        );
        let (text, ok) = probe_summary(&green);
        assert_eq!(text, "= 全绿，620ms");
        assert!(ok);

        // 停在握手：引擎只回前三步，客户端按第几个失败算「第 N 步」，不补后面假步骤。
        let failed = out(
            vec![
                step("manifest", true, "清单合法"),
                step("spawn", true, "进程起得来"),
                step("handshake", false, "handshake timeout 2000ms"),
            ],
            false,
            2140,
        );
        let (text, ok) = probe_summary(&failed);
        assert_eq!(text, "= 5 步挂在第 3 步：handshake");
        assert!(!ok);
    }

    #[test]
    fn probe_busy_error_is_the_raw_engine_message() {
        // 协议层给的 EngineError 带 `引擎 409：` 包装，卡面只取 {error} 原文。
        let e = nous_engine::EngineError::Engine {
            status: 409,
            message: "probe already running: evil".to_string(),
            body: Some(r#"{"error":"probe already running: evil"}"#.to_string()),
        };
        assert_eq!(probe_error_text(e), "probe already running: evil");
        let text = probe_error_line("probe already running: evil");
        assert_eq!(text, "= probe already running: evil");
    }

    #[test]
    fn probe_result_survives_switching_selection() {
        let mut state = ExtProbeState::default();
        state.begin("evil".to_string(), 1);
        assert!(state.busy);
        state.finish(
            Some(out(vec![step("manifest", true, "ok")], true, 10)),
            None,
            1,
        );
        assert!(!state.busy);
        assert!(state.visible_for("evil"));
        // 切走再切回：只问同一个名字的旧结果，不发新请求（select 里也不碰这个状态）。
        assert!(state.visible_for("evil"));
        assert!(!state.visible_for("other"), "别的扩展不能蹭上一次结果");
    }

    #[test]
    fn probe_stale_reply_is_discarded_by_generation() {
        let mut state = ExtProbeState::default();
        state.begin("evil".to_string(), 1);
        // 用户重跑（generation 2）之后，第一次的回话回来不能盖掉第二次的结果。
        state.begin("evil".to_string(), 2);
        let stale = state.finish(Some(out(vec![step("manifest", false, "旧")], false, 1)), None, 1);
        assert!(!stale, "代次不匹配的回话必须丢掉");
        assert!(state.busy, "旧回话不能把 busy 解掉");
        let fresh = state.finish(
            Some(out(vec![step("manifest", true, "新")], true, 2)),
            None,
            2,
        );
        assert!(fresh);
        assert_eq!(state.out.as_ref().unwrap().steps[0].detail, "新");
    }
}
