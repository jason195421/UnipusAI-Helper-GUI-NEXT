//! 语音合成引擎：edge-tts（WebSocket 协议，优先）与 Windows SAPI（回退）。
//!
//! 对应 Python `TTSEngine`（`UnipusAI_Helper.py` 3431-3670）：
//! - 引擎顺序 edge → sapi（`tts_engine` 为 `sapi`/`system`/`windows` 时仅 SAPI，为 `edge` 时仅 edge）；
//! - 合成结果缓存 16 条（满后整体清空），edge 连续失败 2 次后本轮熔断、改用离线引擎；
//! - 朗读文本清洗与按秒数截断（`[prepare_text]` / `[trim_to_seconds]`）逐字照搬 Python。
//!
//! edge-tts 的握手、消息格式与 `Sec-MS-GEC` 令牌按 `edge_tts` 7.3.1 的
//! `constants.py` / `communicate.py` / `drm.py` 移植；SAPI 走 PowerShell 子进程
//! 调用 `System.Speech.Synthesis`，脚本与 Python 完全一致。

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rand::{Rng, RngCore};
use regex::Regex;
use tracing::{debug, info, warn};
use tungstenite::client::IntoClientRequest as _;
use tungstenite::error::Error as WsError;
use tungstenite::handshake::HandshakeError;
use tungstenite::http::Uri;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{client_tls, ClientRequestBuilder, Message, WebSocket};
use unipus_core::config::Config;
use unipus_strategies::tts::SpeechSynthesizer;

/// Python `EDGE_VOICE`：未指定音色时的 edge-tts 默认音色。
pub const EDGE_VOICE: &str = "en-US-AriaNeural";
/// Python `EDGE_FAILURE_LIMIT`：edge-tts 连续失败多少次后熔断。
pub const EDGE_FAILURE_LIMIT: u32 = 2;
/// Python `CACHE_LIMIT`：合成结果缓存条数上限（满后整体清空）。
pub const CACHE_LIMIT: usize = 16;
/// Python `WORDS_PER_SECOND`：按秒数截断朗读稿时的语速估计。
pub const WORDS_PER_SECOND: f64 = 2.4;
/// Python `SAPI_RATE`：Windows 语音合成语速（-10..10）。
pub const SAPI_RATE: i32 = 0;

/// edge-tts 单条 SSML 的最大字节数（`edge_tts.communicate.split_text_by_byte_length`）。
const EDGE_MAX_MESSAGE_BYTES: usize = 4096;
/// edge-tts `constants.py`：服务地址、令牌与客户端标识。
const EDGE_WSS_URL: &str = "wss://speech.platform.bing.com/consumer/speech/synthesize/readaloud/edge/v1?TrustedClientToken=6A5AA1D4EAFF4E9FB37E23D68491D6F4";
const EDGE_TRUSTED_CLIENT_TOKEN: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";
const EDGE_SEC_MS_GEC_VERSION: &str = "2-143.0.3650.75";
const EDGE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0";
const EDGE_ORIGIN: &str = "chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold";
const EDGE_HOST: &str = "speech.platform.bing.com";
const EDGE_PORT: u16 = 443;
/// edge-tts 默认超时：`sock_connect=10`、`sock_read=60`。
const EDGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const EDGE_IO_TIMEOUT: Duration = Duration::from_secs(60);
/// edge-tts `speech.config` 消息体（`json.dumps(..., separators=(",", ":"))` 的精确输出）。
const EDGE_SPEECH_CONFIG_JSON: &str = r#"{"context":{"synthesis":{"audio":{"metadataoptions":{"sentenceBoundaryEnabled":"true","wordBoundaryEnabled":"false"},"outputFormat":"audio-24khz-48kbitrate-mono-mp3"}}}}"#;
/// edge-tts 收不到任何音频时的错误文案。
const EDGE_NO_AUDIO: &str =
    "No audio was received. Please verify that your parameters are correct.";

/// SAPI 子进程超时。Python 为 180 秒，这里按任务约定收紧为 30 秒。
const SAPI_TIMEOUT: Duration = Duration::from_secs(30);
/// Python `SAPI_TTS_SCRIPT`（逐字；`__RATE__` 为语速占位）。
pub const SAPI_TTS_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
try { $synth.Rate = __RATE__ } catch { }
$installed = @($synth.GetInstalledVoices())

$candidates = New-Object System.Collections.ArrayList
if ($env:UNIPUS_TTS_VOICE) { [void]$candidates.Add($env:UNIPUS_TTS_VOICE) }
foreach ($item in $installed) {
  if ($item.Enabled -and $item.VoiceInfo.Culture.Name -like 'en*') {
    [void]$candidates.Add($item.VoiceInfo.Name)
  }
}
foreach ($item in $installed) {
  if ($item.Enabled) { [void]$candidates.Add($item.VoiceInfo.Name) }
}

foreach ($name in $candidates) {
  if (-not $name) { continue }
  try { $synth.SelectVoice($name); break } catch { }
}

$text = [System.IO.File]::ReadAllText($env:UNIPUS_TTS_TEXT, [System.Text.Encoding]::UTF8)
$synth.SetOutputToWaveFile($env:UNIPUS_TTS_OUT)
$synth.Speak($text)
$synth.Dispose()
"#;

/// Python `prepare_text` 里的正则（逐字；`\x60` 即反引号）。
static CODE_FENCE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?m)^[ \t]*\x60{3}[a-zA-Z]*[ \t]*$").expect("合法正则"));
static MARKDOWN_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[*_\x60#>]+").expect("合法正则"));
static ENGLISH_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[A-Za-z]{2}").expect("合法正则"));
static LIST_PREFIX_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[\s\-–—•\d]+[.、)）:：]\s*").expect("合法正则"));
static CJK_PAREN_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[（(][^）)]*[\u{4e00}-\u{9fa5}][^）)]*[）)]").expect("合法正则"));
static WHITESPACE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").expect("合法正则"));
/// edge-tts `TTSConfig` 的参数校验正则。
static RATE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[+-]\d+%$").expect("合法正则"));
static PITCH_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[+-]\d+Hz$").expect("合法正则"));
static VOICE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^([a-z]{2,})-([A-Z]{2,})-(.+Neural)$").expect("合法正则"));

/// 引擎种类（Python `_engine_order` 返回的名字）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineKind {
    Edge,
    Sapi,
    OpenAi,
    Android,
}

impl EngineKind {
    fn label(self) -> &'static str {
        match self {
            EngineKind::Edge => "edge",
            EngineKind::Sapi => "sapi",
            EngineKind::OpenAi => "openai-compatible",
            EngineKind::Android => "android",
        }
    }
}

/// 合成引擎的可变状态（缓存、熔断计数、最近错误）。
#[derive(Debug, Default)]
struct EngineState {
    last_error: String,
    edge_failures: u32,
    /// key → (格式, 音频字节)
    cache: HashMap<u64, (String, Vec<u8>)>,
    /// edge-tts `DRM.clock_skew_seconds`：握手被 403 拒绝时按服务器 `Date` 头修正的时钟偏差。
    clock_skew_seconds: f64,
}

/// 语音合成引擎，对应 Python `TTSEngine`。
#[derive(Debug)]
pub struct TtsEngine {
    engine: String,
    voice: String,
    proxy: String,
    api_base_url: String,
    api_key: String,
    api_model: String,
    rate: String,
    pitch: String,
    volume: String,
    state: Mutex<EngineState>,
}

impl TtsEngine {
    /// 对应 Python `TTSEngine(engine, voice, proxy, rate)`；`proxy` 为空时回落到环境变量 `UNIPUS_TTS_PROXY`。
    pub fn new(engine: &str, voice: &str, proxy: &str, rate: &str) -> Self {
        let proxy = if proxy.is_empty() {
            std::env::var("UNIPUS_TTS_PROXY").unwrap_or_default()
        } else {
            proxy.to_owned()
        };
        let rate = if rate.is_empty() { "+0%" } else { rate };
        Self {
            engine: engine.trim().to_lowercase(),
            voice: voice.trim().to_owned(),
            proxy: proxy.trim().to_owned(),
            api_base_url: String::new(),
            api_key: String::new(),
            api_model: "tts-1".to_owned(),
            rate: rate.to_owned(),
            pitch: "+0Hz".to_owned(),
            volume: "+0%".to_owned(),
            state: Mutex::new(EngineState::default()),
        }
    }

    /// 从运行配置构造：`tts_engine` / `tts_voice` / `tts_proxy`，语速沿用 Python 默认 `+0%`。
    pub fn from_config(config: &Config) -> Self {
        let mut engine = Self::new(
            &config.tts_engine,
            &config.tts_voice,
            &config.tts_proxy,
            "+0%",
        );
        engine.api_base_url = config.tts_base_url.trim().trim_end_matches('/').to_owned();
        engine.api_key = config.tts_api_key.trim().to_owned();
        engine.api_model = if config.tts_model.trim().is_empty() {
            "tts-1".to_owned()
        } else {
            config.tts_model.trim().to_owned()
        };
        engine
    }

    /// 是否启用（Python：`engine not in ("off", "none", "disable", "disabled")`）。
    pub fn enabled(&self) -> bool {
        match self.engine.as_str() {
            "off" | "none" | "disable" | "disabled" => false,
            "local" => !self.api_base_url.is_empty(),
            "openai" => !self.api_base_url.is_empty() && !self.api_key.is_empty(),
            _ => true,
        }
    }

    /// 最近一次失败的描述；从未失败时为 `None`。
    pub fn last_error(&self) -> Option<String> {
        let state = self.state.lock();
        if state.last_error.is_empty() {
            None
        } else {
            Some(state.last_error.clone())
        }
    }

    /// 清空合成结果缓存。
    pub fn clear_cache(&self) {
        self.state.lock().cache.clear();
    }

    /// Python `_engine_order`：`UNIPUS_ANDROID=1` 时仅 android，否则按配置选 edge / sapi。
    fn engine_order(&self) -> Vec<EngineKind> {
        engine_order_for(
            &self.engine,
            std::env::var("UNIPUS_ANDROID").as_deref() == Ok("1"),
        )
    }

    /// 合成音频：返回 (格式, 字节)，格式为 "mp3"（edge）或 "wav"（SAPI）。
    ///
    /// 与 Python `TTSEngine.synthesize` 一致：先清洗并按 `max_seconds` 截断文本，命中缓存直接复用，
    /// 否则按引擎顺序尝试，首个成功结果写入缓存。
    pub fn synthesize(&self, text: &str, max_seconds: f64) -> Result<(String, Vec<u8>), String> {
        if !self.enabled() {
            return self.fail("TTS 已在配置里关闭");
        }
        let spoken = prepare_text(text, max_seconds);
        if spoken.is_empty() {
            return self.fail("没有可朗读的英文文本");
        }
        self.synthesize_prepared(&spoken, max_seconds, |kind| self.run_engine(kind, &spoken))
    }

    /// 合成后把音频写入临时目录的文件（后缀为格式名），返回文件路径；页面侧可直接用浏览器解码。
    pub fn synthesize_to_file(&self, text: &str, max_seconds: f64) -> Result<PathBuf, String> {
        let (format, data) = self.synthesize(text, max_seconds)?;
        let path = temp_file_path("unipus_tts", &format);
        std::fs::write(&path, data).map_err(|err| format!("写入 TTS 音频文件失败: {err}"))?;
        Ok(path)
    }

    /// 记录失败并返回同样的错误文案。
    fn fail(&self, message: &str) -> Result<(String, Vec<u8>), String> {
        self.state.lock().last_error = message.to_owned();
        Err(message.to_owned())
    }

    /// 缓存查找 / 写入与引擎顺序调度；`run` 负责真正的合成。
    fn synthesize_prepared(
        &self,
        spoken: &str,
        max_seconds: f64,
        mut run: impl FnMut(EngineKind) -> Result<(String, Vec<u8>), String>,
    ) -> Result<(String, Vec<u8>), String> {
        let words = word_count(spoken);
        let key = cache_key(
            spoken,
            &self.voice,
            &self.rate,
            max_seconds,
            &self.engine,
            &self.api_base_url,
            &self.api_model,
        );
        if let Some((format, data)) = self.state.lock().cache.get(&key).cloned() {
            debug!("TTS 复用缓存（{} 词）", words);
            return Ok((format, data));
        }

        let mut errors: Vec<String> = Vec::new();
        for kind in self.engine_order() {
            match run(kind) {
                Ok((format, data)) if !data.is_empty() => {
                    {
                        let mut state = self.state.lock();
                        if state.cache.len() >= CACHE_LIMIT {
                            state.cache.clear();
                        }
                        state.cache.insert(key, (format.clone(), data.clone()));
                    }
                    info!(
                        "TTS({}) 合成 {} 词 / {} 字节",
                        kind.label(),
                        words,
                        data.len()
                    );
                    return Ok((format, data));
                }
                Ok(_) => errors.push(format!("{}: 返回空音频", kind.label())),
                Err(message) => {
                    warn!("TTS {} 失败: {}", kind.label(), message);
                    if !message.is_empty() {
                        errors.push(format!("{}: {}", kind.label(), message));
                    }
                }
            }
        }
        let message = errors.join("; ");
        self.state.lock().last_error = message.clone();
        Err(message)
    }

    /// Python `_run_engine`：执行单个引擎，并记录最近错误。
    fn run_engine(&self, kind: EngineKind, spoken: &str) -> Result<(String, Vec<u8>), String> {
        let outcome = match kind {
            EngineKind::Edge => self.synth_edge(spoken),
            EngineKind::Sapi => self.synth_sapi(spoken),
            EngineKind::OpenAi => self.synth_openai(spoken),
            EngineKind::Android => Err("android 合成异常: 桌面版不支持 android 引擎".to_owned()),
        };
        if let Err(message) = &outcome {
            self.state.lock().last_error = message.clone();
        }
        outcome
    }

    /// Python `_synth_edge`：熔断检查 → WebSocket 合成 → 成功清零计数 / 失败累加。
    fn synth_edge(&self, spoken: &str) -> Result<(String, Vec<u8>), String> {
        if self.edge_tripped() {
            let message = "edge-tts 连续失败，本轮改用离线引擎";
            self.state.lock().last_error = message.to_owned();
            return Err(message.to_owned());
        }
        let outcome = edge_synthesize(
            spoken,
            &self.voice,
            &self.rate,
            &self.pitch,
            &self.volume,
            &self.proxy,
            &self.state,
        );
        self.settle_edge(outcome)
    }

    fn edge_tripped(&self) -> bool {
        self.state.lock().edge_failures >= EDGE_FAILURE_LIMIT
    }

    /// 根据 edge 合成结果更新熔断计数：失败文案为 `edge-tts 合成失败: {原因}`（截断 120 字）。
    fn settle_edge(&self, outcome: Result<Vec<u8>, String>) -> Result<(String, Vec<u8>), String> {
        let mut state = self.state.lock();
        match outcome {
            Ok(data) if !data.is_empty() => {
                state.edge_failures = 0;
                Ok(("mp3".to_owned(), data))
            }
            Ok(_) => {
                state.edge_failures += 1;
                state.last_error = "edge-tts 合成失败: edge-tts 返回空音频".to_owned();
                Err(state.last_error.clone())
            }
            Err(reason) => {
                state.edge_failures += 1;
                state.last_error = format!("edge-tts 合成失败: {}", truncate_chars(&reason, 120));
                Err(state.last_error.clone())
            }
        }
    }

    /// 调用 OpenAI 兼容 `/audio/speech`；本地引擎允许免 Key。
    fn synth_openai(&self, spoken: &str) -> Result<(String, Vec<u8>), String> {
        let endpoint = resolve_tts_endpoint(&self.api_base_url)?;
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(90));
        if !self.proxy.is_empty() {
            builder =
                builder.proxy(reqwest::Proxy::all(&self.proxy).map_err(|error| error.to_string())?);
        }
        let client = builder.build().map_err(|error| error.to_string())?;
        let body = serde_json::json!({
            "model": self.api_model,
            "input": spoken,
            "voice": if self.voice.is_empty() { "alloy" } else { &self.voice },
            "response_format": "mp3",
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("创建 TTS 请求运行时失败: {error}"))?;
        let response = runtime.block_on(async {
            let mut request = client.post(endpoint).json(&body);
            if !self.api_key.is_empty() {
                request = request.bearer_auth(&self.api_key);
            }
            request.send().await.map_err(|error| error.to_string())
        })?;
        let status = response.status();
        if !status.is_success() {
            let body = runtime.block_on(response.text()).unwrap_or_default();
            return Err(format!(
                "OpenAI 兼容 TTS 返回 HTTP {status}: {}",
                truncate_chars(&body, 180)
            ));
        }
        let bytes = runtime
            .block_on(response.bytes())
            .map_err(|error| error.to_string())?
            .to_vec();
        if bytes.is_empty() {
            return Err("OpenAI 兼容 TTS 返回空音频".to_owned());
        }
        Ok(("mp3".to_owned(), bytes))
    }

    /// Python `_synth_sapi`：PowerShell 调用 System.Speech 生成 wav。
    fn synth_sapi(&self, spoken: &str) -> Result<(String, Vec<u8>), String> {
        let data = sapi_synthesize(spoken, &self.voice)?;
        Ok(("wav".to_owned(), data))
    }
}

impl SpeechSynthesizer for TtsEngine {
    fn enabled(&self) -> bool {
        TtsEngine::enabled(self)
    }

    fn synthesize(&self, text: &str, max_seconds: f64) -> Result<(String, Vec<u8>), String> {
        TtsEngine::synthesize(self, text, max_seconds)
    }

    fn last_error(&self) -> Option<String> {
        TtsEngine::last_error(self)
    }
}

/// Python `_engine_order` 的纯函数版本，便于测试。
fn engine_order_for(engine: &str, android_env: bool) -> Vec<EngineKind> {
    if android_env {
        return vec![EngineKind::Android];
    }
    match engine {
        "sapi" | "system" | "windows" => vec![EngineKind::Sapi],
        "edge" => vec![EngineKind::Edge],
        "local" | "openai" => vec![EngineKind::OpenAi],
        _ => vec![EngineKind::Edge, EngineKind::Sapi],
    }
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// 缓存键：Python 用 `md5(f"{spoken}|{voice}|{rate}|{max_seconds}")`，这里改用 SipHash（仅作内存索引）。
fn cache_key(
    spoken: &str,
    voice: &str,
    rate: &str,
    max_seconds: f64,
    engine: &str,
    base_url: &str,
    model: &str,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    format!("{spoken}|{voice}|{rate}|{max_seconds}|{engine}|{base_url}|{model}").hash(&mut hasher);
    hasher.finish()
}

fn resolve_tts_endpoint(base_url: &str) -> Result<String, String> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return Err("请先填写 TTS 服务地址".to_owned());
    }
    let mut url = Url::parse(trimmed).map_err(|error| format!("TTS 服务地址无效: {error}"))?;
    let path = url.path().trim_end_matches('/');
    if !path.ends_with("/audio/speech") {
        url.set_path(&format!("{path}/audio/speech"));
    }
    Ok(url.to_string())
}

fn now_unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 临时文件路径：`{stem}_{毫秒时间戳}_{100..999 随机数}.{extension}`，与 Python 的命名方式一致。
fn temp_file_path(stem: &str, extension: &str) -> PathBuf {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let nonce: u32 = rand::rng().random_range(100..1000);
    std::env::temp_dir().join(format!("{stem}_{millis}_{nonce}.{extension}"))
}

// ---------------------------------------------------------------------------
// 文本清洗（Python `prepare_text` / `_trim_to_seconds`，逐字）
// ---------------------------------------------------------------------------

/// 把口语稿清洗成适合朗读的英文：去掉 Markdown / 代码围栏 / 中文括注 / 列表序号，再按秒数截断。
pub fn prepare_text(text: &str, max_seconds: f64) -> String {
    let raw = text.replace('\r', "\n");
    let raw = CODE_FENCE_RE.replace_all(&raw, "");
    let raw = raw.replace("\x60\x60\x60", " ");
    let raw = MARKDOWN_RE.replace_all(&raw, " ");

    let mut lines: Vec<String> = Vec::new();
    for line in raw.split('\n') {
        let line = line.trim();
        if line.is_empty() || !ENGLISH_RE.is_match(line) {
            continue;
        }
        let line = LIST_PREFIX_RE.replace(line, "");
        lines.push(line.into_owned());
    }
    let mut spoken = lines.join(" ");
    spoken = CJK_PAREN_RE.replace_all(&spoken, " ").into_owned();
    spoken = WHITESPACE_RE.replace_all(&spoken, " ").trim().to_owned();
    if spoken.is_empty() {
        return String::new();
    }
    trim_to_seconds(&spoken, max_seconds)
}

/// 按语速把文本截断到 `max_seconds` 秒以内（至少 15 秒的预算），尽量在句末截断。
pub fn trim_to_seconds(text: &str, max_seconds: f64) -> String {
    let budget = (max_seconds.max(15.0) * WORDS_PER_SECOND).trunc() as usize;
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() <= budget {
        return text.to_owned();
    }
    let mut clipped = words[..budget].join(" ");
    if let Some(end) = sentence_end(&clipped) {
        let end_chars = clipped[..=end].chars().count() as f64 - 1.0;
        if end_chars >= clipped.chars().count() as f64 * 0.6 {
            clipped.truncate(end + 1);
        }
    }
    clipped.trim().to_owned()
}

/// 最近一个句末标点（`. ` / `! ` / `? `）的位置，对应 Python `max(rfind(...))`。
fn sentence_end(text: &str) -> Option<usize> {
    text.rfind(". ")
        .or_else(|| text.rfind("! "))
        .or_else(|| text.rfind("? "))
}

// ---------------------------------------------------------------------------
// edge-tts：配置、SSML、分块、握手与消息
// ---------------------------------------------------------------------------

/// edge-tts `TTSConfig` 校验后的合成参数。
#[derive(Debug, Clone, PartialEq, Eq)]
struct EdgeVoiceConfig {
    /// 完整音色名，如 `Microsoft Server Speech Text to Speech Voice (en-US, AriaNeural)`。
    voice: String,
    rate: String,
    volume: String,
    pitch: String,
}

/// edge-tts `TTSConfig.validate_param` 的文案：`Invalid {param} '{value}'.`。
fn validate_param(param: &str, value: &str, pattern: &Regex) -> Result<(), String> {
    if pattern.is_match(value) {
        Ok(())
    } else {
        Err(format!("Invalid {param} '{value}'."))
    }
}

/// edge-tts `TTSConfig` 构造：音色转完整名称，校验语速/音量/音调。
fn edge_voice_config(
    voice: &str,
    rate: &str,
    volume: &str,
    pitch: &str,
) -> Result<EdgeVoiceConfig, String> {
    let voice = if voice.is_empty() { EDGE_VOICE } else { voice };
    let voice = match VOICE_RE.captures(voice) {
        Some(caps) => {
            let lang = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let mut region = caps.get(2).map(|m| m.as_str()).unwrap_or("").to_owned();
            let mut name = caps.get(3).map(|m| m.as_str()).unwrap_or("").to_owned();
            if let Some(dash) = name.find('-') {
                region = format!("{region}-{}", &name[..dash]);
                name = name[dash + 1..].to_owned();
            }
            format!("Microsoft Server Speech Text to Speech Voice ({lang}-{region}, {name})")
        }
        None => voice.to_owned(),
    };
    validate_param("rate", rate, &RATE_RE)?;
    validate_param("volume", volume, &RATE_RE)?;
    validate_param("pitch", pitch, &PITCH_RE)?;
    Ok(EdgeVoiceConfig {
        voice,
        rate: rate.to_owned(),
        volume: volume.to_owned(),
        pitch: pitch.to_owned(),
    })
}

/// edge-tts `communicate.mkssml`。
fn mkssml(config: &EdgeVoiceConfig, text: &str) -> String {
    format!(
        "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'>\
         <voice name='{}'><prosody pitch='{}' rate='{}' volume='{}'>{}</prosody></voice></speak>",
        config.voice,
        config.pitch,
        config.rate,
        config.volume,
        escape_ssml(text)
    )
}

/// `xml.sax.saxutils.escape`：只转义 `&`、`<`、`>`。
fn escape_ssml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// edge-tts `communicate.remove_incompatible_characters`：控制字符（0-8、11-12、14-31）换成空格。
fn remove_incompatible_characters(text: &str) -> String {
    text.chars()
        .map(|c| {
            let code = c as u32;
            if code <= 8 || (11..=12).contains(&code) || (14..=31).contains(&code) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// Python `time.strftime("%a %b %d %Y %H:%M:%S GMT+0000 (Coordinated Universal Time)", gmtime)`。
fn date_to_string(now: DateTime<Utc>) -> String {
    now.format("%a %b %d %Y %H:%M:%S GMT+0000 (Coordinated Universal Time)")
        .to_string()
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// edge-tts 的 `speech.config` 消息。
fn speech_config_message(date: &str) -> String {
    format!(
        "X-Timestamp:{date}\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n{EDGE_SPEECH_CONFIG_JSON}\r\n"
    )
}

/// edge-tts 的 `ssml` 消息（`X-Timestamp` 末尾多出的 `Z` 与 Python 一致）。
fn ssml_message(request_id: &str, date: &str, ssml: &str) -> String {
    format!(
        "X-RequestId:{request_id}\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:{date}Z\r\nPath:ssml\r\n\r\n{ssml}"
    )
}

/// edge-tts `split_text_by_byte_length`：按字节数在空白处切分，每块不超过 `max_bytes`。
/// 没有任何空白可切分时（edge-tts 的实现会退化为整段），整段作为一块。
fn split_text_by_byte_length(text: &str, max_bytes: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut rest = text;
    while rest.len() > max_bytes {
        let limit = floor_char_boundary(rest, max_bytes);
        let Some(split) = rest[..limit]
            .rfind('\n')
            .or_else(|| rest[..limit].rfind(' '))
        else {
            break;
        };
        let mut split = split + 1;
        let chunk = &rest[..split];
        // 块尾有未闭合的 & 实体时，把切分点移到 & 之前
        if let Some(amp) = chunk.rfind('&') {
            if chunk.rfind(';').map_or(true, |semi| semi < amp) {
                split = amp;
            }
        }
        chunks.push(rest[..split].trim().to_owned());
        rest = &rest[split..];
    }
    chunks.push(rest.trim().to_owned());
    chunks
        .into_iter()
        .filter(|chunk| !chunk.is_empty())
        .collect()
}

/// 向下取整到 UTF-8 字符边界。
fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// 解析文本帧的 `Path`，返回是否为本块的 `turn.end`；未知路径按 edge-tts 报错。
fn text_frame_turn_end(text: &str) -> Result<bool, String> {
    let (headers, _body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "收到无法解析的文本帧".to_owned())?;
    let mut path: Option<&str> = None;
    for line in headers.split("\r\n") {
        if let Some((key, value)) = line.split_once(':') {
            if key == "Path" {
                path = Some(value);
            }
        }
    }
    match path {
        Some("turn.end") => Ok(true),
        Some("audio.metadata") | Some("response") | Some("turn.start") => Ok(false),
        Some(other) => Err(format!("Unknown path received: {other}")),
        None => Err("Unknown path received".to_owned()),
    }
}

/// 解析二进制音频帧并追加到 `audio`，错误文案与 edge-tts 一致。
fn append_binary_audio(data: &[u8], audio: &mut Vec<u8>) -> Result<(), String> {
    if data.len() < 2 {
        return Err(
            "We received a binary message, but it is missing the header length.".to_owned(),
        );
    }
    let header_len = u16::from_be_bytes([data[0], data[1]]) as usize;
    if header_len > data.len() {
        return Err("The header length is greater than the length of the data.".to_owned());
    }
    let header_bytes = &data[2..(header_len + 2).min(data.len())];
    let header_text =
        std::str::from_utf8(header_bytes).map_err(|_| "二进制帧头部不是 UTF-8".to_owned())?;
    let mut path: Option<&str> = None;
    let mut content_type: Option<&str> = None;
    for line in header_text.split("\r\n") {
        if let Some((key, value)) = line.split_once(':') {
            if key == "Path" {
                path = Some(value);
            } else if key == "Content-Type" {
                content_type = Some(value);
            }
        }
    }
    if path != Some("audio") {
        return Err("Received binary message, but the path is not audio.".to_owned());
    }
    let body = data.get(header_len + 2..).unwrap_or(&[]);
    match content_type {
        None if body.is_empty() => Ok(()),
        None => Err("Received binary message with no Content-Type, but with data.".to_owned()),
        Some("audio/mpeg") if body.is_empty() => {
            Err("Received binary message, but it is missing the audio data.".to_owned())
        }
        Some("audio/mpeg") => {
            audio.extend_from_slice(body);
            Ok(())
        }
        Some(other) => Err(format!(
            "Received binary message, but with an unexpected Content-Type: {other}"
        )),
    }
}

/// 通过已握手的 WebSocket 完成整段合成：先发配置，再逐块发 SSML 并收集音频。
fn edge_session<S: Read + Write>(
    ws: &mut WebSocket<S>,
    chunks: &[String],
    config: &EdgeVoiceConfig,
) -> Result<Vec<u8>, String> {
    let config_message = speech_config_message(&date_to_string(Utc::now()));
    ws.send(Message::Text(config_message.as_str().into()))
        .map_err(ws_error)?;
    ws.flush().map_err(ws_error)?;

    let mut audio = Vec::new();
    for chunk in chunks {
        let request_id = random_hex(16);
        let ssml = mkssml(config, &remove_incompatible_characters(chunk));
        let message = ssml_message(&request_id, &date_to_string(Utc::now()), &ssml);
        ws.send(Message::Text(message.as_str().into()))
            .map_err(ws_error)?;
        ws.flush().map_err(ws_error)?;

        let mut chunk_audio = Vec::new();
        loop {
            match ws.read() {
                Ok(Message::Text(text)) => {
                    if text_frame_turn_end(text.as_str())? {
                        break;
                    }
                }
                Ok(Message::Binary(data)) => append_binary_audio(&data, &mut chunk_audio)?,
                Ok(Message::Close(_)) | Err(WsError::ConnectionClosed) => {
                    if chunk_audio.is_empty() {
                        return Err(EDGE_NO_AUDIO.to_owned());
                    }
                    break;
                }
                Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => continue,
                Err(err) => return Err(ws_error(err)),
            }
        }
        if chunk_audio.is_empty() {
            return Err(EDGE_NO_AUDIO.to_owned());
        }
        audio.extend_from_slice(&chunk_audio);
    }
    let _ = ws.close(None);
    Ok(audio)
}

fn ws_error(err: WsError) -> String {
    match &err {
        WsError::Io(io_err)
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            "edge-tts 响应超时（60 秒）".to_owned()
        }
        other => other.to_string(),
    }
}

/// edge-tts 的握手 URL：`WSS_URL&ConnectionId=...&Sec-MS-GEC=...&Sec-MS-GEC-Version=...`。
fn edge_connect_url(clock_skew_seconds: f64) -> String {
    format!(
        "{EDGE_WSS_URL}&ConnectionId={}&Sec-MS-GEC={}&Sec-MS-GEC-Version={EDGE_SEC_MS_GEC_VERSION}",
        random_hex(16),
        drm::generate_sec_ms_gec(None, clock_skew_seconds)
    )
}

/// edge-tts `WSS_HEADERS` + `DRM.headers_with_muid`（追加 `Cookie: muid=...`）。
fn edge_request(url: &str) -> Result<tungstenite::http::Request<()>, String> {
    let uri: Uri = url
        .parse()
        .map_err(|err| format!("edge-tts 地址无效: {err}"))?;
    let request = ClientRequestBuilder::new(uri)
        .with_header("User-Agent", EDGE_USER_AGENT)
        .with_header("Accept-Encoding", "gzip, deflate, br, zstd")
        .with_header("Accept-Language", "en-US,en;q=0.9")
        .with_header("Pragma", "no-cache")
        .with_header("Cache-Control", "no-cache")
        .with_header("Origin", EDGE_ORIGIN)
        .with_header("Sec-WebSocket-Version", "13")
        .with_header("Cookie", format!("muid={}", random_hex(16).to_uppercase()))
        .into_client_request()
        .map_err(|err| format!("构造 edge-tts 握手请求失败: {err}"))?;
    Ok(request)
}

type EdgeSocket = WebSocket<MaybeTlsStream<TcpStream>>;

/// 握手失败原因：403（携带服务器时间，用于修正时钟偏差）或其它错误。
enum EdgeOpenError {
    Forbidden { server_date: Option<f64> },
    Other(String),
}

/// 建立 TCP（可经 HTTP 代理 CONNECT 隧道）并完成 TLS + WebSocket 握手。
fn edge_open(proxy: &str, clock_skew_seconds: f64) -> Result<EdgeSocket, EdgeOpenError> {
    let url = edge_connect_url(clock_skew_seconds);
    let request = edge_request(&url).map_err(EdgeOpenError::Other)?;
    let stream = open_edge_stream(proxy).map_err(EdgeOpenError::Other)?;
    match client_tls(request, stream) {
        Ok((socket, _response)) => Ok(socket),
        Err(HandshakeError::Failure(WsError::Http(response)))
            if response.status().as_u16() == 403 =>
        {
            let server_date = response
                .headers()
                .get("Date")
                .and_then(|value| value.to_str().ok())
                .and_then(|text| DateTime::parse_from_rfc2822(text).ok())
                .map(|date| date.timestamp() as f64);
            Err(EdgeOpenError::Forbidden { server_date })
        }
        Err(HandshakeError::Failure(err)) => Err(EdgeOpenError::Other(ws_error(err))),
        Err(HandshakeError::Interrupted(_)) => Err(EdgeOpenError::Other(
            "edge-tts 握手被中断（WouldBlock）".to_owned(),
        )),
    }
}

/// 解析后的 HTTP 代理（`[http://][user:pass@]host:port`）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProxyConfig {
    host: String,
    port: u16,
    /// `Proxy-Authorization` 用的 Basic 凭据（base64）。
    auth: Option<String>,
}

/// 解析代理地址；空串返回 `None`，不支持 socks5 / https 代理。
fn parse_proxy(raw: &str) -> Result<Option<ProxyConfig>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let (scheme, rest) = match raw.split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, raw),
    };
    if !matches!(scheme, None | Some("http")) {
        return Err(format!("暂不支持的代理类型: {raw}"));
    }
    let (userinfo, hostport) = match rest.rsplit_once('@') {
        Some((userinfo, hostport)) => (Some(userinfo), hostport),
        None => (None, rest),
    };
    let auth = userinfo.map(|info| BASE64.encode(info));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()),
        None => (hostport, None),
    };
    let port = port.unwrap_or(80);
    if host.is_empty() {
        return Err(format!("代理地址缺少主机: {raw}"));
    }
    Ok(Some(ProxyConfig {
        host: host.to_owned(),
        port,
        auth,
    }))
}

/// 生效的代理：显式配置（或 `UNIPUS_TTS_PROXY`）优先，否则沿用 aiohttp `trust_env` 的
/// `HTTPS_PROXY` / `ALL_PROXY` 环境变量。
fn effective_proxy(configured: &str) -> String {
    for name in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(value) = std::env::var(name) {
            if !value.trim().is_empty() {
                return value;
            }
        }
    }
    configured.to_owned()
}

fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|err| format!("解析 {host} 失败: {err}"))?
        .collect();
    let mut last_error = String::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, EDGE_CONNECT_TIMEOUT) {
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(EDGE_IO_TIMEOUT))
                    .and_then(|()| stream.set_write_timeout(Some(EDGE_IO_TIMEOUT)))
                    .map_err(|err| format!("设置 edge-tts 连接超时失败: {err}"))?;
                return Ok(stream);
            }
            Err(err) => last_error = err.to_string(),
        }
    }
    Err(format!("连接 {host}:{port} 失败: {last_error}"))
}

fn open_edge_stream(proxy: &str) -> Result<TcpStream, String> {
    let proxy = effective_proxy(proxy);
    let Some(proxy) = parse_proxy(&proxy)? else {
        return connect_tcp(EDGE_HOST, EDGE_PORT);
    };
    connect_via_proxy(&proxy, EDGE_HOST, EDGE_PORT)
}

/// 通过 HTTP 代理的 CONNECT 方法建立隧道。
fn connect_via_proxy(proxy: &ProxyConfig, host: &str, port: u16) -> Result<TcpStream, String> {
    let mut stream = connect_tcp(&proxy.host, proxy.port)?;
    let target = format!("{host}:{port}");
    let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(auth) = &proxy.auth {
        request.push_str(&format!("Proxy-Authorization: Basic {auth}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|err| format!("向代理发送 CONNECT 失败: {err}"))?;

    let mut response = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = stream
            .read(&mut buf)
            .map_err(|err| format!("读取代理响应失败: {err}"))?;
        if n == 0 {
            break;
        }
        response.extend_from_slice(&buf[..n]);
        if response.windows(4).any(|window| window == b"\r\n\r\n") || response.len() > 16 * 1024 {
            break;
        }
    }
    let head = String::from_utf8_lossy(&response);
    let status_line = head.lines().next().unwrap_or_default().trim();
    let ok = status_line
        .split_whitespace()
        .nth(1)
        .map(|code| code.starts_with('2'))
        .unwrap_or(false);
    if !ok {
        return Err(format!("代理 CONNECT 失败: {status_line}"));
    }
    Ok(stream)
}

/// edge-tts 完整合成流程：校验参数 → 分块 → 握手（403 时按服务器时间修正时钟偏差重试一次）→ 收集音频。
fn edge_synthesize(
    spoken: &str,
    voice: &str,
    rate: &str,
    pitch: &str,
    volume: &str,
    proxy: &str,
    state: &Mutex<EngineState>,
) -> Result<Vec<u8>, String> {
    let config = edge_voice_config(voice, rate, volume, pitch)?;
    let chunks = split_text_by_byte_length(spoken, EDGE_MAX_MESSAGE_BYTES);
    if chunks.is_empty() {
        return Err(EDGE_NO_AUDIO.to_owned());
    }

    let socket = match edge_open(proxy, state.lock().clock_skew_seconds) {
        Ok(socket) => socket,
        Err(EdgeOpenError::Forbidden { server_date }) => {
            let server_date = server_date.ok_or_else(|| "No server date in headers.".to_owned())?;
            let skew = server_date - now_unix_seconds();
            state.lock().clock_skew_seconds = skew;
            debug!("edge-tts 握手返回 403，时钟偏差修正为 {skew} 秒后重试");
            match edge_open(proxy, skew) {
                Ok(socket) => socket,
                Err(EdgeOpenError::Forbidden { .. }) => {
                    return Err("edge-tts 握手被拒绝（HTTP 403），修正时钟后仍失败".to_owned());
                }
                Err(EdgeOpenError::Other(message)) => return Err(message),
            }
        }
        Err(EdgeOpenError::Other(message)) => return Err(message),
    };
    edge_session(&mut { socket }, &chunks, &config)
}

// ---------------------------------------------------------------------------
// Windows SAPI（PowerShell 子进程）
// ---------------------------------------------------------------------------

/// 查找 PowerShell：PATH 里的 `powershell.exe`，其次 `pwsh.exe`，再回落到系统目录。
fn find_powershell() -> Option<PathBuf> {
    for name in ["powershell.exe", "pwsh.exe"] {
        if let Some(path_env) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let fallback = Path::new(&system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if fallback.is_file() {
        return Some(fallback);
    }
    None
}

#[cfg(windows)]
fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW，与 Python 的 creationflags=0x08000000 一致
    command.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn hide_window(_command: &mut Command) {}

/// 带超时地等待子进程结束并收集输出；超时后终止子进程。
fn wait_with_timeout(mut child: std::process::Child, timeout: Duration) -> Result<Output, String> {
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().map_err(|err| err.to_string()),
            Ok(None) => {}
            Err(err) => return Err(err.to_string()),
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("超时（{} 秒）", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 解码 PowerShell 的错误输出：优先 UTF-8（脚本已设置 OutputEncoding），失败时按字节兼容解码。
fn decode_output(stderr: &[u8], stdout: &[u8]) -> String {
    let raw = if stderr.is_empty() { stdout } else { stderr };
    match std::str::from_utf8(raw) {
        Ok(text) => text.to_owned(),
        Err(_) => raw.iter().map(|&b| b as char).collect(),
    }
}

/// Python `_synth_sapi`：写文本到临时文件，PowerShell 合成为 wav，读取字节后清理。
fn sapi_synthesize(text: &str, voice: &str) -> Result<Vec<u8>, String> {
    let Some(powershell) = find_powershell() else {
        return Err("未找到 powershell，无法使用 Windows 语音合成".to_owned());
    };
    let script = SAPI_TTS_SCRIPT.replace("__RATE__", &SAPI_RATE.to_string());
    // 让 PowerShell 以 UTF-8 输出错误信息（Python 在解码阶段依次尝试 utf-8 / mbcs / gbk）
    let script = format!("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {script}");

    let txt = temp_file_path("unipus_tts", "txt");
    let wav = txt.with_extension("wav");
    let cleanup = || {
        let _ = std::fs::remove_file(&txt);
        let _ = std::fs::remove_file(&wav);
    };
    if let Err(err) = std::fs::write(&txt, text) {
        cleanup();
        return Err(format!("SAPI 异常: {err}"));
    }

    let mut command = Command::new(&powershell);
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .env("UNIPUS_TTS_TEXT", &txt)
        .env("UNIPUS_TTS_OUT", &wav)
        .env("UNIPUS_TTS_VOICE", voice)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_window(&mut command);

    let outcome = command
        .spawn()
        .map_err(|err| err.to_string())
        .and_then(|child| wait_with_timeout(child, SAPI_TIMEOUT));
    let data = match outcome {
        Ok(output) if output.status.success() => std::fs::read(&wav),
        Ok(output) => {
            let message = decode_output(&output.stderr, &output.stdout);
            cleanup();
            return Err(format!(
                "SAPI 失败: {}",
                truncate_chars(message.trim(), 160)
            ));
        }
        Err(err) => {
            cleanup();
            return Err(format!("SAPI 异常: {}", truncate_chars(&err, 120)));
        }
    };
    cleanup();
    match data {
        Ok(bytes) if !bytes.is_empty() => Ok(bytes),
        _ => Err("SAPI 返回空音频".to_owned()),
    }
}

// ---------------------------------------------------------------------------
// edge-tts DRM：Sec-MS-GEC 令牌（drm.py）
// ---------------------------------------------------------------------------

mod drm {
    //! `edge_tts.drm` 的移植：Windows FILETIME ticks（取整到 5 分钟）+ 令牌字符串经过
    //! 带自定义初始状态的 SHA-256 变体，再折叠为 `cs64-sha256` 两段。

    use super::EDGE_TRUSTED_CLIENT_TOKEN;

    /// 1601-01-01 到 1970-01-01 的秒数（Windows FILETIME 纪元差）。
    const WIN_EPOCH: f64 = 11_644_473_600.0;
    /// 标准 SHA-256 轮常量。
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    /// `_SHA256_BLOCK_CONSTANTS`：标准常量把第 14 轮替换为 0xC9DC06A7。
    const BLOCK_CONSTANTS: [u32; 64] = {
        let mut constants = K;
        constants[14] = 0xC9DC_06A7;
        constants
    };
    /// `_SHA256_INITIAL`
    const INITIAL: [u32; 8] = [
        0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB,
        0x5BE0CD19,
    ];
    /// `_SHA256_STATE`：全零前缀块跑完前 14 轮后的预计算状态。
    const STATE: [u32; 8] = [
        0xFD9FBEA2, 0x91243CE7, 0xBE499094, 0xCD2E1E0A, 0x6C006F49, 0x04BD35AB, 0xFEB0A7E4,
        0x03EFFBD2,
    ];
    const SCHEDULE: [u32; 14] = [
        0xEB24BF9E, 0x1558691F, 0xA0C09EE2, 0x0CFA32BA, 0xA622EE8C, 0xD1DD9491, 0xC0DD25A0,
        0xF9E70AB6, 0xF0C31573, 0x7058CE4E, 0x7188E606, 0x00E5AB33, 0xD258B060, 0x72766564,
    ];
    const COEF_HI: [u32; 14] = [
        0xE82E91B1, 0x44DE24C6, 0x3BEB65BC, 0xC89C5933, 0x8D1EC211, 0x314EF5D5, 0xE92491B1,
        0xF0A5B9D5, 0x06064CF3, 0xDA79FA60, 0xBED20560, 0x89F9C9F8, 0x35FA38C6, 0xCB49E3C6,
    ];
    const COEF_LO: [u32; 14] = [
        0xB32700D0, 0x88DFF51D, 0x29514038, 0xB328CBDF, 0xD405B4D5, 0x26E55F3C, 0x607801C6,
        0x82B2C1FB, 0xFA51A3DA, 0x207CC464, 0x3C3C74F3, 0xD2D14B61, 0xBB04A2C1, 0xC5626167,
    ];

    /// `_sha256_rounds` 的朴素轮转写法：从第 `first_round` 轮起跑到第 63 轮。
    fn sha256_rounds(
        state: [u32; 8],
        words: &[u32; 64],
        first_round: usize,
        constants: &[u32; 64],
    ) -> [u32; 8] {
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in first_round..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(constants[i])
                .wrapping_add(words[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            let new_a = t1.wrapping_add(t2);
            let new_e = d.wrapping_add(t1);
            h = g;
            g = f;
            f = e;
            e = new_e;
            d = c;
            c = b;
            b = a;
            a = new_a;
        }
        [a, b, c, d, e, f, g, h]
    }

    fn sigma0(x: u32) -> u32 {
        x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3)
    }

    fn sigma1(x: u32) -> u32 {
        x.rotate_right(17) ^ x.rotate_right(19) ^ (x >> 10)
    }

    /// `_expand_sha256_schedule(words, first)`。
    fn expand_schedule(words: &mut [u32; 64], first: usize) {
        for i in first..64 {
            words[i] = words[i - 16]
                .wrapping_add(sigma1(words[i - 2]))
                .wrapping_add(words[i - 7])
                .wrapping_add(sigma0(words[i - 15]));
        }
    }

    /// `_sha256_init(prefix7)`：前缀块（56 个零字节 + 7 字节前缀）跑完后的状态。
    fn sha256_init(prefix: &[u8]) -> [u32; 8] {
        let byte = |i: usize| *prefix.get(i).unwrap_or(&0);
        let mut words = [0u32; 64];
        words[14] = u32::from_be_bytes([0, byte(0), byte(1), byte(2)]);
        words[15] = u32::from_be_bytes([byte(3), byte(4), byte(5), byte(6)]);
        for index in 16..30 {
            let mut value = SCHEDULE[index - 16];
            if index == 16 {
                value = value.wrapping_add(sigma1(words[14]) ^ 0x000B_92C0);
            } else {
                value = value.wrapping_add(sigma1(words[index - 2]));
            }
            if index - 7 >= 14 {
                value = value.wrapping_add(words[index - 7]);
            }
            if index - 15 >= 14 {
                value = value.wrapping_add(sigma0(words[14]) ^ 0x059C_0B80);
            }
            words[index] = value;
        }
        words[30] = sigma1(words[28])
            .wrapping_add(words[23])
            .wrapping_add(sigma0(words[15]))
            .wrapping_add(words[14])
            .wrapping_add(0xC9DC_06A7u32.wrapping_sub(K[14]));
        expand_schedule(&mut words, 31);
        let working = sha256_rounds(STATE, &words, 14, &BLOCK_CONSTANTS);
        let mut state = [0u32; 8];
        for i in 0..8 {
            state[i] = INITIAL[i].wrapping_add(working[i]);
        }
        state
    }

    /// `_sha256_digest(data)`：`data[7..]` 的填充块压缩到预计算状态上。
    fn sha256_digest(data: &[u8]) -> [u8; 32] {
        let length = 57 + data.len();
        let mut padded = Vec::with_capacity(length + 64);
        padded.extend_from_slice(data.get(7..).unwrap_or(&[]));
        padded.push(0x80);
        let zeros = (55i64 - length as i64).rem_euclid(64) as usize;
        padded.extend(std::iter::repeat(0u8).take(zeros));
        padded.extend_from_slice(&((length as u64) * 8).to_be_bytes());

        let mut state = sha256_init(data.get(..7).unwrap_or(&[0u8; 7]));
        for block in padded.chunks(64) {
            let mut words = [0u32; 64];
            for (i, word) in block.chunks(4).enumerate() {
                let mut bytes = [0u8; 4];
                bytes[..word.len()].copy_from_slice(word);
                words[i] = u32::from_be_bytes(bytes);
            }
            expand_schedule(&mut words, 16);
            let working = sha256_rounds(state, &words, 0, &K);
            for i in 0..8 {
                state[i] = state[i].wrapping_add(working[i]);
            }
        }
        let mut digest = [0u8; 32];
        for i in 0..8 {
            digest[i * 4..i * 4 + 4].copy_from_slice(&state[i].to_be_bytes());
        }
        digest
    }

    fn hex_upper(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02X}")).collect()
    }

    /// `_cs64_digest(data, digest)`：把数据按小端 u32 折叠成两段 32 位值。
    fn cs64_digest(data: &[u8], digest: &[u8; 32]) -> (u32, u32) {
        let key_a = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]) | 1;
        let key_b = u32::from_le_bytes([digest[4], digest[5], digest[6], digest[7]]) | 1;
        let factor_a = key_a.wrapping_mul(0x8289_3933);
        let factor_b = key_b.wrapping_mul(0x8289_3933);

        let mut terms: Vec<u32> = Vec::with_capacity(28);
        let mut offsets: Vec<u32> = Vec::with_capacity(28);
        for i in 0..14 {
            terms.push(COEF_HI[i].wrapping_mul(if i % 2 == 0 { factor_a } else { factor_b }));
            offsets.push(COEF_LO[i]);
        }

        // `_words_le4_even(b"\x00" + data)`：前置 0 字节后按小端 u32 取字，字数为奇数时补一个 0。
        let mut bytes = Vec::with_capacity(data.len() + 5);
        bytes.push(0);
        bytes.extend_from_slice(data);
        let word_count = bytes.len().div_ceil(4);
        for index in 0..word_count {
            let mut word = [0u8; 4];
            let start = index * 4;
            let end = (start + 4).min(bytes.len());
            word[..end - start].copy_from_slice(&bytes[start..end]);
            let value = u32::from_le_bytes(word);
            let even = index % 2 == 0;
            let mut term = value.wrapping_mul(if even { key_a } else { key_b });
            let mut offset =
                value
                    .rotate_left(16)
                    .wrapping_mul(if even { 0xEF05_69FB } else { 0xC317_13DB });
            if index == 0 {
                term = term.wrapping_add(0xF2F9_0B1Au32.wrapping_mul(factor_a));
                offset = offset.wrapping_add(0x0B1A_0000);
            }
            terms.push(term);
            offsets.push(offset);
        }
        if terms.len() % 2 == 1 {
            terms.push(0);
            offsets.push(0);
        }

        let (mut swap_acc, mut swap_last, mut state, mut acc) = (0u32, 0u32, 0u32, 0u32);
        for pair in 0..terms.len() / 2 {
            let (x, y) = (terms[pair * 2], terms[pair * 2 + 1]);
            let (ox, oy) = (offsets[pair * 2], offsets[pair * 2 + 1]);
            let t = ox.wrapping_add(x).rotate_left(16);
            let q = t.wrapping_mul(0x76F5_0F34);
            swap_acc =
                swap_acc.wrapping_add(q.rotate_left(16).wrapping_mul(0xC3EF_EA97).wrapping_add(q));
            let t = oy.wrapping_add(y).rotate_left(16);
            let q = t.wrapping_mul(0x1881_CE3C);
            swap_last = q.rotate_left(16).wrapping_mul(0x35BD_1EC9).wrapping_add(q);
            swap_acc = swap_acc.wrapping_add(swap_last);

            state = state.wrapping_mul(key_a).wrapping_add(x);
            state = state.rotate_left(16).wrapping_mul(0xCF98_B111);
            state = state.rotate_left(16).wrapping_mul(0x8708_5B9F);
            state = state.rotate_left(16).wrapping_mul(0x12CE_B96D);
            state = state.rotate_left(16).wrapping_mul(0x257E_1D83);
            acc = acc.wrapping_add(state);

            let t = state.wrapping_mul(key_b).wrapping_add(y);
            let t = t.rotate_left(16).wrapping_mul(0xA274_16F5);
            let t = t.rotate_left(16).wrapping_mul(0xD383_96FF);
            state = t
                .rotate_left(16)
                .wrapping_mul(0x7C93_2B89)
                .rotate_left(16)
                .wrapping_mul(0xBFA4_9F69);
            acc = acc.wrapping_add(state);
        }
        (swap_last ^ state, swap_acc ^ acc)
    }

    /// `_token_hash(data)`：`(cs64, sha256hex)`。
    fn token_hash(data: &[u8]) -> ((u32, u32), String) {
        let digest = sha256_digest(data);
        (cs64_digest(data, &digest), hex_upper(&digest))
    }

    /// `generate_sec_ms_gec_v2(ts)`：`{ticks:.0f}{token}` 经 `_token_hash` 得到 `cs64-sha256`。
    /// `unix_ts` 为 `None` 时取当前时间（含时钟偏差）。
    pub(super) fn generate_sec_ms_gec(unix_ts: Option<f64>, clock_skew_seconds: f64) -> String {
        let ts = unix_ts.unwrap_or_else(|| super::now_unix_seconds() + clock_skew_seconds);
        let mut ticks = ts + WIN_EPOCH;
        ticks -= ticks % 300.0;
        ticks *= 1e7;
        let str_to_hash = format!("{ticks:.0}{EDGE_TRUSTED_CLIENT_TOKEN}");
        let ((cs_a, cs_b), sha) = token_hash(str_to_hash.as_bytes());
        format!(
            "{}{}-{sha}",
            hex_upper(&cs_a.to_le_bytes()),
            hex_upper(&cs_b.to_le_bytes())
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Python `edge_tts.drm.generate_sec_ms_gec_v2` 的实测输出。
        fn reference(unix_ts: f64) -> String {
            match unix_ts {
                t if t == 1_700_000_000.0 => {
                    "2CD23A2CA0B2595A-F3C846C370E05F9CC83ACC5F995C5F5D87A4D0F14CE8936A0F902E64099E38A2".to_owned()
                }
                t if t == 1_799_000_000.123 => {
                    "755C9A03AB1A328C-178A4AD5686F9D7444B68F0442BE40626185AACB8A734E504E30C303FF0DCB6A".to_owned()
                }
                _ => "52BC7A17B50DFEC9-28C4394775C8751CD2F6859C030C06DB1489ACAB3B3A7651831FC26895177ED6".to_owned(),
            }
        }

        #[test]
        fn sec_ms_gec_matches_edge_tts_reference_tokens() {
            for ts in [1_700_000_000.0, 1_799_000_000.123, 0.0] {
                assert_eq!(generate_sec_ms_gec(Some(ts), 0.0), reference(ts), "ts={ts}");
            }
        }

        #[test]
        fn sec_ms_gec_uses_clock_skew_when_no_timestamp() {
            let skew = 1_700_000_000.0 - super::super::now_unix_seconds();
            assert_eq!(
                generate_sec_ms_gec(None, skew),
                generate_sec_ms_gec(Some(1_700_000_000.0), 0.0)
            );
        }

        #[test]
        fn sha256_rounds_evolve_state() {
            let mut words = [0u32; 64];
            for (i, word) in words.iter_mut().enumerate() {
                *word = (i as u32)
                    .wrapping_mul(0x9E37_79B9)
                    .rotate_left(i as u32 % 32);
            }
            let state = [1u32, 2, 3, 4, 5, 6, 7, 8];
            let first = sha256_rounds(state, &words, 0, &K);
            assert_ne!(first, state);
            let resumed = sha256_rounds(first, &words, 14, &BLOCK_CONSTANTS);
            assert_ne!(resumed, first);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn engine_with(name: &str) -> TtsEngine {
        TtsEngine::new(name, "", "", "+0%")
    }

    fn fake_runner(
        calls: &Cell<usize>,
        result: Result<(String, Vec<u8>), String>,
    ) -> impl FnMut(EngineKind) -> Result<(String, Vec<u8>), String> + '_ {
        move |_kind| {
            calls.set(calls.get() + 1);
            result.clone()
        }
    }

    #[test]
    fn prepare_text_strips_markdown_and_list_markers() {
        let raw = "# Title\r\n\r\n\x60\x60\x60python\r\nprint(1)\r\n\x60\x60\x60\r\n1. **Hello** _world_!\r\n– this is a test (这是注释)\r\n";
        assert_eq!(
            prepare_text(raw, 110.0),
            "Title print(1) Hello world ! – this is a test"
        );
    }

    #[test]
    fn prepare_text_keeps_only_lines_with_english() {
        let raw = "这是中文\n\nNo english here 123\n**Good line**";
        assert_eq!(prepare_text(raw, 110.0), "No english here 123 Good line");
    }

    #[test]
    fn prepare_text_returns_empty_for_nothing_to_read() {
        assert_eq!(prepare_text("中文\n123 456", 110.0), "");
        assert_eq!(prepare_text("", 110.0), "");
    }

    #[test]
    fn trim_to_seconds_keeps_short_texts_and_uses_min_budget() {
        assert_eq!(trim_to_seconds("one two three", 1.0), "one two three");
        // max_seconds 向上取 15 秒 → 36 词预算
        let text = (1..=40)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(word_count(&trim_to_seconds(&text, 5.0)), 36);
    }

    #[test]
    fn trim_to_seconds_cuts_at_sentence_end_when_late_enough() {
        // 前 28 词后是句号（位于截断稿 60% 之后），预算 36 词时保留到句号
        let mut words: Vec<String> = (1..=28).map(|i| format!("w{i}")).collect();
        words.push("end.".to_owned());
        words.push("Then".to_owned());
        words.extend((1..=30).map(|i| format!("t{i}")));
        let trimmed = trim_to_seconds(&words.join(" "), 10.0);
        let expected = format!(
            "{} end.",
            (1..=28)
                .map(|i| format!("w{i}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        assert_eq!(trimmed, expected);
        assert_eq!(word_count(&trimmed), 29);
    }

    #[test]
    fn trim_to_seconds_cuts_mid_sentence_when_boundary_too_early() {
        let mut words: Vec<String> = (1..=5).map(|i| format!("w{i}")).collect();
        words.push("end.".to_owned());
        words.extend((1..=60).map(|i| format!("t{i}")));
        let text = words.join(" ");
        let trimmed = trim_to_seconds(&text, 10.0);
        // 预算 36 词，句号在第 6 词后（< 60%），直接按词数截断
        assert_eq!(word_count(&trimmed), 36);
        assert!(trimmed.starts_with("w1 w2 w3 w4 w5 end. t1"));
    }

    #[test]
    fn enabled_respects_off_switches() {
        assert!(engine_with("auto").enabled());
        assert!(engine_with(" Edge ").enabled());
        for name in ["off", "none", "disable", "disabled"] {
            assert!(!engine_with(name).enabled());
        }
        let engine = engine_with("off");
        assert_eq!(
            engine.synthesize("hello there", 110.0),
            Err("TTS 已在配置里关闭".to_owned())
        );
        assert_eq!(engine.last_error().as_deref(), Some("TTS 已在配置里关闭"));
    }

    #[test]
    fn synthesize_rejects_text_without_english() {
        let engine = engine_with("auto");
        assert_eq!(
            engine.synthesize("中文 123", 110.0),
            Err("没有可朗读的英文文本".to_owned())
        );
        assert_eq!(engine.last_error().as_deref(), Some("没有可朗读的英文文本"));
    }

    #[test]
    fn engine_order_follows_config() {
        assert_eq!(
            engine_order_for("auto", false),
            vec![EngineKind::Edge, EngineKind::Sapi]
        );
        assert_eq!(engine_order_for("edge", false), vec![EngineKind::Edge]);
        assert_eq!(engine_order_for("local", false), vec![EngineKind::OpenAi]);
        assert_eq!(engine_order_for("openai", false), vec![EngineKind::OpenAi]);
        for name in ["sapi", "system", "windows"] {
            assert_eq!(engine_order_for(name, false), vec![EngineKind::Sapi]);
        }
        assert_eq!(engine_order_for("auto", true), vec![EngineKind::Android]);
    }

    #[test]
    fn cache_is_reused_and_evicted_at_limit() {
        let engine = engine_with("auto");
        let calls = Cell::new(0);
        let mut run = fake_runner(&calls, Ok(("mp3".to_owned(), vec![1, 2, 3])));
        for i in 0..CACHE_LIMIT {
            assert!(engine
                .synthesize_prepared(&format!("cache test {i}"), 110.0, &mut run)
                .is_ok());
        }
        assert_eq!(calls.get(), CACHE_LIMIT);
        assert_eq!(engine.state.lock().cache.len(), CACHE_LIMIT);
        // 命中缓存不再合成
        let hit = engine
            .synthesize_prepared("cache test 0", 110.0, &mut run)
            .unwrap();
        assert_eq!(hit, ("mp3".to_owned(), vec![1, 2, 3]));
        assert_eq!(calls.get(), CACHE_LIMIT);
        // 第 17 条触发整体清空
        assert!(engine
            .synthesize_prepared("cache test overflow", 110.0, &mut run)
            .is_ok());
        assert_eq!(calls.get(), CACHE_LIMIT + 1);
        assert_eq!(engine.state.lock().cache.len(), 1);
    }

    #[test]
    fn cache_key_depends_on_voice_rate_duration_and_service() {
        fn key(voice: &str, rate: &str, max_seconds: f64, service: (&str, &str, &str)) -> u64 {
            cache_key(
                "hello",
                voice,
                rate,
                max_seconds,
                service.0,
                service.1,
                service.2,
            )
        }

        let service = ("openai", "http://localhost:8880/v1", "tts-1");
        let local_service = ("local", service.1, service.2);
        let other_endpoint = (service.0, "http://localhost:9999/v1", service.2);
        let other_model = (service.0, service.1, "other-model");
        let base = key("", "+0%", 110.0, service);

        assert_eq!(base, key("", "+0%", 110.0, service));
        assert_ne!(base, key("en-US-GuyNeural", "+0%", 110.0, service));
        assert_ne!(base, key("", "+10%", 110.0, service));
        assert_ne!(base, key("", "+0%", 120.0, service));
        assert_ne!(base, key("", "+0%", 110.0, local_service));
        assert_ne!(base, key("", "+0%", 110.0, other_endpoint));
        assert_ne!(base, key("", "+0%", 110.0, other_model));
    }

    #[test]
    fn failures_join_when_every_engine_fails() {
        let engine = engine_with("auto");
        let calls = Cell::new(0);
        let err = engine
            .synthesize_prepared(
                "hello world",
                110.0,
                |kind: EngineKind| -> Result<(String, Vec<u8>), String> {
                    calls.set(calls.get() + 1);
                    Err(format!("{kind:?} boom"))
                },
            )
            .unwrap_err();
        assert_eq!(err, "edge: Edge boom; sapi: Sapi boom");
        assert_eq!(calls.get(), 2);
        assert_eq!(
            engine.last_error().as_deref(),
            Some("edge: Edge boom; sapi: Sapi boom")
        );
        // 空音频同样按失败处理
        let engine2 = engine_with("sapi");
        let err2 = engine2
            .synthesize_prepared("hello world", 110.0, |_| Ok(("wav".to_owned(), Vec::new())))
            .unwrap_err();
        assert_eq!(err2, "sapi: 返回空音频");
    }

    #[test]
    fn edge_breaker_trips_after_two_failures_and_resets_on_success() {
        let engine = engine_with("auto");
        assert!(!engine.edge_tripped());
        assert_eq!(
            engine.settle_edge(Err("socket closed".to_owned())),
            Err("edge-tts 合成失败: socket closed".to_owned())
        );
        assert!(!engine.edge_tripped());
        assert_eq!(engine.state.lock().edge_failures, 1);
        assert_eq!(
            engine.settle_edge(Err("x".repeat(300))),
            Err(format!("edge-tts 合成失败: {}", "x".repeat(120)))
        );
        assert!(engine.edge_tripped());
        assert_eq!(engine.state.lock().edge_failures, 2);
        // 熔断后 synth_edge 直接改用离线引擎，不再访问网络
        assert_eq!(
            engine.synth_edge("hello world"),
            Err("edge-tts 连续失败，本轮改用离线引擎".to_owned())
        );
        // 成功一次即清零
        assert_eq!(
            engine.settle_edge(Ok(vec![9])).unwrap(),
            ("mp3".to_owned(), vec![9])
        );
        assert!(!engine.edge_tripped());
        assert_eq!(
            engine.settle_edge(Ok(Vec::new())).unwrap_err(),
            "edge-tts 合成失败: edge-tts 返回空音频"
        );
    }

    #[test]
    fn edge_breaker_falls_back_to_sapi_in_auto_mode() {
        let engine = engine_with("auto");
        engine.state.lock().edge_failures = EDGE_FAILURE_LIMIT;
        let calls = Cell::new(0);
        let run = |kind: EngineKind| -> Result<(String, Vec<u8>), String> {
            calls.set(calls.get() + 1);
            match kind {
                EngineKind::Edge => engine
                    .synth_edge("hello world")
                    .map(|_| ("mp3".to_owned(), vec![1])),
                EngineKind::Sapi => Ok(("wav".to_owned(), vec![7])),
                EngineKind::OpenAi => unreachable!(),
                EngineKind::Android => unreachable!(),
            }
        };
        assert_eq!(
            engine
                .synthesize_prepared("hello world", 110.0, run)
                .unwrap(),
            ("wav".to_owned(), vec![7])
        );
        assert_eq!(calls.get(), 2);
        // 熔断期间 edge 失败计数不再增长
        assert_eq!(engine.state.lock().edge_failures, EDGE_FAILURE_LIMIT);
    }

    #[test]
    fn android_engine_reports_unsupported() {
        let engine = engine_with("auto");
        let err = engine.run_engine(EngineKind::Android, "hello").unwrap_err();
        assert_eq!(err, "android 合成异常: 桌面版不支持 android 引擎");
        assert_eq!(
            engine.last_error().as_deref(),
            Some("android 合成异常: 桌面版不支持 android 引擎")
        );
    }

    #[test]
    fn edge_voice_config_normalizes_and_validates() {
        let config = edge_voice_config("", "+0%", "+0%", "+0Hz").unwrap();
        assert_eq!(
            config.voice,
            "Microsoft Server Speech Text to Speech Voice (en-US, AriaNeural)"
        );
        let config =
            edge_voice_config("zh-CN-liaoning-XiaoxiaoNeural", "+0%", "+0%", "+0Hz").unwrap();
        assert_eq!(
            config.voice,
            "Microsoft Server Speech Text to Speech Voice (zh-CN-liaoning, XiaoxiaoNeural)"
        );
        let config = edge_voice_config("Custom Voice", "+0%", "+0%", "+0Hz").unwrap();
        assert_eq!(config.voice, "Custom Voice");
        assert_eq!(
            edge_voice_config("", "+x%", "+0%", "+0Hz"),
            Err("Invalid rate '+x%'.".to_owned())
        );
        assert_eq!(
            edge_voice_config("", "+0%", "loud", "+0Hz"),
            Err("Invalid volume 'loud'.".to_owned())
        );
        assert_eq!(
            edge_voice_config("", "+0%", "+0%", "+0"),
            Err("Invalid pitch '+0'.".to_owned())
        );
    }

    #[test]
    fn ssml_and_config_messages_match_edge_tts() {
        let config = edge_voice_config("en-US-AriaNeural", "+0%", "+0%", "+0Hz").unwrap();
        assert_eq!(
            mkssml(&config, "Hello & <world> \"q\""),
            "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'>\
             <voice name='Microsoft Server Speech Text to Speech Voice (en-US, AriaNeural)'>\
             <prosody pitch='+0Hz' rate='+0%' volume='+0%'>Hello &amp; &lt;world&gt; \"q\"</prosody></voice></speak>"
        );
        assert_eq!(
            ssml_message("ab", "Sun Dec 27 2026 02:55:00 GMT+0000 (Coordinated Universal Time)", "<speak/>"),
            "X-RequestId:ab\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:Sun Dec 27 2026 02:55:00 GMT+0000 (Coordinated Universal Time)Z\r\nPath:ssml\r\n\r\n<speak/>"
        );
        let config_message = speech_config_message("D");
        assert!(config_message.starts_with("X-Timestamp:D\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n{\"context\""));
        assert!(config_message.ends_with("}}}}\r\n"));
        assert_eq!(escape_ssml("a<b>&c\"d\""), "a&lt;b&gt;&amp;c\"d\"");
        assert_eq!(
            remove_incompatible_characters("a\u{0007}b\u{0009}c\u{000b}d\u{001f}e"),
            "a b\tc d e"
        );
    }

    #[test]
    fn split_text_matches_edge_tts_chunk_sizes() {
        let text = (1..=2000)
            .map(|i| format!("word{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let chunks = split_text_by_byte_length(&text, EDGE_MAX_MESSAGE_BYTES);
        assert_eq!(
            chunks.iter().map(String::len).collect::<Vec<_>>(),
            vec![4091, 4088, 4094, 4094, 521]
        );
        assert_eq!(chunks.concat().replace(' ', ""), text.replace(' ', ""));
    }

    #[test]
    fn split_text_respects_entity_boundaries() {
        let text = format!("{} &amp; tail", "x".repeat(4090));
        let chunks = split_text_by_byte_length(&text, EDGE_MAX_MESSAGE_BYTES);
        assert_eq!(chunks.len(), 2);
        assert!(chunks[1].starts_with("&amp;"));
        // 没有空白可切分时整段作为一块
        assert_eq!(split_text_by_byte_length(&"x".repeat(5000), 4096).len(), 1);
    }

    #[test]
    fn text_frames_recognise_turn_end() {
        assert!(text_frame_turn_end("Path:turn.end\r\n\r\n").unwrap());
        assert!(!text_frame_turn_end("X-RequestId:a\r\nPath:audio.metadata\r\n\r\n{}").unwrap());
        assert!(!text_frame_turn_end("Path:turn.start\r\n\r\n").unwrap());
        assert_eq!(
            text_frame_turn_end("Path:weird\r\n\r\n").unwrap_err(),
            "Unknown path received: weird"
        );
        assert!(text_frame_turn_end("no header break").is_err());
    }

    #[test]
    fn binary_frames_append_audio() {
        let header = "Path:audio\r\nContent-Type:audio/mpeg";
        let mut frame = Vec::new();
        frame.extend_from_slice(&(header.len() as u16).to_be_bytes());
        frame.extend_from_slice(header.as_bytes());
        frame.extend_from_slice(&[1, 2, 3]);
        let mut audio = Vec::new();
        append_binary_audio(&frame, &mut audio).unwrap();
        assert_eq!(audio, vec![1, 2, 3]);
        // 无 Content-Type 且无数据：忽略
        let header = "Path:audio";
        let mut frame = Vec::new();
        frame.extend_from_slice(&(header.len() as u16).to_be_bytes());
        frame.extend_from_slice(header.as_bytes());
        append_binary_audio(&frame, &mut audio).unwrap();
        assert_eq!(audio, vec![1, 2, 3]);
        // 头部长度缺失 / 无 Content-Type 却带数据：报错
        assert!(append_binary_audio(&frame[..1], &mut audio).is_err());
        frame.extend_from_slice(&[9]);
        assert!(append_binary_audio(&frame, &mut audio).is_err());
    }

    #[test]
    fn proxy_parsing() {
        assert_eq!(parse_proxy("").unwrap(), None);
        assert_eq!(
            parse_proxy("http://127.0.0.1:7890").unwrap(),
            Some(ProxyConfig {
                host: "127.0.0.1".into(),
                port: 7890,
                auth: None
            })
        );
        let with_auth = parse_proxy("user:pass@proxy.local:3128").unwrap().unwrap();
        assert_eq!(with_auth.port, 3128);
        assert_eq!(with_auth.auth.as_deref(), Some("dXNlcjpwYXNz"));
        assert!(parse_proxy("socks5://127.0.0.1:1080").is_err());
        assert!(parse_proxy("http://:7890").is_err());
    }

    #[test]
    fn connect_url_carries_gec_params() {
        let url = edge_connect_url(0.0);
        assert!(url.starts_with(EDGE_WSS_URL));
        assert!(url.contains("&Sec-MS-GEC-Version=2-143.0.3650.75"));
        assert!(url.contains("&ConnectionId="));
        assert!(url.contains("&Sec-MS-GEC="));
    }

    #[test]
    fn sapi_script_substitutes_rate() {
        let script = SAPI_TTS_SCRIPT.replace("__RATE__", &SAPI_RATE.to_string());
        assert!(script.contains("try { $synth.Rate = 0 } catch { }"));
        assert!(!script.contains("__RATE__"));
        assert!(script.trim_end().ends_with("$synth.Dispose()"));
    }

    #[test]
    fn date_string_matches_python_strftime() {
        use chrono::TimeZone;
        let now = Utc.with_ymd_and_hms(2026, 12, 27, 2, 55, 0).unwrap();
        assert_eq!(
            date_to_string(now),
            "Sun Dec 27 2026 02:55:00 GMT+0000 (Coordinated Universal Time)"
        );
    }

    #[test]
    fn trait_impl_delegates_to_inherent_methods() {
        let engine = engine_with("off");
        assert!(!SpeechSynthesizer::enabled(&engine));
        assert_eq!(
            SpeechSynthesizer::synthesize(&engine, "hello there", 110.0),
            Err("TTS 已在配置里关闭".to_owned())
        );
        assert_eq!(
            SpeechSynthesizer::last_error(&engine).as_deref(),
            Some("TTS 已在配置里关闭")
        );
    }
}
