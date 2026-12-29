//! # unipus-core
//!
//! UnipusAI Helper 的纯逻辑核心：不依赖浏览器、网络或 GUI。
//!
//! 模块划分（对应原 Python 单文件 `UnipusAI_Helper.py` 中的对应区块）：
//!
//! | 模块 | 职责 | Python 原位置 |
//! |------|------|---------------|
//! | [`config`] | 用户配置加载/校验/保存 | `Config` (L378), `unipus_helper/settings.py` |
//! | [`model`] | 题目/选项/题型领域模型 | `Question`, `Option`, `QuestionType` (L507–620) |
//! | [`text`] | 文本归一化、相似度、CJK 提示 | L796–929 |
//! | [`vocab`] | 生词本持久化 | `VocabularyStore` (L841) |
//! | [`speaking`] | 口语录音时长/意图解析 | L620–727 |
//! | [`record_skip`] | 跟读和录音题跳过策略 | `unipus_helper/record_skip.py` |
//! | [`crypto`] | 官方答案接口加解密 | `unipus_helper/android_crypto.py` |
//! | [`error`] | 统一错误类型 | 分散 |

pub mod config;
pub mod crypto;
pub mod error;
pub mod model;
pub mod record_skip;
pub mod speaking;
pub mod text;
pub mod vocab;

pub use config::{AccuracyRange, AuthToken, Config};
pub use error::{Error, ErrorKind, Result};
pub use model::{
    BankedBlank, ElementId, LinkItem, Question, QuestionOption, QuestionType, RecordItem,
    SpeakingIntent, VideoCue,
};
