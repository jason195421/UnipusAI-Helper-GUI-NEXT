//! 当前课程题目页的解析、作答与提交编排。
//!
//! 这是从 AISolver 迁移的可运行纵向切片。浏览器与答题器均可注入，便于离线验证。
//! 课程目录批处理、My Voice 附件上传、普通录音题链路和常见新版 ipublish 题组已接入。

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::speech::OpenAiCompatibleTranscriber;
use anyhow::{anyhow, bail, Context, Result};
use unipus_browser::{Driver, DriverError, ElementId, FailureKind, ScriptArg};
use unipus_core::config::{Config, SkipRecordMode};
use unipus_core::model::{Question, QuestionType, SpeakingIntent};
use unipus_core::record_skip::{
    is_record_question, should_skip_publish_group_fast, should_skip_record_question,
};
use unipus_core::speaking::{
    parse_speaking_decision, speaking_script_target_seconds, SpeakingDecision,
};
use unipus_llm::client::{AskOptions, OpenAICompatibleClient, StopSignal};
use unipus_prompt::{build_speaking_script, PromptBuilder};
use unipus_strategies::executor::{parse as answer_parse, AnswerExecutor};
use unipus_strategies::handlers::audio::AudioHandler;
use unipus_strategies::handlers::discussion::{DiscussionBoardHandler, DiscussionComposer};
use unipus_strategies::handlers::flashcard::FlashcardHandler;
use unipus_strategies::handlers::self_check::SelfCheckHandler;
use unipus_strategies::handlers::video::{
    NoTranscriber, PopupAnalyzer, VideoHandler, VideoTranscriber,
};
use unipus_strategies::handlers::{ContentHandler, HandleOutcome, HandlerContext};
use unipus_strategies::parser::QuestionParser;
use unipus_strategies::publish::{
    PublishAnswerExecutor, PublishFrameContext, PublishPlayer, PublishQuestionGroup,
    PublishQuestionParser, PublishTaskScope,
};
use unipus_strategies::stop::StopToken;
use unipus_strategies::tts::{NoSpeech, SpeechSynthesizer};
use unipus_strategies::webdriver::Helper;

use crate::catalog::TaskInfo;
use crate::catalog_driver::TaskOpener;
use crate::recording::RecordingExecutor;
use crate::tts::TtsEngine;

/// 求解器依赖的最小 AI 接口，生产环境使用 OpenAI 兼容客户端。
pub trait SolverAnswerer: Send + Sync {
    fn is_available(&self) -> bool;
    fn answer(&self, prompt: &str, stop: &StopToken) -> Option<String>;
}

/// 可克隆停止令牌到 LLM 客户端停止信号的适配器。
struct StopSignalRef<'a>(&'a StopToken);

impl StopSignal for StopSignalRef<'_> {
    fn is_set(&self) -> bool {
        self.0.is_cancelled()
    }
}

/// 同步求解流程使用的 OpenAI 兼容客户端。
struct BlockingLlmAnswerer {
    client: Arc<OpenAICompatibleClient>,
}

impl BlockingLlmAnswerer {
    fn new(config: Config) -> Self {
        Self {
            client: Arc::new(OpenAICompatibleClient::new(config)),
        }
    }
}

impl SolverAnswerer for BlockingLlmAnswerer {
    fn is_available(&self) -> bool {
        self.client.enabled()
    }

    fn answer(&self, prompt: &str, stop: &StopToken) -> Option<String> {
        if stop.is_cancelled() {
            return None;
        }
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::error!(%error, "创建 AI 请求运行时失败");
                return None;
            }
        };
        let signal = StopSignalRef(stop);
        runtime.block_on(self.client.ask_with(AskOptions::new(prompt).stop(&signal)))
    }
}

/// 将通用答题器接到讨论板处理器。
struct DiscussionAnswerer(Arc<dyn SolverAnswerer>);

impl DiscussionComposer for DiscussionAnswerer {
    fn compose(&self, prompt: &str) -> std::result::Result<String, String> {
        self.0
            .answer(prompt, &StopToken::new())
            .ok_or_else(|| "AI 未返回讨论回复".to_owned())
    }
}

/// 将通用答题器接到视频弹窗处理器。
struct VideoAnswerer(Arc<dyn SolverAnswerer>);

impl PopupAnalyzer for VideoAnswerer {
    fn analyze(
        &self,
        transcript: &str,
        question: &str,
        options: &[(String, String)],
    ) -> std::result::Result<String, String> {
        let mut prompt = String::from("请根据视频内容回答选择题，只返回选项字母。\n");
        if !transcript.trim().is_empty() {
            prompt.push_str("【视频内容】\n");
            prompt.push_str(transcript.trim());
            prompt.push('\n');
        }
        prompt.push_str("【题目】\n");
        prompt.push_str(question.trim());
        prompt.push('\n');
        for (letter, text) in options {
            prompt.push_str(&format!("{letter}. {text}\n"));
        }
        self.0
            .answer(&prompt, &StopToken::new())
            .ok_or_else(|| "AI 未返回视频弹窗答案".to_owned())
    }
}

/// 当前单页求解结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolveReport {
    pub page_url: String,
    pub question_count: usize,
    pub answered_count: usize,
    pub special_handled_count: usize,
    /// 对有提交控件的页面，只有检测到提交成功迹象时才为 true。
    pub submitted: bool,
}

/// 单个目录任务的处理状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskRunStatus {
    Done,
    Unconfirmed,
    Failed,
    Stopped,
}

/// 单个任务的运行结果。失败任务仍保留原有目录状态，便于之后重试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRunResult {
    pub index: usize,
    pub display: String,
    pub status: TaskRunStatus,
    pub detail: String,
    pub solve_report: Option<SolveReport>,
}

/// 一批目录任务的处理汇总。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchReport {
    pub total: usize,
    pub completed: usize,
    pub unconfirmed: usize,
    pub failed: usize,
    pub stopped: bool,
    pub aborted: bool,
    pub results: Vec<TaskRunResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
struct MyVoiceUploadStatus {
    #[serde(default)]
    has_item: bool,
    #[serde(default)]
    uploading: bool,
    #[serde(default)]
    toast_success: bool,
    #[serde(default)]
    toast_fail: bool,
    #[serde(default)]
    fallback: bool,
}

const MY_VOICE_UPLOAD_STATUS_JS: &str = r#"
    const container = arguments[0];
    const clean = value => (value || '').replace(/\s+/g, ' ').trim();
    const visible = element => !!element && !!element.getClientRects().length;
    const root = container.querySelector('.question-multi-file-upload') || container;
    const mediaList = root.querySelector('.media-list');
    const items = mediaList
        ? [...mediaList.children].filter(element => visible(element) || clean(element.innerText))
        : [];
    const mediaText = clean(mediaList && mediaList.innerText);
    const hasItem = items.length > 0 || !!mediaText;
    const doneItems = mediaList ? mediaList.querySelectorAll('.media-status-done').length : 0;
    const uploadingElements = mediaList
        ? [...mediaList.querySelectorAll('.media-status-uploading, .ant-progress, .ant-spin-spinning, [class*="progress"]')].filter(visible)
        : [];
    const uploading = uploadingElements.length > 0 || (
        doneItems === 0 && /上传中|uploading|\b\d{1,3}%/i.test(mediaText)
    );
    const toasts = [...document.querySelectorAll('.ant-message-notice')]
        .filter(visible).map(element => clean(element.innerText)).join(' ');
    const dialogs = [...document.querySelectorAll('[role="dialog"], .ant-modal')]
        .filter(visible).map(element => clean(element.innerText)).join(' ');
    const feedback = (toasts + ' ' + dialogs).trim();
    return {
        has_item: hasItem,
        uploading,
        toast_success: /上传成功/.test(toasts) || (doneItems > 0 && !uploading),
        toast_fail: /上传失败/.test(feedback),
        fallback: false
    };
"#;

const MY_VOICE_UPLOAD_TIMEOUT: Duration = Duration::from_secs(20);
const MY_VOICE_UPLOAD_POLL: Duration = Duration::from_millis(400);
const MY_VOICE_UPLOAD_STABLE_FOR: Duration = Duration::from_millis(1500);

/// AISolver 当前页状态，供 CLI 与后续工作台使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SolverOutcome {
    #[default]
    Idle,
    Running,
    Done,
    Failed,
    Cancelled,
}

/// 当前课程题目页求解器。
pub struct Solver {
    driver: Arc<dyn Driver>,
    answerer: Arc<dyn SolverAnswerer>,
    tts: Arc<dyn SpeechSynthesizer>,
    transcriber: Arc<dyn VideoTranscriber>,
    record_score_threshold: f64,
    skip_record_mode: SkipRecordMode,
    publish_iframe_depth: AtomicU32,
    stop: RwLock<StopToken>,
    /// 已成功处理的当前页指纹，留给批处理入口复用。
    pub processed_hashes: Mutex<HashSet<String>>,
    /// 最近一次单页操作的状态。
    pub last_outcome: Mutex<SolverOutcome>,
    /// 提交成功确认的等待上限（秒）。
    pub submit_timeout: f64,
}

impl Solver {
    /// 返回当前求解器连接的浏览器驱动。
    pub fn driver(&self) -> &dyn Driver {
        self.driver.as_ref()
    }

    /// 使用项目配置中的 OpenAI 兼容接口创建求解器。
    pub fn new(driver: Arc<dyn Driver>, config: Config) -> Self {
        let record_score_threshold = config.record_score_threshold;
        let skip_record_mode = config.skip_record_mode;
        let tts = Arc::new(TtsEngine::from_config(&config));
        let transcriber = Arc::new(OpenAiCompatibleTranscriber::from_config(&config));
        Self::with_answerer_and_speech(driver, Arc::new(BlockingLlmAnswerer::new(config)), tts)
            .with_transcriber(transcriber)
            .with_record_score_threshold(record_score_threshold)
            .with_skip_record_mode(skip_record_mode)
    }

    /// 注入答题器，供单元测试或替代 AI 服务使用。
    pub fn with_answerer(driver: Arc<dyn Driver>, answerer: Arc<dyn SolverAnswerer>) -> Self {
        Self::with_answerer_and_speech(driver, answerer, Arc::new(NoSpeech))
    }

    /// 注入语音合成器，供测试或替代 TTS 引擎使用。
    pub fn with_answerer_and_speech(
        driver: Arc<dyn Driver>,
        answerer: Arc<dyn SolverAnswerer>,
        tts: Arc<dyn SpeechSynthesizer>,
    ) -> Self {
        Self {
            driver,
            answerer,
            tts,
            transcriber: Arc::new(NoTranscriber),
            record_score_threshold: 60.0,
            skip_record_mode: SkipRecordMode::Off,
            publish_iframe_depth: AtomicU32::new(0),
            stop: RwLock::new(StopToken::new()),
            processed_hashes: Mutex::new(HashSet::new()),
            last_outcome: Mutex::new(SolverOutcome::Idle),
            submit_timeout: 18.0,
        }
    }

    /// 注入视频/音频转写服务。
    pub fn with_transcriber(mut self, transcriber: Arc<dyn VideoTranscriber>) -> Self {
        self.transcriber = transcriber;
        self
    }

    /// 设置录音结果的最低分数；有限值才会覆盖默认阈值。
    pub fn with_record_score_threshold(mut self, threshold: f64) -> Self {
        if threshold.is_finite() {
            self.record_score_threshold = threshold;
        }
        self
    }

    /// 设置录音题跳过策略。
    pub fn with_skip_record_mode(mut self, mode: SkipRecordMode) -> Self {
        self.skip_record_mode = mode;
        self
    }

    pub fn request_stop(&self) {
        self.stop_token().cancel();
    }

    /// 清除停止状态。调用方应在没有运行中的操作时调用。
    pub fn clear_stop(&self) {
        self.stop_token().reset();
    }

    pub fn should_stop(&self) -> bool {
        self.stop_token().is_cancelled()
    }

    pub fn clear_processed(&self) {
        self.processed_hashes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    /// 克隆当前操作使用的停止令牌，供浏览器适配层和工作台共享。
    pub fn stop_token(&self) -> StopToken {
        self.stop
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_outcome(&self, outcome: SolverOutcome) {
        *self
            .last_outcome
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = outcome;
    }

    /// 解析并完成当前题目页。
    ///
    /// 若页面含尚不支持的上传题型或新版 ipublish 题组，会返回明确错误并保留任务。
    pub fn solve_current_page(&self) -> Result<SolveReport> {
        self.solve_current_page_for_task(None)
    }

    pub(crate) fn solve_current_page_for_task(
        &self,
        expected_title: Option<&str>,
    ) -> Result<SolveReport> {
        self.set_outcome(SolverOutcome::Running);
        let stop = self.stop_token();
        let result = self.solve_current_page_inner(&stop, expected_title);
        self.set_outcome(match &result {
            Ok(_) => SolverOutcome::Done,
            Err(_) if stop.is_cancelled() => SolverOutcome::Cancelled,
            Err(_) => SolverOutcome::Failed,
        });
        result
    }

    /// 依次打开并处理目录任务。打开失败和普通题目失败会保留状态并继续，
    /// 浏览器断连或停止请求会保留后续任务供下次续跑。
    pub fn process_tasks(
        &self,
        opener: &mut dyn TaskOpener,
        tasks: &mut [TaskInfo],
    ) -> BatchReport {
        let total = tasks.len();
        self.clear_processed();
        let mut report = BatchReport {
            total,
            completed: 0,
            unconfirmed: 0,
            failed: 0,
            stopped: false,
            aborted: false,
            results: Vec::with_capacity(tasks.len()),
        };

        for (index, task) in tasks.iter_mut().enumerate() {
            let task_display = if task.display.trim().is_empty() {
                task.l1_title.clone()
            } else {
                task.display.clone()
            };
            if self.should_stop() {
                report.stopped = true;
                break;
            }

            tracing::info!("批处理任务 {}/{}：{}", index + 1, total, task_display);
            if let Err(message) = opener.open_task(task, Duration::from_secs(12)) {
                if self.should_stop() {
                    report.stopped = true;
                    report.results.push(TaskRunResult {
                        index,
                        display: task_display,
                        status: TaskRunStatus::Stopped,
                        detail: message,
                        solve_report: None,
                    });
                    break;
                }
                let fatal = [
                    "invalid session id",
                    "target window already closed",
                    "no such window",
                    "浏览器连接已断开",
                    "connection refused",
                    "not connected to devtools",
                ]
                .iter()
                .any(|token| {
                    message
                        .to_ascii_lowercase()
                        .contains(&token.to_ascii_lowercase())
                });
                tracing::warn!(
                    "任务打开失败，保留任务并继续：{}：{}",
                    task_display,
                    message
                );
                report.failed += 1;
                report.results.push(TaskRunResult {
                    index,
                    display: task_display,
                    status: TaskRunStatus::Failed,
                    detail: message,
                    solve_report: None,
                });
                if fatal {
                    report.aborted = true;
                    break;
                }
                if self.stop_token().wait(Duration::from_millis(500)) {
                    report.stopped = true;
                    break;
                }
                continue;
            }

            match self.solve_current_page_for_task(Some(&task.l1_title)) {
                Ok(solve_report) => {
                    let (status, detail) =
                        mark_task_after_solve(task, &solve_report, &task_display);
                    match status {
                        TaskRunStatus::Done => report.completed += 1,
                        TaskRunStatus::Unconfirmed => report.unconfirmed += 1,
                        TaskRunStatus::Failed | TaskRunStatus::Stopped => unreachable!(
                            "successful page processing cannot produce a failed run status"
                        ),
                    }
                    report.results.push(TaskRunResult {
                        index,
                        display: task_display,
                        status,
                        detail,
                        solve_report: Some(solve_report),
                    });
                }
                Err(error) => {
                    let detail = format!("{error:#}");
                    if self.should_stop() {
                        report.stopped = true;
                        report.results.push(TaskRunResult {
                            index,
                            display: task_display,
                            status: TaskRunStatus::Stopped,
                            detail,
                            solve_report: None,
                        });
                        break;
                    }
                    let fatal = error.downcast_ref::<DriverError>().is_some_and(|error| {
                        matches!(error.kind(), FailureKind::Fatal | FailureKind::WindowClosed)
                    });
                    tracing::warn!("任务未确认完成，保留任务：{}：{}", task_display, detail);
                    report.failed += 1;
                    report.results.push(TaskRunResult {
                        index,
                        display: task_display,
                        status: TaskRunStatus::Failed,
                        detail,
                        solve_report: None,
                    });
                    if fatal {
                        report.aborted = true;
                        break;
                    }
                }
            }

            if self.stop_token().wait(Duration::from_millis(500)) {
                report.stopped = true;
                break;
            }
        }
        report
    }

    fn solve_current_page_inner(
        &self,
        stop: &StopToken,
        expected_title: Option<&str>,
    ) -> Result<SolveReport> {
        if stop.is_cancelled() {
            bail!("当前任务已停止");
        }
        let page_url = self.driver.current_url().context("读取当前页面地址失败")?;
        if PublishPlayer::is_publish_page(self.driver.as_ref()) {
            return self.solve_publish_page_inner(page_url, stop, expected_title);
        }

        let mut parser = QuestionParser::new(self.driver.as_ref(), stop);
        let (questions, directions) = parser.parse_all().context("解析当前页面题目失败")?;
        if !parser.incomplete.is_empty() {
            bail!(
                "页面中有交互题未能解析，保留任务未完成：{}",
                parser.incomplete.join("；")
            );
        }
        if questions.is_empty() {
            bail!("当前页面没有发现可处理的题目");
        }
        if stop.is_cancelled() {
            bail!("题目解析后收到停止请求");
        }

        let page_key = page_fingerprint(&page_url, &directions, &questions);
        if self
            .processed_hashes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(&page_key)
        {
            bail!("当前页面已在本次运行中处理过");
        }

        let mut normal_questions: Vec<Question> = Vec::new();
        let mut recording_questions: Vec<Question> = Vec::new();
        let mut special_questions: Vec<Question> = Vec::new();
        for question in &questions {
            if question.needs_upload
                && !matches!(
                    question.q_type,
                    QuestionType::MyVoiceText | QuestionType::Record | QuestionType::OralAloud
                )
            {
                bail!(
                    "第 {} 题需要录音或文件上传，Rust 版尚未实现上传，保留任务未完成",
                    question.number
                );
            }
            if is_record_question(question) {
                recording_questions.push(question.clone());
            } else if is_special_type(question.q_type) {
                special_questions.push(question.clone());
            } else if is_supported_answer_type(question.q_type) {
                normal_questions.push(question.clone());
            } else {
                bail!(
                    "第 {} 题题型 {} 暂无可用的 Rust 执行器，保留任务未完成",
                    question.number,
                    question.q_type.name()
                );
            }
        }

        let mut skipped_record_count = 0usize;
        if self.skip_record_mode != SkipRecordMode::Off {
            let mode = self.skip_record_mode;
            recording_questions.retain(|question| {
                if should_skip_record_question(question, mode) {
                    skipped_record_count += 1;
                    false
                } else {
                    true
                }
            });
            if skipped_record_count > 0 {
                tracing::info!(
                    "本页 {} 道跟读/录音题已按配置（{}）自动跳过",
                    skipped_record_count,
                    mode.as_str()
                );
            }
        }

        let recording_executor = RecordingExecutor::new(self.driver.as_ref(), self.tts.clone())
            .with_min_score(self.record_score_threshold);
        let mut answered_count = 0usize;
        for question in &mut recording_questions {
            if stop.is_cancelled() {
                bail!("处理录音题时收到停止请求");
            }
            match question.q_type {
                QuestionType::Record => {
                    let answer = if question.record_items.first().is_some_and(|item| item.vocab)
                        || question.record_items.iter().any(|item| item.role_play)
                    {
                        String::new()
                    } else {
                        self.resolve_recording_script(question, stop)?
                    };
                    recording_executor
                        .record_question(question, &answer, stop)
                        .with_context(|| format!("第 {} 题录音未完成", question.number))?;
                }
                QuestionType::OralAloud => {
                    recording_executor
                        .read_aloud(question, stop)
                        .with_context(|| format!("第 {} 题朗读未完成", question.number))?;
                }
                _ => unreachable!("录音题列表只包含录音题型"),
            }
            answered_count += 1;
        }

        let log = |line: &str| tracing::info!("{line}");
        let helper = Helper::new(self.driver.as_ref());
        let handlers = self.content_handlers();
        let mut special_handled_count = 0usize;
        for question in &special_questions {
            if stop.is_cancelled() {
                bail!("处理特殊题型时收到停止请求");
            }
            let context = HandlerContext::new(
                self.driver.as_ref(),
                &helper,
                stop,
                &page_url,
                &log,
                Some(question),
            );
            let Some(handler) = handlers.iter().find(|handler| handler.can_handle(&context)) else {
                bail!(
                    "第 {} 题题型 {} 没有对应内容处理器",
                    question.number,
                    question.q_type.name()
                );
            };
            tracing::info!("使用 {} 处理第 {} 题", handler.name(), question.number);
            match handler.handle(&context).context("内容处理器执行失败")? {
                HandleOutcome::Done => special_handled_count += 1,
                HandleOutcome::Skipped if stop.is_cancelled() => {
                    bail!("内容处理被停止")
                }
                HandleOutcome::Skipped => {
                    bail!("第 {} 题未处理完成", question.number)
                }
                HandleOutcome::Failed(message) | HandleOutcome::NeedsManual(message) => {
                    bail!("第 {} 题处理失败：{message}", question.number)
                }
            }
        }

        if !normal_questions.is_empty() {
            if !self.answerer.is_available() {
                bail!("当前页面需要 AI 作答，但未配置可用的 AI 接口");
            }
            let prompt = PromptBuilder::new().build(&normal_questions, &directions);
            if prompt.trim().is_empty() {
                bail!("没有生成可发送给 AI 的题目提示词");
            }
            let response = self
                .answerer
                .answer(&prompt, stop)
                .filter(|answer| !answer.trim().is_empty())
                .ok_or_else(|| anyhow!("AI 未返回答案"))?;
            if stop.is_cancelled() {
                bail!("AI 返回答案后收到停止请求");
            }
            let executor = AnswerExecutor::with_stop(self.driver.as_ref(), Some(stop));
            for question in &normal_questions {
                if stop.is_cancelled() {
                    bail!("填写答案时收到停止请求");
                }
                let mut answer = answer_for_question(&response, question, normal_questions.len());
                if question.q_type == QuestionType::MyVoiceText {
                    answer = answer_parse::limit_text_answer(&answer, 500);
                }
                if answer.trim().is_empty() {
                    bail!("AI 回复中没有找到第 {} 题的答案", question.number);
                }
                if !executor.execute(question, &answer) {
                    bail!("第 {} 题答案未能写入页面", question.number);
                }
                if question.q_type == QuestionType::MyVoiceText {
                    self.upload_my_voice_answer_file(question, &answer, stop)
                        .with_context(|| {
                            format!("第 {} 题 My Voice 附件未上传完成", question.number)
                        })?;
                }
                answered_count += 1;
                tracing::info!("第 {} 题答案已填写", question.number);
            }
        }

        let should_submit = !normal_questions.is_empty()
            || recording_questions.iter().any(|question| {
                question.q_type == QuestionType::Record && !question.is_self_submitting_record()
            })
            || special_questions
                .iter()
                .any(|question| question.q_type == QuestionType::SelfCheck);
        let submitted = if should_submit {
            self.submit_and_confirm(stop)?
        } else {
            recording_questions
                .iter()
                .any(|question| question.q_type == QuestionType::OralAloud)
        };

        self.processed_hashes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(page_key);
        Ok(SolveReport {
            page_url,
            question_count: questions.len(),
            answered_count,
            special_handled_count,
            submitted,
        })
    }

    fn solve_publish_page_inner(
        &self,
        page_url: String,
        stop: &StopToken,
        expected_title: Option<&str>,
    ) -> Result<SolveReport> {
        let frame_element = PublishPlayer::find_frame(self.driver.as_ref())
            .ok_or_else(|| anyhow!("无法定位新版 ipublish 内容 iframe"))?;
        let frame_src = self
            .driver
            .attribute(frame_element, "src")
            .ok()
            .flatten()
            .unwrap_or_default();
        let anchor = frame_src
            .split_once('#')
            .map(|(_, fragment)| {
                percent_encoding::percent_decode_str(fragment)
                    .decode_utf8_lossy()
                    .into_owned()
            })
            .unwrap_or_default();
        let mut frame = PublishFrameContext::new(self.driver.as_ref(), &self.publish_iframe_depth);
        if !frame.enter() {
            bail!("无法进入新版 ipublish 内容 iframe，保留任务未完成");
        }
        let scope = PublishTaskScope::capture(self.driver.as_ref(), &anchor)
            .context("无法确认新版 ipublish 当前任务范围")?;
        if let Some(expected) = expected_title.filter(|title| !title.trim().is_empty()) {
            let normalize = |text: &str| {
                text.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase()
            };
            if normalize(expected) != normalize(&scope.title) {
                bail!(
                    "打开的新版 ipublish 任务“{}”与勾选的“{}”不一致，停止作答",
                    scope.title,
                    expected
                );
            }
        }
        let mut parser = PublishQuestionParser::new(self.driver.as_ref());
        let groups = parser.collect_groups();
        if groups.is_empty() {
            if parser.missing_group_type_count > 0 {
                bail!(
                    "新版 ipublish 页面有 {} 个题组缺少题型标记，保留任务未完成",
                    parser.missing_group_type_count
                );
            }
            bail!("新版 ipublish 当前任务没有加载出题组");
        }
        let scoped_groups = scope
            .select(self.driver.as_ref(), &groups)
            .context("验证新版 ipublish 题组范围失败")?;
        if scoped_groups.is_empty() {
            bail!("当前任务范围内没有已加载的题组，保留任务未完成");
        }

        let passages = parser.collect_passages(&scoped_groups);
        let executor = PublishAnswerExecutor::new(self.driver.as_ref(), stop);
        let mut group_tasks: Vec<(PublishQuestionGroup, String, Vec<Question>, bool)> = Vec::new();
        let mut skipped_record_questions = Vec::new();
        let mut next_number = 1usize;
        for mut group in scoped_groups {
            if stop.is_cancelled() {
                bail!("收集新版 ipublish 题组时收到停止请求");
            }
            let key = parser.group_key(group.element, &group.group_type);
            let fast_skip = group.kind == "record"
                && should_skip_publish_group_fast(&group.group_type, self.skip_record_mode)
                    == Some(true);
            if fast_skip && !executor.group_submitted(group.element) {
                let question_count = self
                    .driver
                    .find_elements_in(group.element, "[data-question-id]")
                    .unwrap_or_default()
                    .len()
                    .max(1);
                tracing::info!(
                    group = %key,
                    mode = self.skip_record_mode.as_str(),
                    "新版 ipublish 录音题组按设置跳过"
                );
                for offset in 0..question_count {
                    let mut question = Question::new(
                        next_number.saturating_add(offset),
                        group.group_type.clone(),
                        QuestionType::Record,
                        Some(group.element.into()),
                    );
                    question.group_key = key.clone();
                    skipped_record_questions.push(question);
                }
                next_number = next_number.saturating_add(question_count);
                continue;
            }
            if group.group_type == "oral_personal_state_group"
                && parser.top_level_question_count(group.element) == 0
            {
                self.wait_for_publish_oral_group(&parser, &mut group, stop)?;
            }
            let questions = if group.kind == "skip" {
                Vec::new()
            } else {
                parser.parse_group(&group, next_number)
            };
            if executor.group_submitted(group.element) {
                next_number += questions.len();
                group_tasks.push((group, key, questions, true));
                continue;
            }
            if group.kind == "skip" {
                continue;
            }
            if questions.is_empty() {
                let detail = if parser.unsupported.contains(&group.group_type)
                    || matches!(group.kind.as_str(), "upload" | "ai_oral" | "unknown")
                {
                    format!("题组类型 {} 尚无 Rust 执行流程", group.group_type)
                } else {
                    format!("题组 {} 没有解析出可交互题目", group.group_type)
                };
                bail!("{detail}，保留任务未完成");
            }
            if questions
                .iter()
                .all(|question| should_skip_record_question(question, self.skip_record_mode))
            {
                tracing::info!(
                    group = %key,
                    mode = self.skip_record_mode.as_str(),
                    "新版 ipublish 录音题组按设置跳过"
                );
                next_number += questions.len();
                skipped_record_questions.extend(questions);
                continue;
            }
            next_number += questions.len();
            group_tasks.push((group, key, questions, false));
        }
        if group_tasks.is_empty() && skipped_record_questions.is_empty() {
            bail!("当前任务没有可处理的新版 ipublish 题组");
        }

        let mut all_questions: Vec<Question> = group_tasks
            .iter()
            .flat_map(|(_, _, questions, _)| questions.iter().cloned())
            .collect();
        all_questions.extend(skipped_record_questions.iter().cloned());
        let page_key = page_fingerprint(
            &page_url,
            &format!(
                "{}#{}#{}",
                scope.document_url, scope.start_anchor, scope.end_anchor
            ),
            &all_questions,
        );
        if self
            .processed_hashes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(&page_key)
        {
            bail!("当前新版 ipublish 任务已在本次运行中处理过");
        }

        let recording_executor = RecordingExecutor::new(self.driver.as_ref(), self.tts.clone())
            .with_min_score(self.record_score_threshold);
        let mut answered_count = 0usize;
        let mut special_handled_count = 0usize;
        let mut submitted_count = 0usize;
        let mut question_count = skipped_record_questions.len();
        for (original_group, key, mut questions, already_submitted) in group_tasks {
            if stop.is_cancelled() {
                bail!("处理新版 ipublish 题组时收到停止请求");
            }
            let group = if let Some(fresh) = parser.find_group_by_key(&key) {
                if !scope.contains(self.driver.as_ref(), fresh.element)? {
                    bail!("题组刷新后已移出当前任务范围，停止以免越界作答");
                }
                fresh
            } else {
                original_group
            };
            if already_submitted || executor.group_submitted(group.element) {
                question_count += questions.len().max(1);
                answered_count += questions.len();
                submitted_count += 1;
                tracing::info!(group = %key, "新版 ipublish 题组已提交，跳过重复作答");
                continue;
            }
            question_count += questions.len();
            if questions
                .iter()
                .any(|question| question.q_type == QuestionType::Record)
            {
                for question in &mut questions {
                    if stop.is_cancelled() {
                        bail!("处理新版 ipublish 录音题时收到停止请求");
                    }
                    if question.q_type != QuestionType::Record {
                        bail!("新版 ipublish 录音题组混有暂不支持的题型");
                    }
                    let answer = if question.record_items.first().is_some_and(|item| item.vocab)
                        || question.record_items.iter().any(|item| item.role_play)
                    {
                        String::new()
                    } else {
                        self.resolve_recording_script(question, stop)?
                    };
                    recording_executor
                        .record_question(question, &answer, stop)
                        .with_context(|| {
                            format!("新版 ipublish 第 {} 题录音未完成", question.number)
                        })?;
                    answered_count += 1;
                    special_handled_count += 1;
                }
            } else {
                if !self.answerer.is_available() {
                    bail!("新版 ipublish 当前题组需要 AI 作答，但未配置可用的 AI 接口");
                }
                let directions = parser.group_direction(group.element);
                let mut prompt = PromptBuilder::new()
                    .with_accumulated_passages(passages.len())
                    .build(&questions, &directions);
                if !passages.is_empty() {
                    prompt.push_str("\n【本任务阅读材料】\n");
                    let mut chars = 0usize;
                    for passage in &passages {
                        if chars >= 12_000 {
                            break;
                        }
                        let remaining = 12_000usize.saturating_sub(chars);
                        let clipped: String = passage.chars().take(remaining).collect();
                        chars += clipped.chars().count();
                        prompt.push_str(&clipped);
                        prompt.push_str("\n\n");
                    }
                }
                let response = self
                    .answerer
                    .answer(&prompt, stop)
                    .filter(|answer| !answer.trim().is_empty())
                    .ok_or_else(|| anyhow!("AI 未返回新版 ipublish 题组答案"))?;
                if stop.is_cancelled() {
                    bail!("AI 返回新版 ipublish 答案后收到停止请求");
                }
                for (local_index, question) in questions.iter().enumerate() {
                    if stop.is_cancelled() {
                        bail!("填写新版 ipublish 题组答案时收到停止请求");
                    }
                    let answer = answer_for_publish_question(
                        &response,
                        question,
                        local_index,
                        questions.len(),
                    );
                    if answer.trim().is_empty() {
                        bail!(
                            "AI 回复中没有找到新版 ipublish 第 {} 题的答案",
                            question.number
                        );
                    }
                    if !executor.execute(question, &answer) {
                        bail!("新版 ipublish 第 {} 题答案未能写入页面", question.number);
                    }
                    answered_count += 1;
                    tracing::info!("新版 ipublish 第 {} 题答案已填写", question.number);
                }
            }

            if executor.find_submit_button(group.element).is_some() {
                let timeout = Duration::from_secs_f64(self.submit_timeout.clamp(0.0, 120.0));
                if !executor
                    .submit_with_resolver(group.element, timeout, || {
                        parser
                            .find_group_by_key(&key)
                            .filter(|fresh| {
                                scope
                                    .contains(self.driver.as_ref(), fresh.element)
                                    .unwrap_or(false)
                            })
                            .map(|fresh| fresh.element)
                    })
                    .with_context(|| format!("提交新版 ipublish 题组 {key} 失败"))?
                {
                    bail!("新版 ipublish 题组提交未确认完成：{key}");
                }
                submitted_count += 1;
            } else if questions.iter().all(Question::is_self_submitting_record) {
                submitted_count += 1;
            } else {
                bail!("新版 ipublish 题组没有提交按钮，保留任务未完成：{key}");
            }
        }
        if question_count == 0 {
            bail!("当前任务只发现已提交或材料题组，没有未处理的交互题");
        }
        let submitted = submitted_count > 0;
        self.processed_hashes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(page_key);
        Ok(SolveReport {
            page_url,
            question_count,
            answered_count,
            special_handled_count,
            submitted,
        })
    }

    fn resolve_recording_script(
        &self,
        question: &mut Question,
        stop: &StopToken,
    ) -> Result<String> {
        let target = speaking_script_target_seconds(question.recording_limit_seconds, 90.0);
        let intent = question.speaking_intent.unwrap_or(SpeakingIntent::Unknown);
        match intent {
            SpeakingIntent::Read => Ok(String::new()),
            SpeakingIntent::Answer => self.generate_recording_script(question, target, stop),
            SpeakingIntent::Unknown => {
                if !self.answerer.is_available() {
                    bail!(
                        "第 {} 题需要 AI 判断口语题意图，但未配置可用的 AI 接口",
                        question.number
                    );
                }
                let prompt =
                    build_speaking_script(question, &question.directions, target, true, None, None);
                let response = self
                    .answerer
                    .answer(&prompt, stop)
                    .filter(|answer| !answer.trim().is_empty())
                    .ok_or_else(|| anyhow!("第 {} 题口语意图判断没有返回结果", question.number))?;
                if stop.is_cancelled() {
                    bail!("口语意图判断后收到停止请求");
                }
                match parse_speaking_decision(&response, &question.text) {
                    Some(SpeakingDecision::Read) => {
                        question.speaking_intent = Some(SpeakingIntent::Read);
                        Ok(String::new())
                    }
                    Some(SpeakingDecision::Answer(script)) => {
                        question.speaking_intent = Some(SpeakingIntent::Answer);
                        Ok(script)
                    }
                    None => bail!(
                        "第 {} 题口语意图判断结果无效，保留任务未完成",
                        question.number
                    ),
                }
            }
        }
    }

    fn generate_recording_script(
        &self,
        question: &Question,
        target_seconds: f64,
        stop: &StopToken,
    ) -> Result<String> {
        if !self.tts.enabled() {
            bail!(
                "第 {} 题需要 TTS 生成录音，但未配置可用的 TTS 服务",
                question.number
            );
        }
        if !self.answerer.is_available() {
            bail!(
                "第 {} 题需要 AI 生成口语稿，但未配置可用的 AI 接口",
                question.number
            );
        }
        let prompt = build_speaking_script(
            question,
            &question.directions,
            target_seconds,
            false,
            None,
            None,
        );
        let script = self
            .answerer
            .answer(&prompt, stop)
            .filter(|script| !script.trim().is_empty())
            .ok_or_else(|| anyhow!("第 {} 题口语稿生成失败", question.number))?;
        if stop.is_cancelled() {
            bail!("口语稿生成后收到停止请求");
        }
        Ok(script.trim().to_owned())
    }

    fn wait_for_publish_oral_group(
        &self,
        parser: &PublishQuestionParser<'_>,
        group: &mut PublishQuestionGroup,
        stop: &StopToken,
    ) -> Result<()> {
        let original_id = self
            .driver
            .attribute(group.element, "id")
            .ok()
            .flatten()
            .unwrap_or_default();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if stop.is_cancelled() {
                bail!("等待新版口语题小题加载时收到停止请求");
            }
            if parser.top_level_question_count(group.element) > 0 {
                return Ok(());
            }
            if !original_id.is_empty() {
                for candidate in self.driver.find_elements(
                    "[data-ipublish-question-group-type='oral_personal_state_group']",
                )? {
                    let candidate_id = self
                        .driver
                        .attribute(candidate, "id")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    if candidate_id == original_id {
                        group.element = candidate;
                        break;
                    }
                }
                if parser.top_level_question_count(group.element) > 0 {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                bail!("新版口语题题组仍未加载出小题，保留任务未完成");
            }
            if stop.wait(Duration::from_millis(50)) {
                bail!("等待新版口语题小题加载时收到停止请求");
            }
        }
    }

    fn content_handlers(&self) -> Vec<Box<dyn ContentHandler + Send + Sync>> {
        let available = self.answerer.is_available();
        let mut discussion = DiscussionBoardHandler::default();
        if available {
            discussion.composer = Some(Arc::new(DiscussionAnswerer(self.answerer.clone())));
        }
        let video =
            VideoHandler::new()
                .with_transcriber(self.transcriber.clone())
                .with_analyzer(available.then(|| {
                    Arc::new(VideoAnswerer(self.answerer.clone())) as Arc<dyn PopupAnalyzer>
                }));
        vec![
            Box::new(discussion),
            Box::new(AudioHandler::default()),
            Box::new(SelfCheckHandler::default()),
            Box::new(video),
            Box::new(FlashcardHandler::default()),
        ]
    }

    fn upload_my_voice_answer_file(
        &self,
        question: &Question,
        answer: &str,
        stop: &StopToken,
    ) -> Result<()> {
        if stop.is_cancelled() {
            bail!("My Voice 附件上传已停止");
        }
        let container = question
            .element
            .map(ElementId::from)
            .ok_or_else(|| anyhow!("My Voice 题目缺少页面元素"))?;
        let initial = self.read_my_voice_upload_status(container)?;
        if initial.toast_fail {
            bail!("My Voice 已有附件上传失败");
        }

        let _pdf_file = if initial.has_item {
            tracing::info!("My Voice 题目已有附件，跳过自动上传");
            None
        } else {
            let input = self
                .driver
                .find_element_in(container, ".question-multi-file-upload input[type='file']")
                .context("查找 My Voice 附件输入框失败")?
                .ok_or_else(|| anyhow!("My Voice 附件输入框未找到"))?;
            let pdf = create_my_voice_pdf(answer).context("生成 My Voice 答案 PDF 失败")?;
            self.driver
                .upload_file(input, &pdf)
                .context("选择 My Voice 答案附件失败")?;
            tracing::info!("My Voice 答案附件已选择，等待平台上传");
            Some(pdf)
        };

        self.wait_for_my_voice_upload(container, stop)
    }

    fn read_my_voice_upload_status(&self, container: ElementId) -> Result<MyVoiceUploadStatus> {
        match self
            .driver
            .execute_script(MY_VOICE_UPLOAD_STATUS_JS, &[ScriptArg::Element(container)])
        {
            Ok(value) => {
                serde_json::from_value(value.into_json()).context("解析 My Voice 附件状态失败")
            }
            Err(_) => {
                let media_list = self
                    .driver
                    .find_element_in(container, ".question-multi-file-upload .media-list")
                    .ok()
                    .flatten();
                let has_item = media_list.is_some_and(|element| {
                    self.driver
                        .text(element)
                        .is_ok_and(|text| !text.trim().is_empty())
                        || self
                            .driver
                            .find_elements_in(element, "*")
                            .is_ok_and(|children| !children.is_empty())
                });
                Ok(MyVoiceUploadStatus {
                    has_item,
                    uploading: false,
                    toast_success: false,
                    toast_fail: false,
                    fallback: true,
                })
            }
        }
    }

    fn wait_for_my_voice_upload(&self, container: ElementId, stop: &StopToken) -> Result<()> {
        let deadline = Instant::now() + MY_VOICE_UPLOAD_TIMEOUT;
        let mut ready_since = None;
        loop {
            if stop.is_cancelled() {
                bail!("等待 My Voice 附件上传时收到停止请求");
            }
            let status = self.read_my_voice_upload_status(container)?;
            if status.toast_fail {
                bail!("My Voice 附件上传失败");
            }
            if status.has_item && !status.uploading {
                if status.toast_success || status.fallback {
                    if stop.wait(MY_VOICE_UPLOAD_POLL) {
                        bail!("等待 My Voice 附件上传时收到停止请求");
                    }
                    return Ok(());
                }
                if ready_since
                    .is_some_and(|since: Instant| since.elapsed() >= MY_VOICE_UPLOAD_STABLE_FOR)
                {
                    return Ok(());
                }
                ready_since.get_or_insert_with(Instant::now);
            } else {
                ready_since = None;
            }
            if Instant::now() >= deadline {
                bail!(
                    "My Voice 附件上传超时（{}s，has_item={}，uploading={}）",
                    MY_VOICE_UPLOAD_TIMEOUT.as_secs(),
                    status.has_item,
                    status.uploading
                );
            }
            if stop.wait(MY_VOICE_UPLOAD_POLL) {
                bail!("等待 My Voice 附件上传时收到停止请求");
            }
        }
    }

    fn submit_and_confirm(&self, stop: &StopToken) -> Result<bool> {
        let button = self
            .find_submit_button()
            .ok_or_else(|| anyhow!("答案已填写，但没有找到可点击的提交按钮"))?;
        let helper = Helper::new(self.driver.as_ref());
        if !helper.safe_click(button, 3) {
            bail!("点击提交按钮失败，任务保留为未完成");
        }
        let deadline =
            std::time::Instant::now() + Duration::from_secs_f64(self.submit_timeout.max(0.0));
        loop {
            if stop.is_cancelled() {
                bail!("提交后等待确认时收到停止请求");
            }
            if self.submission_success_visible(button) {
                tracing::info!("页面已确认提交完成");
                return Ok(true);
            }
            if std::time::Instant::now() >= deadline {
                bail!("已点击提交，但等待超时，平台尚未确认完成");
            }
            if stop.wait(Duration::from_millis(250)) {
                bail!("提交后等待确认时收到停止请求");
            }
        }
    }

    fn find_submit_button(&self) -> Option<unipus_browser::ElementId> {
        for selector in unipus_strategies::webdriver::selectors::SUBMIT_BUTTON {
            let Ok(buttons) = self.driver.find_elements(selector) else {
                continue;
            };
            for button in buttons {
                if !self.driver.is_displayed(button).unwrap_or(false)
                    || !self.driver.is_enabled(button).unwrap_or(false)
                {
                    continue;
                }
                let text = self.driver.text(button).unwrap_or_default();
                let aria = self.driver.attribute(button, "aria-label").ok().flatten();
                let label = answer_parse::button_text(&text, aria.as_deref());
                let tag = self.driver.tag_name(button).unwrap_or_default();
                let kind = self.driver.attribute(button, "type").ok().flatten();
                if answer_parse::is_submit_button_text(&label, &tag, kind.as_deref()) {
                    return Some(button);
                }
            }
        }
        None
    }

    fn submission_success_visible(&self, button: unipus_browser::ElementId) -> bool {
        const SUCCESS_MARKERS: [&str; 8] = [
            "提交成功",
            "保存成功",
            "已提交",
            "答案已提交",
            "successfully submitted",
            "submitted successfully",
            "saved successfully",
            "submission successful",
        ];
        let page_text = self
            .driver
            .find_element("body")
            .ok()
            .flatten()
            .and_then(|body| self.driver.text(body).ok())
            .unwrap_or_default()
            .to_lowercase();
        if SUCCESS_MARKERS
            .iter()
            .any(|marker| page_text.contains(marker))
        {
            return true;
        }
        if !self.driver.is_displayed(button).unwrap_or(false) {
            return true;
        }
        let label = self.driver.text(button).unwrap_or_default().to_lowercase();
        ["已提交", "提交成功", "保存成功", "submitted", "saved"]
            .iter()
            .any(|marker| label.contains(marker))
    }
}

pub(crate) fn mark_task_after_solve(
    task: &mut TaskInfo,
    solve_report: &SolveReport,
    task_display: &str,
) -> (TaskRunStatus, String) {
    if solve_report.submitted {
        task.status = crate::catalog::TaskStatus::Done;
        task.status_text = "已完成".to_owned();
        task.session_score = None;
        task.skip_reason = None;
        task.unverified_reason = None;
        tracing::info!("任务提交已确认：{}", task_display);
        (TaskRunStatus::Done, String::new())
    } else {
        task.status = crate::catalog::TaskStatus::Unknown;
        task.status_text = "待确认".to_owned();
        task.skip_reason = Some("unverified".to_owned());
        task.unverified_reason = Some("platform".to_owned());
        let detail = "页面处理完成，课程目录进度尚未核对".to_owned();
        tracing::warn!("任务页面已处理，等待平台进度核实：{}", task_display);
        (TaskRunStatus::Unconfirmed, detail)
    }
}

fn create_my_voice_pdf(answer: &str) -> Result<tempfile::TempPath> {
    let content = my_voice_pdf_bytes(answer);
    let mut file = tempfile::Builder::new()
        .prefix("unipus_my_voice_")
        .suffix(".pdf")
        .tempfile()
        .context("创建 My Voice 临时 PDF 失败")?;
    file.write_all(&content)
        .context("写入 My Voice 临时 PDF 失败")?;
    Ok(file.into_temp_path())
}

fn my_voice_pdf_bytes(answer: &str) -> Vec<u8> {
    let mut lines = wrap_my_voice_pdf_text(answer, 82);
    lines.truncate(24);
    if lines.is_empty() {
        lines.push("My voice answer".to_owned());
    }

    let mut text_ops = b"BT\n/F1 12 Tf\n72 760 Td\n16 TL\n".to_vec();
    for line in lines {
        text_ops.push(b'(');
        for character in line.chars() {
            let byte = if u32::from(character) <= 0xff {
                character as u8
            } else {
                b'?'
            };
            match byte {
                b'\\' => text_ops.extend_from_slice(b"\\\\"),
                b'(' => text_ops.extend_from_slice(b"\\("),
                b')' => text_ops.extend_from_slice(b"\\)"),
                byte => text_ops.push(byte),
            }
        }
        text_ops.extend_from_slice(b") Tj\nT*\n");
    }
    text_ops.extend_from_slice(b"ET");
    let stream = text_ops;

    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut stream_object = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
    stream_object.extend(stream);
    stream_object.extend_from_slice(b"\nendstream");
    objects.push(stream_object);

    let mut content = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(content.len());
        content.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        content.extend_from_slice(object);
        content.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = content.len();
    content.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    content.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        content.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    content.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    content
}

fn wrap_my_voice_pdf_text(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if current.is_empty() {
            current.push_str(word);
        } else if current.chars().count() + 1 + word.chars().count() <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn is_special_type(question_type: QuestionType) -> bool {
    matches!(
        question_type,
        QuestionType::Video
            | QuestionType::Audio
            | QuestionType::VocabularyFlashcard
            | QuestionType::DiscussionBoard
            | QuestionType::SelfCheck
    )
}

fn is_supported_answer_type(question_type: QuestionType) -> bool {
    matches!(
        question_type,
        QuestionType::SingleChoice
            | QuestionType::MultipleChoice
            | QuestionType::FillIn
            | QuestionType::Text
            | QuestionType::Sorting
            | QuestionType::BankedCloze
            | QuestionType::VocabularyTest
            | QuestionType::DropdownSelect
            | QuestionType::ListeningFillIn
            | QuestionType::ListeningChoice
            | QuestionType::VideoChoice
            | QuestionType::TrueFalse
            | QuestionType::MyVoiceText
            | QuestionType::Matching
            | QuestionType::ParagraphMatch
    )
}

fn answer_for_question(response: &str, question: &Question, total: usize) -> String {
    let numbered = answer_parse::extract_answer_by_number(response, question.number);
    if !numbered.trim().is_empty() {
        return numbered;
    }
    if total == 1 {
        return answer_parse::clean_direct_text_answer(response);
    }
    let lines: Vec<&str> = response
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    question
        .number
        .checked_sub(1)
        .and_then(|index| lines.get(index))
        .map(|line| answer_parse::clean_extracted_answer(line))
        .unwrap_or_default()
}

fn answer_for_publish_question(
    response: &str,
    question: &Question,
    local_index: usize,
    total: usize,
) -> String {
    let numbered = answer_parse::extract_answer_by_number(response, question.number);
    if !numbered.trim().is_empty() {
        return numbered;
    }
    if total == 1 {
        return answer_parse::clean_direct_text_answer(response);
    }
    response
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .nth(local_index)
        .map(answer_parse::clean_extracted_answer)
        .unwrap_or_default()
}

fn page_fingerprint(url: &str, directions: &str, questions: &[Question]) -> String {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    directions.hash(&mut hasher);
    for question in questions {
        question.number.hash(&mut hasher);
        question.q_type.hash(&mut hasher);
        question.text.hash(&mut hasher);
        for option in &question.options {
            option.letter.hash(&mut hasher);
            option.text.hash(&mut hasher);
        }
    }
    format!("{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use unipus_browser::{FakeDriver, FakeElement, ScriptValue};

    use super::*;

    #[derive(Default)]
    struct RecordingOpener {
        opened: Vec<String>,
    }

    impl TaskOpener for RecordingOpener {
        fn open_task(&mut self, task: &TaskInfo, _timeout: Duration) -> Result<(), String> {
            self.opened.push(task.l1_title.clone());
            Ok(())
        }
    }

    struct FixedAnswerer {
        answer: String,
        calls: AtomicUsize,
    }

    impl SolverAnswerer for FixedAnswerer {
        fn is_available(&self) -> bool {
            true
        }

        fn answer(&self, _prompt: &str, _stop: &StopToken) -> Option<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Some(self.answer.clone())
        }
    }

    fn test_solver_with_tts(driver: FakeDriver, answer: &str) -> Solver {
        Solver::with_answerer_and_speech(
            Arc::new(driver),
            Arc::new(FixedAnswerer {
                answer: answer.to_owned(),
                calls: AtomicUsize::new(0),
            }),
            Arc::new(TtsEngine::new("edge", "", "", "+0%")),
        )
    }
    fn test_solver(driver: FakeDriver, answer: &str) -> Solver {
        test_solver_from_driver(Arc::new(driver), answer)
    }

    fn test_solver_from_driver(driver: Arc<dyn Driver>, answer: &str) -> Solver {
        Solver::with_answerer(
            driver,
            Arc::new(FixedAnswerer {
                answer: answer.to_owned(),
                calls: AtomicUsize::new(0),
            }),
        )
    }

    #[test]
    fn production_solver_keeps_configured_record_skip_mode() {
        let config = Config {
            skip_record_mode: SkipRecordMode::FollowAloud,
            ..Config::default()
        };
        let solver = Solver::new(Arc::new(FakeDriver::new()), config);

        assert_eq!(solver.skip_record_mode, SkipRecordMode::FollowAloud);
    }

    #[test]
    fn stop_token_is_shared_with_browser_adapters_across_reset() {
        let solver = test_solver(FakeDriver::new(), "A");
        let browser_stop = solver.stop_token();
        solver.request_stop();
        assert!(browser_stop.is_cancelled());

        solver.clear_stop();

        assert!(!browser_stop.is_cancelled());
        solver.request_stop();
        assert!(browser_stop.is_cancelled());
    }

    #[test]
    fn read_intent_does_not_request_an_ai_speaking_script() {
        let solver = test_solver(FakeDriver::new(), "unused");
        let mut question = Question::new(1, "Read the passage.", QuestionType::Record, None);
        question.speaking_intent = Some(SpeakingIntent::Read);

        assert_eq!(
            solver
                .resolve_recording_script(&mut question, &StopToken::new())
                .unwrap(),
            ""
        );
    }

    #[test]
    fn unknown_intent_can_be_classified_into_an_answer_script() {
        let solver = test_solver(
            FakeDriver::new(),
            r#"{"mode":"answer","script":"I enjoy learning English with my friends."}"#,
        );
        let mut question = Question::new(
            1,
            "Talk about how you learn English.",
            QuestionType::Record,
            None,
        );
        question.speaking_intent = Some(SpeakingIntent::Unknown);

        let answer = solver
            .resolve_recording_script(&mut question, &StopToken::new())
            .unwrap();

        assert_eq!(answer, "I enjoy learning English with my friends.");
        assert_eq!(question.speaking_intent, Some(SpeakingIntent::Answer));
    }

    #[test]
    fn answer_intent_requests_a_ready_to_read_script() {
        let solver = test_solver_with_tts(FakeDriver::new(), "I enjoy learning English.");
        let mut question = Question::new(
            1,
            "Describe a useful study habit.",
            QuestionType::Record,
            None,
        );
        question.speaking_intent = Some(SpeakingIntent::Answer);

        assert_eq!(
            solver
                .resolve_recording_script(&mut question, &StopToken::new())
                .unwrap(),
            "I enjoy learning English."
        );
    }

    #[test]
    fn extracts_numbered_and_plain_single_question_answers() {
        let q = Question::new(2, "", QuestionType::SingleChoice, None);
        assert_eq!(answer_for_question("1. A\n2. C", &q, 2), "C");
        assert_eq!(
            answer_for_question(
                "答案：B",
                &Question::new(1, "", QuestionType::Text, None),
                1
            ),
            "B"
        );
    }

    #[test]
    fn publish_answer_fallback_uses_group_local_line_for_global_question_numbers() {
        let first = Question::new(4, "", QuestionType::SingleChoice, None);
        let second = Question::new(5, "", QuestionType::SingleChoice, None);
        assert_eq!(answer_for_publish_question("A\nB", &first, 0, 2), "A");
        assert_eq!(answer_for_publish_question("A\nB", &second, 1, 2), "B");
    }

    #[test]
    fn publish_solver_answers_and_confirms_a_scoped_question_group() {
        let mut driver = FakeDriver::new();
        driver.set_url("https://ucontent.unipus.cn/publishpc_default");
        let _frame = driver.add_element(
            "iframe#ipublish-pc-book-easy-iframe",
            FakeElement::new("iframe", "").attr("src", "https://ipub.unipus.cn/book#block-1"),
        );
        let group = driver.add_element(
            "[data-ipublish-question-group-type]",
            FakeElement::new("section", "Choose the correct answer")
                .attr("data-ipublish-question-group-type", "single_choice_group"),
        );
        let question = driver.add_child(
            group,
            "[data-question-id]",
            FakeElement::new("div", "Choose the correct answer").attr("data-question-id", "q1"),
        );
        driver.add_child(
            question,
            ".editor-content",
            FakeElement::new("div", "Choose the correct answer"),
        );
        let row_a = driver.add_child(
            question,
            "[class*='strongListView']",
            FakeElement::new("div", ""),
        );
        let option_a = driver.add_child(
            row_a,
            "[class*='strongItem']",
            FakeElement::new("span", "A."),
        );
        driver.add_child(
            row_a,
            ".editor-content",
            FakeElement::new("div", "First choice"),
        );
        let row_b = driver.add_child(
            question,
            "[class*='strongListView']",
            FakeElement::new("div", ""),
        );
        driver.add_child(
            row_b,
            "[class*='strongItem']",
            FakeElement::new("span", "B."),
        );
        driver.add_child(
            row_b,
            ".editor-content",
            FakeElement::new("div", "Second choice"),
        );
        let submit = driver.add_child(
            group,
            "[data-ipublish-event-type='question-submit']",
            FakeElement::new("button", "提交").attr("data-click-text", "已提交"),
        );
        let _ = (option_a, submit);
        driver.on_script(|script, _args| {
            if script == "return window !== window.top;" {
                return Ok(ScriptValue::Json(serde_json::json!(false)));
            }
            if script.contains("const anchor = arguments[0]") {
                return Ok(ScriptValue::Json(serde_json::json!({
                    "document_url": "https://ipub.unipus.cn/book",
                    "start_anchor": "block-1",
                    "title": "Quiz",
                    "block_only": true
                })));
            }
            if script.contains("const [url, startId, endId") {
                return Ok(ScriptValue::Json(serde_json::json!(true)));
            }
            Ok(ScriptValue::Json(serde_json::json!(true)))
        });

        let driver = Arc::new(driver);
        let solver = test_solver_from_driver(driver.clone(), "A");
        let report = solver.solve_current_page().unwrap();

        assert_eq!(report.question_count, 1);
        assert_eq!(report.answered_count, 1);
        assert!(report.submitted);
        assert!(driver.frames.lock().unwrap().is_empty());
    }

    #[test]
    fn publish_vocabulary_group_fast_skip_keeps_task_unconfirmed() {
        let mut driver = FakeDriver::new();
        driver.set_url("https://ucontent.unipus.cn/publishpc_default");
        driver.add_element(
            "iframe#ipublish-pc-book-easy-iframe",
            FakeElement::new("iframe", "").attr("src", "https://ipub.unipus.cn/book#block-1"),
        );
        driver.add_element(
            "[data-ipublish-question-group-type]",
            FakeElement::new("section", "Vocabulary pronunciation")
                .attr("data-ipublish-question-group-type", "vocabulary_group"),
        );
        driver.on_script(|script, _args| {
            if script == "return window !== window.top;" {
                return Ok(ScriptValue::Json(serde_json::json!(false)));
            }
            if script.contains("const anchor = arguments[0]") {
                return Ok(ScriptValue::Json(serde_json::json!({
                    "document_url": "https://ipub.unipus.cn/book",
                    "start_anchor": "block-1",
                    "title": "Vocabulary pronunciation",
                    "block_only": true
                })));
            }
            if script.contains("const [url, startId, endId") {
                return Ok(ScriptValue::Json(serde_json::json!(true)));
            }
            Ok(ScriptValue::Json(serde_json::json!(true)))
        });

        let driver = Arc::new(driver);
        let solver = test_solver_from_driver(driver.clone(), "A")
            .with_skip_record_mode(SkipRecordMode::FollowAloud);
        let report = solver.solve_current_page().unwrap();

        assert_eq!(report.question_count, 1);
        assert_eq!(report.answered_count, 0);
        assert!(!report.submitted);
        assert!(driver.frames.lock().unwrap().is_empty());
    }

    #[test]
    fn publish_solver_fails_closed_for_unsupported_group_and_resets_iframe() {
        let mut driver = FakeDriver::new();
        driver.set_url("https://ucontent.unipus.cn/publishpc_default");
        driver.add_element(
            "iframe#ipublish-pc-book-easy-iframe",
            FakeElement::new("iframe", "").attr("src", "https://ipub.unipus.cn/book#block-1"),
        );
        driver.add_element(
            "[data-ipublish-question-group-type]",
            FakeElement::new("section", "Oral practice").attr(
                "data-ipublish-question-group-type",
                "ai_oral_practice_group",
            ),
        );
        driver.on_script(|script, _args| {
            if script == "return window !== window.top;" {
                return Ok(ScriptValue::Json(serde_json::json!(false)));
            }
            if script.contains("const anchor = arguments[0]") {
                return Ok(ScriptValue::Json(serde_json::json!({
                    "document_url": "https://ipub.unipus.cn/book",
                    "start_anchor": "block-1",
                    "title": "Oral practice",
                    "block_only": true
                })));
            }
            if script.contains("const [url, startId, endId") {
                return Ok(ScriptValue::Json(serde_json::json!(true)));
            }
            Ok(ScriptValue::Json(serde_json::json!(true)))
        });
        let driver = Arc::new(driver);
        let solver = test_solver_from_driver(driver.clone(), "A");

        let error = solver.solve_current_page().unwrap_err();

        assert!(format!("{error:#}").contains("尚无 Rust 执行流程"));
        assert!(driver.frames.lock().unwrap().is_empty());
        assert_eq!(
            solver
                .publish_iframe_depth
                .load(std::sync::atomic::Ordering::Acquire),
            0
        );
    }

    #[test]
    fn my_voice_pdf_is_valid_and_escapes_text() {
        let pdf = my_voice_pdf_bytes("Hello (U Campus)\\students — welcome, café.");
        let text = String::from_utf8_lossy(&pdf);

        assert!(pdf.starts_with(b"%PDF-1.4\n"));
        assert!(text.contains("(Hello \\(U Campus\\)\\\\students ? welcome, caf"));
        assert!(pdf.windows(5).any(|window| window == b"caf\xe9."));
        assert!(text.contains("xref\n0 6\n"));
        let xref_offset = pdf
            .windows(5)
            .position(|window| window == b"xref\n")
            .expect("PDF 应包含 xref 表");
        let startxref = b"startxref\n";
        let offset_start = pdf
            .windows(startxref.len())
            .rposition(|window| window == startxref)
            .map(|index| index + startxref.len())
            .expect("PDF 应包含 startxref");
        let offset_end = offset_start
            + pdf[offset_start..]
                .iter()
                .position(|byte| *byte == b'\n')
                .expect("startxref 应以换行结束");
        let declared_xref = std::str::from_utf8(&pdf[offset_start..offset_end])
            .expect("xref 偏移应为 ASCII")
            .parse::<usize>()
            .expect("PDF 应包含有效 xref 偏移");
        assert_eq!(declared_xref, xref_offset);
        assert!(text.ends_with("%%EOF\n"));
    }

    #[test]
    fn my_voice_upload_waits_for_platform_confirmation_and_removes_temp_pdf() {
        let status_calls = Arc::new(AtomicUsize::new(0));
        let status_counter = Arc::clone(&status_calls);
        let mut driver = FakeDriver::new();
        let container = driver.add_element(
            ".question-common-abs-container",
            FakeElement::new("div", "My voice upload"),
        );
        driver.add_child(
            container,
            ".question-multi-file-upload input[type='file']",
            FakeElement::new("input", "").attr("type", "file"),
        );
        driver.on_script(move |script, _args| {
            assert!(script.contains(".media-status-done"));
            let call = status_counter.fetch_add(1, Ordering::SeqCst);
            let status = if call == 0 {
                serde_json::json!({
                    "has_item": false,
                    "uploading": false,
                    "toast_success": false,
                    "toast_fail": false,
                    "fallback": false
                })
            } else if call == 1 {
                serde_json::json!({
                    "has_item": true,
                    "uploading": true,
                    "toast_success": false,
                    "toast_fail": false,
                    "fallback": false
                })
            } else {
                serde_json::json!({
                    "has_item": true,
                    "uploading": false,
                    "toast_success": true,
                    "toast_fail": false,
                    "fallback": false
                })
            };
            Ok(ScriptValue::Json(status))
        });

        let driver = Arc::new(driver);
        let solver = test_solver_from_driver(driver.clone(), "A");
        let question = Question::new(
            1,
            "Write an introduction",
            QuestionType::MyVoiceText,
            Some(container.into()),
        );

        solver
            .upload_my_voice_answer_file(&question, "Hello from Rust.", &StopToken::new())
            .unwrap();

        assert_eq!(status_calls.load(Ordering::SeqCst), 3);
        let upload = driver
            .call_log()
            .into_iter()
            .find(|call| call.starts_with("upload_file "))
            .expect("应选择生成的 PDF");
        let path = upload.split_once(' ').unwrap().1.split_once(' ').unwrap().1;
        assert!(!std::path::Path::new(path).exists());
    }

    #[test]
    fn my_voice_upload_failure_keeps_the_task_unfinished() {
        let status_calls = Arc::new(AtomicUsize::new(0));
        let status_counter = Arc::clone(&status_calls);
        let mut driver = FakeDriver::new();
        let container = driver.add_element(
            ".question-common-abs-container",
            FakeElement::new("div", "My voice upload"),
        );
        driver.add_child(
            container,
            ".question-multi-file-upload input[type='file']",
            FakeElement::new("input", "").attr("type", "file"),
        );
        driver.on_script(move |_script, _args| {
            let call = status_counter.fetch_add(1, Ordering::SeqCst);
            Ok(ScriptValue::Json(if call == 0 {
                serde_json::json!({"has_item": false})
            } else {
                serde_json::json!({"has_item": true, "toast_fail": true})
            }))
        });

        let solver = test_solver_from_driver(Arc::new(driver), "A");
        let question = Question::new(
            1,
            "Write an introduction",
            QuestionType::MyVoiceText,
            Some(container.into()),
        );

        let error = solver
            .upload_my_voice_answer_file(&question, "Hello from Rust.", &StopToken::new())
            .unwrap_err();

        assert!(error.to_string().contains("附件上传失败"));
        assert_eq!(status_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn refuses_pages_with_no_parseable_questions() {
        let driver = FakeDriver::new();
        let solver = test_solver(driver, "A");
        let error = solver.solve_current_page().unwrap_err().to_string();
        assert!(error.contains("没有发现可处理的题目"));
        assert_eq!(
            *solver
                .last_outcome
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            SolverOutcome::Failed
        );
    }

    #[test]
    fn configured_follow_aloud_skip_does_not_record_or_confirm_completion() {
        let driver = FakeDriver::new();
        driver.set_url("https://ucontent.unipus.cn/course-v2:book/courseware/task");
        let container = driver.add_element(
            ".layoutBody-container",
            FakeElement::new("div", "Role play practice"),
        );
        driver.add_child(
            container,
            ".role-play-wrapper",
            FakeElement::new("div", "Role play"),
        );
        let driver = Arc::new(driver);
        let solver = test_solver_from_driver(driver.clone(), "A")
            .with_skip_record_mode(SkipRecordMode::FollowAloud);

        let report = solver.solve_current_page().unwrap();

        assert_eq!(report.question_count, 1);
        assert_eq!(report.answered_count, 0);
        assert!(!report.submitted);
        assert!(driver
            .call_log()
            .iter()
            .all(|call| !call.starts_with("execute_async_script") && !call.starts_with("click ")));
    }

    #[test]
    fn batch_keeps_failed_tasks_and_continues_to_later_tasks() {
        let solver = test_solver(FakeDriver::new(), "A");
        let mut opener = RecordingOpener::default();
        let mut tasks = [
            TaskInfo {
                l1_title: "Quiz A".into(),
                display: "Unit 1 · Quiz A".into(),
                status: crate::catalog::TaskStatus::Todo,
                ..TaskInfo::default()
            },
            TaskInfo {
                l1_title: "Quiz B".into(),
                display: "Unit 1 · Quiz B".into(),
                status: crate::catalog::TaskStatus::Todo,
                ..TaskInfo::default()
            },
        ];

        let report = solver.process_tasks(&mut opener, &mut tasks);

        assert_eq!(opener.opened, ["Quiz A", "Quiz B"]);
        assert_eq!(report.total, 2);
        assert_eq!(report.completed, 0);
        assert_eq!(report.failed, 2);
        assert!(!report.aborted);
        assert!(tasks
            .iter()
            .all(|task| task.status == crate::catalog::TaskStatus::Todo));
    }

    #[test]
    fn batch_stop_preserves_all_unopened_tasks() {
        let solver = test_solver(FakeDriver::new(), "A");
        solver.request_stop();
        let mut opener = RecordingOpener::default();
        let mut tasks = [TaskInfo {
            l1_title: "Quiz A".into(),
            status: crate::catalog::TaskStatus::Todo,
            ..TaskInfo::default()
        }];

        let report = solver.process_tasks(&mut opener, &mut tasks);

        assert!(report.stopped);
        assert_eq!(report.results.len(), 0);
        assert!(opener.opened.is_empty());
        assert_eq!(tasks[0].status, crate::catalog::TaskStatus::Todo);
    }

    #[test]
    fn unconfirmed_submission_does_not_mark_task_done() {
        let mut task = TaskInfo {
            display: "Unit 1 · Practice".into(),
            status: crate::catalog::TaskStatus::Todo,
            status_text: "未开始".into(),
            ..TaskInfo::default()
        };
        let solve_report = SolveReport {
            page_url: "https://ucloud.unipus.cn/task".into(),
            question_count: 1,
            answered_count: 1,
            special_handled_count: 0,
            submitted: false,
        };

        let display = task.display.clone();
        let (status, detail) = mark_task_after_solve(&mut task, &solve_report, &display);

        assert_eq!(status, TaskRunStatus::Unconfirmed);
        assert_eq!(task.status, crate::catalog::TaskStatus::Unknown);
        assert_eq!(task.status_text, "待确认");
        assert_eq!(task.skip_reason.as_deref(), Some("unverified"));
        assert_eq!(task.unverified_reason.as_deref(), Some("platform"));
        assert_eq!(detail, "页面处理完成，课程目录进度尚未核对");
    }

    #[test]
    fn my_voice_without_a_file_input_stays_unfinished() {
        let driver = FakeDriver::new();
        let root = driver.add_element(
            ".layoutBody-container",
            FakeElement::new("div", "My voice record and upload"),
        );
        driver.add_child(
            root,
            ".question-multi-file-upload",
            FakeElement::new("div", "My voice record and upload"),
        );
        let _input = driver.add_child(
            root,
            "textarea[placeholder*='输入文字作答']",
            FakeElement::new("textarea", ""),
        );
        let solver = test_solver(driver, "A");
        let error = solver.solve_current_page().unwrap_err();
        assert!(format!("{error:#}").contains("My Voice 附件输入框未找到"));
    }
}
