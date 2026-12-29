//! 下拉选择、选词填空与听力填空的解析策略。

use std::collections::HashSet;

use unipus_browser::{ElementId, ScriptArg};
use unipus_core::model::{BankedBlank, Question, QuestionType};

use super::{common, scripts, ParseContext, ParseStrategy};

const TITLE_SELECTORS: [&str; 7] = [
    ".ques-title",
    ".component-htmlview.ques-title",
    ".question-inputbox-header",
    ".component-htmlview",
    ".title",
    "p",
    ".question-stem",
];

fn script_text(ctx: &ParseContext<'_>, script: &str, args: &[ScriptArg]) -> String {
    ctx.driver
        .execute_script(script, args)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn unique_texts(ctx: &ParseContext<'_>, elements: &[ElementId]) -> Vec<String> {
    let mut seen = HashSet::new();
    elements
        .iter()
        .map(|e| ctx.text(*e).trim().to_owned())
        .filter(|text| !text.is_empty() && seen.insert(text.to_lowercase()))
        .collect()
}

fn dropdown_options(ctx: &ParseContext<'_>, root: ElementId) -> Vec<String> {
    let hidden = unique_texts(
        ctx,
        &common::find_all(ctx.driver, Some(root), "div[style*='visibility: hidden'] i"),
    );
    if !hidden.is_empty() {
        return hidden;
    }
    let options = unique_texts(
        ctx,
        &common::find_all(ctx.driver, Some(root), "select option"),
    );
    options
        .into_iter()
        .filter(|s| s != common::CLOZE_DROPDOWN_PLACEHOLDER)
        .collect()
}

fn peek_dropdown_options(ctx: &ParseContext<'_>, trigger: ElementId) -> Vec<String> {
    if ctx.driver.click(trigger).is_err() {
        return Vec::new();
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let mut options = Vec::new();
    let mut seen = HashSet::new();
    for element in common::find_all(
        ctx.driver,
        None,
        ".ant-select-item-option, .ant-dropdown-menu-item, [role='option'], li[class*='option']",
    ) {
        if !common::displayed_of(ctx.driver, element) {
            continue;
        }
        let text = ctx.text(element).trim().to_owned();
        if !text.is_empty()
            && text != common::CLOZE_DROPDOWN_PLACEHOLDER
            && seen.insert(text.to_lowercase())
        {
            options.push(text);
        }
    }
    let _ = ctx.driver.send_keys(trigger, "\u{001b}");
    options
}

/// 页面下拉填空。
pub struct DropdownSelectStrategy;

impl ParseStrategy for DropdownSelectStrategy {
    fn name(&self) -> &'static str {
        "DropdownSelect"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        ctx.has(common::DROPDOWN_TRIGGER_SELECTOR)
            || common::has_visible_dropdown(ctx.driver, ctx.container)
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut triggers = ctx.find_all(".scoop-select-wrapper");
        if triggers.is_empty() {
            triggers = common::find_dropdown_triggers(ctx.driver, ctx.container);
        }
        if triggers.is_empty() {
            return None;
        }
        let mut blanks = Vec::with_capacity(triggers.len());
        let mut all_options = Vec::new();
        for (index, trigger) in triggers.iter().copied().enumerate() {
            let box_el = ctx
                .driver
                .find_ancestor(trigger, "li, p")
                .ok()
                .flatten()
                .unwrap_or(trigger);
            let mut context = script_text(
                ctx,
                scripts::DROPDOWN_CONTEXT_JS,
                &[box_el.into(), trigger.into()],
            );
            if context.is_empty() {
                context = ctx
                    .driver
                    .find_ancestor(trigger, "p")
                    .ok()
                    .flatten()
                    .map(|p| ctx.text(p).trim().to_owned())
                    .unwrap_or_default();
            }
            context = common::collapse_spaces(&context).trim().to_owned();
            let options = dropdown_options(ctx, trigger);
            all_options.extend(options.iter().cloned());
            blanks.push(BankedBlank {
                index: Some(index),
                context,
                options,
                element: Some(trigger.into()),
                ..Default::default()
            });
        }
        let mut title = ctx
            .helper
            .safe_find_element(&TITLE_SELECTORS, Some(ctx.container))
            .ok()
            .flatten()
            .map(|element| ctx.text(element).trim().to_owned())
            .unwrap_or_default();
        if title.is_empty() {
            title = "下拉选择填空".to_owned();
        }
        if !ctx.directions.is_empty() {
            title = format!("{}{}", ctx.directions, title);
        }
        let material = script_text(ctx, scripts::CLOZE_MATERIAL_JS, &[ctx.container.into()]);
        if !material.trim().is_empty() {
            title.push_str(&format!(
                "\n【全文】{}",
                common::head_chars(&common::collapse_spaces(&material), 6000)
            ));
        }
        let mut seen = HashSet::new();
        let mut banked_options: Vec<String> = all_options
            .into_iter()
            .filter(|s| seen.insert(s.to_lowercase()))
            .collect();
        if banked_options.is_empty() {
            banked_options = peek_dropdown_options(ctx, triggers[0]);
        }
        let mut q = Question::new(
            ctx.number,
            title,
            QuestionType::DropdownSelect,
            common::to_core(Some(ctx.container)),
        );
        q.banked_blanks = blanks;
        q.banked_options = banked_options;
        q.blank_count = triggers.len();
        Some(q)
    }
}

/// 词库拖拽选词填空。
pub struct BankedClozeStrategy;

impl ParseStrategy for BankedClozeStrategy {
    fn name(&self) -> &'static str {
        "BankedCloze"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        let has_options = ctx.has(".option-wrapper .option, .option-wrapper .option-placeholder")
            || ctx.has(".banked-options .option");
        let has_blanks = ctx.has(".fe-scoop, .comp-abs-input input");
        has_options && has_blanks
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut banked_options = Vec::new();
        for selector in [
            ".option-wrapper .option-placeholder",
            ".option-wrapper .option",
            ".banked-options .option, [data-rbd-draggable-id^='options-']",
        ] {
            banked_options = unique_texts(ctx, &ctx.find_all(selector));
            if !banked_options.is_empty() {
                break;
            }
        }
        let scoops = ctx.find_all(".fe-scoop");
        let mut inputs = Vec::new();
        let mut driver_inputs = Vec::new();
        let mut blanks = Vec::new();
        let blank_elements = if scoops.is_empty() {
            ctx.find_all(".comp-abs-input input")
        } else {
            scoops.clone()
        };
        for (index, scoop) in blank_elements.iter().copied().enumerate() {
            let parent = ctx
                .driver
                .find_ancestor(scoop, "p")
                .ok()
                .flatten()
                .unwrap_or(scoop);
            let mut context = script_text(ctx, scripts::BANKED_CLOZE_CONTEXT_JS, &[parent.into()]);
            if context.is_empty() {
                context = ctx.text(scoop);
            }
            context = common::collapse_spaces(&context).trim().to_owned();
            let input = ctx.driver.find_element_in(scoop, "input").ok().flatten();
            let input = input.or_else(|| {
                (ctx.driver.tag_name(scoop).ok().as_deref() == Some("input")).then_some(scoop)
            });
            if let Some(input) = input {
                inputs.push(input.into());
                driver_inputs.push(input);
            }
            blanks.push(BankedBlank {
                index: Some(index),
                context,
                input: input.map(Into::into),
                element: Some(scoop.into()),
                ..Default::default()
            });
        }
        if blanks.is_empty() {
            return None;
        }
        let mut text = format!("选词填空（{}个空）", blanks.len());
        let material = script_text(
            ctx,
            scripts::PAGE_MATERIAL_JS,
            &[
                ctx.container.into(),
                scripts::element_list_arg(&driver_inputs),
            ],
        );
        if !material.trim().is_empty() {
            text.push_str(&format!(
                "\n【全文】{}",
                common::head_chars(material.trim(), 6000)
            ));
        }
        if !banked_options.is_empty() {
            text.push_str(&format!("\n可选选项: {}", banked_options.join(", ")));
        }
        let mut q = Question::new(
            ctx.number,
            text,
            QuestionType::BankedCloze,
            common::to_core(Some(ctx.container)),
        );
        q.inputs = inputs;
        q.banked_options = banked_options;
        q.banked_blanks = blanks;
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

/// 听力或视频材料的句中填空。
pub struct ListeningFillInStrategy;

impl ParseStrategy for ListeningFillInStrategy {
    fn name(&self) -> &'static str {
        "ListeningFillIn"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        if !ctx.has(".fe-scoop input") || ctx.has(".option-wrapper, .banked-options") {
            return false;
        }
        let direction = common::first_element_text(
            ctx.driver,
            &[".layout-direction-container", ".abs-direction"],
            None,
        )
        .to_lowercase();
        let media = [
            "listen",
            "audio",
            "hear",
            "talk",
            "conversation",
            "watch",
            "video",
            "clip",
            "view",
        ]
        .iter()
        .any(|w| direction.contains(w));
        let fill = ["fill in", "complete", "blank", "blanks"]
            .iter()
            .any(|w| direction.contains(w));
        media && fill
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let inputs = ctx.find_all(".fe-scoop input");
        if inputs.is_empty() {
            return None;
        }
        let media_label = if ["watch", "video", "clip", "view"]
            .iter()
            .any(|w| ctx.directions.to_lowercase().contains(w))
        {
            "视频填空题"
        } else {
            "听力填空题"
        };
        let mut text = format!("{media_label}（共{}个空）", inputs.len());
        if !ctx.directions.is_empty() {
            text = format!("【题目要求】{}\n\n{}", ctx.directions, text);
        }
        let mut blanks = Vec::new();
        for (index, input) in inputs.iter().copied().enumerate() {
            let scoop = ctx
                .driver
                .find_ancestor(input, "span.fe-scoop")
                .ok()
                .flatten()
                .unwrap_or(input);
            let sentence = ["td", "p", "div"]
                .iter()
                .find_map(|tag| {
                    ctx.driver
                        .find_ancestor(scoop, tag)
                        .ok()
                        .flatten()
                        .map(|el| ctx.text(el).trim().to_owned())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_default();
            let (left_context, right_context) = split_blank_context(&sentence, index + 1);
            let cells = ctx
                .driver
                .find_ancestor(scoop, "tr")
                .ok()
                .flatten()
                .map(|row| common::find_all(ctx.driver, Some(row), "td, th"))
                .unwrap_or_default();
            let label = if cells.len() >= 2 {
                ctx.text(cells[0]).trim().to_owned()
            } else {
                String::new()
            };
            let label = if label == sentence {
                String::new()
            } else {
                label
            };
            blanks.push(BankedBlank {
                index: Some(index),
                context: sentence.clone(),
                label,
                left_context,
                right_context,
                input: Some(input.into()),
                element: Some(scoop.into()),
                ..Default::default()
            });
        }
        let mut q = Question::new(
            ctx.number,
            text,
            QuestionType::ListeningFillIn,
            common::to_core(Some(ctx.container)),
        );
        q.inputs = inputs.into_iter().map(Into::into).collect();
        q.banked_blanks = blanks;
        q.directions = ctx.directions.clone();
        Some(q)
    }
}

fn split_blank_context(sentence: &str, number: usize) -> (String, String) {
    if sentence.is_empty() {
        return (String::new(), String::new());
    }
    let patterns = [
        format!(r"{number}\s*[）).、:：]"),
        format!(r"{number}\s*[_—-]+"),
        format!(r"{number}\s*[）).、:：]?\s*空\s*{number}?\s*[:：]?"),
        format!(r"空\s*{number}\s*[:：]?"),
        format!(r"(?<!\d){number}(?!\d)"),
    ];
    for pattern in patterns {
        if let Ok(re) = regex::Regex::new(&pattern) {
            if let Some(found) = re.find(sentence) {
                return (
                    sentence[..found.start()].trim().to_owned(),
                    sentence[found.end()..].trim().to_owned(),
                );
            }
        }
    }
    (sentence.to_owned(), String::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_listening_context_by_numbered_blank() {
        assert_eq!(
            split_blank_context("The first answer 1) is here", 1),
            ("The first answer".into(), "is here".into())
        );
        assert_eq!(
            split_blank_context("nothing numbered", 2),
            ("nothing numbered".into(), String::new())
        );
        assert_eq!(split_blank_context("", 1), (String::new(), String::new()));
    }
}
