//! 基于 Chrome DevTools Protocol 的同步浏览器驱动。
//!
//! 连接复用浏览器级 WebSocket，并为页面 target 建立 flattened session。元素句柄只在当前
//! 页面会话内有效，保存为 CDP `objectId`，页面导航或切换窗口时会清空。

use std::{
    collections::HashMap,
    fs,
    net::TcpStream,
    path::{Path, PathBuf},
    process::Child,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use base64::Engine;
use serde_json::{json, Value};
use tungstenite::{stream::MaybeTlsStream, Message, WebSocket};

use crate::{
    driver::{Driver, ElementId, Frame, Rect, ScriptArg, ScriptValue},
    error::{DriverError, Result},
    scripts::RECORD_MIC_BOOTSTRAP_JS,
};

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

// 先把会话和超时复制到局部变量，再借用连接可变访问，避免调用参数求值时产生重叠借用。
macro_rules! cdp_command {
    ($c:expr, $method:expr, $params:expr, None, $timeout:expr $(,)?) => {{
        let timeout = $timeout;
        CdpDriver::command($c, $method, $params, None, timeout)
    }};
    ($c:expr, $method:expr, $params:expr, $session:expr, $timeout:expr $(,)?) => {{
        let session: Option<String> = $session.map(|value| value.to_owned());
        let timeout = $timeout;
        CdpDriver::command($c, $method, $params, session.as_deref(), timeout)
    }};
}
macro_rules! cdp_eval {
    ($c:expr, $expression:expr, $by_value:expr, $timeout:expr $(,)?) => {{
        let timeout = $timeout;
        CdpDriver::evaluate($c, $expression, $by_value, timeout)
    }};
}
macro_rules! cdp_call {
    ($c:expr, $object:expr, $declaration:expr, $args:expr, $by_value:expr, $timeout:expr $(,)?) => {{
        let timeout = $timeout;
        CdpDriver::call($c, $object, $declaration, $args, $by_value, timeout)
    }};
}
macro_rules! cdp_global {
    ($c:expr, $timeout:expr $(,)?) => {{
        let timeout = $timeout;
        CdpDriver::global($c, timeout)
    }};
}
macro_rules! cdp_query {
    ($c:expr, $scope:expr, $selector:expr, $all:expr, $timeout:expr $(,)?) => {{
        let timeout = $timeout;
        CdpDriver::query($c, $scope, $selector, $all, timeout)
    }};
}
macro_rules! cdp_element_call {
    ($c:expr, $element:expr, $declaration:expr, $args:expr, $timeout:expr $(,)?) => {{
        let timeout = $timeout;
        CdpDriver::element_call($c, $element, $declaration, $args, timeout)
    }};
}
macro_rules! cdp_select_window {
    ($c:expr, $target:expr, $timeout:expr $(,)?) => {{
        let timeout = $timeout;
        CdpDriver::select_window($c, $target, timeout)
    }};
}

struct Connection {
    socket: Socket,
    next_id: u64,
    session_id: String,
    target_id: String,
    elements: HashMap<u64, String>,
    next_element: u64,
    contexts: Vec<i64>,
    page_load_timeout: Duration,
    script_timeout: Duration,
    dialog: Option<String>,
    handles: Vec<String>,
}

/// 真实 CDP 驱动。一个实例管理一个浏览器进程和当前页面 target。
pub struct CdpDriver {
    connection: Mutex<Connection>,
    child: Mutex<Option<Child>>,
    profile_dir: Option<PathBuf>,
}

impl CdpDriver {
    /// 连接浏览器级 DevTools WebSocket，并附着到第一个页面 target。
    pub fn connect(
        ws_url: &str,
        child: Option<Child>,
        profile_dir: Option<PathBuf>,
    ) -> Result<Self> {
        let (socket, _) = tungstenite::connect(ws_url)
            .map_err(|error| DriverError::Process(format!("连接 CDP WebSocket 失败: {error}")))?;
        let mut connection = Connection {
            socket,
            next_id: 0,
            session_id: String::new(),
            target_id: String::new(),
            elements: HashMap::new(),
            next_element: 1,
            contexts: Vec::new(),
            page_load_timeout: Duration::from_secs(30),
            script_timeout: Duration::from_secs(30),
            dialog: None,
            handles: Vec::new(),
        };
        let targets = cdp_command!(
            &mut connection,
            "Target.getTargets",
            json!({}),
            None,
            Duration::from_secs(10),
        )?;
        let target = targets["targetInfos"]
            .as_array()
            .and_then(|items| items.iter().find(|v| v["type"] == "page"))
            .ok_or_else(|| DriverError::other("未找到浏览器页面"))?;
        let target_id = target["targetId"]
            .as_str()
            .ok_or_else(|| DriverError::other("CDP 页面缺少 targetId"))?
            .to_owned();
        let attached = cdp_command!(
            &mut connection,
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
            None,
            Duration::from_secs(10),
        )?;
        connection.session_id = attached["sessionId"]
            .as_str()
            .ok_or_else(|| DriverError::other("CDP 附着响应缺少 sessionId"))?
            .to_owned();
        connection.target_id = target_id;
        connection.handles.push(connection.target_id.clone());
        cdp_command!(
            &mut connection,
            "Page.enable",
            json!({}),
            Some(&connection.session_id.clone()),
            Duration::from_secs(10),
        )?;
        Self::install_new_document_scripts(&mut connection, Duration::from_secs(10))?;
        cdp_command!(
            &mut connection,
            "DOM.enable",
            json!({}),
            Some(&connection.session_id.clone()),
            Duration::from_secs(10),
        )?;
        cdp_command!(
            &mut connection,
            "Runtime.enable",
            json!({}),
            Some(&connection.session_id.clone()),
            Duration::from_secs(10),
        )?;
        cdp_command!(
            &mut connection,
            "Network.enable",
            json!({}),
            Some(&connection.session_id.clone()),
            Duration::from_secs(10),
        )?;
        Ok(Self {
            connection: Mutex::new(connection),
            child: Mutex::new(child),
            profile_dir,
        })
    }

    fn command(
        c: &mut Connection,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        c.next_id += 1;
        let id = c.next_id;
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            request["sessionId"] = Value::String(session.to_owned());
        }
        c.socket
            .send(Message::Text(request.to_string().into()))
            .map_err(|_| DriverError::Disconnected)?;
        let started = Instant::now();
        loop {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(DriverError::Timeout(timeout));
            }
            if let MaybeTlsStream::Plain(stream) = c.socket.get_mut() {
                stream.set_read_timeout(Some(remaining))?;
            }
            let message = c.socket.read().map_err(|e| {
                if e.to_string().to_ascii_lowercase().contains("timed out") {
                    DriverError::Timeout(timeout)
                } else {
                    DriverError::Disconnected
                }
            })?;
            let Message::Text(text) = message else {
                continue;
            };
            let value: Value = serde_json::from_str(&text)?;
            if value["method"] == "Page.javascriptDialogOpening" {
                c.dialog = value["params"]["message"].as_str().map(str::to_owned);
            }
            if value["id"].as_u64() != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(DriverError::cdp(
                    method,
                    error["message"].as_str().unwrap_or("未知错误"),
                ));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn session<'a>(c: &'a Connection) -> Option<&'a str> {
        Some(&c.session_id)
    }
    fn context(c: &Connection) -> Option<i64> {
        c.contexts.last().copied()
    }

    fn evaluate(
        c: &mut Connection,
        expression: &str,
        return_by_value: bool,
        timeout: Duration,
    ) -> Result<Value> {
        let mut params = json!({"expression": expression, "returnByValue": return_by_value, "awaitPromise": true});
        if let Some(id) = Self::context(c) {
            params["contextId"] = json!(id);
        }
        let result = cdp_command!(c, "Runtime.evaluate", params, Self::session(c), timeout)?;
        if result["exceptionDetails"].is_object() {
            return Err(DriverError::script(
                result["exceptionDetails"]["text"]
                    .as_str()
                    .unwrap_or("JavaScript 执行失败"),
            ));
        }
        Ok(result["result"].clone())
    }

    fn call(
        c: &mut Connection,
        object_id: &str,
        declaration: &str,
        args: Vec<Value>,
        return_by_value: bool,
        timeout: Duration,
    ) -> Result<Value> {
        let params = json!({"objectId": object_id, "functionDeclaration": declaration, "arguments": args, "returnByValue": return_by_value, "awaitPromise": true});
        let result = cdp_command!(
            c,
            "Runtime.callFunctionOn",
            params,
            Self::session(c),
            timeout,
        )?;
        if result["exceptionDetails"].is_object() {
            return Err(DriverError::script(
                result["exceptionDetails"]["text"]
                    .as_str()
                    .unwrap_or("JavaScript 执行失败"),
            ));
        }
        Ok(result["result"].clone())
    }

    fn global(c: &mut Connection, timeout: Duration) -> Result<String> {
        let result = cdp_eval!(c, "globalThis", false, timeout)?;
        result["objectId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| DriverError::other("无法获取页面 JavaScript 上下文"))
    }

    fn document_object(c: &mut Connection, timeout: Duration) -> Result<String> {
        let result = cdp_eval!(c, "document", false, timeout)?;
        result["objectId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| DriverError::other("无法获取页面文档"))
    }

    fn object_id(c: &Connection, element: ElementId) -> Result<String> {
        c.elements
            .get(&element.0)
            .cloned()
            .ok_or(DriverError::Stale)
    }

    fn element_result(
        c: &mut Connection,
        result: &Value,
        timeout: Duration,
    ) -> Result<ScriptValue> {
        if result["subtype"] == "array" {
            let Some(array_id) = result["objectId"].as_str() else {
                return Ok(ScriptValue::List(Vec::new()));
            };
            let properties = cdp_command!(
                c,
                "Runtime.getProperties",
                json!({"objectId": array_id, "ownProperties": true}),
                Self::session(c),
                timeout,
            )?;
            let mut entries = properties["result"].as_array().cloned().unwrap_or_default();
            entries.retain(|p| {
                p["name"]
                    .as_str()
                    .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            });
            entries.sort_by_key(|p| {
                p["name"]
                    .as_str()
                    .and_then(|n| n.parse::<usize>().ok())
                    .unwrap_or(usize::MAX)
            });
            let values = entries
                .iter()
                .filter_map(|p| p.get("value"))
                .map(|value| Self::element_result(c, value, timeout))
                .collect::<Result<Vec<_>>>()?;
            return Ok(ScriptValue::List(values));
        }
        if let Some(object_id) = result["objectId"].as_str() {
            if result["subtype"] != "node" {
                let serialized = cdp_call!(
                    c,
                    object_id,
                    "function(){return JSON.stringify(this)}",
                    Vec::new(),
                    true,
                    timeout,
                )?;
                if let Some(json_text) = serialized["value"].as_str() {
                    return Ok(ScriptValue::Json(serde_json::from_str(json_text)?));
                }
                return Ok(ScriptValue::Null);
            }
            let id = c.next_element;
            c.next_element += 1;
            c.elements.insert(id, object_id.to_owned());
            return Ok(ScriptValue::Element(ElementId(id)));
        }
        Ok(result
            .get("value")
            .cloned()
            .map(ScriptValue::Json)
            .unwrap_or(ScriptValue::Null))
    }

    fn elements_from_array(
        c: &mut Connection,
        array_id: &str,
        timeout: Duration,
    ) -> Result<Vec<ElementId>> {
        let properties = cdp_command!(
            c,
            "Runtime.getProperties",
            json!({"objectId": array_id, "ownProperties": true}),
            Self::session(c),
            timeout,
        )?;
        let mut indexed = properties["result"].as_array().cloned().unwrap_or_default();
        indexed.retain(|p| {
            p["name"]
                .as_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
                && p["value"]["objectId"].is_string()
        });
        indexed.sort_by_key(|p| {
            p["name"]
                .as_str()
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(usize::MAX)
        });
        Ok(indexed
            .iter()
            .filter_map(|p| p["value"]["objectId"].as_str())
            .map(|id| {
                let handle = c.next_element;
                c.next_element += 1;
                c.elements.insert(handle, id.to_owned());
                ElementId(handle)
            })
            .collect())
    }

    fn element_call(
        c: &mut Connection,
        element: ElementId,
        declaration: &str,
        args: Vec<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let object = Self::object_id(c, element)?;
        cdp_call!(c, &object, declaration, args, true, timeout).map(|v| v["value"].clone())
    }

    fn query(
        c: &mut Connection,
        scope: Option<ElementId>,
        selector: &str,
        all: bool,
        timeout: Duration,
    ) -> Result<Vec<ElementId>> {
        let object = match scope {
            Some(el) => Self::object_id(c, el)?,
            None => Self::document_object(c, timeout)?,
        };
        let method = if all {
            "querySelectorAll"
        } else {
            "querySelector"
        };
        let result = cdp_call!(
            c,
            &object,
            &format!("function(s) {{ return this.{method}(s); }}"),
            vec![json!({"value": selector})],
            false,
            timeout,
        )?;
        if result["subtype"] == "null" || result.is_null() {
            return Ok(Vec::new());
        }
        if all {
            let Some(array_id) = result["objectId"].as_str() else {
                return Ok(Vec::new());
            };
            Self::elements_from_array(c, array_id, timeout)
        } else {
            Ok(result["objectId"]
                .as_str()
                .map(|id| {
                    let handle = c.next_element;
                    c.next_element += 1;
                    c.elements.insert(handle, id.to_owned());
                    vec![ElementId(handle)]
                })
                .unwrap_or_default())
        }
    }

    fn remote_arg(c: &Connection, arg: &ScriptArg, extra: &mut Vec<Value>) -> Result<Value> {
        match arg {
            ScriptArg::Json(value) => Ok(json!({"value": Self::encode_json_arg(c, value, extra)?})),
            ScriptArg::Element(element) => {
                let index = extra.len();
                extra.push(json!({"objectId": Self::object_id(c, *element)?}));
                Ok(json!({"value": {"__unipusCdpElementRef": index}}))
            }
        }
    }

    fn encode_json_arg(c: &Connection, value: &Value, extra: &mut Vec<Value>) -> Result<Value> {
        if let Some(raw_id) = value
            .as_object()
            .and_then(|object| object.get("element-6066-11e4-a52e-4f735466cecf"))
        {
            let id = raw_id
                .as_str()
                .and_then(|text| text.parse::<u64>().ok())
                .or_else(|| raw_id.as_u64())
                .ok_or(DriverError::Stale)?;
            let object_id = Self::object_id(c, ElementId(id))?;
            let index = extra.len();
            extra.push(json!({"objectId": object_id}));
            return Ok(json!({"__unipusCdpElementRef": index}));
        }
        match value {
            Value::Array(items) => Ok(Value::Array(
                items
                    .iter()
                    .map(|item| Self::encode_json_arg(c, item, extra))
                    .collect::<Result<Vec<_>>>()?,
            )),
            Value::Object(object) => {
                let mut encoded = serde_json::Map::with_capacity(object.len());
                for (key, item) in object {
                    encoded.insert(key.clone(), Self::encode_json_arg(c, item, extra)?);
                }
                Ok(Value::Object(encoded))
            }
            _ => Ok(value.clone()),
        }
    }

    fn select_window(c: &mut Connection, target: &str, timeout: Duration) -> Result<()> {
        if c.target_id == target {
            return Ok(());
        }
        let attached = cdp_command!(
            c,
            "Target.attachToTarget",
            json!({"targetId": target, "flatten": true}),
            None,
            timeout,
        )?;
        let session = attached["sessionId"]
            .as_str()
            .ok_or_else(|| DriverError::other("CDP 附着响应缺少 sessionId"))?
            .to_owned();
        c.target_id = target.to_owned();
        c.session_id = session;
        c.contexts.clear();
        c.elements.clear();
        for method in ["Page.enable", "Runtime.enable", "Network.enable"] {
            let session = c.session_id.clone();
            cdp_command!(c, method, json!({}), Some(&session), timeout)?;
        }
        Self::install_new_document_scripts(c, timeout)?;
        Ok(())
    }

    /// 每个 Page target 都需单独安装启动脚本，新标签页不会继承其它 target 的脚本注册。
    fn install_new_document_scripts(c: &mut Connection, timeout: Duration) -> Result<()> {
        let session = c.session_id.clone();
        for source in [
            "Object.defineProperty(navigator, 'webdriver', {get: () => false});",
            RECORD_MIC_BOOTSTRAP_JS,
        ] {
            cdp_command!(
                c,
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": source}),
                Some(&session),
                timeout,
            )?;
        }
        Ok(())
    }
}

impl Driver for CdpDriver {
    fn get(&self, url: &str) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        c.elements.clear();
        let session = c.session_id.clone();
        cdp_command!(
            &mut c,
            "Page.navigate",
            json!({"url": url}),
            Some(&session),
            c.page_load_timeout,
        )?;
        let deadline = Instant::now() + c.page_load_timeout;
        loop {
            if Instant::now() >= deadline {
                return Err(DriverError::Timeout(c.page_load_timeout));
            }
            let ready = cdp_eval!(&mut c, "document.readyState", true, Duration::from_secs(2))
                .ok()
                .and_then(|v| v["value"].as_str().map(str::to_owned));
            if ready
                .as_deref()
                .is_some_and(|s| s == "interactive" || s == "complete")
            {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
    fn back(&self) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let s = c.session_id.clone();
        let history = cdp_command!(
            &mut c,
            "Page.getNavigationHistory",
            json!({}),
            Some(&s),
            c.page_load_timeout,
        )?;
        let current = history["currentIndex"].as_i64().unwrap_or(0);
        let previous = current.saturating_sub(1).max(0) as usize;
        cdp_command!(
            &mut c,
            "Page.navigateToHistoryEntry",
            json!({"entryId": history["entries"][previous]["id"]}),
            Some(&s),
            c.page_load_timeout,
        )?;
        Ok(())
    }
    fn refresh(&self) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let s = c.session_id.clone();
        cdp_command!(
            &mut c,
            "Page.reload",
            json!({"ignoreCache":false}),
            Some(&s),
            c.page_load_timeout,
        )
        .map(|_| ())
    }
    fn current_url(&self) -> Result<String> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(
            cdp_eval!(&mut c, "location.href", true, c.script_timeout)?["value"]
                .as_str()
                .unwrap_or("")
                .to_owned(),
        )
    }
    fn title(&self) -> Result<String> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(
            cdp_eval!(&mut c, "document.title", true, c.script_timeout)?["value"]
                .as_str()
                .unwrap_or("")
                .to_owned(),
        )
    }
    fn page_source(&self) -> Result<String> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(cdp_eval!(
            &mut c,
            "document.documentElement.outerHTML",
            true,
            c.script_timeout,
        )?["value"]
            .as_str()
            .unwrap_or("")
            .to_owned())
    }
    fn screenshot_png(&self) -> Result<Vec<u8>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let s = c.session_id.clone();
        let value = cdp_command!(
            &mut c,
            "Page.captureScreenshot",
            json!({"format":"png","fromSurface":true}),
            Some(&s),
            c.script_timeout,
        )?;
        let data = value["data"]
            .as_str()
            .ok_or_else(|| DriverError::other("截图响应缺少图片数据"))?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| DriverError::other(e.to_string()))
    }
    fn execute_script(&self, script: &str, args: &[ScriptArg]) -> Result<ScriptValue> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let global = cdp_global!(&mut c, c.script_timeout)?;
        let mut extra = Vec::new();
        let remote = args
            .iter()
            .map(|a| Self::remote_arg(&c, a, &mut extra))
            .collect::<Result<Vec<_>>>()?;
        let arg_count = remote.len();
        let remote = remote.into_iter().chain(extra).collect();
        let body = format!(
            "function(...__all) {{ const __resolve = value => {{ if (Array.isArray(value)) return value.map(__resolve); if (value && typeof value === 'object' && Object.prototype.hasOwnProperty.call(value, '__unipusCdpElementRef')) return __all[{arg_count} + value.__unipusCdpElementRef]; if (value && typeof value === 'object') {{ const copy = {{}}; for (const [key, item] of Object.entries(value)) copy[key] = __resolve(item); return copy; }} return value; }}; const __args = __all.slice(0, {arg_count}).map(__resolve); return (function() {{ {} }}).apply(this, __args); }}",
            script
        );
        let result = cdp_call!(&mut c, &global, &body, remote, false, c.script_timeout)?;
        let timeout = c.script_timeout;
        Self::element_result(&mut c, &result, timeout)
    }
    fn execute_async_script(
        &self,
        script: &str,
        args: &[ScriptArg],
        timeout: Duration,
    ) -> Result<ScriptValue> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let global = cdp_global!(&mut c, timeout)?;
        let mut extra = Vec::new();
        let remote = args
            .iter()
            .map(|a| Self::remote_arg(&c, a, &mut extra))
            .collect::<Result<Vec<_>>>()?;
        let arg_count = remote.len();
        let remote = remote.into_iter().chain(extra).collect();
        let body = format!(
            "function(...__all) {{ const __resolve = value => {{ if (Array.isArray(value)) return value.map(__resolve); if (value && typeof value === 'object' && Object.prototype.hasOwnProperty.call(value, '__unipusCdpElementRef')) return __all[{arg_count} + value.__unipusCdpElementRef]; if (value && typeof value === 'object') {{ const copy = {{}}; for (const [key, item] of Object.entries(value)) copy[key] = __resolve(item); return copy; }} return value; }}; const __args = __all.slice(0, {arg_count}).map(__resolve); return new Promise(resolve => {{ const self = this; const fn = function() {{ {} }}; fn.apply(self, __args.concat(resolve)); }}); }}",
            script
        );
        let result = cdp_call!(&mut c, &global, &body, remote, false, timeout)?;
        Self::element_result(&mut c, &result, timeout)
    }
    fn cdp(&self, method: &str, params: Value) -> Result<Value> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let s = c.session_id.clone();
        cdp_command!(&mut c, method, params, Some(&s), c.script_timeout)
    }
    fn find_element(&self, css: &str) -> Result<Option<ElementId>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(cdp_query!(&mut c, None, css, false, c.script_timeout)?
            .into_iter()
            .next())
    }
    fn find_elements(&self, css: &str) -> Result<Vec<ElementId>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        cdp_query!(&mut c, None, css, true, c.script_timeout)
    }
    fn find_element_in(&self, scope: ElementId, css: &str) -> Result<Option<ElementId>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(
            cdp_query!(&mut c, Some(scope), css, false, c.script_timeout)?
                .into_iter()
                .next(),
        )
    }
    fn find_elements_in(&self, scope: ElementId, css: &str) -> Result<Vec<ElementId>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        cdp_query!(&mut c, Some(scope), css, true, c.script_timeout)
    }
    fn find_ancestor(&self, element: ElementId, css: &str) -> Result<Option<ElementId>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let obj = Self::object_id(&c, element)?;
        let r = cdp_call!(
            &mut c,
            &obj,
            "function(s){return this.parentElement?.closest(s) || null}",
            vec![json!({"value":css})],
            false,
            c.script_timeout,
        )?;
        if let Some(object) = r["objectId"].as_str() {
            let id = c.next_element;
            c.next_element += 1;
            c.elements.insert(id, object.into());
            Ok(Some(ElementId(id)))
        } else {
            Ok(None)
        }
    }
    fn click(&self, element: ElementId) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        cdp_element_call!(&mut c,element,"function(){this.scrollIntoView({block:'center',inline:'center'});this.click();return true}",vec![],c.script_timeout).map(|_|())
    }
    fn send_keys(&self, element: ElementId, text: &str) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        cdp_element_call!(&mut c,element,"function(t){this.focus();if(this.isContentEditable){this.textContent+=t}else if('value' in this){this.value+=t}else{return false}this.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertText',data:t}));this.dispatchEvent(new Event('change',{bubbles:true}));return true}",vec![json!({"value":text})],c.script_timeout).map(|_|())
    }
    fn upload_file(&self, element: ElementId, path: &Path) -> Result<()> {
        if !path.is_file() {
            return Err(DriverError::other(format!(
                "上传文件不存在: {}",
                path.display()
            )));
        }
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let object_id = Self::object_id(&c, element)?;
        let timeout = c.script_timeout;
        let session = c.session_id.clone();
        cdp_command!(
            &mut c,
            "DOM.setFileInputFiles",
            json!({"files": [path.to_string_lossy()], "objectId": object_id}),
            Some(&session),
            timeout,
        )?;
        Ok(())
    }
    fn clear(&self, element: ElementId) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        cdp_element_call!(&mut c,element,"function(){if(this.isContentEditable){this.textContent=''}else if('value' in this){this.value=''}this.dispatchEvent(new Event('input',{bubbles:true}));this.dispatchEvent(new Event('change',{bubbles:true}));return true}",vec![],c.script_timeout).map(|_|())
    }
    fn attribute(&self, element: ElementId, name: &str) -> Result<Option<String>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let v = cdp_element_call!(
            &mut c,
            element,
            "function(n){return this.getAttribute(n)}",
            vec![json!({"value":name})],
            c.script_timeout,
        )?;
        Ok(v.as_str().map(str::to_owned))
    }
    fn property(&self, element: ElementId, name: &str) -> Result<Option<Value>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let v = cdp_element_call!(
            &mut c,
            element,
            "function(n){return this[n] ?? null}",
            vec![json!({"value":name})],
            c.script_timeout,
        )?;
        Ok((!v.is_null()).then_some(v))
    }
    fn is_displayed(&self, element: ElementId) -> Result<bool> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(cdp_element_call!(&mut c,element,"function(){const s=getComputedStyle(this),r=this.getBoundingClientRect();return s.display!=='none'&&s.visibility!=='hidden'&&r.width>0&&r.height>0}",vec![],c.script_timeout)?.as_bool().unwrap_or(false))
    }
    fn is_selected(&self, element: ElementId) -> Result<bool> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(cdp_element_call!(
            &mut c,
            element,
            "function(){return !!(this.checked||this.selected)}",
            vec![],
            c.script_timeout,
        )?
        .as_bool()
        .unwrap_or(false))
    }
    fn is_enabled(&self, element: ElementId) -> Result<bool> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(cdp_element_call!(
            &mut c,
            element,
            "function(){return !this.disabled}",
            vec![],
            c.script_timeout,
        )?
        .as_bool()
        .unwrap_or(false))
    }
    fn tag_name(&self, element: ElementId) -> Result<String> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(cdp_element_call!(
            &mut c,
            element,
            "function(){return this.tagName.toLowerCase()}",
            vec![],
            c.script_timeout,
        )?
        .as_str()
        .unwrap_or("")
        .to_owned())
    }
    fn text(&self, element: ElementId) -> Result<String> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(cdp_element_call!(
            &mut c,
            element,
            "function(){return this.innerText ?? this.textContent ?? ''}",
            vec![],
            c.script_timeout,
        )?
        .as_str()
        .unwrap_or("")
        .to_owned())
    }
    fn rect(&self, element: ElementId) -> Result<Rect> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let v=cdp_element_call!(&mut c,element,"function(){const r=this.getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height}}",vec![],c.script_timeout)?;
        Ok(Rect {
            x: v["x"].as_f64().unwrap_or(0.0),
            y: v["y"].as_f64().unwrap_or(0.0),
            width: v["width"].as_f64().unwrap_or(0.0),
            height: v["height"].as_f64().unwrap_or(0.0),
        })
    }
    fn parent(&self, element: ElementId) -> Result<Option<ElementId>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let obj = Self::object_id(&c, element)?;
        let v = cdp_call!(
            &mut c,
            &obj,
            "function(){return this.parentElement}",
            vec![],
            false,
            c.script_timeout,
        )?;
        Ok(v["objectId"].as_str().map(|obj| {
            let id = c.next_element;
            c.next_element += 1;
            c.elements.insert(id, obj.into());
            ElementId(id)
        }))
    }
    fn switch_to_frame(&self, frame: Frame) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let timeout = c.script_timeout;
        let element = match frame {
            Frame::Default => {
                c.contexts.clear();
                return Ok(());
            }
            Frame::Parent => {
                c.contexts.pop();
                return Ok(());
            }
            Frame::Element(el) => el,
            Frame::Index(index) => cdp_query!(&mut c, None, "iframe,frame", true, timeout)?
                .get(index)
                .copied()
                .ok_or_else(|| DriverError::NotFound(format!("frame index {index}")))?,
            Frame::Name(name) => {
                let safe = name.replace(['\\', '\''], "");
                let selector = format!(
                    "iframe[name='{safe}'],frame[name='{safe}'],iframe#{safe},frame#{safe}"
                );
                cdp_query!(&mut c, None, &selector, false, timeout)?
                    .first()
                    .copied()
                    .ok_or_else(|| DriverError::NotFound(name))?
            }
        };
        let object = Self::object_id(&c, element)?;
        let session = c.session_id.clone();
        let described = cdp_command!(
            &mut c,
            "DOM.describeNode",
            json!({"objectId": object}),
            Some(&session),
            timeout,
        )?;
        let frame_id = described["node"]["frameId"]
            .as_str()
            .ok_or_else(|| DriverError::other("元素不是 frame"))?
            .to_owned();
        let result = cdp_command!(
            &mut c,
            "Page.createIsolatedWorld",
            json!({"frameId": frame_id, "worldName": "unipus", "grantUniveralAccess": true}),
            Some(&session),
            timeout,
        )?;
        c.contexts.push(
            result["executionContextId"]
                .as_i64()
                .ok_or_else(|| DriverError::other("frame 缺少执行上下文"))?,
        );
        Ok(())
    }
    fn switch_to_default_content(&self) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        c.contexts.clear();
        Ok(())
    }
    fn window_handles(&self) -> Result<Vec<String>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let v = cdp_command!(
            &mut c,
            "Target.getTargets",
            json!({}),
            None,
            c.script_timeout,
        )?;
        let handles = v["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "page")
            .filter_map(|t| t["targetId"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        c.handles = handles.clone();
        Ok(handles)
    }
    fn switch_to_window(&self, handle: &str) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        cdp_select_window!(&mut c, handle, c.script_timeout)
    }
    fn current_window_handle(&self) -> Result<String> {
        let c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(c.target_id.clone())
    }
    fn close_window(&self) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let target = c.target_id.clone();
        cdp_command!(
            &mut c,
            "Target.closeTarget",
            json!({"targetId":target}),
            None,
            c.script_timeout,
        )?;
        c.handles.retain(|h| h != &target);
        if let Some(next) = c.handles.first().cloned() {
            cdp_select_window!(&mut c, &next, c.script_timeout)?;
        }
        Ok(())
    }
    fn alert_text(&self) -> Result<Option<String>> {
        let c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        Ok(c.dialog.clone())
    }
    fn accept_alert(&self) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let s = c.session_id.clone();
        cdp_command!(
            &mut c,
            "Page.handleJavaScriptDialog",
            json!({"accept":true}),
            Some(&s),
            c.script_timeout,
        )?;
        c.dialog = None;
        Ok(())
    }
    fn dismiss_alert(&self) -> Result<()> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let s = c.session_id.clone();
        cdp_command!(
            &mut c,
            "Page.handleJavaScriptDialog",
            json!({"accept":false}),
            Some(&s),
            c.script_timeout,
        )?;
        c.dialog = None;
        Ok(())
    }
    fn cookie_value(&self, name: &str) -> Result<Option<String>> {
        let mut c = self
            .connection
            .lock()
            .map_err(|_| DriverError::Disconnected)?;
        let s = c.session_id.clone();
        let v = cdp_command!(
            &mut c,
            "Network.getAllCookies",
            json!({}),
            Some(&s),
            c.script_timeout,
        )?;
        Ok(v["cookies"]
            .as_array()
            .and_then(|list| list.iter().find(|x| x["name"] == name))
            .and_then(|x| x["value"].as_str())
            .map(str::to_owned))
    }
    fn set_page_load_timeout(&self, timeout: Duration) {
        if let Ok(mut c) = self.connection.lock() {
            c.page_load_timeout = timeout;
        }
    }
    fn set_script_timeout(&self, timeout: Duration) {
        if let Ok(mut c) = self.connection.lock() {
            c.script_timeout = timeout;
        }
    }
    fn quit(&self) {
        if let Ok(mut c) = self.connection.lock() {
            let _ = c.socket.close(None);
        }
        if let Ok(mut child) = self.child.lock() {
            if let Some(mut process) = child.take() {
                let _ = process.kill();
                let _ = process.wait();
            }
        }
        if let Some(path) = &self.profile_dir {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use unipus_core::config::Browser;

    use super::*;
    use crate::launch::{detect_install_path, launch, LaunchOptions};

    #[test]
    #[ignore = "需要本机安装 Edge，运行: cargo test -p unipus-browser file_input_upload_works_in_headless_edge -- --ignored"]
    fn file_input_upload_works_in_headless_edge() {
        let Some(binary) = detect_install_path(Browser::Edge) else {
            eprintln!("本机未找到 Edge，跳过文件上传端到端测试");
            return;
        };
        let temp = tempfile::tempdir().expect("创建临时目录");
        let file_path = temp.path().join("unipus-upload-check.txt");
        fs::write(&file_path, "CDP file upload check").expect("写入测试文件");
        let options = LaunchOptions {
            binary_path: Some(binary),
            temp_dir: Some(temp.path().to_path_buf()),
            headless: true,
            ..LaunchOptions::default()
        };
        let launched = launch(&options).expect("启动 headless Edge");
        let (child, profile_dir, _port, ws_url, _browser) = launched.into_parts();
        let driver = CdpDriver::connect(&ws_url, Some(child), Some(profile_dir))
            .expect("连接 headless Edge");

        driver
            .get("data:text/html,%3Cinput%20id%3D%22upload%22%20type%3D%22file%22%3E")
            .expect("打开测试页");
        let input = driver
            .find_element("#upload")
            .expect("查找文件输入框")
            .expect("文件输入框应存在");
        driver
            .upload_file(input, &file_path)
            .expect("CDP 应成功选择本地文件");
        let selected_name = driver
            .execute_script(
                "return document.getElementById('upload').files[0]?.name ?? null;",
                &[],
            )
            .expect("读取 input.files")
            .as_str()
            .map(str::to_owned);
        assert_eq!(selected_name.as_deref(), Some("unipus-upload-check.txt"));
        driver.quit();
    }
}
