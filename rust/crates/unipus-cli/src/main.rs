//! 命令行入口：替代 `python UnipusAI_Helper.py` 的命令行用法。
//!
//! 子命令：
//! - `login`：启动浏览器完成 Unipus 登录并打印鉴权状态；
//! - `run`：登录后执行任务处理主流程（由 `unipus_bot::solver` 驱动）；
//! - `config show|set`：查看 / 修改配置文件；
//! - `check-update`：检查 GitHub 发布页是否有新版本；
//! - `probe-api` / `fetch-models`：检测配置中的 OpenAI 兼容接口和模型列表。

use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use unipus_bot::catalog::scan_tasks;
use unipus_bot::catalog_driver::DriverCatalogBrowser;
use unipus_bot::solver::{BatchReport, Solver};
use unipus_bot::ucampus;
use unipus_browser::cdp::CdpDriver;
use unipus_browser::launch::{launch, LaunchOptions};
use unipus_browser::Driver;
use unipus_core::config::{default_config_path, Config};
use unipus_llm::api_probe::{fetch_models, probe_api};
use unipus_llm::http::ReqwestSession;
use unipus_llm::update_check::{check_for_update, DEFAULT_TIMEOUT};
use unipus_strategies::StopToken;

mod bridge;

#[derive(Parser)]
#[command(name = "unipus", version, about = "Unipus AI Helper（Rust 版）")]
struct Cli {
    /// 配置文件路径；默认使用程序目录下的 config.json
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 启动浏览器完成登录，打印当前鉴权状态
    Login,
    /// 登录后处理当前题目页，可传入题目页 URL
    Run {
        /// 题目页 HTTP(S) 地址；省略时等待在浏览器中手动打开页面后按 Enter
        question_url: Option<String>,
    },
    /// 扫描课程目录和单元任务
    Tasks {
        /// 可选的 U 云课程目录 / 播放器 URL；省略时等待手动打开页面
        course_url: Option<String>,
        /// 只扫描当前单元
        #[arg(long)]
        current_unit_only: bool,
    },
    /// 扫描并依次处理课程任务
    Batch {
        /// 可选的 U 云课程目录 / 播放器 URL；省略时等待手动打开页面
        course_url: Option<String>,
        /// 只处理当前单元
        #[arg(long)]
        current_unit_only: bool,
    },
    /// 查看或修改配置
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// 检查新版本
    CheckUpdate,
    /// 检查配置中的 OpenAI 兼容接口
    ProbeApi,
    /// 拉取配置中的 OpenAI 兼容接口模型列表
    FetchModels,
    /// 桌面 Python UI 使用的 JSON-lines Rust 后端
    Bridge,
}

#[derive(Subcommand)]
enum ConfigAction {
    /// 打印配置文件路径与内容（密码、密钥脱敏）
    Show,
    /// 设置单个配置项：config set api_key xxx
    Set { key: String, value: String },
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("错误: {error:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    // The desktop bridge serves pure business operations and must stay available
    // even when the user's persisted application config is incomplete or invalid.
    if let Command::Bridge = &cli.command {
        return bridge::run();
    }
    let config_path = cli
        .config
        .clone()
        .map(Ok)
        .unwrap_or_else(default_config_path)?;
    let config = load_config(&config_path)?;

    match cli.command {
        Command::Login => cmd_login(&config),
        Command::Run { question_url } => cmd_run(&config, question_url.as_deref()),
        Command::Tasks {
            course_url,
            current_unit_only,
        } => cmd_tasks(&config, course_url.as_deref(), current_unit_only, false),
        Command::Batch {
            course_url,
            current_unit_only,
        } => cmd_tasks(&config, course_url.as_deref(), current_unit_only, true),
        Command::Config { action } => cmd_config(action, &config_path, config),
        Command::CheckUpdate => cmd_check_update(),
        Command::ProbeApi => cmd_probe_api(&config),
        Command::FetchModels => cmd_fetch_models(&config),
        Command::Bridge => unreachable!("bridge command was handled before loading config"),
    }
}

/// 读取配置；文件不存在时使用默认值，存在但损坏时报错而不是静默覆盖。
fn load_config(path: &PathBuf) -> Result<Config> {
    if !path.exists() {
        tracing::info!("配置文件不存在，使用默认值: {}", path.display());
        return Ok(Config::default());
    }
    Config::load(path).with_context(|| format!("读取配置失败: {}", path.display()))
}

/// 启动浏览器并建立 CDP 连接，返回 (驱动, 弹窗监控)。浏览器随驱动 `quit()` 一起关闭。
fn open_browser(config: &Config) -> Result<(Arc<dyn Driver>, ucampus::PopupWatcher)> {
    let launched = launch(&LaunchOptions {
        browser: config.browser,
        ..Default::default()
    })
    .context("启动浏览器失败")?;
    let (child, profile_dir, _port, ws_url, _browser) = launched.into_parts();
    let driver = Arc::new(CdpDriver::connect(&ws_url, Some(child), Some(profile_dir))?);
    let watcher = ucampus::PopupWatcher::new(driver.clone());
    Ok((driver, watcher))
}

fn cmd_login(config: &Config) -> Result<ExitCode> {
    let stop = StopToken::new();
    let (driver, _watcher) = open_browser(config)?;
    let log = |line: &str| tracing::info!("{line}");
    match ucampus::login(driver.as_ref(), config, &stop, &log) {
        Ok(true) => {
            let state = ucampus::sync_auth_state(
                driver.as_ref(),
                config.auth_token().legacy_json.as_deref(),
                config.auth_token().jwt.as_deref(),
            )?;
            tracing::info!(
                "登录成功: source={} legacy={} portal={}",
                state.source,
                state.has_legacy,
                state.has_portal
            );
        }
        Ok(false) => tracing::warn!("登录被取消"),
        Err(error) => {
            driver.quit();
            return Err(error).context("登录失败");
        }
    }
    driver.quit();
    Ok(ExitCode::SUCCESS)
}

fn cmd_run(config: &Config, question_url: Option<&str>) -> Result<ExitCode> {
    let question_url = question_url.map(validate_http_url).transpose()?;
    let stop = StopToken::new();
    let (driver, mut watcher) = open_browser(config)?;
    watcher.start();

    let result = (|| -> Result<()> {
        let log = |line: &str| tracing::info!("{line}");
        if !ucampus::login(driver.as_ref(), config, &stop, &log).context("登录失败")? {
            bail!("登录已取消");
        }

        if let Some(url) = question_url.as_deref() {
            tracing::info!("正在打开题目页: {url}");
            driver.get(url).context("打开题目页失败")?;
        } else {
            println!("请在打开的浏览器中导航到需要处理的题目页，然后回到此处按 Enter。输入 q 后按 Enter 可退出。");
            let mut input = String::new();
            io::stdin()
                .read_line(&mut input)
                .context("读取终端输入失败")?;
            if input.trim().eq_ignore_ascii_case("q") {
                bail!("已取消当前任务");
            }
        }

        let current_url = driver.current_url().context("读取当前题目页地址失败")?;
        tracing::info!("开始处理当前页面: {current_url}");
        let solver = Solver::new(driver.clone(), config.clone());
        let report = solver
            .solve_current_page()
            .context("当前题目页未处理完成")?;
        tracing::info!(
            "当前页处理完成：题目 {}，常规答案 {}，特殊处理 {}，提交确认 {}",
            report.question_count,
            report.answered_count,
            report.special_handled_count,
            if report.submitted {
                "成功"
            } else {
                "未执行"
            }
        );
        Ok(())
    })();

    watcher.stop();
    driver.quit();
    result?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_tasks(
    config: &Config,
    course_url: Option<&str>,
    current_unit_only: bool,
    process: bool,
) -> Result<ExitCode> {
    let course_url = course_url.map(validate_http_url).transpose()?;
    let login_stop = StopToken::new();
    let (driver, mut watcher) = open_browser(config)?;
    watcher.start();

    let result = (|| -> Result<()> {
        let log = |line: &str| tracing::info!("{line}");
        if !ucampus::login(driver.as_ref(), config, &login_stop, &log).context("登录失败")? {
            bail!("登录已取消");
        }
        if let Some(url) = course_url.as_deref() {
            tracing::info!("正在打开课程页面: {url}");
            driver.get(url).context("打开课程页面失败")?;
        } else {
            println!("请在打开的浏览器中导航到课程目录或题目页面，然后回到此处按 Enter。输入 q 后按 Enter 可退出。");
            let mut input = String::new();
            io::stdin()
                .read_line(&mut input)
                .context("读取终端输入失败")?;
            if input.trim().eq_ignore_ascii_case("q") {
                bail!("已取消课程任务操作");
            }
        }

        let solver = Solver::new(driver.clone(), config.clone());
        solver.clear_stop();
        let stop = solver.stop_token();
        let mut browser = DriverCatalogBrowser::new(driver.clone(), stop);
        let mut messages = Vec::new();
        let mut tasks = scan_tasks(&mut browser, current_unit_only, &mut messages);
        for message in messages {
            tracing::info!("{message}");
        }
        if tasks.is_empty() {
            bail!("当前页面没有发现可扫描的课程任务");
        }
        tracing::info!("扫描完成，共发现 {} 个任务", tasks.len());
        for (index, task) in tasks.iter().enumerate() {
            tracing::info!("  [{}/{}] {}", index + 1, tasks.len(), task.display);
        }
        if !process {
            return Ok(());
        }

        let report = solver.process_tasks(&mut browser, &mut tasks);
        tracing::info!(
            "批处理结束：完成 {}，待确认 {}，失败 {}，剩余 {}{}{}",
            report.completed,
            report.unconfirmed,
            report.failed,
            report.total.saturating_sub(report.results.len()),
            if report.stopped { "，已停止" } else { "" },
            if report.aborted {
                "，浏览器异常中断"
            } else {
                ""
            },
        );
        for item in report
            .results
            .iter()
            .filter(|item| item.status != unipus_bot::solver::TaskRunStatus::Done)
        {
            tracing::warn!("未完成任务 {}：{}", item.display, item.detail);
        }
        if !batch_succeeded(&report) {
            bail!("批处理未全部完成或确认，请检查日志后重试");
        }
        Ok(())
    })();

    watcher.stop();
    driver.quit();
    result?;
    Ok(ExitCode::SUCCESS)
}

fn batch_succeeded(report: &BatchReport) -> bool {
    report.completed == report.total
        && report.unconfirmed == 0
        && report.failed == 0
        && !report.stopped
        && !report.aborted
}

fn validate_http_url(raw: &str) -> Result<String> {
    let value = raw.trim();
    let url = url::Url::parse(value).context("URL 格式无效")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("URL 必须是带主机名的 HTTP 或 HTTPS 地址");
    }
    Ok(value.to_owned())
}

fn cmd_config(action: ConfigAction, path: &PathBuf, config: Config) -> Result<ExitCode> {
    match action {
        ConfigAction::Show => {
            println!("配置文件: {}", path.display());
            let mut value = config.to_value();
            for key in ["password", "api_key", "answer_api_secret"] {
                if let Some(field) = value.get_mut(key) {
                    if field.as_str().is_some_and(|text| !text.is_empty()) {
                        *field = serde_json::Value::String("******".into());
                    }
                }
            }
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        ConfigAction::Set { key, value } => {
            let mut data = config.to_value();
            let Some(object) = data.as_object_mut() else {
                bail!("配置文件根节点不是对象");
            };
            let parsed: serde_json::Value =
                serde_json::from_str(&value).unwrap_or(serde_json::Value::String(value));
            object.insert(key, parsed);
            let updated = Config::from_value(&data)?;
            updated
                .save(path)
                .with_context(|| format!("保存配置失败: {}", path.display()))?;
            println!("已写入 {}", path.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_check_update() -> Result<ExitCode> {
    let current = env!("CARGO_PKG_VERSION");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let info = runtime.block_on(check_for_update(
        current,
        true,
        &ReqwestSession::default(),
        DEFAULT_TIMEOUT,
        None,
    ));
    match info {
        Some(update) => println!("{}", update.message),
        None => println!("当前已是最新版本（v{current}）"),
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_probe_api(config: &Config) -> Result<ExitCode> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match runtime.block_on(probe_api(
        &ReqwestSession::default(),
        &config.base_url,
        &config.api_key,
        &config.model,
    )) {
        Ok(result) => {
            println!("{}", result.status());
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            eprintln!("{}", error.message);
            Ok(ExitCode::FAILURE)
        }
    }
}

fn cmd_fetch_models(config: &Config) -> Result<ExitCode> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match runtime.block_on(fetch_models(
        &ReqwestSession::default(),
        &config.base_url,
        &config.api_key,
    )) {
        Ok(result) => {
            println!("{}", result.status);
            for model in result.ids {
                println!("{model}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            eprintln!("{}", error.message);
            Ok(ExitCode::FAILURE)
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use unipus_bot::solver::BatchReport;

    use super::{batch_succeeded, validate_http_url, Cli};

    #[test]
    fn validates_question_page_urls() {
        assert_eq!(
            validate_http_url(" https://ucloud.unipus.cn/course/task ").unwrap(),
            "https://ucloud.unipus.cn/course/task"
        );
        assert!(validate_http_url("javascript:alert(1)").is_err());
        assert!(validate_http_url("not a URL").is_err());
    }

    #[test]
    fn parses_scan_and_batch_cli_commands() {
        assert!(Cli::try_parse_from([
            "unipus",
            "tasks",
            "https://ucloud.unipus.cn/course",
            "--current-unit-only"
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["unipus", "batch", "--current-unit-only"]).is_ok());
        assert!(Cli::try_parse_from(["unipus", "probe-api"]).is_ok());
        assert!(Cli::try_parse_from(["unipus", "fetch-models"]).is_ok());
        assert!(Cli::try_parse_from(["unipus", "bridge"]).is_ok());
    }

    #[test]
    fn unconfirmed_or_stopped_batches_return_failure() {
        let mut report = BatchReport {
            total: 1,
            completed: 0,
            unconfirmed: 1,
            failed: 0,
            stopped: false,
            aborted: false,
            results: Vec::new(),
        };
        assert!(!batch_succeeded(&report));

        report.unconfirmed = 0;
        report.completed = 1;
        report.stopped = true;
        assert!(!batch_succeeded(&report));

        report.stopped = false;
        assert!(batch_succeeded(&report));
    }
}
