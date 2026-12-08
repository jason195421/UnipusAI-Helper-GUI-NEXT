//! Rust port of `unipus_helper/text_matching.py`.

use std::collections::HashSet;

const STOP_WORDS: [&str; 26] = [
    "the", "and", "that", "with", "from", "this", "have", "were", "their",
    "they", "into", "such", "when", "what", "which", "been", "also", "more",
    "some", "many", "other", "after", "before", "over", "than", "them",
];

pub fn best_sentence_positions(
    sentences: &[String],
    option_texts: &[String],
    minimum_score: f64,
) -> Option<Vec<usize>> {
    if sentences.is_empty() || option_texts.is_empty() {
        return None;
    }
    let sentence_words: Vec<HashSet<&str>> = sentences
        .iter()
        .map(|sentence| sentence.split_whitespace().collect())
        .collect();
    let mut result = Vec::new();
    for option in option_texts {
        let words: HashSet<&str> = option
            .split_whitespace()
            .filter(|word| word.chars().count() > 2 && !STOP_WORDS.contains(word))
            .collect();
        if words.len() < 2 {
            return None;
        }
        let mut best_index: isize = -1;
        let mut best_score = 0.0f64;
        for (index, candidates) in sentence_words.iter().enumerate() {
            let score = words.intersection(candidates).count() as f64 / words.len() as f64;
            if score > best_score {
                best_index = index as isize;
                best_score = score;
            }
        }
        if best_index < 0 || best_score < minimum_score {
            return None;
        }
        result.push(best_index as usize);
    }
    Some(result)
}

/// Equivalent to Python's `re.split(r"(?<=[.!?])\s+", corpus)`.
fn split_sentences(corpus: &str) -> Vec<String> {
    let bytes = corpus.as_bytes();
    let mut sentences = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if matches!(bytes[index], b'.' | b'!' | b'?') {
            let mut end = index + 1;
            while end < bytes.len() && (bytes[end] as char).is_whitespace() {
                end += 1;
            }
            if end > index + 1 {
                sentences.push(corpus[start..end].to_string());
                start = end;
                index = end;
                continue;
            }
        }
        index += 1;
    }
    if start < corpus.len() {
        sentences.push(corpus[start..].to_string());
    }
    sentences
}

pub fn keyword_positions(
    corpus: &str,
    option_texts: &[String],
    minimum_score: f64,
) -> Option<Vec<usize>> {
    let sentences: Vec<String> = split_sentences(corpus)
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect();
    best_sentence_positions(&sentences, option_texts, minimum_score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_best_sentence_positions() {
        let sentences = vec![
            "The weather was beautiful yesterday.".to_string(),
            "We studied English grammar today.".to_string(),
        ];
        let options = vec!["studied grammar".to_string()];
        assert_eq!(best_sentence_positions(&sentences, &options, 0.34), Some(vec![1]));
    }

    #[test]
    fn returns_none_when_evidence_is_weak() {
        let sentences = vec!["short".to_string()];
        let options = vec!["apple banana".to_string()];
        assert_eq!(best_sentence_positions(&sentences, &options, 0.34), None);
    }
}
