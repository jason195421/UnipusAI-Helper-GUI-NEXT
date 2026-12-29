//! Vocabulary 对照表块（Python 的 _needs_vocabulary / _vocabulary_block，
//! UnipusAI_Helper.py:5345-5366）。
//!
//! 只有当词库非空、且本批题目里有需要用到单元词汇的题型（录音题，或题干带中文括注 /
//! 汉字的填空、简答、选词填空、My voice 题）时才输出，放在题目指示之后、各题之前。

use unipus_core::model::{Question, QuestionType};
use unipus_core::text::{extract_cjk_hints, is_cjk_char};
use unipus_core::vocab::VocabularyStore;

/// 对照表最多列出的词条数（Python 的 vocab_store.prompt_lines() 默认 limit=40）。
const PROMPT_LINE_LIMIT: usize = 40;

/// 判断本批题目是否需要附带 Vocabulary 对照表（Python 的 _needs_vocabulary）。
///
/// 任一题为录音题即需要；填空 / 简答 / 选词填空 / My voice 题则要求题干里有中文括注
/// 提示或出现汉字。
pub fn needs_vocabulary(questions: &[Question]) -> bool {
    questions.iter().any(|q| {
        if q.q_type == QuestionType::Record {
            return true;
        }
        matches!(
            q.q_type,
            QuestionType::FillIn
                | QuestionType::Text
                | QuestionType::BankedCloze
                | QuestionType::MyVoiceText
        ) && (!extract_cjk_hints(&q.text).is_empty() || q.text.chars().any(is_cjk_char))
    })
}

/// 生成对照表块（Python 的 _vocabulary_block）；不满足条件时返回空列表。
///
/// 词库为空指针或 0 条、或本批题目用不到词汇时都不输出。
pub fn vocabulary_block(store: Option<&VocabularyStore>, questions: &[Question]) -> Vec<String> {
    let Some(store) = store else {
        return Vec::new();
    };
    if store.is_empty() || !needs_vocabulary(questions) {
        return Vec::new();
    }
    let mut lines = vec![
        "【Vocabulary 对照表（来自本单元 Vocabulary 页，填空/口语稿的用词以它为准）】".to_owned(),
    ];
    lines.extend(store.prompt_lines(PROMPT_LINE_LIMIT));
    lines.push("【要求】中文括注的空位若在下表里出现，用词必须取自表里的英文写法，不要自己意译或换同义词。".to_owned());
    lines.push(
        "【词形】词形由你按句子语法判断——该用 -ing / -ed / 复数 / 首字母大写时就改，但词干必须与表里一致；改完要保证整句读起来通顺。"
            .to_owned(),
    );
    lines.push(String::new());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use unipus_core::model::{Question, QuestionType};

    fn q(t: QuestionType, text: &str) -> Question {
        Question::new(1, text, t, None)
    }

    fn store_with(entries: &[(&str, &str)]) -> VocabularyStore {
        let mut store = VocabularyStore::new();
        store.add_rows(
            entries
                .iter()
                .map(|(en, zh)| ((*en).to_owned(), (*zh).to_owned())),
        );
        store
    }

    #[test]
    fn needs_vocabulary_rules() {
        assert!(needs_vocabulary(&[q(
            QuestionType::Record,
            "Talk about your family."
        )]));
        assert!(needs_vocabulary(&[q(
            QuestionType::FillIn,
            "Fill （放弃） here"
        )]));
        assert!(needs_vocabulary(&[q(QuestionType::Text, "翻译下面的话")]));
        assert!(!needs_vocabulary(&[q(
            QuestionType::FillIn,
            "Fill in the blanks"
        )]));
        assert!(
            !needs_vocabulary(&[q(QuestionType::SingleChoice, "（放弃）")]),
            "单选题不触发"
        );
        assert!(!needs_vocabulary(&[]));
    }

    #[test]
    fn block_is_verbatim_and_limited_to_40_rows() {
        let mut store = VocabularyStore::new();
        for i in 0..45 {
            store.add(&format!("word{i}"), &format!("词{i}"));
        }
        let lines = vocabulary_block(
            Some(&store),
            &[q(QuestionType::FillIn, "Fill （放弃） here")],
        );
        assert_eq!(lines.len(), 1 + PROMPT_LINE_LIMIT + 3);
        assert_eq!(
            lines[0],
            "【Vocabulary 对照表（来自本单元 Vocabulary 页，填空/口语稿的用词以它为准）】"
        );
        assert_eq!(lines[1], "     词0 = word0");
        assert_eq!(lines[40], "     词39 = word39");
        assert_eq!(
            lines[41],
            "【要求】中文括注的空位若在下表里出现，用词必须取自表里的英文写法，不要自己意译或换同义词。"
        );
        assert_eq!(
            lines[42],
            "【词形】词形由你按句子语法判断——该用 -ing / -ed / 复数 / 首字母大写时就改，但词干必须与表里一致；改完要保证整句读起来通顺。"
        );
        assert_eq!(lines[43], "");
    }

    #[test]
    fn block_omitted_without_store_or_need() {
        let store = store_with(&[("abandon", "放弃")]);
        assert!(vocabulary_block(None, &[q(QuestionType::Record, "x")]).is_empty());
        assert!(vocabulary_block(
            Some(&VocabularyStore::new()),
            &[q(QuestionType::Record, "x")]
        )
        .is_empty());
        assert!(vocabulary_block(Some(&store), &[q(QuestionType::SingleChoice, "x")]).is_empty());
        assert_eq!(
            vocabulary_block(Some(&store), &[q(QuestionType::Record, "x")]),
            vec![
                "【Vocabulary 对照表（来自本单元 Vocabulary 页，填空/口语稿的用词以它为准）】".to_owned(),
                "     放弃 = abandon".to_owned(),
                "【要求】中文括注的空位若在下表里出现，用词必须取自表里的英文写法，不要自己意译或换同义词。".to_owned(),
                "【词形】词形由你按句子语法判断——该用 -ing / -ed / 复数 / 首字母大写时就改，但词干必须与表里一致；改完要保证整句读起来通顺。".to_owned(),
                String::new(),
            ]
        );
    }
}
