//! 浏览器启动：二进制探测、临时用户目录、命令行参数与进程托管。
//!
//! 对应原项目 `unipus_helper/browser.py` 的 `BrowserSpec::detect_install_path`
//! 与 `UnipusAI_Helper.py::_start_browser`（18564-18635）。
//!
//! 架构差异：原项目经 Selenium（msedgedriver / chromedriver）拉起浏览器；这里直接启动浏览器进程，
//! 用 `--remote-debugging-port=0` 让其自选端口，再从 `<用户目录>/DevToolsActivePort`
//! 读出端口与 WebSocket 路径交给 [`crate::cdp`] 直连。Selenium 层独有的能力
//! （`excludeSwitches`、Edge `prefs`）改由命令行开关与 CDP 注入等价实现，见 [`build_args`]。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use unipus_core::config::Browser;

use crate::error::{DriverError, Result};

/// 录音题所需的浏览器开关（`MIC_BROWSER_ARGS`，UnipusAI_Helper.py 18554-18555）。
pub const MIC_BROWSER_ARGS: &[&str] = &[
    "--use-fake-ui-for-media-stream",
    "--autoplay-policy=no-user-gesture-required",
];

/// 后台保活开关（`KEEPALIVE_BROWSER_ARGS`，18557-18562）：防止后台标签页被节流 / 休眠。
pub const KEEPALIVE_BROWSER_ARGS: &[&str] = &[
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-features=CalculateNativeWinOcclusion,IntensiveWakeUpThrottling,msSleepingTabs",
];

/// 兼容模式开关（`COMPAT_BROWSER_ARGS`，18551-18552）。
///
/// 原项目仅在首次启动失败后把它们作为重试参数；这里按设计常驻，一次启动到位。
pub const COMPAT_BROWSER_ARGS: &[&str] = &[
    "--no-sandbox",
    "--disable-gpu",
    "--disable-dev-shm-usage",
    "--disable-extensions",
];

/// 临时用户目录名前缀（与 Python `tempfile.mkdtemp(prefix='ucampus_')` 一致）。
const PROFILE_DIR_PREFIX: &str = "ucampus_";

/// 浏览器写出的端口文件（相对用户目录）。
const DEVTOOLS_ACTIVE_PORT_FILE: &str = "DevToolsActivePort";

/// 等待 `DevToolsActivePort` 出现的最长时间。
const DEVTOOLS_PORT_TIMEOUT: Duration = Duration::from_secs(30);

/// 轮询 `DevToolsActivePort` 的间隔。
const DEVTOOLS_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// 启动选项。
#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    /// 浏览器，默认 [`Browser::Edge`]。
    pub browser: Browser,
    /// 显式指定的浏览器可执行文件；`None` 时自动探测。
    pub binary_path: Option<PathBuf>,
    /// 临时目录（须已存在），用户目录建在其下；`None` 或不可用时回退到系统临时目录。
    pub temp_dir: Option<PathBuf>,
    /// 追加到命令行末尾的额外参数。
    pub extra_args: Vec<String>,
    /// 无头模式（`--headless=new`）。原项目无此能力，供服务器 / CI 场景使用。
    pub headless: bool,
}

/// 已启动的浏览器进程及其连接信息。
///
/// 丢弃时结束整个进程树并删除临时用户目录
/// （对应原项目 `quit_driver`：`driver.quit()` + `rmtree(profile)`）。
/// 若要把进程交给 [`crate::cdp::CdpDriver`] 托管，请用 [`LaunchedBrowser::into_parts`]。
#[derive(Debug)]
pub struct LaunchedBrowser {
    pub child: Child,
    /// 本次启动使用的临时用户目录（`--user-data-dir`）。
    pub profile_dir: PathBuf,
    /// DevTools 远程调试端口。
    pub port: u16,
    /// 浏览器级 WebSocket 地址，形如 `ws://127.0.0.1:9222/devtools/browser/<id>`。
    pub ws_url: String,
    pub browser: Browser,
}

impl LaunchedBrowser {
    /// 把进程、用户目录、端口与地址移交给调用方。
    ///
    /// 调用后本值不再执行 `Drop`：既不结束进程树，也不删除用户目录，
    /// 相关清理由调用方（如 `CdpDriver::quit`）负责。
    pub fn into_parts(self) -> (Child, PathBuf, u16, String, Browser) {
        // ManuallyDrop 阻止 Drop 运行；随后把非 Copy 字段逐个移出。
        // SAFETY: `this` 永远不会被 Drop，因此对 `child` / `profile_dir` / `ws_url`
        // 各做一次位拷贝后原值不会再被释放，不会出现句柄重复关闭或目录重复删除。
        let this = std::mem::ManuallyDrop::new(self);
        unsafe {
            (
                std::ptr::read(&this.child),
                std::ptr::read(&this.profile_dir),
                this.port,
                std::ptr::read(&this.ws_url),
                this.browser,
            )
        }
    }
}

impl Drop for LaunchedBrowser {
    fn drop(&mut self) {
        terminate(&mut self.child);
        let _ = std::fs::remove_dir_all(&self.profile_dir);
    }
}

/// 结束浏览器进程树：先 `taskkill /T /F` 连子进程一起处理，
/// taskkill 不可用（未安装、无权限）时退回只结束主进程，其子进程会随之退出。
fn terminate(child: &mut Child) {
    if kill_tree(child.id()) || child.kill().is_ok() {
        // 进程已被强制结束，这里只回收退出状态，不会阻塞。
        let _ = child.wait();
    }
}

/// 探测浏览器可执行文件路径（对应 `BrowserSpec.detect_install_path`）。
///
/// 顺序：注册表 App Paths（HKLM / HKCU，各查 64 位与 32 位视图）→ 常见安装目录 → `PATH`。
/// 找不到返回 `None`。
pub fn detect_install_path(browser: Browser) -> Option<PathBuf> {
    if let Some(path) = registered_app_path(browser) {
        return Some(path);
    }
    if let Some(path) = well_known_install_path(browser) {
        return Some(path);
    }
    // 对应 Python `shutil.which`：Windows 上会按 PATHEXT 补扩展名，这里直接找 <目录>/<exe>。
    search_path_for(windows_exe(browser))
}

/// 启动浏览器并等待 DevTools 端口就绪。
///
/// 与 Python `_start_browser` 的差异：
/// - 由本模块直接拉起浏览器进程，不经 driver；
/// - 兼容模式参数常驻（见 [`COMPAT_BROWSER_ARGS`]）；
/// - 新增 `--remote-debugging-port=0`、`--no-first-run`、`--no-default-browser-check`
///   与可选的 `--headless=new`；
/// - 端口文件 30 秒内未出现则结束进程树并返回 [`DriverError::Timeout`]。
pub fn launch(options: &LaunchOptions) -> Result<LaunchedBrowser> {
    let binary = resolve_binary(options)?;
    let profile_dir = create_profile_dir(options.temp_dir.as_deref())?;
    let args = build_args(&profile_dir, options);

    tracing::debug!(
        browser = %display_name(options.browser),
        binary = %binary.display(),
        args = ?args,
        "启动浏览器"
    );

    let mut command = Command::new(&binary);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_console_window(&mut command);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            // 与 Python 一致：启动失败时清理刚建的用户目录（18509-18511）。
            let _ = std::fs::remove_dir_all(&profile_dir);
            return Err(DriverError::Process(format!(
                "启动 {} 失败（{}）",
                display_name(options.browser),
                err
            )));
        }
    };

    match wait_for_devtools_port(&mut child, &profile_dir, DEVTOOLS_PORT_TIMEOUT) {
        Ok((port, ws_path)) => {
            let ws_url = format!("ws://127.0.0.1:{port}{ws_path}");
            tracing::info!(port, ws_url, "浏览器 DevTools 已就绪");
            Ok(LaunchedBrowser {
                child,
                profile_dir,
                port,
                ws_url,
                browser: options.browser,
            })
        }
        Err(err) => {
            // 未就绪：结束进程树、清理用户目录，再把错误交回调用方（对应 Python 的 BaseException 清理）。
            terminate(&mut child);
            let _ = std::fs::remove_dir_all(&profile_dir);
            Err(err)
        }
    }
}

/// 结束整个进程树（`taskkill /PID <pid> /T /F`）。
///
/// `pid` 为 0（System Idle）或 1（System）时直接返回 `false`，不执行任何命令。
/// 返回 `true` 表示 taskkill 执行成功。
pub fn kill_tree(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    #[cfg(windows)]
    {
        let pid_text = pid.to_string();
        let status = Command::new(system_tool("taskkill.exe"))
            .args(["/PID", pid_text.as_str(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        matches!(status, Ok(status) if status.success())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 组装命令行参数，顺序固定：固定开关 → 缓存目录（仅指定了 temp_dir）→ 麦克风 → 保活 → 兼容 →
/// 无头（可选）→ 额外参数。
///
/// 与 Python `_start_browser` 的对应关系：
/// - `--disable-blink-features=AutomationControlled`、`--window-size=1600,1000`、
///   `--user-data-dir`、`--disk-cache-dir`、`--crash-dumps-dir`（18592-18595）：原样；
/// - `excludeSwitches=["enable-automation"]` 无法用命令行表达，`--disable-blink-features`
///   已覆盖其主要效果，`navigator.webdriver` 由 [`crate::cdp`] 连接后注入（Python 18519-18521）；
/// - Edge `prefs` 的“禁用睡眠标签页”由保活开关里的 `--disable-features=msSleepingTabs` 覆盖；
/// - `--remote-debugging-port=0` / `--no-first-run` / `--no-default-browser-check`：
///   替代原先由 Selenium 自动补充的选项。
fn build_args(profile_dir: &Path, options: &LaunchOptions) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::with_capacity(16 + options.extra_args.len());
    args.push(flag("--disable-blink-features=AutomationControlled"));
    args.push(flag("--window-size=1600,1000"));
    args.push(flag("--remote-debugging-port=0"));
    args.push(flag_with_path("--user-data-dir=", profile_dir));
    args.push(flag("--no-first-run"));
    args.push(flag("--no-default-browser-check"));
    // 与 Python 一致（18592-18595）：仅当 temp_dir 存在且是目录时才指定缓存 / 崩溃转储目录。
    if let Some(temp_dir) = options.temp_dir.as_deref().filter(|dir| dir.is_dir()) {
        let cache_dir = temp_dir.join(profile_dir_name(options.browser));
        args.push(flag_with_path("--disk-cache-dir=", &cache_dir));
        args.push(flag_with_path("--crash-dumps-dir=", temp_dir));
    }
    args.extend(MIC_BROWSER_ARGS.iter().map(|a| flag(a)));
    args.extend(KEEPALIVE_BROWSER_ARGS.iter().map(|a| flag(a)));
    args.extend(COMPAT_BROWSER_ARGS.iter().map(|a| flag(a)));
    if options.headless {
        args.push(flag("--headless=new"));
    }
    args.extend(options.extra_args.iter().map(OsString::from));
    args
}

fn resolve_binary(options: &LaunchOptions) -> Result<PathBuf> {
    if let Some(path) = &options.binary_path {
        return Ok(path.clone());
    }
    detect_install_path(options.browser)
        .ok_or_else(|| DriverError::Process(String::from("未找到浏览器可执行文件")))
}

/// 在 `temp_dir`（若有且可用）或系统临时目录下创建唯一的用户目录。
///
/// 对应 Python `tempfile.mkdtemp(prefix='ucampus_', dir=temp_dir or None)`，失败则不带 `dir` 重试。
/// 这里用 `tempfile::Builder::tempdir_in` 取得唯一目录后 `keep()`，目录生命周期交给
/// [`LaunchedBrowser`]（`TempDir` 在 Drop 时会立即删目录，不能直接持有它）。
fn create_profile_dir(temp_dir: Option<&Path>) -> Result<PathBuf> {
    if let Some(base) = temp_dir {
        match make_unique_dir(base) {
            Ok(dir) => return Ok(dir),
            Err(err) => tracing::warn!(
                base = %base.display(),
                error = %err,
                "指定临时目录不可用，回退到系统临时目录"
            ),
        }
    }
    make_unique_dir(&std::env::temp_dir()).map_err(DriverError::Io)
}

fn make_unique_dir(base: &Path) -> std::io::Result<PathBuf> {
    Ok(tempfile::Builder::new()
        .prefix(PROFILE_DIR_PREFIX)
        .tempdir_in(base)?
        .keep())
}

/// 轮询 `<用户目录>/DevToolsActivePort` 直到能解析出端口与路径。
///
/// 浏览器进程提前退出时立即返回 [`DriverError::Process`]，避免白等满超时。
fn wait_for_devtools_port(
    child: &mut Child,
    profile_dir: &Path,
    timeout: Duration,
) -> Result<(u16, String)> {
    let port_file = profile_dir.join(DEVTOOLS_ACTIVE_PORT_FILE);
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(content) = std::fs::read_to_string(&port_file) {
            if let Some(found) = parse_devtools_active_port(&content) {
                return Ok(found);
            }
        }
        if let Some(status) = child.try_wait()? {
            return Err(DriverError::Process(format!(
                "浏览器进程在就绪前退出（{status}）"
            )));
        }
        if Instant::now() >= deadline {
            return Err(DriverError::Timeout(timeout));
        }
        std::thread::sleep(DEVTOOLS_POLL_INTERVAL);
    }
}

/// 解析 `DevToolsActivePort`：第一行端口，第二行浏览器级 WebSocket 路径。
///
/// 文件可能尚未写完（为空或只有一行），此时返回 `None` 让调用方继续轮询。
fn parse_devtools_active_port(content: &str) -> Option<(u16, String)> {
    let mut lines = content.lines().map(str::trim);
    let port = lines.next()?.parse::<u16>().ok()?;
    let ws_path = lines.next()?;
    if ws_path.is_empty() {
        return None;
    }
    Some((port, ws_path.to_string()))
}

// ---------------------------------------------------------------------------
// 安装位置探测
// ---------------------------------------------------------------------------

/// 注册表 App Paths 下的可执行文件（仅 Windows；其他平台返回 `None`）。
#[cfg(windows)]
fn registered_app_path(browser: Browser) -> Option<PathBuf> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY};
    use winreg::RegKey;

    let subkey = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{}",
        windows_exe(browser)
    );
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    // 先查 64 位视图，再用 KEY_WOW64_32KEY 查 32 位视图（Python 只查默认视图）。
    let views = [
        (&hklm, KEY_READ),
        (&hklm, KEY_READ | KEY_WOW64_32KEY),
        (&hkcu, KEY_READ),
        (&hkcu, KEY_READ | KEY_WOW64_32KEY),
    ];
    for (root, flags) in views {
        if let Some(path) = query_app_path(root, flags, &subkey) {
            return Some(path);
        }
    }
    None
}

#[cfg(windows)]
fn query_app_path(root: &winreg::RegKey, flags: u32, subkey: &str) -> Option<PathBuf> {
    let key = root.open_subkey_with_flags(subkey, flags).ok()?;
    // 默认值优先；其次 "Path"（可能是分号分隔的多条，取第一条）。
    for raw in [
        key.get_value::<String, _>("").ok(),
        key.get_value::<String, _>("Path").ok(),
    ]
    .into_iter()
    .flatten()
    {
        let candidate = raw.split(';').next().unwrap_or_default().trim();
        if candidate.is_empty() {
            continue;
        }
        let path = PathBuf::from(candidate);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

#[cfg(not(windows))]
fn registered_app_path(_browser: Browser) -> Option<PathBuf> {
    None
}

/// 常见安装目录（仅 Windows；其他平台返回 `None`）。
#[cfg(windows)]
fn well_known_install_path(browser: Browser) -> Option<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    for raw in well_known_paths(browser) {
        // 存在未定义环境变量的候选直接跳过（Python 的 `if "%" in path: continue`）。
        let Some(path) = expand_env_vars(raw) else {
            continue;
        };
        // %PROGRAMFILES% 与 %PROGRAMW6432% 在 64 位系统上通常相同，去重（Python 同样去重）。
        if seen.contains(&path) {
            continue;
        }
        seen.push(path.clone());
        if path.exists() {
            return Some(path);
        }
    }
    None
}

#[cfg(not(windows))]
fn well_known_install_path(_browser: Browser) -> Option<PathBuf> {
    None
}

/// 候选路径与顺序均与 Python `BrowserSpec.windows_paths` 一致。
#[cfg(windows)]
fn well_known_paths(browser: Browser) -> &'static [&'static str] {
    match browser {
        Browser::Edge => &[
            r"%PROGRAMFILES(X86)%\Microsoft\Edge\Application\msedge.exe",
            r"%PROGRAMFILES%\Microsoft\Edge\Application\msedge.exe",
            r"%PROGRAMW6432%\Microsoft\Edge\Application\msedge.exe",
            r"%LOCALAPPDATA%\Microsoft\Edge\Application\msedge.exe",
        ],
        Browser::Chrome => &[
            r"%PROGRAMFILES%\Google\Chrome\Application\chrome.exe",
            r"%PROGRAMFILES(X86)%\Google\Chrome\Application\chrome.exe",
            r"%PROGRAMW6432%\Google\Chrome\Application\chrome.exe",
            r"%LOCALAPPDATA%\Google\Chrome\Application\chrome.exe",
        ],
    }
}

/// 展开 `%VAR%`（对应 `os.path.expandvars`）。
/// 存在未定义变量时返回 `None`，调用方据此跳过该候选。
#[cfg(windows)]
fn expand_env_vars(raw: &str) -> Option<PathBuf> {
    let mut expanded = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        expanded.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after.find('%')?;
        let value = std::env::var_os(&after[..end])?;
        expanded.push_str(&value.to_string_lossy());
        rest = &after[end + 1..];
    }
    expanded.push_str(rest);
    Some(PathBuf::from(expanded))
}

/// 在 `PATH` 各目录下查找 `exe`（对应 Python 的 `shutil.which`）。
fn search_path_for(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

/// Windows 下不给子进程弹控制台窗口（原项目由 driver 进程托管浏览器，这里直接拉起需自行处理）。
#[cfg(windows)]
fn hide_console_window(command: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
fn hide_console_window(command: &mut Command) -> &mut Command {
    command
}

/// 优先使用 `%SystemRoot%\System32` 下的系统工具，避免被 `PATH` 里的同名程序劫持。
#[cfg(windows)]
fn system_tool(name: &str) -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join(name))
        .unwrap_or_else(|| PathBuf::from(name))
}

fn flag(name: &str) -> OsString {
    OsString::from(name)
}

/// `<prefix><path>`，路径按 OsStr 拼接，非 UTF-8 路径也不会失真。
fn flag_with_path(prefix: &str, path: &Path) -> OsString {
    let mut value = OsString::from(prefix);
    value.push(path.as_os_str());
    value
}

fn windows_exe(browser: Browser) -> &'static str {
    match browser {
        Browser::Edge => "msedge.exe",
        Browser::Chrome => "chrome.exe",
    }
}

/// 磁盘缓存子目录名（Python `BrowserSpec.profile_dir_name`）。
fn profile_dir_name(browser: Browser) -> &'static str {
    match browser {
        Browser::Edge => "edge_cache",
        Browser::Chrome => "chrome_cache",
    }
}

/// 展示名（Python `BrowserSpec.display_name`），用于日志与错误文案。
fn display_name(browser: Browser) -> &'static str {
    match browser {
        Browser::Edge => "Microsoft Edge",
        Browser::Chrome => "Google Chrome",
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn args_as_strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn default_options_use_edge() {
        let options = LaunchOptions::default();
        assert_eq!(options.browser, Browser::Edge);
        assert!(options.binary_path.is_none());
        assert!(options.temp_dir.is_none());
        assert!(options.extra_args.is_empty());
        assert!(!options.headless);
    }

    #[test]
    fn build_args_fixed_prefix_in_order() {
        let options = LaunchOptions::default();
        let args = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        assert_eq!(
            &args[..6],
            &[
                "--disable-blink-features=AutomationControlled",
                "--window-size=1600,1000",
                "--remote-debugging-port=0",
                "--user-data-dir=/tmp/ucampus_x",
                "--no-first-run",
                "--no-default-browser-check",
            ]
        );
    }

    #[test]
    fn build_args_include_mic_keepalive_and_compat() {
        let options = LaunchOptions::default();
        let args = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        for expected in MIC_BROWSER_ARGS
            .iter()
            .chain(KEEPALIVE_BROWSER_ARGS)
            .chain(COMPAT_BROWSER_ARGS)
        {
            assert!(
                args.iter().any(|arg| arg == expected),
                "缺少参数 {expected}"
            );
        }
        assert_eq!(MIC_BROWSER_ARGS.len(), 2);
        assert_eq!(KEEPALIVE_BROWSER_ARGS.len(), 4);
        assert_eq!(COMPAT_BROWSER_ARGS.len(), 4);
    }

    #[test]
    fn build_args_group_order_mic_keepalive_compat() {
        let options = LaunchOptions::default();
        let args = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        let position = |needle: &str| {
            args.iter()
                .position(|arg| arg == needle)
                .unwrap_or_else(|| panic!("缺少 {needle}"))
        };
        assert!(position("--no-default-browser-check") < position(MIC_BROWSER_ARGS[0]));
        assert!(position(MIC_BROWSER_ARGS[1]) < position(KEEPALIVE_BROWSER_ARGS[0]));
        assert!(position(KEEPALIVE_BROWSER_ARGS[3]) < position(COMPAT_BROWSER_ARGS[0]));
    }

    #[test]
    fn build_args_headless_flag_only_when_requested() {
        let mut options = LaunchOptions::default();
        let without = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        assert!(!without.iter().any(|arg| arg == "--headless=new"));

        options.headless = true;
        let with = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        assert!(with.iter().any(|arg| arg == "--headless=new"));
    }

    #[test]
    fn build_args_extra_args_appended_last() {
        let mut options = LaunchOptions {
            extra_args: vec![
                "--proxy-server=127.0.0.1:8080".to_string(),
                "--lang=zh-CN".to_string(),
            ],
            ..LaunchOptions::default()
        };
        let args = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        assert_eq!(args[args.len() - 2..], options.extra_args);

        // 无头标志位于额外参数之前，额外参数始终在最后。
        options.headless = true;
        let args = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        assert_eq!(args[args.len() - 3], "--headless=new");
        assert_eq!(args[args.len() - 2..], options.extra_args);
    }

    #[test]
    fn build_args_cache_dirs_only_with_temp_dir() {
        let temp = tempfile::tempdir().expect("创建临时目录");
        let options = LaunchOptions {
            temp_dir: Some(temp.path().to_path_buf()),
            ..LaunchOptions::default()
        };
        let args = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        let disk_cache = args
            .iter()
            .find(|arg| arg.starts_with("--disk-cache-dir="))
            .expect("应有 --disk-cache-dir");
        assert!(
            disk_cache.ends_with("edge_cache"),
            "Edge 缓存目录名应为 edge_cache: {disk_cache}"
        );
        assert!(args.contains(&format!("--crash-dumps-dir={}", temp.path().display())));

        let options = LaunchOptions::default();
        let args = args_as_strings(&build_args(Path::new("/tmp/ucampus_x"), &options));
        assert!(!args.iter().any(
            |arg| arg.starts_with("--disk-cache-dir=") || arg.starts_with("--crash-dumps-dir=")
        ));
    }

    #[test]
    fn build_args_skips_cache_dirs_when_temp_dir_missing() {
        let profile = Path::new(r"C:\ucampus\ucampus_abc");
        let options = LaunchOptions {
            temp_dir: Some(Path::new(r"C:\definitely\missing\dir").to_path_buf()),
            ..LaunchOptions::default()
        };
        let args = args_as_strings(&build_args(profile, &options));
        assert!(
            !args
                .iter()
                .any(|a| a.starts_with("--disk-cache-dir=") || a.starts_with("--crash-dumps-dir=")),
            "temp_dir 不存在时不应指定缓存目录：{args:?}"
        );
    }

    #[test]
    fn parse_devtools_active_port_reads_port_and_path() {
        assert_eq!(
            parse_devtools_active_port("9222\n/devtools/browser/0f1e-uuid\n"),
            Some((9222, "/devtools/browser/0f1e-uuid".to_string()))
        );
        // 浏览器在 Windows 上写出 CRLF，且可能没有结尾换行。
        assert_eq!(
            parse_devtools_active_port("51234\r\n/devtools/browser/x"),
            Some((51234, "/devtools/browser/x".to_string()))
        );
    }

    #[test]
    fn parse_devtools_active_port_rejects_incomplete_file() {
        assert_eq!(parse_devtools_active_port(""), None);
        assert_eq!(parse_devtools_active_port("9222\n"), None, "路径尚未写出");
        assert_eq!(parse_devtools_active_port("9222"), None);
        assert_eq!(
            parse_devtools_active_port("not-a-port\n/devtools/browser/x"),
            None
        );
        assert_eq!(
            parse_devtools_active_port("99999\n/devtools/browser/x"),
            None,
            "端口超出 u16"
        );
    }

    #[cfg(windows)]
    #[test]
    fn expand_env_vars_matches_python_rules() {
        let temp = expand_env_vars(r"%TEMP%").expect("TEMP 应可展开");
        assert!(
            temp.is_absolute(),
            "展开结果应为绝对路径: {}",
            temp.display()
        );
        assert_eq!(
            expand_env_vars(r"%UNIPUS_UNDEFINED_VAR%"),
            None,
            "未定义变量应跳过"
        );
        assert_eq!(
            expand_env_vars(r"plain\path"),
            Some(PathBuf::from(r"plain\path"))
        );
    }

    #[test]
    fn detect_install_path_edge_never_panics() {
        if let Some(path) = detect_install_path(Browser::Edge) {
            assert!(
                path.is_absolute(),
                "探测结果应为绝对路径: {}",
                path.display()
            );
            assert!(path.exists(), "探测结果应存在: {}", path.display());
        }
    }

    #[test]
    fn detect_install_path_chrome_never_panics() {
        if let Some(path) = detect_install_path(Browser::Chrome) {
            assert!(
                path.is_absolute(),
                "探测结果应为绝对路径: {}",
                path.display()
            );
            assert!(path.exists(), "探测结果应存在: {}", path.display());
        }
    }

    #[test]
    fn kill_tree_rejects_system_pids() {
        assert!(!kill_tree(0));
        assert!(!kill_tree(1));
    }

    #[test]
    fn kill_tree_reports_failure_for_unknown_pid() {
        // 会真正调用 taskkill，但该 pid 不会被任何进程占用。
        assert!(!kill_tree(u32::MAX));
    }

    #[cfg(windows)]
    fn spawn_sleeper() -> Child {
        let mut command = Command::new("cmd.exe");
        command
            .args(["/C", "ping", "-n", "31", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console_window(&mut command);
        command.spawn().expect("启动测试进程")
    }

    #[cfg(windows)]
    #[test]
    fn kill_tree_terminates_real_process_tree() {
        let mut child = spawn_sleeper();
        std::thread::sleep(Duration::from_millis(500));
        if child.try_wait().expect("查询进程状态").is_some() {
            // 环境里 ping 不可用，进程已自行退出；本用例无从验证。
            return;
        }
        let killed = kill_tree(child.id());
        if !killed && child.try_wait().expect("查询进程状态").is_none() {
            // taskkill 被当前环境拒绝（如受限沙箱返回 Access denied），本用例无从验证；
            // 用句柄直接结束进程完成清理。
            eprintln!("taskkill 在当前环境不可用，跳过进程树结束验证");
            terminate(&mut child);
            return;
        }
        assert!(killed, "taskkill 应成功结束进程树");
        assert!(!child.wait().expect("等待进程结束").success());
    }

    /// 当前环境是否允许 taskkill 结束其他进程（受限沙箱会返回 Access denied）。
    #[cfg(windows)]
    fn taskkill_permitted() -> bool {
        let mut child = spawn_sleeper();
        std::thread::sleep(Duration::from_millis(300));
        let permitted = kill_tree(child.id());
        terminate(&mut child);
        permitted
    }

    #[test]
    fn launch_with_missing_binary_cleans_profile_dir() {
        let temp = tempfile::tempdir().expect("创建临时目录");
        let options = LaunchOptions {
            binary_path: Some(temp.path().join("no-such-browser.exe")),
            temp_dir: Some(temp.path().to_path_buf()),
            headless: true,
            ..LaunchOptions::default()
        };

        let err = launch(&options).expect_err("不存在的二进制应返回错误");
        assert!(
            matches!(&err, DriverError::Process(msg) if msg.starts_with("启动 ")),
            "实际错误: {err:?}"
        );
        let leftovers: Vec<_> = std::fs::read_dir(temp.path())
            .expect("读取临时目录")
            .flatten()
            .collect();
        assert!(
            leftovers.is_empty(),
            "启动失败后临时目录应已清空，实际剩余 {} 项",
            leftovers.len()
        );
    }

    #[cfg(windows)]
    #[test]
    fn drop_terminates_process_and_removes_profile_dir() {
        let temp = tempfile::tempdir().expect("创建临时目录");
        let profile_dir = temp.path().join("ucampus_test");
        std::fs::create_dir(&profile_dir).expect("创建用户目录");
        let child = spawn_sleeper();
        let pid = child.id();
        let launched = LaunchedBrowser {
            child,
            profile_dir: profile_dir.clone(),
            port: 0,
            ws_url: String::new(),
            browser: Browser::Edge,
        };
        drop(launched);
        assert!(!profile_dir.exists(), "Drop 后用户目录应被删除");
        if taskkill_permitted() {
            // 进程树已结束：对已不存在的 pid 执行 taskkill 应失败。
            assert!(!kill_tree(pid));
        }
    }

    #[cfg(windows)]
    #[test]
    fn into_parts_hands_over_without_cleanup() {
        let temp = tempfile::tempdir().expect("创建临时目录");
        let profile_dir = temp.path().join("ucampus_test");
        std::fs::create_dir(&profile_dir).expect("创建用户目录");
        let launched = LaunchedBrowser {
            child: spawn_sleeper(),
            profile_dir: profile_dir.clone(),
            port: 9222,
            ws_url: "ws://127.0.0.1:9222/devtools/browser/x".to_string(),
            browser: Browser::Chrome,
        };
        let (mut child, dir, port, ws_url, browser) = launched.into_parts();
        assert_eq!(dir, profile_dir);
        assert!(dir.exists(), "接管后用户目录应仍然存在");
        assert_eq!(port, 9222);
        assert_eq!(ws_url, "ws://127.0.0.1:9222/devtools/browser/x");
        assert_eq!(browser, Browser::Chrome);
        // 接管后进程仍在运行，由调用方负责结束进程树。
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            child.try_wait().expect("查询进程状态").is_none(),
            "接管后进程不应被结束"
        );
        // 清理由调用方负责：taskkill 优先，沙箱里被拒绝时退回句柄结束。
        terminate(&mut child);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!dir.exists());
    }

    /// 端到端：真正以无头模式启动本机 Edge，拿到 DevTools 端口后结束进程并清理用户目录。
    /// 依赖本机已安装浏览器，默认忽略：`cargo test -p unipus-browser -- --ignored`。
    #[test]
    #[ignore = "需要本机安装浏览器，运行: cargo test -p unipus-browser -- --ignored"]
    fn launch_headless_edge_end_to_end() {
        let Some(binary) = detect_install_path(Browser::Edge) else {
            eprintln!("本机未找到 Edge，跳过端到端测试");
            return;
        };
        let temp = tempfile::tempdir().expect("创建临时目录");
        let options = LaunchOptions {
            binary_path: Some(binary),
            temp_dir: Some(temp.path().to_path_buf()),
            headless: true,
            ..LaunchOptions::default()
        };

        let launched = launch(&options).expect("启动浏览器");
        assert!(launched.port > 0);
        assert!(launched.ws_url.starts_with(&format!(
            "ws://127.0.0.1:{}/devtools/browser/",
            launched.port
        )));
        assert!(launched.profile_dir.starts_with(temp.path()));
        assert!(launched
            .profile_dir
            .join(DEVTOOLS_ACTIVE_PORT_FILE)
            .is_file());
        let profile_dir = launched.profile_dir.clone();
        drop(launched);
        assert!(!profile_dir.exists(), "用户目录应在 Drop 后删除");
    }
}
