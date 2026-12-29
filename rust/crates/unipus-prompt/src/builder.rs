//! 按题型构造模型提示词，对应 Python PromptBuilder（规格 parser-prompt.md §7）。

use std::collections::HashMap;

use unipus_core::{
    model::{Question, QuestionType},
    text::blank_cjk_hints,
    vocab::VocabularyStore,
};

use crate::{banked_cloze_hints, format_instructions, vocabulary_block, vocabulary_test_hints};

/// 各题型在题目列表中的出现次数。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeCounts {
    counts: HashMap<QuestionType, usize>,
}

impl TypeCounts {
    pub fn from_questions(questions: &[Question]) -> Self {
        let mut counts = HashMap::new();
        for q in questions {
            *counts.entry(q.q_type).or_insert(0) += 1;
        }
        Self { counts }
    }
    pub fn has(&self, q_type: QuestionType) -> bool {
        self.counts.contains_key(&q_type)
    }
    pub fn get(&self, q_type: QuestionType) -> usize {
        self.counts.get(&q_type).copied().unwrap_or(0)
    }
    pub fn len(&self) -> usize {
        self.counts.len()
    }
    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
}

/// 拼接整批题目的提示词。词库和累计材料数为可选上下文。
#[derive(Debug, Clone, Default)]
pub struct PromptBuilder<'a> {
    vocab: Option<&'a VocabularyStore>,
    accumulated_passages: usize,
}

impl<'a> PromptBuilder<'a> {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_vocab_store(mut self, store: &'a VocabularyStore) -> Self {
        self.vocab = Some(store);
        self
    }
    pub fn with_accumulated_passages(mut self, count: usize) -> Self {
        self.accumulated_passages = count;
        self
    }

    pub fn build(&self, questions: &[Question], global_directions: &str) -> String {
        let mut lines = Vec::new();
        if self.accumulated_passages > 1 {
            lines.push(format!(
                "【注意】本章节共有 {} 份材料/音频转写，请根据问题判断使用哪份。",
                self.accumulated_passages
            ));
            lines.push(String::new());
        }
        let directions = if !global_directions.is_empty() {
            global_directions
        } else {
            questions
                .first()
                .map(|q| q.directions.as_str())
                .unwrap_or("")
        };
        if !directions.is_empty() {
            lines.push(format!("【题目指示】{directions}"));
            lines.push(String::new());
        }
        lines.extend(vocabulary_block(self.vocab, questions));
        let counts = TypeCounts::from_questions(questions);
        if counts.has(QuestionType::VocabularyTest) {
            lines.extend(vocabulary_test_hints());
        }
        if counts.has(QuestionType::BankedCloze) {
            lines.extend(banked_cloze_hints());
        }
        let multi_text = counts.get(QuestionType::Text) > 1;
        for q in questions {
            lines.extend(build_question(q, directions, multi_text, self.vocab));
        }
        if questions.iter().any(|q| {
            matches!(
                q.q_type,
                QuestionType::SingleChoice
                    | QuestionType::MultipleChoice
                    | QuestionType::ListeningChoice
                    | QuestionType::VideoChoice
                    | QuestionType::TrueFalse
                    | QuestionType::Sorting
                    | QuestionType::FillIn
                    | QuestionType::ListeningFillIn
            )
        }) {
            lines.push("【核对要求】作答前逐题回到材料原文核对：选择题排除与原文矛盾的选项；填空题逐空定位原句并抄写缺失词，不要添加修饰词，排序题按各选项在原文中首次出现的先后排列。".to_owned());
            lines.push(String::new());
        }
        lines.extend(format_instructions(&counts));
        lines.join("\n")
    }
}

fn build_question(
    q: &Question,
    directions: &str,
    multi_text: bool,
    vocab: Option<&VocabularyStore>,
) -> Vec<String> {
    use QuestionType::*;
    let mut out = Vec::new();
    match q.q_type {
        Video | VocabularyFlashcard => return out,
        SingleChoice | ListeningChoice | VideoChoice | MultipleChoice | VocabularyTest => {
            let title = match q.q_type {
                SingleChoice => "单选",
                MultipleChoice => "多选",
                ListeningChoice => "听力选择题",
                VideoChoice => "视频选择题",
                _ => "词汇题",
            };
            out.push(format!("{}. 【{}】{}", q.number, title, q.text));
            if q.q_type == MultipleChoice {
                out.push("   （注意：本题有多个正确答案）".into());
            }
            if q.q_type == VocabularyTest {
                let clean = regex::Regex::new(r"^\d+[.、)\]]\s*")
                    .map(|r| r.replace(&q.text, "").trim().to_owned())
                    .unwrap_or_else(|_| q.text.trim().to_owned());
                let clue = if regex::Regex::new(r"^[a-zA-Z\-]+$").is_ok_and(|r| r.is_match(&clean))
                    && clean.chars().count() <= 20
                {
                    Some("   → 选择该英文单词的正确中文释义")
                } else if clean
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
                {
                    Some("   → 选择该中文释义对应的正确英文表达")
                } else if clean.contains('_') || clean.chars().count() > 50 {
                    Some("   → 根据句子语境选择最合适的单词")
                } else {
                    None
                };
                if let Some(clue) = clue {
                    out.push(clue.into());
                }
            }
            if matches!(q.q_type, ListeningChoice | VideoChoice) {
                out.push(
                    if q.q_type == ListeningChoice {
                        "   请结合前面提供的音频转写内容和题干、选项中的图片信息选择最佳答案。"
                    } else {
                        "   请根据前面提供的视频转写内容选择最佳答案。"
                    }
                    .into(),
                );
            }
            for opt in &q.options {
                out.push(format!(
                    "{}. {}",
                    if q.q_type == SingleChoice { " " } else { "   " }.to_owned() + &opt.letter,
                    opt.text
                ));
            }
            out.push(String::new());
        }
        TrueFalse => {
            out.push(format!("{}. 【判断】{}", q.number, q.text));
            out.push("   请根据材料/音频/视频内容判断正误，只回答 T（正确）或 F（错误）。".into());
            out.push(String::new());
        }
        Sorting => {
            out.push(format!("{}. 【排序题】{}", q.number, q.text));
            out.push("   请先在材料/转写中定位每个选项的原句，再按原句首次出现的先后排序。".into());
            out.push("   不要按常识、重要性或选项当前顺序排列。".into());
            for o in &q.options {
                out.push(format!("   {}. {}", o.letter, o.text));
            }
            out.push(String::new());
            out.push("   要求：只返回排序后的选项字母，格式如：B E A D C F".into());
            out.push(String::new());
        }
        FillIn => {
            out.push(format!("{}. 【填空】{}", q.number, q.text));
            if q.inputs.len() > 1 {
                out.push(format!("   （共 {} 个空）", q.inputs.len()));
            }
            if is_expression_bank_question(q) {
                out.extend(expression_bank_hints());
            }
            if !q.banked_options.is_empty() {
                out.push(format!("   可选词: {}", q.banked_options.join(", ")));
                out.push(
                    "   （只能从可选词中选择；必要时改变词形：单复数/时态/词性/派生词）".into(),
                );
                out.push("   （若空位位于句子开头，首字母必须大写，否则会扣分）".into());
            }
            let hints = blank_cjk_hints(q);
            if !hints.is_empty() {
                let vocabulary_hits = vocab
                    .map(|store| {
                        hints
                            .iter()
                            .enumerate()
                            .filter_map(|(index, hint)| {
                                store.lookup(hint).map(|english| (index, hint, english))
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if !vocabulary_hits.is_empty() {
                    out.push("   中文括注对应 Vocabulary 里的原词（用词以它为准）:".into());
                    for (index, hint, english) in vocabulary_hits {
                        out.push(format!("     空{}: {} → {}", index + 1, hint, english));
                    }
                    out.push("   （词形按句子语法自行判断：该用 -ing / -ed / 复数 / 首字母大写时就改，词干不要换词）".into());
                } else {
                    out.push("   中文括注提示:".into());
                    for (index, hint) in hints.iter().enumerate() {
                        out.push(format!("     空{}: {}", index + 1, hint));
                    }
                    out.push(
                        "   （答案是从本单元 Vocabulary 学过的英文表达，请用教材里的固定搭配）"
                            .into(),
                    );
                }
            }
            let given_hints = q
                .banked_blanks
                .iter()
                .filter(|blank| !blank.hint.is_empty())
                .collect::<Vec<_>>();
            if !given_hints.is_empty() {
                out.push("   已给出的字母（题干已印在输入框外面，答案请给完整单词，程序会自动去掉这部分）:".into());
                out.push("   优先使用上下文里 Learning 页出现的搭配词汇，不要换成同前缀的其它词；按当前句子语法调整单复数、时态等词形。".into());
                for blank in given_hints {
                    out.push(format!(
                        "     空{}: 已给出 {}",
                        blank.index.unwrap_or(0) + 1,
                        blank.hint
                    ));
                }
            }
            let contexts = q
                .banked_blanks
                .iter()
                .filter(|blank| !blank.context.is_empty())
                .collect::<Vec<_>>();
            if !contexts.is_empty() {
                out.push("   上下文（只给空位附近的一小段）:".into());
                for blank in contexts {
                    let right = blank.right_context.trim();
                    let suffix = if right.is_empty() {
                        String::new()
                    } else {
                        format!("  ___  {}", head_chars(right, 80))
                    };
                    out.push(format!(
                        "     空{}: {}{}",
                        blank.index.unwrap_or(0) + 1,
                        head_chars(&blank.context, 140),
                        suffix
                    ));
                }
                out.push(String::new());
            }
            out.push(String::new());
        }
        ListeningFillIn => {
            let d = q.directions.to_lowercase();
            let label = if ["watch", "video", "clip", "view"]
                .iter()
                .any(|x| d.contains(x))
            {
                "视频填空题"
            } else {
                "听力填空题"
            };
            out.push(format!("{}. 【{}】", q.number, label));
            out.push(q.text.clone());
            out.push(String::new());
            out.push("【答题要求】".into());
            out.extend(["1. 这是一个音频/视频理解题，请同时根据转写内容和每个空的左右上下文作答", "2. 答案优先照抄转写原文里的片段，取刚好能填进空的最短片段，保留原文的冠词、介词、数字和单位写法，不要同义改写或概括", "3. 每空只填写缺失部分，不要重复空格左边或右边已经出现的词", "4. 如果左边已有 be going to / I'm going to / we're 等结构，答案要能直接拼进原句并保持语法通顺", "5. 表格或列表题可参考行标题、列标题判断该空该填哪一类信息；同一个信息有几种说法时，选最具体、最贴合标题的那一种", "6. 答案形态要与空位一致：行标题本身已经表达的含义（如长度、宽度、时长）不要在答案里再写一遍；同一信息有形容词和名词两种写法时，选能直接嵌进整行的那一种", "7. 不要填整句，不要串用其他空的答案"].into_iter().map(str::to_owned));
            out.push(String::new());
            for b in &q.banked_blanks {
                out.push(format!("   空{}: {}", b.index.unwrap_or(0) + 1, b.context));
                if !b.label.is_empty() {
                    out.push(format!("      行标题: {}", b.label));
                }
                if !b.left_context.is_empty() || !b.right_context.is_empty() {
                    out.push(format!("      左侧: {}", b.left_context));
                    out.push(format!("      右侧: {}", b.right_context));
                }
                out.push(String::new());
            }
        }
        BankedCloze => {
            let phrase = q.is_phrase_mode();
            let kind = if phrase { "短语" } else { "单词" };
            out.push(format!(
                "{}. 【选词填空】请从以下选项中选择最合适的{}填入空白处：",
                q.number, kind
            ));
            out.push(format!("   可选{}: {}", kind, q.banked_options.join(", ")));
            let material = q
                .text
                .lines()
                .find_map(|l| l.strip_prefix("【全文】").map(str::trim))
                .unwrap_or("");
            if !material.is_empty() {
                out.push(format!("   全文: {}", head_chars(material, 1800)));
            }
            out.push("   注意：题干里的词库一般每个词只能用一次，且必须按语法改变词形。".into());
            let d = q.directions.trim();
            if !d.is_empty() {
                out.push(format!("   Directions: {}", head_chars(d, 400)));
            }
            if is_expression_bank_question(q) {
                out.extend(expression_bank_hints());
            }
            out.push(if phrase {
                "注意：这是短语填空！请填写完整短语（如 'in advance' 而不是 'advance'）。".into()
            } else {
                " 注意：必要时需要改变单词形式（如时态、单复数等）。".into()
            });
            if phrase {
                out.push("必要时需要改变短语的形式（如时态、单复数等）。".into());
            }
            for (i, b) in q.banked_blanks.iter().enumerate() {
                let was_truncated = b.context.chars().count() > 400;
                let context = strip_tags(&head_chars(&b.context, 400));
                let context = if was_truncated {
                    format!("{context}...")
                } else {
                    context
                };
                out.push(format!("   空{}: {}", i + 1, context));
                out.push(String::new());
            }
            out.push("   要求：".into());
            out.push(if phrase {
                "1. 必须填写完整短语（不要只填部分）".into()
            } else {
                "1. 按顺序给出答案，格式：1. word1 2. word2 ...".into()
            });
            if phrase {
                out.push("2. 按顺序给出答案，格式：1. in advance 2. make the most of ...".into());
            }
            out.push(String::new());
        }
        DropdownSelect => {
            let material = q
                .text
                .lines()
                .find_map(|l| l.strip_prefix("【全文】").map(str::trim))
                .unwrap_or("");
            if q.banked_blanks.is_empty() {
                let total = if q.answer_count() > 0 {
                    q.answer_count()
                } else {
                    regex::Regex::new(r"\(\d+\)|\b\d{1,2}\)")
                        .map(|r| r.find_iter(&q.text).count())
                        .unwrap_or(0)
                        .max(1)
                };
                out.push(format!("{}. 【选择填空】{}", q.number, q.text));
                out.push(format!(
                    "   （共 {} 个空，按空号 1..{} 顺序作答）",
                    total, total
                ));
                if !q.banked_options.is_empty() {
                    out.push(format!("   可选选项: {}", q.banked_options.join(", ")));
                    out.push("   （只能从选项中选择；必要时按语法改变词形，句首记得大写）".into());
                }
                out.push("   要求：按顺序给出答案，格式：1. 答案1 2. 答案2 ...".into());
                out.push(String::new());
            } else {
                out.push(format!(
                    "{}. 【选择填空】请从选项中选择合适的词填入空白处：",
                    q.number
                ));
                out.push(format!("   可选选项: {}", q.banked_options.join(", ")));
                if !material.is_empty() {
                    out.push(format!("   全文: {}", head_chars(material, 6000)));
                    out.push(String::new());
                }
                for (i, b) in q.banked_blanks.iter().enumerate() {
                    let was_truncated = b.context.chars().count() > 400;
                    let context = strip_tags(&head_chars(&b.context, 400));
                    let context = if was_truncated {
                        format!("{context}...")
                    } else {
                        context
                    };
                    out.push(format!("   空{}: {}", i + 1, context));
                    out.push(String::new());
                }
                out.push("要求：按顺序给出答案，格式：1. do 2. make ...".into());
                out.push(String::new());
            }
        }
        Text => {
            out.push(format!("{}. 【简答题】{}", q.number, q.text));
            if q.inputs.len() > 1 {
                out.push(format!("   （共 {} 小题）", q.inputs.len()));
            }
            let combined = format!("{}\n{}", q.directions, directions);
            let direction_en =
                regex::Regex::new(r"(?i)into\s+english|(?:翻?译[成为]|汉译|中译)英[文语]?")
                    .is_ok_and(|r| r.is_match(&combined));
            let direction_zh =
                regex::Regex::new(r"(?i)into\s+chinese|(?:翻?译[成为]|英译)[中汉][文语]?")
                    .is_ok_and(|r| r.is_match(&combined));
            let text_en = regex::Regex::new(r"(?:翻?译[成为]|汉译|中译)英[文语]?")
                .is_ok_and(|r| r.is_match(&q.text));
            let text_zh = regex::Regex::new(r"(?:翻?译[成为]|英译)[中汉][文语]?")
                .is_ok_and(|r| r.is_match(&q.text));
            let translation =
                regex::Regex::new(r"(?i)translat|翻译").is_ok_and(|r| r.is_match(&combined));
            let target = if direction_en && !direction_zh {
                "en"
            } else if direction_zh && !direction_en {
                "zh"
            } else if text_en {
                "en"
            } else if text_zh {
                "zh"
            } else if translation
                && !q
                    .text
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
            {
                "zh"
            } else if translation {
                "generic"
            } else {
                ""
            };
            if target == "en" {
                out.push(format!(
                    "   （翻译题：把原文完整翻译成英文，只输出英文译文，{}）",
                    if multi_text || q.inputs.len() > 1 {
                        "请按题号分别编号输出"
                    } else {
                        "不要保留中文原文或题号"
                    }
                ));
            } else if target == "zh" {
                out.push(format!(
                    "   （翻译题：把原文完整翻译成中文，只输出中文译文，{}）",
                    if multi_text || q.inputs.len() > 1 {
                        "请按题号分别编号输出"
                    } else {
                        "不要保留英文原文或题号"
                    }
                ));
            } else if target == "generic" {
                out.push(format!(
                    "   （翻译题：请按题目指示完成翻译，只输出译文，{}）",
                    if multi_text || q.inputs.len() > 1 {
                        "请按题号分别编号输出"
                    } else {
                        "不要保留原文或题号"
                    }
                ));
            } else {
                out.push("   （请提供简洁准确的回答，如果不是翻译题，那么只用英文回答）".into());
            }
            out.push(String::new());
        }
        MyVoiceText => {
            out.push(format!("{}. 【My voice文字作答】{}", q.number, q.text));
            out.push("   要求：只输出一段可直接填写到输入框的英文介绍。".into());
            out.push("   限制：500字符以内，不要说明自己无法录音或上传。".into());
            out.push(String::new());
        }
        Matching => {
            let letters = if q.banked_options.is_empty() {
                q.options
                    .iter()
                    .map(|option| option.letter.clone())
                    .collect::<Vec<_>>()
            } else {
                q.banked_options.clone()
            };
            out.push(format!("{}. 【匹配题】把陈述和人物字母配对", q.number));
            out.push("   本题的空里只需要填一个字母，不要写单词或句子。".into());
            out.push(format!("   可选字母: {}", letters.join(" / ")));
            for (i, blank) in q.banked_blanks.iter().enumerate() {
                out.push(format!(
                    "   空{}: {}",
                    blank.index.unwrap_or(i) + 1,
                    blank.label
                ));
            }
            out.push("   请根据音频/视频转写判断每个人说了哪一句，".into());
            out.push(format!(
                "   只返回 {{空号}}.{{字母}}，例如 1. A 2. C（共 {} 个空）",
                q.banked_blanks.len()
            ));
            out.push(
                "   同一个字母可以在不同题里重复使用，但如果人数与陈述数相同则不要重复。".into(),
            );
            out.push(String::new());
        }
        ParagraphMatch => {
            let letters = if q.banked_options.is_empty() {
                "ABCDEFGHIJKLMNO"
                    .chars()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
            } else {
                q.banked_options.clone()
            };
            out.push(format!(
                "{}. 【段落信息匹配】阅读带字母的段落，判断每条陈述出自哪一段",
                q.number
            ));
            out.push(format!("   可选段落字母: {}", letters.join(" ")));
            out.push("   【阅读材料】".into());
            out.push(head_chars(&q.text, 12000));
            out.push(String::new());
            out.push("   【陈述】".into());
            for (i, blank) in q.banked_blanks.iter().enumerate() {
                out.push(format!(
                    "   {}. {}",
                    blank.index.unwrap_or(i) + 1,
                    blank.label
                ));
            }
            out.push(String::new());
            out.push("   要求：每条陈述只填一个段落字母，不要写单词或句子；同一个段落可以被多条陈述重复选用。".into());
            let first = letters.first().map(String::as_str).unwrap_or("A");
            let last = letters.last().map(String::as_str).unwrap_or("O");
            out.push(format!(
                "   只返回 空号.字母，例如 1. {} 2. {}（共 {} 个空）",
                first,
                last,
                q.banked_blanks.len()
            ));
            out.push(String::new());
        }
        LinkMatch => {
            let prompts = q
                .link_items
                .iter()
                .filter(|item| item.extra.get("side").and_then(|v| v.as_str()) == Some("right"))
                .collect::<Vec<_>>();
            out.push(format!(
                "{}. 【连线匹配】把每个提示和它对应的选项连起来",
                q.number
            ));
            out.push("   提示:".into());
            for (index, item) in prompts.iter().enumerate() {
                out.push(format!(
                    "     {}. {}",
                    index + 1,
                    strip_link_number(&item.text)
                ));
            }
            out.push("   选项:".into());
            for option in &q.options {
                out.push(format!("     {}. {}", option.letter, option.text));
            }
            out.push("   请判断每个提示对应哪个选项（同一选项不应重复使用），".into());
            out.push(format!(
                "   只返回 {{提示序号}}.{{选项字母}}，例如 1. D 2. C 3. A 4. B（共 {} 组）",
                prompts.len()
            ));
            out.push(String::new());
        }
        _ => {
            out.push(format!("{}. 【题】{}", q.number, q.text));
            for o in &q.options {
                out.push(format!("   {}. {}", o.letter, o.text));
            }
            out.push(String::new());
        }
    }
    out
}

fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
fn is_expression_bank_question(q: &Question) -> bool {
    let text = format!("{}\n{}", q.directions, q.text);
    let bank = regex::Regex::new(
        r"(?i)expressions?\s+given\s+below|fill\s+in\s+the\s+blanks\s+with\s+the\s+expressions",
    )
    .is_ok_and(|r| r.is_match(&text));
    bank || (regex::Regex::new(r"(?i)change\s+the\s+form").is_ok_and(|r| r.is_match(&text))
        && regex::Regex::new(r"(?i)each\s+expression|expressions?\s+can\s+be\s+used")
            .is_ok_and(|r| r.is_match(&text)))
}
fn expression_bank_hints() -> Vec<String> {
    [
        "【短语变形填空】请输出按句子语法变形后的完整表达，不要照抄词库原形。",
        "1. 不规则动词整体变化：dig up→dug up、take up→took up、come to the rescue→came to the rescue。",
        "2. 空格若缺助动词或 be 动词，要一并写进空里：will get away from、are equipped with（be 随主语变位）。",
        "3. take ... for granted 的 ... 要换成句子需要的宾语；put one's feet up 的 one's 要按主语换成 their / his / her。",
        "4. 词库里每个表达恰好用一次：不要重复、不要漏用；先通读全部句子做全局分配，再逐空给答案。",
        "5. 每个空可以包含多个单词，答案里不要带括号注释、词形解释或其它说明。",
        "6. 只有空位在句首时首字母才大写：At the heart of / Early on / In the course of；句中一律保持小写：distinguish / come up with / wrestled with / rather than / refrain from。平台大小写也计分。",
    ].into_iter().map(str::to_owned).collect()
}
fn strip_link_number(text: &str) -> String {
    regex::Regex::new(r"^\s*\d{1,2}\s*[.、:：)）]\s+")
        .map(|regex| regex.replace(text, "").trim().to_owned())
        .unwrap_or_else(|_| text.trim().to_owned())
}
fn strip_tags(s: &str) -> String {
    regex::Regex::new(r"<[^>]+>")
        .map(|r| r.replace_all(s, "").into_owned())
        .unwrap_or_else(|_| s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builds_ordered_prompt_with_context_and_templates() {
        let mut q = Question::new(1, "Choose one", QuestionType::SingleChoice, None);
        q.options.push(unipus_core::model::QuestionOption {
            letter: "A".into(),
            text: "First".into(),
            ..Default::default()
        });
        let text = PromptBuilder::new()
            .with_accumulated_passages(2)
            .build(&[q], "Directions");
        assert!(text.starts_with("【注意】本章节共有 2 份材料/音频转写，请根据问题判断使用哪份。\n\n【题目指示】Directions\n\n1. 【单选】Choose one\n A. First\n\n【核对要求】"));
        assert!(text.ends_with(&("请按以下格式回答：\n单选题: 直接返回选项字母，如：A 或 1. A\n注意：每道题只选一个答案！\n".to_owned() + &"-".repeat(50))));
    }
    #[test]
    fn empty_question_list_still_has_format_footer() {
        assert!(PromptBuilder::new()
            .build(&[], "")
            .starts_with(&"-".repeat(50)));
    }

    #[test]
    fn fill_in_uses_vocabulary_and_expression_hints() {
        use unipus_core::model::{BankedBlank, ElementId};

        let mut store = VocabularyStore::new();
        store.add("abandon", "放弃");
        let mut q = Question::new(2, "Fill （放弃）.", QuestionType::FillIn, None);
        q.inputs.push(ElementId(1));
        q.directions = "Expressions given below. Change the form where necessary.".into();
        q.banked_blanks.push(BankedBlank {
            index: Some(0),
            context: "They decided to （放弃） the plan.".into(),
            hint: "ab".into(),
            right_context: "the plan".into(),
            ..Default::default()
        });

        let prompt = PromptBuilder::new()
            .with_vocab_store(&store)
            .build(&[q], "");
        assert!(
            prompt.contains("【短语变形填空】请输出按句子语法变形后的完整表达，不要照抄词库原形。")
        );
        assert!(prompt.contains("中文括注对应 Vocabulary 里的原词（用词以它为准）:"));
        assert!(prompt.contains("空1: 放弃 → abandon"));
        assert!(prompt.contains("空1: 已给出 ab"));
        assert!(prompt.contains("空1: They decided to （放弃） the plan.  ___  the plan"));
    }
}
