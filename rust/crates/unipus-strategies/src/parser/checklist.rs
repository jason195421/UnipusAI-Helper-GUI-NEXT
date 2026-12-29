//! 清单、自我评估、排序与词汇题解析策略。

use regex::Regex;
use unipus_browser::ElementId as WebEl;
use unipus_core::model::{BankedBlank, Question, QuestionOption, QuestionType};

use super::{common, ParseContext, ParseStrategy};
use crate::webdriver::selectors;

/// 页面上带 Got it 勾选框的词汇清单。
pub struct ChecklistStrategy;

impl ParseStrategy for ChecklistStrategy {
    fn name(&self) -> &'static str {
        "Checklist"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        ctx.container_text().to_lowercase().contains("got it")
            && ctx.has("table, .ant-table-tbody")
            && ctx.has(".anticon-border, [aria-label=\"border\"]")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut rows = Vec::new();
        for row in ctx.find_all("tr.ant-table-row") {
            if common::attr_of(ctx.driver, row, "class").contains("category-name") {
                continue;
            }
            let word = common::first_non_empty_text(ctx.driver, &[".content-text"], Some(row));
            let icon = common::find_first(ctx.driver, Some(row), "td:nth-child(2) .anticon");
            if !word.is_empty() && icon.is_some() {
                rows.push(BankedBlank {
                    index: Some(rows.len()),
                    label: word,
                    element: common::to_core(icon),
                    ..Default::default()
                });
            }
        }
        if rows.is_empty() {
            return None;
        }
        let mut q = Question::new(
            ctx.number,
            format!("自我评估清单（共{}项，全部标记 Got it）", rows.len()),
            QuestionType::SelfCheck,
            common::to_core(Some(ctx.container)),
        );
        q.banked_blanks = rows;
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

/// 页面上的 Self-check 清单。规格要求空行列表也返回题目。
pub struct SelfCheckStrategy;

impl ParseStrategy for SelfCheckStrategy {
    fn name(&self) -> &'static str {
        "SelfCheck"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        if !ctx.has(".ticket-view table, .ant-table-tbody")
            || !ctx.container_text().to_lowercase().contains("got it")
        {
            return false;
        }
        let direction = common::first_element_text(
            ctx.driver,
            &[".layout-direction-container, .abs-direction"],
            None,
        )
        .to_lowercase();
        [
            "check in the box",
            "you've learned",
            "you have learned",
            "self-assessment",
            "checklist",
        ]
        .iter()
        .any(|needle| direction.contains(needle))
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut rows = Vec::new();
        for row in ctx.find_all("tbody tr.ant-table-row:not(.category-name)") {
            let word = common::first_non_empty_text(ctx.driver, &[".content-text"], Some(row));
            let icon = common::find_first(ctx.driver, Some(row), "td:nth-child(2) .anticon");
            if !word.is_empty() && icon.is_some() {
                rows.push(BankedBlank {
                    index: Some(rows.len()),
                    label: word,
                    element: common::to_core(icon),
                    ..Default::default()
                });
            }
        }
        let mut q = Question::new(
            ctx.number,
            format!("Self-check 词汇勾选（共{}项）", rows.len()),
            QuestionType::SelfCheck,
            common::to_core(Some(ctx.container)),
        );
        q.banked_blanks = rows;
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

/// 按页面选项原有序号构造排序题。
pub struct SortingStrategy;

impl ParseStrategy for SortingStrategy {
    fn name(&self) -> &'static str {
        "Sorting"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        ctx.has(".sequence-view, .sortable-list-wrapper")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let fallback = Regex::new(r"(?s)^([A-Z])[\s.、)]*(.+)$").ok()?;
        let mut options = Vec::new();
        for (idx, element) in ctx
            .find_all(".sequence-reply-view-item-text")
            .into_iter()
            .enumerate()
        {
            let full_text = common::text_of(ctx.driver, element).trim().to_owned();
            if full_text.is_empty() {
                continue;
            }
            let spans = common::find_all(ctx.driver, Some(element), "span");
            let mut letter = String::new();
            let mut text = full_text.clone();
            if let Some(first) = spans.first() {
                letter = common::text_of(ctx.driver, *first)
                    .trim()
                    .replace('.', "")
                    .replace(')', "")
                    .replace('、', "")
                    .to_uppercase();
                if spans.len() > 1 {
                    text = common::text_of(ctx.driver, spans[1]).trim().to_owned();
                }
            }
            if letter.is_empty() {
                if let Some(caps) = fallback.captures(&full_text) {
                    letter = caps.get(1)?.as_str().to_uppercase();
                    text = caps.get(2)?.as_str().trim().to_owned();
                } else {
                    letter = char::from_u32('A' as u32 + idx as u32)
                        .unwrap_or('Z')
                        .to_string();
                }
            }
            options.push(QuestionOption {
                letter,
                text,
                element: common::to_core(Some(element)),
                is_selected: false,
            });
        }
        if options.len() < 2 {
            return None;
        }
        let title = "排序题：请根据材料出现顺序重新排列选项";
        let text = if ctx.directions.is_empty() {
            title.to_owned()
        } else {
            format!("{}\n{title}", ctx.directions)
        };
        let mut q = Question::new(
            ctx.number,
            text,
            QuestionType::Sorting,
            common::to_core(Some(ctx.container)),
        );
        q.options = options;
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

/// 没有普通选项控件的单词闪卡页面。
pub struct VocabularyFlashcardStrategy;

impl ParseStrategy for VocabularyFlashcardStrategy {
    fn name(&self) -> &'static str {
        "VocabularyFlashcard"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        [
            ".vocContainer",
            ".vocabulary-flashcard",
            ".flashcard-container",
            ".vocActions",
            ".vocabulary-actions",
        ]
        .iter()
        .any(|marker| ctx.has(marker) && !ctx.has(".option-wrap, .question-common-abs-choice"))
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut q = Question::new(
            ctx.number,
            "单词闪卡",
            QuestionType::VocabularyFlashcard,
            common::to_core(Some(ctx.container)),
        );
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

/// 复用给单选题的选项抽取逻辑。
pub fn extract_options(ctx: &ParseContext<'_>, root: WebEl) -> Vec<QuestionOption> {
    let mut options = Vec::new();
    for element in ctx
        .helper
        .safe_find_elements(&selectors::CHOICE_OPTIONS, Some(root))
    {
        let letter = ctx
            .helper
            .safe_find_element(&selectors::OPTION_CAPTION, Some(element))
            .ok()
            .flatten()
            .map(|e| {
                common::text_of(ctx.driver, e)
                    .trim()
                    .trim_matches(['.', ')', '、'])
                    .to_owned()
            })
            .unwrap_or_default();
        let option_text = ctx
            .helper
            .safe_find_element(&selectors::OPTION_CONTENT, Some(element))
            .ok()
            .flatten()
            .map(|e| common::text_of(ctx.driver, e).trim().to_owned())
            .filter(|s| !s.is_empty());
        let text = option_text.unwrap_or_else(|| {
            let raw = common::text_of(ctx.driver, element).trim().to_owned();
            if letter.is_empty() {
                raw
            } else {
                Regex::new(&format!(r"^{}[.)、\s]*", regex::escape(&letter)))
                    .map(|re| re.replace(&raw, "").trim().to_owned())
                    .unwrap_or(raw)
            }
        });
        let selected =
            common::is_selected_css_classes(&common::attr_of(ctx.driver, element, "class"));
        if !letter.is_empty() || !text.is_empty() {
            options.push(QuestionOption {
                letter,
                text,
                element: common::to_core(Some(element)),
                is_selected: selected,
            });
        }
    }
    options
}

/// 识别词汇英汉互选题。
pub struct VocabularyTestStrategy;

impl ParseStrategy for VocabularyTestStrategy {
    fn name(&self) -> &'static str {
        "VocabularyTest"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        if ctx.is_multiple_choice(&ctx.directions) {
            return false;
        }
        let options = extract_options(ctx, ctx.container);
        if options.len() < 2 {
            return false;
        }
        let Some(title) = ctx
            .helper
            .safe_find_element(&selectors::QUESTION_TITLE, Some(ctx.container))
            .ok()
            .flatten()
        else {
            return false;
        };
        let text = Regex::new(r"^\d+[.、)\]]\s*")
            .map(|re| {
                re.replace(common::text_of(ctx.driver, title).trim(), "")
                    .into_owned()
            })
            .unwrap_or_default();
        let is_english_word = Regex::new(r"^[a-zA-Z\-]+$").is_ok_and(|re| re.is_match(&text))
            && (2..=20).contains(&text.chars().count());
        let has_chinese = text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        let has_english_options = options
            .iter()
            .any(|o| Regex::new(r"[a-zA-Z]{3,}").is_ok_and(|re| re.is_match(&o.text)));
        let has_chinese_options = options.iter().any(|o| {
            o.text
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        });
        (is_english_word && has_chinese_options) || (has_chinese && has_english_options)
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let title = ctx
            .helper
            .safe_find_element(&selectors::QUESTION_TITLE, Some(ctx.container))
            .ok()
            .flatten()?;
        let mut q = Question::new(
            ctx.number,
            common::text_of(ctx.driver, title).trim(),
            QuestionType::VocabularyTest,
            common::to_core(Some(ctx.container)),
        );
        q.options = extract_options(ctx, ctx.container);
        q.directions = ctx.directions.clone();
        Some(q)
    }
}
