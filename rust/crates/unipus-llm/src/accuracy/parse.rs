//! 目标区间解析与客观题答案解析器（对应 accuracy_control.py L9–304）。
//!
//! 正则逐字复刻 Python 版本；Python 的 re.I 对应内联 (?i)，前后断言用 fancy_regex。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use serde_json::Value;

use super::TargetAccuracyError;

/// 参与正确率控制的客观题型名（Python _OBJECTIVE_TYPE_NAMES，L9–24）。
pub const OBJECTIVE_TYPE_NAMES: &[&str] = &[
    "SINGLE_CHOICE",
    "LISTENING_CHOICE",
    "VIDEO_CHOICE",
    "VOCABULARY_TEST",
    "MULTIPLE_CHOICE",
    "TRUE_FALSE",
    "SORTING",
    "MATCHING",
    "PARAGRAPH_MATCH",
    "LINK_MATCH",
    "DROPDOWN_SELECT",
    "BANKED_CLOZE",
    "FILL_IN",
    "LISTENING_FILL_IN",
];

/// 答案标签（Python _ANSWER_LABEL_PATTERN）。
const ANSWER_LABEL_PATTERN: &str =
    r"(?:My voice文字作答|简答题|选词/选择填空|填空题|答案|选词填空|翻译|Answer)";
/// 序号前缀（Python _NUMBER_PREFIX_PATTERN）。
const NUMBER_PREFIX_PATTERN: &str = r"(?:空\s*)?\d+\s*[.、:：\)\]]|Blank\s*\d+\s*[.、:：\)\]]";
/// 判断题英文判断词后的分隔断言（Python _TF_DELIM_EN）。
const TF_DELIM_EN: &str = r"(?=$|[\s,.;:：，。、!！)）\]（(—\-])";
/// 判断题中文判断词后的分隔断言（Python _TF_DELIM_ZH）。
const TF_DELIM_ZH: &str = r"(?=$|[，。、；：,.;:!?！？)）\]（(—\-])";

/// 惰性编译并缓存 regex 正则。
fn regex(cell: &'static OnceLock<Regex>, pattern: impl FnOnce() -> String) -> &'static Regex {
    if let Some(re) = cell.get() {
        return re;
    }
    cell.get_or_init(|| Regex::new(&pattern()).expect("accuracy: 正则应可编译"))
}

/// 惰性编译并缓存 fancy-regex 正则（含前后断言）。
fn fancy(
    cell: &'static OnceLock<FancyRegex>,
    pattern: impl FnOnce() -> String,
) -> &'static FancyRegex {
    if let Some(re) = cell.get() {
        return re;
    }
    cell.get_or_init(|| FancyRegex::new(&pattern()).expect("accuracy: 正则应可编译"))
}

/// Python round(x, 2)：对 x 的精确二进制值做四舍六入五成双，再取最接近的 f64。
///
/// 直接用 (x * 100).round() 会先引入一次乘法舍入（例如 2.675 * 100 在 f64 中恰为 267.5），
/// 因此这里用整数算术精确计算 round_half_even(x * 100) 再除以 100。
pub(crate) fn round2(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let sign = if value.is_sign_negative() { -1.0 } else { 1.0 };
    let x = value.abs();
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    // x = mantissa * 2^e
    let (mantissa, e) = if exp_bits == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), exp_bits - 1075)
    };
    let scaled = u128::from(mantissa) * 100;
    let n: u128 = if e >= 0 {
        if e > 60 {
            return value;
        }
        scaled << e
    } else {
        let shift = (-e) as u32;
        if shift >= 128 {
            0
        } else {
            let den = 1u128 << shift;
            let q = scaled / den;
            let twice = (scaled % den) << 1;
            if twice > den || (twice == den && q % 2 == 1) {
                q + 1
            } else {
                q
            }
        }
    };
    sign * (n as f64) / 100.0
}

/// Python _fmt_number（L47–51）：保留两位小数，整数不带小数点，其余等价于 f"{x:g}"。
///
/// 调用方传入的值均在 0–100 且至多两位小数，此时 g 格式就是最短十进制表示。
pub fn fmt_number(value: f64) -> String {
    let rounded = round2(value);
    if rounded.fract() == 0.0 {
        format!("{}", rounded as i64)
    } else {
        format!("{}", rounded)
    }
}

/// 解析目标正确率配置（Python parse_target_accuracy，L54–79）。
///
/// 返回 (下限, 上限, 展示文案)。None / 空白串视为 100；数值与区间文本均保留两位小数；
/// 错误文案与 Python 的 ValueError 逐字一致。
pub fn parse_target_accuracy(raw: &Value) -> Result<(f64, f64, String), TargetAccuracyError> {
    const FORMAT_MSG: &str = "目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）";
    const NUMERIC_MSG: &str = "目标正确率必须是 0–100 之间的数值";
    const RANGE_MSG: &str = "目标正确率区间需满足 0 ≤ 下限 ≤ 上限 ≤ 100";

    fn err(message: &str) -> TargetAccuracyError {
        TargetAccuracyError {
            message: message.to_string(),
        }
    }

    match raw {
        Value::Null => return Ok((100.0, 100.0, "100".to_string())),
        Value::Bool(_) => return Err(err(FORMAT_MSG)),
        Value::String(text) if text.trim().is_empty() => {
            return Ok((100.0, 100.0, "100".to_string()))
        }
        Value::Number(number) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if !value.is_finite() || !(0.0..=100.0).contains(&value) {
                return Err(err(NUMERIC_MSG));
            }
            let value = round2(value);
            return Ok((value, value, fmt_number(value)));
        }
        _ => {}
    }

    let text: String = match raw {
        Value::String(text) => text.trim().to_string(),
        other => other.to_string(),
    };
    static RANGE: OnceLock<Regex> = OnceLock::new();
    let Some(caps) = regex(&RANGE, || {
        r"^\s*(\d+(?:\.\d+)?)\s*%?\s*(?:[-~–—]\s*(\d+(?:\.\d+)?)\s*%?)?\s*$".to_string()
    })
    .captures(&text) else {
        return Err(err(FORMAT_MSG));
    };
    let low: f64 = caps[1].parse().unwrap_or(f64::NAN);
    let high: f64 = caps
        .get(2)
        .and_then(|m| m.as_str().parse::<f64>().ok())
        .unwrap_or(low);
    if !low.is_finite()
        || !high.is_finite()
        || !(0.0..=100.0).contains(&low)
        || !(0.0..=100.0).contains(&high)
    {
        return Err(err(NUMERIC_MSG));
    }
    if low > high {
        return Err(err(RANGE_MSG));
    }
    let (low, high) = (round2(low), round2(high));
    let label = if low == high {
        fmt_number(low)
    } else {
        format!("{}-{}", fmt_number(low), fmt_number(high))
    };
    Ok((low, high, label))
}

/// 清洗抽取出的答案（Python _clean_extracted，L103–108）：去首尾空白、答案标签与序号前缀。
pub fn clean_extracted(answer: &str) -> String {
    static LABEL_PREFIX: OnceLock<Regex> = OnceLock::new();
    static NUMBER_PREFIX: OnceLock<Regex> = OnceLock::new();
    static LABEL_SUFFIX: OnceLock<Regex> = OnceLock::new();

    let text = regex(&LABEL_PREFIX, || {
        format!(r"(?i)^{ANSWER_LABEL_PATTERN}\s*[：:]\s*")
    })
    .replace(answer.trim(), "");
    let text = regex(&NUMBER_PREFIX, || {
        format!(r"(?i)^(?:{NUMBER_PREFIX_PATTERN})\s*")
    })
    .replace(text.trim(), "");
    let text = regex(&LABEL_SUFFIX, || {
        format!(r"(?i)\s*{ANSWER_LABEL_PATTERN}\s*[：:]\s*$")
    })
    .replace(text.trim(), "");
    text.trim().to_string()
}

/// 解析单选 / 多选答案中的字母（Python _parse_choice_letters，L111–118）。
///
/// 去掉「单选题：」前缀并清洗后，必须整体形如字母列表，且字母都在 valid_letters 内；
/// 否则返回空 Vec。重复字母只保留第一个。
pub fn parse_choice_letters(answer: &str, valid_letters: &[String]) -> Vec<String> {
    static PREFIX: OnceLock<Regex> = OnceLock::new();
    static FULL: OnceLock<Regex> = OnceLock::new();
    static SINGLE: OnceLock<Regex> = OnceLock::new();

    let text =
        regex(&PREFIX, || r"^\s*(?:单选题|多选题)\s*[：:]\s*".to_string()).replace(answer, "");
    let text = clean_extracted(&text);
    let text = text.trim_end_matches(['.', '。']).to_uppercase();
    if !regex(&FULL, || r"^[A-Z][A-Z\s,，、/;&+]*$".to_string()).is_match(&text) {
        return Vec::new();
    }
    let mut letters: Vec<String> = Vec::new();
    for m in regex(&SINGLE, || "[A-Z]".to_string()).find_iter(&text) {
        let letter = m.as_str().to_string();
        if !letters.contains(&letter) {
            letters.push(letter);
        }
    }
    let valid: HashSet<String> = valid_letters
        .iter()
        .map(|letter| letter.to_uppercase())
        .collect();
    if letters.is_empty() || !letters.iter().all(|letter| valid.contains(letter)) {
        return Vec::new();
    }
    letters
}

/// 去掉不可见 / 控制字符（Python _INVISIBLE_OR_CTRL_RE，L121–123）。
fn strip_invisible(text: &str) -> String {
    static INVISIBLE: OnceLock<Regex> = OnceLock::new();
    regex(&INVISIBLE, || {
        r"[\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff\x00-\x08\x0b\x0c\x0e-\x1f\x7f]+"
            .to_string()
    })
    .replace_all(text, "")
    .to_string()
}

/// 把判断题答案归一为 "T" / "F" / ""（Python _normalize_tf，L126–161）。
///
/// 依次：答案标签行 → 去序号 → 开头英文判断词 → 开头中文否定 / 否定词 → 开头肯定词 →
/// 任意位置否定 → 任意位置肯定 → 剩余孤立 TRUE/T 与 FALSE/F。无法判断返回空串。
pub fn normalize_tf(answer: &str) -> String {
    static LABELED: OnceLock<Regex> = OnceLock::new();
    static INDEX_PREFIX: OnceLock<Regex> = OnceLock::new();
    static WHITESPACE: OnceLock<Regex> = OnceLock::new();
    static LEADING_NEG: OnceLock<Regex> = OnceLock::new();
    static NEG_ANYWHERE: OnceLock<Regex> = OnceLock::new();
    static NEG_EN: OnceLock<Regex> = OnceLock::new();
    static NUM_PREFIX: OnceLock<Regex> = OnceLock::new();
    static F_LEADING_EN: OnceLock<FancyRegex> = OnceLock::new();
    static F_LEADING_FALSE: OnceLock<FancyRegex> = OnceLock::new();
    static F_LEADING_TRUE: OnceLock<FancyRegex> = OnceLock::new();
    static F_WORD: OnceLock<FancyRegex> = OnceLock::new();

    let mut raw = strip_invisible(answer).trim().to_string();
    if raw.is_empty() {
        return String::new();
    }
    let last_labeled = regex(&LABELED, || {
        r"(?i)(?:^|\n)\s*(?:答案|Answer)\s*[：:]\s*(.+)".to_string()
    })
    .captures_iter(&raw)
    .last()
    .map(|caps| caps[1].trim().to_string());
    if let Some(labeled) = last_labeled {
        raw = labeled;
    }

    let stripped = regex(&INDEX_PREFIX, || {
        r"^(?:[(（]\s*\d+\s*[)）]|\d+\s*[.、:：)）\]])\s*".to_string()
    })
    .replace(&raw, "")
    .trim()
    .to_string();
    let compact = regex(&WHITESPACE, || r"\s+".to_string())
        .replace_all(&stripped, "")
        .to_string();
    let upper = stripped.to_uppercase();

    if let Some(word) = fancy(&F_LEADING_EN, || format!(r"^(TRUE|FALSE|T|F){TF_DELIM_EN}"))
        .captures(&upper)
        .ok()
        .flatten()
        .and_then(|caps| caps.get(1).map(|m| m.as_str()))
    {
        return if word == "TRUE" || word == "T" {
            "T"
        } else {
            "F"
        }
        .to_string();
    }
    if regex(&LEADING_NEG, || {
        r"^(?:不|非|并非|未|没|没有|不是)\s*(?:完全)?\s*(?:正确|对|是|真)".to_string()
    })
    .is_match(&compact)
        || fancy(&F_LEADING_FALSE, || {
            format!(r"^(?:错误|错|否|×|不对|假){TF_DELIM_ZH}")
        })
        .is_match(&compact)
        .unwrap_or(false)
    {
        return "F".to_string();
    }
    if fancy(&F_LEADING_TRUE, || {
        format!(r"^(?:正确|对|是|√|真){TF_DELIM_ZH}")
    })
    .is_match(&compact)
    .unwrap_or(false)
    {
        return "T".to_string();
    }
    let tail = compact.trim_end_matches(['。', '.']);
    let negative_anywhere = regex(&NEG_ANYWHERE, || {
        r"(?:不|非|并非|未|没|没有|不是)\s*(?:完全)?\s*(?:正确|对|是|真)".to_string()
    })
    .is_match(&compact);
    let negative_en = regex(&NEG_EN, || {
        r"\b(?:NOT\s*[-_]?\s*(?:TRUE|T)|ISN['’]?T\s+TRUE|UNTRUE|INCORRECT|FALSE)\b".to_string()
    })
    .is_match(&upper);
    if negative_anywhere
        || compact.contains("错误")
        || ["错", "否", "×", "不对", "假", "不是"].contains(&tail)
        || negative_en
    {
        return "F".to_string();
    }
    if compact.contains("正确") || ["对", "是", "√", "真"].contains(&tail) {
        return "T".to_string();
    }

    let text = regex(&NUM_PREFIX, || r"^[\d\s.、):：\]]+".to_string()).replace(&upper, "");
    match fancy(&F_WORD, || {
        r"(?<![A-Z])(TRUE|FALSE|T|F)(?![A-Z])".to_string()
    })
    .captures(&text)
    .ok()
    .flatten()
    .and_then(|caps| caps.get(1).map(|m| m.as_str()))
    {
        Some("TRUE" | "T") => "T".to_string(),
        Some(_) => "F".to_string(),
        None => String::new(),
    }
}

/// 解析排序题的字母顺序（Python _parse_sorting_order，L164–185）。
///
/// 优先取「1. D 2. B」式编号，其次取孤立字母，再用连续字母串补足；去重后只有数量与
/// valid_letters 一致时才返回顺序，否则为空。
pub fn parse_sorting_order(answer: &str, valid_letters: &[String]) -> Vec<String> {
    static SINGLE: OnceLock<Regex> = OnceLock::new();
    static NUMBERED: OnceLock<Regex> = OnceLock::new();
    static ONE_LETTER: OnceLock<Regex> = OnceLock::new();
    static RUNS: OnceLock<Regex> = OnceLock::new();

    let valid: Vec<String> = valid_letters
        .iter()
        .filter(|letter| !letter.is_empty())
        .map(|letter| letter.to_uppercase())
        .collect();
    if valid.is_empty() {
        return Vec::new();
    }
    let valid_set: HashSet<String> = valid.iter().cloned().collect();
    let mut upper = answer.to_uppercase();
    if let Some(caps) = regex(&SINGLE, || {
        r"\s*\d+\s*[.、:：)\]]\s*([A-Z][A-Z\s,，、;；>→-]*)\s*".to_string()
    })
    .captures(&upper)
    {
        upper = caps[1].to_string();
    }
    let numbered: Vec<String> = regex(&NUMBERED, || r"\d+\s*[.、)\]]\s*([A-Z])\b".to_string())
        .captures_iter(&upper)
        .map(|caps| caps[1].to_string())
        .collect();
    let mut candidates: Vec<String> = if !numbered.is_empty() {
        numbered
    } else {
        regex(&ONE_LETTER, || r"\b([A-Z])\b".to_string())
            .captures_iter(&upper)
            .map(|caps| caps[1].to_string())
            .collect()
    };
    if candidates.len() < valid.len() {
        for chunk in regex(&RUNS, || r"[A-Z]+".to_string()).find_iter(&upper) {
            let letters: Vec<String> = chunk
                .as_str()
                .chars()
                .filter(|ch| valid_set.contains(&ch.to_string()))
                .map(|ch| ch.to_string())
                .collect();
            if letters.len() >= valid.len() {
                candidates = letters;
                break;
            }
        }
    }
    let mut order: Vec<String> = Vec::new();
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

/// 解析带编号的匹配题字母（Python _parse_numbered_letters，L188–205）。
///
/// 先找「1. A」式编号对（同一序号首次出现优先）；没有编号时按孤立字母顺序填入；
/// 不足 total 个时补空串。
pub fn parse_numbered_letters(answer: &str, total: usize, pool: &[String]) -> Vec<String> {
    static F_NUMBERED: OnceLock<FancyRegex> = OnceLock::new();
    static F_SOLO: OnceLock<FancyRegex> = OnceLock::new();

    let valid: HashSet<String> = pool
        .iter()
        .filter(|item| !item.trim().is_empty())
        .map(|item| item.to_uppercase())
        .collect();
    if valid.is_empty() || total == 0 {
        return Vec::new();
    }
    let text = answer.to_uppercase();
    let mut found: HashMap<usize, String> = HashMap::new();
    for caps in fancy(&F_NUMBERED, || {
        r"(?:^|[\s,;，；])(\d{1,2})\s*[.、:：)）=\-]?\s*([A-Z])(?![A-Z])".to_string()
    })
    .captures_iter(&text)
    .flatten()
    {
        let Ok(number) = caps[1].parse::<i64>() else {
            continue;
        };
        let index = number - 1;
        if index < 0 || index as usize >= total {
            continue;
        }
        let letter = caps[2].to_string();
        if valid.contains(&letter) {
            found.entry(index as usize).or_insert(letter);
        }
    }
    if !found.is_empty() {
        return (0..total)
            .map(|i| found.get(&i).cloned().unwrap_or_default())
            .collect();
    }
    let mut seq: Vec<String> = fancy(&F_SOLO, || r"(?<![A-Z])([A-Z])(?![A-Z])".to_string())
        .captures_iter(&text)
        .flatten()
        .filter(|caps| valid.contains(&caps[1]))
        .map(|caps| caps[1].to_string())
        .collect();
    if seq.len() >= total {
        seq.truncate(total);
    } else {
        seq.resize(total, String::new());
    }
    seq
}

/// 解析连线题的配对（Python _parse_link_pairs，L208–220）：返回 (题号下标, 选项字母)。
///
/// 题号从 1 起，超出范围或重复出现的题号、超出选项数量的字母都会被跳过。
pub fn parse_link_pairs(
    answer: &str,
    prompt_count: usize,
    option_count: usize,
) -> Vec<(usize, String)> {
    static PAIRS: OnceLock<Regex> = OnceLock::new();
    let mut pairs: Vec<(usize, String)> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for caps in
        regex(&PAIRS, || r"(\d+)\s*[.\-:：)）]?\s*([A-Za-z])".to_string()).captures_iter(answer)
    {
        let Ok(number) = caps[1].parse::<i64>() else {
            continue;
        };
        let index = number - 1;
        if index < 0 || index as usize >= prompt_count {
            continue;
        }
        let letter = caps[2].to_uppercase();
        let Some(first) = letter.chars().next() else {
            continue;
        };
        if (first as u32) < 65 || (first as u32) >= 65 + option_count as u32 {
            continue;
        }
        if !seen.insert(index as usize) {
            continue;
        }
        pairs.push((index as usize, letter));
    }
    pairs
}

/// 解析选词填空的逐空答案（Python _parse_banked_values，L223–293）。
///
/// 依次尝试四种策略：整段按序号切分后逐 token 取值（B）、逐空正则搜索（C）、
/// 逐行取值（D），返回长度恒为 expected_count，缺失位置为空串。
pub fn parse_banked_values(answer: &str, expected_count: usize) -> Vec<String> {
    static F_SPLIT: OnceLock<FancyRegex> = OnceLock::new();
    static LABEL_AT_START: OnceLock<Regex> = OnceLock::new();
    static F_TOKEN: OnceLock<FancyRegex> = OnceLock::new();
    static TRAILING: OnceLock<Regex> = OnceLock::new();
    static LINE_PREFIX: OnceLock<Regex> = OnceLock::new();
    static ONLY_DIGITS: OnceLock<Regex> = OnceLock::new();

    let n = expected_count;
    let mut result: Vec<String> = vec![String::new(); n];

    // A. 在序号前插入换行，便于后续按行 / 按前缀切分。
    let source = answer.trim();
    let mut text = String::with_capacity(source.len() + 8);
    let mut last = 0usize;
    for caps in fancy(&F_SPLIT, || {
        format!(
            r"(?i)(?<![$\w])\s+((?:{ANSWER_LABEL_PATTERN}\s*[：:]\s*)?(?:{NUMBER_PREFIX_PATTERN}))"
        )
    })
    .captures_iter(source)
    .flatten()
    {
        let Some(whole) = caps.get(0) else { continue };
        if whole.start() == 0 {
            continue;
        }
        text.push_str(&source[last..whole.start()]);
        text.push('\n');
        text.push_str(&caps[1]);
        last = whole.end();
    }
    text.push_str(&source[last..]);
    let text = regex(&LABEL_AT_START, || {
        format!(r"(?i)^{ANSWER_LABEL_PATTERN}\s*[：:]\s*")
    })
    .replace(text.trim(), "")
    .to_string();

    // B. 找出全部序号 token，按 1..=n 顺序取值，值 extends 到下一个被选 token 的开头。
    let tokens: Vec<(usize, usize, usize)> = fancy(&F_TOKEN, || {
        r"(?i)(?<![\d.])(?:(?:空|Blank)\s*)?(\d{1,2})\s*(?:\.(?!\d)|\.(?=\d+\.\d)|[、:：\)\]])"
            .to_string()
    })
    .captures_iter(&text)
    .flatten()
    .filter_map(|caps| {
        let number = caps[1].parse::<usize>().ok()?;
        Some((number, caps.get(0)?.start(), caps.get(0)?.end()))
    })
    .collect();
    if !tokens.is_empty() {
        let mut chosen: Vec<(usize, usize)> = Vec::new();
        let mut cursor = 0usize;
        for number in 1..=n {
            let Some((_, start, end)) = tokens
                .iter()
                .find(|(num, start, _)| *num == number && *start >= cursor)
            else {
                break;
            };
            chosen.push((*start, *end));
            cursor = *end;
        }
        if chosen.len() == n {
            let values: Vec<String> = chosen
                .iter()
                .enumerate()
                .map(|(k, (_, end))| {
                    let value_end = chosen
                        .get(k + 1)
                        .map(|(start, _)| *start)
                        .unwrap_or(text.len());
                    regex(&TRAILING, || r"[\s,，;；]+$".to_string())
                        .replace(text[*end..value_end].trim(), "")
                        .to_string()
                })
                .collect();
            if values.iter().all(|value| !value.is_empty()) {
                return values;
            }
        }
    }

    // C. 逐空用正则搜索，值延伸到下一个序号前缀。
    let label_prefix = format!(r"(?:{ANSWER_LABEL_PATTERN}\s*[：:]\s*)?");
    let next_prefix =
        format!(r"(?<![$\w])(?:{ANSWER_LABEL_PATTERN}\s*[：:]\s*)?(?:{NUMBER_PREFIX_PATTERN})");
    let mut matched_any = false;
    for number in 1..=n {
        let num_prefix =
            format!(r"(?:(?:空\s*)?{number}\s*[.、:：\)\]]|Blank\s*{number}\s*[.、:：\)\]])");
        let pattern = format!(r"(?is){label_prefix}{num_prefix}\s*(.*?)(?=\s*{next_prefix}\s*|$)");
        let Ok(re) = FancyRegex::new(&pattern) else {
            continue;
        };
        if let Ok(Some(caps)) = re.captures(&text) {
            matched_any = true;
            result[number - 1] = clean_extracted(&caps[1]).replace('\n', " ");
        }
    }
    if matched_any {
        return result;
    }

    // D. 逐行取值。
    let mut values: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = regex(&LINE_PREFIX, || {
            format!(r"(?i)^(?:{ANSWER_LABEL_PATTERN}\s*[：:]\s*)?(?:{NUMBER_PREFIX_PATTERN})\s*")
        })
        .replace(line.trim(), "");
        let line = line.trim();
        if line.is_empty() || regex(&ONLY_DIGITS, || r"^\d+$".to_string()).is_match(line) {
            continue;
        }
        values.push(clean_extracted(line));
        if values.len() >= n {
            break;
        }
    }
    for (slot, value) in values.into_iter().enumerate().take(n) {
        result[slot] = value;
    }
    result
}

/// 把逐空答案格式化为「1. foo 2. bar」（Python _format_numbered，L296–304）。
///
/// 值以数字开头时序号后用 ". "，否则用 "."；空值跳过，序号仍按位置递增。
pub fn format_numbered(values: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (idx, value) in values.iter().enumerate() {
        let text = value.trim();
        if text.is_empty() {
            continue;
        }
        let starts_with_digit = text
            .chars()
            .next()
            .map(|ch| ch.is_numeric())
            .unwrap_or(false);
        let sep = if starts_with_digit { ". " } else { "." };
        parts.push(format!("{}{}{}", idx + 1, sep, text));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn parse_target_accuracy_defaults_and_numbers() {
        assert_eq!(
            parse_target_accuracy(&Value::Null).unwrap(),
            (100.0, 100.0, "100".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!("   ")).unwrap(),
            (100.0, 100.0, "100".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!(85)).unwrap(),
            (85.0, 85.0, "85".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!(80.5)).unwrap(),
            (80.5, 80.5, "80.5".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!(33.333)).unwrap(),
            (33.33, 33.33, "33.33".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!(2.675)).unwrap(),
            (2.67, 2.67, "2.67".to_string())
        );
    }

    #[test]
    fn parse_target_accuracy_ranges() {
        assert_eq!(
            parse_target_accuracy(&json!("80-90")).unwrap(),
            (80.0, 90.0, "80-90".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!("85%")).unwrap(),
            (85.0, 85.0, "85".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!(" 60 % ~ 75% ")).unwrap(),
            (60.0, 75.0, "60-75".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!(0)).unwrap(),
            (0.0, 0.0, "0".to_string())
        );
        assert_eq!(
            parse_target_accuracy(&json!(100)).unwrap(),
            (100.0, 100.0, "100".to_string())
        );
    }

    #[test]
    fn parse_target_accuracy_errors() {
        let err = |raw: Value| parse_target_accuracy(&raw).unwrap_err().message;
        assert_eq!(
            err(json!(true)),
            "目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）"
        );
        assert_eq!(
            err(json!("abc")),
            "目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）"
        );
        assert_eq!(err(json!(120)), "目标正确率必须是 0–100 之间的数值");
        assert_eq!(err(json!(-1)), "目标正确率必须是 0–100 之间的数值");
        assert_eq!(err(json!("120")), "目标正确率必须是 0–100 之间的数值");
        assert_eq!(
            err(json!("90-80")),
            "目标正确率区间需满足 0 ≤ 下限 ≤ 上限 ≤ 100"
        );
    }

    #[test]
    fn fmt_number_rounds_half_even_and_drops_trailing_zeros() {
        assert_eq!(fmt_number(100.0), "100");
        assert_eq!(fmt_number(80.5), "80.5");
        assert_eq!(fmt_number(0.1 + 0.2), "0.3");
        assert_eq!(fmt_number(33.333), "33.33");
        assert_eq!(fmt_number(2.675), "2.67");
        // 12.345 的二进制值略高于中点 → 进位；0.125 恰在中点 → 取偶
        assert_eq!(fmt_number(12.345), "12.35");
        assert_eq!(fmt_number(0.125), "0.12");
    }

    #[test]
    fn clean_extracted_strips_labels_and_indexes() {
        assert_eq!(clean_extracted("答案：1. hello"), "hello");
        assert_eq!(clean_extracted("Blank 2: world"), "world");
        assert_eq!(clean_extracted("  答案: 3、foo "), "foo");
        assert_eq!(clean_extracted("hello 答案："), "hello");
        assert_eq!(clean_extracted("plain"), "plain");
    }

    #[test]
    fn choice_letters_follow_executor_rules() {
        let valid = strings(&["A", "B", "C", "D"]);
        assert_eq!(parse_choice_letters("单选题: B.", &valid), strings(&["B"]));
        assert_eq!(
            parse_choice_letters("多选题：A, C、D", &valid),
            strings(&["A", "C", "D"])
        );
        assert_eq!(parse_choice_letters("E", &valid), Vec::<String>::new());
        assert_eq!(
            parse_choice_letters("Option A is right", &valid),
            Vec::<String>::new()
        );
        assert_eq!(parse_choice_letters("A A B", &valid), strings(&["A", "B"]));
        assert_eq!(parse_choice_letters("答案：c", &valid), strings(&["C"]));
    }

    #[test]
    fn normalize_tf_pr84_cases() {
        assert_eq!(normalize_tf("解析：干扰项是错误的\n答案：T"), "T");
        assert_eq!(normalize_tf("解析：这句话是正确的\nAnswer: False"), "F");
        assert_eq!(normalize_tf("It is\ttrue"), "T");
        assert_eq!(normalize_tf("It is\tnot\ttrue"), "F");
        assert_eq!(normalize_tf("True (not false)"), "T");
        assert_eq!(normalize_tf("False (not true)"), "F");
        assert_eq!(normalize_tf("正确（不是错误）"), "T");
        assert_eq!(normalize_tf("错误（并非正确）"), "F");
    }

    #[test]
    fn normalize_tf_table() {
        for text in [
            "不正确",
            "并非正确",
            "不是完全正确",
            "Not true",
            "It isn't true",
            "untrue",
            "incorrect",
        ] {
            assert_eq!(normalize_tf(text), "F", "{text}");
        }
        assert_eq!(normalize_tf("\u{feff}\u{200b}T"), "T");
        assert_eq!(normalize_tf("\u{0}\u{200b}1. 正确"), "T");
        assert_eq!(normalize_tf("(2) F"), "F");
    }

    #[test]
    fn normalize_tf_answer_parsing_cases() {
        for text in ["T", "True", "1. True", "正确", "对", "√"] {
            assert_eq!(normalize_tf(text), "T", "{text}");
        }
        for text in ["F", "False", "2. FALSE", "错误", "错", "×", "不对"] {
            assert_eq!(normalize_tf(text), "F", "{text}");
        }
        assert_eq!(normalize_tf("unclear"), "");
        assert_eq!(normalize_tf("   "), "");
    }

    #[test]
    fn sorting_order_cases() {
        let abcd = strings(&["A", "B", "C", "D"]);
        assert_eq!(
            parse_sorting_order("1. D B A C", &abcd),
            strings(&["D", "B", "A", "C"])
        );
        assert_eq!(
            parse_sorting_order("CBAD", &abcd),
            strings(&["C", "B", "A", "D"])
        );
        assert_eq!(parse_sorting_order("A B", &abcd), Vec::<String>::new());
        assert_eq!(parse_sorting_order("", &abcd), Vec::<String>::new());
        assert_eq!(
            parse_sorting_order("A B", &strings(&["A", "B"])),
            strings(&["A", "B"])
        );
    }

    #[test]
    fn link_pairs_skip_out_of_range_and_duplicates() {
        assert_eq!(
            parse_link_pairs("1. B 2-A 3: C 9. A 1. C", 3, 3),
            vec![
                (0, "B".to_string()),
                (1, "A".to_string()),
                (2, "C".to_string())
            ]
        );
        assert_eq!(
            parse_link_pairs("1.a 2.z", 2, 3),
            vec![(0, "A".to_string())]
        );
        assert!(parse_link_pairs("1. A", 0, 3).is_empty());
    }

    #[test]
    fn numbered_letters_cases() {
        let pool = strings(&["a", "b", "c"]);
        assert_eq!(
            parse_numbered_letters("1. B 2. A", 2, &pool),
            strings(&["B", "A"])
        );
        assert_eq!(
            parse_numbered_letters("A B", 2, &pool),
            strings(&["A", "B"])
        );
        assert_eq!(
            parse_numbered_letters("1. B", 2, &pool),
            strings(&["B", ""])
        );
        assert_eq!(
            parse_numbered_letters("1. B", 0, &pool),
            Vec::<String>::new()
        );
        assert_eq!(parse_numbered_letters("1. D", 2, &pool), strings(&["", ""]));
        assert_eq!(
            parse_numbered_letters("1. B 1. A 2. C", 2, &pool),
            strings(&["B", "C"])
        );
    }

    #[test]
    fn banked_values_cover_answer_parsing_cases() {
        assert_eq!(
            parse_banked_values("1.suggested playlist 2. 60% 3. 90% 4.umbrella term", 4),
            strings(&["suggested playlist", "60%", "90%", "umbrella term"])
        );
        assert_eq!(
            parse_banked_values(
                "1.direct air capture (DAC) plants 2. 40 billion to 80 billion 3.dramatically",
                3
            ),
            strings(&[
                "direct air capture (DAC) plants",
                "40 billion to 80 billion",
                "dramatically"
            ])
        );
        assert_eq!(
            parse_banked_values("1. 3.14 2. 2.5", 2),
            strings(&["3.14", "2.5"])
        );
        assert_eq!(
            parse_banked_values("1. 13 billion 2.intelligent", 2),
            strings(&["13 billion", "intelligent"])
        );
    }

    #[test]
    fn banked_values_fall_back_to_search_and_lines() {
        assert_eq!(
            parse_banked_values("答案：1. foo 2. bar", 2),
            strings(&["foo", "bar"])
        );
        assert_eq!(
            parse_banked_values("1) alpha\n2) beta", 2),
            strings(&["alpha", "beta"])
        );
        assert_eq!(
            parse_banked_values("随便写的一行", 2),
            vec!["随便写的一行".to_string(), String::new()]
        );
        assert_eq!(
            parse_banked_values("", 2),
            vec![String::new(), String::new()]
        );
    }

    #[test]
    fn format_numbered_uses_separator_by_leading_digit() {
        assert_eq!(
            format_numbered(&strings(&["suggested playlist", "60%", ""])),
            "1.suggested playlist 2. 60%"
        );
        assert_eq!(format_numbered(&strings(&["foo", "bar"])), "1.foo 2.bar");
    }
}
