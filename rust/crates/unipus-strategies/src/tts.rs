//! 语音合成抽象。录音题需要把口语稿合成为音频后注入页面，具体引擎（edge / sapi）由上层注入。

/// 语音合成器。
pub trait SpeechSynthesizer: Send + Sync {
    /// 引擎是否可用（不可用时录音题直接跳过）。
    fn enabled(&self) -> bool;
    /// 合成音频；`max_seconds` 为时长上限，返回 (格式, 字节)。
    fn synthesize(&self, text: &str, max_seconds: f64) -> Result<(String, Vec<u8>), String>;
    /// 最近一次失败的描述。
    fn last_error(&self) -> Option<String>;
}

/// 永远不可用的合成器（未配置时的占位）。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoSpeech;

impl SpeechSynthesizer for NoSpeech {
    fn enabled(&self) -> bool {
        false
    }
    fn synthesize(&self, _text: &str, _max_seconds: f64) -> Result<(String, Vec<u8>), String> {
        Err("语音合成未配置".to_owned())
    }
    fn last_error(&self) -> Option<String> {
        None
    }
}
