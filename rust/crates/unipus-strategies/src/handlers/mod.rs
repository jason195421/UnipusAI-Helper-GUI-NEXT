//! 内容处理器（原项目 ContentHandler 系列，UnipusAI_Helper.py:10342-11589）。
//!
//! Python 里每个处理器自己持有 driver / ai_client / stop_requested；Rust 版把运行环境收进
//! [`HandlerContext`]（驱动、元素工具、停止令牌、页面 URL、日志回调、当前题目），
//! 处理器只保留跨题状态（讨论板发帖记录、视频转写缓存），因此可以随题复用。
//!
//! 网络能力（讨论板 AI 生成、视频弹窗 AI 分析、视频音频转写）抽象成 trait 由上层注入，
//! 本模块不含 async、不依赖具体 LLM 客户端，用 FakeDriver 即可覆盖全部分支。

pub mod audio;
pub mod discussion;
pub mod flashcard;
pub mod prefetch;
pub mod score;
pub mod self_check;
pub mod video;

pub use audio::AudioHandler;
pub use discussion::{DiscussionBoardHandler, DiscussionComposer};
pub use flashcard::FlashcardHandler;
pub use prefetch::{AnswerPrefetch, PrefetchCache, PrefetchSource};
pub use score::{
    describe_directory_page_state, dismiss_known_info_overlays, extract_page_score,
    format_webdriver_error, wait_for_unit_container, DirectoryPageState,
};
pub use self_check::SelfCheckHandler;
pub use video::{PopupAnalyzer, VideoHandler, VideoTranscriber};

use unipus_browser::ElementId as BrowserElementId;
use unipus_core::model::{Question, QuestionType};

use crate::stop::StopToken;
use crate::webdriver::Helper;

/// 处理结果。Python 统一返回 bool：true → `Done`；false 按原因细分为下列三种。
#[derive(Debug, Clone, PartialEq)]
pub enum HandleOutcome {
    /// 处理完成。
    Done,
    /// 未执行或被停止令牌打断（可恢复，重新运行时继续）。
    Skipped,
    /// 未完成，保留任务以便重试。
    Failed(String),
    /// 需要人工介入（人机验证、限流等）。
    NeedsManual(String),
}

/// 处理器运行环境。
pub struct HandlerContext<'a> {
    pub driver: &'a dyn unipus_browser::Driver,
    pub helper: &'a Helper<'a>,
    pub stop: &'a StopToken,
    pub page_url: String,
    pub log: &'a dyn Fn(&str),
    /// 当前题目；Python 的 can_handle 依据 `question.q_type`，因此上下文必须携带题目。
    pub question: Option<&'a Question>,
}

impl<'a> HandlerContext<'a> {
    pub fn new(
        driver: &'a dyn unipus_browser::Driver,
        helper: &'a Helper<'a>,
        stop: &'a StopToken,
        page_url: impl Into<String>,
        log: &'a dyn Fn(&str),
        question: Option<&'a Question>,
    ) -> Self {
        Self {
            driver,
            helper,
            stop,
            page_url: page_url.into(),
            log,
            question,
        }
    }

    /// 当前题型（can_handle 的判断依据）。
    pub fn question_type(&self) -> Option<QuestionType> {
        self.question.map(|q| q.q_type)
    }

    /// 题容器句柄。
    pub fn question_element(&self) -> Option<BrowserElementId> {
        self.question
            .and_then(|q| q.element.map(BrowserElementId::from))
    }

    /// 取前 `n` 个字符（Python 的 `text[:n]` 按字符截断）。
    pub fn current_route(&self) -> String {
        self.driver
            .current_url()
            .unwrap_or_else(|_| self.page_url.clone())
    }
}

/// 处理器日志：同时送往上下文回调与 tracing。
#[macro_export]
macro_rules! handler_log {
    ($ctx:expr, $($arg:tt)*) => {{
        let __handler_message = format!($($arg)*);
        ($ctx.log)(__handler_message.as_str());
        tracing::info!(target: "unipus_strategies::handlers", "{}", __handler_message);
    }};
}

/// Python 的 `text[:n]`：按字符而非字节截断。
pub(crate) fn chars_head(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// 内容处理器（Python `ContentHandler`）。
pub trait ContentHandler: Send + Sync {
    /// 处理器名（日志用）。
    fn name(&self) -> &'static str;
    /// 是否负责当前题目。
    fn can_handle(&self, ctx: &HandlerContext<'_>) -> bool;
    /// 执行处理。
    fn handle(&self, ctx: &HandlerContext<'_>) -> unipus_browser::DriverResult<HandleOutcome>;
}

/// 默认处理器链，顺序与 Python 的注册顺序一致：讨论板 → 音频 → 自评 → 视频 → 闪卡。
pub fn default_handlers() -> Vec<Box<dyn ContentHandler + Send + Sync>> {
    vec![
        Box::new(DiscussionBoardHandler::default()),
        Box::new(AudioHandler::default()),
        Box::new(SelfCheckHandler::default()),
        Box::new(VideoHandler::default()),
        Box::new(FlashcardHandler::default()),
    ]
}

#[cfg(test)]
mod tests {
    use unipus_core::model::{Question, QuestionType};

    use super::*;

    #[test]
    fn default_handler_chain_follows_python_order() {
        let names: Vec<&str> = default_handlers().iter().map(|h| h.name()).collect();
        assert_eq!(
            names,
            [
                "discussion_board",
                "audio",
                "self_check",
                "video",
                "flashcard"
            ]
        );
    }

    #[test]
    fn context_exposes_question_type_and_element() {
        let driver = unipus_browser::FakeDriver::new();
        let helper = Helper::new(&driver);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let element = unipus_core::model::ElementId(9);
        let question = Question::new(1, "video", QuestionType::Video, Some(element));
        let ctx = HandlerContext::new(
            &driver,
            &helper,
            &stop,
            "about:blank",
            &log,
            Some(&question),
        );
        assert_eq!(ctx.question_type(), Some(QuestionType::Video));
        assert_eq!(ctx.question_element(), Some(BrowserElementId(9)));
        assert_eq!(ctx.current_route(), "about:blank");

        let empty = HandlerContext::new(&driver, &helper, &stop, "about:blank", &log, None);
        assert_eq!(empty.question_type(), None);
        assert_eq!(empty.question_element(), None);
    }

    #[test]
    fn chars_head_truncates_by_characters() {
        assert_eq!(chars_head("讨论板讨论板", 3), "讨论板");
        assert_eq!(chars_head("abc", 5), "abc");
    }
}
