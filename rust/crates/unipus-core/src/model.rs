//! 题目领域模型（对应 Python `UnipusAI_Helper.py:507-601` 的 `QuestionType` / `Option` / `Question`）。
//!
//! # 与 Python 原版的架构差异
//!
//! 原版把 Selenium 的 `WebElement` 直接挂在 `Question.element` / `Option.element` /
//! `RecordItem.element` 上，题目数据因此和浏览器线程、WebDriver 会话绑死，既不能序列化
//! 也不能脱离浏览器做单元测试。这里改为：
//!
//! * [`Question`] 及其子结构全部是**纯数据**，可克隆、可序列化、可跨线程传递；
//! * 页面元素用不透明的 [`ElementId`] 表示，真正的 `WebElement` 由 `unipus-browser`
//!   的元素表（arena）按 id 查找。
//!
//! Python 里用 `Dict[str, Any]` 描述的 `record_items` / `banked_blanks` / `link_items`
//! 在这里变成强类型结构体；确实无法预知全部键的（`link_items`）保留 `extra` 扩展位。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// 页面元素的不透明句柄。
///
/// 详见模块文档。只保证在同一浏览器会话内有意义。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
pub struct ElementId(pub u64);

impl fmt::Display for ElementId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// 题型（Python `QuestionType`，枚举名必须与原版 `q_type.name` 完全一致，
/// 因为日志、跳过规则与调试输出都按名字比较）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QuestionType {
    SingleChoice,
    MultipleChoice,
    FillIn,
    Text,
    Sorting,
    VocabularyFlashcard,
    BankedCloze,
    VocabularyTest,
    Video,
    Audio,
    DiscussionBoard,
    SelfCheck,
    MyVoiceText,
    DropdownSelect,
    ListeningFillIn,
    ListeningChoice,
    VideoChoice,
    TrueFalse,
    Matching,
    Record,
    OralAloud,
    LinkMatch,
    ParagraphMatch,
}

impl QuestionType {
    /// 全部题型，按 Python `auto()` 递增顺序。
    pub const ALL: [QuestionType; 23] = {
        use QuestionType::*;
        [
            SingleChoice,
            MultipleChoice,
            FillIn,
            Text,
            Sorting,
            VocabularyFlashcard,
            BankedCloze,
            VocabularyTest,
            Video,
            Audio,
            DiscussionBoard,
            SelfCheck,
            MyVoiceText,
            DropdownSelect,
            ListeningFillIn,
            ListeningChoice,
            VideoChoice,
            TrueFalse,
            Matching,
            Record,
            OralAloud,
            LinkMatch,
            ParagraphMatch,
        ]
    };

    /// 与 Python `QuestionType.name` 一致的名字（如 `"SINGLE_CHOICE"`）。
    pub fn name(self) -> &'static str {
        self.to_str()
    }

    pub fn to_str(self) -> &'static str {
        self.into()
    }
}

macro_rules! question_type_names {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        impl From<QuestionType> for &'static str {
            fn from(v: QuestionType) -> &'static str {
                match v { $(QuestionType::$variant => $name),+ }
            }
        }
        impl fmt::Display for QuestionType {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(<Self as Into<&'static str>>::into(*self))
            }
        }
        impl std::str::FromStr for QuestionType {
            type Err = ();
            fn from_str(s: &str) -> std::result::Result<Self, ()> {
                match s { $($name => Ok(QuestionType::$variant),)+ _ => Err(()) }
            }
        }
    };
}

question_type_names! {
    SingleChoice => "SINGLE_CHOICE",
    MultipleChoice => "MULTIPLE_CHOICE",
    FillIn => "FILL_IN",
    Text => "TEXT",
    Sorting => "SORTING",
    VocabularyFlashcard => "VOCABULARY_FLASHCARD",
    BankedCloze => "BANKED_CLOZE",
    VocabularyTest => "VOCABULARY_TEST",
    Video => "VIDEO",
    Audio => "AUDIO",
    DiscussionBoard => "DISCUSSION_BOARD",
    SelfCheck => "SELF_CHECK",
    MyVoiceText => "MY_VOICE_TEXT",
    DropdownSelect => "DROPDOWN_SELECT",
    ListeningFillIn => "LISTENING_FILL_IN",
    ListeningChoice => "LISTENING_CHOICE",
    VideoChoice => "VIDEO_CHOICE",
    TrueFalse => "TRUE_FALSE",
    Matching => "MATCHING",
    Record => "RECORD",
    OralAloud => "ORAL_ALOUD",
    LinkMatch => "LINK_MATCH",
    ParagraphMatch => "PARAGRAPH_MATCH",
}

/// 录音题的作答意图（Python 用字符串 `"read"` / `"answer"` / `"unknown"`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakingIntent {
    /// 朗读 / 跟读给定材料。
    Read,
    /// 自主组织回答。
    Answer,
    /// 材料不明确，由模型自行判断。
    Unknown,
}

impl SpeakingIntent {
    pub fn as_str(self) -> &'static str {
        match self {
            SpeakingIntent::Read => "read",
            SpeakingIntent::Answer => "answer",
            SpeakingIntent::Unknown => "unknown",
        }
    }
}

impl fmt::Display for SpeakingIntent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 选项（Python `Option`，L533-538）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QuestionOption {
    pub letter: String,
    pub text: String,
    pub element: Option<ElementId>,
    #[serde(default)]
    pub is_selected: bool,
}

/// 选词填空的每一个空（Python 为 Dict，观察到的键：context / right_context / hint /
/// input / options / element）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BankedBlank {
    /// 空格左侧上下文。
    #[serde(default)]
    pub context: String,
    /// 空格右侧上下文。
    #[serde(default)]
    pub right_context: String,
    /// 中文提示等。
    #[serde(default)]
    pub hint: String,
    /// 该空允许的候选词（部分题型每空有自己的子词库）。
    #[serde(default)]
    pub options: Vec<String>,
    /// 输入框。
    pub input: Option<ElementId>,
    /// 空格容器。
    pub element: Option<ElementId>,
    /// 空格在所属题目/词库分组中的序号（Python `index`）。
    #[serde(default)]
    pub index: Option<usize>,
    /// 行标题 / 左侧行标签（Matching 的 statement、ListeningFillIn 的 sentence / label）。
    #[serde(default)]
    pub label: String,
    /// 空格左侧的句中片段（ListeningFillIn 的 left_context）。
    #[serde(default)]
    pub left_context: String,
}

/// 录音片段的时间段（配音题）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct VideoCue {
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
}

/// 录音项（Python 为 Dict，观察到的键：index / url / name / duration / lines / text /
/// prompt / timed_start / vocab / role_play / vocab_index / vocab_total / group_type）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RecordItem {
    #[serde(default)]
    pub index: usize,
    /// 音频素材 URL（跟读题）。
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub duration: Option<f64>,
    /// 分句台词。
    #[serde(default)]
    pub lines: Vec<String>,
    /// 需要朗读/作答的文本。
    #[serde(default)]
    pub text: String,
    /// 给模型看的提示。
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub timed_start: bool,
    /// 词汇跟读。
    #[serde(default)]
    pub vocab: bool,
    /// 角色扮演。
    #[serde(default)]
    pub role_play: bool,
    #[serde(default)]
    pub vocab_index: Option<usize>,
    #[serde(default)]
    pub vocab_total: Option<usize>,
    /// 分组类型，如 `"vocabulary_group"` / `"oral_personal_state_group"`。
    #[serde(default)]
    pub group_type: String,
    /// 配音题按片段裁剪录音时对应的时间段（秒）。
    #[serde(default)]
    pub video_cue: Option<VideoCue>,
    /// 录音项在页面上的行号（RECORD_ROW_STATE_JS 按行取状态）。
    #[serde(default)]
    pub row_index: Option<usize>,
    pub element: Option<ElementId>,
}

/// 连线匹配项。Python 侧键集合未完全固定，已知的放强类型字段，其余进 `extra`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LinkItem {
    #[serde(default)]
    pub text: String,
    pub element: Option<ElementId>,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// 题目（Python `Question`，L541-601）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub number: usize,
    /// 题干（拼接后的提示文本）。
    pub text: String,
    pub q_type: QuestionType,
    /// 题容器。
    pub element: Option<ElementId>,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub inputs: Vec<ElementId>,
    /// 词库选项原文。
    #[serde(default)]
    pub banked_options: Vec<String>,
    #[serde(default)]
    pub banked_blanks: Vec<BankedBlank>,
    #[serde(default)]
    pub directions: String,
    /// 分组题所属的组容器。
    pub group: Option<ElementId>,
    #[serde(default)]
    pub needs_upload: bool,
    #[serde(default)]
    pub blank_count: usize,
    #[serde(default)]
    pub record_items: Vec<RecordItem>,
    #[serde(default)]
    pub link_items: Vec<LinkItem>,
    #[serde(default)]
    pub is_evaluation: bool,
    #[serde(default)]
    pub question_id: String,
    #[serde(default)]
    pub group_key: String,
    pub speaking_intent: Option<SpeakingIntent>,
    /// 录音时长上限（秒）。
    pub recording_limit_seconds: Option<f64>,
}

impl Question {
    /// 最小构造：其余字段按 Python 默认值。
    pub fn new(
        number: usize,
        text: impl Into<String>,
        q_type: QuestionType,
        element: Option<ElementId>,
    ) -> Self {
        Self {
            number,
            text: text.into(),
            q_type,
            element,
            options: Vec::new(),
            inputs: Vec::new(),
            banked_options: Vec::new(),
            banked_blanks: Vec::new(),
            directions: String::new(),
            group: None,
            needs_upload: false,
            blank_count: 0,
            record_items: Vec::new(),
            link_items: Vec::new(),
            is_evaluation: false,
            question_id: String::new(),
            group_key: String::new(),
            speaking_intent: None,
            recording_limit_seconds: None,
        }
    }

    /// 需要作答的空位数：`blank_count` 为 0 时取输入框数（Python L563-565）。
    pub fn answer_count(&self) -> usize {
        if self.blank_count != 0 {
            self.blank_count
        } else {
            self.inputs.len()
        }
    }

    /// 是否为需要交互的页面（Python `is_interactive`，L567-575）。
    ///
    /// 媒体 / 闪卡 / 讨论 / 录音 / 自检类页面本身即视为可交互；其他题型取决于是否有选项、
    /// 输入框或选词空位。
    pub fn is_interactive(&self) -> bool {
        use QuestionType::*;
        if matches!(
            self.q_type,
            Video | Audio | VocabularyFlashcard | DiscussionBoard | Record | OralAloud | SelfCheck
        ) {
            return true;
        }
        !(self.options.is_empty() && self.inputs.is_empty() && self.banked_blanks.is_empty())
    }

    /// 词库中“短语”占比是否超过 30%（Python `is_phrase_mode`，L577-582）。
    ///
    /// 短语 = 去首尾空白后含空格、或长度超过 15 个字符的词库项。
    pub fn is_phrase_mode(&self) -> bool {
        if self.banked_options.is_empty() {
            return false;
        }
        let phrase_count = self
            .banked_options
            .iter()
            .filter(|w| {
                let t = w.trim();
                t.contains(' ') || t.chars().count() > 15
            })
            .count();
        (phrase_count as f64) / (self.banked_options.len() as f64) > 0.3
    }

    /// 是否需要模型生成口语稿（Python `needs_speech_script`，L584-592）。
    ///
    /// 意图为自主作答或未知时需要；否则若所有录音项都既无素材 URL 也无文本，也需要。
    pub fn needs_speech_script(&self) -> bool {
        if matches!(
            self.speaking_intent,
            Some(SpeakingIntent::Answer | SpeakingIntent::Unknown)
        ) {
            return true;
        }
        if self.record_items.is_empty() {
            return false;
        }
        self.record_items
            .iter()
            .any(|item| item.url.trim().is_empty() && item.text.trim().is_empty())
    }

    /// 录音是否由页面自行开始/结束（Python `is_self_submitting_record`，L594-601）。
    ///
    /// 朗读题恒为真；录音题仅当首项为词汇跟读或角色扮演时为真。
    pub fn is_self_submitting_record(&self) -> bool {
        match self.q_type {
            QuestionType::OralAloud => true,
            QuestionType::Record => self
                .record_items
                .first()
                .map(|it| it.vocab || it.role_play)
                .unwrap_or(false),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(t: QuestionType) -> Question {
        Question::new(1, "stem", t, None)
    }

    #[test]
    fn type_names_match_python() {
        assert_eq!(QuestionType::SingleChoice.name(), "SINGLE_CHOICE");
        assert_eq!(QuestionType::MyVoiceText.name(), "MY_VOICE_TEXT");
        assert_eq!(QuestionType::ListeningFillIn.name(), "LISTENING_FILL_IN");
        assert_eq!(QuestionType::ALL.len(), 23);
        assert_eq!(QuestionType::ALL[0], QuestionType::SingleChoice);
        assert_eq!(QuestionType::ALL[22], QuestionType::ParagraphMatch);
        for t in QuestionType::ALL {
            assert_eq!(t.name().parse::<QuestionType>().unwrap(), t);
        }
    }

    #[test]
    fn answer_count_falls_back_to_inputs() {
        let mut question = q(QuestionType::FillIn);
        question.inputs = vec![ElementId(1), ElementId(2)];
        assert_eq!(question.answer_count(), 2);
        question.blank_count = 5;
        assert_eq!(question.answer_count(), 5);
    }

    #[test]
    fn interactive_rules() {
        assert!(q(QuestionType::Video).is_interactive());
        assert!(!q(QuestionType::SingleChoice).is_interactive());
        let mut question = q(QuestionType::SingleChoice);
        question.options.push(QuestionOption::default());
        assert!(question.is_interactive());
    }

    #[test]
    fn phrase_mode_threshold() {
        let mut question = q(QuestionType::BankedCloze);
        question.banked_options = vec!["a".into(), "b".into(), "c".into(), "hello world".into()];
        // 1/4 = 0.25 不超过 0.3
        assert!(!question.is_phrase_mode());
        question.banked_options.push("x y".into());
        // 2/5 = 0.4 超过
        assert!(question.is_phrase_mode());
    }

    #[test]
    fn speech_script_rules() {
        let mut question = q(QuestionType::Record);
        assert!(!question.needs_speech_script());
        question.speaking_intent = Some(SpeakingIntent::Answer);
        assert!(question.needs_speech_script());
        question.speaking_intent = Some(SpeakingIntent::Read);
        question.record_items.push(RecordItem::default());
        assert!(question.needs_speech_script());
        question.record_items[0].url = "https://x/a.mp3".into();
        assert!(!question.needs_speech_script());
    }

    #[test]
    fn self_submitting_record_rules() {
        assert!(q(QuestionType::OralAloud).is_self_submitting_record());
        let mut question = q(QuestionType::Record);
        assert!(!question.is_self_submitting_record());
        question.record_items.push(RecordItem {
            role_play: true,
            ..Default::default()
        });
        assert!(question.is_self_submitting_record());
    }
}
