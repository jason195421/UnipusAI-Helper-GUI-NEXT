//! 视频处理器（UnipusAI_Helper.py:10766-11508）。
//!
//! 与 Python 的差异：
//! - Python 用后台线程 _monitor_popup_questions 每 0.5 秒轮询弹窗；这里不起线程，把弹窗检查
//!   内联进播放轮询（每轮一次），处理弹窗的耗时计入 popup_paused_total，总等待逻辑等价；
//! - 视频转写通过 [VideoTranscriber] 注入，弹窗答案分析通过 [PopupAnalyzer] 注入；
//!   Python 的 max_tokens / temperature 降级重试由分析器实现方负责；
//! - 弹窗 id 用 DefaultHasher 代替 md5（仅用于进程内去重）；
//! - Python 的 bool 返回映射：播放完成 → Done；被停止 → Skipped；其余 → Failed。

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use rand::Rng;
use regex::Regex;
use serde_json::Value;
use unipus_browser::{DriverResult, ElementId, ScriptValue};
use unipus_core::model::QuestionType;

use crate::handler_log;
use crate::handlers::{chars_head, ContentHandler, HandleOutcome, HandlerContext};

const VIDEO_TAG: &str = "video";
const SOURCE_TAG: &str = "source";

const POPUP_SELECTORS: &[&str] = &[
    ".video-box .popupBox .questionReplyBox",
    ".popupBox .question-common-abs-choice",
    ".questionReplyBox .question-common-abs-choice",
    ".video-popup .question-common-abs-choice",
    ".popupBox:has(.option)",
];
const POPUP_OPTION_PROBE: &str = ".option, .option-wrap .option";
const POPUP_OPTION_SELECTOR: &str = ".option.isNotReview, .option-wrap .option, .choice-option";
const POPUP_TITLE_SELECTORS: &[&str] =
    &[".ques-title", ".question-title", ".title", ".question-stem"];
const POPUP_LETTER_SELECTORS: &[&str] = &[".caption", ".index", ".option-label", ".choice-label"];
const POPUP_LETTER_SELECTORS_FOR_CLICK: &[&str] = &[".caption", ".index", ".option-label"];
const POPUP_CONTENT_SELECTORS: &[&str] = &[".content", ".option-content", ".text", ".choice-text"];
const POPUP_SUBMIT_SELECTORS: &[&str] = &[
    ".submit-btn",
    ".confirm-btn",
    ".ok-btn",
    "button[type=\"submit\"]",
    ".popup-submit",
    ".questionReplyBox .submit",
];
const COMPLETED_INDICATORS: &[&str] = &[
    ".video-completed",
    ".watched",
    ".finished",
    "[class*=\"completed\"]",
    "[class*=\"finished\"]",
];

const VIDEO_DURATION_JS: &str = "return arguments[0].duration;";
const PLAY_VIDEO_JS: &str = r#"arguments[0].playbackRate = 2.0;
arguments[0].muted = true;
arguments[0].play();"#;
const VIDEO_STATE_JS: &str = r#"const v = arguments[0]; return {current: v.currentTime, ended: !!v.ended, duration: Number.isFinite(v.duration) ? v.duration : 0};"#;
const RESUME_VIDEO_JS: &str = r#"const v = arguments[0];
if (!v || v.ended || !v.paused) return false;
v.playbackRate = 2.0;
v.muted = true;
const p = v.play();
if (p && typeof p.catch === 'function') p.catch(() => {});
return true;"#;
const PAUSE_VIDEO_JS: &str = "arguments[0].pause();";
const SCROLL_CENTER_JS: &str =
    "arguments[0].scrollIntoView({block: 'center', behavior: 'smooth'});";
const JS_CLICK_JS: &str = "arguments[0].click();";

static ANSWER_PATTERNS: Lazy<Vec<Regex>> = Lazy::new(|| {
    vec![
        Regex::new(r#"(?:答案|选项|选择|CORRECT\s+ANSWER|FINAL\s+ANSWER|ANSWER)\s*(?:IS|为|是)?\s*[:：]?\s*[\(\[（【*]?\s*([A-H])\b"#)
            .expect("弹窗答案模式 1 应有效"),
        Regex::new(r"\b([A-H])\b").expect("弹窗答案模式 2 应有效"),
    ]
});
/// 首尾的空白与标点（Python re.sub 的字符类）。
static ANSWER_TRIM_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r#"^[\s*"`"'()（）\[\]【】]+|[\s*"`"'()（）\[\]【】.。,:：!！]+$"#
    ))
    .expect("弹窗答案清理正则应有效")
});

/// 视频转写器（对应 unipus_helper.audio_recognizer.AudioTranscriber）。
pub trait VideoTranscriber: Send + Sync {
    /// 返回转写文本；空字符串表示未能识别。
    fn transcribe(&self, video_url: &str, duration: f64) -> String;
}

/// 未配置转写时的占位实现。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoTranscriber;

impl VideoTranscriber for NoTranscriber {
    fn transcribe(&self, _video_url: &str, _duration: f64) -> String {
        String::new()
    }
}

/// 弹窗题分析器（对应 Python 的 analyzer_client 大模型调用）。
pub trait PopupAnalyzer: Send + Sync {
    /// 返回模型回答原文（如 "B"），由 [VideoHandler::extract_popup_answer] 解析。
    fn analyze(
        &self,
        transcript: &str,
        question: &str,
        options: &[(String, String)],
    ) -> Result<String, String>;
}

/// 弹窗题的一个选项。
#[derive(Debug, Clone, PartialEq)]
pub struct PopupOption {
    pub letter: String,
    pub text: String,
    pub element: ElementId,
}

/// 解析出的弹窗题。
#[derive(Debug, Clone, PartialEq)]
pub struct PopupQuestion {
    pub question: String,
    pub options: Vec<PopupOption>,
}

/// 预处理阶段已播放视频的标记。
#[derive(Debug, Clone)]
struct PreprocessedMarker {
    video_url: String,
    tab_key: String,
    video_element: Option<ElementId>,
}

/// 页面视频元素信息（Python _get_video_info）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoInfo {
    pub url: String,
    pub duration: f64,
    pub element: Option<ElementId>,
}

/// 一次播放状态读取（Python 的 state 字典）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoState {
    pub current: f64,
    pub ended: bool,
    pub duration: f64,
}

impl VideoState {
    /// 非对象返回 None（Python 的 isinstance(state, dict) 检查）。
    pub fn from_script(value: &ScriptValue) -> Option<Self> {
        let ScriptValue::Json(Value::Object(map)) = value else {
            return None;
        };
        Some(Self {
            current: map.get("current").and_then(Value::as_f64).unwrap_or(0.0),
            ended: map.get("ended").and_then(Value::as_bool).unwrap_or(false),
            duration: map.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
        })
    }
}

fn normalize_video_url(url: &str) -> String {
    url.trim()
        .split('#')
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 去掉首尾空白并转小写（Python 的 text.strip().lower()）。
fn lower(text: &str) -> String {
    text.trim().to_lowercase()
}

/// 视频处理器：2 倍速播放视频、处理播放中的弹窗题、等待播放结束。
pub struct VideoHandler {
    /// 视频转写器。
    pub transcriber: Arc<dyn VideoTranscriber>,
    /// 弹窗题分析器；None 时用关键词匹配（Python 未配置 AI 接口）。
    pub analyzer: Option<Arc<dyn PopupAnalyzer>>,
    /// 轮询间隔秒数（Python 0.5）。
    pub poll_interval: f64,
    /// 连续停滞多久提前结束（Python 90 秒）。
    pub stall_abort_seconds: f64,
    /// 单个弹窗最多计入等待的秒数（Python 300）。
    pub max_popup_wait: f64,
    /// 跳过转写。
    pub skip_transcription: bool,
    transcript: Mutex<String>,
    current_video_url: Mutex<String>,
    preprocessed: Mutex<Option<PreprocessedMarker>>,
    active_tab_key: Mutex<String>,
    processed_popups: Mutex<HashSet<String>>,
    on_transcript: Mutex<Option<Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>>>,
}

impl Default for VideoHandler {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for VideoHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoHandler")
            .field("poll_interval", &self.poll_interval)
            .field("stall_abort_seconds", &self.stall_abort_seconds)
            .field("skip_transcription", &self.skip_transcription)
            .field("has_analyzer", &self.analyzer.is_some())
            .finish()
    }
}

impl VideoHandler {
    pub fn new() -> Self {
        Self {
            transcriber: Arc::new(NoTranscriber),
            analyzer: None,
            poll_interval: 0.5,
            stall_abort_seconds: 90.0,
            max_popup_wait: 300.0,
            skip_transcription: false,
            transcript: Mutex::new(String::new()),
            current_video_url: Mutex::new(String::new()),
            preprocessed: Mutex::new(None),
            active_tab_key: Mutex::new(String::new()),
            processed_popups: Mutex::new(HashSet::new()),
            on_transcript: Mutex::new(None),
        }
    }

    pub fn with_transcriber(mut self, transcriber: Arc<dyn VideoTranscriber>) -> Self {
        self.transcriber = transcriber;
        self
    }

    pub fn with_analyzer(mut self, analyzer: Option<Arc<dyn PopupAnalyzer>>) -> Self {
        self.analyzer = analyzer;
        self
    }

    /// 播放前拿到转写文本时的回调（Python 用它启动答案预取）。
    pub fn set_on_transcript(
        &self,
        callback: Option<Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>>,
    ) {
        *self.on_transcript.lock().unwrap_or_else(|p| p.into_inner()) = callback;
    }

    /// 当前缓存的视频转写。
    pub fn transcript(&self) -> String {
        self.transcript
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 当前视频地址（去掉 # 片段）。
    pub fn current_video_url(&self) -> String {
        self.current_video_url
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn set_active_tab(&self, tab_key: &str) {
        *self
            .active_tab_key
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = tab_key.trim().to_string();
    }

    pub fn clear_preprocessed_played(&self) {
        *self.preprocessed.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// 预处理阶段已经播放过视频时登记，正式处理阶段据此跳过重复播放。
    pub fn mark_preprocessed_played(
        &self,
        _video_key: &str,
        video_url: &str,
        tab_key: &str,
        video_element: Option<ElementId>,
    ) {
        *self.preprocessed.lock().unwrap_or_else(|p| p.into_inner()) = Some(PreprocessedMarker {
            video_url: normalize_video_url(video_url),
            tab_key: tab_key.trim().to_string(),
            video_element,
        });
    }

    /// Python _consume_preprocessed_played：标记只消费一次。
    pub fn consume_preprocessed_played(&self, ctx: &HandlerContext<'_>) -> bool {
        let marker = self
            .preprocessed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let Some(marker) = marker else {
            return false;
        };
        let active_tab_key = self
            .active_tab_key
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if !active_tab_key.is_empty()
            && !marker.tab_key.is_empty()
            && active_tab_key != marker.tab_key
        {
            return false;
        }
        let info = self.video_info(ctx).unwrap_or_default();
        if !marker.video_url.is_empty()
            && !info.url.is_empty()
            && marker.video_url == normalize_video_url(&info.url)
        {
            return true;
        }
        if let (Some(marker_el), Some(current_el)) = (marker.video_element, info.element) {
            if marker_el == current_el {
                return true;
            }
        }
        !active_tab_key.is_empty() && !marker.tab_key.is_empty() && active_tab_key == marker.tab_key
    }

    fn pause(&self, ctx: &HandlerContext<'_>, seconds: f64) -> bool {
        ctx.stop.wait(Duration::from_secs_f64(seconds.max(0.0)))
    }

    fn sleep(&self, ctx: &HandlerContext<'_>, seconds: f64) {
        (ctx.helper.sleep)(Duration::from_secs_f64(seconds.max(0.0)));
    }

    /// Python _get_video_info。
    pub fn video_info(&self, ctx: &HandlerContext<'_>) -> Option<VideoInfo> {
        let video = ctx.driver.find_element(VIDEO_TAG).ok()??;
        let mut url = ctx
            .driver
            .attribute(video, "src")
            .ok()
            .flatten()
            .unwrap_or_default();
        if url.is_empty() {
            for source in ctx
                .driver
                .find_elements_in(video, SOURCE_TAG)
                .unwrap_or_default()
            {
                url = ctx
                    .driver
                    .attribute(source, "src")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if !url.is_empty() {
                    break;
                }
            }
        }
        let duration = match ctx
            .driver
            .execute_script(VIDEO_DURATION_JS, &[video.into()])
        {
            Ok(value) => value.as_f64().unwrap_or(0.0),
            Err(_) => 0.0,
        };
        Some(VideoInfo {
            url,
            duration,
            element: Some(video),
        })
    }

    /// Python _transcribe_video。
    fn transcribe_video(&self, ctx: &HandlerContext<'_>, video_url: &str, duration: f64) -> String {
        if video_url.is_empty() {
            return String::new();
        }
        handler_log!(
            ctx,
            "     开始识别视频音频（时长: {}秒）...",
            duration as i64
        );
        let transcript = self.transcriber.transcribe(video_url, duration);
        if transcript.is_empty() {
            handler_log!(ctx, "     未能识别音频内容");
            return String::new();
        }
        let mut preview: String = transcript.chars().take(200).collect();
        if transcript.chars().count() > 200 {
            preview.push_str("...");
        }
        handler_log!(ctx, "     识别成功: {}", preview);
        transcript
    }

    /// Python ensure_transcript：弹窗需要而转写缺失时补做转写。
    pub fn ensure_transcript(&self, ctx: &HandlerContext<'_>, video_url: &str) -> String {
        let mut url = if video_url.is_empty() {
            self.current_video_url()
        } else {
            video_url.to_string()
        };
        if url.is_empty() {
            url = self
                .video_info(ctx)
                .map(|info| info.url)
                .unwrap_or_default();
        }
        let url = normalize_video_url(&url);
        if url.is_empty() {
            return String::new();
        }
        let current = normalize_video_url(&self.current_video_url());
        if url != current {
            *self.transcript.lock().unwrap_or_else(|p| p.into_inner()) = String::new();
        }
        {
            let transcript = self.transcript.lock().unwrap_or_else(|p| p.into_inner());
            if !transcript.is_empty() {
                return transcript.clone();
            }
        }
        *self
            .current_video_url
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = url.clone();
        handler_log!(ctx, "     补做视频转写...");
        let transcript = self.transcribe_video(ctx, &url, 0.0);
        *self.transcript.lock().unwrap_or_else(|p| p.into_inner()) = transcript.clone();
        transcript
    }

    /// Python handle：已预处理或已完成的视频直接跳过。
    fn run(&self, ctx: &HandlerContext<'_>) -> HandleOutcome {
        if self.consume_preprocessed_played(ctx) {
            handler_log!(ctx, "     视频已在预处理阶段播放完成，跳过重复播放");
            return HandleOutcome::Done;
        }
        if self.check_video_completed(ctx) {
            handler_log!(ctx, "     视频已标记为完成，跳过");
            return HandleOutcome::Done;
        }
        handler_log!(ctx, "     视频页面，开始处理...");
        self.play_video_and_handle_popups(ctx)
    }

    /// Python _play_video_and_handle_popups。
    fn play_video_and_handle_popups(&self, ctx: &HandlerContext<'_>) -> HandleOutcome {
        if ctx.stop.is_cancelled() {
            return HandleOutcome::Skipped;
        }
        let Some(info) = self.video_info(ctx) else {
            handler_log!(ctx, "      未找到视频元素");
            return HandleOutcome::Failed("未找到视频元素".into());
        };
        if info.url != self.current_video_url() {
            *self
                .current_video_url
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = info.url.clone();
            *self.transcript.lock().unwrap_or_else(|p| p.into_inner()) = String::new();
        }
        if !self.transcript().is_empty() {
            handler_log!(
                ctx,
                "      使用已缓存的视频转录（{}字符）",
                self.transcript().chars().count()
            );
        } else if !self.skip_transcription {
            let transcript = self.transcribe_video(ctx, &info.url, info.duration);
            *self.transcript.lock().unwrap_or_else(|p| p.into_inner()) = transcript;
        }
        if ctx.stop.is_cancelled() {
            return HandleOutcome::Skipped;
        }
        let callback = self
            .on_transcript
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(callback) = callback {
            if let Err(error) = callback(&self.transcript()) {
                handler_log!(ctx, "      预取答案启动失败: {}", chars_head(&error, 60));
            }
        }
        self.processed_popups
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        let completed = self.play_video(ctx, info.duration);
        if completed && !ctx.stop.is_cancelled() {
            handler_log!(ctx, "      视频播放完成");
            return HandleOutcome::Done;
        }
        if ctx.stop.is_cancelled() {
            return HandleOutcome::Skipped;
        }
        HandleOutcome::Failed("视频未播放完成".into())
    }

    /// Python _play_video：2 倍速播放并等待完成；被停止时暂停视频。
    fn play_video(&self, ctx: &HandlerContext<'_>, duration: f64) -> bool {
        let video = ctx.driver.find_element(VIDEO_TAG).ok().flatten();
        let completed = match video {
            Some(video) => {
                if duration > 0.0 {
                    handler_log!(
                        ctx,
                        "      【播放】开始播放视频（{} 秒，2 倍速）...",
                        duration as i64
                    );
                }
                match ctx.driver.execute_script(PLAY_VIDEO_JS, &[video.into()]) {
                    Ok(_) => self.wait_for_video_complete(ctx, video, duration),
                    Err(error) => {
                        handler_log!(
                            ctx,
                            "       视频播放失败: {}",
                            chars_head(&error.to_string(), 50)
                        );
                        false
                    }
                }
            }
            None => {
                handler_log!(ctx, "       视频播放失败: 未找到视频元素");
                false
            }
        };
        if ctx.stop.is_cancelled() {
            if let Some(video) = video {
                let _ = ctx.driver.execute_script(PAUSE_VIDEO_JS, &[video.into()]);
            }
        }
        completed
    }

    /// Python _wait_for_video_complete：弹窗检查内联在每轮轮询里，其耗时从等待预算中扣除。
    fn wait_for_video_complete(
        &self,
        ctx: &HandlerContext<'_>,
        video: ElementId,
        mut duration: f64,
    ) -> bool {
        let max_wait_for = |duration: f64| {
            if duration > 0.0 {
                duration / 2.0 + 30.0
            } else {
                60.0
            }
        };
        let mut max_wait = max_wait_for(duration);
        let start = Instant::now();
        let mut last_progress = 0i64;
        let mut last_current: Option<f64> = None;
        let mut stall_since: Option<Instant> = None;
        let mut hard_stall_since = start;
        let mut popup_paused_total = Duration::ZERO;
        let max_popup_wait = Duration::from_secs_f64(self.max_popup_wait.max(0.0));

        loop {
            let now = Instant::now();
            if now
                .duration_since(start)
                .saturating_sub(popup_paused_total)
                .as_secs_f64()
                >= max_wait
            {
                break;
            }
            if ctx.stop.is_cancelled() {
                break;
            }
            let state = match ctx.driver.execute_script(VIDEO_STATE_JS, &[video.into()]) {
                Ok(value) => VideoState::from_script(&value),
                Err(_) => None,
            };
            let Some(state) = state else {
                break;
            };
            if state.ended {
                handler_log!(ctx, "       视频播放完成");
                return true;
            }
            if duration <= 0.0 && state.duration > 0.0 {
                duration = state.duration;
                max_wait = max_wait_for(duration);
            }
            let now = Instant::now();
            if last_current.map_or(true, |previous| state.current != previous) {
                last_current = Some(state.current);
                stall_since = Some(now);
                hard_stall_since = now;
            } else {
                if now.duration_since(hard_stall_since).as_secs_f64()
                    >= self.stall_abort_seconds.max(0.0)
                {
                    handler_log!(
                        ctx,
                        "      视频播放连续停滞超过 90 秒，提前结束当前任务（已保留勾选）"
                    );
                    return false;
                }
                if stall_since.is_some_and(|since| now.duration_since(since).as_secs_f64() >= 3.0) {
                    if self.find_popup_question(ctx).is_none()
                        && self.resume_video_if_paused(ctx, Some(video))
                    {
                        handler_log!(ctx, "      检测到视频已暂停，已尝试恢复播放");
                    }
                    stall_since = Some(now);
                }
            }

            // 弹窗检查（Python 的后台监视线程），耗时计入 popup_paused_total。
            let popup_started = Instant::now();
            self.handle_popup_once(ctx);
            let popup_elapsed = popup_started.elapsed();
            if !popup_elapsed.is_zero() {
                let budget = max_popup_wait.saturating_sub(popup_paused_total);
                popup_paused_total += popup_elapsed.min(budget);
                stall_since = Some(Instant::now());
                hard_stall_since = Instant::now();
            }

            let elapsed = (Instant::now()
                .duration_since(start)
                .saturating_sub(popup_paused_total))
            .as_secs() as i64;
            if elapsed - last_progress >= 5 {
                handler_log!(
                    ctx,
                    "      播放进度: {}/{} 秒",
                    state.current as i64,
                    duration as i64
                );
                last_progress = elapsed;
            }
            if self.pause(ctx, self.poll_interval) {
                break;
            }
        }
        false
    }

    /// 处理一个新出现的弹窗题（Python _monitor_popup_questions 的一轮）。
    fn handle_popup_once(&self, ctx: &HandlerContext<'_>) {
        let Some(popup) = self.find_popup_question(ctx) else {
            return;
        };
        let popup_id = self.popup_id(ctx, popup);
        if self
            .processed_popups
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&popup_id)
        {
            return;
        }
        handler_log!(ctx, "      [监视器]  检测到新弹窗题目！");
        let Some(question) = self.parse_popup_question(ctx, popup) else {
            handler_log!(ctx, "      [监视器] 未能解析题目");
            return;
        };
        if !self.transcript().is_empty() {
            handler_log!(ctx, "      使用已缓存的视频转录");
        }
        if !question.options.is_empty() && self.transcript().is_empty() {
            self.ensure_transcript(ctx, "");
        }
        let answer = if !self.transcript().is_empty() && !question.options.is_empty() {
            self.intelligent_select_answer(ctx, &question)
        } else {
            let answer = self.random_select(&question);
            handler_log!(ctx, "      [监视器]  随机选择: {}", answer);
            answer
        };
        if ctx.stop.is_cancelled() {
            return;
        }
        if self.click_option(ctx, popup, &answer) {
            handler_log!(ctx, "      [监视器]  已选择: {}", answer);
            self.processed_popups
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(popup_id);
            if self.pause(ctx, 0.5) {
                return;
            }
            self.click_submit_if_exists(ctx, popup);
            self.pause(ctx, 1.0);
            if !ctx.stop.is_cancelled()
                && self.find_popup_question(ctx).is_none()
                && self.resume_video_if_paused(ctx, None)
            {
                handler_log!(ctx, "      [监视器]  弹窗处理后已恢复视频播放");
            }
        } else {
            handler_log!(ctx, "      [监视器]  点击失败: {}", answer);
        }
    }

    /// Python _find_popup_question：可见且至少两个选项的弹窗。
    pub fn find_popup_question(&self, ctx: &HandlerContext<'_>) -> Option<ElementId> {
        for selector in POPUP_SELECTORS {
            for element in ctx.driver.find_elements(selector).unwrap_or_default() {
                if ctx.driver.is_displayed(element).unwrap_or(false)
                    && ctx
                        .driver
                        .find_elements_in(element, POPUP_OPTION_PROBE)
                        .is_ok_and(|options| options.len() >= 2)
                {
                    return Some(element);
                }
            }
        }
        None
    }

    /// 弹窗去重 id：正文前 200 字符的哈希（Python 用 md5 前 16 位）。
    fn popup_id(&self, ctx: &HandlerContext<'_>, popup: ElementId) -> String {
        let text: String = ctx
            .driver
            .text(popup)
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    /// Python _parse_popup_question。
    pub fn parse_popup_question(
        &self,
        ctx: &HandlerContext<'_>,
        popup: ElementId,
    ) -> Option<PopupQuestion> {
        let first_text = |selectors: &[&str], scope: ElementId| -> String {
            for selector in selectors {
                if let Ok(Some(element)) = ctx.driver.find_element_in(scope, selector) {
                    let text = ctx.driver.text(element).unwrap_or_default();
                    let text = text.trim();
                    if !text.is_empty() {
                        return text.to_string();
                    }
                }
            }
            String::new()
        };
        let question = first_text(POPUP_TITLE_SELECTORS, popup);
        let mut options = Vec::new();
        for (index, element) in ctx
            .driver
            .find_elements_in(popup, POPUP_OPTION_SELECTOR)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            let mut letter = first_text(POPUP_LETTER_SELECTORS, element)
                .replace('.', "")
                .replace(')', "")
                .trim()
                .to_uppercase();
            if letter.is_empty() {
                letter = char::from_u32(65 + index as u32)
                    .filter(|c| c.is_ascii_uppercase())
                    .unwrap_or('A')
                    .to_string();
            }
            let mut text = first_text(POPUP_CONTENT_SELECTORS, element);
            if text.is_empty() {
                text = ctx
                    .driver
                    .text(element)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
            }
            options.push(PopupOption {
                letter,
                text,
                element,
            });
        }
        if options.is_empty() {
            return None;
        }
        Some(PopupQuestion { question, options })
    }

    /// Python _extract_popup_answer：从模型回答里取有效选项字母。
    pub fn extract_popup_answer(answer_text: &str, valid_letters: &[String]) -> Option<String> {
        let valid: Vec<String> = valid_letters
            .iter()
            .filter(|l| !l.is_empty())
            .map(|l| l.to_uppercase())
            .collect();
        if valid.is_empty() {
            return None;
        }
        let text = answer_text.trim().to_uppercase();
        if text.is_empty() {
            return None;
        }
        let cleaned = ANSWER_TRIM_RE.replace_all(&text, "").into_owned();
        if valid.contains(&cleaned) {
            return Some(cleaned);
        }
        for pattern in ANSWER_PATTERNS.iter() {
            let matches: Vec<String> = pattern
                .captures_iter(&text)
                .filter_map(|caps| caps.get(1).map(|m| m.as_str().to_string()))
                .filter(|m| valid.contains(m))
                .collect();
            if let Some(last) = matches.last() {
                return Some(last.clone());
            }
        }
        None
    }

    /// Python _intelligent_select_answer：有分析器用模型，否则/失败时关键词匹配。
    fn intelligent_select_answer(
        &self,
        ctx: &HandlerContext<'_>,
        question: &PopupQuestion,
    ) -> String {
        let Some(analyzer) = &self.analyzer else {
            handler_log!(ctx, "      [监视器] 未配置 AI 接口，使用关键词匹配");
            return self.keyword_match(ctx, question);
        };
        handler_log!(
            ctx,
            "      [监视器]  分析问题: {}...",
            chars_head(&question.question, 50)
        );
        let prompt =
            self.build_analysis_prompt(&self.transcript(), &question.question, &question.options);
        let valid_letters: Vec<String> =
            question.options.iter().map(|o| o.letter.clone()).collect();
        match analyzer.analyze(
            &self.transcript(),
            &question.question,
            &options_as_pairs(&question.options),
        ) {
            Ok(answer_text) => match Self::extract_popup_answer(answer_text.trim(), &valid_letters)
            {
                Some(letter) => {
                    handler_log!(ctx, "      [监视器]  AI选择: {}", letter);
                    letter
                }
                None => {
                    let _ = prompt;
                    self.keyword_match(ctx, question)
                }
            },
            Err(error) => {
                handler_log!(
                    ctx,
                    "      [监视器]  AI分析失败: {}，使用关键词匹配",
                    chars_head(&error, 200)
                );
                self.keyword_match(ctx, question)
            }
        }
    }

    /// Python _build_analysis_prompt（保留原 f-string 的缩进与换行）。
    pub fn build_analysis_prompt(
        &self,
        transcript: &str,
        question: &str,
        options: &[PopupOption],
    ) -> String {
        let transcript: String = transcript.chars().take(2000).collect();
        let mut prompt = format!(
            "【视频内容】\n        {}\n\n        【问题】\n        {}\n\n        【选项】\n        ",
            transcript, question
        );
        for option in options {
            prompt.push_str(&format!("{}. {}\n", option.letter, option.text));
        }
        prompt.push_str("\n        【任务】\n        根据视频内容，选择最正确的答案。只返回选项字母（如：A 或 B），不要任何解释。\n\n        答案：");
        prompt
    }

    /// Python _keyword_match：按选项文本在转写与题干中的命中计分，取首个最高分。
    pub fn keyword_match(&self, ctx: &HandlerContext<'_>, question: &PopupQuestion) -> String {
        let transcript_lower = lower(&self.transcript());
        let question_lower = lower(&question.question);
        let mut best: Option<(&PopupOption, i64)> = None;
        for option in &question.options {
            let option_text = lower(&option.text);
            let words: Vec<&str> = option_text.split_whitespace().collect();
            let mut score = transcript_lower.matches(option_text.as_str()).count() as i64 * 2;
            for keyword in words.iter().filter(|w| w.chars().count() > 3) {
                if transcript_lower.contains(*keyword) {
                    score += 1;
                }
            }
            if words
                .iter()
                .take(3)
                .any(|word| question_lower.contains(*word))
            {
                score += 3;
            }
            if best.map_or(true, |(_, best_score)| score > best_score) {
                best = Some((option, score));
            }
        }
        match best {
            Some((option, score)) => {
                handler_log!(
                    ctx,
                    "      [监视器]  关键词匹配: {} (得分: {})",
                    option.letter,
                    score
                );
                option.letter.clone()
            }
            None => question
                .options
                .first()
                .map(|o| o.letter.clone())
                .unwrap_or_else(|| "A".to_string()),
        }
    }

    /// Python _random_select。
    pub fn random_select(&self, question: &PopupQuestion) -> String {
        let Some(option) = question.options.choose_random() else {
            return "C".to_string();
        };
        option.letter.clone()
    }

    /// Python _click_option：按字母找到选项并点击，找不到时按序号点击。
    fn click_option(&self, ctx: &HandlerContext<'_>, popup: ElementId, answer: &str) -> bool {
        let option_elements = ctx
            .driver
            .find_elements_in(popup, POPUP_OPTION_SELECTOR)
            .unwrap_or_default();
        for element in &option_elements {
            let mut letter = String::new();
            for selector in POPUP_LETTER_SELECTORS_FOR_CLICK {
                if let Ok(Some(label)) = ctx.driver.find_element_in(*element, selector) {
                    letter = ctx
                        .driver
                        .text(label)
                        .unwrap_or_default()
                        .trim()
                        .replace('.', "")
                        .replace(')', "")
                        .to_uppercase();
                    if !letter.is_empty() {
                        break;
                    }
                }
            }
            if letter == answer.trim().to_uppercase() && !letter.is_empty() {
                self.scroll_and_click(ctx, *element);
                return true;
            }
        }
        let answer = answer.trim().to_uppercase();
        let mut chars = answer.chars();
        let index = match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_uppercase() => (c as u32 - 'A' as u32) as usize,
            _ => return false,
        };
        match option_elements.get(index) {
            Some(element) => {
                self.scroll_and_click(ctx, *element);
                true
            }
            None => false,
        }
    }

    fn scroll_and_click(&self, ctx: &HandlerContext<'_>, element: ElementId) {
        let _ = ctx
            .driver
            .execute_script(SCROLL_CENTER_JS, &[element.into()]);
        self.sleep(ctx, 0.2);
        if ctx.driver.click(element).is_err() {
            let _ = ctx.driver.execute_script(JS_CLICK_JS, &[element.into()]);
        }
    }

    /// Python _click_submit_if_exists。
    fn click_submit_if_exists(&self, ctx: &HandlerContext<'_>, popup: ElementId) -> bool {
        for selector in POPUP_SUBMIT_SELECTORS {
            if let Ok(Some(button)) = ctx.driver.find_element_in(popup, selector) {
                if ctx.driver.is_displayed(button).unwrap_or(false) {
                    let _ = ctx.driver.click(button);
                    handler_log!(ctx, "      [监视器]  已提交");
                    return true;
                }
            }
        }
        false
    }

    /// Python _resume_video_if_paused。
    fn resume_video_if_paused(&self, ctx: &HandlerContext<'_>, video: Option<ElementId>) -> bool {
        let target = match video {
            Some(video) => Some(video),
            None => ctx.driver.find_element(VIDEO_TAG).ok().flatten(),
        };
        let Some(target) = target else {
            return false;
        };
        ctx.driver
            .execute_script(RESUME_VIDEO_JS, &[target.into()])
            .map(|v| v.truthy())
            .unwrap_or(false)
    }

    /// Python _check_video_completed：页面存在完成标记即视为已完成。
    fn check_video_completed(&self, ctx: &HandlerContext<'_>) -> bool {
        COMPLETED_INDICATORS.iter().any(|selector| {
            !ctx.driver
                .find_elements(selector)
                .unwrap_or_default()
                .is_empty()
        })
    }
}

fn options_as_pairs(options: &[PopupOption]) -> Vec<(String, String)> {
    options
        .iter()
        .map(|o| (o.letter.clone(), o.text.clone()))
        .collect()
}

trait ChooseRandom {
    fn choose_random(&self) -> Option<&PopupOption>;
}

impl ChooseRandom for [PopupOption] {
    fn choose_random(&self) -> Option<&PopupOption> {
        if self.is_empty() {
            return None;
        }
        let index = rand::rng().random_range(0..self.len());
        self.get(index)
    }
}

impl ContentHandler for VideoHandler {
    fn name(&self) -> &'static str {
        "video"
    }

    fn can_handle(&self, ctx: &HandlerContext<'_>) -> bool {
        ctx.question_type() == Some(QuestionType::Video)
    }

    fn handle(&self, ctx: &HandlerContext<'_>) -> DriverResult<HandleOutcome> {
        Ok(self.run(ctx))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use serde_json::json;
    use unipus_browser::{DriverError, FakeDriver, FakeElement, ScriptValue};
    use unipus_core::model::{ElementId as CoreElementId, Question, QuestionType};

    use super::*;
    use crate::handlers::HandlerContext;
    use crate::stop::StopToken;
    use crate::webdriver::Helper;

    fn no_sleep(_: Duration) {}

    struct FixedTranscriber(&'static str);

    impl VideoTranscriber for FixedTranscriber {
        fn transcribe(&self, _video_url: &str, _duration: f64) -> String {
            self.0.to_string()
        }
    }

    struct FixedAnalyzer(&'static str);

    impl PopupAnalyzer for FixedAnalyzer {
        fn analyze(
            &self,
            _transcript: &str,
            _question: &str,
            _options: &[(String, String)],
        ) -> Result<String, String> {
            Ok(self.0.to_string())
        }
    }

    struct FailingAnalyzer;

    impl PopupAnalyzer for FailingAnalyzer {
        fn analyze(
            &self,
            _transcript: &str,
            _question: &str,
            _options: &[(String, String)],
        ) -> Result<String, String> {
            Err("rate limited".to_string())
        }
    }

    /// 播放状态序列：每次读取弹出一项，最后一项重复使用。
    struct States(Mutex<Vec<VideoState>>);

    impl States {
        fn next(&self) -> VideoState {
            let mut states = self.0.lock().unwrap_or_else(|p| p.into_inner());
            if states.len() > 1 {
                states.remove(0)
            } else {
                states[0].clone()
            }
        }
    }

    /// 视频页面假驱动；popup 注册后可见。
    struct VideoPage {
        driver: FakeDriver,
        question: Question,
        video: ElementId,
        popup: Option<ElementId>,
        option_b: Option<ElementId>,
        submit: Option<ElementId>,
    }

    fn video_page(
        states: Vec<VideoState>,
        with_popup: bool,
        transcript: &'static str,
    ) -> VideoPage {
        let mut driver = FakeDriver::new();
        let video = driver.add_element(
            "video",
            FakeElement::new("video", "").attr("src", "https://cdn.example.com/lesson1.mp4#t=0"),
        );
        let states = Arc::new(States(Mutex::new(states)));
        driver.on_script(move |script, _args| {
            if script == "return arguments[0].duration;" {
                return Ok(ScriptValue::from(json!(60.0)));
            }
            if script.contains("arguments[0].playbackRate = 2.0") {
                return Ok(ScriptValue::Null);
            }
            if script.contains("v.currentTime, ended") {
                let state = states.next();
                return Ok(ScriptValue::from(json!({"current": state.current, "ended": state.ended, "duration": state.duration})));
            }
            if script.contains("if (!v || v.ended || !v.paused) return false") {
                return Ok(ScriptValue::from(json!(false)));
            }
            if script.trim() == "arguments[0].pause();" {
                return Ok(ScriptValue::Null);
            }
            if script.contains("scrollIntoView") || script.trim() == "arguments[0].click();" {
                return Ok(ScriptValue::Null);
            }
            Err(DriverError::script("unexpected script"))
        });
        let (popup, option_b, submit) = if with_popup {
            let popup = driver.add_element(
                ".popupBox .question-common-abs-choice",
                FakeElement::new("div", "What is the video about? A. Cats B. Dogs"),
            );
            driver.add_child(
                popup,
                ".ques-title",
                FakeElement::new("div", "What is the video about? A. Cats B. Dogs"),
            );
            driver.add_child(
                popup,
                POPUP_OPTION_PROBE,
                FakeElement::new("div", "A. Cats"),
            );
            driver.add_child(
                popup,
                POPUP_OPTION_PROBE,
                FakeElement::new("div", "B. Dogs"),
            );
            let a = driver.add_child(popup, POPUP_OPTION_SELECTOR, FakeElement::new("div", ""));
            driver.add_child(a, ".caption", FakeElement::new("span", "A."));
            driver.add_child(a, ".content", FakeElement::new("span", "Cats"));
            let b = driver.add_child(popup, POPUP_OPTION_SELECTOR, FakeElement::new("div", ""));
            driver.add_child(b, ".caption", FakeElement::new("span", "B."));
            driver.add_child(b, ".content", FakeElement::new("span", "Dogs"));
            driver.add_child(b, ".content", FakeElement::new("span", "Dogs"));
            let submit = driver.add_child(popup, ".submit-btn", FakeElement::new("button", "提交"));
            (Some(popup), Some(b), Some(submit))
        } else {
            (None, None, None)
        };
        let question = Question::new(1, "视频", QuestionType::Video, Some(CoreElementId(video.0)));
        let mut page = VideoPage {
            driver,
            question,
            video,
            popup,
            option_b,
            submit,
        };
        page.attach_transcriber(transcript);
        page
    }

    impl VideoPage {
        fn attach_transcriber(&mut self, _transcript: &'static str) {}

        fn hide_popup(&self) {
            if let Some(popup) = self.popup {
                self.driver
                    .elements
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())[(popup.0 - 1) as usize]
                    .displayed = false;
            }
        }
    }

    fn make_handler(
        transcript: &'static str,
        analyzer: Option<Arc<dyn PopupAnalyzer>>,
    ) -> VideoHandler {
        let mut handler = VideoHandler::new()
            .with_transcriber(Arc::new(FixedTranscriber(transcript)))
            .with_analyzer(analyzer);
        handler.poll_interval = 0.0;
        handler.stall_abort_seconds = 90.0;
        handler
    }

    #[test]
    fn can_handle_only_video_questions() {
        let page = video_page(
            vec![VideoState {
                current: 1.0,
                ended: true,
                duration: 60.0,
            }],
            false,
            "",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let handler = VideoHandler::new();
        assert!(handler.can_handle(&HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&page.question)
        )));
        let audio = Question::new(2, "听力", QuestionType::Audio, Some(CoreElementId(1)));
        assert!(!handler.can_handle(&HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&audio)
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
    fn preprocessed_marker_skips_playback_once() {
        let page = video_page(
            vec![VideoState {
                current: 1.0,
                ended: true,
                duration: 60.0,
            }],
            false,
            "",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = make_handler("", None);
        handler.mark_preprocessed_played("", "https://cdn.example.com/lesson1.mp4#t=10", "", None);
        let ctx = HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "about:blank",
            &log,
            Some(&page.question),
        );
        assert_eq!(handler.handle(&ctx).unwrap(), HandleOutcome::Done);
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m == "     视频已在预处理阶段播放完成，跳过重复播放"));
        assert!(
            !page
                .driver
                .call_log()
                .iter()
                .any(|call| call.contains("playbackRate")),
            "预处理后不应再播放"
        );
        assert!(!handler.consume_preprocessed_played(&ctx), "标记只消费一次");
    }

    #[test]
    fn preprocessed_marker_respects_tab_key() {
        let page = video_page(
            vec![VideoState {
                current: 1.0,
                ended: true,
                duration: 60.0,
            }],
            false,
            "",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let handler = make_handler("", None);
        handler.mark_preprocessed_played("", "", "tab-2", Some(page.video));
        handler.set_active_tab("tab-1");
        let ctx = HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "about:blank",
            &log,
            Some(&page.question),
        );
        assert!(!handler.consume_preprocessed_played(&ctx));
        handler.mark_preprocessed_played("", "", "tab-1", None);
        assert!(handler.consume_preprocessed_played(&ctx));
    }

    #[test]
    fn completed_marker_skips_playback() {
        let page = video_page(
            vec![VideoState {
                current: 1.0,
                ended: true,
                duration: 60.0,
            }],
            false,
            "",
        );
        page.driver
            .add_element(".video-completed", FakeElement::new("div", "已完成"));
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = make_handler("", None);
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
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m == "     视频已标记为完成，跳过"));
    }

    #[test]
    fn missing_video_element_fails() {
        let driver = FakeDriver::new();
        let question = Question::new(1, "视频", QuestionType::Video, Some(CoreElementId(1)));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let outcome = make_handler("", None)
            .handle(&HandlerContext::new(
                &driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&question),
            ))
            .unwrap();
        assert_eq!(outcome, HandleOutcome::Failed("未找到视频元素".into()));
    }

    #[test]
    fn plays_until_ended_and_logs_transcript() {
        let page = video_page(
            vec![
                VideoState {
                    current: 0.0,
                    ended: false,
                    duration: 60.0,
                },
                VideoState {
                    current: 20.0,
                    ended: false,
                    duration: 60.0,
                },
                VideoState {
                    current: 60.0,
                    ended: true,
                    duration: 60.0,
                },
            ],
            false,
            "cats sleep a lot",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = make_handler("cats sleep a lot", None);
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
            .any(|m| m == "      【播放】开始播放视频（60 秒，2 倍速）..."));
        assert!(logs.iter().any(|m| m == "       视频播放完成"));
        assert!(logs.iter().any(|m| m == "      视频播放完成"));
        assert!(logs.iter().any(|m| m == "     识别成功: cats sleep a lot"));
        assert_eq!(handler.transcript(), "cats sleep a lot");
        assert_eq!(
            handler.current_video_url(),
            "https://cdn.example.com/lesson1.mp4#t=0"
        );
    }

    #[test]
    fn stalled_playback_fails_like_python() {
        let page = video_page(
            vec![VideoState {
                current: 5.0,
                ended: false,
                duration: 60.0,
            }],
            false,
            "",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let mut handler = make_handler("", None);
        handler.stall_abort_seconds = 0.0;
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
        assert_eq!(outcome, HandleOutcome::Failed("视频未播放完成".into()));
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.contains("视频播放连续停滞超过 90 秒")));
    }

    #[test]
    fn stop_before_or_during_playback_is_skipped() {
        let page = video_page(
            vec![VideoState {
                current: 5.0,
                ended: false,
                duration: 60.0,
            }],
            false,
            "",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        stop.cancel();
        let log = |_: &str| {};
        let outcome = make_handler("", None)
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
    fn popup_is_answered_with_ai_then_submitted_and_not_repeated() {
        let page = video_page(
            vec![
                VideoState {
                    current: 0.0,
                    ended: false,
                    duration: 60.0,
                },
                VideoState {
                    current: 10.0,
                    ended: false,
                    duration: 60.0,
                },
                VideoState {
                    current: 60.0,
                    ended: true,
                    duration: 60.0,
                },
            ],
            true,
            "dogs bark loudly",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = make_handler(
            "dogs bark loudly",
            Some(Arc::new(FixedAnalyzer("The answer is B."))),
        );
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
            .any(|m| m == "      [监视器]  检测到新弹窗题目！"));
        assert!(logs.iter().any(|m| m == "      [监视器]  AI选择: B"));
        assert!(logs.iter().any(|m| m == "      [监视器]  已选择: B"));
        assert!(logs.iter().any(|m| m == "      [监视器]  已提交"));
        let option_b = page.option_b.unwrap();
        let b_clicks = page
            .driver
            .call_log()
            .into_iter()
            .filter(|call| *call == format!("click #{}", option_b.0))
            .count();
        assert_eq!(b_clicks, 1, "同一弹窗只处理一次");
        assert!(page
            .driver
            .call_log()
            .iter()
            .any(|call| *call == format!("click #{}", page.submit.unwrap().0)));
    }

    #[test]
    fn popup_without_transcript_uses_random_choice_and_keyword_fallback() {
        let page = video_page(
            vec![
                VideoState {
                    current: 0.0,
                    ended: false,
                    duration: 60.0,
                },
                VideoState {
                    current: 60.0,
                    ended: true,
                    duration: 60.0,
                },
            ],
            true,
            "",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = make_handler("", None);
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
        assert!(
            logs.iter()
                .any(|m| m.starts_with("      [监视器]  随机选择: ")),
            "{logs:?}"
        );
    }

    #[test]
    fn analyzer_failure_falls_back_to_keyword_match() {
        let page = video_page(
            vec![
                VideoState {
                    current: 0.0,
                    ended: false,
                    duration: 60.0,
                },
                VideoState {
                    current: 60.0,
                    ended: true,
                    duration: 60.0,
                },
            ],
            true,
            "dogs bark loudly",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = make_handler("dogs bark loudly", Some(Arc::new(FailingAnalyzer)));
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
        assert!(
            logs.iter()
                .any(|m| m.starts_with("      [监视器]  AI分析失败: rate limited，使用关键词匹配")),
            "{logs:?}"
        );
        assert!(
            logs.iter()
                .any(|m| m.starts_with("      [监视器]  关键词匹配: B")),
            "{logs:?}"
        );
    }

    #[test]
    fn transcript_callback_failure_is_logged() {
        let page = video_page(
            vec![VideoState {
                current: 60.0,
                ended: true,
                duration: 60.0,
            }],
            false,
            "hello",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = make_handler("hello", None);
        let seen = Arc::new(Mutex::new(String::new()));
        let seen_for_cb = Arc::clone(&seen);
        handler.set_on_transcript(Some(Arc::new(move |transcript: &str| {
            *seen_for_cb.lock().unwrap_or_else(|p| p.into_inner()) = transcript.to_string();
            Err("provider offline".to_string())
        })));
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
        assert_eq!(seen.lock().unwrap().as_str(), "hello");
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m == "      预取答案启动失败: provider offline"));
    }

    #[test]
    fn extracts_popup_answer_letters_like_python() {
        let valid = ["A".to_string(), "B".to_string(), "C".to_string()];
        assert_eq!(
            VideoHandler::extract_popup_answer("b", &valid).as_deref(),
            Some("B")
        );
        assert_eq!(
            VideoHandler::extract_popup_answer(" 答案：C。 ", &valid).as_deref(),
            Some("C")
        );
        assert_eq!(
            VideoHandler::extract_popup_answer("The answer is B.", &valid).as_deref(),
            Some("B")
        );
        assert_eq!(
            VideoHandler::extract_popup_answer("**A**", &valid).as_deref(),
            Some("A")
        );
        assert_eq!(
            VideoHandler::extract_popup_answer("I think the answer is (B)", &valid).as_deref(),
            Some("B")
        );
        assert_eq!(VideoHandler::extract_popup_answer("Z", &valid), None);
        assert_eq!(VideoHandler::extract_popup_answer("", &valid), None);
        assert_eq!(VideoHandler::extract_popup_answer("A", &[]), None);
    }

    #[test]
    fn keyword_match_prefers_transcript_hits_and_prompt_keeps_python_layout() {
        let page = video_page(
            vec![VideoState {
                current: 60.0,
                ended: true,
                duration: 60.0,
            }],
            false,
            "",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let handler = make_handler("cats sleep a lot", None);
        let ctx = HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "about:blank",
            &log,
            Some(&page.question),
        );
        // 触发一次播放以填充转写缓存
        handler.handle(&ctx).unwrap();
        let question = PopupQuestion {
            question: "What do cats do?".to_string(),
            options: vec![
                PopupOption {
                    letter: "A".into(),
                    text: "Dogs bark".into(),
                    element: ElementId::NONE,
                },
                PopupOption {
                    letter: "B".into(),
                    text: "Cats sleep".into(),
                    element: ElementId::NONE,
                },
            ],
        };
        assert_eq!(handler.keyword_match(&ctx, &question), "B");
        let prompt = handler.build_analysis_prompt("cats", "What?", &question.options);
        assert!(prompt.starts_with("【视频内容】\n        cats\n\n        【问题】\n        What?\n\n        【选项】\n        A. Dogs bark\nB. Cats sleep\n\n        【任务】"), "{prompt}");
        assert!(prompt.ends_with("答案："));
        assert_eq!(
            handler.random_select(&PopupQuestion {
                question: String::new(),
                options: Vec::new()
            }),
            "C"
        );
        let random_answer = handler.random_select(&question);
        assert!(
            ["A", "B"].contains(&random_answer.as_str()),
            "random selection returned an option outside the available set: {random_answer:?}"
        );
    }

    #[test]
    fn parses_popup_question_from_fake_dom() {
        let page = video_page(
            vec![VideoState {
                current: 60.0,
                ended: true,
                duration: 60.0,
            }],
            true,
            "",
        );
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let handler = make_handler("", None);
        let ctx = HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "about:blank",
            &log,
            Some(&page.question),
        );
        let popup = handler.find_popup_question(&ctx).expect("应找到弹窗");
        let parsed = handler
            .parse_popup_question(&ctx, popup)
            .expect("应解析出题目");
        assert_eq!(parsed.question, "What is the video about? A. Cats B. Dogs");
        let letters: Vec<&str> = parsed.options.iter().map(|o| o.letter.as_str()).collect();
        assert_eq!(letters, ["A", "B"]);
        assert_eq!(parsed.options[1].text, "Dogs");
        page.hide_popup();
        assert!(handler.find_popup_question(&ctx).is_none());
    }

    #[test]
    fn call_counting_source_is_not_needed_here() {
        let _ = AtomicUsize::new(0).load(Ordering::SeqCst);
    }
}
