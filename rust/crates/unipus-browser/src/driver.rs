//! 浏览器驱动抽象。
//!
//! 原项目 19134 行里 `driver.execute_script` 出现 181 次、`find_elements` 64 次，
//! 业务逻辑与 selenium 直接耦合，测试只能靠 MagicMock。这里把业务层需要的全部能力
//! 收敛为一个同步 trait：解析策略、执行器、调度器只依赖它；真实实现走 CDP，
//! 测试用内存假实现（见 `fake` 模块）。

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

pub use crate::error::{DriverError, Result};

/// 元素句柄。只对产生它的驱动有效；切换 frame/window 后旧句柄可能失效（与 WebDriver 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ElementId(pub u64);

impl ElementId {
    /// 哨兵值，供测试与占位使用。
    pub const NONE: ElementId = ElementId(0);
}

/// execute_script / execute_async_script 的参数：普通 JSON 或元素句柄。
#[derive(Debug, Clone)]
pub enum ScriptArg {
    Json(Value),
    Element(ElementId),
}

impl From<Value> for ScriptArg {
    fn from(v: Value) -> Self {
        ScriptArg::Json(v)
    }
}

impl From<ElementId> for ScriptArg {
    fn from(id: ElementId) -> Self {
        ScriptArg::Element(id)
    }
}

impl From<&str> for ScriptArg {
    fn from(s: &str) -> Self {
        ScriptArg::Json(Value::String(s.to_owned()))
    }
}

impl From<bool> for ScriptArg {
    fn from(value: bool) -> Self {
        ScriptArg::Json(Value::Bool(value))
    }
}

impl From<String> for ScriptArg {
    fn from(value: String) -> Self {
        ScriptArg::Json(Value::String(value))
    }
}

/// 脚本返回值：WebDriver 会把 DOM 元素自动包装成 WebElement，这里显式建模。
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptValue {
    Null,
    Json(Value),
    Element(ElementId),
    List(Vec<ScriptValue>),
}

impl ScriptValue {
    /// 转成纯 JSON；元素句柄用 `null` 占位（调用方若需要元素应直接 match）。
    pub fn into_json(self) -> Value {
        match self {
            ScriptValue::Null | ScriptValue::Element(_) => Value::Null,
            ScriptValue::Json(v) => v,
            ScriptValue::List(items) => {
                Value::Array(items.into_iter().map(ScriptValue::into_json).collect())
            }
        }
    }

    /// 期望元素，其它一律 None。
    pub fn into_element(self) -> Option<ElementId> {
        match self {
            ScriptValue::Element(id) => Some(id),
            _ => None,
        }
    }

    /// 期望元素列表，忽略非元素项。
    pub fn into_element_list(self) -> Vec<ElementId> {
        match self {
            ScriptValue::List(items) => items
                .into_iter()
                .filter_map(ScriptValue::into_element)
                .collect(),
            ScriptValue::Element(id) => vec![id],
            _ => Vec::new(),
        }
    }

    /// 期望布尔；WebDriver 的 truthiness 规则（非空即为真）。
    pub fn truthy(&self) -> bool {
        match self {
            ScriptValue::Null => false,
            ScriptValue::Element(_) => true,
            ScriptValue::Json(v) => match v {
                Value::Bool(b) => *b,
                Value::Null => false,
                Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
                Value::String(s) => !s.is_empty(),
                Value::Array(_) | Value::Object(_) => true,
            },
            ScriptValue::List(items) => !items.is_empty(),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            ScriptValue::Json(Value::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ScriptValue::Json(v) => v.as_f64(),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            ScriptValue::Json(v) => v.as_i64(),
            _ => None,
        }
    }
}

impl From<Value> for ScriptValue {
    fn from(value: Value) -> Self {
        ScriptValue::Json(value)
    }
}

impl From<ScriptValue> for Value {
    fn from(v: ScriptValue) -> Self {
        v.into_json()
    }
}

/// frame 定位方式，对应 WebDriver `switch_to.frame` 的全部参数形态。
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// 顶层文档（switch_to.default_content）。
    Default,
    /// 上一级（switch_to.parent_frame）。
    Parent,
    /// 按文档中 iframe 顺序（从 0 开始）。
    Index(usize),
    /// 按 name / id 属性。
    Name(String),
    /// 按元素句柄（iframe / frame 元素）。
    Element(ElementId),
}

/// 元素几何信息（CSS 像素）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 业务层唯一依赖的浏览器能力集合。
///
/// 约定：
/// - 所有方法同步；实现内部自行处理线程安全（`&self`）。
/// - `find_element` 找不到返回 `Ok(None)`，不是错误（对应原项目的 safe_find_element）。
/// - `execute_script` 抛出 JS 异常 → `Err(DriverError::Script)`。
pub trait Driver: Send + Sync {
    // ---------- 导航 ----------
    fn get(&self, url: &str) -> Result<()>;
    fn back(&self) -> Result<()>;
    fn refresh(&self) -> Result<()>;
    fn current_url(&self) -> Result<String>;
    fn title(&self) -> Result<String>;
    fn page_source(&self) -> Result<String>;
    /// 整页 PNG 截图。
    fn screenshot_png(&self) -> Result<Vec<u8>>;

    // ---------- 脚本 ----------
    /// 同步执行 JS，参数通过 `arguments` 访问；返回值可携带元素句柄。
    fn execute_script(&self, script: &str, args: &[ScriptArg]) -> Result<ScriptValue>;
    /// 异步脚本：页面侧调用 `callback`（最后一个参数）结束；超时按 WebDriver 语义报错。
    fn execute_async_script(
        &self,
        script: &str,
        args: &[ScriptArg],
        timeout: Duration,
    ) -> Result<ScriptValue>;
    /// 原始 CDP 命令（替代原项目的 driver.execute_cdp_cmd）。
    fn cdp(&self, method: &str, params: Value) -> Result<Value>;

    // ---------- 元素查找 ----------
    fn find_element(&self, css: &str) -> Result<Option<ElementId>>;
    fn find_elements(&self, css: &str) -> Result<Vec<ElementId>>;
    /// 在容器子树内查找（对应原项目的 container.find_element(By.CSS_SELECTOR, …)）。
    fn find_element_in(&self, scope: ElementId, css: &str) -> Result<Option<ElementId>>;
    fn find_elements_in(&self, scope: ElementId, css: &str) -> Result<Vec<ElementId>>;
    /// 最近的匹配选择器的祖先（不含自身），对应 XPath `ancestor::*[contains(@class, …)][1]`。
    fn find_ancestor(&self, element: ElementId, css: &str) -> Result<Option<ElementId>>;

    // ---------- 元素操作 ----------
    /// 滚动到可见后触发点击（与 WebElement.click 行为一致）。
    fn click(&self, element: ElementId) -> Result<()>;
    fn send_keys(&self, element: ElementId, text: &str) -> Result<()>;
    /// 通过浏览器协议为文件输入框选择一个本地文件。
    fn upload_file(&self, element: ElementId, path: &Path) -> Result<()>;
    fn clear(&self, element: ElementId) -> Result<()>;
    fn attribute(&self, element: ElementId, name: &str) -> Result<Option<String>>;
    fn property(&self, element: ElementId, name: &str) -> Result<Option<Value>>;
    fn is_displayed(&self, element: ElementId) -> Result<bool>;
    fn is_selected(&self, element: ElementId) -> Result<bool>;
    fn is_enabled(&self, element: ElementId) -> Result<bool>;
    fn tag_name(&self, element: ElementId) -> Result<String>;
    fn text(&self, element: ElementId) -> Result<String>;
    fn rect(&self, element: ElementId) -> Result<Rect>;
    /// 父元素（对应 el.parent；顶层返回 None）。
    fn parent(&self, element: ElementId) -> Result<Option<ElementId>>;

    // ---------- frame / 窗口 ----------
    fn switch_to_frame(&self, frame: Frame) -> Result<()>;
    fn switch_to_default_content(&self) -> Result<()>;
    /// 所有窗口句柄（打开顺序）。
    fn window_handles(&self) -> Result<Vec<String>>;
    fn switch_to_window(&self, handle: &str) -> Result<()>;
    fn current_window_handle(&self) -> Result<String>;
    fn close_window(&self) -> Result<()>;

    // ---------- 对话框 ----------
    fn alert_text(&self) -> Result<Option<String>>;
    fn accept_alert(&self) -> Result<()>;
    fn dismiss_alert(&self) -> Result<()>;

    // ---------- Cookie ----------
    /// 当前文档下某 cookie 的值；不存在返回 None。
    fn cookie_value(&self, name: &str) -> Result<Option<String>>;

    // ---------- 超时 ----------
    fn set_page_load_timeout(&self, timeout: Duration);
    fn set_script_timeout(&self, timeout: Duration);

    // ---------- 生命周期 ----------
    /// 关闭浏览器并清理用户数据目录；幂等。
    fn quit(&self);
}

/// 便于在泛型代码里以 `&dyn Driver` 使用。
pub type DynDriver<'a> = &'a dyn Driver;

// 业务模型里的句柄与驱动句柄是同一个 u64：解析策略把驱动句柄存进 Question 时用 `into()`，
// 执行器把 Question 里的句柄交回驱动时也用 `into()`。
impl From<ElementId> for unipus_core::model::ElementId {
    fn from(id: ElementId) -> Self {
        unipus_core::model::ElementId(id.0)
    }
}

impl From<unipus_core::model::ElementId> for ElementId {
    fn from(id: unipus_core::model::ElementId) -> Self {
        ElementId(id.0)
    }
}

impl From<&unipus_core::model::ElementId> for ElementId {
    fn from(id: &unipus_core::model::ElementId) -> Self {
        ElementId(id.0)
    }
}
