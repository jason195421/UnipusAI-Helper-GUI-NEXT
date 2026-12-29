//! 面向各题型的提示词模板与模型回复 JSON 解析。
//!
//! - [builder]：PromptBuilder，把一组题目拼成发给模型的提示词（Python 5286-5859 的逐字复刻）；
//! - [instructions]：各题型的作答格式说明；
//! - [speaking_script]：口语题朗读 / 范文脚本提示词；
//! - [vocabulary_block]：词汇提示块；
//! - [pytext]：模拟 Python 字符串处理的少量工具函数。

pub mod builder;
pub mod instructions;
pub mod pytext;
pub mod speaking_script;
pub mod vocabulary_block;

pub use builder::{PromptBuilder, TypeCounts};
pub use instructions::{banked_cloze_hints, format_instructions, vocabulary_test_hints};
pub use speaking_script::build_speaking_script;
pub use vocabulary_block::{needs_vocabulary, vocabulary_block};
