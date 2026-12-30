//! 用户配置（对应 Python `Config.from_json` 与 `unipus_helper/settings.py`）。
//!
//! # 与 Python 原版的差异
//!
//! 原版有**两套**互相矛盾的配置清洗逻辑：运行时 `Config.from_json` 几乎原样透传
//! （`bool("false")` 为真、`temperature` 不转换类型），设置页 `settings.normalize_config`
//! 则做类型转换和区间校验。这里合并为唯一一套规则：
//!
//! * 布尔字段统一用 [_as_bool] 的宽松解析（兼容 `true` / `"true"` / `1` / `"yes"`，
//!   而 `"false"` / `"0"` / `"off"` 为假）；
//! * 数值字段做类型转换，转换失败回退默认值，区间越界报错；
//! * 目标正确率在原版是三个独立字段（`target_accuracy` 字符串 + `_min` + `_max`），
//!   这里收拢为一个 [AccuracyRange]；
//! * 文件里未知的键保留在 [`Config::extra`]，保存时原样写回，不会因为升级而丢字段。

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{json, Map, Value};

use crate::error::{Error, IoContext, Result};

/// 默认登录页（`DEFAULT_LOGIN_URL`）。
pub const DEFAULT_LOGIN_URL: &str =
    "https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome";
/// 登录后主页（`UCLOUD_HOME_URL`）。
pub const UCLOUD_HOME_URL: &str = "https://ucloud.unipus.cn/home";

// ---------------------------------------------------------------------------
// 枚举
// ---------------------------------------------------------------------------

/// 浏览器（`unipus_helper/browser.py` 的 `normalize_browser`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Browser {
    #[default]
    Edge,
    Chrome,
}

impl Browser {
    pub fn as_str(self) -> &'static str {
        match self {
            Browser::Edge => "edge",
            Browser::Chrome => "chrome",
        }
    }

    /// 解析配置值，未知值回退到 Edge。
    pub fn parse(raw: &Value) -> Self {
        let text = raw.as_str().unwrap_or_default().trim().to_ascii_lowercase();
        match text.as_str() {
            "chrome" | "google-chrome" | "google chrome" => Browser::Chrome,
            "edge" | "msedge" | "microsoft-edge" | "microsoft edge" => Browser::Edge,
            _ => Browser::Edge,
        }
    }
}

impl fmt::Display for Browser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 录音题跳过策略（`unipus_helper/record_skip.py`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkipRecordMode {
    /// 不跳过（正常作答）。
    #[default]
    Off,
    /// 仅跳过跟读与朗读。
    FollowAloud,
    /// 跳过全部录音题（含自由口语）。
    All,
}

impl SkipRecordMode {
    pub const ALL: [SkipRecordMode; 3] = [
        SkipRecordMode::Off,
        SkipRecordMode::FollowAloud,
        SkipRecordMode::All,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SkipRecordMode::Off => "off",
            SkipRecordMode::FollowAloud => "follow_aloud",
            SkipRecordMode::All => "all",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SkipRecordMode::Off => "不跳过（正常作答）",
            SkipRecordMode::FollowAloud => "仅跳过跟读与朗读",
            SkipRecordMode::All => "跳过全部录音题（含自由口语）",
        }
    }

    /// `normalize_skip_record_mode`：`None` → Off；bool → All/Off；字符串不合法时报错。
    pub fn parse(raw: &Value) -> Result<Self> {
        let value = match raw {
            Value::Null => return Ok(SkipRecordMode::Off),
            Value::Bool(b) => {
                return Ok(if *b {
                    SkipRecordMode::All
                } else {
                    SkipRecordMode::Off
                })
            }
            Value::String(s) => s.trim().to_ascii_lowercase(),
            other => other.to_string().trim().to_ascii_lowercase(),
        };
        if value.is_empty() {
            return Ok(SkipRecordMode::Off);
        }
        Self::ALL
            .into_iter()
            .find(|m| m.as_str() == value)
            .ok_or_else(|| Error::Config("skip_record_mode 必须是 off、follow_aloud 或 all".into()))
    }
}

/// 主题跟随方式（`settings.appearance_preferences`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn parse(raw: &Value) -> Self {
        let text = raw.as_str().unwrap_or_default().trim().to_ascii_lowercase();
        match text.as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        }
    }
}

/// 前端实现（`normalize_ui_backend`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiBackend {
    #[default]
    Qt,
    Layui,
}

impl UiBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            UiBackend::Qt => "qt",
            UiBackend::Layui => "layui",
        }
    }

    pub fn parse(raw: &Value) -> Self {
        match raw.as_str().map(|s| s.trim().to_ascii_lowercase()) {
            Some(s) if s == "layui" => UiBackend::Layui,
            _ => UiBackend::Qt,
        }
    }
}

/// 目标正确率区间（`parse_target_accuracy`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccuracyRange {
    pub low: f64,
    pub high: f64,
}

impl Default for AccuracyRange {
    fn default() -> Self {
        Self {
            low: 100.0,
            high: 100.0,
        }
    }
}

impl AccuracyRange {
    /// 纯字符串形式，如 `"85"` 或 `"80-90"`（`_fmt_number` 规则）。
    pub fn canonical(&self) -> String {
        if self.low == self.high {
            fmt_number(self.low)
        } else {
            format!("{}-{}", fmt_number(self.low), fmt_number(self.high))
        }
    }

    /// 是否要求全对（上下限都是 100）。
    pub fn is_strict(&self) -> bool {
        self.low >= 100.0 && self.high >= 100.0
    }

    /// `parse_target_accuracy`：接受数字或 `"80-90"` / `"85%"` 形式的字符串。
    pub fn parse(raw: &Value) -> Result<Self> {
        if raw.is_null() {
            return Ok(Self::default());
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                return Ok(Self::default());
            }
        }
        if raw.is_boolean() {
            return Err(Error::Config(target_accuracy_error()));
        }
        if let Some(v) = as_f64(raw) {
            return Self::single(v);
        }
        let text = raw
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| raw.to_string());
        let re = target_accuracy_regex();
        let Some(caps) = re.captures(text.trim()) else {
            return Err(Error::Config(target_accuracy_error()));
        };
        let low = caps
            .get(1)
            .and_then(|m| m.as_str().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .ok_or_else(|| Error::Config(TARGET_RANGE_ERROR.into()))?;
        let high = match caps.get(2) {
            Some(m) => m.as_str().parse::<f64>().ok().filter(|v| v.is_finite()),
            None => Some(low),
        }
        .ok_or_else(|| Error::Config(TARGET_RANGE_ERROR.into()))?;
        if !(0.0 <= low && low <= high && high <= 100.0) {
            return Err(Error::Config(TARGET_ORDER_ERROR.into()));
        }
        Ok(Self {
            low: round2(low),
            high: round2(high),
        })
    }

    fn single(v: f64) -> Result<Self> {
        if !v.is_finite() || !(0.0..=100.0).contains(&v) {
            return Err(Error::Config(TARGET_RANGE_ERROR.into()));
        }
        let v = round2(v);
        Ok(Self { low: v, high: v })
    }
}

impl fmt::Display for AccuracyRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical())
    }
}

const TARGET_RANGE_ERROR: &str = "目标正确率必须是 0–100 之间的数值";
const TARGET_ORDER_ERROR: &str = "目标正确率区间需满足 0 ≤ 下限 ≤ 上限 ≤ 100";

fn target_accuracy_error() -> String {
    "目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）".into()
}

fn target_accuracy_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"^\s*(\d+(?:\.\d+)?)\s*%?\s*(?:[-~–—]\s*(\d+(?:\.\d+)?)\s*%?)?\s*$")
            .expect("target_accuracy regex")
    })
}

/// 两位小数四舍五入。
///
/// Python 的 `round(x, 2)` 是按精确十进制做银行家舍入；这里先乘 100 再用
/// `round_ties_even`，对用户输入的 0–100 两位小数结果一致。
fn round2(v: f64) -> f64 {
    (v * 100.0).round_ties_even() / 100.0
}

/// `_fmt_number`：整数不带小数点，否则最多两位小数并去掉尾零。
fn fmt_number(v: f64) -> String {
    let r = round2(v);
    if r.fract() == 0.0 {
        format!("{}", r as i64)
    } else {
        let s = format!("{r:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

// ---------------------------------------------------------------------------
// 登录令牌
// ---------------------------------------------------------------------------

/// 解析后的登录令牌（`_parse_auth_token`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuthToken {
    /// 旧版登录接口需要的整段 JSON（仅当含 `rt/jwt/rtExpire/jwtExpire` 四键时存在）。
    pub legacy_json: Option<String>,
    /// JWT 字符串。
    pub jwt: Option<String>,
}

impl AuthToken {
    /// 是否两部分都没有。
    pub fn is_empty(&self) -> bool {
        self.legacy_json.is_none() && self.jwt.is_none()
    }
}

/// 解析 `token_full`：可以是 JWT、`Bearer xxx`、带引号的 JSON 或 `{jwt, tokenInfo:{jwt}}` 对象。
pub fn parse_auth_token(raw: &Value) -> AuthToken {
    let parsed: Option<&Map<String, Value>> = raw.as_object();
    let mut token = String::new();
    if parsed.is_none() {
        token = match raw {
            Value::Null => String::new(),
            Value::String(s) => s.trim().to_owned(),
            other => other.to_string(),
        };
    }
    for _ in 0..2 {
        if parsed.is_some() || token.is_empty() {
            break;
        }
        match serde_json::from_str::<Value>(&token) {
            Err(_) => {
                let b = token.as_bytes();
                if b.len() >= 2 && b[0] == b[b.len() - 1] && matches!(b[0], b'\'' | b'"') {
                    token = token[1..token.len() - 1].trim().to_owned();
                    continue;
                }
                break;
            }
            Ok(Value::String(s)) => token = s.trim().to_owned(),
            Ok(Value::Object(o)) => {
                // 需要把引用的生命周期延长到函数末尾：重新以 owned 值保存。
                return AuthToken::from_object(&o);
            }
            Ok(_) => break,
        }
    }
    if let Some(obj) = parsed {
        return AuthToken::from_object(obj);
    }
    AuthToken::from_token_text(&token)
}

impl AuthToken {
    fn from_object(obj: &Map<String, Value>) -> Self {
        let token_info = obj.get("tokenInfo");
        let mut jwt = obj
            .get("jwt")
            .or_else(|| obj.get("Authorization"))
            .cloned()
            .filter(|v| !v.is_null() && v.as_str().map_or(true, |s| !s.is_empty()));
        if jwt.is_none() {
            if let Some(info) = token_info.and_then(Value::as_object) {
                jwt = info.get("jwt").cloned().filter(|v| !v.is_null());
            }
        }
        let jwt = match jwt {
            Some(Value::String(mut s)) => {
                if s.to_ascii_lowercase().starts_with("bearer ") {
                    s = s[7..].trim().to_owned();
                }
                if s.split('.').count() == 3 {
                    Some(s)
                } else {
                    return Self::default();
                }
            }
            _ => return Self::default(),
        };
        const LEGACY_KEYS: [&str; 4] = ["rt", "jwt", "rtExpire", "jwtExpire"];
        let legacy_json = LEGACY_KEYS
            .iter()
            .all(|k| obj.contains_key(*k))
            .then(|| Value::Object(obj.clone()).to_string());
        Self { legacy_json, jwt }
    }

    fn from_token_text(token: &str) -> Self {
        let mut token = token;
        if token.to_ascii_lowercase().starts_with("bearer ") {
            token = token[7..].trim();
        }
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() == 3 && parts.iter().all(|p| !p.is_empty()) {
            Self {
                legacy_json: None,
                jwt: Some(token.to_owned()),
            }
        } else {
            Self::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

/// 运行配置。
///
/// 字段与 `config.example.json` 一一对应；`extra` 保存文件中出现但这里未建模的键。
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub url: String,
    pub username: String,
    pub password: String,
    pub token_full: String,
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub temperature: f64,
    pub max_tokens: i64,
    pub tts_engine: String,
    pub tts_voice: String,
    pub tts_proxy: String,
    /// OpenAI 兼容 TTS 服务地址、密钥和模型；本地服务可留空密钥。
    pub tts_base_url: String,
    pub tts_api_key: String,
    pub tts_model: String,
    /// 视频/音频转写服务，支持 local（免 Key）和 openai（需要 Key）。
    pub stt_engine: String,
    pub stt_base_url: String,
    pub stt_api_key: String,
    pub stt_model: String,
    pub screenshot: bool,
    pub browser: Browser,
    pub record_score_threshold: f64,
    pub score_threshold: f64,
    pub target_accuracy: AccuracyRange,
    pub skip_record_mode: SkipRecordMode,
    pub answer_api_enabled: bool,
    pub answer_api_cache: bool,
    pub answer_api_open_id: String,
    pub answer_api_secret: String,
    pub answer_api_host: String,
    /// 官方答案接口超时（秒），限制在 `[5, 120]`。
    pub answer_api_timeout: f64,
    pub update_check: bool,
    /// GUI 调试模式（原版是模块级全局变量 `DEBUG_MODE`）。
    pub debug_mode: bool,
    pub theme_mode: ThemeMode,
    pub animations_enabled: bool,
    pub ui_backend: UiBackend,
    /// 未建模的配置键，保存时原样写回。
    pub extra: BTreeMap<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            url: DEFAULT_LOGIN_URL.into(),
            username: String::new(),
            password: String::new(),
            token_full: String::new(),
            api_key: String::new(),
            base_url: String::new(),
            model: String::new(),
            temperature: 0.3,
            max_tokens: 32_768,
            tts_engine: "auto".into(),
            tts_voice: String::new(),
            tts_proxy: String::new(),
            tts_base_url: String::new(),
            tts_api_key: String::new(),
            tts_model: "tts-1".into(),
            stt_engine: "off".into(),
            stt_base_url: String::new(),
            stt_api_key: String::new(),
            stt_model: "whisper-1".into(),
            screenshot: false,
            browser: Browser::Edge,
            record_score_threshold: 70.0,
            score_threshold: 80.0,
            target_accuracy: AccuracyRange::default(),
            skip_record_mode: SkipRecordMode::Off,
            answer_api_enabled: true,
            answer_api_cache: true,
            answer_api_open_id: String::new(),
            answer_api_secret: String::new(),
            answer_api_host: String::new(),
            answer_api_timeout: 30.0,
            update_check: true,
            debug_mode: false,
            theme_mode: ThemeMode::System,
            animations_enabled: true,
            ui_backend: UiBackend::Qt,
            extra: BTreeMap::new(),
        }
    }
}

impl Config {
    /// 从已解析的 JSON 值构造并校验。
    pub fn from_value(data: &Value) -> Result<Self> {
        let obj = match data.as_object() {
            Some(o) => o,
            None => return Ok(Self::default()),
        };
        let get = |k: &str| obj.get(k).cloned().unwrap_or(Value::Null);

        let cfg = Self {
            url: non_empty_string(&get("url")).unwrap_or_else(|| DEFAULT_LOGIN_URL.into()),
            username: text(&get("username")),
            password: string_or_empty(&get("password")),
            token_full: clean_token(&get("token_full")),
            api_key: text(&get("api_key")),
            base_url: text(&get("base_url")),
            model: text(&get("model")),
            temperature: as_f64_or(&get("temperature"), 0.3),
            max_tokens: as_i64_or(&get("max_tokens"), 32_768),
            tts_engine: non_empty_string(&get("tts_engine")).unwrap_or_else(|| "auto".into()),
            tts_voice: text(&get("tts_voice")),
            tts_proxy: text(&get("tts_proxy")),
            tts_base_url: text(&get("tts_base_url")),
            tts_api_key: text(&get("tts_api_key")),
            tts_model: non_empty_string(&get("tts_model")).unwrap_or_else(|| "tts-1".into()),
            stt_engine: non_empty_string(&get("stt_engine")).unwrap_or_else(|| "off".into()),
            stt_base_url: text(&get("stt_base_url")),
            stt_api_key: text(&get("stt_api_key")),
            stt_model: non_empty_string(&get("stt_model")).unwrap_or_else(|| "whisper-1".into()),
            screenshot: as_bool(&get("screenshot"), false),
            browser: Browser::parse(&get("browser")),
            record_score_threshold: threshold(
                &get("record_score_threshold"),
                70.0,
                "record_score_threshold",
            )?,
            score_threshold: threshold(&get("score_threshold"), 80.0, "score_threshold")?,
            target_accuracy: AccuracyRange::parse(&get("target_accuracy"))?,
            skip_record_mode: SkipRecordMode::parse(&get("skip_record_mode"))?,
            answer_api_enabled: as_bool(&get("answer_api_enabled"), true),
            answer_api_cache: as_bool(&get("answer_api_cache"), true),
            answer_api_open_id: text(&get("answer_api_open_id")),
            answer_api_secret: text(&get("answer_api_secret")),
            answer_api_host: text(&get("answer_api_host")),
            answer_api_timeout: as_f64(&get("answer_api_timeout"))
                .map(|v| v.clamp(5.0, 120.0))
                .unwrap_or(30.0),
            update_check: as_bool(&get("update_check"), true),
            debug_mode: as_bool(&get("debug_mode"), false),
            theme_mode: ThemeMode::parse(&get("theme_mode")),
            animations_enabled: as_bool(&get("animations_enabled"), true),
            ui_backend: UiBackend::parse(&get("ui_backend")),
            extra: extra_keys(obj),
        };
        Ok(cfg)
    }

    /// 从 JSON 文本构造。
    pub fn from_json(text: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(text)?;
        Self::from_value(&value)
    }

    /// 读取配置文件；文件缺失或 JSON 非法都会返回错误。
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).io_ctx(path.display().to_string())?;
        Self::from_json(&text)
    }

    /// 读取配置文件，任何错误都回退到默认值（对应设置页 `load_config` 的 "never raises"）。
    pub fn load_or_default(path: impl AsRef<Path>) -> Self {
        Self::load(path).unwrap_or_default()
    }

    /// 是否已填写账号密码（`is_config_ready`）。
    pub fn is_ready(&self) -> bool {
        !self.username.trim().is_empty() && !self.password.trim().is_empty()
    }

    /// 是否已配置模型接口（`ai_configured`）。
    pub fn ai_configured(&self) -> bool {
        !(self.api_key.is_empty() || self.base_url.is_empty() || self.model.is_empty())
    }

    /// 解析后的登录令牌。
    pub fn auth_token(&self) -> AuthToken {
        parse_auth_token(&Value::String(self.token_full.clone()))
    }

    /// 序列化为 JSON 对象（含 `extra`）。
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        let mut put = |k: &str, v: Value| {
            m.insert(k.to_owned(), v);
        };
        put("username", json!(self.username));
        put("password", json!(self.password));
        put("url", json!(self.url));
        put("api_key", json!(self.api_key));
        put("base_url", json!(self.base_url));
        put("model", json!(self.model));
        put("max_tokens", json!(self.max_tokens));
        put("temperature", json!(self.temperature));
        put("record_score_threshold", json!(self.record_score_threshold));
        put("score_threshold", json!(self.score_threshold));
        put("target_accuracy", json!(self.target_accuracy.canonical()));
        put("skip_record_mode", json!(self.skip_record_mode.as_str()));
        put("token_full", json!(self.token_full));
        put("debug_mode", json!(self.debug_mode));
        put("tts_engine", json!(self.tts_engine));
        put("tts_voice", json!(self.tts_voice));
        put("tts_proxy", json!(self.tts_proxy));
        put("tts_base_url", json!(self.tts_base_url));
        put("tts_api_key", json!(self.tts_api_key));
        put("tts_model", json!(self.tts_model));
        put("stt_engine", json!(self.stt_engine));
        put("stt_base_url", json!(self.stt_base_url));
        put("stt_api_key", json!(self.stt_api_key));
        put("stt_model", json!(self.stt_model));
        put("screenshot", json!(self.screenshot));
        put("answer_api_enabled", json!(self.answer_api_enabled));
        put("answer_api_cache", json!(self.answer_api_cache));
        put("answer_api_open_id", json!(self.answer_api_open_id));
        put("answer_api_secret", json!(self.answer_api_secret));
        put("answer_api_host", json!(self.answer_api_host));
        put("answer_api_timeout", json!(self.answer_api_timeout));
        put("update_check", json!(self.update_check));
        put("theme_mode", json!(self.theme_mode.as_str()));
        put("animations_enabled", json!(self.animations_enabled));
        put("ui_backend", json!(self.ui_backend.as_str()));
        put("browser", json!(self.browser.as_str()));
        for (k, v) in &self.extra {
            m.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Value::Object(m)
    }

    /// 原子写入配置文件（临时文件 + rename，对应 `save_config`）。
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir).io_ctx(dir.display().to_string())?;
            }
        }
        let text = serde_json::to_string_pretty(&self.to_value())?;
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        std::fs::write(&tmp, text).io_ctx(tmp.display().to_string())?;
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e).io_ctx(path.display().to_string());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 路径
// ---------------------------------------------------------------------------

/// 应用数据目录（`unipus_helper/paths.py::_project_root`）。
///
/// 优先 `UNIPUS_DATA_DIR`（必须是绝对路径），否则依次尝试可执行文件所在目录、当前工作目录。
pub fn project_root() -> Result<PathBuf> {
    if let Ok(dir) = std::env::var("UNIPUS_DATA_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            let p = PathBuf::from(shellexpand_tilde(dir));
            if !p.is_absolute() {
                return Err(Error::Config(
                    "UNIPUS_DATA_DIR must be an absolute app-private directory".into(),
                ));
            }
            return Ok(normalize(&p));
        }
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    for candidate in [exe_dir.clone(), std::env::current_dir().ok()] {
        if let Some(dir) = candidate {
            if dir.join("config.json").is_file() {
                return Ok(normalize(&dir));
            }
        }
    }
    let fallback = exe_dir
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| Error::other("无法确定应用数据目录"))?;
    Ok(normalize(&fallback))
}

/// 默认配置文件路径：`<数据目录>/config.json`。
pub fn default_config_path() -> Result<PathBuf> {
    project_root().map(|d| d.join("config.json"))
}

fn normalize(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn shellexpand_tilde(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\"")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest).display().to_string();
        }
    }
    s.to_owned()
}

// ---------------------------------------------------------------------------
// 值解析辅助
// ---------------------------------------------------------------------------

/// `_as_bool`：None → default；bool → 自身；数字 → 非 0；字符串忽略大小写，
/// 空/`none`/`null` → default；`0/false/no/off/disabled/disable` → false；其余 → true。
pub fn as_bool(raw: &Value, default: bool) -> bool {
    match raw {
        Value::Null => default,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0).unwrap_or(default),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            match t.as_str() {
                "" | "none" | "null" => default,
                "0" | "false" | "no" | "off" | "disabled" | "disable" => false,
                _ => true,
            }
        }
        _ => default,
    }
}

/// 数字（bool 视为 0/1，数字字符串也可解析）。
pub fn as_f64(raw: &Value) -> Option<f64> {
    match raw {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn as_f64_or(raw: &Value, default: f64) -> f64 {
    as_f64(raw).unwrap_or(default)
}

/// `int(float(x))`（截断），失败取默认。
fn as_i64_or(raw: &Value, default: i64) -> i64 {
    as_f64(raw).map(|v| v.trunc() as i64).unwrap_or(default)
}

fn threshold(raw: &Value, default: f64, key: &str) -> Result<f64> {
    let v = as_f64(raw).unwrap_or(default);
    if (0.0..=100.0).contains(&v) {
        Ok(v)
    } else {
        Err(Error::Config(format!("{key} 必须是 0–100 之间的分数")))
    }
}

/// `_as_text`：None → ""，其余 `str(value)`（字符串原样）。
fn text(raw: &Value) -> String {
    string_or_empty(raw).trim().to_owned()
}

fn string_or_empty(raw: &Value) -> String {
    match raw {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn non_empty_string(raw: &Value) -> Option<String> {
    match raw {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.trim().to_owned()),
        other => Some(other.to_string().trim().to_owned()),
    }
}

/// `_clean_token`：去掉包裹整段 token 的成对引号。
fn clean_token(raw: &Value) -> String {
    let s = string_or_empty(raw).trim().to_owned();
    let b = s.as_bytes();
    if b.len() >= 2 && b[0] == b[b.len() - 1] && matches!(b[0], b'\'' | b'"') {
        s[1..s.len() - 1].trim().to_owned()
    } else {
        s
    }
}

fn extra_keys(obj: &Map<String, Value>) -> BTreeMap<String, Value> {
    const KNOWN: [&str; 38] = [
        "url",
        "username",
        "password",
        "token_full",
        "api_key",
        "base_url",
        "model",
        "temperature",
        "max_tokens",
        "tts_engine",
        "tts_voice",
        "tts_proxy",
        "tts_base_url",
        "tts_api_key",
        "tts_model",
        "stt_engine",
        "stt_base_url",
        "stt_api_key",
        "stt_model",
        "screenshot",
        "browser",
        "record_score_threshold",
        "score_threshold",
        "target_accuracy",
        "target_accuracy_min",
        "target_accuracy_max",
        "skip_record_mode",
        "answer_api_enabled",
        "answer_api_cache",
        "answer_api_open_id",
        "answer_api_secret",
        "answer_api_host",
        "answer_api_timeout",
        "update_check",
        "debug_mode",
        "theme_mode",
        "animations_enabled",
        "ui_backend",
    ];
    obj.iter()
        .filter(|(k, _)| !KNOWN.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_python() {
        let c = Config::default();
        assert_eq!(c.url, DEFAULT_LOGIN_URL);
        assert_eq!(c.max_tokens, 32_768);
        assert_eq!(c.temperature, 0.3);
        assert_eq!(c.record_score_threshold, 70.0);
        assert_eq!(c.score_threshold, 80.0);
        assert_eq!(c.target_accuracy.canonical(), "100");
        assert_eq!(c.answer_api_timeout, 30.0);
        assert!(c.answer_api_enabled && c.answer_api_cache && c.update_check);
        assert!(!c.is_ready());
        assert!(!c.ai_configured());
    }

    #[test]
    fn bool_parsing_follows_as_bool() {
        assert!(!as_bool(&json!("false"), true));
        assert!(!as_bool(&json!("OFF"), true));
        assert!(as_bool(&json!("1"), false));
        assert!(as_bool(&json!(0.5), false));
        assert!(as_bool(&json!(true), false));
        assert!(as_bool(&json!(null), true));
        assert!(as_bool(&json!("none"), true));
        assert!(as_bool(&json!("anything"), false), "其余字符串一律 true");
    }

    #[test]
    fn numeric_fields_are_coerced() {
        let c = Config::from_json(
            r#"{"temperature":"0.7","max_tokens":"4096.9","answer_api_timeout":3}"#,
        )
        .unwrap();
        assert_eq!(c.temperature, 0.7);
        assert_eq!(c.max_tokens, 4096);
        assert_eq!(c.answer_api_timeout, 5.0);
        let c = Config::from_json(r#"{"temperature":"abc","answer_api_timeout":999}"#).unwrap();
        assert_eq!(c.temperature, 0.3);
        assert_eq!(c.answer_api_timeout, 120.0);
    }

    #[test]
    fn thresholds_are_validated() {
        let err = Config::from_json(r#"{"score_threshold":101}"#).unwrap_err();
        assert!(
            err.to_string().contains("score_threshold 必须是 0–100"),
            "{err}"
        );
        assert!(Config::from_json(r#"{"record_score_threshold":0}"#).is_ok());
        assert!(Config::from_json(r#"{"record_score_threshold":"50"}"#).is_ok());
    }

    #[test]
    fn target_accuracy_forms() {
        let p = |v: Value| AccuracyRange::parse(&v).unwrap().canonical();
        assert_eq!(p(json!(100)), "100");
        assert_eq!(p(json!(85.456)), "85.46");
        assert_eq!(p(json!(" 80-90 ")), "80-90");
        assert_eq!(p(json!("85%")), "85");
        assert_eq!(p(json!("85.5–95.25")), "85.5-95.25");
        assert_eq!(p(json!(null)), "100");
        assert_eq!(p(json!("  ")), "100");
        assert!(AccuracyRange::parse(&json!(true)).is_err());
        assert!(AccuracyRange::parse(&json!(101)).is_err());
        assert!(AccuracyRange::parse(&json!("90-80")).is_err());
        assert!(AccuracyRange::parse(&json!("abc")).is_err());
        assert_eq!(AccuracyRange::parse(&json!("85")).unwrap().low, 85.0);
        assert!(AccuracyRange::parse(&json!("100")).unwrap().is_strict());
        assert!(!AccuracyRange::parse(&json!("99-100")).unwrap().is_strict());
    }

    #[test]
    fn browser_aliases_match_desktop_normalization() {
        assert_eq!(Browser::parse(&json!("chrome")), Browser::Chrome);
        assert_eq!(Browser::parse(&json!("Google Chrome")), Browser::Chrome);
        assert_eq!(Browser::parse(&json!("msedge")), Browser::Edge);
        assert_eq!(Browser::parse(&json!("Microsoft Edge")), Browser::Edge);
        assert_eq!(Browser::parse(&json!("unknown")), Browser::Edge);
    }

    #[test]
    fn skip_record_mode_parsing() {
        assert_eq!(
            SkipRecordMode::parse(&json!(null)).unwrap(),
            SkipRecordMode::Off
        );
        assert_eq!(
            SkipRecordMode::parse(&json!(true)).unwrap(),
            SkipRecordMode::All
        );
        assert_eq!(
            SkipRecordMode::parse(&json!(" FOLLOW_ALOUD ")).unwrap(),
            SkipRecordMode::FollowAloud
        );
        assert!(SkipRecordMode::parse(&json!("sometimes")).is_err());
    }

    #[test]
    fn auth_token_forms() {
        let jwt = "a.b.c";
        let t = parse_auth_token(&json!(jwt));
        assert_eq!(t.jwt.as_deref(), Some(jwt));
        assert!(t.legacy_json.is_none());

        let t = parse_auth_token(&json!(format!("Bearer {jwt}")));
        assert_eq!(t.jwt.as_deref(), Some(jwt));

        let t = parse_auth_token(&json!(format!("\"{jwt}\"")));
        assert_eq!(t.jwt.as_deref(), Some(jwt));

        let obj = json!({"jwt": jwt, "rt": "r", "rtExpire": 1, "jwtExpire": 2});
        let t = parse_auth_token(&json!(obj.to_string()));
        assert_eq!(t.jwt.as_deref(), Some(jwt));
        assert!(t.legacy_json.as_deref().unwrap().contains("rtExpire"));

        let t = parse_auth_token(&json!({"tokenInfo": {"jwt": jwt}, "x": 1}));
        assert_eq!(t.jwt.as_deref(), Some(jwt));
        assert!(t.legacy_json.is_none());

        let t = parse_auth_token(&json!({"jwt": "not-a-jwt"}));
        assert!(t.is_empty());
        assert!(parse_auth_token(&json!("a.b")).is_empty());
    }

    #[test]
    fn extra_keys_round_trip() {
        let src = r#"{"username":"u","password":"p","future_key":{"a":1}}"#;
        let c = Config::from_json(src).unwrap();
        assert!(c.is_ready());
        assert_eq!(c.extra["future_key"]["a"], 1);
        let out = c.to_value();
        assert_eq!(out["future_key"]["a"], 1);
        assert_eq!(out["target_accuracy"], "100");
        assert_eq!(out["max_tokens"], 32768);
        let back = Config::from_value(&out).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn save_is_atomic_and_loadable() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("test-cfg-{}", std::process::id()));
        let path = dir.join("nested").join("config.json");
        let mut c = Config::default();
        c.username = "u".into();
        c.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.username, "u");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
