//! 全局提示与回复格式说明（Python 的 _vocabulary_test_hints / _banked_cloze_hints /
//! _format_instructions，UnipusAI_Helper.py:5368-5382、5767-5824）。
//!
//! 这些行与具体题目无关，按题型的出现情况拼在整份提示词的固定位置：
//! 词汇测试 / 选词填空的提示放在所有题目之前，回复格式说明放在最后。
//! 文本全部逐字复刻，含条目内部自带的换行符（拼接后形成多行）。

use unipus_core::model::QuestionType;

use crate::builder::TypeCounts;

/// 词汇测试题（VOCABULARY_TEST）出现时的全局提示；末项自带换行，拼接后形成空行。
pub fn vocabulary_test_hints() -> Vec<String> {
    vec![
        "【重要提示】这是词汇测试题，包含以下类型：".to_owned(),
        "- 类型A（英文→中文）：题干是英文单词，选项是中文释义".to_owned(),
        "- 类型B（中文→英文）：题干是中文释义，选项是英文单词".to_owned(),
        "- 类型C（语境填空）：题干是英文句子，选项是单词填入".to_owned(),
        "请仔细分析每道题的具体类型，选择最准确的答案。\n".to_owned(),
    ]
}

/// 选词填空题（BANKED_CLOZE）出现时的全局提示；首项自带换行，拼接后形成空行。
pub fn banked_cloze_hints() -> Vec<String> {
    vec![
        "【重要提示】这是选词填空题，请从给定的单词/短语列表中选择最合适的填入空白处。\n".to_owned(),
        "【格式要求】只需返回答案本身，不要添加括号注释、不要解释、不要变形说明！".to_owned(),
        "【词形】若 Directions 要求 Change the form where necessary，答案必须是变形后的形式，不是词库原样。"
            .to_owned(),
    ]
}

/// 回复格式说明（Python _format_instructions）：按题型出现情况列出期望的回复形态。
///
/// 这是除口语意图判断之外唯一的"输出格式约束"——客观题与文本题都只靠这里的文字
/// 约束模型按行作答，不要求 JSON。
pub fn format_instructions(counts: &TypeCounts) -> Vec<String> {
    let mut lines = vec!["-".repeat(50), "请按以下格式回答：".to_owned()];

    let has_single = counts.has(QuestionType::SingleChoice)
        || counts.has(QuestionType::VocabularyTest)
        || counts.has(QuestionType::ListeningChoice)
        || counts.has(QuestionType::VideoChoice);
    let has_multiple = counts.has(QuestionType::MultipleChoice);

    if has_single && !has_multiple {
        lines.push("单选题: 直接返回选项字母，如：A 或 1. A".to_owned());
        lines.push("注意：每道题只选一个答案！".to_owned());
    } else if has_multiple && !has_single {
        lines.push("多选题: 返回多个字母，如：AB 或 1. AB".to_owned());
        lines.push("注意：每道题可能有一个或多个正确答案！".to_owned());
    } else if has_single && has_multiple {
        lines.push("混合题型：".to_owned());
        lines.push("- 单选题: 返回单个字母，如：A".to_owned());
        lines.push("- 多选题: 返回多个字母，如：AB".to_owned());
        lines.push("请仔细判断每道题是单选还是多选！".to_owned());
        lines.push("判断依据：题目明确标注'多选'或有多个正确选项时选多个，否则单选".to_owned());
    }

    if counts.has(QuestionType::BankedCloze) || counts.has(QuestionType::DropdownSelect) {
        lines.push("选词/选择填空: 1. 答案1 2. 答案2 ...（答案可以是多词短语）".to_owned());
    }

    if counts.has(QuestionType::FillIn) {
        lines.push(
            "填空题: 每空一行，按空号编号：\n1. 答案1\n2. 答案2 ...（可多词，保留小数）".to_owned(),
        );
    }

    if counts.has(QuestionType::ListeningFillIn) {
        lines.push(
            "听力/视频填空题: 每空一行，按空号编号：\n1. 答案1\n2. 答案2 ...（照抄转写原文，保留小数）"
                .to_owned(),
        );
    }

    if counts.has(QuestionType::TrueFalse) {
        lines.push("判断题: 每题回答 T 或 F，如：1. T 2. F".to_owned());
    }

    if counts.has(QuestionType::Text) {
        lines.push("简答题: 1. 答案内容...".to_owned());
    }

    if counts.has(QuestionType::MyVoiceText) {
        lines.push("My voice文字作答: 1. 英文介绍内容（500字符以内）".to_owned());
    }

    if counts.has(QuestionType::Sorting) {
        lines.push("排序题: 按题号返回排序后的字母，如：1. B E A D C F".to_owned());
    }

    if counts.has(QuestionType::Matching) {
        lines.push("匹配题: 每空一个字母，格式：1. B 2. A 3. F（不要写单词）".to_owned());
    }

    if counts.has(QuestionType::ParagraphMatch) {
        lines.push("段落信息匹配: 1. H 2. N ...（只填段落字母，同一段可重复）".to_owned());
    }

    if counts.has(QuestionType::LinkMatch) {
        lines.push(
            "连线匹配: 提示序号配选项字母，格式：1. D 2. C 3. A 4. B（不要写选项原文）".to_owned(),
        );
    }

    lines.push("-".repeat(50));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use unipus_core::model::{Question, QuestionType};

    fn counts(types: &[QuestionType]) -> TypeCounts {
        let questions: Vec<Question> = types
            .iter()
            .enumerate()
            .map(|(i, t)| Question::new(i + 1, "x", *t, None))
            .collect();
        TypeCounts::from_questions(&questions)
    }

    #[test]
    fn dashes_and_header_always_present() {
        let lines = format_instructions(&TypeCounts::default());
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "-".repeat(50));
        assert_eq!(lines[1], "请按以下格式回答：");
        assert_eq!(lines[2], "-".repeat(50));
    }

    #[test]
    fn single_and_multiple_choice_variants() {
        let single = format_instructions(&counts(&[QuestionType::ListeningChoice]));
        assert!(single.contains(&"单选题: 直接返回选项字母，如：A 或 1. A".to_owned()));
        assert!(single.contains(&"注意：每道题只选一个答案！".to_owned()));

        let multiple = format_instructions(&counts(&[QuestionType::MultipleChoice]));
        assert!(multiple.contains(&"多选题: 返回多个字母，如：AB 或 1. AB".to_owned()));
        assert!(multiple.contains(&"注意：每道题可能有一个或多个正确答案！".to_owned()));

        let mixed = format_instructions(&counts(&[
            QuestionType::VocabularyTest,
            QuestionType::MultipleChoice,
        ]));
        let start = mixed
            .iter()
            .position(|l| l == "混合题型：")
            .unwrap_or(usize::MAX);
        assert!(start < mixed.len(), "两者同时出现时输出混合题型块");
        assert_eq!(
            mixed[start..start + 5].join("\n"),
            "混合题型：\n- 单选题: 返回单个字母，如：A\n- 多选题: 返回多个字母，如：AB\n请仔细判断每道题是单选还是多选！\n判断依据：题目明确标注'多选'或有多个正确选项时选多个，否则单选"
        );
    }

    #[test]
    fn every_objective_type_has_its_line_in_order() {
        let lines = format_instructions(&counts(&[
            QuestionType::BankedCloze,
            QuestionType::FillIn,
            QuestionType::ListeningFillIn,
            QuestionType::TrueFalse,
            QuestionType::Text,
            QuestionType::MyVoiceText,
            QuestionType::Sorting,
            QuestionType::Matching,
            QuestionType::ParagraphMatch,
            QuestionType::LinkMatch,
        ]));
        let body = lines[2..lines.len() - 1].to_vec();
        assert_eq!(
            body.join("\n"),
            concat!(
                "选词/选择填空: 1. 答案1 2. 答案2 ...（答案可以是多词短语）\n",
                "填空题: 每空一行，按空号编号：\n1. 答案1\n2. 答案2 ...（可多词，保留小数）\n",
                "听力/视频填空题: 每空一行，按空号编号：\n1. 答案1\n2. 答案2 ...（照抄转写原文，保留小数）\n",
                "判断题: 每题回答 T 或 F，如：1. T 2. F\n",
                "简答题: 1. 答案内容...\n",
                "My voice文字作答: 1. 英文介绍内容（500字符以内）\n",
                "排序题: 按题号返回排序后的字母，如：1. B E A D C F\n",
                "匹配题: 每空一个字母，格式：1. B 2. A 3. F（不要写单词）\n",
                "段落信息匹配: 1. H 2. N ...（只填段落字母，同一段可重复）\n",
                "连线匹配: 提示序号配选项字母，格式：1. D 2. C 3. A 4. B（不要写选项原文）"
            )
        );
        // DROPDOWN_SELECT 与 BANKED_CLOZE 共用同一行
        let dropdown = format_instructions(&counts(&[QuestionType::DropdownSelect]));
        assert_eq!(
            dropdown[2],
            "选词/选择填空: 1. 答案1 2. 答案2 ...（答案可以是多词短语）"
        );
    }

    #[test]
    fn hint_blocks_are_verbatim_with_embedded_newlines() {
        let vocab = vocabulary_test_hints();
        assert_eq!(vocab.len(), 5);
        assert_eq!(vocab[0], "【重要提示】这是词汇测试题，包含以下类型：");
        assert_eq!(vocab[4], "请仔细分析每道题的具体类型，选择最准确的答案。\n");

        let cloze = banked_cloze_hints();
        assert_eq!(cloze.len(), 3);
        assert_eq!(
            cloze[0],
            "【重要提示】这是选词填空题，请从给定的单词/短语列表中选择最合适的填入空白处。\n"
        );
        assert_eq!(
            cloze[1],
            "【格式要求】只需返回答案本身，不要添加括号注释、不要解释、不要变形说明！"
        );
        assert_eq!(
            cloze[2],
            "【词形】若 Directions 要求 Change the form where necessary，答案必须是变形后的形式，不是词库原样。"
        );
    }
}
