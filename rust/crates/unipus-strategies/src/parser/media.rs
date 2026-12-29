//! 视频、音频与讨论板页面解析策略。

use unipus_core::model::{Question, QuestionType};

use super::{common, ParseContext, ParseStrategy};
use crate::webdriver::Helper;

/// 纯视频观看页。
pub struct VideoStrategy;

impl ParseStrategy for VideoStrategy {
    fn name(&self) -> &'static str {
        "Video"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        let has_video =
            ctx.has("video") || ctx.has(".video-js, .video-box, .question-video-player, video");
        if !has_video {
            return false;
        }
        if ctx.has(
            ".popupBox .question-common-abs-choice, .questionReplyBox .question-common-abs-choice",
        ) {
            return false;
        }
        !ctx.has(".question-common-abs-choice:not(.popupBox *), .question-common-abs-banked-cloze:not(.popupBox *), .question-inputbox:not(.popupBox *), .option-wrap:not(.popupBox *), .fe-scoop")
            && !ctx.has("input[type=\"text\"]:not(.ant-input)")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        Some(Question::new(
            ctx.number,
            "视频观看页面",
            QuestionType::Video,
            common::to_core(Some(ctx.container)),
        ))
    }
}

/// 只有音频素材、没有作答控件的页面。
pub struct AudioStrategy;

impl ParseStrategy for AudioStrategy {
    fn name(&self) -> &'static str {
        "Audio"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        const ANSWER_SELECTOR: &str = "video, textarea, input:not([type=\"hidden\"]), .fe-scoop, .question-common-abs-choice, .option, .option-wrap, .ant-radio-wrapper, .ant-checkbox-wrapper, .oral-paragraph-container, .oral-study-sentence";
        if ctx.has(ANSWER_SELECTOR)
            || !common::find_record_buttons(ctx.driver, Some(ctx.container)).is_empty()
        {
            return false;
        }
        ctx.has("audio[src]:not([src=\"\"]), audio source[src]")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut q = Question::new(
            ctx.number,
            "音频听读页面",
            QuestionType::Audio,
            common::to_core(Some(ctx.container)),
        );
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

impl AudioStrategy {
    /// 判断页面上的所有内容容器是否都是纯音频页。
    pub fn is_audio_only_page(driver: &dyn unipus_browser::Driver) -> bool {
        let helper = Helper::new(driver);
        let visible: Vec<_> = common::find_all(driver, None, ".layoutBody-container")
            .into_iter()
            .filter(|element| common::displayed_of(driver, *element))
            .collect();
        if visible.is_empty() {
            return false;
        }
        if common::has_any(driver, None, ".sequence-view, .sortable-list-wrapper, .question-common-abs-fill, .question-common-abs-choice, .question-common-abs-dropdown") { return false; }
        visible.iter().enumerate().all(|(index, container)| {
            let ctx = ParseContext {
                driver,
                helper: &helper,
                container: *container,
                number: index + 1,
                directions: String::new(),
            };
            AudioStrategy.can_parse(&ctx)
        })
    }
}

/// 讨论板页面本身不含普通题目作答控件。
pub struct DiscussionBoardStrategy;

impl ParseStrategy for DiscussionBoardStrategy {
    fn name(&self) -> &'static str {
        "DiscussionBoard"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        let discussion = [
            ".discussion-course-page-sdk",
            ".ds-discussion-reply",
            ".discussion-cloud-recordList-title",
        ]
        .iter()
        .any(|selector| ctx.has(selector));
        discussion && !ctx.has(".question-material-banked-cloze-reply, .question-common-abs-banked-cloze, .banked-options, .fe-scoop[data-scoop-index]")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        Some(Question::new(
            ctx.number,
            "讨论板页面（无需作答）",
            QuestionType::DiscussionBoard,
            common::to_core(Some(ctx.container)),
        ))
    }
}
