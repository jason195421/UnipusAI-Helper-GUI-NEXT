//! 页面题目解析（规格 §3）：发现题目容器，按策略链把每个容器解析为 Question。
//!
//! 与 Python `QuestionParser` 等价：
//! - 容器发现走 17 步优先级链（`containers::find_containers`），命中即返回；
//! - 每个容器按规格 §3.1 的固定顺序询问 23 个策略，首个 `can_parse` 为真且 `parse` 产出 Question 者胜出；
//! - 页面元素失效（Stale）时整体重试一次。
//!
//! 日志沿用 Python 的 print 文案，改为 tracing。

pub mod checklist;
pub mod cloze;
pub mod common;
pub mod containers;
pub mod matching;
pub mod media;
pub mod record;
mod scripts;
pub mod text_input;
use tracing::{debug, info, warn};
use unipus_browser::{Driver, DriverError, DriverResult, ElementId as WebEl};
use unipus_core::model::{Question, QuestionType};

use crate::stop::StopToken;
use crate::webdriver::Helper;

/// 单个题目容器的解析上下文。
pub struct ParseContext<'a> {
    pub driver: &'a dyn Driver,
    pub helper: &'a Helper<'a>,
    /// 当前题目容器。
    pub container: WebEl,
    /// 题号（从 1 起）。
    pub number: usize,
    /// 页面级 Directions。
    pub directions: String,
}

/// 题型解析策略（Python QuestionParserStrategy）。
pub trait ParseStrategy: Send + Sync {
    /// 策略名（对应 Python 类名去掉 Strategy 后缀）。
    fn name(&self) -> &'static str;
    /// 能否处理该容器。
    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool;
    /// 解析；无法产出题目时返回 None，交给下一个策略。
    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question>;
}

/// 默认策略链（顺序即规格 §3.1 分派顺序，首个命中者胜出）。
pub fn default_strategies() -> Vec<Box<dyn ParseStrategy + Send + Sync>> {
    vec![
        Box::new(record::RolePlayStrategy),
        Box::new(matching::ParagraphMatchingStrategy),
        Box::new(record::VocabularyReadAloudStrategy),
        Box::new(record::OralAloudStrategy),
        Box::new(record::VideoDubStrategy),
        Box::new(media::VideoStrategy),
        Box::new(media::AudioStrategy),
        Box::new(media::DiscussionBoardStrategy),
        Box::new(record::RecordStrategy),
        Box::new(checklist::ChecklistStrategy),
        Box::new(checklist::SelfCheckStrategy),
        Box::new(checklist::SortingStrategy),
        Box::new(checklist::VocabularyFlashcardStrategy),
        Box::new(checklist::VocabularyTestStrategy),
        Box::new(cloze::DropdownSelectStrategy),
        Box::new(cloze::BankedClozeStrategy),
        Box::new(matching::MatchingStrategy),
        Box::new(cloze::ListeningFillInStrategy),
        Box::new(text_input::StandardChoiceStrategy),
        Box::new(text_input::MyVoiceTextStrategy),
        Box::new(text_input::TextInputStrategy),
        Box::new(text_input::FillInStrategy),
        Box::new(text_input::GenericReplyStrategy),
    ]
}

/// 页面题目解析器。
pub struct QuestionParser<'a> {
    pub driver: &'a dyn Driver,
    pub stop: &'a StopToken,
    /// 解析失败/非交互但带作答控器的容器描述（Python `incomplete` 标志）。
    pub incomplete: Vec<String>,
    /// 解析为非交互题目或 None 且没有作答控件的容器描述（Python `non_answer_containers` 计数）。
    pub non_answer_containers: Vec<String>,
    /// 驱动辅助（策略共用）。
    helper: Helper<'a>,
    strategies: Vec<Box<dyn ParseStrategy + Send + Sync>>,
}

impl<'a> QuestionParser<'a> {
    pub fn new(driver: &'a dyn Driver, stop: &'a StopToken) -> Self {
        Self {
            driver,
            stop,
            incomplete: Vec::new(),
            non_answer_containers: Vec::new(),
            helper: Helper::new(driver),
            strategies: default_strategies(),
        }
    }

    /// 当前策略链。
    pub fn strategies(&self) -> &[Box<dyn ParseStrategy + Send + Sync>] {
        &self.strategies
    }

    /// 解析整页：返回 (题目列表, 页面 Directions)。元素失效时重新获取一次（Python parse_all）。
    pub fn parse_all(&mut self) -> DriverResult<(Vec<Question>, String)> {
        match self.parse_all_once() {
            Err(DriverError::Stale) => {
                info!("页面已更新，重新获取题目");
                self.parse_all_once()
            }
            other => other,
        }
    }

    /// 单轮解析（Python _parse_all_once）。
    fn parse_all_once(&mut self) -> DriverResult<(Vec<Question>, String)> {
        self.incomplete.clear();
        self.non_answer_containers.clear();

        if containers::is_discussion_board_page(self.driver) {
            debug!("检测到讨论板页面，交给发帖处理器");
            let element = common::find_first(self.driver, None, "body");
            let topic = common::first_non_empty_text(
                self.driver,
                &[".ds-discussion-title", ".discussion-title"],
                None,
            );
            let text = if topic.is_empty() {
                "讨论区发帖".to_owned()
            } else {
                topic
            };
            let question = Question::new(
                1,
                text,
                QuestionType::DiscussionBoard,
                common::to_core(element),
            );
            return Ok((vec![question], String::new()));
        }

        let containers = containers::find_containers(self.driver, &self.helper);
        let directions = containers::extract_directions_from_page(self.driver);
        debug!(
            count = containers.len(),
            "找到 {} 个题目容器",
            containers.len()
        );

        let mut questions = Vec::new();
        for (index, container) in containers.iter().copied().enumerate() {
            let number = index + 1;
            if self.stop.is_cancelled() {
                return Ok((Vec::new(), directions));
            }
            if !matches!(common::is_really_visible(self.driver, container), Ok(true)) {
                debug!("容器 {} 不可见，跳过", number);
                continue;
            }
            match self.parse_single(container, number, &directions) {
                Ok(Some(question)) => {
                    if question.is_interactive() {
                        debug!(
                            "题目 {}: {} - {}...",
                            number,
                            question.q_type.name(),
                            common::head_chars(question.text.trim(), 50)
                        );
                        questions.push(question);
                    } else {
                        debug!("题目 {} 非交互类型: {}", number, question.q_type.name());
                        self.account_non_answer(container, number, question.q_type.name());
                    }
                }
                Ok(None) => {
                    debug!("容器 {} 解析为None", number);
                    self.account_non_answer(container, number, "None");
                }
                Err(DriverError::Stale) => return Err(DriverError::Stale),
                Err(err) => {
                    warn!(
                        "解析容器 {} 失败: {}",
                        number,
                        common::head_chars(&err.to_string(), 50)
                    );
                    if common::has_answer_widgets(self.driver, container) {
                        self.incomplete.push(format!("容器 {number}: 解析异常"));
                    }
                }
            }
        }
        Ok((questions, directions))
    }

    /// 非交互题目 / 解析为 None 的容器：有作答控件计入 incomplete，否则计入 non_answer_containers。
    fn account_non_answer(&mut self, container: WebEl, number: usize, q_type: &str) {
        if common::has_answer_widgets(self.driver, container) {
            self.incomplete.push(format!("容器 {number}: {q_type}"));
        } else {
            self.non_answer_containers
                .push(format!("容器 {number}: {q_type}"));
        }
    }

    /// 单容器解析（Python _parse_single）：按策略链逐个询问；容器失效时向上传播 Stale。
    fn parse_single(
        &self,
        container: WebEl,
        number: usize,
        directions: &str,
    ) -> DriverResult<Option<Question>> {
        let ctx = ParseContext {
            driver: self.driver,
            helper: &self.helper,
            container,
            number,
            directions: directions.to_owned(),
        };
        for strategy in &self.strategies {
            if self.stop.is_cancelled() {
                return Ok(None);
            }
            // Python 依靠 StaleElementReferenceException 向上传播；这里在每个策略前探测容器是否仍然有效。
            if matches!(self.driver.tag_name(container), Err(DriverError::Stale)) {
                return Err(DriverError::Stale);
            }
            if strategy.can_parse(&ctx) {
                debug!("使用策略: {}", strategy.name());
                if let Some(question) = strategy.parse(&ctx) {
                    debug!("解析成功: {}", question.q_type.name());
                    return Ok(Some(question));
                }
                debug!("策略返回None");
            }
        }
        debug!("没有匹配的策略");
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use unipus_browser::fake::{FakeDriver, FakeElement};
    use unipus_core::model::QuestionType;

    use super::*;

    fn no_sleep(_: std::time::Duration) {}

    #[test]
    fn strategy_order_follows_spec() {
        let names: Vec<&str> = default_strategies()
            .iter()
            .map(|strategy| strategy.name())
            .collect();
        assert_eq!(names.len(), 23);
        assert_eq!(
            names,
            vec![
                "RolePlay",
                "ParagraphMatching",
                "VocabularyReadAloud",
                "OralAloud",
                "VideoDub",
                "Video",
                "Audio",
                "DiscussionBoard",
                "Record",
                "Checklist",
                "SelfCheck",
                "Sorting",
                "VocabularyFlashcard",
                "VocabularyTest",
                "DropdownSelect",
                "BankedCloze",
                "Matching",
                "ListeningFillIn",
                "StandardChoice",
                "MyVoiceText",
                "TextInput",
                "FillIn",
                "GenericReply",
            ]
        );
    }

    #[test]
    fn discussion_board_page_yields_single_question() {
        let driver = FakeDriver::new();
        driver.add_element(".discussion-view", FakeElement::new("div", ""));
        driver.add_element(
            ".discussion-title",
            FakeElement::new("div", " Unit 3 Discussion "),
        );
        let body = driver.add_element("body", FakeElement::new("body", ""));
        let stop = StopToken::new();
        let mut parser = QuestionParser::new(&driver, &stop);
        let (questions, directions) = parser.parse_all().unwrap();
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].q_type, QuestionType::DiscussionBoard);
        assert_eq!(questions[0].text, "Unit 3 Discussion");
        assert_eq!(questions[0].element.map(|e| e.0), Some(body.0));
        assert_eq!(directions, "");
    }

    #[test]
    fn cancelled_stop_returns_no_questions() {
        let driver = FakeDriver::new();
        driver.add_element(".layoutBody-container", FakeElement::new("div", "reply"));
        let stop = StopToken::new();
        stop.cancel();
        let mut parser = QuestionParser::new(&driver, &stop);
        let (questions, _) = parser.parse_all().unwrap();
        assert!(questions.is_empty());
    }

    #[test]
    fn helper_is_shared_with_context() {
        let driver = FakeDriver::new();
        let stop = StopToken::new();
        let parser = QuestionParser::new(&driver, &stop);
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let ctx = ParseContext {
            driver: &driver,
            helper: &helper,
            container: unipus_browser::ElementId(1),
            number: 1,
            directions: String::new(),
        };
        assert_eq!(ctx.number, 1);
        assert_eq!(parser.strategies().len(), 23);
    }
}
