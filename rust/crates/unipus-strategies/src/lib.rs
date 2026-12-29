//! 题型解析、答案执行与内容处理策略。
//!
//! - `parser`：QuestionParser 与 23 个解析策略（DOM → `Question`）；
//! - `executor`：AnswerExecutor（`Question` + 模型答案 → 页面作答）；
//! - `publish`：新版 ipublish 播放器链路；
//! - `handlers`：内容处理器（讨论板 / 音频 / 自评 / 视频 / 闪卡）；
//! - `webdriver`：元素级工具；`tts`：语音合成抽象；`stop`：停止令牌。

pub mod executor;
pub mod handlers;
pub mod parser;
pub mod publish;
pub mod stop;
pub mod tts;
pub mod webdriver;

pub use stop::StopToken;
pub use tts::{NoSpeech, SpeechSynthesizer};
pub use webdriver::Helper;
