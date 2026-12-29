//! 生词本（对应 `VocabularyStore`，`UnipusAI_Helper.py:841-915`）。
//!
//! 纯内存，不落盘。页面里出现的“英文 = 中文”词表会被收集进来，用于给模型补充提示，
//! 以及把模型给出的中文提示映射回英文单词。

use std::collections::HashMap;

use crate::text::{is_cjk_char, normalize_vocab_key, similarity};

/// 最多保存的词条数。
pub const MAX_PAIRS: usize = 80;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VocabularyStore {
    /// (归一化中文键 → 英文)，按首次插入顺序；键重复时只覆盖值、不改变顺序。
    pairs: Vec<(String, String)>,
    /// (英文, 中文原文)，按插入顺序；键重复时旧行移除、新行追加到末尾。
    rows: Vec<(String, String)>,
    /// 键 → pairs 下标，用于 O(1) 去重判断。
    index: HashMap<String, usize>,
}

impl VocabularyStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 批量导入（`add_rows`），返回成功添加的条数。
    pub fn add_rows<I>(&mut self, rows: I) -> usize
    where
        I: IntoIterator<Item = (String, String)>,
    {
        rows.into_iter().filter(|(en, zh)| self.add(en, zh)).count()
    }

    /// 添加一条“英文 → 中文”。返回是否新增。
    ///
    /// 拒绝规则与 Python 一致：英文必须含 ≥2 个连续拉丁字母、中文必须含汉字、
    /// 英文 ≤80 字符、中文 ≤40 字符、同一中文已映射到同一英文时视为重复。
    pub fn add(&mut self, en: &str, zh: &str) -> bool {
        static SPACES: once_cell::sync::Lazy<regex::Regex> =
            once_cell::sync::Lazy::new(|| regex::Regex::new(r"\s+").unwrap());
        static AUDIO_EXT: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
            regex::Regex::new(r"(?i)\.(wav|mp3|m4a|ogg|flac)$").unwrap()
        });
        static LATIN: once_cell::sync::Lazy<regex::Regex> =
            once_cell::sync::Lazy::new(|| regex::Regex::new(r"[A-Za-z]{2}").unwrap());

        let en = SPACES.replace_all(en.trim(), " ");
        let en = AUDIO_EXT
            .replace(&en, "")
            .trim()
            .trim_matches(|c| matches!(c, ' ' | '.' | ';' | ':' | '-'))
            .to_owned();
        let zh = SPACES
            .replace_all(zh.trim(), " ")
            .trim()
            .trim_matches(|c| matches!(c, ' ' | '.' | ';' | ':' | '-'))
            .to_owned();

        if en.is_empty() || zh.is_empty() || !LATIN.is_match(&en) || !zh.chars().any(is_cjk_char) {
            return false;
        }
        if en.chars().count() > 80 || zh.chars().count() > 40 {
            return false;
        }
        let key = normalize_vocab_key(&zh);
        if key.is_empty() {
            return false;
        }
        if let Some(&i) = self.index.get(&key) {
            if self.pairs[i].1.eq_ignore_ascii_case(&en) {
                return false;
            }
        } else if self.rows.len() >= MAX_PAIRS {
            return false;
        }

        // rows：移除同键旧行，追加新行
        self.rows
            .retain(|(_, old_zh)| normalize_vocab_key(old_zh) != key);
        self.rows.push((en.clone(), zh));
        match self.index.get(&key) {
            Some(&i) => self.pairs[i].1 = en,
            None => {
                self.index.insert(key.clone(), self.pairs.len());
                self.pairs.push((key, en));
            }
        }
        true
    }

    /// 按中文提示查英文（`lookup`）：精确 → 子串包含（按插入顺序取首个）→ 相似度 ≥ 0.84。
    pub fn lookup(&self, hint: &str) -> Option<&str> {
        let key = normalize_vocab_key(hint);
        if key.is_empty() {
            return None;
        }
        if let Some(&i) = self.index.get(&key) {
            return Some(self.pairs[i].1.as_str());
        }
        for (candidate, en) in &self.pairs {
            if candidate.len() >= 2
                && key.len() >= 2
                && (key.contains(candidate.as_str()) || candidate.contains(&key))
            {
                return Some(en.as_str());
            }
        }
        let mut best: Option<(&str, f64)> = None;
        for (candidate, en) in &self.pairs {
            let score = similarity(&key, candidate);
            match best {
                Some((_, b)) if score <= b => {}
                _ => best = Some((en.as_str(), score)),
            }
        }
        let (en, score) = best?;
        (score >= 0.84).then_some(en)
    }

    /// 给提示词用的行（`prompt_lines`）：每行 5 个空格前缀的 `中文 = 英文`。
    pub fn prompt_lines(&self, limit: usize) -> Vec<String> {
        self.rows
            .iter()
            .take(limit)
            .map(|(en, zh)| format!("     {zh} = {en}"))
            .collect()
    }

    pub fn clear(&mut self) {
        self.pairs.clear();
        self.rows.clear();
        self.index.clear();
    }

    /// 全部词条 (英文, 中文)。
    pub fn rows(&self) -> &[(String, String)] {
        &self.rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_validates_and_normalizes() {
        let mut v = VocabularyStore::new();
        assert!(v.add("  take   off ", "起飞"));
        assert!(v.add("run.MP3", "跑"));
        assert!(!v.add("x", "单个字母"), "英文需 ≥2 个拉丁字母");
        assert!(!v.add("hello", "not chinese"));
        assert!(!v.add("", "空"));
        assert!(!v.add(&"a".repeat(81), "太长"));
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn duplicate_rejected_and_conflict_updates() {
        let mut v = VocabularyStore::new();
        assert!(v.add("bank", "银行"));
        assert!(!v.add("Bank", "银行"), "同键同英文视为重复");
        assert!(v.add("river bank", "银行"), "同键不同英文覆盖");
        assert_eq!(v.len(), 1);
        assert_eq!(v.lookup("银行"), Some("river bank"));
    }

    #[test]
    fn lookup_fallbacks() {
        let mut v = VocabularyStore::new();
        v.add("abandon", "放弃");
        v.add("abbreviation", "缩写");
        assert_eq!(v.lookup(" 放弃（动词）"), Some("abandon"));
        assert_eq!(v.lookup("放弃"), Some("abandon"));
        // 子串匹配：key 包含 candidate 或反之
        assert_eq!(v.lookup("彻底放弃"), Some("abandon"));
        // 相似度基于字符集合 × 0.9：一字之差的短词达不到 0.84
        assert_eq!(v.lookup("放奔"), None);
        assert_eq!(v.lookup("完全不同"), None);
        assert_eq!(v.lookup(""), None);
    }

    #[test]
    fn cap_and_prompt_lines() {
        let mut v = VocabularyStore::new();
        for i in 0..(MAX_PAIRS + 5) {
            let zh = format!("词{}", i);
            v.add(&format!("word{i}"), &zh);
        }
        assert_eq!(v.len(), MAX_PAIRS);
        assert_eq!(
            v.prompt_lines(2),
            vec!["     词0 = word0", "     词1 = word1"]
        );
        v.clear();
        assert!(v.is_empty());
    }
}
