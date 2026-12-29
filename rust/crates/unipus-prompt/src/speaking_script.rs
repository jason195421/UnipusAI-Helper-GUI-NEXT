//! 口语稿 / 口语意图判断提示词（Python 的 PromptBuilder.build_speaking_script，
//! UnipusAI_Helper.py:5720-5758）。
//!
//! 这是整套提示词里唯一要求模型输出 JSON 的地方（classify=true）：模型只回
//! {"mode":"read"} / {"mode":"answer","script":"…"} / {"mode":"unknown"} 三者之一，
//! 由 unipus_core::speaking::parse_speaking_decision 解析。classify=false 时则是
//! 普通的口语稿生成提示。
//!
//! 词数区间与 Python 一致：words_low = max(12, int(t*2.1))，
//! words_high = max(words_low+10, int(t*2.6))，t = max(1.0, target_seconds or 90.0)。

use unipus_core::model::Question;
use unipus_core::vocab::VocabularyStore;

use crate::pytext::{chars_head, format_general};

/// 口语稿提示里最多列出的 Vocabulary 词条数（Python 的 vocab_store.prompt_lines(24)）。
const VOCAB_LINE_LIMIT: usize = 24;

/// 构造口语题的提示词。
///
/// * q —— 口语题（题干取前 900 个码点，已 strip）。
/// * directions —— 页面上的题目指示；strip 后为空、或已包含在题干里时不输出
///   （Python 的 directions.strip() not in q.text 判断）。
/// * target_seconds —— 目标录音时长（秒）；0 或 NaN 视为默认 90 秒，最小 1 秒。
///   调用方通常传 unipus_core::speaking::speaking_script_target_seconds(limit, 89.0)。
/// * classify —— true 为"口语意图判断"（输出 JSON），false 为"口语稿生成"。
/// * previous_score —— 上次录音得分；有值时末尾追加一行提醒模型改进。
/// * vocab_store —— 本单元词库；为 None 或 0 条时不输出 Vocabulary 段。
pub fn build_speaking_script(
    q: &Question,
    directions: &str,
    target_seconds: f64,
    classify: bool,
    previous_score: Option<f64>,
    vocab_store: Option<&VocabularyStore>,
) -> String {
    // Python: target_seconds = max(1.0, float(target_seconds or 90.0))
    // 布尔或：0.0 / NaN 都为假值 → 90.0；max 对 NaN 返回另一个操作数，故 NaN 同样落到 90.0。
    let target = if target_seconds.is_nan() || target_seconds == 0.0 {
        90.0
    } else {
        target_seconds
    };
    let target = target.max(1.0);
    let words_low = (target * 2.1).trunc() as i64;
    let words_low = words_low.max(12);
    let words_high = ((target * 2.6).trunc() as i64).max(words_low + 10);

    let mut lines: Vec<String> = if classify {
        vec![
            "【口语意图判断】根据题目要求和页面指示，判断学生应朗读/跟读题目材料，还是用英文自主回答。页面有样音本身不能证明需要跟读。"
                .to_owned(),
            format!("【题目要求】{}", chars_head(q.text.trim(), 900)),
        ]
    } else {
        vec![
            "【口语录音题】请按题目要求准备一段可直接朗读的英文内容。".to_owned(),
            format!("【题目要求】{}", chars_head(q.text.trim(), 900)),
        ]
    };

    let directions = directions.trim();
    if !directions.is_empty() && !q.text.contains(directions) {
        lines.push(format!("【题目指示】{}", chars_head(directions, 400)));
    }

    if let Some(store) = vocab_store.filter(|store| !store.is_empty()) {
        lines.push("【本单元 Vocabulary（尽量自然地用上这些表达，不要硬塞）】".to_owned());
        lines.extend(store.prompt_lines(VOCAB_LINE_LIMIT));
    }

    if classify {
        lines.push("【输出要求】".to_owned());
        lines.push(
            r#"只输出严格 JSON。朗读或跟读时输出 {"mode":"read"}。自主回答时输出 {"mode":"answer","script":"英文回答正文"}。无法判断时不要猜，输出 {"mode":"unknown"}。"#
                .to_owned(),
        );
        lines.push(format!(
            "自主回答稿控制在约 {words_low}-{words_high} 词，且不能复述题干。"
        ));
    } else {
        lines.push("【输出要求】".to_owned());
        lines.push(
            "1. 只输出可以直接朗读的英文正文；不要标题、不要 markdown、不要括号说明、不要中文。"
                .to_owned(),
        );
        lines.push(format!(
            "2. 长度约 {words_low}-{words_high} 词，句子短、口语化，适合朗读。"
        ));
        lines.push("3. 紧扣题目要求组织内容，并给出具体理由或例子；不要复述题干。".to_owned());
    }

    if let Some(score) = previous_score {
        lines.push(format!(
            "上次录音得 {} 分。请依据题目要求检查是否误读题干，并改进回答。",
            format_general(score)
        ));
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(text: &str) -> Question {
        Question::new(1, text, unipus_core::model::QuestionType::Record, None)
    }

    #[test]
    fn default_word_range_for_90_seconds() {
        let q = question("Talk about your hobby.");
        let text = build_speaking_script(&q, "", 90.0, false, None, None);
        assert_eq!(
            text,
            concat!(
                "【口语录音题】请按题目要求准备一段可直接朗读的英文内容。\n",
                "【题目要求】Talk about your hobby.\n",
                "【输出要求】\n",
                "1. 只输出可以直接朗读的英文正文；不要标题、不要 markdown、不要括号说明、不要中文。\n",
                "2. 长度约 189-234 词，句子短、口语化，适合朗读。\n",
                "3. 紧扣题目要求组织内容，并给出具体理由或例子；不要复述题干。"
            )
        );
    }

    #[test]
    fn zero_seconds_falls_back_to_90_and_minimum_is_one() {
        let q = question("x");
        assert!(build_speaking_script(&q, "", 0.0, false, None, None).contains("长度约 189-234 词"));
        assert!(build_speaking_script(&q, "", f64::NAN, false, None, None)
            .contains("长度约 189-234 词"));
        // 1 秒：low = max(12, int(2.1)) = 12，high = max(22, int(2.6)) = 22
        assert!(build_speaking_script(&q, "", 0.5, false, None, None).contains("长度约 12-22 词"));
        // 89 秒（speaking_script_target_seconds 的默认目标）：low=int(186.9)=186，high=int(231.4)=231
        assert!(
            build_speaking_script(&q, "", 89.0, false, None, None).contains("长度约 186-231 词")
        );
    }

    #[test]
    fn classify_asks_for_json_only() {
        let q = question("  Describe the picture.  ");
        let text = build_speaking_script(&q, "You will have 60 seconds.", 90.0, true, None, None);
        assert!(text.starts_with(
            "【口语意图判断】根据题目要求和页面指示，判断学生应朗读/跟读题目材料，还是用英文自主回答。页面有样音本身不能证明需要跟读。\n【题目要求】Describe the picture.\n"
        ));
        assert!(text.contains("【题目指示】You will have 60 seconds.\n"));
        assert!(text.contains(
            "【输出要求】\n只输出严格 JSON。朗读或跟读时输出 {\"mode\":\"read\"}。自主回答时输出 {\"mode\":\"answer\",\"script\":\"英文回答正文\"}。无法判断时不要猜，输出 {\"mode\":\"unknown\"}。\n自主回答稿控制在约 189-234 词，且不能复述题干。"
        ));
        assert!(!text.contains("只输出可以直接朗读的英文正文"));
    }

    #[test]
    fn directions_omitted_when_empty_or_inside_question_text() {
        let q = question("Read the passage. Describe your best friend.");
        assert!(!build_speaking_script(&q, "   ", 90.0, false, None, None).contains("【题目指示】"));
        let text = build_speaking_script(
            &q,
            "  Describe your best friend.  ",
            90.0,
            false,
            None,
            None,
        );
        assert!(
            !text.contains("【题目指示】"),
            "指示已出现在题干里时不再重复"
        );
        let long = "x".repeat(500);
        let text = build_speaking_script(&q, &long, 90.0, false, None, None);
        let line = text
            .lines()
            .find(|l| l.starts_with("【题目指示】"))
            .unwrap_or_default();
        assert_eq!(line, format!("【题目指示】{}", "x".repeat(400)));
    }

    #[test]
    fn vocabulary_section_lists_at_most_24_entries() {
        let mut store = VocabularyStore::new();
        for i in 0..30 {
            store.add(&format!("word{i}"), &format!("词{i}"));
        }
        let q = question("x");
        let text = build_speaking_script(&q, "", 90.0, false, None, Some(&store));
        assert!(text.contains(
            "【本单元 Vocabulary（尽量自然地用上这些表达，不要硬塞）】\n     词0 = word0\n"
        ));
        assert!(text.contains("\n     词23 = word23\n"));
        assert!(!text.contains("词24 = word24"));
        assert!(text.ends_with("3. 紧扣题目要求组织内容，并给出具体理由或例子；不要复述题干。"));
        // 空词库不输出该段
        let empty = VocabularyStore::new();
        assert!(
            !build_speaking_script(&q, "", 90.0, false, None, Some(&empty)).contains("Vocabulary")
        );
    }

    #[test]
    fn previous_score_uses_python_general_format() {
        let q = question("x");
        assert!(build_speaking_script(&q, "", 90.0, false, Some(85.0), None)
            .ends_with("\n上次录音得 85 分。请依据题目要求检查是否误读题干，并改进回答。"));
        assert!(build_speaking_script(&q, "", 90.0, true, Some(87.5), None)
            .ends_with("\n上次录音得 87.5 分。请依据题目要求检查是否误读题干，并改进回答。"));
        assert!(!build_speaking_script(&q, "", 90.0, false, None, None).contains("上次录音"));
    }

    #[test]
    fn question_text_is_trimmed_and_capped_at_900_code_points() {
        let q = question(&format!("  {}  ", "汉".repeat(950)));
        let text = build_speaking_script(&q, "", 90.0, false, None, None);
        let second = text.lines().nth(1).unwrap_or_default();
        assert_eq!(second, format!("【题目要求】{}", "汉".repeat(900)));
    }
}
