//! 段落信息匹配与连线匹配题解析。

use std::collections::HashSet;

use fancy_regex::Regex as FancyRegex;
use unipus_browser::ElementId;
use unipus_core::model::{BankedBlank, Question, QuestionOption, QuestionType};

use super::{common, scripts, ParseContext, ParseStrategy};

/// 段落信息匹配（左侧输入框对应右侧 A、B、C 段落）。
pub struct ParagraphMatchingStrategy;

impl ParseStrategy for ParagraphMatchingStrategy {
    fn name(&self) -> &'static str {
        "ParagraphMatching"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        ctx.find_all(".question-common-abs-textmatch .input-wrapper input")
            .len()
            >= 2
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let inputs = ctx.find_all(".question-common-abs-textmatch .input-wrapper input");
        if inputs.len() < 2 {
            return None;
        }
        let material = ctx
            .driver
            .execute_script(scripts::PARAGRAPH_MATERIAL_JS, &[ctx.container.into()])
            .ok()
            .map(crate::webdriver::script_json)
            .unwrap_or_default();
        let mut text = common::json_string(&material, "text");
        let letters = common::json_string_list(&material, "letters");
        let statements = ctx
            .driver
            .execute_script(scripts::PARAGRAPH_STATEMENTS_JS, &[ctx.container.into()])
            .ok()
            .map(crate::webdriver::script_json)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let mut blanks = Vec::with_capacity(inputs.len());
        for (index, input) in inputs.iter().copied().enumerate() {
            let statement = statements
                .get(index)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_owned();
            blanks.push(BankedBlank {
                index: Some(index),
                label: statement,
                input: Some(input.into()),
                ..Default::default()
            });
        }
        if !ctx.directions.is_empty() {
            text = format!("【题目要求】{}\n{}", ctx.directions, text);
        }
        let mut q = Question::new(
            ctx.number,
            text,
            QuestionType::ParagraphMatch,
            common::to_core(Some(ctx.container)),
        );
        q.inputs = inputs.into_iter().map(Into::into).collect();
        q.banked_options = letters;
        q.banked_blanks = blanks;
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

const MATCH_DIRECTION: &str = r"match\s+the\s+(?:people|persons?|speakers?|statements?|answers?)|fill(?:ing)?\s+(?:in\s+)?the\s+blanks?\s+with\s+(?:the\s+)?(?:letters?\s+)?(?:[A-Z]\s*[-–—~]\s*[A-Z])|choose\s+the\s+correct\s+letter";

/// 依据题干要求判断陈述与字母匹配的题目。
pub struct MatchingStrategy;

impl ParseStrategy for MatchingStrategy {
    fn name(&self) -> &'static str {
        "Matching"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        if ctx.find_all(".fe-scoop input").len() < 2 {
            return false;
        }
        let directions = page_direction(ctx);
        FancyRegex::new(&format!("(?i){MATCH_DIRECTION}"))
            .is_ok_and(|regex| regex.is_match(&directions).unwrap_or(false))
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let inputs = sorted_inputs(ctx);
        if inputs.len() < 2 {
            return None;
        }
        let segments_value = ctx
            .driver
            .execute_script(scripts::CONTAINER_SEGMENTS_JS, &[ctx.container.into()])
            .ok()
            .map(crate::webdriver::script_json)
            .unwrap_or_default();
        let segments = segments_value.as_array().cloned().unwrap_or_default();
        let mut numbered = Vec::new();
        for segment in &segments {
            let text =
                common::collapse_spaces(segment.get("text").and_then(|v| v.as_str()).unwrap_or(""))
                    .trim()
                    .to_owned();
            if regex::Regex::new(r"^\d{1,2}\s*[.、)]").is_ok_and(|re| re.is_match(&text)) {
                numbered.push(clean_statement(&text));
            }
        }
        let mut blanks = Vec::with_capacity(inputs.len());
        for (index, input) in inputs.iter().copied().enumerate() {
            let segment_text = segments
                .get(index)
                .and_then(|v| v.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let mut statement = if numbered.len() == inputs.len() {
                numbered[index].clone()
            } else {
                clean_statement(&common::collapse_spaces(segment_text))
            };
            if statement.is_empty() {
                statement = clean_statement(&statement_for(ctx, input));
            }
            let hint = leading_hint(ctx, input);
            blanks.push(BankedBlank {
                index: Some(index),
                label: statement,
                hint,
                input: Some(input.into()),
                ..Default::default()
            });
        }
        let letters = option_letters(ctx, &inputs);
        let mut lines = vec!["【匹配题】把陈述与人物字母对应起来，每个空只填一个字母。".to_owned()];
        if !ctx.directions.trim().is_empty() {
            lines.push(format!("题目要求：{}", ctx.directions.trim()));
        }
        lines.push(format!("可选字母：{}", letters.join(" / ")));
        lines.push("陈述：".to_owned());
        for (index, blank) in blanks.iter().enumerate() {
            lines.push(format!("  {}. {}", index + 1, blank.label));
        }
        let mut q = Question::new(
            ctx.number,
            lines.join("\n"),
            QuestionType::Matching,
            common::to_core(Some(ctx.container)),
        );
        q.inputs = inputs.into_iter().map(Into::into).collect();
        q.banked_blanks = blanks;
        q.banked_options = letters.clone();
        q.options = letters
            .into_iter()
            .map(|letter| QuestionOption {
                letter,
                text: String::new(),
                element: None,
                is_selected: false,
            })
            .collect();
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

fn page_direction(ctx: &ParseContext<'_>) -> String {
    common::first_non_empty_text(
        ctx.driver,
        &[
            ".layout-direction-container .component-htmlview",
            ".layout-direction-container",
            ".abs-direction .content",
            ".abs-direction",
        ],
        None,
    )
}

fn sorted_inputs(ctx: &ParseContext<'_>) -> Vec<ElementId> {
    let mut inputs = ctx.find_all(".fe-scoop input");
    let mut indexed: Vec<(usize, usize, ElementId)> = inputs
        .drain(..)
        .enumerate()
        .map(|(order, input)| {
            let index = ctx
                .driver
                .find_ancestor(input, "span.fe-scoop")
                .ok()
                .flatten()
                .map(|scoop| {
                    common::attr_of(ctx.driver, scoop, "data-scoop-index")
                        .parse::<usize>()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            (index, order, input)
        })
        .collect();
    indexed.sort_by_key(|(index, order, _)| (*index, *order));
    indexed.into_iter().map(|(_, _, input)| input).collect()
}

fn clean_statement(raw: &str) -> String {
    let mut text = raw.trim().to_owned();
    let mut offset = 0usize;
    let mut seen = HashSet::new();
    let mut removed = 0usize;
    loop {
        let rest = &text[offset..];
        let trimmed = rest.trim_start();
        offset += rest.len() - trimmed.len();
        let Some(token) = trimmed.split_whitespace().next() else {
            break;
        };
        if token.len() != 1
            || !token.as_bytes()[0].is_ascii_uppercase()
            || token.as_bytes()[0] > b'H'
        {
            break;
        }
        let letter = token.as_bytes()[0];
        let token_end = offset + token.len();
        if token_end >= text.len()
            || !text[token_end..]
                .chars()
                .next()
                .is_some_and(char::is_whitespace)
        {
            break;
        }
        if !seen.insert(letter) {
            break;
        }
        removed += 1;
        offset = token_end;
    }
    if removed >= 2 {
        text = text[offset..].trim().to_owned();
    }
    if let Ok(re) = FancyRegex::new(r"(?=(?<!\d)\d{1,2}\s*[.、)]\s)") {
        if let Some(Ok(found)) = re.find_iter(&text).last() {
            text = text[found.start()..].trim().to_owned();
        }
    }
    common::tail_chars(&text, 200)
}

fn leading_hint(ctx: &ParseContext<'_>, input: ElementId) -> String {
    let value = ctx
        .driver
        .execute_script(scripts::LEADING_TEXT_JS, &[input.into()])
        .ok()
        .map(crate::webdriver::script_json)
        .unwrap_or_default();
    common::json_string(&value, "hint")
}

fn statement_for(ctx: &ParseContext<'_>, input: ElementId) -> String {
    for selector in ["td", "p", "li", "div"] {
        if let Some(parent) = ctx.driver.find_ancestor(input, selector).ok().flatten() {
            let text = ctx
                .driver
                .execute_script(scripts::NODE_TEXT_WITHOUT_INPUT_JS, &[parent.into()])
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| ctx.text(parent));
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    String::new()
}

fn option_letters(ctx: &ParseContext<'_>, inputs: &[ElementId]) -> Vec<String> {
    let mut letters: Vec<String> =
        common::find_all(ctx.driver, Some(ctx.container), "td, .caption")
            .into_iter()
            .map(|el| ctx.text(el).trim().to_owned())
            .filter(|text| regex::Regex::new(r"^[A-H]$").is_ok_and(|re| re.is_match(text)))
            .collect();
    if letters.is_empty() {
        let raw = ctx.container_text();
        if let Ok(re) = regex::Regex::new(r"\b([A-H])\b") {
            letters = re
                .captures_iter(&raw)
                .filter_map(|c| c.get(1).map(|m| m.as_str().to_owned()))
                .collect();
        }
    }
    let mut unique = HashSet::new();
    letters.retain(|letter| unique.insert(letter.clone()));
    letters.sort();
    if letters.len() < 2 {
        (0..inputs.len().clamp(2, 8))
            .map(|i| ((b'A' + i as u8) as char).to_string())
            .collect()
    } else {
        letters
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleans_numbered_statements_and_keeps_last_statement() {
        assert_eq!(clean_statement("A B 1. First. 2. Second."), "2. Second.");
        assert_eq!(clean_statement("A B A sentence"), "A sentence");
    }
    #[test]
    fn paragraph_strategy_requires_two_inputs() {
        use unipus_browser::{FakeDriver, FakeElement};
        let driver = FakeDriver::new();
        let root = driver.add_element("root", FakeElement::new("div", ""));
        driver.add_child(
            root,
            ".question-common-abs-textmatch .input-wrapper input",
            FakeElement::new("input", ""),
        );
        let helper = crate::Helper::new(&driver);
        let context = ParseContext {
            driver: &driver,
            helper: &helper,
            container: root,
            number: 1,
            directions: String::new(),
        };
        assert!(!ParagraphMatchingStrategy.can_parse(&context));
    }
}
