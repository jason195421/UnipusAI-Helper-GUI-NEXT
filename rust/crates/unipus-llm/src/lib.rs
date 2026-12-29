//! `unipus-llm`：与大模型 / 官方答案服务打交道的全部逻辑。
//!
//! | 模块 | 对应 Python 源 | 职责 |
//! |---|---|---|
//! | [`client`] | `UnipusAI_Helper.py` OpenAICompatibleClient | OpenAI 兼容客户端：上下文管理、参数降级、重试 |
//! | [`api_probe`] | `unipus_helper/native_ui.py` API 检测 | `/models` 模型清单检测与最小聊天探活 |
//! | [`answer_api`] | `unipus_helper/answer_api.py` | 官方答案接口：JWT、主机校验、地址解析、拉取、缓存、Provider |
//! | [`accuracy`] | `unipus_helper/accuracy_control.py` | 目标正确率控分：答案文本解析、扰动、控制器 |
//! | [`update_check`] | `unipus_helper/update_check.py` | GitHub 版本检查 |
//!
//! HTTP 访问统一经过 [`http::HttpSession`] 抽象，测试里可以注入假会话，不碰网络。

pub mod accuracy;
pub mod answer_api;
pub mod api_probe;
pub mod client;
pub mod http;
pub mod update_check;

pub use accuracy::{effective_score_threshold, AccuracyController};
pub use answer_api::{parse_player_url, AnswerApiError, OfficialAnswerProvider};
pub use client::OpenAICompatibleClient;
pub use update_check::{check_for_update, UpdateInfo};
