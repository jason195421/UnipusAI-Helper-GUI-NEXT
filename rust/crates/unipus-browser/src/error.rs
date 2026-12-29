//! 驱动层错误。
//!
//! 原项目靠匹配异常字符串（"no such window"、"timeout"）决定是否中止；
//! 这里用枚举区分，业务层按类别处理。

use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("浏览器连接已断开")]
    Disconnected,

    #[error("脚本执行失败: {0}")]
    Script(String),

    #[error("脚本执行超时（{0:?}）")]
    Timeout(Duration),

    #[error("元素未找到: {0}")]
    NotFound(String),

    #[error("元素已失效（页面或 frame 已切换）")]
    Stale,

    #[error("当前没有打开的对话框")]
    NoAlert,

    #[error("CDP {method} 失败: {message}")]
    Cdp { method: String, message: String },

    #[error("浏览器进程错误: {0}")]
    Process(String),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),

    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, DriverError>;

/// 致命性分类（对应原项目 _is_fatal_driver_error / _is_window_closed_error / _is_driver_timeout_error）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// 可重试（脚本异常、元素未找到等）。
    Retryable,
    /// 窗口被用户关闭。
    WindowClosed,
    /// 驱动超时（页面加载 / 脚本）。
    TimedOut,
    /// 驱动崩溃 / 连接丢失，需要重启浏览器。
    Fatal,
}

impl DriverError {
    pub fn other(message: impl Into<String>) -> Self {
        DriverError::Other(message.into())
    }

    pub fn script(message: impl Into<String>) -> Self {
        DriverError::Script(message.into())
    }

    pub fn cdp(method: impl Into<String>, message: impl Into<String>) -> Self {
        DriverError::Cdp {
            method: method.into(),
            message: message.into(),
        }
    }

    /// 粗分类：结构化错误直接归类；脚本错误里含关键字的按原项目规则归类。
    pub fn kind(&self) -> FailureKind {
        match self {
            DriverError::Disconnected => FailureKind::Fatal,
            DriverError::Timeout(_) => FailureKind::TimedOut,
            DriverError::Process(_) | DriverError::Io(_) => FailureKind::Fatal,
            DriverError::Script(msg) | DriverError::Other(msg) => classify_message(msg),
            DriverError::NotFound(_) | DriverError::Stale | DriverError::NoAlert => {
                FailureKind::Retryable
            }
            DriverError::Cdp { message, .. } => classify_message(message),
            DriverError::Json(_) => FailureKind::Retryable,
        }
    }

    pub fn is_window_closed(&self) -> bool {
        self.kind() == FailureKind::WindowClosed
    }

    pub fn is_timeout(&self) -> bool {
        self.kind() == FailureKind::TimedOut
    }
}

/// 与原项目字符串规则保持一致（大小写不敏感）。
fn classify_message(message: &str) -> FailureKind {
    let lower = message.to_ascii_lowercase();
    if lower.contains("no such window")
        || lower.contains("window closed")
        || lower.contains("target window already closed")
        || lower.contains("disconnected")
        || lower.contains("not connected")
    {
        return FailureKind::WindowClosed;
    }
    if lower.contains("timeout") || lower.contains("timed out") || lower.contains("超时") {
        return FailureKind::TimedOut;
    }
    if lower.contains("invalid session id")
        || lower.contains("session deleted")
        || lower.contains("chrome not reachable")
    {
        return FailureKind::Fatal;
    }
    FailureKind::Retryable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_like_python() {
        assert_eq!(
            DriverError::script("no such window: window was closed").kind(),
            FailureKind::WindowClosed
        );
        assert_eq!(
            DriverError::script("timeout: Timed out receiving message").kind(),
            FailureKind::TimedOut
        );
        assert_eq!(
            DriverError::script("javascript error: Cannot read properties of null").kind(),
            FailureKind::Retryable
        );
        assert_eq!(DriverError::Disconnected.kind(), FailureKind::Fatal);
        assert!(DriverError::Timeout(Duration::from_secs(5)).is_timeout());
    }
}
