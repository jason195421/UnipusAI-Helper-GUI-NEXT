//! UCampusBot 的 Rust 等价物：登录握手、认证状态同步、弹窗监控与环境检查。
//!
//! 对应 Python 版 UnipusAI_Helper.py 18452-19062（UCampusBot / PopupWatcher）。
//! 差异：浏览器由 unipus_browser::launch 直接启动并经 CDP 连接（不依赖 msedgedriver）；
//! GUI 日志队列改为 LogFn 回调；线程事件改为 StopToken；WebDriverWait 改为同步 wait_until。

use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use unipus_browser::{Driver, DriverError, DriverResult, ElementId, ScriptArg};
use unipus_core::config::{Config, DEFAULT_LOGIN_URL, UCLOUD_HOME_URL};
use unipus_strategies::StopToken;

/// 页面加载超时（Python: driver.set_page_load_timeout(45)）。
pub const PAGE_LOAD_TIMEOUT: Duration = Duration::from_secs(45);
/// 脚本执行超时（Python: driver.set_script_timeout(60)）。
pub const SCRIPT_TIMEOUT: Duration = Duration::from_secs(60);
/// 轮询间隔（WebDriverWait 默认 0.5 秒）。
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// U校园主站 origin（登录成功后 url 以此开头）。
pub const UCLOUD_ORIGIN: &str = "https://ucloud.unipus.cn/";
/// 隐藏 navigator.webdriver 的注入脚本（Page.addScriptToEvaluateOnNewDocument）。
pub const NAVIGATOR_WEBDRIVER_JS: &str =
    "Object.defineProperty(navigator, 'webdriver', {get: () => false});";
/// 登录页账号 / 密码输入框。
const USERNAME_SELECTOR: &str = "#username";
const PASSWORD_SELECTOR: &str = "#password";
const AGREEMENT_SELECTOR: &str = "#agreement";
const AGREEMENT_CHECKBOX_SELECTOR: &str = "label.usso-agreements-checkbox .usso-checkbox";
const AGREEMENT_MODAL_BUTTON_SELECTOR: &str = ".usso-modal-agreement .usso-btn-primary";
const LOGIN_BUTTON_SELECTOR: &str = "[id^=\"rc-tabs-\"][id$=\"-panel-1\"] form button";
/// 登录后 Python 用两个绝对 XPath 尝试关闭引导弹窗，这里换成等价的 CSS。
const POST_LOGIN_BUTTON_SELECTORS: [&str; 2] = [
    "body > div:nth-child(3) > div > div:nth-child(2) > div > div:nth-child(2) > div > div > div > div:nth-child(4) > button",
    "body > div:nth-child(4) > div > div > div > div:nth-child(2) > div > div > div:nth-child(4) > div:nth-child(5)",
];

/// 日志回调（替代 print / gui_log_queue）。
pub type LogFn<'a> = &'a dyn Fn(&str);

// ---------------------------------------------------------------------------
// 注入脚本（与 Python 版逐字一致）
// ---------------------------------------------------------------------------

/// UCampusBot._sync_auth_state：把配置里的 token 写入 localStorage / cookie，返回认证来源。
const SYNC_AUTH_STATE_JS: &str = r#"
            const configuredLegacy = arguments[0];
            const configuredJwt = arguments[1];
            const cookieJwt = arguments[2] || '';
            let legacy = null;
            const legacyRaw = localStorage.getItem('__token');
            if (legacyRaw) {
                try { legacy = JSON.parse(legacyRaw); }
                catch (_) { localStorage.removeItem('__token'); }
            }

            let portal = {};
            try { portal = JSON.parse(localStorage.getItem('PORTAL_STATE_PERSISTENT') || '{}') || {}; }
            catch (_) {}

            const liveJwt = legacy && legacy.jwt;
            const portalJwt = portal.Authorization || (portal.tokenInfo && portal.tokenInfo.jwt);
            const existingJwt = liveJwt || portalJwt || cookieJwt || '';
            let jwt = existingJwt || configuredJwt || '';
            let source = liveJwt ? 'legacy' : portalJwt ? 'portal' : cookieJwt ? 'cookie' : configuredJwt ? 'configured' : 'none';

            if (!existingJwt && configuredLegacy) {
                try {
                    legacy = JSON.parse(configuredLegacy);
                    jwt = legacy.jwt || jwt;
                    source = 'configured-legacy';
                    localStorage.setItem('__token', JSON.stringify(legacy));
                } catch (_) {}
            }

            if (jwt) {
                if (!portalJwt) {
                    portal.Authorization = jwt;
                    portal.tokenInfo = Object.assign({}, portal.tokenInfo || {}, {jwt});
                    localStorage.setItem('PORTAL_STATE_PERSISTENT', JSON.stringify(portal));
                }
                if (!cookieJwt) {
                    document.cookie = 'jwt=' + jwt + '; domain=.unipus.cn; path=/; Secure; SameSite=None';
                }
            }

            return {
                source,
                hasLegacy: !!(legacy && legacy.jwt),
                hasPortal: !!(portal.Authorization || (portal.tokenInfo && portal.tokenInfo.jwt))
            };
        "#;

/// UCampusBot._fill_login_input：用原型 setter 写 value 并派发 input / change 事件。
const FILL_LOGIN_INPUT_JS: &str = r#"
            const el = arguments[0], value = arguments[1];
            el.focus();
            const proto = Object.getPrototypeOf(el);
            const desc = Object.getOwnPropertyDescriptor(proto, 'value');
            if (desc && desc.set) { desc.set.call(el, value); } else { el.value = value; }
            el.dispatchEvent(new Event('input', {bubbles: true}));
            el.dispatchEvent(new Event('change', {bubbles: true}));
            return el.value;
        "#;

/// UCampusBot._has_live_auth：cookie 或 localStorage 中是否已有 jwt。
const HAS_LIVE_AUTH_JS: &str = r#"
                let legacy = null;
                let portal = null;
                try { legacy = JSON.parse(localStorage.getItem('__token') || 'null'); } catch (_) {}
                try { portal = JSON.parse(localStorage.getItem('PORTAL_STATE_PERSISTENT') || 'null'); } catch (_) {}
                return !!((legacy && legacy.jwt) ||
                    (portal && (portal.Authorization || (portal.tokenInfo && portal.tokenInfo.jwt))));
            "#;

/// UCampusBot._home_ready：U校园首页已渲染且带认证。
const HOME_READY_JS: &str = r#"
                if (location.hostname !== 'ucloud.unipus.cn') return false;
                let legacy = null;
                let portal = null;
                try { legacy = JSON.parse(localStorage.getItem('__token') || 'null'); } catch (_) {}
                try { portal = JSON.parse(localStorage.getItem('PORTAL_STATE_PERSISTENT') || 'null'); } catch (_) {}
                const loading = document.querySelector('#root-loading');
                const loadingVisible = loading && getComputedStyle(loading).display !== 'none';
                const root = document.querySelector('#root');
                const rendered = !!(root && (root.innerText || '').trim().length > 20);
                const authenticated = !!((legacy && legacy.jwt) ||
                    (portal && (portal.Authorization || (portal.tokenInfo && portal.tokenInfo.jwt))) || arguments[0]);
                return authenticated && rendered && !loadingVisible;
            "#;

/// PopupWatcher._click_known_buttons：在 window 及所有 frame 中点击已知的确认按钮。
const CLICK_KNOWN_BUTTONS_JS: &str = r#"
        function findBtn(w) {
            const selectors = [
                '.know-box .iKnow',
                '.ant-modal-confirm-btns .ant-btn-primary',
                '.system-info-cloud-ok-button'
            ];
            for (let sel of selectors) {
                const b = w.document.querySelector(sel);
                if (b) return b;
            }
            return null;
        }
        function clickBtn(btn) {
            ['mouseover','mousedown','mouseup','click'].forEach(ev => {
                btn.dispatchEvent(new MouseEvent(ev, {bubbles:true}));
            });
            btn.click();
        }
        let btn = findBtn(window);
        if (btn) { clickBtn(btn); return true; }
        for (let i=0; i<window.frames.length; i++) {
            try {
                btn = findBtn(window.frames[i]);
                if (btn) { clickBtn(btn); return true; }
            } catch(e) {}
        }
        return false;
        "#;

/// 会话已死的错误关键字（PopupWatcher._is_session_dead 第一组）。
const SESSION_DEAD_TOKENS: [&str; 13] = [
    "invalid session id",
    "disconnected",
    "not connected to devtools",
    "chrome not reachable",
    "unable to connect",
    "connection refused",
    "session deleted",
    "max retries exceeded",
    "failed to establish a new connection",
    "newconnectionerror",
    "connection aborted",
    "remote end closed connection",
    "浏览器连接已断开",
];
/// 窗口已关闭的错误关键字；此时若已无窗口句柄才算会话死亡。
const WINDOW_GONE_TOKENS: [&str; 4] = [
    "no such window",
    "target window already closed",
    "web view not found",
    "窗口被用户关闭",
];

// ---------------------------------------------------------------------------
// 通用轮询
// ---------------------------------------------------------------------------

/// 反复执行 probe，直到返回 true、超时或被取消；返回是否满足条件。
pub fn wait_until<F>(stop: &StopToken, timeout: Duration, mut probe: F) -> bool
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if probe() {
            return true;
        }
        if stop.is_cancelled() || Instant::now() >= deadline {
            return false;
        }
        stop.wait(POLL_INTERVAL);
    }
}

/// 等待选择器命中一个可见且可用的元素（element_to_be_clickable 的等价物）。
pub fn wait_for_element(
    driver: &dyn Driver,
    stop: &StopToken,
    css: &str,
    timeout: Duration,
) -> Option<ElementId> {
    let mut found = None;
    wait_until(stop, timeout, || {
        found = driver
            .find_element(css)
            .ok()
            .flatten()
            .filter(|el| is_clickable(driver, *el));
        found.is_some()
    });
    found
}

/// 元素可见且可用（忽略驱动错误，视为不可点击）。
pub fn is_clickable(driver: &dyn Driver, element: ElementId) -> bool {
    driver.is_displayed(element).unwrap_or(false) && driver.is_enabled(element).unwrap_or(false)
}

/// 按字符边界截断字符串。
pub fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

fn error_label(error: &DriverError) -> &'static str {
    match error.kind() {
        unipus_browser::FailureKind::WindowClosed => "WindowClosed",
        unipus_browser::FailureKind::TimedOut => "Timeout",
        unipus_browser::FailureKind::Fatal => "Fatal",
        unipus_browser::FailureKind::Retryable => "Retryable",
    }
}

// ---------------------------------------------------------------------------
// 认证状态
// ---------------------------------------------------------------------------

/// _sync_auth_state 的返回值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSyncState {
    pub source: String,
    pub has_legacy: bool,
    pub has_portal: bool,
}

/// 读 cookie jwt（Python: driver.get_cookie("jwt")）。
pub fn cookie_jwt(driver: &dyn Driver) -> String {
    driver
        .cookie_value("jwt")
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// UCampusBot._has_live_auth。
pub fn has_live_auth(driver: &dyn Driver) -> bool {
    if !cookie_jwt(driver).is_empty() {
        return true;
    }
    driver
        .execute_script(HAS_LIVE_AUTH_JS, &[])
        .map(|value| value.truthy())
        .unwrap_or(false)
}

/// UCampusBot._home_ready。
pub fn home_ready(driver: &dyn Driver) -> bool {
    let cookie = cookie_jwt(driver);
    driver
        .execute_script(HOME_READY_JS, &[ScriptArg::from(cookie.as_str())])
        .map(|value| value.truthy())
        .unwrap_or(false)
}

/// UCampusBot._sync_auth_state。
pub fn sync_auth_state(
    driver: &dyn Driver,
    legacy_token: Option<&str>,
    configured_jwt: Option<&str>,
) -> DriverResult<AuthSyncState> {
    let cookie = cookie_jwt(driver);
    let value = driver.execute_script(
        SYNC_AUTH_STATE_JS,
        &[
            ScriptArg::from(legacy_token.unwrap_or_default().to_owned()),
            ScriptArg::from(serde_json::Value::String(
                configured_jwt.unwrap_or_default().to_owned(),
            )),
            ScriptArg::from(cookie.as_str()),
        ],
    )?;
    let object = value.into_json();
    Ok(AuthSyncState {
        source: object
            .get("source")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned(),
        has_legacy: object
            .get("hasLegacy")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        has_portal: object
            .get("hasPortal")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

/// UCampusBot.anti_anti_cheat：等待实时凭据 → 同步认证 → 打开 U校园首页 → 再次同步。
pub fn anti_anti_cheat(
    driver: &dyn Driver,
    config: &Config,
    stop: &StopToken,
    log: LogFn<'_>,
) -> Result<AuthSyncState, LoginError> {
    let auth = config.auth_token();
    if !config.token_full.trim().is_empty() && auth.jwt.is_none() {
        log(" 配置的 token_full 格式无效，改用本次登录会话");
    }

    if !wait_until(stop, Duration::from_secs(45), || has_live_auth(driver)) {
        match auth.jwt.as_deref() {
            None => return Err(LoginError::Timeout("未检测到实时登录凭据（45 秒）".into())),
            Some(_) => log(" 未检测到实时登录凭据，使用配置中的 token"),
        }
    }

    let state = sync_auth_state(driver, auth.legacy_json.as_deref(), auth.jwt.as_deref())?;
    log(&format!(" 登录认证来源: {}", state.source));

    driver.get(UCLOUD_HOME_URL)?;
    if !wait_until(stop, Duration::from_secs(45), || home_ready(driver)) {
        return Err(LoginError::Timeout("U校园首页未在 45 秒内就绪".into()));
    }
    Ok(sync_auth_state(
        driver,
        auth.legacy_json.as_deref(),
        auth.jwt.as_deref(),
    )?)
}

// ---------------------------------------------------------------------------
// 登录
// ---------------------------------------------------------------------------

/// 登录流程错误。
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// 浏览器操作失败。
    #[error("浏览器操作失败: {0}")]
    Driver(#[from] DriverError),
    /// 等待超时。
    #[error("{0}")]
    Timeout(String),
}

/// 登录入口（UCampusBot._login）。
///
/// 返回 false 表示被 stop 取消；失败时记录简短原因并返回错误。
pub fn login(
    driver: &dyn Driver,
    config: &Config,
    stop: &StopToken,
    log: LogFn<'_>,
) -> Result<bool, LoginError> {
    match login_inner(driver, config, stop, log) {
        Ok(result) => Ok(result),
        Err(error) => {
            if stop.is_cancelled() {
                return Ok(false);
            }
            let message = error.to_string();
            log(&format!(" 登录执行流阻断: {}", truncate(&message, 50)));
            tracing::error!("详细错误: {message}");
            Err(error)
        }
    }
}

/// 进入登录页后的分支：出现账号表单，或检测到已有会话。
enum Entry {
    Form(ElementId),
    ReusedSession,
}

fn login_inner(
    driver: &dyn Driver,
    config: &Config,
    stop: &StopToken,
    log: LogFn<'_>,
) -> Result<bool, LoginError> {
    let login_url = if config.url.trim().is_empty() {
        DEFAULT_LOGIN_URL
    } else {
        config.url.as_str()
    };
    driver.get(login_url)?;

    let entry = match wait_for_element(driver, stop, USERNAME_SELECTOR, Duration::from_secs(8)) {
        Some(element) => Entry::Form(element),
        None => {
            let current = driver.current_url().unwrap_or_default();
            if current.starts_with(UCLOUD_ORIGIN) {
                if !wait_until(stop, Duration::from_secs(45), || has_live_auth(driver)) {
                    return Err(LoginError::Timeout(
                        "检测到 U校园 会话但未取得登录凭据（45 秒）".into(),
                    ));
                }
                log(" 检测到已有 U校园 登录会话，继续使用当前会话。");
                Entry::ReusedSession
            } else if login_url != DEFAULT_LOGIN_URL {
                log(" 登录地址未显示账号表单，正在使用兼容登录入口...");
                driver.get(DEFAULT_LOGIN_URL)?;
                wait_for_element(driver, stop, USERNAME_SELECTOR, Duration::from_secs(120))
                    .map(Entry::Form)
                    .ok_or_else(|| {
                        LoginError::Timeout("兼容登录入口未显示账号输入框（120 秒）".into())
                    })?
            } else {
                return Err(LoginError::Timeout("登录页未显示账号输入框（8 秒）".into()));
            }
        }
    };

    if let Entry::Form(username) = entry {
        let password =
            wait_for_element(driver, stop, PASSWORD_SELECTOR, Duration::from_secs(20))
                .ok_or_else(|| LoginError::Timeout("登录页未显示密码输入框（20 秒）".into()))?;
        if !fill_login_input(driver, username, &config.username, "账号", log)
            || !fill_login_input(driver, password, &config.password, "密码", log)
        {
            return Err(LoginError::Timeout("账号或密码写入失败".into()));
        }

        if let Some(agreement) = driver.find_element(AGREEMENT_SELECTOR)? {
            if !driver.is_selected(agreement)? {
                if let Some(checkbox) = wait_for_element(
                    driver,
                    stop,
                    AGREEMENT_CHECKBOX_SELECTOR,
                    Duration::from_secs(20),
                ) {
                    driver.click(checkbox)?;
                }
            }
        }
        if let Some(button) = wait_for_element(
            driver,
            stop,
            AGREEMENT_MODAL_BUTTON_SELECTOR,
            Duration::from_secs(20),
        ) {
            driver.click(button)?;
            log(" 已确认服务协议与隐私政策");
        }

        let login_button =
            wait_for_element(driver, stop, LOGIN_BUTTON_SELECTOR, Duration::from_secs(20))
                .ok_or_else(|| LoginError::Timeout("登录按钮不可用（20 秒）".into()))?;
        driver.click(login_button)?;
        log(" 如果遇到验证码，请在弹出的浏览器中手动进行人机验证。");
        log("【等待】正在智能轮询登录状态...");
        let landed = wait_until(stop, Duration::from_secs(120), || {
            driver
                .current_url()
                .map(|url| url.starts_with(UCLOUD_ORIGIN))
                .unwrap_or(false)
        });
        if !landed {
            return Err(LoginError::Timeout("登录后 120 秒内未跳转到 U校园".into()));
        }
    }

    anti_anti_cheat(driver, config, stop, log)?;

    for selector in POST_LOGIN_BUTTON_SELECTORS {
        if let Some(button) = wait_for_element(driver, stop, selector, Duration::from_secs(5)) {
            let _ = driver.click(button);
        }
    }

    log(" 登录验证握手成功！");
    Ok(true)
}

/// UCampusBot._fill_login_input：先用 JS 原型 setter 写入，失败再退回键盘输入并校验。
pub fn fill_login_input(
    driver: &dyn Driver,
    element: ElementId,
    value: &str,
    label: &str,
    log: LogFn<'_>,
) -> bool {
    let written = driver
        .execute_script(
            FILL_LOGIN_INPUT_JS,
            &[ScriptArg::from(element), ScriptArg::from(value)],
        )
        .map_err(|error| log(&format!("  {label}写入异常: {}", error_label(&error))))
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned));

    if written.as_deref() == Some(value) {
        return true;
    }

    let typed = driver
        .click(element)
        .and_then(|()| driver.clear(element))
        .and_then(|()| driver.send_keys(element, value))
        .and_then(|()| driver.property(element, "value"));
    match typed {
        Ok(Some(serde_json::Value::String(readback))) if readback == value => true,
        Ok(_) => {
            log(&format!("  {label}写入校验失败"));
            false
        }
        Err(error) => {
            log(&format!("  {label}键盘写入异常: {}", error_label(&error)));
            false
        }
    }
}

// ---------------------------------------------------------------------------
// 浏览器启动后的固定设置
// ---------------------------------------------------------------------------

/// 启动后依次尝试的后台保活设置；返回被跳过的项名称。
///
/// 对应 UCampusBot._apply_background_keepalive：焦点保活、活跃生命周期、后台可见性守卫。
pub fn apply_background_keepalive(driver: &dyn Driver, guard_js: &str) -> Vec<&'static str> {
    let steps: [(&'static str, &str, serde_json::Value); 3] = [
        (
            "焦点保活",
            "Emulation.setFocusEmulationEnabled",
            serde_json::json!({"enabled": true}),
        ),
        (
            "活跃生命周期",
            "Page.setWebLifecycleState",
            serde_json::json!({"state": "active"}),
        ),
        (
            "后台可见性守卫",
            "Page.addScriptToEvaluateOnNewDocument",
            serde_json::json!({"source": guard_js}),
        ),
    ];
    let mut skipped = Vec::new();
    for (label, method, params) in steps {
        if let Err(error) = driver.cdp(method, params) {
            tracing::debug!("{label}设置跳过: {}", truncate(&error.to_string(), 100));
            skipped.push(label);
        }
    }
    skipped
}

/// 在 PATH 中查找可执行文件（Windows 自动补 .exe）。
pub fn find_on_path(program: &str) -> Option<PathBuf> {
    let candidates: Vec<PathBuf> =
        if cfg!(windows) && !program.to_ascii_lowercase().ends_with(".exe") {
            vec![PathBuf::from(format!("{program}.exe"))]
        } else {
            vec![PathBuf::from(program)]
        };
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| {
                candidates
                    .iter()
                    .map(|name| dir.join(name))
                    .find(|p| p.is_file())
            })
            .find(|hit| hit.is_some())
            .flatten()
    })
}

// ---------------------------------------------------------------------------
// PopupWatcher
// ---------------------------------------------------------------------------

/// 弹窗监控：后台线程每 1.5 秒点击一次已知确认按钮，浏览器会话失效时自动停止。
pub struct PopupWatcher {
    driver: Arc<dyn Driver>,
    stop: StopToken,
    log: Arc<dyn Fn(&str) + Send + Sync>,
    handle: Option<JoinHandle<()>>,
}

impl PopupWatcher {
    pub fn new(driver: Arc<dyn Driver>) -> Self {
        Self::with_logger(driver, Arc::new(|_| {}))
    }

    pub fn with_logger(driver: Arc<dyn Driver>, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        Self {
            driver,
            stop: StopToken::new(),
            log,
            handle: None,
        }
    }

    /// 启动后台线程；重复调用无效果。
    pub fn start(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let driver = Arc::clone(&self.driver);
        let stop = self.stop.clone();
        let log = Arc::clone(&self.log);
        self.handle = Some(
            std::thread::Builder::new()
                .name("popup-watcher".into())
                .spawn(move || {
                    run_loop(driver.as_ref(), &stop, log.as_ref());
                })
                .expect("spawn popup-watcher"),
        );
    }

    /// 停止并等待后台线程退出。
    pub fn stop(&mut self) {
        self.stop.cancel();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub fn is_running(&self) -> bool {
        self.handle
            .as_ref()
            .map(|handle| !handle.is_finished())
            .unwrap_or(false)
    }
}

impl Drop for PopupWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// PopupWatcher.run 的主体，便于在测试中同步调用。
pub fn run_loop(driver: &dyn Driver, stop: &StopToken, log: &dyn Fn(&str)) {
    while !stop.is_cancelled() {
        match driver.execute_script(CLICK_KNOWN_BUTTONS_JS, &[]) {
            Ok(_) => {
                if stop.wait(Duration::from_millis(1500)) {
                    break;
                }
            }
            Err(error) => {
                let message = error.to_string();
                if is_session_dead(&error, driver) {
                    log(&format!(
                        "弹窗监控已停止，浏览器会话不可用: {}",
                        truncate(&message, 120)
                    ));
                    break;
                }
                if stop.is_cancelled() {
                    break;
                }
                log(&format!(
                    "弹窗监控瞬态异常，稍后重试: {}",
                    truncate(&message, 120)
                ));
                if stop.wait(Duration::from_secs(3)) {
                    break;
                }
            }
        }
    }
}

/// PopupWatcher._is_session_dead。
pub fn is_session_dead(error: &DriverError, driver: &dyn Driver) -> bool {
    if matches!(error, DriverError::Disconnected) {
        return true;
    }
    let message = error.to_string();
    let lowered = message.to_lowercase();
    if SESSION_DEAD_TOKENS
        .iter()
        .any(|token| lowered.contains(token))
    {
        return true;
    }
    if error.is_window_closed()
        || WINDOW_GONE_TOKENS
            .iter()
            .any(|token| lowered.contains(token))
    {
        return driver
            .window_handles()
            .map(|handles| handles.is_empty())
            .unwrap_or(true);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use unipus_browser::fake::FakeDriver;
    use unipus_browser::{ScriptArg, ScriptValue};

    fn no_log(_: &str) {}

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("abcdef", 3), "abc");
        assert_eq!(truncate("登录验证握手成功", 4), "登录验证");
        assert_eq!(truncate("短", 10), "短");
    }

    #[test]
    fn wait_for_element_returns_clickable_element() {
        let driver = FakeDriver::new();
        let stop = StopToken::new();
        assert!(wait_for_element(&driver, &stop, "#username", Duration::from_millis(50)).is_none());

        let element = driver.add_element(
            "#username",
            unipus_browser::fake::FakeElement::new("input", ""),
        );
        assert_eq!(
            wait_for_element(&driver, &stop, "#username", Duration::from_secs(1)),
            Some(element)
        );
    }

    #[test]
    fn fill_login_input_prefers_js_and_falls_back_to_typing() {
        let mut driver = FakeDriver::new();
        driver.on_script(|script, args| {
            if script.contains("getOwnPropertyDescriptor") {
                return Ok(match &args[1] {
                    ScriptArg::Json(value) => ScriptValue::from(value.clone()),
                    ScriptArg::Element(_) => ScriptValue::Null,
                });
            }
            Ok(ScriptValue::Null)
        });
        let element = driver.add_element(
            "#username",
            unipus_browser::fake::FakeElement::new("input", ""),
        );
        assert!(fill_login_input(&driver, element, "alice", "账号", &no_log));

        let mut driver = FakeDriver::new();
        driver.on_script(|_, _| Ok(ScriptValue::Null));
        let element = driver.add_element(
            "#password",
            unipus_browser::fake::FakeElement::new("input", ""),
        );
        assert!(fill_login_input(
            &driver, element, "secret", "密码", &no_log
        ));
        assert_eq!(
            driver.elements.lock().unwrap()[element.0 as usize - 1].typed,
            "secret"
        );
    }

    #[test]
    fn sync_auth_state_parses_source_flags() {
        let mut driver = FakeDriver::new();
        driver.set_cookie("jwt", "jwt-cookie");
        driver.on_script(|script, _| {
            assert!(script.contains("PORTAL_STATE_PERSISTENT"));
            Ok(ScriptValue::from(serde_json::json!({"source": "configured-legacy", "hasLegacy": true, "hasPortal": false})))
        });
        let state = sync_auth_state(&driver, Some("{\"jwt\":\"a.b.c\"}"), Some("a.b.c")).unwrap();
        assert_eq!(
            state,
            AuthSyncState {
                source: "configured-legacy".into(),
                has_legacy: true,
                has_portal: false
            }
        );
    }

    #[test]
    fn has_live_auth_reads_cookie_or_storage() {
        let driver = FakeDriver::new();
        assert!(!has_live_auth(&driver));
        driver.set_cookie("jwt", "x.y.z");
        assert!(has_live_auth(&driver));
    }

    #[test]
    fn session_dead_detection_follows_python_rules() {
        let driver = FakeDriver::new();
        assert!(is_session_dead(&DriverError::Disconnected, &driver));
        assert!(is_session_dead(
            &DriverError::Other("chrome not reachable".into()),
            &driver
        ));
        assert!(is_session_dead(
            &DriverError::Other("Max Retries Exceeded".into()),
            &driver
        ));
        assert!(!is_session_dead(
            &DriverError::Timeout(Duration::from_secs(1)),
            &driver
        ));
        // 窗口关闭类错误：仍有窗口句柄则不算会话死亡。
        assert!(!is_session_dead(
            &DriverError::Other("no such window".into()),
            &driver
        ));
        driver.windows.lock().unwrap().clear();
        assert!(is_session_dead(
            &DriverError::Other("target window already closed".into()),
            &driver
        ));
    }

    #[test]
    fn popup_loop_stops_on_cancel_or_dead_session() {
        let mut driver = FakeDriver::new();
        let stop = StopToken::new();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let script_hits = std::sync::Arc::clone(&hits);
        driver.on_script(move |_, _| {
            script_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ScriptValue::Null)
        });
        std::thread::scope(|scope| {
            scope.spawn(|| run_loop(&driver, &stop, &no_log));
            let deadline = Instant::now() + Duration::from_secs(2);
            while hits.load(std::sync::atomic::Ordering::SeqCst) == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            stop.cancel();
        });
        assert!(hits.load(std::sync::atomic::Ordering::SeqCst) >= 1);

        let mut driver = FakeDriver::new();
        let logs = std::sync::Mutex::new(Vec::new());
        driver.on_script(|_, _| Err(DriverError::Disconnected));
        run_loop(&driver, &StopToken::new(), &|line| {
            logs.lock().unwrap().push(line.to_owned())
        });
        let logs = logs.lock().unwrap();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].contains("弹窗监控已停止"));
    }
}
