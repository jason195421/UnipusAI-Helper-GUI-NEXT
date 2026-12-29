//! 浏览器层：`Driver` 抽象、CDP 实现、注入脚本常量与元素级工具。
//!
//! 模块划分：
//! - `driver`：业务层唯一依赖的 trait 与脚本值类型；
//! - `error`：驱动错误及致命性分类；
//! - `cdp`：基于 Chrome DevTools 协议的真实实现（无 msedgedriver 依赖）；
//! - `fake`：内存假驱动，测试用；
//! - `launch`：浏览器二进制探测、临时用户目录、命令行参数与进程托管；
//! - `scripts`：原项目注入到页面的 JS 常量（逐字保留）。

pub mod cdp;
pub mod driver;
pub mod error;
pub mod fake;
pub mod launch;
pub mod scripts;

pub use cdp::CdpDriver;
pub use driver::{Driver, DynDriver, ElementId, Frame, Rect, ScriptArg, ScriptValue};
pub use error::{DriverError, FailureKind, Result as DriverResult};
pub use fake::{FakeDriver, FakeElement};
pub use launch::{detect_install_path, launch, LaunchOptions, LaunchedBrowser};
