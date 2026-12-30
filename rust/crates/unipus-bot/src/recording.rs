//! 普通录音题与朗读题执行器。
//!
//! 使用现有的 WebAudio 麦克风注入脚本和页面录音按钮完成单条录音及词汇跟读。角色扮演
//! 以及新版 ipublish 录音仍由各自专用流程处理，当前遇到时会保留任务并给出说明。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;
use unipus_browser::{
    scripts::{
        ORAL_ALOUD_STATE_JS, RECORD_MIC_BOOTSTRAP_JS, RECORD_MIC_JS, RECORD_ROW_STATE_JS,
        VOCAB_CARD_JS, VOCAB_NEXT_JS,
    },
    Driver, ElementId, ScriptArg,
};
use unipus_core::model::{Question, RecordItem, SpeakingIntent, VideoCue};
use unipus_strategies::{stop::StopToken, tts::SpeechSynthesizer};

const RECORD_LEAD_PAD: f64 = 0.8;
const RECORD_RETRY_PAD: f64 = 1.3;
const RECORD_MAX_SECONDS: f64 = 105.0;
const RECORD_MIN_SCORE: f64 = 60.0;
const RECORD_FINISH_TIMEOUT: Duration = Duration::from_secs(120);
const RECORD_POLL: Duration = Duration::from_millis(250);
const ORAL_ALOUD_TIMEOUT: Duration = Duration::from_secs(420);
const RECORD_AUDIO_DOWNLOAD_ATTEMPTS: usize = 3;
const RECORD_AUDIO_RETRY_DELAYS: [Duration; 2] =
    [Duration::from_millis(400), Duration::from_secs(1)];

const RECORD_BUTTON_SELECTORS: [&str; 6] = [
    ".record-icon.button-record",
    ".button-record",
    ".oral-record-btn",
    ".record-btn",
    ".record-button",
    "[class*='record'][class*='btn']",
];

static RECORD_AUDIO_CACHE: Lazy<Mutex<HashMap<String, Vec<u8>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Deserialize, Default)]
struct RecordRowState {
    #[serde(default)]
    score: Option<f64>,
    #[serde(default)]
    stop: bool,
    #[serde(default)]
    recorded: bool,
    #[serde(default, rename = "htmlLen")]
    html_len: usize,
    #[serde(default)]
    blob: usize,
    #[serde(default)]
    uploaded: usize,
    #[serde(default)]
    replay: String,
}

#[derive(Debug, Deserialize, Default)]
struct OralAloudState {
    #[serde(default)]
    score: String,
    #[serde(default)]
    btn: String,
    #[serde(default)]
    timer: String,
    #[serde(default)]
    recording: bool,
}

#[derive(Debug, Deserialize, Default)]
struct VocabularyCardState {
    #[serde(default)]
    word: String,
    #[serde(default)]
    audio: String,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    index: usize,
    #[serde(default)]
    total: usize,
    #[serde(default, rename = "slideCount")]
    slide_count: usize,
    #[serde(default, rename = "hasButton")]
    has_button: bool,
    #[serde(default)]
    recording: bool,
    #[serde(default)]
    recordings: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
struct RolePlayInfo {
    #[serde(default)]
    lines: Vec<RolePlayLine>,
    #[serde(default)]
    seconds: f64,
}

#[derive(Debug, Deserialize, Default)]
struct RolePlayLine {
    #[serde(default)]
    url: String,
}

#[derive(Debug, Deserialize, Default)]
struct RolePlayState {
    #[serde(default)]
    left: usize,
    #[serde(default)]
    scores: Vec<String>,
    #[serde(default)]
    finished: bool,
}

const ROLE_PLAY_INFO_JS: &str = r#"
const root = arguments[0];
const row = root.querySelector('.role-reply .list-item-review') ||
    root.querySelector('.role-play-quiz .list-item-review');
if (!row) return null;
const fiberKey = Object.keys(row).find(key => key.startsWith('__reactFiber'));
let fiber = fiberKey ? row[fiberKey] : null;
while (fiber && !(fiber.memoizedProps || {}).question) fiber = fiber.return;
const question = fiber && fiber.memoizedProps.question;
const selected = root.querySelector(
    '.role-reply .score:not(.hide), .role-play-quiz .score:not(.hide)');
const role = selected && selected.closest('.list-item-review').querySelector('.role');
if (!question || !role) return null;
const roleName = value => typeof value === 'string' ? value.trim() :
    String(value && (value.name || value.label || value.title) || '').trim();
const selectedRole = (role.textContent || '').replace(/\s+/g, ' ').trim();
const children = question.children || [];
return {
    lines: children.filter(item => roleName(item.role) === selectedRole).map(item => ({
        url: (item.contents || []).find(content => content.type === 1 && content.path)?.path || ''
    })),
    seconds: children.reduce((sum, item) => sum + ((item.config || {}).recordTime || 0) / 1000, 0)
};
"#;

const ROLE_PLAY_PREPARE_AUDIO_JS: &str = r#"
const done = arguments[arguments.length - 1], api = window.__ucRec;
if (!api) { done(false); return; }
(async () => {
    const queue = [];
    for (const b64 of arguments[0]) {
        const bytes = Uint8Array.from(atob(b64), character => character.charCodeAt(0));
        queue.push(await api.ctxOf().decodeAudioData(bytes.buffer));
    }
    api.rolePlayStream = api.stream;
    api.rolePlayQueue = queue;
    api.stream = function () {
        api.buf = api.rolePlayQueue.shift() || null;
        return api.rolePlayStream();
    };
    done(true);
})().catch(() => done(false));
"#;

const ROLE_PLAY_STATE_JS: &str = r#"
const root = arguments[0], api = window.__ucRec;
const rows = [...root.querySelectorAll(
    '.role-reply .list-item-review, .role-play-quiz .list-item-review')];
const scores = [...root.querySelectorAll(
    '.role-reply .score:not(.hide), .role-play-quiz .score:not(.hide)')];
const audio = root.querySelector('.role-reply audio') || root.querySelector('.role-play-quiz audio');
return {
    left: api && api.rolePlayQueue ? api.rolePlayQueue.length : 0,
    scores: scores.map(element => element.textContent.trim()),
    finished: !!(rows.length && rows[rows.length - 1].classList.contains('active') &&
        (!audio || audio.paused || audio.ended))
};
"#;

const ROLE_PLAY_RESET_JS: &str = r#"
const api = window.__ucRec;
if (api && api.rolePlayStream) {
    api.stream = api.rolePlayStream;
    delete api.rolePlayStream;
    delete api.rolePlayQueue;
    api.buf = null;
}
"#;

struct PreparedAudio {
    bytes: Vec<u8>,
    video_cue: Option<VideoCue>,
    item_duration: f64,
}

/// 负责从口语稿或题目原声生成浏览器可录入的音频，并确认平台生成了录音结果。
pub struct RecordingExecutor<'a> {
    driver: &'a dyn Driver,
    tts: Arc<dyn SpeechSynthesizer>,
    min_score: f64,
}

impl<'a> RecordingExecutor<'a> {
    pub fn new(driver: &'a dyn Driver, tts: Arc<dyn SpeechSynthesizer>) -> Self {
        Self {
            driver,
            tts,
            min_score: RECORD_MIN_SCORE,
        }
    }

    /// 使用项目配置中的录音最低分数阈值。
    pub fn with_min_score(mut self, threshold: f64) -> Self {
        if threshold.is_finite() {
            self.min_score = threshold;
        }
        self
    }

    /// 处理普通录音题。`answer` 仅在意图为自主回答时使用。
    pub fn record_question(
        &self,
        question: &Question,
        answer: &str,
        stop: &StopToken,
    ) -> Result<()> {
        if question.record_items.is_empty() {
            bail!("录音题没有找到可处理的录音条目");
        }
        if stop.is_cancelled() {
            bail!("录音题处理已停止");
        }
        if question.record_items.first().is_some_and(|item| item.vocab) {
            return self.record_vocabulary_cards(question, stop);
        }
        if question.record_items.iter().any(|item| item.role_play) {
            return self.record_role_play(question, stop);
        }
        self.dismiss_record_popup();
        self.initialize_microphone(stop)?;
        let fallback = reading_text(question);
        let scripts = speech_chunks(answer, question.record_items.len());
        let fallback_scripts = speech_chunks(&fallback, question.record_items.len());
        let mut failed = Vec::new();
        let mut retry_indices = Vec::new();
        for (index, item) in question.record_items.iter().enumerate() {
            if stop.is_cancelled() {
                bail!("录音题处理已停止");
            }
            let speech = if question.speaking_intent == Some(SpeakingIntent::Answer) {
                scripts.get(index).map(String::as_str).unwrap_or("")
            } else {
                let item_text = item.text.trim();
                if item_text.is_empty() {
                    fallback_scripts
                        .get(index)
                        .map(String::as_str)
                        .unwrap_or("")
                } else {
                    item_text
                }
            };
            match self.record_item(question, index, item, speech, stop) {
                Ok(()) => tracing::info!("第 {} 条录音已确认", index + 1),
                Err(error) => {
                    tracing::warn!("第 {} 条录音失败：{error:#}", index + 1);
                    failed.push(index + 1);
                    if !error.to_string().contains("低于最低要求") {
                        retry_indices.push(index);
                    }
                }
            }
        }
        for index in retry_indices {
            if stop.is_cancelled() {
                bail!("补录时收到停止请求");
            }
            let item = &question.record_items[index];
            let speech = if question.speaking_intent == Some(SpeakingIntent::Answer) {
                scripts.get(index).map(String::as_str).unwrap_or("")
            } else if !item.text.trim().is_empty() {
                item.text.trim()
            } else {
                fallback_scripts
                    .get(index)
                    .map(String::as_str)
                    .unwrap_or("")
            };
            match self.record_item(question, index, item, speech, stop) {
                Ok(()) => failed.retain(|failed_index| *failed_index != index + 1),
                Err(error) => tracing::warn!("第 {} 条补录失败：{error:#}", index + 1),
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            bail!("录音题有 {} 条未确认完成：{:?}", failed.len(), failed)
        }
    }

    /// 处理朗读题。平台评分出现后才将题目视为完成。
    pub fn read_aloud(&self, question: &Question, stop: &StopToken) -> Result<()> {
        if stop.is_cancelled() {
            bail!("朗读题处理已停止");
        }
        let text = reading_text(question);
        if text.trim().is_empty() {
            bail!("朗读题没有读到原文，跳过");
        }
        if !self.tts.enabled() {
            bail!("朗读题需要 TTS，TTS 已关闭，跳过");
        }

        self.initialize_microphone(stop)?;
        let mut state = self.read_oral_aloud_state()?;
        if !state.score.trim().is_empty() {
            tracing::info!("朗读题已有得分 {}，跳过", state.score.trim());
            return Ok(());
        }
        let audio = self.synthesize(&text, RECORD_MAX_SECONDS, 1)?;
        let duration =
            self.inject_audio(&audio, RECORD_LEAD_PAD, RECORD_MAX_SECONDS, None, stop)?;

        if !state.recording && (state.btn.is_empty() || state.btn.eq_ignore_ascii_case("start")) {
            let start = self
                .find_in_question(question, ".p-oral-aloud-button .button-start")?
                .or(self
                    .driver
                    .find_element(".p-oral-aloud-button .button-start")?)
                .ok_or_else(|| anyhow!("找不到朗读题的 start 按钮"))?;
            self.scroll_and_click(start)
                .context("点击朗读题 start 按钮失败")?;
        }

        let deadline = Instant::now() + ORAL_ALOUD_TIMEOUT;
        let mut active_since = None;
        let mut sent_stop = false;
        loop {
            if stop.is_cancelled() {
                bail!("等待朗读题评分时收到停止请求");
            }
            state = self.read_oral_aloud_state().unwrap_or_default();
            if !state.score.trim().is_empty() {
                tracing::info!("朗读题得分 {}", state.score.trim());
                return Ok(());
            }
            let active = timer_has_time(&state.timer);
            if active {
                let since = *active_since.get_or_insert_with(Instant::now);
                if !sent_stop && since.elapsed() >= Duration::from_secs_f64(duration.max(0.0) + 1.0)
                {
                    if let Some(button) = self.find_record_button(question, 0)? {
                        self.driver.execute_script(
                            "arguments[0].click();",
                            &[ScriptArg::Element(button)],
                        )?;
                        sent_stop = true;
                        tracing::info!("朗读录音结束，点击停止");
                    }
                }
            }
            if Instant::now() >= deadline {
                bail!("朗读题等待超时，没有拿到分数");
            }
            if stop.wait(Duration::from_secs(2)) {
                bail!("等待朗读题评分时收到停止请求");
            }
        }
    }

    fn record_role_play(&self, question: &Question, stop: &StopToken) -> Result<()> {
        let root = question
            .element
            .map(ElementId::from)
            .ok_or_else(|| anyhow!("角色扮演题缺少页面元素"))?;
        self.dismiss_record_popup();
        self.initialize_microphone(stop)?;
        let mut started = false;
        let result = self.record_role_play_inner(root, stop, &mut started);
        if result.is_err() && started {
            if let Some(button) = self
                .driver
                .find_element_in(root, ".role-reply .pre-page-btn")
                .ok()
                .flatten()
            {
                let _ = self.scroll_and_click(button);
            }
        }
        let _ = self.driver.execute_script(ROLE_PLAY_RESET_JS, &[]);
        result
    }

    fn record_role_play_inner(
        &self,
        root: ElementId,
        stop: &StopToken,
        started: &mut bool,
    ) -> Result<()> {
        let roles = self
            .driver
            .find_elements_in(root, ".role-list label.label")?;
        if let Some(role) = roles
            .into_iter()
            .find(|element| self.driver.is_displayed(*element).unwrap_or(false))
        {
            self.scroll_and_click(role)
                .context("选择角色扮演角色失败")?;
        }
        let seat_selectors = [
            ".role-reply .record-seat",
            ".role-play-quiz .record-seat",
            ".record-seat",
        ];
        let mut seat = None;
        let ready_deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < ready_deadline {
            if stop.is_cancelled() {
                bail!("等待角色扮演录音按钮时收到停止请求");
            }
            for selector in seat_selectors {
                if let Some(found) = self
                    .driver
                    .find_elements_in(root, selector)?
                    .into_iter()
                    .find(|element| self.driver.is_displayed(*element).unwrap_or(false))
                {
                    seat = Some(found);
                    break;
                }
            }
            if seat.is_some() {
                break;
            }
            if stop.wait(RECORD_POLL) {
                bail!("等待角色扮演录音按钮时收到停止请求");
            }
        }
        let seat = seat.ok_or_else(|| anyhow!("角色扮演录音按钮未出现"))?;
        let info_deadline = Instant::now() + Duration::from_secs(8);
        let info = loop {
            if stop.is_cancelled() {
                bail!("等待角色台词加载时收到停止请求");
            }
            let parsed = self
                .driver
                .execute_script(ROLE_PLAY_INFO_JS, &[ScriptArg::Element(root)])
                .ok()
                .and_then(|value| serde_json::from_value::<RolePlayInfo>(value.into_json()).ok())
                .unwrap_or_default();
            if !parsed.lines.is_empty() {
                break parsed;
            }
            if Instant::now() >= info_deadline {
                bail!("角色台词仍未加载完成，未开始录音");
            }
            if stop.wait(RECORD_POLL) {
                bail!("等待角色台词加载时收到停止请求");
            }
        };
        let mut clips = Vec::with_capacity(info.lines.len());
        for line in info.lines {
            if stop.is_cancelled() {
                bail!("准备角色台词时收到停止请求");
            }
            let url = line.url.split('#').next().unwrap_or("").trim();
            if url.is_empty() {
                bail!("角色台词缺少参考音频");
            }
            clips.push(BASE64.encode(download_record_audio(url)?));
        }
        let prepared = self.driver.execute_async_script(
            ROLE_PLAY_PREPARE_AUDIO_JS,
            &[ScriptArg::Json(json!(clips))],
            Duration::from_secs(60),
        )?;
        if prepared.into_json().as_bool() != Some(true) {
            bail!("角色台词音频初始化失败");
        }

        let icon = self
            .driver
            .find_element_in(seat, ":scope > svg")?
            .or(self.driver.find_element_in(seat, "svg")?);
        self.scroll_and_click(icon.unwrap_or(seat))
            .context("启动角色扮演录音失败")?;
        *started = true;
        let timeout = (info.seconds * 2.0 + 60.0).clamp(90.0, 600.0);
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        loop {
            if stop.is_cancelled() {
                bail!("角色扮演录音未完成");
            }
            let value = self
                .driver
                .execute_script(ROLE_PLAY_STATE_JS, &[ScriptArg::Element(root)])?;
            let state: RolePlayState =
                serde_json::from_value(value.into_json()).context("读取角色扮演评分状态失败")?;
            if state.left == 0
                && state.scores.len() == clips.len()
                && state.scores.iter().all(|score| !score.trim().is_empty())
                && state.finished
            {
                tracing::info!("角色扮演录音完成，得分：{}", state.scores.join(", "));
                *started = false;
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("角色扮演录音未完成");
            }
            if stop.wait(Duration::from_millis(500)) {
                bail!("角色扮演录音未完成");
            }
        }
    }

    fn record_vocabulary_cards(&self, question: &Question, stop: &StopToken) -> Result<()> {
        let root = question
            .element
            .map(ElementId::from)
            .ok_or_else(|| anyhow!("词汇跟读题缺少页面元素"))?;
        let total = question
            .record_items
            .first()
            .and_then(|item| item.vocab_total)
            .filter(|total| *total > 0)
            .or_else(|| {
                self.read_vocabulary_card(root)
                    .ok()
                    .map(|state| state.total)
                    .filter(|total| *total > 0)
            })
            .ok_or_else(|| anyhow!("未读到词汇卡片总数，停止以免遗漏卡片"))?;
        self.initialize_microphone(stop)?;

        let current = self.read_vocabulary_card(root)?;
        if current.index != 1 {
            let reset = self.driver.execute_script(
                VOCAB_NEXT_JS,
                &[ScriptArg::Element(root), ScriptArg::from(true)],
            )?;
            if reset.as_str().unwrap_or_default().is_empty() {
                bail!("无法返回第一张词汇卡片，停止");
            }
        }

        for index in 1..=total {
            if stop.is_cancelled() {
                bail!("词汇跟读时收到停止请求");
            }
            let info = self
                .wait_vocabulary_card(root, index, stop)?
                .ok_or_else(|| anyhow!("第 {index} 张卡片尚未就绪，停止"))?;
            let mut recorded = self.record_vocabulary_card(root, &info, stop).is_ok();
            let latest = if recorded {
                info
            } else {
                if stop.wait(Duration::from_millis(500)) {
                    bail!("词汇跟读重试时收到停止请求");
                }
                let retry_info = self
                    .wait_vocabulary_card(root, index, stop)?
                    .ok_or_else(|| anyhow!("第 {index} 张卡片重试时尚未就绪"))?;
                if retry_info.recording {
                    self.stop_vocabulary_recording(root, stop)?;
                }
                let retry_info = self
                    .wait_vocabulary_card(root, index, stop)?
                    .ok_or_else(|| anyhow!("第 {index} 张卡片停止录音后未就绪"))?;
                recorded = self.record_vocabulary_card(root, &retry_info, stop).is_ok();
                retry_info
            };
            tracing::info!(
                "词汇跟读 [{index}/{total}] {} -> {}",
                latest.word,
                if recorded { "OK" } else { "失败" }
            );
            if !recorded {
                bail!("词汇跟读完成 {}/{total} 张", index.saturating_sub(1));
            }
            if index < total {
                let moved = self.driver.execute_script(
                    VOCAB_NEXT_JS,
                    &[ScriptArg::Element(root), ScriptArg::from(false)],
                )?;
                if moved.as_str().unwrap_or_default().is_empty() {
                    bail!("找不到下一张卡片的切换方式，停止");
                }
            } else if latest.slide_count > total {
                let _ = self.driver.execute_script(
                    VOCAB_NEXT_JS,
                    &[ScriptArg::Element(root), ScriptArg::from(false)],
                );
            }
        }
        tracing::info!("词汇跟读完成 {total}/{total} 张");
        Ok(())
    }

    fn read_vocabulary_card(&self, root: ElementId) -> Result<VocabularyCardState> {
        let value = self
            .driver
            .execute_script(VOCAB_CARD_JS, &[ScriptArg::Element(root)])?;
        serde_json::from_value(value.into_json()).context("解析词汇卡片状态失败")
    }

    fn wait_vocabulary_card(
        &self,
        root: ElementId,
        index: usize,
        stop: &StopToken,
    ) -> Result<Option<VocabularyCardState>> {
        for _ in 0..24 {
            if stop.is_cancelled() {
                return Ok(None);
            }
            if let Ok(info) = self.read_vocabulary_card(root) {
                if info.index == index
                    && !info.word.trim().is_empty()
                    && info.has_button
                    && self.find_vocabulary_button(root)?.is_some()
                {
                    return Ok(Some(info));
                }
            }
            if stop.wait(RECORD_POLL) {
                return Ok(None);
            }
        }
        Ok(None)
    }

    fn find_vocabulary_button(&self, root: ElementId) -> Result<Option<ElementId>> {
        let slide = self.driver.find_element_in(root, ".swiper-slide-active")?;
        match slide {
            Some(slide) => Ok(self.find_record_buttons(Some(slide))?.first().copied()),
            None => Ok(None),
        }
    }

    fn record_vocabulary_card(
        &self,
        root: ElementId,
        info: &VocabularyCardState,
        stop: &StopToken,
    ) -> Result<()> {
        if stop.is_cancelled() {
            bail!("词汇跟读已停止");
        }
        let raw_url = info.audio.split('#').next().unwrap_or("").trim();
        let bytes = if raw_url.is_empty() {
            self.tts
                .synthesize(&info.word, 0.0)
                .map_err(|error| anyhow!("{}：TTS 生成失败：{error}", info.word))?
                .1
        } else {
            download_record_audio(raw_url)
                .with_context(|| format!("{}：原声下载失败", info.word))?
        };
        if bytes.is_empty() {
            bail!("{}：音频为空", info.word);
        }
        let audio = PreparedAudio {
            bytes,
            video_cue: None,
            item_duration: if info.duration > 0.0 {
                info.duration
            } else {
                1.2
            },
        };
        let duration = self.inject_audio(&audio, RECORD_LEAD_PAD, 0.0, None, stop)?;
        let baseline = self.read_vocabulary_card(root)?;
        if baseline.index != info.index || baseline.word != info.word {
            bail!("词汇卡片已切换，取消当前录音");
        }
        let button = self
            .find_vocabulary_button(root)?
            .ok_or_else(|| anyhow!("{}：没找到录音按钮", info.word))?;
        self.scroll_and_click(button)
            .with_context(|| format!("{}：点击录音失败", info.word))?;
        let interrupted = stop.wait(Duration::from_secs_f64(duration.max(0.0) + 0.8));
        let button = self
            .find_vocabulary_button(root)?
            .ok_or_else(|| anyhow!("{}：停止按钮已消失", info.word))?;
        self.scroll_and_click(button)
            .with_context(|| format!("{}：点击停止失败", info.word))?;
        if interrupted || stop.is_cancelled() {
            bail!("词汇跟读已停止");
        }
        self.wait_vocabulary_upload(root, &baseline, Duration::from_secs(30), stop)
            .with_context(|| format!("{}：未确认本次录音上传完成", info.word))
    }

    fn wait_vocabulary_upload(
        &self,
        root: ElementId,
        baseline: &VocabularyCardState,
        timeout: Duration,
        stop: &StopToken,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if stop.is_cancelled() {
                bail!("等待词汇录音上传时收到停止请求");
            }
            let info = self.read_vocabulary_card(root)?;
            if info.index != baseline.index || info.word != baseline.word {
                bail!("词汇卡片已切换，无法确认录音上传");
            }
            let uploaded = info.recordings.iter().any(|url| {
                (url.starts_with("http://") || url.starts_with("https://"))
                    && !baseline.recordings.contains(url)
            });
            if uploaded && !info.recording {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("等待词汇录音上传超时");
            }
            if stop.wait(RECORD_POLL) {
                bail!("等待词汇录音上传时收到停止请求");
            }
        }
    }

    fn stop_vocabulary_recording(&self, root: ElementId, stop: &StopToken) -> Result<()> {
        if let Some(button) = self.find_vocabulary_button(root)? {
            self.scroll_and_click(button)?;
        }
        for _ in 0..12 {
            if stop.wait(RECORD_POLL) {
                bail!("停止词汇跟读时收到停止请求");
            }
            if !self.read_vocabulary_card(root)?.recording {
                return Ok(());
            }
        }
        bail!("词汇录音停止确认超时")
    }

    fn record_item(
        &self,
        question: &Question,
        index: usize,
        item: &RecordItem,
        speech: &str,
        stop: &StopToken,
    ) -> Result<()> {
        let baseline = self.read_record_row(question, index)?;
        if baseline.recorded && baseline.score.map_or(true, |score| score >= self.min_score) {
            tracing::info!("第 {} 条已存在录音，跳过重复录制", index + 1);
            return Ok(());
        }
        let audio = self.prepare_item_audio(question, item, speech, index)?;
        let mut last_error = None;
        let attempts = if item.timed_start { 1 } else { 2 };
        for attempt in 0..attempts {
            if stop.is_cancelled() {
                bail!("录音题处理已停止");
            }
            let pad = if attempt == 0 {
                RECORD_LEAD_PAD
            } else {
                RECORD_RETRY_PAD
            };
            let max_duration = if question.speaking_intent == Some(SpeakingIntent::Answer) {
                question
                    .recording_limit_seconds
                    .map(|limit| (limit - pad - 1.0).clamp(1.0, RECORD_MAX_SECONDS))
                    .unwrap_or(RECORD_MAX_SECONDS)
            } else {
                RECORD_MAX_SECONDS
            };
            let attempt_result = (|| {
                let duration =
                    self.inject_audio(&audio, pad, max_duration, audio.video_cue, stop)?;
                let before = self.read_record_row(question, index)?;
                if item.timed_start {
                    self.record_timed_item(question, index, duration, &before, stop)?;
                    return self.read_record_row(question, index);
                }
                self.record_button_cycle(question, index, duration, &before, stop)?;
                self.wait_record_finish(question, index, &before, duration, stop)
            })();
            match attempt_result {
                Ok(state) if state.score.map_or(true, |score| score >= self.min_score) => {
                    return Ok(())
                }
                Ok(state) => {
                    last_error = Some(anyhow!(
                        "第 {} 条录音得分 {:.1}，低于最低要求 {:.1}",
                        index + 1,
                        state.score.unwrap_or_default(),
                        self.min_score
                    ));
                }
                Err(error) => {
                    if stop.is_cancelled() || item.timed_start {
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow!("录音题未确认完成")))
    }

    fn prepare_item_audio(
        &self,
        question: &Question,
        item: &RecordItem,
        speech: &str,
        index: usize,
    ) -> Result<PreparedAudio> {
        if question.speaking_intent != Some(SpeakingIntent::Answer) && !item.url.trim().is_empty() {
            let bytes = download_record_audio(item.url.trim())
                .with_context(|| format!("第 {} 条参考音频下载失败", index + 1))?;
            return Ok(PreparedAudio {
                bytes,
                video_cue: item.video_cue,
                item_duration: item.duration.unwrap_or(0.0),
            });
        }
        let text = if speech.trim().is_empty() {
            item.text.trim()
        } else {
            speech.trim()
        };
        if text.is_empty() {
            bail!("第 {} 条没有可朗读的稿件", index + 1);
        }
        let (format, bytes) = self
            .tts
            .synthesize(text, RECORD_MAX_SECONDS)
            .map_err(|error| anyhow!("第 {} 条 TTS 合成失败：{error}", index + 1))?;
        if bytes.is_empty() {
            bail!("第 {} 条 TTS 返回空音频", index + 1);
        }
        tracing::info!(
            "第 {} 条：TTS 生成 {} 音频 {} 字节",
            index + 1,
            format,
            bytes.len()
        );
        Ok(PreparedAudio {
            bytes,
            video_cue: item.video_cue,
            item_duration: item.duration.unwrap_or(0.0),
        })
    }

    fn initialize_microphone(&self, stop: &StopToken) -> Result<()> {
        self.driver
            .execute_script(RECORD_MIC_BOOTSTRAP_JS, &[])
            .context("录音注入初始化失败")?;
        let _ = self.inject_audio(
            &PreparedAudio {
                bytes: Vec::new(),
                video_cue: None,
                item_duration: 0.0,
            },
            RECORD_LEAD_PAD,
            0.0,
            None,
            stop,
        )?;
        Ok(())
    }

    fn dismiss_record_popup(&self) {
        let _ = self.driver.execute_script(
            r#"
                const selectors = ['.system-info-cloud-ok-button', '.know-box .iKnow',
                    '.ant-modal-close', '.ant-modal-confirm-btns .ant-btn-primary'];
                for (const selector of selectors) {
                    const button = document.querySelector(selector);
                    if (button) button.click();
                }
            "#,
            &[],
        );
        std::thread::sleep(Duration::from_millis(400));
    }

    fn synthesize(&self, text: &str, max_seconds: f64, index: usize) -> Result<PreparedAudio> {
        let (format, bytes) = self
            .tts
            .synthesize(text, max_seconds)
            .map_err(|error| anyhow!("第 {index} 条 TTS 合成失败：{error}"))?;
        if bytes.is_empty() {
            bail!("第 {index} 条 TTS 返回空音频");
        }
        tracing::info!("朗读题 TTS 生成 {} 音频 {} 字节", format, bytes.len());
        Ok(PreparedAudio {
            bytes,
            video_cue: None,
            item_duration: 0.0,
        })
    }

    fn inject_audio(
        &self,
        audio: &PreparedAudio,
        pad: f64,
        max_duration: f64,
        cue: Option<VideoCue>,
        stop: &StopToken,
    ) -> Result<f64> {
        if stop.is_cancelled() {
            bail!("音频注入已停止");
        }
        let payload = BASE64.encode(&audio.bytes);
        let mut args = vec![
            ScriptArg::from(payload),
            ScriptArg::Json(json!(pad)),
            ScriptArg::Json(json!(max_duration)),
        ];
        if let Some(cue) = cue {
            args.push(ScriptArg::Json(json!({"start": cue.start, "end": cue.end})));
        }
        let value = self
            .driver
            .execute_async_script(RECORD_MIC_JS, &args, Duration::from_secs(20))
            .context("录音音频注入脚本失败")?;
        let response = value.into_json();
        if response["ok"].as_bool() != Some(true) {
            bail!(
                "录音音频注入失败：{}",
                response["err"].as_str().unwrap_or("未知错误")
            );
        }
        Ok(response["dur"]
            .as_f64()
            .filter(|duration| *duration > 0.0)
            .unwrap_or(audio.item_duration + pad))
    }

    fn record_button_cycle(
        &self,
        question: &Question,
        index: usize,
        duration: f64,
        baseline: &RecordRowState,
        stop: &StopToken,
    ) -> Result<()> {
        let start = self
            .find_record_button(question, index)?
            .ok_or_else(|| anyhow!("第 {} 条录音按钮已消失", index + 1))?;
        self.scroll_and_click(start)
            .with_context(|| format!("第 {} 条点击录音失败", index + 1))?;
        if stop.wait(Duration::from_secs_f64(duration.max(0.0) + 1.0)) {
            bail!("录音播放期间收到停止请求");
        }
        let current = self.read_record_row(question, index)?;
        if !current.stop && row_recorded(&current, baseline) {
            return Ok(());
        }
        let end = self
            .find_record_button(question, index)?
            .ok_or_else(|| anyhow!("第 {} 条停止按钮已消失", index + 1))?;
        self.scroll_and_click(end)
            .with_context(|| format!("第 {} 条点击停止失败", index + 1))
    }

    fn record_timed_item(
        &self,
        question: &Question,
        index: usize,
        duration: f64,
        baseline: &RecordRowState,
        stop: &StopToken,
    ) -> Result<()> {
        let root = question
            .element
            .map(ElementId::from)
            .ok_or_else(|| anyhow!("限时口语题缺少页面元素"))?;
        let start = self
            .driver
            .find_element_in(root, ".p-oral-personal-state-flow-wrapper .button-start")?
            .ok_or_else(|| anyhow!("找不到限时口语 start 按钮"))?;
        let state = self.read_record_row(question, index)?;
        if !state.stop {
            self.scroll_and_click(start)
                .context("点击限时口语 start 按钮失败")?;
        }
        let limit = question.recording_limit_seconds.unwrap_or(90.0);
        let deadline = Instant::now() + Duration::from_secs_f64(limit.clamp(30.0, 120.0) + 15.0);
        loop {
            if stop.is_cancelled() {
                bail!("限时口语处理已停止");
            }
            let current = self.read_record_row(question, index)?;
            if current.stop {
                break;
            }
            if Instant::now() >= deadline {
                bail!("等待限时口语进入录音状态超时");
            }
            if stop.wait(RECORD_POLL) {
                bail!("限时口语处理已停止");
            }
        }
        if stop.wait(Duration::from_secs_f64(duration.max(0.0) + 0.5)) {
            bail!("限时口语音频播放期间收到停止请求");
        }
        let current = self.read_record_row(question, index)?;
        if current.stop {
            let button = self
                .find_record_button(question, index)?
                .ok_or_else(|| anyhow!("限时口语停止按钮未找到"))?;
            self.scroll_and_click(button)
                .context("限时口语停止录音失败")?;
        }
        let state = self.wait_record_finish(question, index, baseline, duration, stop)?;
        if state.score.is_some_and(|score| score < self.min_score) {
            bail!(
                "限时口语得分 {:.1}，低于最低要求 {:.1}",
                state.score.unwrap_or_default(),
                self.min_score
            );
        }
        Ok(())
    }

    fn wait_record_finish(
        &self,
        question: &Question,
        index: usize,
        baseline: &RecordRowState,
        duration: f64,
        stop: &StopToken,
    ) -> Result<RecordRowState> {
        let timeout =
            Duration::from_secs_f64((duration * 1.2).clamp(30.0, 120.0)).min(RECORD_FINISH_TIMEOUT);
        let deadline = Instant::now() + timeout;
        loop {
            if stop.is_cancelled() {
                bail!("等待录音结果时收到停止请求");
            }
            let state = self.read_record_row(question, index)?;
            if row_recorded(&state, baseline) {
                return Ok(state);
            }
            if Instant::now() >= deadline {
                bail!("第 {} 条没有拿到录制结果", index + 1);
            }
            if stop.wait(RECORD_POLL) {
                bail!("等待录音结果时收到停止请求");
            }
        }
    }

    fn read_record_row(&self, question: &Question, index: usize) -> Result<RecordRowState> {
        let root = question
            .element
            .map(ElementId::from)
            .ok_or_else(|| anyhow!("录音题缺少页面元素"))?;
        let selectors = RECORD_BUTTON_SELECTORS.to_vec();
        let value = self.driver.execute_script(
            RECORD_ROW_STATE_JS,
            &[
                ScriptArg::Element(root),
                ScriptArg::Json(json!(index)),
                ScriptArg::Json(json!(selectors)),
            ],
        )?;
        serde_json::from_value(value.into_json()).context("解析录音行状态失败")
    }

    fn read_oral_aloud_state(&self) -> Result<OralAloudState> {
        let value = self.driver.execute_script(ORAL_ALOUD_STATE_JS, &[])?;
        serde_json::from_value(value.into_json()).context("解析朗读题状态失败")
    }

    fn find_record_button(&self, question: &Question, index: usize) -> Result<Option<ElementId>> {
        let root = question.element.map(ElementId::from);
        let buttons = self.find_record_buttons(root)?;
        if buttons.len() == question.record_items.len() {
            return Ok(buttons.get(index).copied());
        }
        if let Some(row_index) = question
            .record_items
            .get(index)
            .and_then(|item| item.row_index)
        {
            for selector in [
                ".oral-study-sentence",
                ".question-video-dub-pc .question-common-abs-reply > .item",
            ] {
                let rows = self.driver.find_elements(selector)?;
                if let Some(row) = rows.get(row_index).copied() {
                    if let Some(button) = self.find_record_buttons(Some(row))?.first().copied() {
                        return Ok(Some(button));
                    }
                }
            }
        }
        Ok(buttons.get(index).copied())
    }

    fn find_record_buttons(&self, root: Option<ElementId>) -> Result<Vec<ElementId>> {
        for selector in RECORD_BUTTON_SELECTORS {
            let buttons = match root {
                Some(root) => self.driver.find_elements_in(root, selector)?,
                None => self.driver.find_elements(selector)?,
            };
            if !buttons.is_empty() {
                return Ok(buttons);
            }
        }
        Ok(Vec::new())
    }

    fn find_in_question(&self, question: &Question, selector: &str) -> Result<Option<ElementId>> {
        match question.element.map(ElementId::from) {
            Some(root) => Ok(self.driver.find_element_in(root, selector)?),
            None => Ok(None),
        }
    }

    fn scroll_and_click(&self, element: ElementId) -> Result<()> {
        self.driver.execute_script(
            "arguments[0].scrollIntoView({block: 'center'});",
            &[ScriptArg::Element(element)],
        )?;
        std::thread::sleep(Duration::from_millis(300));
        Ok(self.driver.click(element)?)
    }
}

fn row_recorded(state: &RecordRowState, baseline: &RecordRowState) -> bool {
    if state.score.is_some() && state.score != baseline.score {
        return true;
    }
    if !state.replay.is_empty() && state.replay != baseline.replay {
        return true;
    }
    state.recorded
        && (state.blob > baseline.blob
            || state.uploaded > baseline.uploaded
            || baseline.html_len == 0)
}

fn reading_text(question: &Question) -> String {
    let joined = question
        .record_items
        .iter()
        .map(|item| item.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !joined.is_empty() {
        return joined.chars().take(600).collect();
    }
    let english = question
        .text
        .lines()
        .map(str::trim)
        .filter(|line| line.chars().filter(|c| c.is_ascii_alphabetic()).count() >= 3)
        .filter(|line| !line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
        .collect::<Vec<_>>()
        .join(" ");
    english.chars().take(600).collect()
}

fn speech_chunks(text: &str, count: usize) -> Vec<String> {
    if count == 0 {
        return Vec::new();
    }
    let chars = text.char_indices().collect::<Vec<_>>();
    let mut sentences = Vec::new();
    let mut start = 0;
    for (index, (byte_index, character)) in chars.iter().copied().enumerate() {
        if !matches!(character, '.' | '!' | '?')
            || !chars
                .get(index + 1)
                .is_some_and(|(_, next)| next.is_whitespace())
        {
            continue;
        }
        let end = byte_index + character.len_utf8();
        if let Some(sentence) = text
            .get(start..end)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sentences.push(sentence);
        }
        start = chars
            .get(index + 1..)
            .and_then(|tail| tail.iter().find(|(_, next)| !next.is_whitespace()))
            .map(|(byte, _)| *byte)
            .unwrap_or(text.len());
    }
    if let Some(sentence) = text.get(start..).map(str::trim).filter(|s| !s.is_empty()) {
        sentences.push(sentence);
    }
    if sentences.len() <= 1 {
        return vec![text.trim().to_owned(); count];
    }
    let per_chunk = sentences.len().div_ceil(count).max(1);
    let mut chunks = sentences
        .chunks(per_chunk)
        .map(|chunk| chunk.join(" "))
        .collect::<Vec<_>>();
    chunks.resize(count, String::new());
    chunks.truncate(count);
    chunks
}

fn timer_has_time(timer: &str) -> bool {
    let Some((minutes, seconds)) = timer.trim().rsplit_once(':') else {
        return false;
    };
    minutes.parse::<u32>().is_ok_and(|minutes| minutes > 0)
        || seconds.parse::<u32>().is_ok_and(|seconds| seconds > 0)
}

fn normalize_record_audio_url(url: &str) -> String {
    let url = url.trim();
    if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_owned()
    }
}

fn download_record_audio(raw_url: &str) -> Result<Vec<u8>> {
    let url = normalize_record_audio_url(raw_url);
    if url.is_empty() {
        bail!("录音素材地址为空");
    }
    if let Some(cached) = RECORD_AUDIO_CACHE.lock().get(&url).cloned() {
        return Ok(cached);
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .context("创建录音素材 HTTP 客户端失败")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("创建录音素材下载运行时失败")?;
    let bytes = runtime.block_on(async {
        for attempt in 0..RECORD_AUDIO_DOWNLOAD_ATTEMPTS {
            match download_record_audio_once(&client, &url).await {
                Ok(bytes) => return Ok(bytes),
                Err(error)
                    if attempt + 1 < RECORD_AUDIO_DOWNLOAD_ATTEMPTS
                        && is_retryable_record_audio_error(&error) =>
                {
                    let delay =
                        RECORD_AUDIO_RETRY_DELAYS[attempt.min(RECORD_AUDIO_RETRY_DELAYS.len() - 1)];
                    tracing::warn!(
                        attempt = attempt + 1,
                        max_attempts = RECORD_AUDIO_DOWNLOAD_ATTEMPTS,
                        error = %error,
                        "参考音频连接暂时失败，准备重试"
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("audio download loop returns on success or final failure")
    })?;
    let mut cache = RECORD_AUDIO_CACHE.lock();
    if cache.len() >= 64 {
        cache.clear();
    }
    cache.insert(url, bytes.clone());
    Ok(bytes)
}

async fn download_record_audio_once(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .header(
            reqwest::header::USER_AGENT,
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36",
        )
        .header(reqwest::header::REFERER, "https://ucontent.unipus.cn/")
        .send()
        .await?
        .error_for_status()?;
    if response
        .content_length()
        .is_some_and(|length| length > 32 * 1024 * 1024)
    {
        bail!("录音素材超过 32 MiB");
    }
    let bytes = response.bytes().await?.to_vec();
    if bytes.is_empty() {
        bail!("录音素材为空");
    }
    if bytes.len() > 32 * 1024 * 1024 {
        bail!("录音素材超过 32 MiB");
    }
    Ok(bytes)
}

fn is_retryable_record_audio_error(error: &anyhow::Error) -> bool {
    error.downcast_ref::<reqwest::Error>().is_some_and(|error| {
        error.is_connect()
            || error.is_timeout()
            || error.is_body()
            || error.status().is_some_and(|status| {
                status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429)
            })
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use unipus_browser::{FakeDriver, FakeElement, ScriptValue};
    use unipus_core::model::QuestionType;
    use unipus_strategies::tts::SpeechSynthesizer;

    use super::*;

    struct TestSpeech;

    impl SpeechSynthesizer for TestSpeech {
        fn enabled(&self) -> bool {
            true
        }

        fn synthesize(
            &self,
            _text: &str,
            _max_seconds: f64,
        ) -> std::result::Result<(String, Vec<u8>), String> {
            Ok(("mp3".into(), vec![1, 2, 3]))
        }

        fn last_error(&self) -> Option<String> {
            None
        }
    }

    #[test]
    fn reading_text_prefers_parsed_record_items() {
        let mut question = Question::new(
            1,
            "Read the text.\n这是中文提示。",
            unipus_core::model::QuestionType::Record,
            None,
        );
        question.record_items = vec![RecordItem {
            text: "First sentence.".into(),
            ..Default::default()
        }];
        assert_eq!(reading_text(&question), "First sentence.");
    }

    #[test]
    fn speech_chunks_keep_sentences_in_order_and_fill_all_rows() {
        assert_eq!(
            speech_chunks("First. Second! Third?", 2),
            ["First. Second!", "Third?"]
        );
        assert_eq!(speech_chunks("One sentence.", 3), ["One sentence."; 3]);
    }

    #[test]
    fn row_recorded_requires_a_new_platform_artifact() {
        let baseline = RecordRowState {
            recorded: true,
            blob: 1,
            html_len: 100,
            ..Default::default()
        };
        assert!(!row_recorded(&baseline, &baseline));
        assert!(row_recorded(
            &RecordRowState {
                recorded: true,
                blob: 2,
                html_len: 100,
                ..Default::default()
            },
            &baseline
        ));
    }

    #[test]
    fn timer_parser_distinguishes_zero_from_active_countdown() {
        assert!(!timer_has_time("00:00"));
        assert!(timer_has_time("01:00"));
        assert!(timer_has_time("00:05"));
        assert!(!timer_has_time("unknown"));
    }

    #[test]
    fn records_an_audio_item_and_waits_for_new_platform_media() {
        let state_calls = Arc::new(AtomicUsize::new(0));
        let state_counter = Arc::clone(&state_calls);
        let mut driver = FakeDriver::new();
        let root = driver.add_element(".record-question", FakeElement::new("div", "Read aloud"));
        driver.add_child(
            root,
            ".record-icon.button-record",
            FakeElement::new("button", "Record"),
        );
        driver.on_script(move |script, _args| {
            if script == RECORD_MIC_BOOTSTRAP_JS
                || script.starts_with("arguments[0].scrollIntoView")
                || script.contains("system-info-cloud-ok-button")
            {
                return Ok(ScriptValue::Null);
            }
            assert_eq!(script, RECORD_ROW_STATE_JS);
            let call = state_counter.fetch_add(1, Ordering::SeqCst);
            let state = match call {
                2 => json!({"stop": true, "recorded": false, "htmlLen": 100}),
                3 => json!({"stop": false, "recorded": true, "blob": 1, "htmlLen": 140}),
                _ => json!({"stop": false, "recorded": false, "htmlLen": 100}),
            };
            Ok(ScriptValue::Json(state))
        });
        driver.on_async_script(|script, _args| {
            assert_eq!(script, RECORD_MIC_JS);
            Ok(ScriptValue::Json(json!({"ok": true, "dur": 0.0001})))
        });

        let mut question = Question::new(
            1,
            "Read this sentence.",
            QuestionType::Record,
            Some(root.into()),
        );
        question.speaking_intent = Some(SpeakingIntent::Read);
        question.record_items.push(RecordItem {
            text: "Read this sentence.".into(),
            ..Default::default()
        });
        let executor = RecordingExecutor::new(&driver, Arc::new(TestSpeech));

        executor
            .record_question(&question, "", &StopToken::new())
            .unwrap();

        assert_eq!(state_calls.load(Ordering::SeqCst), 4);
        assert_eq!(
            driver
                .call_log()
                .iter()
                .filter(|line| line.starts_with("click #"))
                .count(),
            2
        );
    }

    #[test]
    fn vocabulary_read_aloud_records_each_card_and_waits_for_upload() {
        let card_index = Arc::new(AtomicUsize::new(1));
        let current_card = Arc::clone(&card_index);
        let card_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&card_calls);
        let mut driver = FakeDriver::new();
        let root = driver.add_element(
            ".vocabulary-wrapper",
            FakeElement::new("div", "Vocabulary read aloud"),
        );
        let slide = driver.add_child(
            root,
            ".swiper-slide-active",
            FakeElement::new("div", "Card"),
        );
        driver.add_child(
            slide,
            ".record-icon.button-record",
            FakeElement::new("button", "Record"),
        );
        driver.on_script(move |script, _args| {
            if script == RECORD_MIC_BOOTSTRAP_JS
                || script.starts_with("arguments[0].scrollIntoView")
                || script.contains("system-info-cloud-ok-button")
                || script.contains("system-info-cloud-ok-button")
            {
                return Ok(ScriptValue::Null);
            }
            if script == VOCAB_CARD_JS {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                let index = current_card.load(Ordering::SeqCst);
                let uploaded = (index == 1 && call >= 3) || (index == 2 && call >= 6);
                return Ok(ScriptValue::Json(json!({
                    "word": if index == 1 { "hello" } else { "world" },
                    "audio": "",
                    "duration": 0.0,
                    "index": index,
                    "total": 2,
                    "slideCount": 2,
                    "hasButton": true,
                    "recording": false,
                    "recordings": if uploaded { vec![format!("https://audio.test/{index}.mp3")] } else { vec![] }
                })));
            }
            if script == VOCAB_NEXT_JS {
                let reset = matches!(
                    _args.get(1),
                    Some(ScriptArg::Json(value)) if value.as_bool() == Some(true)
                );
                if !reset {
                    current_card.store(2, Ordering::SeqCst);
                }
                return Ok(ScriptValue::Json(json!("button")));
            }
            panic!("unexpected script: {script}");
        });
        driver.on_async_script(|script, _args| {
            assert_eq!(script, RECORD_MIC_JS);
            Ok(ScriptValue::Json(json!({"ok": true, "dur": 0.0001})))
        });

        let mut question = Question::new(1, "Vocabulary", QuestionType::Record, Some(root.into()));
        question.record_items.push(RecordItem {
            text: "hello".into(),
            vocab: true,
            vocab_total: Some(2),
            ..Default::default()
        });
        let executor = RecordingExecutor::new(&driver, Arc::new(TestSpeech));

        executor
            .record_question(&question, "", &StopToken::new())
            .unwrap();

        assert_eq!(card_index.load(Ordering::SeqCst), 2);
        assert_eq!(
            driver
                .call_log()
                .iter()
                .filter(|line| line.starts_with("click #"))
                .count(),
            4
        );
    }

    #[test]
    fn low_recording_scores_are_retried_and_remain_incomplete() {
        let state_calls = Arc::new(AtomicUsize::new(0));
        let state_counter = Arc::clone(&state_calls);
        let mut driver = FakeDriver::new();
        let root = driver.add_element(".record-question", FakeElement::new("div", "Read aloud"));
        driver.add_child(
            root,
            ".record-icon.button-record",
            FakeElement::new("button", "Record"),
        );
        driver.on_script(move |script, _args| {
            if script == RECORD_MIC_BOOTSTRAP_JS
                || script.starts_with("arguments[0].scrollIntoView")
                || script.contains("system-info-cloud-ok-button")
            {
                return Ok(ScriptValue::Null);
            }
            assert_eq!(script, RECORD_ROW_STATE_JS);
            let call = state_counter.fetch_add(1, Ordering::SeqCst);
            let state = match call {
                3 => json!({"score": 45, "recorded": true, "blob": 1, "htmlLen": 100}),
                4 | 5 => json!({"score": 45, "recorded": true, "blob": 1, "htmlLen": 100}),
                6 => json!({"score": 52, "recorded": true, "blob": 2, "htmlLen": 130}),
                _ => json!({"recorded": false, "htmlLen": 100}),
            };
            Ok(ScriptValue::Json(state))
        });
        driver.on_async_script(|script, _args| {
            assert_eq!(script, RECORD_MIC_JS);
            Ok(ScriptValue::Json(json!({"ok": true, "dur": 0.0001})))
        });
        let mut question = Question::new(
            1,
            "Read this sentence.",
            QuestionType::Record,
            Some(root.into()),
        );
        question.speaking_intent = Some(SpeakingIntent::Read);
        question.record_items.push(RecordItem {
            text: "Read this sentence.".into(),
            ..Default::default()
        });
        let executor = RecordingExecutor::new(&driver, Arc::new(TestSpeech)).with_min_score(60.0);

        let error = executor
            .record_question(&question, "", &StopToken::new())
            .unwrap_err();

        assert!(error.to_string().contains("未确认完成"), "{error:#}");
        assert_eq!(state_calls.load(Ordering::SeqCst), 7);
        assert_eq!(
            driver
                .call_log()
                .iter()
                .filter(|line| line.starts_with("click #"))
                .count(),
            4
        );
    }

    #[test]
    fn protocol_relative_recording_urls_use_https() {
        assert_eq!(
            normalize_record_audio_url("  //media.example.test/line.mp3#track  "),
            "https://media.example.test/line.mp3#track"
        );
        assert_eq!(
            normalize_record_audio_url("http://media.example.test/line.mp3"),
            "http://media.example.test/line.mp3"
        );
    }

    #[test]
    fn download_record_audio_retries_transient_http_failures() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for (status, body) in [("503 Service Unavailable", ""), ("200 OK", "mp3")] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
        });

        let bytes = download_record_audio(&format!("http://{address}/line.mp3")).unwrap();
        server.join().unwrap();
        assert_eq!(bytes, b"mp3");
    }

    #[test]
    fn role_play_cleans_up_audio_queue_after_platform_scoring() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nmp3")
                .unwrap();
        });

        let mut driver = FakeDriver::new();
        let root = driver.add_element(".role-play-wrapper", FakeElement::new("div", "Role play"));
        driver.add_child(
            root,
            ".role-list label.label",
            FakeElement::new("label", "Student A"),
        );
        let seat = driver.add_child(root, ".record-seat", FakeElement::new("button", "Record"));
        driver.add_child(seat, ":scope > svg", FakeElement::new("svg", ""));
        driver.on_script(move |script, _args| {
            if script == RECORD_MIC_BOOTSTRAP_JS
                || script.starts_with("arguments[0].scrollIntoView")
                || script.contains("system-info-cloud-ok-button")
                || script == ROLE_PLAY_RESET_JS
            {
                return Ok(ScriptValue::Null);
            }
            if script == ROLE_PLAY_INFO_JS {
                return Ok(ScriptValue::Json(json!({
                    "lines": [{"url": format!("http://{address}/line.mp3")}],
                    "seconds": 1.0
                })));
            }
            if script == ROLE_PLAY_STATE_JS {
                return Ok(ScriptValue::Json(json!({
                    "left": 0,
                    "scores": ["92"],
                    "finished": true
                })));
            }
            panic!("unexpected script: {script}");
        });
        driver.on_async_script(|script, _args| {
            if script == RECORD_MIC_JS {
                return Ok(ScriptValue::Json(json!({"ok": true, "dur": 0.01})));
            }
            assert_eq!(script, ROLE_PLAY_PREPARE_AUDIO_JS);
            Ok(ScriptValue::Json(json!(true)))
        });

        let mut question = Question::new(1, "Role play", QuestionType::Record, Some(root.into()));
        question.record_items.push(RecordItem {
            role_play: true,
            ..Default::default()
        });
        let executor = RecordingExecutor::new(&driver, Arc::new(TestSpeech));

        executor
            .record_question(&question, "", &StopToken::new())
            .unwrap();
        server.join().unwrap();

        assert!(driver
            .call_log()
            .iter()
            .any(|call| call == &format!("script {ROLE_PLAY_RESET_JS}")));
    }
}
