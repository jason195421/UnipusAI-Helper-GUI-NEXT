//! 录音题跳过策略（对应 Python `unipus_helper/record_skip.py`）。

use crate::config::SkipRecordMode;
use crate::model::{Question, QuestionType};

/// 判断题目是否为录音或朗读题。
pub fn is_record_question(question: &Question) -> bool {
    matches!(
        question.q_type,
        QuestionType::Record | QuestionType::OralAloud
    )
}

/// 判断录音题是否属于跟读或朗读，不包括需要模型生成口语稿的自由回答。
pub fn is_follow_aloud_question(question: &Question) -> bool {
    match question.q_type {
        QuestionType::OralAloud => return true,
        QuestionType::Record => {}
        _ => return false,
    }

    let Some(first) = question.record_items.first() else {
        return false;
    };
    if first.vocab || first.role_play {
        return true;
    }
    match first.group_type.trim() {
        "vocabulary_group" => return true,
        "oral_personal_state_group" => {
            return question
                .record_items
                .iter()
                .any(|item| !item.url.trim().is_empty());
        }
        _ => {}
    }
    if question.needs_speech_script() {
        return false;
    }
    !question
        .record_items
        .iter()
        .any(|item| item.url.trim().is_empty() && item.text.trim().is_empty())
}

/// 按设置判断是否跳过当前录音题。
pub fn should_skip_record_question(question: &Question, mode: SkipRecordMode) -> bool {
    match mode {
        SkipRecordMode::Off => false,
        SkipRecordMode::All => is_record_question(question),
        SkipRecordMode::FollowAloud => is_follow_aloud_question(question),
    }
}

/// 快速判断新版 ipublish 题组是否应跳过。
///
/// `None` 表示仅凭题组类型无法确定，调用方应继续解析题目后逐题判断。
pub fn should_skip_publish_group_fast(group_type: &str, mode: SkipRecordMode) -> Option<bool> {
    match mode {
        SkipRecordMode::Off => Some(false),
        SkipRecordMode::All => Some(true),
        SkipRecordMode::FollowAloud => {
            Some(group_type.trim() == "vocabulary_group").filter(|skip| *skip)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RecordItem, SpeakingIntent};

    fn record(items: Vec<RecordItem>, intent: Option<SpeakingIntent>) -> Question {
        let mut question = Question::new(1, "录音题", QuestionType::Record, None);
        question.record_items = items;
        question.speaking_intent = intent;
        question
    }

    #[test]
    fn recognizes_only_recording_question_types() {
        let record = record(Vec::new(), None);
        let read_aloud = Question::new(2, "朗读", QuestionType::OralAloud, None);
        let choice = Question::new(3, "选择", QuestionType::SingleChoice, None);
        assert!(is_record_question(&record));
        assert!(is_record_question(&read_aloud));
        assert!(!is_record_question(&choice));
        assert!(!should_skip_record_question(&choice, SkipRecordMode::All));
    }

    #[test]
    fn follow_aloud_mode_skips_oral_aloud_and_vocab_or_role_play_records() {
        let oral_aloud = Question::new(1, "朗读", QuestionType::OralAloud, None);
        let vocab = record(
            vec![RecordItem {
                vocab: true,
                ..RecordItem::default()
            }],
            None,
        );
        let role_play = record(
            vec![RecordItem {
                role_play: true,
                ..RecordItem::default()
            }],
            None,
        );
        assert!(should_skip_record_question(
            &oral_aloud,
            SkipRecordMode::FollowAloud
        ));
        assert!(should_skip_record_question(
            &vocab,
            SkipRecordMode::FollowAloud
        ));
        assert!(should_skip_record_question(
            &role_play,
            SkipRecordMode::FollowAloud
        ));
    }

    #[test]
    fn personal_state_record_uses_any_audio_url_as_follow_aloud_evidence() {
        let question = record(
            vec![
                RecordItem {
                    group_type: "oral_personal_state_group".to_owned(),
                    text: "Say something about yourself".to_owned(),
                    ..RecordItem::default()
                },
                RecordItem {
                    url: "https://cdn.example/audio.mp3".to_owned(),
                    ..RecordItem::default()
                },
            ],
            Some(SpeakingIntent::Answer),
        );
        assert!(is_follow_aloud_question(&question));
    }

    #[test]
    fn free_response_requires_speech_script_and_is_not_skipped_in_follow_aloud_mode() {
        let question = record(
            vec![RecordItem {
                text: "Tell me about your plans".to_owned(),
                ..RecordItem::default()
            }],
            Some(SpeakingIntent::Answer),
        );
        assert!(question.needs_speech_script());
        assert!(!is_follow_aloud_question(&question));
        assert!(!should_skip_record_question(
            &question,
            SkipRecordMode::FollowAloud
        ));
        assert!(should_skip_record_question(&question, SkipRecordMode::All));
    }

    #[test]
    fn follow_aloud_fallback_requires_every_item_to_have_audio_or_text() {
        let guided = record(
            vec![RecordItem {
                text: "Read this sentence".to_owned(),
                ..RecordItem::default()
            }],
            None,
        );
        let needs_script = record(vec![RecordItem::default()], Some(SpeakingIntent::Unknown));
        assert!(is_follow_aloud_question(&guided));
        assert!(!is_follow_aloud_question(&needs_script));
        assert!(!is_follow_aloud_question(&record(Vec::new(), None)));
    }

    #[test]
    fn fast_publish_group_rule_is_conservative() {
        assert_eq!(
            should_skip_publish_group_fast("vocabulary_group", SkipRecordMode::FollowAloud),
            Some(true)
        );
        assert_eq!(
            should_skip_publish_group_fast(
                "oral_personal_state_group",
                SkipRecordMode::FollowAloud
            ),
            None
        );
        assert_eq!(
            should_skip_publish_group_fast("vocabulary_group", SkipRecordMode::Off),
            Some(false)
        );
        assert_eq!(
            should_skip_publish_group_fast("unknown", SkipRecordMode::All),
            Some(true)
        );
    }
}
