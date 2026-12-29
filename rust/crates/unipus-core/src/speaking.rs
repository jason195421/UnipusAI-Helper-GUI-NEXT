//! 口语 / 录音题的文本判定（对应 `UnipusAI_Helper.py:604-802`）。
//!
//! 这里的函数全部只依赖字符串输入，不碰浏览器，便于单测。

use std::sync::OnceLock;

use regex::Regex;

use crate::model::SpeakingIntent;

// ---------------------------------------------------------------------------
// 作答意图
// ---------------------------------------------------------------------------

/// 根据题目指令判断是“跟读”还是“自主回答”（`infer_speaking_intent`）。
///
/// 两类特征同时出现时返回 `Unknown`，交给模型自行决定；都没有则返回 `None`。
pub fn infer_speaking_intent(directions: &str) -> Option<SpeakingIntent> {
    static WS: OnceLock<Regex> = OnceLock::new();
    static READ: OnceLock<Regex> = OnceLock::new();
    static ANSWER: OnceLock<Regex> = OnceLock::new();
    let ws = WS.get_or_init(|| Regex::new(r"\s+").unwrap());
    let read = READ.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:listen\s+(?:and|then)\s+repeat|(?:repeat|read)\s+after|repeat\s+the|read(?:\s+[^.!?]{1,60})?\s+aloud|imitate|shadow\s+the|practice\s+(?:the\s+)?pronunciation)\b|跟读|朗读|模仿发音",
        )
        .unwrap()
    });
    let answer = ANSWER.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:answer\s+(?:the\s+|these\s+|each\s+|following\s+)*(?:questions?|prompts?)|respond\s+to|talk\s+(?:about|on)|(?:express|give|share)\s+your\s+(?:opinions?|views?|ideas?|experiences?|thoughts?)|retell|describe\s+(?:a|an|the|your|this)|introduce\s+yourself|in\s+your\s+own\s+words)\b|回答问题|用自己的话|谈谈|复述|看图说话|表达观点",
        )
        .unwrap()
    });

    let text = ws.replace_all(directions.trim(), " ").trim().to_owned();
    if text.is_empty() {
        return None;
    }
    match (read.is_match(&text), answer.is_match(&text)) {
        (true, true) => Some(SpeakingIntent::Unknown),
        (false, true) => Some(SpeakingIntent::Answer),
        (true, false) => Some(SpeakingIntent::Read),
        (false, false) => None,
    }
}

// ---------------------------------------------------------------------------
// 录音时长
// ---------------------------------------------------------------------------

const AMOUNT: &str = r"(one|two|three|\d+(?:\.\d+)?)";
const UNIT: &str = r"(minutes?|mins?|seconds?|secs?|分钟|分|秒)";

fn amount_value(raw: &str) -> Option<f64> {
    match raw.to_ascii_lowercase().as_str() {
        "one" => Some(1.0),
        "two" => Some(2.0),
        "three" => Some(3.0),
        other => other.parse::<f64>().ok(),
    }
}

/// 换算成秒：分钟类单位 × 60，秒类单位 × 1。
fn to_seconds(amount: &str, unit: &str) -> Option<f64> {
    let value = amount_value(amount)?;
    let unit = unit.to_lowercase();
    let factor = if unit.starts_with('m') || unit.starts_with('分') {
        60.0
    } else {
        1.0
    };
    Some(value * factor)
}

/// 从录音计时器文本或题目指令中解析录音时长上限（秒）。
///
/// 先看计时器文本里的 `mm:ss`，再在指令中找 “within 2 minutes / 不超过 90 秒 / 2 minutes to speak”。
pub fn parse_recording_limit_seconds(directions: &str, timer_text: &str) -> Option<f64> {
    static LABELED: OnceLock<Regex> = OnceLock::new();
    static BARE: OnceLock<Regex> = OnceLock::new();
    static MAIN: OnceLock<Regex> = OnceLock::new();
    static FALLBACK: OnceLock<Regex> = OnceLock::new();

    let labeled = LABELED.get_or_init(|| {
        Regex::new(r"(?:录音时长|作答时长)\s*[:：]?\s*(\d{1,2}):([0-5]\d)").unwrap()
    });
    let bare = BARE.get_or_init(|| Regex::new(r"^\s*(\d{1,2}):([0-5]\d)\s*$").unwrap());
    let parse_mmss = |caps: regex::Captures<'_>| -> Option<f64> {
        let m: f64 = caps.get(1)?.as_str().parse().ok()?;
        let s: f64 = caps.get(2)?.as_str().parse().ok()?;
        let total = m * 60.0 + s;
        (total > 0.0).then_some(total)
    };

    for line in timer_text.lines() {
        if let Some(caps) = labeled.captures(line) {
            if let Some(sec) = parse_mmss(caps) {
                return Some(sec);
            }
        }
        if let Some(caps) = bare.captures(line) {
            if let Some(sec) = parse_mmss(caps) {
                return Some(sec);
            }
        }
    }

    let main = MAIN.get_or_init(|| {
        Regex::new(&format!(
            r"(?i)(?:no more than|up to|within|at most|limited to|(?:speak|talk|record) for|不超过|至多|最多|限时|录音时长|作答时长)\s*[:：]?\s*{AMOUNT}\s*{UNIT}(?:内|以内)?"
        ))
        .unwrap()
    });
    let fallback = FALLBACK.get_or_init(|| {
        Regex::new(&format!(
            r"(?i)\b{AMOUNT}\s*(minutes?|mins?|seconds?|secs?)\s+to\s+(?:speak|talk|record)\b"
        ))
        .unwrap()
    });

    if let Some(c) = main.captures(directions) {
        if let Some(sec) = to_seconds(&c[1], &c[2]) {
            return Some(sec);
        }
    }
    if let Some(c) = fallback.captures(directions) {
        if let Some(sec) = to_seconds(&c[1], &c[2]) {
            return Some(sec);
        }
    }
    None
}

/// 口语稿的目标时长（`speaking_script_target_seconds`）：不超过限制的 85%，且至少留 3 秒余量。
pub fn speaking_script_target_seconds(limit: Option<f64>, target: f64) -> f64 {
    match limit {
        None => target,
        Some(limit) if limit <= 0.0 => target,
        Some(limit) => target.min(limit * 0.85).min(limit - 3.0).max(1.0),
    }
}

// ---------------------------------------------------------------------------
// 模型口语决策
// ---------------------------------------------------------------------------

/// 模型对口语题的决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeakingDecision {
    /// 直接朗读页面给的材料。
    Read,
    /// 自主作答，附带口语稿。
    Answer(String),
}

fn strip_code_fence(s: &str) -> String {
    static FENCE: OnceLock<Regex> = OnceLock::new();
    let re = FENCE.get_or_init(|| Regex::new(r"(?i)^\`\`\`(?:json)?\s*|\s*\`\`\`$").unwrap());
    re.replace_all(s, "").trim().to_owned()
}

/// 解析模型返回的 `{"mode":"read"}` / `{"mode":"answer","script":"..."}`（`parse_speaking_decision`）。
///
/// 返回 `None` 表示模型没有给出可用的决策（格式不对、模式未知、口语稿为空或只是复述题干）。
pub fn parse_speaking_decision(raw: &str, stem: &str) -> Option<SpeakingDecision> {
    static OBJ: OnceLock<Regex> = OnceLock::new();
    static LABEL: OnceLock<Regex> = OnceLock::new();
    static MARKUP: OnceLock<Regex> = OnceLock::new();
    static WS: OnceLock<Regex> = OnceLock::new();
    static WORDS: OnceLock<Regex> = OnceLock::new();
    static NON_LETTER: OnceLock<Regex> = OnceLock::new();

    let value = strip_code_fence(raw.trim());
    let parsed: serde_json::Value = match serde_json::from_str(&value) {
        Ok(v) => v,
        Err(_) => {
            let obj = OBJ.get_or_init(|| Regex::new(r#"\{\s*"mode"\s*:[\s\S]*?\}"#).unwrap());
            let found = obj.find(&value)?;
            serde_json::from_str(found.as_str()).ok()?
        }
    };
    let obj = parsed.as_object()?;
    match obj.get("mode").and_then(|m| m.as_str())? {
        "read" => return Some(SpeakingDecision::Read),
        "answer" => {}
        _ => return None,
    }
    let script = obj.get("script").and_then(|s| s.as_str())?;

    let label = LABEL
        .get_or_init(|| Regex::new(r"(?i)^(?:口语稿|参考答案|Answer|Script)\s*[:：]\s*").unwrap());
    let markup = MARKUP.get_or_init(|| Regex::new(r"[*_\`#>]+").unwrap());
    let ws = WS.get_or_init(|| Regex::new(r"\s+").unwrap());
    let words = WORDS.get_or_init(|| Regex::new(r"[A-Za-z]{2}").unwrap());
    let non_letter = NON_LETTER.get_or_init(|| Regex::new(r"[^a-z]").unwrap());

    let script = strip_code_fence(script);
    let script = label.replace(&script, "");
    let script = markup.replace_all(&script, " ");
    let script = ws.replace_all(&script, " ").trim().to_owned();

    let letters = |t: &str| non_letter.replace_all(&t.to_lowercase(), "").into_owned();
    if script.is_empty() || !words.is_match(&script) || letters(&script) == letters(stem) {
        return None;
    }
    Some(SpeakingDecision::Answer(script))
}

// ---------------------------------------------------------------------------
// 短语变形填空与前缀提示
// ---------------------------------------------------------------------------

/// 判定为“短语变形填空”时追加到提示词中的说明（`EXPRESSION_BANK_HINTS`，原文）。
pub const EXPRESSION_BANK_HINTS: &[&str] = &[
    "【短语变形填空】请输出按句子语法变形后的完整表达，不要照抄词库原形。",
    "1. 不规则动词整体变化：dig up→dug up、take up→took up、come to the rescue→came to the rescue。",
    "2. 空格若缺助动词或 be 动词，要一并写进空里：will get away from、are equipped with（be 随主语变位）。",
    "3. take ... for granted 的 ... 要换成句子需要的宾语；put one's feet up 的 one's 要按主语换成 their / his / her。",
    "4. 词库里每个表达恰好用一次：不要重复、不要漏用；先通读全部句子做全局分配，再逐空给答案。",
    "5. 每个空可以包含多个单词，答案里不要带括号注释、词形解释或其它说明。",
    "6. 只有空位在句首时首字母才大写：At the heart of / Early on / In the course of；句中一律保持小写：distinguish / come up with / wrestled with / rather than / refrain from。平台大小写也计分。",
];

/// 是否为短语变形填空题（`is_expression_bank_question`）。
pub fn is_expression_bank_question(directions: &str, text: &str) -> bool {
    static BANK: OnceLock<Regex> = OnceLock::new();
    static FORM: OnceLock<Regex> = OnceLock::new();
    static ONCE: OnceLock<Regex> = OnceLock::new();
    let bank = BANK.get_or_init(|| {
        Regex::new(
            r"(?i)expressions?\s+given\s+below|fill\s+in\s+the\s+blanks\s+with\s+the\s+expressions",
        )
        .unwrap()
    });
    let form = FORM.get_or_init(|| Regex::new(r"(?i)change\s+the\s+form").unwrap());
    let once = ONCE.get_or_init(|| {
        Regex::new(r"(?i)each\s+expression|expressions?\s+can\s+be\s+used").unwrap()
    });
    let combined = format!("{directions}\n{text}");
    bank.is_match(&combined) || (form.is_match(&combined) && once.is_match(&combined))
}

/// 判断空位前的提示是否是一个“给定词”（`looks_like_given_prefix`）。
///
/// 长度 ≤ 5、不是停用词、形如 `Ab-cd` 的英文单词。
pub fn looks_like_given_prefix(hint: &str) -> bool {
    static WORD: OnceLock<Regex> = OnceLock::new();
    static STOP: OnceLock<std::collections::HashSet<&'static str>> = OnceLock::new();
    let text = hint.trim();
    if text.is_empty() || text.chars().count() > 5 {
        return false;
    }
    let lower = text.to_lowercase();
    let stop = STOP.get_or_init(|| {
        [
            "a", "an", "the", "and", "or", "of", "to", "in", "on", "at", "for", "with", "by", "as",
            "is", "are", "was", "were", "be", "been", "being", "that", "this", "these", "those",
            "it", "its", "their", "his", "her", "our", "your", "my", "from", "into", "about",
            "than", "then", "so", "but", "if", "when", "while", "can", "will", "would", "should",
            "could", "may", "might", "must", "have", "has", "had", "do", "does", "did", "not",
            "no", "more", "most", "very", "also", "such", "which", "who", "whom", "whose", "there",
            "here", "we", "you", "they", "he", "she", "i", "per", "all", "any", "some", "each",
            "every", "both", "other", "same", "own",
        ]
        .into_iter()
        .collect()
    });
    if stop.contains(lower.as_str()) {
        return false;
    }
    WORD.get_or_init(|| Regex::new(r"^[A-Za-z][A-Za-z'\-]*$").unwrap())
        .is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intent_classification() {
        assert_eq!(
            infer_speaking_intent("Listen and repeat."),
            Some(SpeakingIntent::Read)
        );
        assert_eq!(
            infer_speaking_intent("请朗读下面的短文"),
            Some(SpeakingIntent::Read)
        );
        assert_eq!(
            infer_speaking_intent("Talk about your family."),
            Some(SpeakingIntent::Answer)
        );
        assert_eq!(
            infer_speaking_intent("用自己的话回答问题"),
            Some(SpeakingIntent::Answer)
        );
        assert_eq!(
            infer_speaking_intent("Read  aloud then answer the questions."),
            Some(SpeakingIntent::Unknown)
        );
        assert_eq!(infer_speaking_intent("   "), None);
        assert_eq!(infer_speaking_intent("Choose the best answer."), None);
    }

    #[test]
    fn recording_limit_from_timer_text() {
        assert_eq!(
            parse_recording_limit_seconds("", "录音时长 01:30"),
            Some(90.0)
        );
        assert_eq!(
            parse_recording_limit_seconds("", "作答时长：00:45"),
            Some(45.0)
        );
        assert_eq!(
            parse_recording_limit_seconds("", "\n  2:05 \n"),
            Some(125.0)
        );
        assert_eq!(parse_recording_limit_seconds("", "00:00"), None);
    }

    #[test]
    fn recording_limit_from_directions() {
        assert_eq!(
            parse_recording_limit_seconds("You will have no more than 2 minutes.", ""),
            Some(120.0)
        );
        assert_eq!(
            parse_recording_limit_seconds("Talk for 90 seconds.", ""),
            Some(90.0)
        );
        assert_eq!(
            parse_recording_limit_seconds("录音时间不超过 3 分钟", ""),
            Some(180.0)
        );
        assert_eq!(
            parse_recording_limit_seconds("录音时间不超过三分钟", ""),
            None,
            "中文数字不在 amount 正则内"
        );
        assert_eq!(
            parse_recording_limit_seconds("录音时间不超过 1.5 分钟以内", ""),
            Some(90.0)
        );
        assert_eq!(
            parse_recording_limit_seconds("You have 2 minutes to speak.", ""),
            Some(120.0)
        );
        assert_eq!(
            parse_recording_limit_seconds("Speak for one minute.", ""),
            Some(60.0)
        );
        assert_eq!(parse_recording_limit_seconds("No limit here", ""), None);
    }

    #[test]
    fn script_target_seconds() {
        assert_eq!(speaking_script_target_seconds(None, 89.0), 89.0);
        assert_eq!(speaking_script_target_seconds(Some(0.0), 89.0), 89.0);
        assert_eq!(speaking_script_target_seconds(Some(60.0), 89.0), 51.0);
        assert_eq!(speaking_script_target_seconds(Some(10.0), 89.0), 7.0);
        assert_eq!(speaking_script_target_seconds(Some(2.0), 89.0), 1.0);
    }

    #[test]
    fn speaking_decision_parsing() {
        assert_eq!(
            parse_speaking_decision(r#"{"mode":"read"}"#, ""),
            Some(SpeakingDecision::Read)
        );
        let fenced = concat!(
            "```json\n",
            r#"{"mode":"answer","script":"**My** \"hobby\" is reading."}"#,
            "\n```"
        );
        assert_eq!(
            parse_speaking_decision(fenced, ""),
            Some(SpeakingDecision::Answer(r#"My "hobby" is reading."#.into()))
        );
        // 只复述题干 → 无效
        assert_eq!(
            parse_speaking_decision(
                r#"{"mode":"answer","script":"Read after me"}"#,
                "Read after me"
            ),
            None
        );
        // 没有英文单词 → 无效
        assert_eq!(
            parse_speaking_decision(r#"{"mode":"answer","script":"123 !"}"#, ""),
            None
        );
        assert_eq!(parse_speaking_decision(r#"{"mode":"unknown"}"#, ""), None);
        assert_eq!(parse_speaking_decision("not json at all", ""), None);
        // 从杂乱文本中提取对象
        assert_eq!(
            parse_speaking_decision(
                r#"Sure! {"mode":"answer","script":"I enjoy hiking with friends."}"#,
                ""
            ),
            Some(SpeakingDecision::Answer(
                "I enjoy hiking with friends.".into()
            ))
        );
    }

    #[test]
    fn expression_bank_and_prefix() {
        assert!(is_expression_bank_question(
            "Fill in the blanks with the expressions given below.",
            ""
        ));
        assert!(is_expression_bank_question(
            "Change the form.",
            "Each expression can be used once."
        ));
        assert!(!is_expression_bank_question("Complete the sentences.", ""));
        assert_eq!(EXPRESSION_BANK_HINTS.len(), 7);

        assert!(looks_like_given_prefix(" put"));
        assert!(looks_like_given_prefix("O'Ne"), "允许撇号和连字符");
        assert!(!looks_like_given_prefix("O'Neil"), "超过 5 字符");
        assert!(!looks_like_given_prefix("the"));
        assert!(!looks_like_given_prefix("running"));
        assert!(!looks_like_given_prefix("put on"));
        assert!(!looks_like_given_prefix(""));
    }
}
