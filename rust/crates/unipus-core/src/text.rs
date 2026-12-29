//! 文本工具（对应 `UnipusAI_Helper.py:805-926` 与 `unipus_helper/text_matching.py`）。

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::model::Question;

/// 从文本中提取括号内的中文提示（`extract_cjk_hints`）。
///
/// 匹配形如 `（答案）` 或 `(提示)` 的括号，括号内以汉字开头、长度不超过 41 个字符。
pub fn extract_cjk_hints(text: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE
        .get_or_init(|| Regex::new(r"[（(]\s*([\u4e00-\u9fa5][^（）()]{0,40}?)\s*[）)]").unwrap());
    re.captures_iter(text)
        .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_owned()))
        .filter(|s| !s.is_empty())
        .collect()
}

/// 为每个空位对齐中文提示（`blank_cjk_hints`）。
///
/// 优先用每个空左右两侧的上下文提取；只有当数量与空位数完全一致且都非空时才采用，
/// 否则退回到从题干提取，数量不一致则放弃（返回空）。
pub fn blank_cjk_hints(q: &Question) -> Vec<String> {
    let count = q.inputs.len();
    if count == 0 {
        return Vec::new();
    }
    let aligned: Vec<String> = q
        .banked_blanks
        .iter()
        .take(count)
        .map(|b| {
            let around = format!("{} {}", b.right_context, b.context);
            extract_cjk_hints(&around)
                .into_iter()
                .next()
                .unwrap_or_default()
        })
        .collect();
    if aligned.len() == count && aligned.iter().all(|h| !h.is_empty()) {
        return aligned;
    }
    let hints = extract_cjk_hints(&q.text);
    if hints.len() == count {
        hints
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// 词汇归一化（VocabularyStore 的键）
// ---------------------------------------------------------------------------

/// 词库键归一化（`_normalize_vocab_key`）：去括号内容、去标点、转小写。
pub fn normalize_vocab_key(text: &str) -> String {
    static PAREN: OnceLock<Regex> = OnceLock::new();
    static PUNCT: OnceLock<Regex> = OnceLock::new();
    let paren = PAREN.get_or_init(|| Regex::new(r"[（(].*?[)）]").unwrap());
    let punct = PUNCT.get_or_init(|| Regex::new(r#"[\s，,。.；;、:：!！?？'"“”‘’…—-]+"#).unwrap());
    let value = paren.replace_all(text.trim(), "");
    punct.replace_all(&value, "").to_lowercase()
}

/// 两个字符串的字符集合相似度（`_similarity`）：交集 / 较大集合大小 × 0.9。
pub fn similarity(left: &str, right: &str) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    if left == right {
        return 1.0;
    }
    let a: HashSet<char> = left.chars().collect();
    let b: HashSet<char> = right.chars().collect();
    let common = a.intersection(&b).count();
    let base = a.len().max(b.len()).max(1) as f64;
    common as f64 / base * 0.9
}

/// 判断一个字符是否为 CJK 汉字（`CJK_CHAR_PATTERN`）。
pub fn is_cjk_char(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fa5}')
}

// ---------------------------------------------------------------------------
// text_matching.py：根据关键词重叠为每个选项找最匹配的句子
// ---------------------------------------------------------------------------

/// 匹配时忽略的英文停用词（`STOP_WORDS`）。
pub const STOP_WORDS: &[&str] = &[
    "the", "and", "that", "with", "from", "this", "have", "were", "their", "they", "into", "such",
    "when", "what", "which", "been", "also", "more", "some", "many", "other", "after", "before",
    "over", "than", "them",
];

fn stop_words() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| STOP_WORDS.iter().copied().collect())
}

/// 按句末标点切分句子（等价于 Python 的 `re.split(r"(?<=[.!?])\s+", corpus)`）。
///
/// regex crate 不支持后行断言，这里手工扫描：标点后紧随的空白即为切分点。
pub fn split_sentences(corpus: &str) -> Vec<&str> {
    let bytes = corpus.as_bytes();
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if matches!(b, b'.' | b'!' | b'?') {
            // 标点后若有空白，则在此处切分
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j > i + 1 {
                if let Some(s) = corpus.get(start..=i) {
                    if !s.trim().is_empty() {
                        sentences.push(s.trim());
                    }
                }
                start = j;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    if start < bytes.len() {
        if let Some(s) = corpus.get(start..) {
            if !s.trim().is_empty() {
                sentences.push(s.trim());
            }
        }
    }
    sentences
}

/// 句子分词：按空白切分，保留长度 > 2 且非停用词的词。
fn tokenize(sentence: &str) -> HashSet<&str> {
    let sw = stop_words();
    sentence
        .split_whitespace()
        .filter(|w| w.chars().count() > 2 && !sw.contains(w))
        .collect()
}

/// 为每个选项在句子列表中找关键词重叠度最高的句子下标。
///
/// 任一选项找不到达到 `minimum_score` 的句子时返回 `None`（与 Python 一致：
/// 要么全部对齐，要么不提供提示）。
pub fn best_sentence_positions(
    sentences: &[&str],
    option_texts: &[&str],
    minimum_score: f64,
) -> Option<Vec<usize>> {
    if sentences.is_empty() || option_texts.is_empty() {
        return None;
    }
    let sentence_words: Vec<HashSet<&str>> = sentences.iter().map(|s| tokenize(s)).collect();
    let mut result = Vec::with_capacity(option_texts.len());
    for option in option_texts {
        let words = tokenize(option);
        if words.len() < 2 {
            return None;
        }
        let mut best_index = usize::MAX;
        let mut best_score = 0.0_f64;
        for (i, candidates) in sentence_words.iter().enumerate() {
            let overlap = words.iter().filter(|w| candidates.contains(**w)).count();
            let score = overlap as f64 / words.len() as f64;
            if score > best_score {
                best_score = score;
                best_index = i;
            }
        }
        if best_index == usize::MAX || best_score < minimum_score {
            return None;
        }
        result.push(best_index);
    }
    Some(result)
}

/// `keyword_positions`：先切句，再调用 [best_sentence_positions]。
pub fn keyword_positions(
    corpus: &str,
    option_texts: &[&str],
    minimum_score: f64,
) -> Option<Vec<usize>> {
    let sentences = split_sentences(corpus);
    if sentences.is_empty() {
        return None;
    }
    best_sentence_positions(&sentences, option_texts, minimum_score)
}

/// 去掉 JSON 值的字符串包装（给上层序列化用的便捷函数）。
pub fn json_to_plain_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ElementId, QuestionType};

    #[test]
    fn cjk_hints() {
        assert_eq!(
            extract_cjk_hints("Choose the answer （动词） for (名词) and (x)"),
            vec!["动词", "名词"]
        );
        assert!(extract_cjk_hints("no hints here").is_empty());
    }

    #[test]
    fn vocab_key_normalization() {
        assert_eq!(
            normalize_vocab_key("  Happy（开心的） "),
            "happy",
            "括号及其内容整体去掉"
        );
        assert_eq!(normalize_vocab_key("Take off—, a lot."), "takeoffalot");
        assert_eq!(normalize_vocab_key("New York"), "newyork");
    }

    #[test]
    fn similarity_matches_python_formula() {
        assert_eq!(similarity("", "x"), 0.0);
        assert_eq!(similarity("abc", "abc"), 1.0);
        assert_eq!(similarity("abcd", "abxy"), 0.5 * 0.9);
    }

    #[test]
    fn sentence_split_on_punctuation_followed_by_space() {
        let s = split_sentences("Hello world. This is it! Is it? Yes.");
        assert_eq!(s, vec!["Hello world.", "This is it!", "Is it?", "Yes."]);
        assert_eq!(
            split_sentences("e.g. no split here"),
            vec!["e.g.", "no split here"],
            "与 Python re.split 一致，不识别缩写"
        );
        assert!(split_sentences("   ").is_empty());
    }

    #[test]
    fn keyword_positions_align_all_or_nothing() {
        let corpus = "The cat sat on the mat. Dogs bark loudly outside. Birds sing in the morning.";
        let pos =
            keyword_positions(corpus, &["Dogs bark loudly", "Birds sing morning"], 0.34).unwrap();
        assert_eq!(pos, vec![1, 2]);
        // 第二个选项的词不在任何句子里 → None
        assert!(keyword_positions(corpus, &["Dogs bark loudly", "Fish swim deep"], 0.34).is_none());
        assert!(
            keyword_positions(corpus, &["a b"], 0.34).is_none(),
            "有效词不足 2 个"
        );
    }

    #[test]
    fn blank_hints_alignment() {
        let mut q = Question::new(1, "Fill （动词） here", QuestionType::BankedCloze, None);
        q.inputs = vec![ElementId(1), ElementId(2)];
        assert!(blank_cjk_hints(&q).is_empty(), "题干提示数与空位数不一致");
        q.text = "Fill （名词） and （动词）".into();
        assert_eq!(blank_cjk_hints(&q), vec!["名词", "动词"]);
    }
}
