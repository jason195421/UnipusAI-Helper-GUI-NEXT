//! 答案扰动（对应 accuracy_control.py L307–361 的 _perturb_free_text / _mutate_word，
//! 以及 L820–856 的 _pick_wrong_blank_value）。
//!
//! 所有判断（最长单词、首个元音、数字性与提示前缀兼容）与 Python 逐条对应；
//! 随机只通过 AccuracyRng::index_below 取下标，便于测试注入固定序列。

use std::sync::OnceLock;

use regex::Regex;

use super::controller::{choice, AccuracyRng};

/// 把十进制数字串加一（Python str(int(digits) + 1)）。
///
/// Python 的 int 没有位宽限制，这里手工逐位进位以支持任意长度；按 int() 语义去掉前导零。
/// 非 ASCII 数字（Python 的 \d 也能匹配）退回 u128 解析，失败时原样返回。
fn increment_digits(digits: &str) -> String {
    if digits.is_ascii() {
        let trimmed = digits.trim_start_matches('0');
        if trimmed.is_empty() {
            return "1".to_string();
        }
        let mut chars: Vec<char> = trimmed.chars().collect();
        let mut carry = 1u32;
        for ch in chars.iter_mut().rev() {
            let digit = ch.to_digit(10).unwrap_or(0) + carry;
            *ch = char::from_digit(digit % 10, 10).unwrap_or('0');
            carry = digit / 10;
            if carry == 0 {
                return chars.into_iter().collect();
            }
        }
        if carry > 0 {
            chars.insert(0, '1');
        }
        return chars.into_iter().collect();
    }
    digits
        .parse::<u128>()
        .ok()
        .map(|value| value + 1)
        .map(|value| value.to_string())
        .unwrap_or_else(|| digits.to_string())
}

/// Python str.isupper()：至少一个有大小写的字符，且全部为大写。
fn py_isupper(word: &str) -> bool {
    let mut any = false;
    for ch in word
        .chars()
        .filter(|ch| ch.is_lowercase() || ch.is_uppercase())
    {
        any = true;
        if !ch.is_uppercase() {
            return false;
        }
    }
    any
}

/// 数字串正则（Python re.search(r"\d+", ...)）。
fn digits_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+").expect("accuracy: 正则应可编译"))
}

/// 英文字母正则（Python re.search(r"[A-Za-z]", ...)）。
fn letters_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z]").expect("accuracy: 正则应可编译"))
}

/// 连续英文单词（Python finditer(r"[A-Za-z]+")）。
fn words_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z]+").expect("accuracy: 正则应可编译"))
}

/// 是否「含数字且不含英文字母」（Python 判断数值型答案的方式）。
fn is_numeric_text(text: &str) -> bool {
    digits_re().is_match(text) && !letters_re().is_match(text)
}

/// 对单个单词做一处修改，使其拼写错误但仍像原来的词（Python _mutate_word，L340–361）。
///
/// - 长度 ≥ 4：优先交换一对相邻且不同的内部字母（下标 1..=len-3）；
/// - 长度 ≥ 2：否则把最后一个元音换成另一个元音（保持大小写）；没有元音时
///   末尾加 "s"（全大写词加 "S"），末尾已是 s 则去掉；
/// - 长度 ≤ 1：返回 "e"（本身就是 e 时返回 "a"）。
pub fn mutate_word(word: &str, rng: &mut dyn AccuracyRng) -> String {
    let mut chars: Vec<char> = word.chars().collect();
    let len = chars.len();
    if len >= 4 {
        // Python range(1, len(word) - 2)，即 i 取 1..=len-3
        let swap_positions: Vec<usize> = (1..len - 2)
            .filter(|&i| !chars[i].to_lowercase().eq(chars[i + 1].to_lowercase()))
            .collect();
        if let Some(&pos) = choice(rng, &swap_positions) {
            chars.swap(pos, pos + 1);
            return chars.into_iter().collect();
        }
    }
    if len >= 2 {
        for idx in (0..len).rev() {
            let low = chars[idx].to_lowercase().collect::<String>();
            let replacement = match low.as_str() {
                "a" => "e",
                "e" => "a",
                "i" => "o",
                "o" => "i",
                "u" => "a",
                _ => continue,
            };
            let replacement = if chars[idx].is_uppercase() {
                replacement.to_uppercase()
            } else {
                replacement.to_string()
            };
            chars[idx] = replacement.chars().next().unwrap_or(chars[idx]);
            return chars.into_iter().collect();
        }
        if chars[len - 1].to_lowercase().collect::<String>() != "s" {
            chars.push(if py_isupper(word) { 'S' } else { 's' });
        } else {
            chars.pop();
        }
        return chars.into_iter().collect();
    }
    if word.to_lowercase() != "e" { "e" } else { "a" }.to_string()
}

/// 对自由文本答案做最小扰动（Python _perturb_free_text，L307–337）。
///
/// 若 hint 非空且是 value 的前缀（忽略大小写），保留该前缀只改后面的部分。
/// 依次尝试：纯数字加一 → 修改最长的英文单词 → 末尾追加 "s" / "e"。
pub fn perturb_free_text(value: &str, hint: &str, rng: &mut dyn AccuracyRng) -> String {
    let raw = value.trim();
    if raw.is_empty() {
        return String::new();
    }

    let prefix = hint.trim();
    let raw_chars: Vec<char> = raw.chars().collect();
    let prefix_chars: Vec<char> = prefix.chars().collect();
    let keep_prefix: String;
    let mutable: String;
    if !prefix_chars.is_empty()
        && raw_chars.len() > prefix_chars.len()
        && raw_chars[..prefix_chars.len()]
            .iter()
            .flat_map(|ch| ch.to_lowercase())
            .eq(prefix_chars.iter().flat_map(|ch| ch.to_lowercase()))
    {
        keep_prefix = raw_chars[..prefix_chars.len()].iter().collect();
        mutable = raw_chars[prefix_chars.len()..].iter().collect();
    } else {
        keep_prefix = String::new();
        mutable = raw.to_string();
    }

    // 1. 纯数值答案：首个数字串加一（如 "1998" → "1999"、"25%" → "26%"）
    if let Some(num_match) = digits_re().find(&mutable) {
        if !letters_re().is_match(&mutable) {
            let shifted = increment_digits(&mutable[num_match.start()..num_match.end()]);
            return format!(
                "{keep_prefix}{}{shifted}{}",
                &mutable[..num_match.start()],
                &mutable[num_match.end()..]
            );
        }
    }

    // 2. 修改最长的英文单词（并列时取第一个）
    let mut longest: Option<regex::Match<'_>> = None;
    for candidate in words_re().find_iter(&mutable) {
        if longest.map_or(true, |best| candidate.len() > best.len()) {
            longest = Some(candidate);
        }
    }
    if let Some(target) = longest {
        let word = target.as_str();
        let mutated = mutate_word(word, rng);
        if mutated.to_lowercase() != word.to_lowercase() {
            return format!(
                "{keep_prefix}{}{mutated}{}",
                &mutable[..target.start()],
                &mutable[target.end()..]
            );
        }
    }

    // 3. 兜底：追加一个字符，使值不同但仍是合法文本
    let suffix = if !mutable.to_lowercase().ends_with('s') {
        "s"
    } else {
        "e"
    };
    format!("{keep_prefix}{mutable}{suffix}")
}

/// 为第 idx 空挑一个与当前值不同的错误答案（Python _pick_wrong_blank_value，L820–856）。
///
/// 候选必须与当前值的「数值性」一致，且当提示非空时仍以提示为前缀。
/// 依次尝试：词库候选 → 同题其它空的值 → 对当前值做自由文本扰动。
pub fn pick_wrong_blank_value(
    values: &[String],
    idx: usize,
    hint: &str,
    pool: &[String],
    rng: &mut dyn AccuracyRng,
) -> String {
    let Some(current) = values.get(idx).map(|value| value.trim()) else {
        return String::new();
    };
    if current.is_empty() {
        return String::new();
    }
    let prefix = hint.trim().to_lowercase();
    let is_numeric = is_numeric_text(current);

    fn compatible(candidate: &str, current: &str, prefix: &str, is_numeric: bool) -> bool {
        let cand = candidate.trim();
        if cand.is_empty() || cand.to_lowercase() == current.to_lowercase() {
            return false;
        }
        if is_numeric != is_numeric_text(cand) {
            return false;
        }
        if !prefix.is_empty() {
            return cand.chars().count() > prefix.chars().count()
                && cand.to_lowercase().starts_with(prefix);
        }
        true
    }

    let pool_alts: Vec<&str> = pool
        .iter()
        .map(String::as_str)
        .filter(|candidate| compatible(candidate, current, &prefix, is_numeric))
        .collect();
    if let Some(picked) = choice(rng, &pool_alts) {
        return picked.to_string();
    }

    let peer_alts: Vec<&str> = values
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != idx)
        .map(|(_, value)| value.trim())
        .filter(|candidate| compatible(candidate, current, &prefix, is_numeric))
        .collect();
    if let Some(picked) = choice(rng, &peer_alts) {
        return picked.to_string();
    }

    perturb_free_text(current, hint, rng)
}

#[cfg(test)]
mod tests {
    use super::super::controller::FixedRng;
    use super::*;

    fn rng(pick: usize) -> FixedRng {
        FixedRng::new(0.0, pick)
    }

    #[test]
    fn mutate_word_swaps_adjacent_interior_letters() {
        // "hello"：可交换位置只有 1（2、3 都是 l）
        assert_eq!(mutate_word("hello", &mut rng(0)), "hlelo");
        // 选第二个可交换位置
        assert_eq!(mutate_word("word", &mut rng(1)), "wrod");
    }

    #[test]
    fn mutate_word_changes_last_vowel_keeps_case() {
        assert_eq!(mutate_word("cat", &mut rng(0)), "cet");
        assert_eq!(mutate_word("CAT", &mut rng(0)), "CET");
        assert_eq!(mutate_word("audio", &mut rng(0)), "aduio");
        assert_eq!(mutate_word("xy", &mut rng(0)), "xys");
        assert_eq!(mutate_word("XY", &mut rng(0)), "XYS");
        assert_eq!(mutate_word("cats", &mut rng(0)), "ctas");
        assert_eq!(mutate_word("a", &mut rng(0)), "e");
        assert_eq!(mutate_word("e", &mut rng(0)), "a");
        assert_eq!(mutate_word("E", &mut rng(0)), "a");
    }

    #[test]
    fn perturb_free_text_shifts_first_number() {
        assert_eq!(perturb_free_text("1998", "", &mut rng(0)), "1999");
        assert_eq!(perturb_free_text("25%", "", &mut rng(0)), "26%");
        assert_eq!(perturb_free_text(" 1,000 ", "", &mut rng(0)), "2,000");
        assert_eq!(perturb_free_text("007", "", &mut rng(0)), "8");
        assert_eq!(perturb_free_text("999", "", &mut rng(0)), "1000");
        // 含字母则不走数字路径
        assert_eq!(perturb_free_text("b2b", "", &mut rng(0)), "e2b");
    }

    #[test]
    fn perturb_free_text_mutates_longest_word_and_keeps_hint_prefix() {
        assert_eq!(
            perturb_free_text("to be or not", "", &mut rng(0)),
            "to be or nit"
        );
        assert_eq!(
            perturb_free_text("the quick", "The", &mut rng(0)),
            "the qiuck"
        );
        // 提示不是前缀时整体可变
        assert_eq!(perturb_free_text("quick", "zzz", &mut rng(0)), "qiuck");
    }

    #[test]
    fn perturb_free_text_falls_back_to_suffix() {
        assert_eq!(perturb_free_text("中文", "", &mut rng(0)), "中文s");
        // 4 字母以上优先交换相邻字母
        assert_eq!(perturb_free_text("bugs", "", &mut rng(0)), "bgus");
        // 已以 s 结尾的纯非字母文本追加 e
        assert_eq!(perturb_free_text("12%", "", &mut rng(0)), "13%");
        assert_eq!(perturb_free_text("", "", &mut rng(0)), "");
        assert_eq!(perturb_free_text("   ", "", &mut rng(0)), "");
    }

    #[test]
    fn pick_wrong_blank_value_prefers_pool_then_peers_then_perturb() {
        let values = ["apple", "banana", "cherry"].map(String::from).to_vec();
        let pool = ["apple", "banana", "cherry"].map(String::from).to_vec();
        // 词库候选里跳过与当前值相同者
        assert_eq!(
            pick_wrong_blank_value(&values, 0, "", &pool, &mut rng(0)),
            "banana"
        );
        // 没有词库：取同题其它空
        assert_eq!(
            pick_wrong_blank_value(&values, 0, "", &[], &mut rng(0)),
            "banana"
        );
        // 既无词库也无同类其它空：自由扰动
        let alone = ["apple".to_string()];
        let mutated = pick_wrong_blank_value(&alone, 0, "", &[], &mut rng(0));
        assert_ne!(mutated.to_lowercase(), "apple");
        assert!(!mutated.is_empty());
    }

    #[test]
    fn pick_wrong_blank_value_respects_numeric_and_hint_constraints() {
        let values = ["25", "apple"].map(String::from).to_vec();
        let pool = ["apple", "26", "25"].map(String::from).to_vec();
        // 数值型当前值只接受数值型候选
        assert_eq!(
            pick_wrong_blank_value(&values, 0, "", &pool, &mut rng(0)),
            "26"
        );
        let hinted = ["unhappy".to_string(), "unclear".to_string()].to_vec();
        let pool = ["happy", "unlucky", "understand"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            pick_wrong_blank_value(&hinted, 0, "un", &pool, &mut rng(0)),
            "unlucky"
        );
        // 空值原样返回
        assert_eq!(
            pick_wrong_blank_value(&["".to_string()], 0, "", &pool, &mut rng(0)),
            ""
        );
    }
}
