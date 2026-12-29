//! 选择、文本作答与填空题解析策略（规格 §4.19–§4.23）。

use regex::Regex;
use unipus_browser::{Driver, ElementId, ScriptArg, ScriptValue};
use unipus_core::model::{BankedBlank, Question, QuestionOption, QuestionType};

use super::{common, scripts, ParseContext, ParseStrategy};

const CHOICE_BLOCK: &str = ".question-common-abs-choice, .question-common-abs-banked-cloze";
const CHOICE_OPTIONS: &str = ".option-wrap .option, .option.isNotReview";
const TEXTAREAS: &str = "textarea.question-textarea-content, textarea.question-inputbox-input, textarea.scoopFill_textarea";
const FILL_INPUTS: [&str; 5] = [
    "input.fill-blank--bc-input-DelG1",
    ".fe-scoop input:not([type=hidden])",
    ".comp-abs-input input",
    ".blankinput",
    "input[type=text]",
];
const WRITING_WORDS: [&str; 6] = [
    "topic",
    "topic sentence",
    "outline",
    "things to do",
    "concluding sentence",
    "more topics",
];

fn has(driver: &dyn Driver, root: ElementId, selector: &str) -> bool {
    common::has_any(driver, Some(root), selector)
}

fn class_name(driver: &dyn Driver, root: ElementId) -> String {
    common::attr_of(driver, root, "class")
}

fn page_direction(driver: &dyn Driver) -> String {
    common::first_non_empty_text(
        driver,
        &[
            ".layout-direction-container .component-htmlview",
            ".layout-direction-container",
            ".abs-direction .content",
            ".abs-direction",
        ],
        None,
    )
}

fn options(driver: &dyn Driver, root: ElementId) -> Vec<QuestionOption> {
    let mut out = Vec::new();
    for (index, element) in common::find_all(driver, Some(root), CHOICE_OPTIONS)
        .into_iter()
        .enumerate()
    {
        let caption = common::first_non_empty_text(
            driver,
            &[
                ".caption",
                "span[class*='index']",
                ".MultipleChoice--checkbox-opt-2F4xY",
            ],
            Some(element),
        );
        let letter = caption
            .trim()
            .trim_end_matches(['.', '、', ')', '）'])
            .to_owned();
        let letter = if letter.chars().count() == 1
            && letter
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
        {
            letter.to_uppercase()
        } else {
            ((b'A' + (index.min(25) as u8)) as char).to_string()
        };
        let body = common::first_non_empty_text(
            driver,
            &[
                ".component-htmlview.content",
                "div.html-view[class*='content']",
                ".html-view",
                ".content",
                "p",
            ],
            Some(element),
        );
        let text = if body.is_empty() {
            common::text_of(driver, element).trim().to_owned()
        } else {
            body
        };
        if text.is_empty() && letter.is_empty() {
            continue;
        }
        let selected = common::is_selected_css_classes(&common::attr_of(driver, element, "class"));
        out.push(QuestionOption {
            letter,
            text,
            element: Some(element.into()),
            is_selected: selected,
        });
    }
    out
}

fn is_video_choice(directions: &str) -> bool {
    let d = directions.to_lowercase();
    ["watch", "video", "clip"].iter().any(|s| d.contains(s))
        && ["choose", "answer", "decide", "true or false", "statements"]
            .iter()
            .any(|s| d.contains(s))
}

fn is_listening_choice(directions: &str) -> bool {
    let d = directions.to_lowercase();
    ["listen", "audio", "hear", "conversation", "passage", "news"]
        .iter()
        .any(|s| d.contains(s))
        && ["choose", "answer", "best answer"]
            .iter()
            .any(|s| d.contains(s))
}

fn collect_textareas(ctx: &ParseContext<'_>) -> Vec<ElementId> {
    common::find_all(ctx.driver, Some(ctx.container), TEXTAREAS)
        .into_iter()
        .filter(|el| common::is_element_visible(ctx.driver, *el))
        .collect()
}

fn collect_any_textareas(ctx: &ParseContext<'_>) -> Vec<ElementId> {
    common::find_all(ctx.driver, Some(ctx.container), "textarea")
        .into_iter()
        .filter(|el| common::is_element_visible(ctx.driver, *el))
        .collect()
}

fn extract_material(driver: &dyn Driver, root: ElementId, selectors: &[&str]) -> String {
    for scope in [Some(root), None] {
        let text = common::first_non_empty_text(driver, selectors, scope);
        if !text.trim().is_empty() {
            return text.trim().to_owned();
        }
    }
    String::new()
}

fn clean_question_title(title: &str) -> String {
    Regex::new(r"^\d+[.、)\]]\s*")
        .map(|re| re.replace(title.trim(), "").into_owned())
        .unwrap_or_else(|_| title.trim().to_owned())
}

fn script_json(driver: &dyn Driver, script: &str, args: &[ScriptArg]) -> serde_json::Value {
    driver
        .execute_script(script, args)
        .map(ScriptValue::into_json)
        .unwrap_or(serde_json::Value::Null)
}

fn sorted_scoops(driver: &dyn Driver, root: ElementId) -> Vec<ElementId> {
    let mut inputs = common::find_all(driver, Some(root), ".fe-scoop input:not([type=hidden])");
    inputs.sort_by_key(|input| {
        common::ancestor_of(driver, *input, "span.fe-scoop")
            .and_then(|scoop| {
                common::attr_of(driver, scoop, "data-scoop-index")
                    .parse::<i64>()
                    .ok()
            })
            .unwrap_or(0)
    });
    inputs
}

fn leading_text(driver: &dyn Driver, input: ElementId) -> (String, String, String) {
    let value = script_json(driver, scripts::LEADING_TEXT_JS, &[input.into()]);
    (
        value["leading"].as_str().unwrap_or("").to_owned(),
        value["hint"].as_str().unwrap_or("").to_owned(),
        value["trailing"].as_str().unwrap_or("").to_owned(),
    )
}

fn statement_for(driver: &dyn Driver, input: ElementId) -> String {
    for selector in ["td", "p", "li", "div"] {
        if let Some(parent) = common::ancestor_of(driver, input, selector) {
            let value = script_json(
                driver,
                scripts::NODE_TEXT_WITHOUT_INPUT_JS,
                &[parent.into()],
            );
            let text = value.as_str().unwrap_or("").trim();
            if !text.is_empty() {
                return text.to_owned();
            }
        }
    }
    String::new()
}

fn segments(driver: &dyn Driver, root: ElementId) -> Vec<(Option<i64>, String)> {
    let value = script_json(driver, scripts::CONTAINER_SEGMENTS_JS, &[root.into()]);
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| {
            (
                v["idx"].as_i64(),
                v["text"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect()
}

fn text_before_blank(
    driver: &dyn Driver,
    input: ElementId,
    parts: &[(Option<i64>, String)],
) -> String {
    let idx = common::ancestor_of(driver, input, "span.fe-scoop").map(|scoop| {
        common::attr_of(driver, scoop, "data-scoop-index")
            .parse::<i64>()
            .unwrap_or(-1)
    });
    idx.and_then(|wanted| {
        parts
            .iter()
            .find(|(index, _)| *index == Some(wanted))
            .map(|(_, text)| text.clone())
    })
    .unwrap_or_else(|| statement_for(driver, input))
    .trim()
    .to_owned()
}

fn make_fill_blanks(ctx: &ParseContext<'_>, inputs: &[ElementId]) -> Vec<BankedBlank> {
    let parts = segments(ctx.driver, ctx.container);
    let given_initials = Regex::new(r"(?i)\b(?:first|initial)\s+letters?\b")
        .is_ok_and(|re| re.is_match(&ctx.directions));
    inputs
        .iter()
        .enumerate()
        .map(|(index, input)| {
            let (mut context, mut hint, right_context) = leading_text(ctx.driver, *input);
            if context.is_empty() {
                context = text_before_blank(ctx.driver, *input, &parts);
            }
            context = common::collapse_spaces(&context);
            context = context
                .chars()
                .rev()
                .take(180)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if given_initials {
                hint = Regex::new(r"\b([A-Za-z]{1,4})$")
                    .ok()
                    .and_then(|re| {
                        re.captures(&context)
                            .and_then(|c| c.get(1).map(|m| m.as_str().to_owned()))
                    })
                    .unwrap_or_default();
            }
            BankedBlank {
                index: Some(index),
                context,
                right_context,
                hint,
                input: Some((*input).into()),
                ..Default::default()
            }
        })
        .collect()
}

fn material_for_inputs(driver: &dyn Driver, root: ElementId, inputs: &[ElementId]) -> String {
    let root = driver.parent(root).ok().flatten().unwrap_or(root);
    let args = [root.into(), scripts::element_list_arg(inputs)];
    script_json(driver, scripts::PAGE_MATERIAL_JS, &args)
        .as_str()
        .unwrap_or("")
        .chars()
        .take(6000)
        .collect()
}

/// 标准选择题。
pub struct StandardChoiceStrategy;
impl ParseStrategy for StandardChoiceStrategy {
    fn name(&self) -> &'static str {
        "StandardChoice"
    }
    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        let class = class_name(ctx.driver, ctx.container).to_lowercase();
        let own = class.contains("question-common-abs-choice")
            || class.contains("question-common-abs-banked-cloze");
        let blocks = common::find_all(ctx.driver, Some(ctx.container), CHOICE_BLOCK);
        let option_root = if own {
            Some(ctx.container)
        } else if blocks.len() == 1 {
            Some(blocks[0])
        } else {
            None
        };
        option_root
            .is_some_and(|root| common::find_all(ctx.driver, Some(root), CHOICE_OPTIONS).len() >= 2)
    }
    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let class = class_name(ctx.driver, ctx.container).to_lowercase();
        let own = class.contains("question-common-abs-choice")
            || class.contains("question-common-abs-banked-cloze");
        let blocks = common::find_all(ctx.driver, Some(ctx.container), CHOICE_BLOCK);
        let root = if own {
            ctx.container
        } else {
            blocks.first().copied().unwrap_or(ctx.container)
        };
        let title = common::first_non_empty_text(ctx.driver, &[".ques-title"], Some(root));
        let title = if title.is_empty() {
            common::first_element_text(
                ctx.driver,
                &crate::webdriver::selectors::QUESTION_TITLE,
                Some(ctx.container),
            )
        } else {
            title
        };
        let options = options(ctx.driver, root);
        if options.len() < 2 {
            return None;
        }
        let directions = if !ctx.directions.trim().is_empty() {
            ctx.directions.trim().to_owned()
        } else {
            page_direction(ctx.driver)
        };
        let mut instructions = directions.clone();
        for item in common::find_all(ctx.driver, Some(root), ".ques-title") {
            instructions.push(' ');
            instructions.push_str(&common::text_of(ctx.driver, item));
        }
        let checkboxes = has(ctx.driver, root, "input[type=checkbox], [role=checkbox], .multipleChoice, [class*='MultipleChoice'], [class*='multiple-choice']");
        let multiple = common::is_multiple_choice_from(
            &class_name(ctx.driver, ctx.container),
            checkboxes,
            &instructions,
        );
        let q_type = if is_video_choice(&directions) && !multiple {
            QuestionType::VideoChoice
        } else if is_listening_choice(&directions) && !multiple {
            QuestionType::ListeningChoice
        } else if multiple {
            QuestionType::MultipleChoice
        } else {
            QuestionType::SingleChoice
        };
        let mut q = Question::new(ctx.number, title.trim(), q_type, Some(ctx.container.into()));
        q.options = options;
        q.directions = directions;
        Some(q)
    }
}

/// My voice 上传页的文字作答题。
pub struct MyVoiceTextStrategy;
impl MyVoiceTextStrategy {
    fn textarea(ctx: &ParseContext<'_>) -> Option<ElementId> {
        for selector in [
            ".question-multi-file-upload textarea.ant-input",
            ".question-multi-file-upload textarea",
            "textarea[placeholder*='输入文字作答']",
        ] {
            if let Some(el) = common::find_all(ctx.driver, Some(ctx.container), selector)
                .into_iter()
                .find(|el| common::is_element_visible(ctx.driver, *el))
            {
                return Some(el);
            }
        }
        None
    }
}
impl ParseStrategy for MyVoiceTextStrategy {
    fn name(&self) -> &'static str {
        "MyVoiceText"
    }
    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        let Some(_) = Self::textarea(ctx) else {
            return false;
        };
        if !has(
            ctx.driver,
            ctx.container,
            ".question-multi-file-upload, .unipus-upload",
        ) {
            return false;
        }
        let mut text = common::text_of(ctx.driver, ctx.container);
        if let Some(body) = common::find_first(ctx.driver, None, "body") {
            let page = common::text_of(ctx.driver, body);
            if text != page {
                text.push('\n');
                text.push_str(&page);
            }
        }
        let lower = text.to_lowercase();
        [
            "record",
            "upload",
            "introduction",
            "my voice",
            "输入文字作答",
        ]
        .iter()
        .any(|word| lower.contains(word))
    }
    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let textarea = Self::textarea(ctx)?;
        let material = extract_material(
            ctx.driver,
            ctx.container,
            &[
                ".layout-material-container",
                ".question-common-abs-material",
                ".text-material-wrapper",
            ],
        );
        let mut text = String::new();
        if !ctx.directions.trim().is_empty() {
            text.push_str(&format!("【题目要求】{}\n\n", ctx.directions.trim()));
        }
        if !material.is_empty() {
            text.push_str(&format!("【任务材料】\n{material}\n\n"));
        }
        text.push_str("请根据以上要求，直接写一段可粘贴到输入框的英文介绍，控制在500字符以内。");
        let mut q = Question::new(
            ctx.number,
            text,
            QuestionType::MyVoiceText,
            Some(ctx.container.into()),
        );
        q.inputs.push(textarea.into());
        q.directions = ctx.directions.trim().to_owned();
        Some(q)
    }
}

/// 多输入框的阅读题、写作题与开放文本题。
pub struct TextInputStrategy;
impl TextInputStrategy {
    fn direction(ctx: &ParseContext<'_>) -> String {
        let direct = common::first_non_empty_text(
            ctx.driver,
            &[".layout-direction-container .component-htmlview"],
            None,
        );
        if direct.is_empty() {
            common::first_non_empty_text(
                ctx.driver,
                &[
                    ".layout-direction-container .content",
                    ".abs-direction .content",
                ],
                Some(ctx.container),
            )
        } else {
            direct
        }
    }
    fn material(ctx: &ParseContext<'_>) -> String {
        extract_material(ctx.driver, ctx.container, &[".layout-material-container"])
    }
    fn is_writing(ctx: &ParseContext<'_>, material: &str) -> bool {
        let class = class_name(ctx.driver, ctx.container).to_lowercase();
        if class.contains("question-common-abs-reply") {
            let inputbox = has(ctx.driver, ctx.container, ".question-inputbox");
            let scoop = has(
                ctx.driver,
                ctx.container,
                ".question-common-abs-scoop, .fe-scoop",
            );
            if inputbox && !scoop {
                return false;
            }
            if scoop && !inputbox {
                return true;
            }
        }
        WRITING_WORDS
            .iter()
            .any(|word| material.to_lowercase().contains(word))
    }
}
impl ParseStrategy for TextInputStrategy {
    fn name(&self) -> &'static str {
        "TextInput"
    }
    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        let textareas = common::find_all(ctx.driver, Some(ctx.container), TEXTAREAS);
        if textareas.is_empty() {
            return false;
        }
        let class = class_name(ctx.driver, ctx.container).to_lowercase();
        let single_reply = class.contains("question-common-abs-reply");
        let inputbox = has(ctx.driver, ctx.container, ".question-inputbox");
        let scoop = has(
            ctx.driver,
            ctx.container,
            ".question-common-abs-scoop, .fe-scoop",
        );
        if single_reply {
            return inputbox || scoop;
        }
        let material = common::first_non_empty_text(
            ctx.driver,
            &[".layout-material-container"],
            Some(ctx.container),
        )
        .to_lowercase();
        if has(ctx.driver, ctx.container, ".layout-material-container") {
            if WRITING_WORDS.iter().any(|word| material.contains(word)) && scoop {
                return true;
            }
            if ["model", "example", "示例", "例句"]
                .iter()
                .any(|word| material.contains(word))
            {
                return true;
            }
        }
        let direction = Self::direction(ctx).to_lowercase();
        if !direction.is_empty() {
            if ["write", "essay", "composition", "paragraph"]
                .iter()
                .any(|word| direction.contains(word))
                && !has(
                    ctx.driver,
                    ctx.container,
                    ".option-wrapper, .banked-options, .option-wrap",
                )
                && scoop
            {
                return true;
            }
            if ["answer", "question", "according to"]
                .iter()
                .any(|word| direction.contains(word))
                && inputbox
                && !scoop
            {
                return true;
            }
        }
        if textareas.len() >= 2 && inputbox && !scoop {
            return true;
        }
        textareas.len() == 1
            && common::attr_of(ctx.driver, textareas[0], "rows")
                .parse::<usize>()
                .unwrap_or(0)
                >= 5
            && scoop
    }
    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let effective_directions = if ctx.directions.trim().is_empty() {
            Self::direction(ctx).trim().to_owned()
        } else {
            ctx.directions.trim().to_owned()
        };
        let textareas = collect_textareas(ctx);
        let inputbox = has(ctx.driver, ctx.container, ".question-inputbox");
        let material = Self::material(ctx);
        let writing = Self::is_writing(ctx, &material);
        let mut blanks = Vec::new();
        if writing {
            for (i, root) in common::find_all(ctx.driver, Some(ctx.container), ".fe-scoop")
                .into_iter()
                .enumerate()
            {
                let Some(input) = common::find_first(
                    ctx.driver,
                    Some(root),
                    "textarea.question-textarea-content",
                ) else {
                    continue;
                };
                let number =
                    common::first_non_empty_text(ctx.driver, &[".question-number"], Some(root));
                let placeholder = {
                    let value = common::attr_of(ctx.driver, input, "placeholder");
                    if value.is_empty() {
                        "写作".to_owned()
                    } else {
                        value
                    }
                };
                blanks.push(BankedBlank {
                    index: Some(i + 1),
                    context: format!("题{number}: {placeholder}"),
                    label: placeholder,
                    input: Some(input.into()),
                    ..Default::default()
                });
            }
        } else {
            for (i, box_el) in
                common::find_all(ctx.driver, Some(ctx.container), ".question-inputbox")
                    .into_iter()
                    .enumerate()
            {
                let Some(input) = common::find_first(ctx.driver, Some(box_el), "textarea") else {
                    continue;
                };
                let title = clean_question_title(&common::first_non_empty_text(
                    ctx.driver,
                    &[".question-inputbox-header"],
                    Some(box_el),
                ));
                blanks.push(BankedBlank {
                    index: Some(ctx.number + i),
                    context: title.clone(),
                    label: title,
                    input: Some(input.into()),
                    ..Default::default()
                });
            }
        }
        if blanks.is_empty() && !writing && !inputbox {
            return None;
        }
        let inputs: Vec<_> = if blanks.is_empty() {
            textareas.clone()
        } else {
            blanks
                .iter()
                .filter_map(|b| b.input)
                .map(ElementId::from)
                .collect()
        };
        if inputs.is_empty() {
            return None;
        }
        let mut full_text = String::new();
        if !effective_directions.is_empty() {
            full_text.push_str(&format!("【题目要求】{effective_directions}\n\n"));
        }
        if !material.is_empty() {
            let label = if writing {
                "【写作提纲/材料】"
            } else {
                "【阅读材料】"
            };
            let limit = if writing { 500 } else { 6000 };
            full_text.push_str(&format!(
                "{label}\n{}\n\n",
                material.chars().take(limit).collect::<String>()
            ));
        }
        full_text.push_str("【问题列表】\n");
        let mut item_lines = Vec::new();
        for (i, blank) in blanks.iter().enumerate() {
            item_lines.push(format!("{}. {}", blank.index.unwrap_or(i + 1), blank.label));
        }
        if blanks.is_empty() {
            for (i, _) in inputs.iter().enumerate() {
                item_lines.push(format!("{}. 回答", ctx.number + i));
            }
        }
        let mut q = Question::new(
            ctx.number,
            format!("{full_text}{}", item_lines.join("\n")),
            QuestionType::Text,
            Some(ctx.container.into()),
        );
        if class_name(ctx.driver, ctx.container)
            .to_lowercase()
            .contains("question-common-abs-reply")
            && !writing
            && blanks.len() == 1
        {
            q.number = blanks[0].index.unwrap_or(ctx.number);
        }
        q.inputs = inputs.iter().copied().map(Into::into).collect();
        q.banked_blanks = blanks;
        q.directions = effective_directions;
        Some(q)
    }
}

/// 普通填空题。
pub struct FillInStrategy;
impl ParseStrategy for FillInStrategy {
    fn name(&self) -> &'static str {
        "FillIn"
    }
    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        let scoop_inputs = common::find_all(
            ctx.driver,
            Some(ctx.container),
            ".fe-scoop input:not([type=hidden])",
        );
        let has_options = has(
            ctx.driver,
            ctx.container,
            ".option-wrapper .option, .banked-options",
        );
        if !scoop_inputs.is_empty() && !has_options {
            return true;
        }
        if has(ctx.driver, ctx.container, ".layout-material-container")
            || has(
                ctx.driver,
                ctx.container,
                "textarea.question-textarea-content",
            )
        {
            return false;
        }
        let inputs = crate::webdriver::Helper::new(ctx.driver)
            .safe_find_elements(&FILL_INPUTS, Some(ctx.container));
        if inputs.len() >= 2 {
            return true;
        }
        if let Some(input) = inputs.first() {
            let placeholder = common::attr_of(ctx.driver, *input, "placeholder").to_lowercase();
            return !placeholder.contains("word") && !placeholder.contains("不少于");
        }
        false
    }
    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut inputs = if has(
            ctx.driver,
            ctx.container,
            ".fe-scoop input:not([type=hidden])",
        ) {
            sorted_scoops(ctx.driver, ctx.container)
        } else {
            crate::webdriver::Helper::new(ctx.driver)
                .safe_find_elements(&FILL_INPUTS, Some(ctx.container))
        };
        inputs.retain(|element| common::is_element_visible(ctx.driver, *element));
        if inputs.is_empty() {
            return None;
        }
        let blanks = make_fill_blanks(ctx, &inputs);
        let title = common::first_element_text(
            ctx.driver,
            &[".ques-title", ".question-title", ".question-stem"],
            Some(ctx.container),
        );
        let mut header = format!("填空题（共{}个空）", inputs.len());
        let material = material_for_inputs(ctx.driver, ctx.container, &inputs);
        if !material.is_empty() {
            header.push_str(&format!("\n【题面/词库】{material}"));
        }
        if has(ctx.driver, ctx.container, ".fe-scoop") {
            header.push_str("\n按题面【空N】的编号逐空作答，每个输入框单独给出答案，不要把多个空合并为一个短语答案。");
        }
        if !title.trim().is_empty() {
            header = format!("{}\n{}", clean_question_title(&title), header);
        }
        if !ctx.directions.trim().is_empty() {
            header = format!("【题目要求】{}\n{}", ctx.directions.trim(), header);
        }
        let mut q = Question::new(
            ctx.number,
            header,
            QuestionType::FillIn,
            Some(ctx.container.into()),
        );
        q.inputs = inputs.drain(..).map(Into::into).collect();
        q.banked_blanks = blanks;
        q.directions = ctx.directions.trim().to_owned();
        Some(q)
    }
}

/// 最后兜底识别仍有可见输入控件的文本题。
pub struct GenericReplyStrategy;
impl GenericReplyStrategy {
    fn material(ctx: &ParseContext<'_>, textarea: ElementId) -> String {
        for selector in [
            ".question-inputbox-header",
            ".layout-material-container",
            ".question-common-abs-material",
            ".text-material-wrapper",
        ] {
            if let Some(el) = common::find_first(ctx.driver, Some(ctx.container), selector) {
                let value = common::text_of(ctx.driver, el).trim().to_owned();
                if value.chars().count() > 20 {
                    return value;
                }
            }
        }
        let text = common::text_of(ctx.driver, ctx.container);
        let text: String = text.chars().take(2000).collect();
        let filtered = text
            .lines()
            .filter_map(|line| {
                let value = line.trim();
                if value.is_empty() || Regex::new(r"^[\d:：/\s]+$").is_ok_and(|r| r.is_match(value))
                {
                    return None;
                }
                if ["倍速", "Words & tips", "Words &amp; tips", "播放", "暂停"]
                    .iter()
                    .any(|word| value.contains(word))
                {
                    return None;
                }
                Some(value)
            })
            .collect::<Vec<_>>()
            .join(" ");
        let _ = textarea;
        if filtered.chars().count() > 20 {
            filtered.chars().take(2000).collect()
        } else {
            String::new()
        }
    }
}
impl ParseStrategy for GenericReplyStrategy {
    fn name(&self) -> &'static str {
        "GenericReply"
    }
    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        !collect_any_textareas(ctx).is_empty()
            || !common::find_all(
                ctx.driver,
                Some(ctx.container),
                ".fe-scoop input:not([type=hidden])",
            )
            .is_empty()
    }
    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let textareas = collect_any_textareas(ctx);
        if !textareas.is_empty() {
            let material = Self::material(ctx, textareas[0]);
            let mut lines = Vec::new();
            if !ctx.directions.trim().is_empty() {
                lines.push(format!("【题目要求】{}", ctx.directions.trim()));
            }
            if !material.is_empty() {
                lines.push(format!("【原文/材料】{material}"));
            }
            let direction = ctx.directions.to_lowercase();
            if direction.contains("translat") || direction.contains("翻译") {
                lines.push("请把上面的原文完整翻译成中文，只输出译文。".into());
            } else if ["summari", "总结", "概括", "main idea", "general idea"]
                .iter()
                .any(|s| direction.contains(s))
            {
                lines.push("请根据视频/音频内容用英文写 3-4 句总结，直接输出正文。".into());
            }
            let mut q = Question::new(
                ctx.number,
                if lines.is_empty() {
                    "请完成本页作答".into()
                } else {
                    lines.join("\n\n")
                },
                QuestionType::Text,
                Some(ctx.container.into()),
            );
            q.inputs = textareas.into_iter().map(Into::into).collect();
            q.directions = ctx.directions.trim().to_owned();
            return Some(q);
        }
        let inputs = sorted_scoops(ctx.driver, ctx.container);
        if inputs.is_empty() {
            return None;
        }
        let blanks = inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                let (context, hint, _) = leading_text(ctx.driver, *input);
                BankedBlank {
                    index: Some(i),
                    context: if context.is_empty() {
                        statement_for(ctx.driver, *input)
                    } else {
                        context
                    },
                    hint,
                    input: Some((*input).into()),
                    ..Default::default()
                }
            })
            .collect();
        let mut q = Question::new(
            ctx.number,
            format!("填空题（共{}个空）", inputs.len()),
            QuestionType::FillIn,
            Some(ctx.container.into()),
        );
        q.inputs = inputs.into_iter().map(Into::into).collect();
        q.banked_blanks = blanks;
        q.directions = ctx.directions.trim().to_owned();
        Some(q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webdriver::Helper;
    use unipus_browser::fake::{FakeDriver, FakeElement};

    fn no_sleep(_: std::time::Duration) {}

    #[test]
    fn standard_choice_identifies_multiple_choice_from_checkbox() {
        let driver = FakeDriver::new();
        let root = driver.add_element(
            ".question-common-abs-choice",
            FakeElement::new("div", "Pick answers").attr("class", "question-common-abs-choice"),
        );
        driver.add_child(root, CHOICE_OPTIONS, FakeElement::new("div", "A one"));
        driver.add_child(root, CHOICE_OPTIONS, FakeElement::new("div", "B two"));
        driver.add_child(root, "input[type=checkbox], [role=checkbox], .multipleChoice, [class*='MultipleChoice'], [class*='multiple-choice']", FakeElement::new("input", ""));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let ctx = ParseContext {
            driver: &driver,
            helper: &helper,
            container: root,
            number: 1,
            directions: String::new(),
        };
        let strategy = StandardChoiceStrategy;
        assert!(strategy.can_parse(&ctx));
        assert_eq!(
            strategy.parse(&ctx).unwrap().q_type,
            QuestionType::MultipleChoice
        );
    }

    #[test]
    fn fillin_does_not_claim_material_or_textarea_questions() {
        let driver = FakeDriver::new();
        let root = driver.add_element(".question", FakeElement::new("div", "Fill"));
        driver.add_child(
            root,
            ".layout-material-container",
            FakeElement::new("div", "material"),
        );
        driver.add_child(root, "input[type=text]", FakeElement::new("input", ""));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let ctx = ParseContext {
            driver: &driver,
            helper: &helper,
            container: root,
            number: 1,
            directions: String::new(),
        };
        assert!(!FillInStrategy.can_parse(&ctx));
    }

    #[test]
    fn generic_reply_fallback_requires_visible_input() {
        let driver = FakeDriver::new();
        let root = driver.add_element(".question", FakeElement::new("div", "prompt"));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let ctx = ParseContext {
            driver: &driver,
            helper: &helper,
            container: root,
            number: 1,
            directions: String::new(),
        };
        assert!(!GenericReplyStrategy.can_parse(&ctx));
    }
}
