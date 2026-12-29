//! 音频处理器（UnipusAI_Helper.py:10643-10704）。
//!
//! 与 Python 的差异：
//! - Python 找不到 <audio> 元素时静默返回 False；这里返回 [HandleOutcome::Failed] 并给出说明；
//! - Python 的 bool 返回映射：全部播放完成 → Done；被停止 → Skipped；播放出错或停滞 → Failed。

use std::time::{Duration, Instant};

use serde_json::Value;
use unipus_browser::{DriverResult, ScriptValue};
use unipus_core::model::QuestionType;

use crate::handler_log;
use crate::handlers::{chars_head, ContentHandler, HandleOutcome, HandlerContext};

const PLAY_AUDIO_JS: &str = r#"const audio = arguments[0];
audio.loop = false;
audio.playbackRate = 1;
audio.currentTime = 0;
audio.__ucampusPlayError = '';
const playing = audio.play();
if (playing && playing.catch) playing.catch(error => {
    audio.__ucampusPlayError = String(error);
});"#;

const AUDIO_STATE_JS: &str = r#"const audio = arguments[0];
return {time: audio.currentTime || 0, ended: audio.ended,
        error: !!audio.error || !!audio.__ucampusPlayError};"#;

const PAUSE_JS: &str = "arguments[0].pause();";

/// 一次音频状态读取（Python 的 state 字典）。
#[derive(Debug, Clone, PartialEq)]
pub struct AudioState {
    /// 当前播放位置（秒）。
    pub time: f64,
    /// 是否已播放结束。
    pub ended: bool,
    /// 音频元素出错或 play() 被拒绝。
    pub error: bool,
}

impl AudioState {
    /// 从脚本返回值解析；非对象视为空状态（Python 的 "or {}"）。
    pub fn from_script(value: &ScriptValue) -> Self {
        let empty = Self {
            time: 0.0,
            ended: false,
            error: false,
        };
        let ScriptValue::Json(Value::Object(map)) = value else {
            return empty;
        };
        let time = map.get("time").and_then(Value::as_f64).unwrap_or(0.0);
        Self {
            time,
            ended: map.get("ended").and_then(Value::as_bool).unwrap_or(false),
            error: map.get("error").and_then(Value::as_bool).unwrap_or(false),
        }
    }
}

/// 音频处理器：逐段播放题目容器内的 <audio>，等待播放结束。
#[derive(Debug, Clone)]
pub struct AudioHandler {
    /// 轮询间隔秒数（Python 0.25）。
    pub poll_interval: f64,
    /// 播放进度无变化多久判定停滞（Python 30 秒）。
    pub stall_timeout: f64,
}

impl Default for AudioHandler {
    fn default() -> Self {
        Self {
            poll_interval: 0.25,
            stall_timeout: 30.0,
        }
    }
}

impl AudioHandler {
    pub fn new() -> Self {
        Self::default()
    }

    fn wait(&self, ctx: &HandlerContext<'_>) -> bool {
        ctx.stop
            .wait(Duration::from_secs_f64(self.poll_interval.max(0.0)))
    }

    /// Python AudioHandler.handle 的主体。
    fn play(&self, ctx: &HandlerContext<'_>) -> HandleOutcome {
        let Some(container) = ctx.question_element() else {
            return HandleOutcome::Failed("音频题目缺少容器元素".into());
        };
        let audios = ctx
            .driver
            .find_elements_in(container, "audio")
            .unwrap_or_default();
        if audios.is_empty() {
            handler_log!(ctx, "     未找到音频元素");
            return HandleOutcome::Failed("未找到音频元素".into());
        }
        let total = audios.len();
        for (index, audio) in audios.iter().copied().enumerate() {
            if ctx.stop.is_cancelled() {
                return HandleOutcome::Skipped;
            }
            handler_log!(
                ctx,
                "     播放第 {}/{} 段音频，等待完整播放...",
                index + 1,
                total
            );
            let outcome = self.play_one(ctx, audio, index + 1);
            let _ = ctx.driver.execute_script(PAUSE_JS, &[audio.into()]);
            match outcome {
                Ok(true) => {}
                Ok(false) => return HandleOutcome::Skipped,
                Err(message) => return HandleOutcome::Failed(message),
            }
        }
        if ctx.stop.is_cancelled() {
            HandleOutcome::Skipped
        } else {
            HandleOutcome::Done
        }
    }

    /// 播放一段音频；Ok(true) 播完，Ok(false) 被停止，Err 为失败文案。
    fn play_one(
        &self,
        ctx: &HandlerContext<'_>,
        audio: unipus_browser::ElementId,
        index: usize,
    ) -> Result<bool, String> {
        ctx.driver
            .execute_script(PLAY_AUDIO_JS, &[audio.into()])
            .map_err(|error| format!("音频播放失败: {}", chars_head(&error.to_string(), 80)))?;
        let mut last_time = 0.0;
        let mut progress_at = Instant::now();
        while !ctx.stop.is_cancelled() {
            let state = match ctx.driver.execute_script(AUDIO_STATE_JS, &[audio.into()]) {
                Ok(value) => AudioState::from_script(&value),
                Err(error) => {
                    return Err(format!(
                        "音频播放失败: {}",
                        chars_head(&error.to_string(), 80)
                    ));
                }
            };
            let current = state.time;
            if state.error {
                handler_log!(ctx, "     音频播放失败，保留任务以便重试");
                return Err("音频播放失败，保留任务以便重试".into());
            }
            if state.ended && current > 0.0 {
                handler_log!(ctx, "     第 {} 段音频已完整播放（{:.1}s）", index, current);
                return Ok(true);
            }
            if current > last_time {
                last_time = current;
                progress_at = Instant::now();
            }
            if progress_at.elapsed().as_secs_f64() > self.stall_timeout {
                handler_log!(ctx, "     音频加载或播放停滞，保留任务以便重试");
                return Err("音频加载或播放停滞，保留任务以便重试".into());
            }
            if self.wait(ctx) {
                return Ok(false);
            }
        }
        Ok(false)
    }
}

impl ContentHandler for AudioHandler {
    fn name(&self) -> &'static str {
        "audio"
    }

    fn can_handle(&self, ctx: &HandlerContext<'_>) -> bool {
        ctx.question_type() == Some(QuestionType::Audio)
    }

    fn handle(&self, ctx: &HandlerContext<'_>) -> DriverResult<HandleOutcome> {
        Ok(self.play(ctx))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use serde_json::{json, Value};
    use unipus_browser::{DriverError, FakeDriver, FakeElement, ScriptValue};
    use unipus_core::model::{ElementId as CoreElementId, Question, QuestionType};

    use super::*;
    use crate::handlers::HandlerContext;
    use crate::stop::StopToken;
    use crate::webdriver::Helper;

    fn no_sleep(_: Duration) {}

    /// 带音频元素的假页面；states 依次为每次读取到的播放状态。
    struct AudioPage {
        driver: FakeDriver,
        question: Question,
    }

    impl AudioPage {
        fn new(states: Vec<(f64, bool, bool)>) -> Self {
            let mut driver = FakeDriver::new();
            let container = driver.add_element(".question-container", FakeElement::new("div", ""));
            driver.add_child(container, "audio", FakeElement::new("audio", ""));
            let states = Mutex::new(states);
            let paused = AtomicUsize::new(0);
            driver.on_script(move |script, _args| {
                if script.contains("audio.__ucampusPlayError = ''") {
                    return Ok(ScriptValue::Null);
                }
                if script.contains("return {time: audio.currentTime") {
                    let mut queue = states.lock().unwrap_or_else(|p| p.into_inner());
                    let state = if queue.len() > 1 {
                        queue.remove(0)
                    } else {
                        queue[0]
                    };
                    return Ok(ScriptValue::from(json!({
                        "time": state.0,
                        "ended": state.1,
                        "error": state.2,
                    })));
                }
                if script.trim() == "arguments[0].pause();" {
                    paused.fetch_add(1, Ordering::SeqCst);
                    return Ok(ScriptValue::Null);
                }
                Err(DriverError::script("unexpected script"))
            });
            let question = Question::new(
                1,
                "听力",
                QuestionType::Audio,
                Some(CoreElementId(container.0)),
            );
            Self { driver, question }
        }
    }

    #[test]
    fn parses_audio_state_like_python() {
        let state = AudioState::from_script(&ScriptValue::from(
            json!({"time": 12.5, "ended": true, "error": false}),
        ));
        assert_eq!(
            state,
            AudioState {
                time: 12.5,
                ended: true,
                error: false
            }
        );
        assert_eq!(
            AudioState::from_script(&ScriptValue::Null),
            AudioState {
                time: 0.0,
                ended: false,
                error: false
            }
        );
        assert_eq!(
            AudioState::from_script(&ScriptValue::from(Value::Bool(true))).time,
            0.0
        );
    }

    #[test]
    fn can_handle_only_audio_questions() {
        let page = AudioPage::new(vec![(0.0, false, false)]);
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let handler = AudioHandler::new();
        assert!(handler.can_handle(&HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&page.question)
        )));
        let video = Question::new(2, "视频", QuestionType::Video, Some(CoreElementId(1)));
        assert!(!handler.can_handle(&HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&video)
        )));
        assert!(!handler.can_handle(&HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "",
            &log,
            None
        )));
    }

    #[test]
    fn plays_every_audio_until_ended_and_pauses_after() {
        let page = AudioPage::new(vec![
            (0.0, false, false),
            (5.0, false, false),
            (5.0, true, false),
        ]);
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = AudioHandler {
            poll_interval: 0.0,
            ..AudioHandler::new()
        };
        let outcome = handler
            .handle(&HandlerContext::new(
                &page.driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&page.question),
            ))
            .unwrap();
        assert_eq!(outcome, HandleOutcome::Done);
        let logs = messages.lock().unwrap().clone();
        assert!(logs
            .iter()
            .any(|m| m == "     播放第 1/1 段音频，等待完整播放..."));
        assert!(logs
            .iter()
            .any(|m| m == "     第 1 段音频已完整播放（5.0s）"));
        assert!(page
            .driver
            .call_log()
            .iter()
            .any(|call| call.starts_with("script arguments[0].pause();")));
    }

    #[test]
    fn audio_error_keeps_task_for_retry() {
        let page = AudioPage::new(vec![(1.0, false, true)]);
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let handler = AudioHandler {
            poll_interval: 0.0,
            ..AudioHandler::new()
        };
        let outcome = handler
            .handle(&HandlerContext::new(
                &page.driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&page.question),
            ))
            .unwrap();
        assert_eq!(
            outcome,
            HandleOutcome::Failed("音频播放失败，保留任务以便重试".into())
        );
    }

    #[test]
    fn stalled_audio_fails_and_stop_skips() {
        let page = AudioPage::new(vec![(3.0, false, false)]);
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let mut handler = AudioHandler {
            poll_interval: 0.0,
            stall_timeout: 0.0,
        };
        let outcome = handler
            .handle(&HandlerContext::new(
                &page.driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&page.question),
            ))
            .unwrap();
        assert_eq!(
            outcome,
            HandleOutcome::Failed("音频加载或播放停滞，保留任务以便重试".into())
        );

        handler.stall_timeout = 30.0;
        stop.cancel();
        let outcome = handler
            .handle(&HandlerContext::new(
                &page.driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&page.question),
            ))
            .unwrap();
        assert_eq!(outcome, HandleOutcome::Skipped);
    }

    #[test]
    fn missing_audio_element_fails() {
        let driver = FakeDriver::new();
        let container = driver.add_element(".question-container", FakeElement::new("div", ""));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let question = Question::new(
            1,
            "听力",
            QuestionType::Audio,
            Some(CoreElementId(container.0)),
        );
        let outcome = AudioHandler::new()
            .handle(&HandlerContext::new(
                &driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&question),
            ))
            .unwrap();
        assert_eq!(outcome, HandleOutcome::Failed("未找到音频元素".into()));
    }
}
