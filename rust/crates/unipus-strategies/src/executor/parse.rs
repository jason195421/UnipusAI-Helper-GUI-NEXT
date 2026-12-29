//! 答案文本解析：Python AnswerExecutor 的纯函数部分（规格 §1.10 / §1.21，以及排序、匹配、
//! 下拉、听力填空、口语分句、提交按钮文案判定等在写页面前对答案 / 文本的预处理）。
//!
//! 全部函数无副作用、不依赖浏览器，便于逐条对照 Python 行为做单测。
//!
//! 与 Python 的差异：
//! - _parse_banked_answer 里的「[调试]」打印改为 tracing::debug!；
//! - Python re 默认 Unicode 语义（\d / \w / \s / \b），这里 regex / fancy-regex 同样默认 Unicode；
//! - 下拉选项比较用 to_lowercase 代替 casefold（对本项目的英文选项结果一致）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use fancy_regex::Regex as FancyRegex;
use once_cell::sync::Lazy;
use regex::{Regex, RegexBuilder};
use unipus_core::model::QuestionOption;

/// 题号前可能出现的「答案标签」（Python ANSWER_LABEL_PATTERN）。
pub const ANSWER_LABEL_PATTERN: &str =
    r#"(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)"#;
/// 「1.」「1、」「空1：」「Blank 1.」等题号前缀（Python NUMBER_PREFIX_PATTERN）。
pub const NUMBER_PREFIX_PATTERN: &str = r#"(?:空\s*)?\d+\s*(?:\.(?!\d)|:(?!\d)|[、：\)\]])|Blank\s*\d+\s*(?:\.(?!\d)|:(?!\d)|[、：\)\]])"#;

/// 含前后查找的正则（fancy-regex）；flags 支持 i / m / s。
fn fancy(pattern: &str, flags: &str) -> FancyRegex {
    let expression = if flags.is_empty() {
        pattern.to_owned()
    } else {
        format!("(?{flags}){pattern}")
    };
    FancyRegex::new(&expression).expect("内置正则必须合法")
}

/// 普通正则（regex crate）；flags 含义同上。
fn plain(pattern: &str, flags: &str) -> Regex {
    let mut builder = RegexBuilder::new(pattern);
    if flags.contains('i') {
        builder.case_insensitive(true);
    }
    if flags.contains('m') {
        builder.multi_line(true);
    }
    if flags.contains('s') {
        builder.dot_matches_new_line(true);
    }
    builder.build().expect("内置正则必须合法")
}

/// 行内空白折叠为单个空格。
static WHITESPACE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").expect("内置正则必须合法"));
/// 去掉答案片段开头的标签（Python _clean_extracted_answer 第一步）。
static LABEL_HEAD_RE: Lazy<FancyRegex> =
    Lazy::new(|| fancy(&format!(r#"^{}\s*[：:]\s*"#, ANSWER_LABEL_PATTERN), "i"));
/// 去掉答案片段开头的题号（Python _clean_extracted_answer 第二步）。
static NUMBER_HEAD_RE: Lazy<FancyRegex> =
    Lazy::new(|| fancy(&format!(r#"^(?:{})\s*"#, NUMBER_PREFIX_PATTERN), "i"));
/// 去掉答案片段结尾的标签（Python _clean_extracted_answer 第三步）。
static LABEL_TAIL_RE: Lazy<FancyRegex> =
    Lazy::new(|| fancy(&format!(r#"\s*{}\s*[：:]\s*$"#, ANSWER_LABEL_PATTERN), "i"));
/// 行首「标签?题号」前缀，用于逐行剥离。
static LINE_PREFIX_RE: Lazy<FancyRegex> = Lazy::new(|| {
    fancy(
        &format!(
            r#"^(?:{}\s*[：:]\s*)?(?:{})\s*"#,
            ANSWER_LABEL_PATTERN, NUMBER_PREFIX_PATTERN
        ),
        "i",
    )
});
/// 不在行首的题号前插入换行（Python _normalize_answer_labels；Python 的 (?<!^) 在代码里判断）。
static NORMALIZE_LABELS_RE: Lazy<FancyRegex> = Lazy::new(|| {
    fancy(
        &format!(
            r#"\s+((?:{}\s*[：:]\s*)?(?:{}))"#,
            ANSWER_LABEL_PATTERN, NUMBER_PREFIX_PATTERN
        ),
        "i",
    )
});
/// 是否以数字开头（Python re.match(r'^\d', clean)）。
static STARTS_WITH_DIGIT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\d").expect("内置正则必须合法"));
/// 是否为纯数字行。
static ONLY_DIGITS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\d+$").expect("内置正则必须合法"));
/// 「1.」后紧跟数字的歧义判断（如 3.14）：Python re.match(r'\d+\.\d', after)。
static DIGIT_DOT_DIGIT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\d+\.\d").expect("内置正则必须合法"));

/// 带题号的 token：(题号, 起点, 终点, 是否无歧义)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NumberToken {
    number: usize,
    start: usize,
    end: usize,
    unambiguous: bool,
}

/// 同一题号在「按题号提取」流程里用到的三个正则，按题号缓存以免反复编译。
struct NumberPatterns {
    /// (?<![$\w])标签?题号\s*(.+?)(?=下一题号|$)，DOTALL。
    extract: FancyRegex,
    /// 标签?题号\s*(.*?)(?=下一题号|$)，DOTALL。
    banked: FancyRegex,
    /// ^标签?题号，忽略大小写。
    start: FancyRegex,
}

static NUMBER_PATTERNS: Lazy<Mutex<HashMap<usize, Arc<NumberPatterns>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// (?<![$\w])标签?题号前缀：下一题号的前瞻。
fn next_prefix() -> String {
    format!(
        r#"(?<![$\w])(?:{}\s*[：:]\s*)?(?:{})"#,
        ANSWER_LABEL_PATTERN, NUMBER_PREFIX_PATTERN
    )
}

/// 某题号对应的前缀正则片段（Python _number_prefix_pattern）。
pub fn number_prefix_pattern(number: usize) -> String {
    format!(
        r#"(?:(?:空\s*)?{number}\s*(?:\.(?!\d)|:(?!\d)|[、：\)\]])|Blank\s*{number}\s*(?:\.(?!\d)|:(?!\d)|[、：\)\]]))"#
    )
}

fn number_patterns(number: usize) -> Arc<NumberPatterns> {
    let mut cache = NUMBER_PATTERNS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(found) = cache.get(&number) {
        return Arc::clone(found);
    }
    let label_prefix = format!(r#"(?:{}\s*[：:]\s*)?"#, ANSWER_LABEL_PATTERN);
    let number_prefix = number_prefix_pattern(number);
    let next = next_prefix();
    let patterns = Arc::new(NumberPatterns {
        extract: fancy(
            &format!(r#"(?<![$\w]){label_prefix}{number_prefix}\s*(.+?)(?=\s*{next}\s*|$)"#),
            "s",
        ),
        banked: fancy(
            &format!(r#"{label_prefix}{number_prefix}\s*(.*?)(?=\s*{next}\s*|$)"#),
            "s",
        ),
        start: fancy(
            &format!(
                r#"^(?:{}\s*[：:]\s*)?{number_prefix}"#,
                ANSWER_LABEL_PATTERN
            ),
            "i",
        ),
    });
    cache.insert(number, Arc::clone(&patterns));
    patterns
}

/// 在不处于行首的题号前插入换行（Python _normalize_answer_labels）。
pub fn normalize_answer_labels(answer: &str) -> String {
    let answer = answer.trim();
    let mut out = String::with_capacity(answer.len() + 8);
    let mut last = 0usize;
    for found in NORMALIZE_LABELS_RE.find_iter(answer) {
        let Ok(found) = found else { break };
        if found.start() == 0 {
            // Python 的 (?<!^)：行首的题号不动。
            continue;
        }
        out.push_str(&answer[last..found.start()]);
        out.push('\n');
        out.push_str(found.as_str().trim_start());
        last = found.end();
    }
    out.push_str(&answer[last..]);
    out
}

/// 去掉答案片段首尾的标签与题号（Python _clean_extracted_answer）。
pub fn clean_extracted_answer(answer: &str) -> String {
    if answer.is_empty() {
        return String::new();
    }
    let answer = LABEL_HEAD_RE.replace(answer.trim(), "").to_string();
    let answer = NUMBER_HEAD_RE.replace(answer.trim(), "").to_string();
    let answer = LABEL_TAIL_RE.replace(answer.trim(), "").to_string();
    answer.trim().to_string()
}

/// 按题号从整段答案里取出对应题的答案（Python _extract_answer_by_number）。
pub fn extract_answer_by_number(answer: &str, question_number: usize) -> String {
    let answer = normalize_answer_labels(answer);
    let patterns = number_patterns(question_number);
    if let Ok(Some(found)) = patterns.extract.captures(&answer) {
        if let Some(group) = found.get(1) {
            return clean_extracted_answer(group.as_str());
        }
    }

    for line in answer.split('\n').map(str::trim).filter(|l| !l.is_empty()) {
        let clean = LINE_PREFIX_RE.replace(line, "").trim().to_string();
        if clean.is_empty() || STARTS_WITH_DIGIT_RE.is_match(&clean) {
            continue;
        }
        if patterns.start.is_match(line).unwrap_or(false) {
            return clean_extracted_answer(&clean);
        }
    }
    String::new()
}

// ---------- 尾注剥离（Python 7676-7716） ----------

static TRAILING_NOTE_LINE_RE: Lazy<Regex> = Lazy::new(|| {
    plain(
        r"\r?\n(?:[ \t]*\r?\n)*(?:[ \t]*[-—_*]{3,}[ \t]*\r?\n(?:[ \t]*\r?\n)*)?[ \t]*(?:>[ \t]*)?(?:[-*•][ \t]+)?(?:[\(\[（【][ \t]*)?(?:\*{1,2}|_{1,2})?(?:(?:注|注意|说明|备注|附注|提示|补充说明|补充|温馨提示|notes?|ps)(?:\*{1,2}|_{1,2})?[ \t]*[:：]|p\.s\.(?:\*{1,2}|_{1,2})?(?:[ \t]*[:：]|[ \t]+))",
        "i",
    )
});
static TRAILING_INLINE_NOTE_RE: Lazy<Regex> = Lazy::new(|| {
    plain(
        r"[ \t]*(?:（(?:注|注意|说明|备注|附注|提示)\s*[：:][^）]*）|\((?:注|注意|说明|备注|附注|提示|notes?)\s*[：:][^)]*\))\s*$",
        "i",
    )
});
static HAS_NUMBERED_ANSWER_RE: Lazy<FancyRegex> = Lazy::new(|| {
    fancy(
        r"(?:^|[\s：:])(?:(?:空|Blank)\s*)?\d{1,2}\s*(?:\.(?!\d)|:(?!\d)|[、：\)\]])",
        "i",
    )
});
static NEXT_NUMBERED_LINE_RE: Lazy<FancyRegex> = Lazy::new(|| {
    fancy(
        r"\r?\n[ \t]*(?:(?:空|Blank)\s*)?\d{1,2}\s*(?:\.(?!\d)|:(?!\d)|[、：\)\]])",
        "i",
    )
});

/// 剥离 AI 在答案末尾追加的「注：……」说明行，避免污染最后一个空（Python _strip_trailing_ai_notes）。
pub fn strip_trailing_ai_notes(answer: &str) -> String {
    let mut text = answer.trim();
    if text.is_empty() {
        return String::new();
    }
    for found in TRAILING_NOTE_LINE_RE.find_iter(text) {
        let before = &text[..found.start()];
        if before.trim().is_empty() {
            continue;
        }
        // 若说明行出现在编号答案之前（如「选词填空\n说明：以下是答案\n1. a」），则跳过
        let after = &text[found.end()..];
        let has_numbered_before = HAS_NUMBERED_ANSWER_RE.is_match(before).unwrap_or(false);
        let has_numbered_after = NEXT_NUMBERED_LINE_RE.is_match(after).unwrap_or(false);
        if !has_numbered_before && has_numbered_after {
            continue;
        }
        text = before.trim_end();
        break;
    }
    let inline_stripped = TRAILING_INLINE_NOTE_RE
        .replace(text, "")
        .trim_end()
        .to_string();
    if !inline_stripped.is_empty() {
        inline_stripped
    } else {
        text.to_string()
    }
}

// ---------- 按题号拆分（Python 7718-7816） ----------

static TOKEN_RE: Lazy<FancyRegex> = Lazy::new(|| {
    fancy(
        r"(?<![\d.])(?:(?:空|Blank)\s*)?(\d{1,2})\s*(?:\.(?!\d)|\.(?=\d+\.\d)|:(?!\d)|[、：\)\]])",
        "i",
    )
});
static LINE_TOKEN_RE: Lazy<FancyRegex> = Lazy::new(|| {
    fancy(
        r"^[ \t]*(?:(?:空|Blank)\s*)?(\d{1,2})\s*(?:\.(?!\d)|\.(?=\d)|:(?!\d)|[、：\)\]])",
        "im",
    )
});
static TRAILING_VALUE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[\s,，;；]+$").expect("内置正则必须合法"));
static ANSWER_LABEL_HEAD_RE: Lazy<Regex> =
    Lazy::new(|| plain(&format!(r#"^{}\s*[：:]\s*"#, ANSWER_LABEL_PATTERN), "i"));

fn parse_tokens(
    re: &FancyRegex,
    text: &str,
    unambiguous: impl Fn(&str, usize) -> bool,
) -> Vec<NumberToken> {
    let mut tokens = Vec::new();
    for found in re.find_iter(text) {
        let Ok(found) = found else { break };
        let number = re
            .captures(&text[found.start()..found.end()])
            .ok()
            .flatten()
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<usize>().ok())
            .unwrap_or(0);
        tokens.push(NumberToken {
            number,
            start: found.start(),
            end: found.end(),
            unambiguous: unambiguous(text, found.end()),
        });
    }
    tokens
}

fn collect_numbered(
    tokens: &[NumberToken],
    text: &str,
    expected_count: usize,
    require_unambiguous: bool,
) -> Vec<String> {
    if tokens.is_empty() {
        return Vec::new();
    }
    let mut chosen: Vec<NumberToken> = Vec::with_capacity(expected_count);
    let mut cursor = 0usize;
    for number in 1..=expected_count {
        let Some(found) = tokens
            .iter()
            .find(|t| t.number == number && t.start >= cursor)
        else {
            return Vec::new();
        };
        cursor = found.end;
        chosen.push(*found);
    }
    if require_unambiguous && !chosen.iter().any(|t| t.unambiguous) {
        return Vec::new();
    }

    let mut result = Vec::new();
    for (index, token) in chosen.iter().enumerate() {
        let start = token.end;
        let end = if index + 1 < chosen.len() {
            chosen[index + 1].start
        } else {
            text.len()
        };
        let value = TRAILING_VALUE_RE
            .replace(text[start..end].trim(), "")
            .to_string();
        if value.is_empty() {
            return Vec::new();
        }
        result.push(value);
    }
    result
}

/// 把「1. xx 2. yy」这类带题号的答案拆成 expected_count 段（Python _split_numbered_answers）。
pub fn split_numbered_answers(answer: &str, expected_count: usize) -> Vec<String> {
    let text = ANSWER_LABEL_HEAD_RE
        .replace(strip_trailing_ai_notes(answer).trim(), "")
        .to_string();

    let tokens = parse_tokens(&TOKEN_RE, &text, |_, _| true);
    let result = collect_numbered(&tokens, &text, expected_count, false);
    if !result.is_empty() {
        return result;
    }

    let line_tokens = parse_tokens(&LINE_TOKEN_RE, &text, |text, end| {
        let after = &text[end..];
        let ends_with_dot = text[..end].trim_end().ends_with('.');
        let ambiguous = ends_with_dot
            && after.chars().next().is_some_and(char::is_numeric)
            && !DIGIT_DOT_DIGIT_RE.is_match(after);
        !ambiguous
    });
    collect_numbered(&line_tokens, &text, expected_count, true)
}

/// 选词填空 / 填空题的答案拆分：题号拆分 → 逐题号正则 → 逐行降级（Python _parse_banked_answer）。
pub fn parse_banked_answer(answer: &str, expected_count: usize) -> Vec<String> {
    let mut result = vec![String::new(); expected_count];
    let answer = normalize_answer_labels(&strip_trailing_ai_notes(answer));
    let answer = ANSWER_LABEL_HEAD_RE.replace(answer.trim(), "").to_string();

    let numbered = split_numbered_answers(&answer, expected_count);
    if !numbered.is_empty() {
        return numbered;
    }
    tracing::debug!(
        "    [调试] 清理后答案前200字: {}...",
        answer.chars().take(200).collect::<String>()
    );

    let mut matched_any = false;
    for i in 1..=expected_count {
        let patterns = number_patterns(i);
        if let Ok(Some(found)) = patterns.banked.captures(&answer) {
            if let Some(group) = found.get(1) {
                let clean = clean_extracted_answer(group.as_str()).replace('\n', " ");
                result[i - 1] = clean.clone();
                matched_any = true;
                tracing::debug!("    [调试] 成功提取空 {i}: '{clean}'");
                continue;
            }
        }
        tracing::debug!("    [调试] 题号 {i} 匹配失败或为空");
    }
    if matched_any {
        return result;
    }

    tracing::debug!("    [调试] 题号匹配完全失效，启动降级切分模式");
    let mut content_lines = Vec::new();
    for line in answer.split('\n').map(str::trim).filter(|l| !l.is_empty()) {
        let clean = LINE_PREFIX_RE.replace(line, "").trim().to_string();
        if !clean.is_empty() && !ONLY_DIGITS_RE.is_match(&clean) {
            content_lines.push(clean_extracted_answer(&clean));
        }
    }
    for (index, content) in content_lines.into_iter().take(expected_count).enumerate() {
        result[index] = content;
    }
    result
}

// ---------- 选择题字母（Python 7650-7674） ----------

static CHOICE_QUESTION_HEAD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\s*(?:单选题|多选题)\s*[：:]\s*").expect("内置正则必须合法"));
static CHOICE_LETTERS_FULL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[A-Z][A-Z\s,，、/;&+]*$").expect("内置正则必须合法"));
static SINGLE_UPPER_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[A-Z]").expect("内置正则必须合法"));

/// 去重并保持原顺序（Python list(dict.fromkeys(...))）。
pub fn dedup_keep_order<T: PartialEq + Clone>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut result: Vec<T> = Vec::new();
    for item in items {
        if !result.contains(&item) {
            result.push(item);
        }
    }
    result
}

/// 解析「B」「A, C」「AB」这类字母答案；出现合法字母之外的字母时整体作废（Python _parse_choice_letters）。
pub fn parse_choice_letters(answer: &str, valid_letters: &[String]) -> Vec<String> {
    let answer = CHOICE_QUESTION_HEAD_RE.replace(answer, "").to_string();
    let answer = clean_extracted_answer(&answer);
    let answer = answer
        .trim_end_matches(|c| c == '.' || c == '。')
        .to_uppercase();
    if !CHOICE_LETTERS_FULL_RE.is_match(&answer) {
        return Vec::new();
    }
    let letters = dedup_keep_order(
        SINGLE_UPPER_RE
            .find_iter(&answer)
            .map(|m| m.as_str().to_string()),
    );
    let valid: HashSet<String> = valid_letters.iter().map(|l| l.to_uppercase()).collect();
    if letters.iter().all(|l| valid.contains(l)) {
        letters
    } else {
        Vec::new()
    }
}

/// 模型给出选项原文时，反查选项字母（Python _letters_from_option_text）。
pub fn letters_from_option_text(answer: &str, options: &[QuestionOption]) -> Vec<String> {
    let text = answer.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let lowered = WHITESPACE_RE
        .replace_all(&text.to_lowercase(), " ")
        .to_string();
    let hits: Vec<String> = options
        .iter()
        .filter_map(|opt| {
            let body = opt.text.trim().to_lowercase();
            if body.chars().count() < 6 {
                return None;
            }
            let body = WHITESPACE_RE.replace_all(&body, " ").to_string();
            let probe: String = body.chars().take(40).collect();
            (!probe.is_empty() && lowered.contains(&probe)).then(|| opt.letter.to_uppercase())
        })
        .collect();
    dedup_keep_order(hits)
}

// ---------- 排序题（Python 5977-6003） ----------

static SORTING_SINGLE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^\s*\d+\s*[.、:：)\]]\s*([A-Z][A-Z\s,，、;；>→-]*)\s*$").expect("内置正则必须合法")
});
static SORTING_NUMBERED_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\d+\s*[.、)\]]\s*([A-Z])\b").expect("内置正则必须合法"));
static SINGLE_LETTER_WORD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b([A-Z])\b").expect("内置正则必须合法"));
static UPPER_RUN_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[A-Z]+").expect("内置正则必须合法"));

fn capture_group(re: &Regex, text: &str, group: usize) -> Vec<String> {
    re.captures_iter(text)
        .filter_map(|c| c.get(group))
        .map(|m| m.as_str().to_string())
        .collect()
}

/// 解析排序答案为字母顺序；长度与合法字母数不一致时返回空（Python _parse_sorting_order）。
pub fn parse_sorting_order(answer: &str, valid_letters: &[String]) -> Vec<String> {
    let valid: Vec<String> = valid_letters
        .iter()
        .filter(|l| !l.is_empty())
        .map(|l| l.to_uppercase())
        .collect();
    if valid.is_empty() {
        return Vec::new();
    }
    let upper = answer.to_uppercase();
    let single = SORTING_SINGLE_RE
        .captures(&upper)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());
    let source = single
        .as_deref()
        .map(str::to_owned)
        .unwrap_or_else(|| upper.clone());

    let numbered = capture_group(&SORTING_NUMBERED_RE, &source, 1);
    let mut candidates = if !numbered.is_empty() {
        numbered
    } else {
        capture_group(&SINGLE_LETTER_WORD_RE, &source, 1)
    };

    if candidates.len() < valid.len() {
        for chunk in UPPER_RUN_RE
            .find_iter(&source)
            .map(|m| m.as_str().to_string())
        {
            let letters: Vec<String> = chunk
                .chars()
                .filter(|c| valid.iter().any(|v| v == &c.to_string()))
                .map(|c| c.to_string())
                .collect();
            if letters.len() >= valid.len() {
                candidates = letters;
                break;
            }
        }
    }

    let order = dedup_keep_order(candidates.into_iter().filter(|l| valid.contains(l)));
    if order.len() == valid.len() {
        order
    } else {
        Vec::new()
    }
}

// ---------- 匹配题 / 段落匹配（Python 7509-7574） ----------

static PARAGRAPH_NUMBERED_RE: Lazy<FancyRegex> = Lazy::new(|| {
    fancy(
        r"(?:^|[\s,;，；])(\d{1,2})\s*[.、:：)）=\-]?\s*([A-Z])(?![A-Z])",
        "",
    )
});
static PARAGRAPH_ISOLATED_RE: Lazy<FancyRegex> =
    Lazy::new(|| fancy(r"(?<![A-Z])([A-Z])(?![A-Z])", ""));
static MATCHING_NUMBERED_RE: Lazy<FancyRegex> = Lazy::new(|| {
    fancy(
        r"(?:^|[\s,;，；、])(\d{1,2})\s*[.、:：)）=\-]\s*([A-Za-z])(?=$|[\s,.;:：，；、)）\]\n（(])",
        "",
    )
});
static ANSWER_PREFIX_RE: Lazy<Regex> =
    Lazy::new(|| plain(r"^(?:答案|参考答案|Answer|Answers|Result)\s*[：:]\s*", "i"));
static UPPER_RUN_ONLY_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[A-Z]{2,}$").expect("内置正则必须合法"));
static LOWER_RUN_ONLY_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[a-z]{2,}$").expect("内置正则必须合法"));
static HAS_LETTER_PAIR_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[A-Za-z]{2,}").expect("内置正则必须合法"));
static ISOLATED_LETTER_RE: Lazy<FancyRegex> =
    Lazy::new(|| fancy(r"(?<![A-Za-z])([A-Za-z])(?![A-Za-z])", ""));
/// 「1. a big house」里字母后紧跟小写英文词：该 a 是冠词而非选项。
static WHITESPACE_LEADING_LOWER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[ \t]+[a-z]{2,}").expect("内置正则必须合法"));

/// 段落匹配：解析「1. A 2. B」或无编号的孤立字母序列（Python _parse_paragraph_letters）。
pub fn parse_paragraph_letters(answer: &str, total: usize, pool: &[String]) -> Vec<String> {
    let text = answer.to_uppercase();
    let valid: HashSet<&String> = pool.iter().collect();
    let mut found: HashMap<usize, String> = HashMap::new();
    for caps in PARAGRAPH_NUMBERED_RE
        .captures_iter(&text)
        .filter_map(|capture| capture.ok())
    {
        let (Some(number), Some(letter)) = (caps.get(1), caps.get(2)) else {
            continue;
        };
        let number: usize = number.as_str().parse().unwrap_or(0);
        let idx = number.wrapping_sub(1);
        let letter = letter.as_str().to_string();
        if number >= 1 && idx < total && valid.contains(&letter) {
            found.entry(idx).or_insert(letter);
        }
    }
    if !found.is_empty() {
        return (0..total)
            .map(|i| found.get(&i).cloned().unwrap_or_default())
            .collect();
    }
    let seq: Vec<String> = PARAGRAPH_ISOLATED_RE
        .captures_iter(&text)
        .filter_map(|capture| capture.ok())
        .filter_map(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .filter(|c| valid.contains(c))
        .collect();
    let mut padded = seq;
    padded.resize(total, String::new());
    padded
}

/// 匹配题：解析「1. A」「1.A、2.B」或紧凑序列「ABCD」（Python _parse_matching_letters）。
pub fn parse_matching_letters(answer: &str, total: usize, pool: &[String]) -> Vec<String> {
    let valid: HashSet<String> = if pool.is_empty() {
        "ABCDEFGH".chars().map(|c| c.to_string()).collect()
    } else {
        pool.iter()
            .filter(|p| !p.trim().is_empty())
            .map(|p| p.trim().to_uppercase())
            .collect()
    };

    let mut numbered: HashMap<usize, String> = HashMap::new();
    // 要求编号后带显式分隔符且仅匹配单字母选项，兼容「1. A：说明」「1.A、2.B」，同时避免误抓英文正文冠词 a
    for caps in MATCHING_NUMBERED_RE
        .captures_iter(answer)
        .filter_map(|c| c.ok())
    {
        let Some(whole) = caps.get(0) else { continue };
        let (Some(number), Some(letter)) = (caps.get(1), caps.get(2)) else {
            continue;
        };
        let number: usize = number.as_str().parse().unwrap_or(0);
        let idx = number.wrapping_sub(1);
        let up = letter.as_str().to_uppercase();
        if number >= 1 && idx < total && valid.contains(&up) {
            // 排除紧跟英文正文词的小写冠词（如「1. a big house」），但保留纯字母答案「1. a」
            let tail: String = answer[whole.end()..].chars().take(24).collect();
            if letter.as_str() == "a" && WHITESPACE_LEADING_LOWER_RE.is_match(&tail) {
                continue;
            }
            numbered.entry(idx).or_insert(up);
        }
    }
    if !numbered.is_empty() {
        return (0..total)
            .map(|i| numbered.get(&i).cloned().unwrap_or_default())
            .collect();
    }

    // 无编号兜底：先剥离「Answer:」/「答案：」前缀，兼容紧凑字母序列（如 ABCD）与分隔字母行，忽略英文正文行
    let mut seq: Vec<String> = Vec::new();
    for line in answer.lines() {
        let cleaned = ANSWER_PREFIX_RE.replace(line.trim(), "").trim().to_string();
        if cleaned.is_empty() {
            continue;
        }
        if UPPER_RUN_ONLY_RE.is_match(&cleaned)
            && cleaned.chars().all(|ch| valid.contains(&ch.to_string()))
        {
            seq.extend(cleaned.chars().map(|c| c.to_string()));
            continue;
        }
        if LOWER_RUN_ONLY_RE.is_match(&cleaned)
            && cleaned.chars().count() == total
            && cleaned
                .chars()
                .all(|ch| valid.contains(&ch.to_uppercase().to_string()))
        {
            seq.extend(cleaned.chars().map(|c| c.to_uppercase().to_string()));
            continue;
        }
        if HAS_LETTER_PAIR_RE.is_match(&cleaned) {
            continue;
        }
        for caps in ISOLATED_LETTER_RE
            .captures_iter(&cleaned)
            .filter_map(|c| c.ok())
        {
            if let Some(found) = caps.get(1) {
                let up = found.as_str().to_uppercase();
                if valid.contains(&up) {
                    seq.push(up);
                }
            }
        }
    }
    if seq.len() >= total {
        seq.truncate(total);
    }
    seq
}

// ---------- 下拉题（Python 7818-7849） ----------

static SINGLE_ASCII_LETTER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[A-Za-z]$").expect("内置正则必须合法"));
static LETTER_WITH_BODY_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^([A-Za-z])\s*[.、:：)）]\s*(.+)$").expect("内置正则必须合法"));

/// 把字母型答案映射为下拉选项文本与序号；非字母答案原样返回（Python _resolve_dropdown_choice）。
pub fn resolve_dropdown_choice(ans: &str, options: &[String]) -> (String, i64) {
    let text = ans.trim();
    let options: Vec<&str> = options
        .iter()
        .map(|o| o.trim())
        .filter(|o| !o.is_empty())
        .collect();
    for (index, opt) in options.iter().enumerate() {
        if *opt == text {
            return ((*opt).to_string(), index as i64);
        }
    }
    let mut letter = String::new();
    let mut body = String::new();
    if SINGLE_ASCII_LETTER_RE.is_match(text) {
        letter = text.to_uppercase();
    } else if let Some(caps) = LETTER_WITH_BODY_RE.captures(text) {
        if let (Some(l), Some(b)) = (caps.get(1), caps.get(2)) {
            letter = l.as_str().to_uppercase();
            body = b.as_str().trim().to_string();
        }
    }
    if !body.is_empty() {
        for (index, opt) in options.iter().enumerate() {
            if opt.to_lowercase() == body.to_lowercase() {
                return ((*opt).to_string(), index as i64);
            }
        }
    }
    if !letter.is_empty() {
        let index = letter
            .chars()
            .next()
            .map(|c| c as i64 - 'A' as i64)
            .unwrap_or(-1);
        if index >= 0 && (index as usize) < options.len() {
            return (options[index as usize].to_string(), index);
        }
        return if !body.is_empty() {
            (body, index)
        } else {
            (String::new(), index)
        };
    }
    (text.to_string(), -1)
}

// ---------- 文本清理（Python 7441-7457、6287-6295、7424-7439） ----------

static DIRECT_ANSWER_LABEL_RE: Lazy<Regex> =
    Lazy::new(|| plain(r"^(My voice文字作答|简答题|答案|Answer)[：:]\s*", "i"));
static DIRECT_ANSWER_NUMBER_RE: Lazy<FancyRegex> =
    Lazy::new(|| fancy(r"^\d+\s*(?:\.(?!\d)|[、)\]])\s*", ""));

/// 去掉文本题答案开头的「简答题：」「1.」等前缀（Python _clean_direct_text_answer）。
pub fn clean_direct_text_answer(answer: &str) -> String {
    let answer = DIRECT_ANSWER_LABEL_RE
        .replace(answer.trim(), "")
        .to_string();
    DIRECT_ANSWER_NUMBER_RE
        .replace(answer.trim(), "")
        .trim()
        .to_string()
}

/// 把文本题答案裁剪到 max_chars 个字符以内，尽量落在句末（Python _limit_text_answer）。
pub fn limit_text_answer(answer: &str, max_chars: usize) -> String {
    let answer = WHITESPACE_RE.replace_all(answer, " ").trim().to_string();
    if answer.chars().count() <= max_chars {
        return answer;
    }
    let clipped: String = answer.chars().take(max_chars).collect();
    let clipped = clipped.trim_end().to_string();
    let sentence_end = [".", "!", "?"]
        .iter()
        .filter_map(|p| clipped.rfind(p))
        .max()
        .map(|byte| clipped[..byte].chars().count())
        .unwrap_or(usize::MAX);
    if sentence_end != usize::MAX && sentence_end as f64 >= max_chars as f64 * 0.6 {
        clipped.chars().take(sentence_end + 1).collect()
    } else {
        clipped
    }
}

/// 若 answer 以 hint 开头（忽略大小写），去掉 hint 与其后空白（Python _strip_given_prefix）。
pub fn strip_given_prefix(hint: &str, answer: &str) -> String {
    let text = answer.trim();
    let prefix = hint.trim();
    if text.is_empty() || prefix.is_empty() {
        return text.to_string();
    }
    let prefix_len = prefix.chars().count();
    if text.chars().count() > prefix_len {
        let cut = text
            .char_indices()
            .nth(prefix_len)
            .map(|(b, _)| b)
            .unwrap_or(text.len());
        if text[..cut].to_lowercase() == prefix.to_lowercase() {
            return text[cut..].trim_start().to_string();
        }
    }
    text.to_string()
}

/// PDF 里按空格贪心换行（Python _wrap_pdf_text）。
pub fn wrap_pdf_text(text: &str, width: usize) -> Vec<String> {
    let normalized = WHITESPACE_RE.replace_all(text, " ").trim().to_string();
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in normalized.split(' ').filter(|w| !w.is_empty()) {
        if current.is_empty() {
            current = word.to_string();
        } else if current.chars().count() + 1 + word.chars().count() <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

// ---------- 听力填空归一化（Python 8064-8121） ----------

static TRAILING_AT_RE: Lazy<Regex> = Lazy::new(|| plain(r"\s+at\s+.+$", "i"));
static TRAILING_IN_RE: Lazy<Regex> = Lazy::new(|| plain(r"\s+in\s+.+$", "i"));
static LEFT_PREPOSITION_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b(to|for|at|in|on)\s*$").expect("内置正则必须合法"));
static LEFT_EXPECTS_ING_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b(?:i'm|we're|you're|they're|he's|she's|is|are|am)\s*$")
        .expect("内置正则必须合法")
});
static WORD_HEAD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^([A-Za-z]+)\b(.*)$").expect("内置正则必须合法"));

/// 左侧上下文以 be 动词 / 'm / 're 结尾时，空格处应填现在分词（Python _listening_left_expects_ing）。
pub fn listening_left_expects_ing(left_context: &str) -> bool {
    LEFT_EXPECTS_ING_RE.is_match(&left_context.trim().to_lowercase())
}

/// 把短语首词变成现在分词（Python _to_present_participle_phrase）。
pub fn to_present_participle_phrase(answer: &str) -> String {
    let Some(caps) = WORD_HEAD_RE.captures(answer.trim()) else {
        return answer.to_string();
    };
    let (Some(verb), Some(rest)) = (caps.get(1), caps.get(2)) else {
        return answer.to_string();
    };
    let lower = verb.as_str().to_lowercase();
    if lower.ends_with("ing") {
        return answer.to_string();
    }
    let replacement = match lower.as_str() {
        "go" => "going",
        "have" => "having",
        "get" => "getting",
        "meet" => "meeting",
        "visit" => "visiting",
        "watch" => "watching",
        "see" => "seeing",
        "start" => "starting",
        _ => return answer.to_string(),
    };
    let mut replacement = replacement.to_string();
    if verb.as_str().chars().next().is_some_and(char::is_uppercase) {
        replacement = format!("{}{}", replacement[..1].to_uppercase(), &replacement[1..]);
    }
    format!("{replacement}{}", rest.as_str())
}

/// 在首个（忽略大小写的）needle 之前截断（Python re.split(connector, ans, flags=re.I)[0]）。
fn split_before(text: &str, needle: &str) -> String {
    plain(&regex::escape(needle), "i")
        .split(text)
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 听力填空的答案按上下文裁掉重复的介词 / 地点状语（Python _normalize_listening_blank_answer）。
pub fn normalize_listening_blank_answer(
    left_context: &str,
    right_context: &str,
    answer: &str,
) -> String {
    let mut ans = WHITESPACE_RE
        .replace_all(&clean_extracted_answer(answer), " ")
        .trim()
        .to_string();
    let left = left_context.to_lowercase();
    let right = right_context.to_lowercase();

    if let Some(found) = LEFT_PREPOSITION_RE.find(&left) {
        let head = plain(
            &format!(r"^{}\s+", regex::escape(found.as_str().trim())),
            "i",
        );
        ans = head.replace(&ans, "").trim().to_string();
    }
    if right.starts_with("at ") || right.starts_with("at the ") {
        ans = TRAILING_AT_RE.replace(&ans, "").trim().to_string();
    }
    if right.starts_with("in ") || right.starts_with("in the ") {
        ans = TRAILING_IN_RE.replace(&ans, "").trim().to_string();
    }

    if ans.split_whitespace().count() > 8 {
        for connector in [" at ", " in ", " to ", " and "] {
            if ans.to_lowercase().contains(connector) {
                ans = split_before(&ans, connector);
                break;
            }
        }
    }

    if listening_left_expects_ing(&left) {
        ans = to_present_participle_phrase(&ans);
    }
    ans
}

// ---------- 口语分句（Python 6777-6787） ----------

/// 把口语稿按句子均分到 count 段（Python _split_speech）。
pub fn split_speech(text: &str, count: usize) -> Vec<String> {
    static SPEECH_SPLIT_RE: Lazy<FancyRegex> = Lazy::new(|| fancy(r"(?<=[.!?])\s+", ""));
    let count = count.max(1);
    let sentences: Vec<String> = SPEECH_SPLIT_RE
        .split(text)
        .filter_map(std::result::Result::ok)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if sentences.len() <= 1 {
        let mut parts = vec![text.to_string()];
        parts.resize(count, String::new());
        return parts;
    }
    let size = sentences.len().div_ceil(count).max(1);
    let mut chunks: Vec<String> = sentences
        .chunks(size)
        .map(|chunk| chunk.join(" "))
        .filter(|c| !c.is_empty())
        .collect();
    while chunks.len() < count {
        chunks.push(String::new());
    }
    chunks.truncate(count);
    chunks
}

// ---------- 提交按钮文案判定（Python 7579-7600） ----------

const NAVIGATION_KEYWORDS: [&str; 8] = [
    "上一题",
    "下一题",
    "上一页",
    "下一页",
    "prev",
    "previous",
    "next",
    "nextquestion",
];
const ALREADY_SUBMITTED_KEYWORDS: [&str; 5] =
    ["已提交", "已完成", "提交成功", "保存成功", "submitted"];
const SUBMIT_KEYWORDS: [&str; 6] = ["提交", "确认提交", "完成", "submit", "done", "finish"];

/// 按钮可见文本：text 为空时退回 aria-label，去所有空白并小写（Python _button_text）。
pub fn button_text(text: &str, aria_label: Option<&str>) -> String {
    let raw = if text.is_empty() {
        aria_label.unwrap_or("")
    } else {
        text
    };
    WHITESPACE_RE.replace_all(raw, "").to_lowercase()
}

/// 是否为「上一题 / 下一题」等导航按钮（Python _is_navigation_button）。
pub fn is_navigation_button_text(text: &str) -> bool {
    NAVIGATION_KEYWORDS.iter().any(|k| text.contains(k))
}

/// 是否为可点击的提交按钮：排除导航与已提交状态，再看关键词或 type=submit（Python _is_submit_button）。
pub fn is_submit_button_text(text: &str, tag_name: &str, type_attr: Option<&str>) -> bool {
    if is_navigation_button_text(text) {
        return false;
    }
    if ALREADY_SUBMITTED_KEYWORDS.iter().any(|k| text.contains(k)) {
        return false;
    }
    if SUBMIT_KEYWORDS.iter().any(|k| text.contains(k)) {
        return true;
    }
    tag_name.to_lowercase() == "button" && type_attr.unwrap_or("").to_lowercase() == "submit"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letters(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn normalize_labels_inserts_newline_before_numbering() {
        assert_eq!(
            normalize_answer_labels("答案：1. apple 答案：2. banana"),
            "答案：1. apple\n答案：2. banana"
        );
        // 行首题号不动（(?<!^)）
        assert!(normalize_answer_labels("1. apple").starts_with("1."));
    }

    #[test]
    fn clean_extracted_answer_strips_label_and_number() {
        assert_eq!(
            clean_extracted_answer("答案：1. hello world"),
            "hello world"
        );
        assert_eq!(clean_extracted_answer("空 2、good"), "good");
        assert_eq!(clean_extracted_answer("Blank 3: fine 答案："), "fine");
        assert_eq!(clean_extracted_answer(""), "");
    }

    #[test]
    fn extract_by_number_picks_matching_question() {
        let answer = "1. first answer\n2. second answer\n3. third";
        assert_eq!(extract_answer_by_number(answer, 2), "second answer");
        assert_eq!(extract_answer_by_number(answer, 3), "third");
        assert_eq!(extract_answer_by_number(answer, 4), "");
    }

    #[test]
    fn extract_by_number_ignores_answer_that_starts_with_digit() {
        assert_eq!(extract_answer_by_number("简答题：1. 42", 1), "42");
        assert_eq!(
            extract_answer_by_number("1. 2023 was a good year", 1),
            "2023 was a good year"
        );
    }

    #[test]
    fn banked_answer_splits_numbered_items() {
        let parsed = parse_banked_answer("1. achieve\n2. believe\n3. create", 3);
        assert_eq!(parsed, vec!["achieve", "believe", "create"]);
        let inline = parse_banked_answer("1. apple 2. banana 3. cherry", 3);
        assert_eq!(inline, vec!["apple", "banana", "cherry"]);
    }

    #[test]
    fn banked_answer_strips_trailing_note() {
        let parsed = parse_banked_answer("1. run\n2. jump\n\n注：以上仅供参考", 2);
        assert_eq!(parsed, vec!["run", "jump"]);
        let inline = parse_banked_answer("1. run 2. jump （注：仅供参考）", 2);
        assert_eq!(inline, vec!["run", "jump"]);
    }

    #[test]
    fn banked_answer_keeps_note_that_precedes_numbered_items() {
        let parsed = parse_banked_answer("选词填空\n说明：以下是答案\n1. a\n2. b", 2);
        assert_eq!(parsed, vec!["a", "b"]);
    }

    #[test]
    fn banked_answer_falls_back_to_lines_without_numbering() {
        let parsed = parse_banked_answer("alpha\nbeta\ngamma", 3);
        assert_eq!(parsed, vec!["alpha", "beta", "gamma"]);
        assert_eq!(
            parse_banked_answer("alpha\nbeta", 3),
            vec!["alpha", "beta", ""]
        );
    }

    #[test]
    fn banked_answer_handles_blank_prefixes_and_empty_input() {
        assert_eq!(
            parse_banked_answer("Blank 1. dog\nBlank 2. cat", 2),
            vec!["dog", "cat"]
        );
        assert_eq!(parse_banked_answer("", 2), vec!["", ""]);
    }

    #[test]
    fn numbered_split_treats_decimal_as_ambiguous() {
        // 「3.14」里的 3. 不是题号；只有行首无歧义时才采用行 token
        assert_eq!(
            split_numbered_answers("1. pi is 3.14\n2. ok", 2),
            vec!["pi is 3.14", "ok"]
        );
    }

    #[test]
    fn choice_letters_parses_single_and_multi() {
        let valid = letters(&["A", "B", "C", "D"]);
        assert_eq!(parse_choice_letters("B", &valid), vec!["B"]);
        assert_eq!(parse_choice_letters("A, C", &valid), vec!["A", "C"]);
        assert_eq!(parse_choice_letters("单选题：D.", &valid), vec!["D"]);
        assert_eq!(parse_choice_letters("答案：BD", &valid), vec!["B", "D"]);
        assert_eq!(parse_choice_letters("E", &valid), Vec::<String>::new());
        assert_eq!(
            parse_choice_letters("I think B", &valid),
            Vec::<String>::new()
        );
    }

    #[test]
    fn letters_from_option_text_matches_long_option_bodies() {
        let options = vec![
            QuestionOption {
                letter: "A".into(),
                text: "He is a doctor".into(),
                ..Default::default()
            },
            QuestionOption {
                letter: "B".into(),
                text: "short".into(),
                ..Default::default()
            },
            QuestionOption {
                letter: "C".into(),
                text: "They are playing football".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            letters_from_option_text("They are playing football, I think", &options),
            vec!["C"]
        );
        assert_eq!(
            letters_from_option_text("nothing relevant", &options),
            Vec::<String>::new()
        );
    }

    #[test]
    fn sorting_order_from_numbered_and_plain_letters() {
        let valid = letters(&["A", "B", "C"]);
        assert_eq!(
            parse_sorting_order("3. C 1. A 2. B", &valid),
            vec!["C", "A", "B"]
        );
        assert_eq!(
            parse_sorting_order("1 C 2 A 3 B", &valid),
            vec!["C", "A", "B"]
        );
        assert_eq!(parse_sorting_order("C A B", &valid), vec!["C", "A", "B"]);
    }

    #[test]
    fn sorting_order_requires_every_valid_letter() {
        let valid = letters(&["A", "B", "C"]);
        assert_eq!(parse_sorting_order("CAB", &valid), vec!["C", "A", "B"]);
        assert_eq!(parse_sorting_order("C A", &valid), Vec::<String>::new());
        assert_eq!(
            parse_sorting_order("anything", &valid),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_sorting_order("CAB", &letters(&[])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn matching_letters_prefers_numbered_items() {
        let pool = letters(&["A", "B", "C"]);
        assert_eq!(
            parse_matching_letters("1. A 2. C 3. B", 3, &pool),
            vec!["A", "C", "B"]
        );
        assert_eq!(parse_matching_letters("1.A、2.B", 2, &pool), vec!["A", "B"]);
    }

    #[test]
    fn matching_letters_falls_back_to_sequences_and_skips_english() {
        let pool = letters(&["A", "B", "C", "D"]);
        assert_eq!(
            parse_matching_letters("ABCD", 4, &pool),
            vec!["A", "B", "C", "D"]
        );
        assert_eq!(
            parse_matching_letters("abcd", 4, &pool),
            vec!["A", "B", "C", "D"]
        );
        assert_eq!(
            parse_matching_letters("1. a big house\n2. b", 2, &pool),
            vec!["", "B"]
        );
        assert_eq!(
            parse_matching_letters("The answer is unclear", 2, &pool),
            Vec::<String>::new()
        );
    }

    #[test]
    fn matching_letters_default_pool_is_abcdefgh() {
        assert_eq!(parse_matching_letters("1. H 2. A", 2, &[]), vec!["H", "A"]);
    }

    #[test]
    fn paragraph_letters_numbered_and_isolated() {
        let pool = letters(&[
            "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O",
        ]);
        assert_eq!(
            parse_paragraph_letters("1. C 2. A 3. B", 3, &pool),
            vec!["C", "A", "B"]
        );
        assert_eq!(
            parse_paragraph_letters("C A B", 3, &pool),
            vec!["C", "A", "B"]
        );
        assert_eq!(parse_paragraph_letters("CAB", 2, &pool), vec!["", ""]);
    }

    #[test]
    fn dropdown_choice_resolves_letter_to_option_text() {
        let options = letters(&["/s/", "/z/", "/ɪz/"]);
        assert_eq!(
            resolve_dropdown_choice("A", &options),
            ("/s/".to_string(), 0)
        );
        assert_eq!(
            resolve_dropdown_choice("c. /ɪz/", &options),
            ("/ɪz/".to_string(), 2)
        );
        assert_eq!(
            resolve_dropdown_choice("/z/", &options),
            ("/z/".to_string(), 1)
        );
        assert_eq!(resolve_dropdown_choice("E", &options), (String::new(), 4));
        assert_eq!(
            resolve_dropdown_choice("custom text", &options),
            ("custom text".to_string(), -1)
        );
    }

    #[test]
    fn direct_text_answer_strips_labels() {
        assert_eq!(
            clean_direct_text_answer("简答题：1. My answer"),
            "My answer"
        );
        assert_eq!(clean_direct_text_answer("Answer: hello"), "hello");
        assert_eq!(clean_direct_text_answer("2、plain"), "plain");
    }

    #[test]
    fn limit_text_answer_prefers_sentence_end() {
        let long = "Sentence one. Sentence two. Sentence three.";
        let limited = limit_text_answer(long, 30);
        assert_eq!(limited, "Sentence one. Sentence two.");
        assert_eq!(limit_text_answer("short", 30), "short");
        assert_eq!(limit_text_answer("  a   b  ", 30), "a b");
    }

    #[test]
    fn strip_given_prefix_removes_hint_prefix_case_insensitively() {
        assert_eq!(strip_given_prefix("the", "The quick fox"), "quick fox");
        assert_eq!(strip_given_prefix("the", "the"), "the");
        assert_eq!(strip_given_prefix("", "word"), "word");
    }

    #[test]
    fn wrap_pdf_text_greedy_lines() {
        assert_eq!(
            wrap_pdf_text("aa bb cc dd ee", 5),
            vec!["aa bb", "cc dd", "ee"]
        );
        assert_eq!(wrap_pdf_text("   ", 10), Vec::<String>::new());
    }

    #[test]
    fn listening_answer_drops_duplicate_preposition_and_place() {
        assert_eq!(
            normalize_listening_blank_answer("I want to", "school.", "to school"),
            "school"
        );
        assert_eq!(
            normalize_listening_blank_answer("She is", "at the moment.", "working at the moment"),
            "working"
        );
        assert_eq!(
            normalize_listening_blank_answer("", "", "1. answer"),
            "answer"
        );
    }

    #[test]
    fn listening_answer_uses_present_participle_and_splits_long() {
        assert_eq!(
            normalize_listening_blank_answer("They are", ".", "go to school"),
            "going to school"
        );
        assert_eq!(to_present_participle_phrase("Go home"), "Going home");
        assert_eq!(to_present_participle_phrase("went home"), "went home");
        let long = "one two three four five six seven eight nine at the park";
        assert_eq!(
            normalize_listening_blank_answer("", "", long),
            "one two three four five six seven eight nine"
        );
    }

    #[test]
    fn split_speech_distributes_sentences_evenly() {
        assert_eq!(
            split_speech("One. Two. Three.", 3),
            vec!["One.", "Two.", "Three."]
        );
        assert_eq!(
            split_speech("Only one sentence.", 3),
            vec!["Only one sentence.", "", ""]
        );
        assert_eq!(split_speech("A! B? C. D.", 2), vec!["A! B?", "C. D."]);
    }

    #[test]
    fn strip_trailing_ai_notes_handles_note_lines() {
        assert_eq!(strip_trailing_ai_notes("1. a\n\n---\n注：仅供参考"), "1. a");
        assert_eq!(
            strip_trailing_ai_notes("plain (Note: ignore this)"),
            "plain"
        );
        assert_eq!(strip_trailing_ai_notes("注：全部"), "注：全部");
    }

    #[test]
    fn submit_button_text_classification() {
        let submit = button_text("提 交", None);
        assert!(is_submit_button_text(&submit, "button", None));
        assert!(is_submit_button_text(&button_text("Next", None), "button", None) == false);
        assert!(!is_submit_button_text(
            &button_text("", Some("已提交")),
            "button",
            None
        ));
        assert!(is_submit_button_text("", "button", Some("submit")));
        assert!(!is_submit_button_text(
            &button_text("上一题", None),
            "button",
            Some("submit")
        ));
        assert!(is_navigation_button_text(&button_text(
            "Previous Question",
            None
        )));
    }
}
