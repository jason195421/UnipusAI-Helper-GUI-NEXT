//! Rust port of `unipus_helper/accuracy_control.py`.
//!
//! Sorting / perturbation logic is kept byte-for-byte equivalent at the
//! semantic level. The random stream is CPython's MT19937 (see `py_random`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use fancy_regex::{Captures, Regex};
use serde_json::Value;

use crate::json_util::{as_text, object, strip};
use crate::py_random::PyRandom;

const OBJECTIVE_TYPE_NAMES: &[&str] = &[
    "SINGLE_CHOICE", "LISTENING_CHOICE", "VIDEO_CHOICE", "VOCABULARY_TEST",
    "MULTIPLE_CHOICE", "TRUE_FALSE", "SORTING", "MATCHING", "PARAGRAPH_MATCH",
    "LINK_MATCH", "DROPDOWN_SELECT", "BANKED_CLOZE", "FILL_IN", "LISTENING_FILL_IN",
];

static RANGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(\d+(?:\.\d+)?)\s*%?\s*(?:[-~–—]\s*(\d+(?:\.\d+)?)\s*%?)?\s*$").unwrap()
});
static TF_LABELED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|\n)\s*(?:答案|Answer)\s*[：:]\s*(.+)").unwrap()
});
static TF_INDEX_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[\(\（]\s*\d+\s*[\)\）]|\d+\s*[.、:：)）\]])\s*").unwrap()
});
static TF_WHITESPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static TF_LEADING_EN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(TRUE|FALSE|T|F)(?=$|[\s,.;:：，。、!！)）\]（(—\-])").unwrap()
});
static TF_LEADING_NEG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:不|非|并非|未|没|没有|不是)\s*(?:完全)?\s*(?:正确|对|是|真)").unwrap()
});
static TF_LEADING_FALSE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:错误|错|否|×|不对|假)(?=$|[，。、；：,.;:!?！？)）\]（(—\-])").unwrap()
});
static TF_LEADING_TRUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:正确|对|是|√|真)(?=$|[，。、；：,.;:!?！？)）\]（(—\-])").unwrap()
});
static TF_NEG_ANYWHERE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:不|非|并非|未|没|没有|不是)\s*(?:完全)?\s*(?:正确|对|是|真)").unwrap()
});
static TF_NEG_EN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:NOT\s*[-_]?\s*(?:TRUE|T)|ISN['’]?T\s+TRUE|UNTRUE|INCORRECT|FALSE)\b").unwrap()
});
static TF_NUM_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\d\s.、):：\]]+").unwrap());
static TF_WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?<![A-Z])(TRUE|FALSE|T|F)(?![A-Z])").unwrap());
static INVISIBLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\u{200b}-\u{200f}\u{202a}-\u{202e}\u{2060}-\u{206f}\u{feff}\x00-\x08\x0b\x0c\x0e-\x1f\x7f]+").unwrap()
});
static LEADING_CHOICE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:单选题|多选题)\s*[：:]\s*").unwrap()
});
static ALL_CHOICE_LETTERS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z\s,，、/;&+]*$").unwrap());
static LETTER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Z]").unwrap());
static SORTING_SINGLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*\d+\s*[.、:：)\]]\s*([A-Z][A-Z\s,，、;；>→-]*)\s*$").unwrap()
});
static SORTING_NUMBERED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d+\s*[.、)\]]\s*([A-Z])\b").unwrap()
});
static SORTING_WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([A-Z])\b").unwrap());
static SORTING_CHUNK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Z]+").unwrap());
static NUMBERED_PAIR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s,;，；])(\d{1,2})\s*[.、:：)）=\-]?\s*([A-Z])(?![A-Z])").unwrap()
});
static SINGLE_LETTER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?<![A-Z])([A-Z])(?![A-Z])").unwrap()
});
static LINK_PAIR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d+)\s*[.\-:：)）]?\s*([A-Za-z])").unwrap()
});
static NUMBER_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?<![\d.])(?:(?:空|Blank)\s*)?(\d{1,2})\s*(?:\.(?!\d)|\.(?=\d+\.\d)|[、:：\)\]])").unwrap()
});
static BANKED_LABEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)\s*[：:]\s*").unwrap()
});
static DIGIT_ONLY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+$").unwrap());
static NUM_ANY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
static ALPHA_ANY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]+").unwrap());
static HAS_ALPHA_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]").unwrap());

fn captures<'t>(re: &Regex, text: &'t str) -> Option<Captures<'t>> {
    re.captures(text).ok().flatten()
}

fn replace_all(re: &Regex, text: &str, replacement: &str) -> String {
    re.replace_all(text, replacement).into_owned()
}

fn replace(re: &Regex, text: &str, replacement: &str) -> String {
    re.replace(text, replacement).into_owned()
}

fn group<'c, 't>(caps: &'c Captures<'t>, index: usize) -> &'t str {
    caps.get(index).map(|m| m.as_str()).unwrap_or("")
}

pub fn fmt_number(value: f64) -> String {
    let rounded = (value * 100.0).round_ties_even() / 100.0;
    if rounded.fract() == 0.0 {
        format!("{}", rounded as i64)
    } else {
        format!("{}", rounded)
    }
}

pub fn parse_target_accuracy(raw: Option<&Value>) -> Result<(f64, f64, String), String> {
    match raw {
        None | Some(Value::Null) => Ok((100.0, 100.0, "100".to_string())),
        Some(Value::String(text)) if strip(text).is_empty() => {
            Ok((100.0, 100.0, "100".to_string()))
        }
        Some(Value::Bool(_)) => Err("目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）".to_string()),
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if !value.is_finite() || !(0.0..=100.0).contains(&value) {
                return Err("目标正确率必须是 0–100 之间的数值".to_string());
            }
            let value = (value * 100.0).round_ties_even() / 100.0;
            Ok((value, value, fmt_number(value)))
        }
        Some(value) => {
            let text = strip(&as_text(value)).to_string();
            let caps = captures(&RANGE_RE, &text)
                .ok_or_else(|| "目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）".to_string())?;
            let low = group(&caps, 1).parse::<f64>().unwrap_or(f64::NAN);
            let high = if caps.get(2).is_some() {
                group(&caps, 2).parse::<f64>().unwrap_or(f64::NAN)
            } else {
                low
            };
            if !low.is_finite() || !high.is_finite() {
                return Err("目标正确率必须是 0–100 之间的数值".to_string());
            }
            if !(0.0..=100.0).contains(&low) || !(low..=100.0).contains(&high) {
                return Err("目标正确率区间需满足 0 ≤ 下限 ≤ 上限 ≤ 100".to_string());
            }
            let low = (low * 100.0).round_ties_even() / 100.0;
            let high = (high * 100.0).round_ties_even() / 100.0;
            let canonical = if low == high {
                fmt_number(low)
            } else {
                format!("{}-{}", fmt_number(low), fmt_number(high))
            };
            Ok((low, high, canonical))
        }
    }
}

pub fn effective_score_threshold(
    score_threshold: f64,
    target_range: (f64, f64),
    is_record_or_subjective: bool,
    record_score_threshold: f64,
    tolerance: f64,
) -> f64 {
    if is_record_or_subjective {
        return record_score_threshold;
    }
    let (low, high) = target_range;
    if low >= 100.0 && high >= 100.0 {
        score_threshold
    } else {
        score_threshold.min(0.0_f64.max(low - tolerance))
    }
}

fn clean_extracted(answer: &str) -> String {
    let mut text = strip(answer).to_string();
    let pattern = format!(
        r"(?i)^{}\s*[：:]\s*",
        r"(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)"
    );
    let re = Regex::new(&pattern).unwrap();
    text = replace(&re, &text, "");
    let pattern = format!(r"(?i)^(?:{})\s*", r"(?:空\s*)?\d+\s*[.、:：\)\]]|Blank\s*\d+\s*[.、:：\)\]]");
    let re = Regex::new(&pattern).unwrap();
    text = replace(&re, strip(&text), "");
    let pattern = format!(
        r"(?i)\s*{}\s*[：:]\s*$",
        r"(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)"
    );
    let re = Regex::new(&pattern).unwrap();
    strip(&replace(&re, strip(&text), "")).to_string()
}

fn parse_choice_letters(answer: &str, valid: &[String]) -> Vec<String> {
    let text = replace(&LEADING_CHOICE_RE, answer, "");
    let text = clean_extracted(&text);
    let text = text.trim_end_matches(['.', '。']).to_uppercase();
    if captures(&ALL_CHOICE_LETTERS_RE, &text).is_none() {
        return Vec::new();
    }
    let valid_set: HashSet<String> = valid.iter().map(|v| v.to_uppercase()).collect();
    let mut letters = Vec::new();
    for caps in LETTER_RE.find_iter(&text).flatten() {
        let letter = caps.as_str().to_string();
        if !letters.contains(&letter) {
            letters.push(letter);
        }
    }
    if !letters.is_empty() && letters.iter().all(|l| valid_set.contains(l)) {
        letters
    } else {
        Vec::new()
    }
}

pub fn normalize_tf(answer: &str) -> String {
    let mut raw = strip(&replace_all(&INVISIBLE_RE, answer, "")).to_string();
    if raw.is_empty() {
        return String::new();
    }
    let mut last = None;
    for caps in TF_LABELED_RE.captures_iter(&raw).flatten() {
        last = Some(group(&caps, 1).trim().to_string());
    }
    if let Some(value) = last {
        raw = value;
    }
    let stripped = replace(&TF_INDEX_PREFIX_RE, &raw, "");
    let compact = replace_all(&TF_WHITESPACE_RE, strip(&stripped), "");
    let upper = stripped.to_uppercase();

    if let Some(caps) = captures(&TF_LEADING_EN_RE, &upper) {
        return if matches!(group(&caps, 1), "TRUE" | "T") {
            "T"
        } else {
            "F"
        }
        .to_string();
    }
    if captures(&TF_LEADING_NEG_RE, &compact).is_some()
        || captures(&TF_LEADING_FALSE_RE, &compact).is_some()
    {
        return "F".to_string();
    }
    if captures(&TF_LEADING_TRUE_RE, &compact).is_some() {
        return "T".to_string();
    }
    let trimmed = compact.trim_end_matches(['。', '.']);
    if captures(&TF_NEG_ANYWHERE_RE, &compact).is_some()
        || compact.contains("错误")
        || matches!(trimmed, "错" | "否" | "×" | "不对" | "假" | "不是")
        || captures(&TF_NEG_EN_RE, &upper).is_some()
    {
        return "F".to_string();
    }
    if compact.contains("正确") || matches!(trimmed, "对" | "是" | "√" | "真") {
        return "T".to_string();
    }
    let text = replace(&TF_NUM_PREFIX_RE, &upper, "");
    if let Some(caps) = captures(&TF_WORD_RE, &text) {
        return if matches!(group(&caps, 1), "TRUE" | "T") {
            "T"
        } else {
            "F"
        }
        .to_string();
    }
    String::new()
}

fn parse_sorting_order(answer: &str, valid: &[String]) -> Vec<String> {
    let valid: Vec<String> = valid.iter().filter(|v| !v.is_empty()).map(|v| v.to_uppercase()).collect();
    let valid_set: HashSet<String> = valid.iter().cloned().collect();
    if valid.is_empty() {
        return Vec::new();
    }
    let mut upper = answer.to_uppercase();
    if let Some(caps) = captures(&SORTING_SINGLE_RE, &upper) {
        upper = group(&caps, 1).to_string();
    }
    let mut candidates: Vec<String> = Vec::new();
    for caps in SORTING_NUMBERED_RE.captures_iter(&upper).flatten() {
        candidates.push(group(&caps, 1).to_string());
    }
    if candidates.is_empty() {
        for caps in SORTING_WORD_RE.captures_iter(&upper).flatten() {
            candidates.push(group(&caps, 1).to_string());
        }
    }
    if candidates.len() < valid.len() {
        for caps in SORTING_CHUNK_RE.find_iter(&upper).flatten() {
            let whole = caps.as_str();
            let letters: Vec<String> = whole
                .chars()
                .filter(|c| valid_set.contains(&c.to_string()))
                .map(|c| c.to_string())
                .collect();
            if letters.len() >= valid.len() {
                candidates = letters;
                break;
            }
        }
    }
    let mut order = Vec::new();
    for letter in candidates {
        if valid_set.contains(&letter) && !order.contains(&letter) {
            order.push(letter);
        }
    }
    if order.len() == valid.len() {
        order
    } else {
        Vec::new()
    }
}

fn parse_numbered_letters(answer: &str, total: usize, pool: &[String]) -> Vec<String> {
    let text = answer.to_uppercase();
    let valid: HashSet<String> = pool
        .iter()
        .map(|x| strip(x).to_uppercase())
        .filter(|x| !x.is_empty())
        .collect();
    if valid.is_empty() || total == 0 {
        return Vec::new();
    }
    let mut found: HashMap<usize, String> = HashMap::new();
    for caps in NUMBERED_PAIR_RE.captures_iter(&text).flatten() {
        let num = group(&caps, 1).parse::<usize>().unwrap_or(0);
        let letter = group(&caps, 2).to_string();
        let idx = num.saturating_sub(1);
        if idx < total && valid.contains(&letter) {
            found.entry(idx).or_insert(letter);
        }
    }
    if !found.is_empty() {
        return (0..total)
            .map(|i| found.get(&i).cloned().unwrap_or_default())
            .collect();
    }
    let mut seq: Vec<String> = Vec::new();
    for caps in SINGLE_LETTER_RE.captures_iter(&text).flatten() {
        let letter = group(&caps, 1).to_string();
        if valid.contains(&letter) {
            seq.push(letter);
        }
    }
    if seq.len() >= total {
        seq.truncate(total);
        return seq;
    }
    seq.resize(total, String::new());
    seq
}

fn parse_link_pairs(answer: &str, prompt_count: usize, option_count: usize) -> Vec<(usize, String)> {
    let mut pairs = Vec::new();
    let mut seen = HashSet::new();
    for caps in LINK_PAIR_RE.captures_iter(answer).flatten() {
        let number = group(&caps, 1).parse::<usize>().unwrap_or(0);
        let letter = group(&caps, 2).to_ascii_uppercase();
        let index = number.saturating_sub(1);
        let pos = (letter.as_bytes()[0] as usize).saturating_sub(65);
        if index >= prompt_count || pos >= option_count || seen.contains(&index) {
            continue;
        }
        seen.insert(index);
        pairs.push((index, letter));
    }
    pairs
}

fn banked_number_prefix(i: usize) -> String {
    format!(r"(?:(?:空\s*)?{}\s*[.、:：\)\]]|Blank\s*{}\s*[.、:：\)\]])", i, i)
}

fn parse_banked_values(answer: &str, expected_count: usize) -> Vec<String> {
    if expected_count == 0 {
        return Vec::new();
    }
    let mut text = strip(answer).to_string();
    let split_re = Regex::new(&format!(
        r"(?i)(?<!^)(?<![$\w])\s+((?:{}\s*[：:]\s*)?(?:{}))",
        r"(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)",
        r"(?:空\s*)?\d+\s*[.、:：\)\]]|Blank\s*\d+\s*[.、:：\)\]]"
    )).unwrap();
    text = replace_all(&split_re, &text, "\n$1");
    text = replace(&BANKED_LABEL_RE, strip(&text), "");

    let mut tokens: Vec<(usize, usize, usize)> = Vec::new();
    for caps in NUMBER_TOKEN_RE.captures_iter(&text).flatten() {
        tokens.push((
            group(&caps, 1).parse::<usize>().unwrap_or(0),
            caps.get(0).unwrap().start(),
            caps.get(0).unwrap().end(),
        ));
    }
    if !tokens.is_empty() {
        let mut chosen: HashMap<usize, (usize, usize, usize)> = HashMap::new();
        let mut cursor = 0usize;
        let mut ok = true;
        for number in 1..=expected_count {
            let cands: Vec<&(usize, usize, usize)> =
                tokens.iter().filter(|t| t.0 == number && t.1 >= cursor).collect();
            match cands.first() {
                Some(token) => {
                    chosen.insert(number, (**token).clone());
                    cursor = token.2;
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            let mut values = Vec::new();
            for number in 1..=expected_count {
                let start = chosen[&number].2;
                let end = if number < expected_count {
                    chosen[&(number + 1)].1
                } else {
                    text.len()
                };
                let val = strip(&text[start..end])
                    .trim_end_matches(|c: char| matches!(c, ' ' | ',' | '，' | ';' | '；'))
                    .to_string();
                if val.is_empty() {
                    ok = false;
                    break;
                }
                values.push(val);
            }
            if ok {
                return values;
            }
        }
    }

    let mut result = vec![String::new(); expected_count];
    let mut matched_any = false;
    let label_prefix = r"(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)\s*[：:]\s*";
    let next_prefix = format!(
        r"(?<![$\w])(?:{}\s*[：:]\s*)?(?:{}{})",
        r"(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)",
        r"(?:空\s*)?\d+\s*[.、:：\)\]]|Blank\s*\d+\s*[.、:：\)\]]",
        ""
    );
    for i in 1..=expected_count {
        let pattern = format!(
            r"(?:{})\s*{}(.*?)(?=\s*{}\s*|$)",
            label_prefix,
            banked_number_prefix(i),
            next_prefix
        );
        let re = Regex::new(&format!("(?s)(?i){}", pattern)).unwrap();
        if let Some(caps) = captures(&re, &text) {
            result[i - 1] = clean_extracted(group(&caps, 1)).replace('\n', " ");
            matched_any = true;
        }
    }
    if matched_any {
        return result;
    }

    let mut cleaned_lines = Vec::new();
    for line in text.split('\n').map(strip).filter(|l| !l.is_empty()) {
        let pattern = format!(
            r"(?i)^(?:{}\s*[：:]\s*)?(?:{})\s*",
            r"(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)",
            r"(?:空\s*)?\d+\s*[.、:：\)\]]|Blank\s*\d+\s*[.、:：\)\]]"
        );
        let re = Regex::new(&pattern).unwrap();
        let cleaned = clean_extracted(strip(&replace(&re, line, "")));
        if !cleaned.is_empty() && captures(&DIGIT_ONLY_RE, &cleaned).is_none() {
            cleaned_lines.push(cleaned);
        }
    }
    for (i, value) in cleaned_lines.into_iter().take(expected_count).enumerate() {
        result[i] = value;
    }
    result
}

pub fn format_numbered(values: &[String]) -> String {
    let mut parts = Vec::new();
    for (idx, value) in values.iter().enumerate() {
        let text = strip(value);
        if text.is_empty() {
            continue;
        }
        let first_is_digit = text.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
        if first_is_digit {
            parts.push(format!("{}. {}", idx + 1, text));
        } else {
            parts.push(format!("{}.{}", idx + 1, text));
        }
    }
    parts.join(" ")
}

fn mutate_word(word: &str, rng: &mut PyRandom) -> String {
    let chars: Vec<char> = word.chars().collect();
    if chars.len() >= 4 {
        let mut positions = Vec::new();
        for i in 1..chars.len() - 2 {
            if chars[i].to_lowercase().to_string() != chars[i + 1].to_lowercase().to_string() {
                positions.push(i);
            }
        }
        if !positions.is_empty() {
            let pos = positions[rng.choice_index(positions.len())];
            let mut result = chars.clone();
            result.swap(pos, pos + 1);
            return result.into_iter().collect();
        }
    }
    if chars.len() >= 2 {
        let map = [('a', 'e'), ('e', 'a'), ('i', 'o'), ('o', 'i'), ('u', 'a')];
        for idx in (0..chars.len()).rev() {
            let low = chars[idx].to_ascii_lowercase();
            if let Some((_, rep)) = map.iter().find(|(k, _)| *k == low) {
                let mut result = chars.clone();
                result[idx] = if chars[idx].is_ascii_uppercase() {
                    rep.to_ascii_uppercase()
                } else {
                    *rep
                };
                return result.into_iter().collect();
            }
        }
        if chars[chars.len() - 1].to_ascii_lowercase() != 's' {
            return format!("{}{}", word, if word == word.to_uppercase() { "S" } else { "s" });
        }
        return chars[..chars.len() - 1].iter().collect();
    }
    if word.to_lowercase() != "e" {
        "e".to_string()
    } else {
        "a".to_string()
    }
}

fn perturb_free_text(value: &str, hint: &str, rng: &mut PyRandom) -> String {
    let raw = strip(value);
    if raw.is_empty() {
        return String::new();
    }
    let prefix = strip(hint);
    let mut keep_prefix = "";
    let mut mutable = raw;
    if !prefix.is_empty()
        && raw.len() > prefix.len()
        && raw[..prefix.len()].to_lowercase() == prefix.to_lowercase()
    {
        keep_prefix = &raw[..prefix.len()];
        mutable = &raw[prefix.len()..];
    }
    if let Some(caps) = captures(&NUM_ANY_RE, mutable) {
        if captures(&HAS_ALPHA_RE, mutable).is_none() {
            let digits = caps.get(0).unwrap().as_str();
            let shifted = (digits.parse::<i64>().unwrap_or(0) + 1).to_string();
            let start = caps.get(0).unwrap().start();
            let end = caps.get(0).unwrap().end();
            return format!("{}{}{}{}", keep_prefix, &mutable[..start], shifted, &mutable[end..]);
        }
    }
    let words: Vec<fancy_regex::Match<'_>> = ALPHA_ANY_RE.find_iter(mutable).flatten().collect();
    if let Some(target) = words.iter().max_by_key(|m| m.as_str().len()) {
        let word = target.as_str();
        let mutated = mutate_word(word, rng);
        if mutated.to_lowercase() != word.to_lowercase() {
            return format!(
                "{}{}{}{}",
                keep_prefix,
                &mutable[..target.start()],
                mutated,
                &mutable[target.end()..]
            );
        }
    }
    let suffix = if !mutable.to_lowercase().ends_with('s') { "s" } else { "e" };
    format!("{}{}{}", keep_prefix, mutable, suffix)
}

#[derive(Clone, Debug)]
enum ItemState {
    SingleChoice { valid: Vec<String>, current: String },
    TrueFalse { current: String },
    MultipleChoice { valid: Vec<String>, current: Vec<String> },
    Sorting { order: Vec<String> },
    LetterBlanks { pool: Vec<String>, values: Vec<String> },
    LinkMatch { pairs: Vec<(usize, String)>, option_count: usize },
    Dropdown { values: Vec<String>, pools: Vec<Vec<String>> },
    TextBlanks { values: Vec<String>, hints: Vec<String>, pool: Vec<String> },
}

impl ItemState {
    fn perturbable(&self) -> Vec<usize> {
        match self {
            ItemState::LetterBlanks { values, .. } | ItemState::TextBlanks { values, .. } => {
                (0..values.len()).filter(|i| !values[*i].is_empty()).collect()
            }
            ItemState::Dropdown { values, pools } => (0..values.len())
                .filter(|i| {
                    let val = strip(&values[*i]).to_lowercase();
                    pools[*i].iter().any(|opt| strip(opt).to_lowercase() != val)
                })
                .collect(),
            ItemState::LinkMatch { pairs, .. } => (0..pairs.len()).collect(),
            _ => vec![0],
        }
    }
}

fn q_type_name(question: &Value) -> String {
    object(question)
        .and_then(|m| m.get("q_type"))
        .and_then(|v| object(v))
        .and_then(|m| m.get("name"))
        .map(as_text)
        .unwrap_or_default()
}

fn option_letters(question: &Value) -> Vec<String> {
    let options = object(question)
        .and_then(|m| m.get("options"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    options
        .iter()
        .enumerate()
        .map(|(idx, opt)| {
            let letter = object(opt)
                .and_then(|m| m.get("letter"))
                .map(as_text)
                .unwrap_or_default();
            if letter.is_empty() {
                char::from(b'A' + idx.min(25) as u8).to_string()
            } else {
                letter.to_uppercase()
            }
        })
        .collect()
}

fn inspect_item(question: &Value, answer: &str) -> Option<ItemState> {
    if strip(answer).is_empty() {
        return None;
    }
    let map = object(question)?;
    let name = q_type_name(question);
    if !OBJECTIVE_TYPE_NAMES.contains(&name.as_str()) {
        return None;
    }
    if matches!(map.get("is_evaluation"), Some(Value::Bool(true))) {
        return None;
    }
    match name.as_str() {
        "SINGLE_CHOICE" | "LISTENING_CHOICE" | "VIDEO_CHOICE" | "VOCABULARY_TEST" => {
            let valid = option_letters(question);
            if valid.len() < 2 {
                return None;
            }
            let letters = parse_choice_letters(answer, &valid);
            if letters.len() != 1 {
                return None;
            }
            Some(ItemState::SingleChoice {
                valid,
                current: letters[0].clone(),
            })
        }
        "TRUE_FALSE" => {
            let letter = normalize_tf(answer);
            if letter != "T" && letter != "F" {
                return None;
            }
            Some(ItemState::TrueFalse { current: letter })
        }
        "MULTIPLE_CHOICE" => {
            let valid = option_letters(question);
            if valid.len() < 2 {
                return None;
            }
            let letters = parse_choice_letters(answer, &valid);
            if letters.is_empty() {
                return None;
            }
            Some(ItemState::MultipleChoice {
                valid,
                current: letters,
            })
        }
        "SORTING" => {
            let valid = option_letters(question);
            let order = parse_sorting_order(answer, &valid);
            if order.len() < 2 {
                return None;
            }
            Some(ItemState::Sorting { order })
        }
        "MATCHING" | "PARAGRAPH_MATCH" => {
            let inputs = map.get("inputs").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            let blanks = map.get("banked_blanks").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            let total = if inputs > 0 { inputs } else { blanks };
            if total == 0 {
                return None;
            }
            let pool = if name == "MATCHING" {
                let mut letters: Vec<String> = option_letters(question)
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect();
                if letters.is_empty() {
                    letters = map
                        .get("banked_options")
                        .and_then(|v| v.as_array())
                        .map(|a| a.iter().map(|x| as_text(x).to_uppercase()).collect())
                        .unwrap_or_default();
                }
                if letters.is_empty() {
                    (b'A'..=b'F').map(|c| (c as char).to_string()).collect()
                } else {
                    letters
                }
            } else {
                let mut pool: Vec<String> = map
                    .get("banked_options")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().map(|x| as_text(x).to_uppercase()).collect())
                    .unwrap_or_default();
                if pool.is_empty() {
                    pool = (b'A'..=b'O').map(|c| (c as char).to_string()).collect();
                }
                pool
            };
            if pool.len() < 2 {
                return None;
            }
            let values = parse_numbered_letters(answer, total, &pool);
            if values.iter().all(|v| v.is_empty()) {
                return None;
            }
            Some(ItemState::LetterBlanks { pool, values })
        }
        "LINK_MATCH" => {
            let items: Vec<&Value> = map
                .get("link_items")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter(|item| object(item).is_some()).collect())
                .unwrap_or_default();
            let side = |item: &&Value| {
                object(item)
                    .and_then(|m| m.get("side"))
                    .map(as_text)
                    .unwrap_or_default()
            };
            let prompts = items.iter().filter(|item| side(item) == "right").count();
            let options = items.iter().filter(|item| side(item) == "left").count();
            if prompts < 1 || options < 2 {
                return None;
            }
            let pairs = parse_link_pairs(answer, prompts, options);
            if pairs.is_empty() {
                return None;
            }
            Some(ItemState::LinkMatch {
                pairs,
                option_count: options,
            })
        }
        "DROPDOWN_SELECT" | "BANKED_CLOZE" | "FILL_IN" | "LISTENING_FILL_IN" => {
            let blanks: Vec<&Value> = map
                .get("banked_blanks")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().collect())
                .unwrap_or_default();
            let count = if name == "DROPDOWN_SELECT" {
                let answer_count = map
                    .get("answer_count")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
                    .max(0) as usize;
                if blanks.is_empty() { answer_count } else { blanks.len() }
            } else {
                let answer_count = map
                    .get("answer_count")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
                    .max(0) as usize;
                if name == "BANKED_CLOZE" && !blanks.is_empty() {
                    blanks.len()
                } else if answer_count > 0 {
                    answer_count
                } else {
                    blanks.len()
                }
            };
            if count == 0 {
                return None;
            }
            let values = parse_banked_values(answer, count);
            if values.len() != count || values.iter().all(|v| v.is_empty()) {
                return None;
            }
            let hints: Vec<String> = (0..count)
                .map(|i| {
                    blanks
                        .get(i)
                        .and_then(|b| object(b))
                        .and_then(|m| m.get("hint"))
                        .map(as_text)
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                })
                .collect();
            let pool: Vec<String> = map
                .get("banked_options")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().map(|x| as_text(x).trim().to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            if name == "DROPDOWN_SELECT" {
                let mut pools = Vec::new();
                let mut perturbable = Vec::new();
                for idx in 0..count {
                    let b_opts: Vec<String> = blanks
                        .get(idx)
                        .and_then(|b| object(b))
                        .and_then(|m| m.get("options"))
                        .and_then(|v| v.as_array())
                        .map(|a| a.iter().map(|x| as_text(x).trim().to_string()).filter(|s| !s.is_empty()).collect())
                        .unwrap_or_default();
                    let local = if b_opts.is_empty() { pool.clone() } else { b_opts };
                    pools.push(local);
                    let val = strip(&values[idx]).to_lowercase();
                    if !val.is_empty()
                        && pools[idx].iter().any(|opt| strip(opt).to_lowercase() != val)
                    {
                        perturbable.push(idx);
                    }
                }
                if perturbable.is_empty() {
                    return None;
                }
                Some(ItemState::Dropdown { values, pools })
            } else {
                let perturbable: Vec<usize> = (0..values.len())
                    .filter(|i| !strip(&values[*i]).is_empty())
                    .collect();
                if perturbable.is_empty() {
                    return None;
                }
                Some(ItemState::TextBlanks {
                    values,
                    hints,
                    pool,
                })
            }
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct AccuracyController {
    pub low: f64,
    pub high: f64,
    pub rng: PyRandom,
    pub debt: f64,
}

impl AccuracyController {
    pub fn new(low: f64, high: f64, rng: PyRandom) -> Self {
        Self {
            low,
            high,
            rng,
            debt: 0.0,
        }
    }

    pub fn from_config_value(raw: Option<&Value>, rng: PyRandom) -> Result<Self, String> {
        let (low, high, _) = parse_target_accuracy(raw)?;
        Ok(Self::new(low, high, rng))
    }

    pub fn enabled(&self) -> bool {
        self.low < 100.0 || self.high < 100.0
    }

    pub fn label(&self) -> String {
        if self.low == self.high {
            format!("{}%", fmt_number(self.low))
        } else {
            format!("{}–{}%", fmt_number(self.low), fmt_number(self.high))
        }
    }

    pub fn reset(&mut self) {
        self.debt = 0.0;
    }

    pub fn plan_wrong_indices(
        &mut self,
        total_items: usize,
        enforce_submit_floor: bool,
    ) -> (Vec<usize>, f64) {
        if !self.enabled() || total_items == 0 {
            return (Vec::new(), 1.0);
        }
        let rate = self.rng.uniform(self.low, self.high) / 100.0;
        let wrong = if enforce_submit_floor {
            let desired = ((total_items as f64 * (1.0 - rate)).round_ties_even()) as isize;
            let max_wrong = if self.low >= 60.0 {
                (total_items * 2) / 5
            } else {
                total_items
            };
            (desired.max(0) as usize).min(max_wrong)
        } else {
            let raw_wrong = total_items as f64 * (1.0 - rate) + self.debt;
            let wrong = (raw_wrong.round_ties_even() as isize).max(0).min(total_items as isize) as usize;
            self.debt = (raw_wrong - wrong as f64).max(-1.0).min(1.0);
            wrong
        };
        (self.rng.sample(total_items, wrong), rate)
    }

    fn pick_wrong_blank_value(
        &mut self,
        values: &[String],
        idx: usize,
        hint: &str,
        pool: &[String],
    ) -> String {
        let current = strip(&values[idx]).to_string();
        if current.is_empty() {
            return current;
        }
        let prefix = strip(hint).to_lowercase();
        let is_numeric = captures(&NUM_ANY_RE, &current).is_some()
            && captures(&HAS_ALPHA_RE, &current).is_none();
        let compatible = |candidate: &str| -> bool {
            let cand = strip(candidate);
            if cand.is_empty() || cand.to_lowercase() == current.to_lowercase() {
                return false;
            }
            let cand_numeric = captures(&NUM_ANY_RE, cand).is_some()
                && captures(&HAS_ALPHA_RE, cand).is_none();
            if is_numeric != cand_numeric {
                return false;
            }
            if prefix.is_empty() {
                return true;
            }
            cand.len() > prefix.len() && cand.to_lowercase().starts_with(&prefix)
        };
        let pool_alts: Vec<String> = pool
            .iter()
            .filter(|opt| compatible(opt))
            .cloned()
            .collect();
        if !pool_alts.is_empty() {
            return pool_alts[self.rng.choice_index(pool_alts.len())].clone();
        }
        let peer_alts: Vec<String> = values
            .iter()
            .enumerate()
            .filter(|(j, val)| *j != idx && compatible(val))
            .map(|(_, val)| strip(val).to_string())
            .collect();
        if !peer_alts.is_empty() {
            return peer_alts[self.rng.choice_index(peer_alts.len())].clone();
        }
        perturb_free_text(&current, hint, &mut self.rng)
    }

    pub fn apply_to_blank_list(
        &mut self,
        answers: &[String],
        hints: Option<&[String]>,
        banked_options: Option<&[String]>,
        enforce_submit_floor: bool,
    ) -> (Vec<String>, usize, String) {
        let mut values = answers.to_vec();
        if !self.enabled() || values.is_empty() {
            return (values, 0, String::new());
        }
        let valid_indices: Vec<usize> = (0..values.len())
            .filter(|i| !strip(&values[*i]).is_empty())
            .collect();
        if valid_indices.is_empty() {
            return (values, 0, String::new());
        }
        let (wrong_slots, rate) =
            self.plan_wrong_indices(valid_indices.len(), enforce_submit_floor);
        if wrong_slots.is_empty() {
            return (values, 0, String::new());
        }
        let target_indices: HashSet<usize> = wrong_slots.iter().map(|slot| valid_indices[*slot]).collect();
        let pool: Vec<String> = banked_options
            .unwrap_or(&[])
            .iter()
            .map(|opt| strip(opt).to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let original = values.clone();
        let mut changed = 0;
        for idx in target_indices.into_iter().collect::<Vec<_>>() {
            let hint = hints
                .and_then(|h| h.get(idx))
                .map(|s| s.as_str())
                .unwrap_or("");
            let new_val = self.pick_wrong_blank_value(&original, idx, hint, &pool);
            if !new_val.is_empty() && new_val.to_lowercase() != strip(&values[idx]).to_lowercase() {
                values[idx] = new_val;
                changed += 1;
            }
        }
        let log = if changed > 0 {
            format!(
                "    正确率控制：目标 {}（抽样 {:.0}%），本批 {} 空，刻意错答 {} 空",
                self.label(),
                rate * 100.0,
                valid_indices.len(),
                changed
            )
        } else {
            String::new()
        };
        (values, changed, log)
    }

    fn apply_item_perturbation(
        &mut self,
        state: &ItemState,
        sub_indices: &[usize],
        enforce_submit_floor: bool,
        total_units: usize,
        already_changed: usize,
    ) -> (String, usize) {
        match state {
            ItemState::SingleChoice { valid, current } => {
                let alts: Vec<String> = valid.iter().filter(|l| *l != current).cloned().collect();
                if alts.is_empty() {
                    return (String::new(), 0);
                }
                (alts[self.rng.choice_index(alts.len())].clone(), 1)
            }
            ItemState::TrueFalse { current } => {
                (if current == "T" { "F" } else { "T" }.to_string(), 1)
            }
            ItemState::MultipleChoice { valid, current } => {
                let mut choices: Vec<Vec<String>> = Vec::new();
                if current.len() >= 2 {
                    let drop = current[self.rng.choice_index(current.len())].clone();
                    choices.push(current.iter().filter(|l| **l != drop).cloned().collect());
                }
                if !valid.is_empty() {
                    let unselected: Vec<String> = valid
                        .iter()
                        .filter(|l| !current.contains(l))
                        .cloned()
                        .collect();
                    if !unselected.is_empty() {
                        let add = unselected[self.rng.choice_index(unselected.len())].clone();
                        let mut next = current.clone();
                        next.push(add.clone());
                        choices.push(next);
                        if current.len() == 1 {
                            choices.push(vec![add]);
                        }
                    }
                }
                if choices.is_empty() {
                    return (String::new(), 0);
                }
                let mut picked = choices[self.rng.choice_index(choices.len())].clone();
                picked.sort();
                (picked.join(""), 1)
            }
            ItemState::Sorting { order } => {
                let mut order = order.clone();
                let pos = self.rng.randrange(order.len() - 1);
                order.swap(pos, pos + 1);
                (order.join(" "), 1)
            }
            ItemState::LetterBlanks { values, pool } => {
                let mut values = values.clone();
                let mut changed = 0;
                for idx in sub_indices {
                    let alts: Vec<String> = pool
                        .iter()
                        .filter(|letter| **letter != values[*idx])
                        .cloned()
                        .collect();
                    if !alts.is_empty() {
                        values[*idx] = alts[self.rng.choice_index(alts.len())].clone();
                        changed += 1;
                    }
                }
                (format_numbered(&values), changed)
            }
            ItemState::LinkMatch { pairs, option_count } => {
                let mut pairs = pairs.clone();
                let option_letters: Vec<String> =
                    (0..*option_count).map(|i| char::from(b'A' + i as u8).to_string()).collect();
                let used: HashSet<String> = pairs.iter().map(|(_, l)| l.clone()).collect();
                let unused: Vec<String> = option_letters
                    .iter()
                    .filter(|l| !used.contains(*l))
                    .cloned()
                    .collect();
                let targets = sub_indices.to_vec();
                let formatted = |pairs: &[(usize, String)]| {
                    pairs
                        .iter()
                        .map(|(idx, letter)| format!("{}.{}", idx + 1, letter))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                if targets.len() >= 2 {
                    let assigned: Vec<String> = targets.iter().map(|i| pairs[*i].1.clone()).collect();
                    let mut rotated = assigned.clone();
                    rotated.rotate_left(1);
                    for (idx, letter) in targets.iter().zip(rotated) {
                        pairs[*idx] = (pairs[*idx].0, letter);
                    }
                    return (formatted(&pairs), targets.len());
                }
                if targets.len() == 1 {
                    let idx = targets[0];
                    if !unused.is_empty() {
                        pairs[idx] = (
                            pairs[idx].0,
                            unused[self.rng.choice_index(unused.len())].clone(),
                        );
                        return (formatted(&pairs), 1);
                    }
                    if pairs.len() >= 2 {
                        let max_wrong = if enforce_submit_floor && self.low >= 60.0 {
                            (total_units * 2) / 5
                        } else {
                            total_units
                        };
                        if already_changed + 2 <= max_wrong {
                            let candidates: Vec<usize> =
                                (0..pairs.len()).filter(|i| *i != idx).collect();
                            let other = candidates[self.rng.choice_index(candidates.len())];
                            let p_letter = pairs[idx].1.clone();
                            let o_letter = pairs[other].1.clone();
                            pairs[idx] = (pairs[idx].0, o_letter);
                            pairs[other] = (pairs[other].0, p_letter);
                            return (formatted(&pairs), 2);
                        }
                    }
                }
                (String::new(), 0)
            }
            ItemState::Dropdown { values, pools } => {
                let mut values = values.clone();
                let mut changed = 0;
                for idx in sub_indices {
                    let alts: Vec<String> = pools[*idx]
                        .iter()
                        .filter(|opt| strip(opt).to_lowercase() != strip(&values[*idx]).to_lowercase())
                        .cloned()
                        .collect();
                    if !alts.is_empty() {
                        values[*idx] = alts[self.rng.choice_index(alts.len())].clone();
                        changed += 1;
                    }
                }
                (format_numbered(&values), changed)
            }
            ItemState::TextBlanks {
                values,
                hints,
                pool,
            } => {
                let original = values.clone();
                let mut values = values.clone();
                let mut changed = 0;
                for idx in sub_indices {
                    let hint = hints.get(*idx).map(|s| s.as_str()).unwrap_or("");
                    let new_val = self.pick_wrong_blank_value(&original, *idx, hint, pool);
                    if !new_val.is_empty() && new_val.to_lowercase() != strip(&values[*idx]).to_lowercase() {
                        values[*idx] = new_val;
                        changed += 1;
                    }
                }
                (format_numbered(&values), changed)
            }
        }
    }

    pub fn apply_to_items(
        &mut self,
        items: &[(Value, String)],
        enforce_submit_floor: bool,
    ) -> (Vec<String>, usize, String) {
        let mut outputs: Vec<String> = items.iter().map(|(_, ans)| ans.clone()).collect();
        if !self.enabled() || items.is_empty() {
            return (outputs, 0, String::new());
        }
        let mut states: Vec<Option<ItemState>> = Vec::new();
        let mut atomic: Vec<(usize, usize)> = Vec::new();
        for (item_idx, (question, answer)) in items.iter().enumerate() {
            let state = inspect_item(question, answer);
            if let Some(ref state) = state {
                for sub in state.perturbable() {
                    atomic.push((item_idx, sub));
                }
            }
            states.push(state);
        }
        let total_units = atomic.len();
        if total_units == 0 {
            return (outputs, 0, String::new());
        }
        let (wrong_slots, rate) = self.plan_wrong_indices(total_units, enforce_submit_floor);
        if wrong_slots.is_empty() {
            return (outputs, 0, String::new());
        }
        let mut selected: HashMap<usize, Vec<usize>> = HashMap::new();
        for slot in wrong_slots {
            let (item_idx, sub) = atomic[slot];
            selected.entry(item_idx).or_default().push(sub);
        }
        let mut changed_units = 0;
        let mut item_indices: Vec<usize> = selected.keys().copied().collect();
        item_indices.sort_unstable();
        for item_idx in item_indices {
            let Some(state) = &states[item_idx] else { continue };
            let sub_indices = &selected[&item_idx];
            let (new_answer, delta) = self.apply_item_perturbation(
                state,
                sub_indices,
                enforce_submit_floor,
                total_units,
                changed_units,
            );
            if delta > 0 && !new_answer.is_empty() {
                outputs[item_idx] = new_answer;
                changed_units += delta;
            }
        }
        let log = if changed_units > 0 {
            format!(
                "    正确率控制：目标 {}（抽样 {:.0}%），共 {} 项客观小题，刻意错答 {} 项",
                self.label(),
                rate * 100.0,
                total_units,
                changed_units
            )
        } else {
            String::new()
        };
        (outputs, changed_units, log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_target_accuracy() {
        assert_eq!(
            parse_target_accuracy(Some(&json!("85"))).unwrap(),
            (85.0, 85.0, "85".to_string())
        );
        assert_eq!(
            parse_target_accuracy(Some(&json!("80-90"))).unwrap(),
            (80.0, 90.0, "80-90".to_string())
        );
        assert_eq!(
            parse_target_accuracy(Some(&json!(""))).unwrap(),
            (100.0, 100.0, "100".to_string())
        );
        assert!(parse_target_accuracy(Some(&json!(true))).is_err());
    }

    #[test]
    fn normalizes_true_false_with_negations() {
        assert_eq!(normalize_tf("True (not false)"), "T");
        assert_eq!(normalize_tf("不正确"), "F");
        assert_eq!(normalize_tf("答案：正确"), "T");
        assert_eq!(normalize_tf("NOT TRUE"), "F");
        assert_eq!(normalize_tf("no idea"), "");
    }

    #[test]
    fn parses_banked_values() {
        assert_eq!(
            parse_banked_values("1. apple 2. banana", 2),
            vec!["apple", "banana"]
        );
    }

    #[test]
    fn seeded_perturbation_is_repeatable() {
        let question = json!({"q_type": {"name": "TRUE_FALSE"}});
        let items = vec![(question.clone(), "T".to_string()), (question, "F".to_string())];
        let mut a = AccuracyController::new(50.0, 50.0, PyRandom::from_u64(42));
        let mut b = AccuracyController::new(50.0, 50.0, PyRandom::from_u64(42));
        assert_eq!(a.apply_to_items(&items, false), b.apply_to_items(&items, false));
    }
}
