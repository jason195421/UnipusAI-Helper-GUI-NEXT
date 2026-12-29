//! 把课程目录抽象映射到项目的 CDP / WebDriver 抽象。
//!
//! 页面脚本与目录纯逻辑留在 `catalog` 中。本模块只处理浏览器交互，便于使用
//! `FakeDriver` 验证任务扫描、单元切换和学习记录接口读取。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use unipus_browser::{Driver, ElementId, ScriptArg, ScriptValue};
use unipus_strategies::StopToken;

use crate::catalog::{
    self, CatalogSource, DirectoryBrowser, LevelTab, RawTaskRow, UnitPanelState, UnitTab,
    IS_ACTIVE_UNIT_JS, SELECT_UNIT_STATE_JS, TASK_ITEM_SELECTOR, UNIT_LABEL_JS, UNIT_PANEL_NAME_JS,
    VISIBLE_STATUS_PENDING_JS,
};

const UNIT_TABS_SELECTOR: &str = "[class*=\"unitTabScrollContainer\"] > *";
const UNIT_CONTAINER_SELECTOR: &str = "[class*=\"unitTabScrollContainer\"]";
const TASK_NAME_SELECTOR: &str = "[class*=taskTypeName], [class*=nodeTypeName]";
const TASK_STATE_POLL: Duration = Duration::from_millis(100);

fn is_fatal_driver_message(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    [
        "invalid session id",
        "target window already closed",
        "no such window",
        "disconnected",
        "not connected to devtools",
        "chrome not reachable",
        "connection refused",
        "session deleted",
        "浏览器连接已断开",
    ]
    .iter()
    .any(|token| message.contains(&token.to_ascii_lowercase()))
}

/// 将 `Driver` 适配到课程目录扫描器。
pub struct DriverCatalogBrowser {
    driver: Arc<dyn Driver>,
    stop: StopToken,
}

/// 从课程目录定位并打开一个已扫描任务。
pub trait TaskOpener {
    fn open_task(&mut self, task: &catalog::TaskInfo, timeout: Duration) -> Result<(), String>;
}

impl DriverCatalogBrowser {
    pub fn new(driver: Arc<dyn Driver>, stop: StopToken) -> Self {
        Self { driver, stop }
    }

    pub fn driver(&self) -> &dyn Driver {
        self.driver.as_ref()
    }

    fn script_json(&self, script: &str, args: &[ScriptArg]) -> Result<Value, String> {
        self.driver
            .execute_script(script, args)
            .map(ScriptValue::into_json)
            .map_err(|error| error.to_string())
    }

    fn read_unit_state(&self, tab: ElementId) -> Result<UnitPanelState, String> {
        let value = self.script_json(SELECT_UNIT_STATE_JS, &[ScriptArg::Element(tab)])?;
        serde_json::from_value(value).map_err(|error| error.to_string())
    }

    fn wait_until<F>(&self, timeout: Duration, mut ready: F) -> Result<bool, String>
    where
        F: FnMut() -> Result<bool, String>,
    {
        let deadline = Instant::now() + timeout;
        loop {
            if self.stop.is_cancelled() {
                return Ok(false);
            }
            if ready()? {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            if self.stop.wait(TASK_STATE_POLL) {
                return Ok(false);
            }
        }
    }

    fn task_elements(&self) -> Vec<ElementId> {
        self.driver
            .find_elements(TASK_ITEM_SELECTOR)
            .unwrap_or_default()
    }
}

impl CatalogSource for DriverCatalogBrowser {
    fn fetch_json(&self, path: &str) -> Result<Value, String> {
        if !path.starts_with('/') {
            return Err("学习记录接口路径必须以 / 开头".to_owned());
        }
        const FETCH_JSON_JS: &str = r#"
            const path = arguments[0];
            const done = arguments[arguments.length - 1];
            let legacy = {}, portal = {};
            try { legacy = JSON.parse(localStorage.getItem('__token') || '{}') || {}; } catch (_) {}
            try { portal = JSON.parse(localStorage.getItem('PORTAL_STATE_PERSISTENT') || '{}') || {}; } catch (_) {}
            const jwt = legacy.jwt || portal.Authorization || (portal.tokenInfo || {}).jwt;
            const headers = jwt ? {Authorization: jwt} : {};
            fetch(path, {headers, credentials: 'same-origin'})
                .then(response => response.json())
                .then(body => done(body))
                .catch(() => done(null));
        "#;
        let value = self
            .driver
            .execute_async_script(
                FETCH_JSON_JS,
                &[ScriptArg::from(path)],
                Duration::from_secs(15),
            )
            .map_err(|error| error.to_string())?
            .into_json();
        if value.is_null() {
            Err("学习记录接口请求失败".to_owned())
        } else {
            Ok(value)
        }
    }
}

impl DirectoryBrowser for DriverCatalogBrowser {
    fn current_url(&self) -> String {
        self.driver.current_url().unwrap_or_default()
    }

    fn navigate(&mut self, url: &str) -> Result<(), String> {
        self.driver.get(url).map_err(|error| error.to_string())
    }

    fn is_publish_page(&self) -> bool {
        unipus_strategies::publish::PublishPlayer::is_publish_page(self.driver.as_ref())
    }

    fn is_stopped(&self) -> bool {
        self.stop.is_cancelled()
    }

    fn unit_tabs(&self) -> Result<Vec<UnitTab>, String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let elements = loop {
            if self.stop.is_cancelled() {
                return Err("扫描已停止".to_owned());
            }
            let found = self
                .driver
                .find_elements(UNIT_TABS_SELECTOR)
                .map_err(|error| error.to_string())?;
            if !found.is_empty() || Instant::now() >= deadline {
                break found;
            }
            self.stop.wait(Duration::from_millis(100));
        };

        if elements.is_empty()
            && self
                .driver
                .find_element(UNIT_CONTAINER_SELECTOR)
                .map_err(|error| error.to_string())?
                .is_none()
        {
            return Err("课程目录中没有找到 Unit 页签容器".to_owned());
        }

        Ok(elements
            .into_iter()
            .enumerate()
            .map(|(index, element)| {
                let label = self
                    .script_json(UNIT_LABEL_JS, &[ScriptArg::Element(element)])
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .filter(|label| !label.trim().is_empty())
                    .or_else(|| self.driver.text(element).ok())
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let id = self
                    .driver
                    .attribute(element, "id")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let (display, is_preview) = catalog::parse_unit_label(&label);
                UnitTab {
                    index,
                    unit_id: catalog::unit_id_from_tab_id(&id),
                    label,
                    display,
                    is_preview,
                }
            })
            .collect())
    }

    fn active_unit_index(&self, tabs: &[UnitTab]) -> Option<usize> {
        let elements = self.driver.find_elements(UNIT_TABS_SELECTOR).ok()?;
        tabs.iter().find_map(|tab| {
            let element = *elements.get(tab.index)?;
            self.script_json(IS_ACTIVE_UNIT_JS, &[ScriptArg::Element(element)])
                .ok()
                .and_then(|value| value.as_bool())
                .filter(|active| *active)
                .map(|_| tab.index)
        })
    }

    fn unit_panel_name(&self) -> String {
        self.script_json(UNIT_PANEL_NAME_JS, &[])
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    fn select_unit(&mut self, tab: &UnitTab) -> Result<(), String> {
        if self.stop.is_cancelled() {
            return Err("单元切换已停止".to_owned());
        }
        let elements = self
            .driver
            .find_elements(UNIT_TABS_SELECTOR)
            .map_err(|error| error.to_string())?;
        let target = elements
            .get(tab.index)
            .copied()
            .ok_or_else(|| "单元页签索引已失效".to_owned())?;
        let before = self.read_unit_state(target).ok();
        let previous = self.task_elements();
        self.driver
            .execute_script("arguments[0].click();", &[ScriptArg::Element(target)])
            .map_err(|error| error.to_string())?;

        let started = Instant::now();
        let mut judge = catalog::UnitSwitchJudge::new(before, 2.5);
        let mut last_state = None;
        let settled = self.wait_until(Duration::from_secs(12), || {
            let live_elements = self
                .driver
                .find_elements(UNIT_TABS_SELECTOR)
                .map_err(|error| error.to_string())?;
            let live_target = live_elements
                .get(tab.index)
                .copied()
                .filter(|element| {
                    self.driver
                        .attribute(*element, "id")
                        .ok()
                        .flatten()
                        .is_some_and(|id| {
                            catalog::unit_id_from_tab_id(&id) == tab.unit_id
                                || tab.unit_id.is_empty()
                        })
                })
                .unwrap_or(target);
            let state = match self.read_unit_state(live_target) {
                Ok(state) => Some(state),
                Err(error) if is_fatal_driver_message(&error) => return Err(error),
                Err(_) => None,
            };
            last_state = state.clone();
            let previous_all_gone = previous
                .iter()
                .all(|element| !self.driver.is_displayed(*element).unwrap_or(false));
            Ok(judge.evaluate(
                state.as_ref(),
                started.elapsed().as_secs_f64(),
                previous_all_gone,
            ) == Some(true))
        })?;
        if !settled {
            if self.stop.is_cancelled() {
                return Err("单元切换已停止".to_owned());
            }
            return Err(judge.timeout_message(12.0, last_state.as_ref()));
        }

        if last_state
            .as_ref()
            .is_some_and(|state| state.pending_status)
        {
            self.wait_visible_statuses_settled()?;
        }
        Ok(())
    }

    fn wait_visible_statuses_settled(&self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if self.stop.is_cancelled() {
                return Err("扫描已停止".to_owned());
            }
            let pending = match self.script_json(VISIBLE_STATUS_PENDING_JS, &[]) {
                Ok(Value::Bool(value)) => value,
                Ok(_) | Err(_) => return Ok(()),
            };
            if !pending || Instant::now() >= deadline {
                return Ok(());
            }
            self.stop.wait(Duration::from_millis(100));
        }
    }

    fn read_tasks(&self) -> Result<Vec<RawTaskRow>, String> {
        let value = self.script_json(catalog::READ_TASKS_JS, &[])?;
        let mut rows: Vec<RawTaskRow> = serde_json::from_value(value)
            .map_err(|error| format!("课程目录任务解析失败: {error}"))?;
        let elements = self.task_elements();
        for row in &mut rows {
            let Some(index) = row.index else { continue };
            let Some(container) = elements.get(index).copied() else {
                continue;
            };
            row.element = self
                .driver
                .find_element_in(container, TASK_NAME_SELECTOR)
                .ok()
                .flatten()
                .or(Some(container))
                .map(|element| element.0);
        }
        Ok(rows)
    }

    fn task_item_count(&self) -> usize {
        self.task_elements().len()
    }

    fn wait(&self, duration: Duration) {
        self.stop.wait(duration);
    }

    fn level1_tabs(&self) -> Vec<LevelTab> {
        let mut seen = HashSet::new();
        let selectors = unipus_strategies::webdriver::selectors::LEVEL1_TABS.join(", ");
        self.driver
            .find_elements(&selectors)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|element| {
                let text = self
                    .driver
                    .attribute(element, "title")
                    .ok()
                    .flatten()
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| self.driver.text(element).ok())?;
                let title = text.lines().next().unwrap_or_default().trim().to_owned();
                if title.is_empty() || title.chars().count() >= 50 || !seen.insert(title.clone()) {
                    return None;
                }
                Some(LevelTab { title })
            })
            .collect()
    }

    fn click_level1(&mut self, index: usize) -> bool {
        let selectors = unipus_strategies::webdriver::selectors::LEVEL1_TABS.join(", ");
        let Some(element) = self
            .driver
            .find_elements(&selectors)
            .ok()
            .and_then(|elements| elements.get(index).copied())
        else {
            return false;
        };
        self.driver.click(element).is_ok() && !self.stop.wait(Duration::from_millis(1500))
    }

    fn level2_tabs(&self) -> Vec<LevelTab> {
        let Some(container) = self
            .driver
            .find_element(".pc-header-tasks-container, .pc-header-tasks-layout")
            .ok()
            .flatten()
        else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let selectors = unipus_strategies::webdriver::selectors::LEVEL2_TABS.join(", ");
        self.driver
            .find_elements_in(container, &selectors)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|element| {
                let text = self.driver.text(element).ok()?;
                let title = text.lines().next().unwrap_or_default().trim().to_owned();
                if title.is_empty() || title.chars().count() >= 50 || !seen.insert(title.clone()) {
                    return None;
                }
                Some(LevelTab { title })
            })
            .collect()
    }
}

impl TaskOpener for DriverCatalogBrowser {
    fn open_task(&mut self, task: &catalog::TaskInfo, timeout: Duration) -> Result<(), String> {
        if self.stop.is_cancelled() {
            return Err("任务打开已停止".to_owned());
        }
        if task.directory_url.is_empty() {
            let level1 = self.level1_tabs();
            if task.l1_idx >= level1.len() {
                return Err(format!("一级课程页签索引越界：{}", task.l1_idx));
            }
            if !self.click_level1(task.l1_idx) {
                return Err(format!(
                    "无法打开一级课程页签：{}",
                    level1[task.l1_idx].title
                ));
            }
            if task.l2_idx >= 0 {
                let level2 = self.level2_tabs();
                let index = task.l2_idx as usize;
                if index >= level2.len() {
                    return Err(format!("二级课程页签索引越界：{index}"));
                }
                let container = self
                    .driver
                    .find_element(".pc-header-tasks-container, .pc-header-tasks-layout")
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "课程二级页签容器未找到".to_owned())?;
                let selectors = unipus_strategies::webdriver::selectors::LEVEL2_TABS.join(", ");
                let tabs = self
                    .driver
                    .find_elements_in(container, &selectors)
                    .map_err(|error| error.to_string())?;
                let target = tabs
                    .get(index)
                    .copied()
                    .ok_or_else(|| "课程二级页签已变化".to_owned())?;
                self.driver
                    .click(target)
                    .map_err(|error| error.to_string())?;
                if self.stop.wait(Duration::from_millis(1500)) {
                    return Err("任务打开已停止".to_owned());
                }
            }
            return Ok(());
        }
        if task.element.is_none() {
            return Err("任务没有课程目录定位信息".to_owned());
        }
        if self.current_url().trim_end_matches('/') != task.directory_url.trim_end_matches('/') {
            self.navigate(&task.directory_url)?;
        }

        let units = self.unit_tabs()?;
        let unit = if !task.unit_id.is_empty() {
            units.iter().find(|unit| unit.unit_id == task.unit_id)
        } else {
            units.get(task.unit_idx)
        }
        .ok_or_else(|| format!("课程目录中找不到目标单元 {}", task.unit_label))?;
        self.select_unit(unit)?;

        let rows = self.read_tasks()?;
        let mut target = rows
            .iter()
            .filter(|row| row.name.trim() == task.l1_title.trim())
            .nth(task.name_occurrence)
            .cloned()
            .ok_or_else(|| format!("当前单元中找不到任务 {}", task.l1_title))?;
        if target.section.trim() != task.section_title.trim() {
            return Err(format!(
                "任务章节与扫描结果不一致，已取消打开 {}",
                task.l1_title
            ));
        }
        if target.status.trim().eq_ignore_ascii_case("locked") || target.status.trim() == "已锁定"
        {
            for attempt in 0..4 {
                if self.stop.wait(Duration::from_millis(500)) {
                    return Err("任务打开已停止".to_owned());
                }
                let refreshed = self.read_tasks()?;
                let Some(current) = refreshed
                    .iter()
                    .filter(|row| row.name.trim() == task.l1_title.trim())
                    .nth(task.name_occurrence)
                else {
                    return Err(format!("当前单元中找不到任务 {}", task.l1_title));
                };
                if !current.status.trim().eq_ignore_ascii_case("locked")
                    && current.status.trim() != "已锁定"
                {
                    target = current.clone();
                    break;
                }
                if attempt == 3 {
                    return Err(format!("任务仍未解锁：{}", task.l1_title));
                }
            }
        }
        let element = target
            .element
            .map(ElementId)
            .ok_or_else(|| format!("无法获取任务元素：{}", task.l1_title))?;
        let home_url = self.current_url();

        const NORMALIZE_TASK_TARGET_JS: &str = r#"
            const element = arguments[0];
            const anchor = element.closest('a[href]');
            if (anchor && anchor.target && anchor.target.toLowerCase() !== '_self')
                anchor.setAttribute('target', '_self');
            return true;
        "#;
        let _ = self
            .driver
            .execute_script(NORMALIZE_TASK_TARGET_JS, &[ScriptArg::Element(element)]);

        let parent = self.driver.parent(element).ok().flatten();
        let candidates = parent.map_or_else(|| vec![element], |row| vec![element, row]);
        let mut last_error = None;
        for candidate in candidates {
            if let Err(error) = self
                .driver
                .execute_script("arguments[0].click();", &[ScriptArg::Element(candidate)])
            {
                last_error = Some(error.to_string());
                if self.driver.click(candidate).is_err() {
                    continue;
                }
            }
            let opened = self.wait_until(timeout, || {
                let current = self
                    .driver
                    .current_url()
                    .map_err(|error| error.to_string())?;
                if current.is_empty() || current == home_url {
                    return Ok(false);
                }
                let marker = self
                    .script_json(
                        unipus_browser::scripts::TASK_PAGE_MARKER_JS,
                        &[ScriptArg::from(task.l1_title.clone())],
                    )
                    .ok()
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                Ok(marker
                    || unipus_strategies::publish::PublishPlayer::find_frame(self.driver.as_ref())
                        .is_some())
            })?;
            if opened {
                return Ok(());
            }
            if self.stop.is_cancelled() {
                return Err("任务打开已停止".to_owned());
            }
        }
        Err(last_error.unwrap_or_else(|| format!("任务页未能打开：{}", task.l1_title)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;
    use unipus_browser::{FakeDriver, FakeElement};

    use super::*;

    #[test]
    fn reads_visible_unit_and_task_rows_with_element_handles() {
        let mut fake = FakeDriver::new();
        fake.set_url("https://ucloud.unipus.cn/app/cmgt/resource-detail/123");
        fake.add_element(
            UNIT_TABS_SELECTOR,
            FakeElement::new("div", "Unit 7").attr("id", "id-unit-7-tab"),
        );
        let row = fake.add_element(TASK_ITEM_SELECTOR, FakeElement::new("div", "Quiz"));
        let name = fake.add_child(row, TASK_NAME_SELECTOR, FakeElement::new("span", "Quiz"));
        fake.on_script(move |script, _args| {
            if script == UNIT_LABEL_JS {
                return Ok(ScriptValue::Json(json!("Unit 7")));
            }
            if script == catalog::READ_TASKS_JS {
                return Ok(ScriptValue::Json(json!([{
                    "index": 0,
                    "name": "Quiz",
                    "status": "未开始",
                    "compulsory": true,
                    "section": "Section A"
                }])));
            }
            if script == IS_ACTIVE_UNIT_JS {
                return Ok(ScriptValue::Json(json!(true)));
            }
            if script == UNIT_PANEL_NAME_JS {
                return Ok(ScriptValue::Json(json!("Unit 7")));
            }
            if script == VISIBLE_STATUS_PENDING_JS {
                return Ok(ScriptValue::Json(json!(false)));
            }
            Ok(ScriptValue::Null)
        });

        let browser = DriverCatalogBrowser::new(Arc::new(fake), StopToken::new());
        let tabs = browser.unit_tabs().unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].unit_id, "unit-7");
        assert_eq!(tabs[0].display, "Unit 7");
        assert_eq!(browser.active_unit_index(&tabs), Some(0));

        let rows = browser.read_tasks().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Quiz");
        assert_eq!(rows[0].element, Some(name.0));
        assert_eq!(browser.task_item_count(), 1);
    }

    #[test]
    fn select_unit_waits_for_active_ready_panel_and_stops_cleanly() {
        let mut fake = FakeDriver::new();
        let unit = fake.add_element(
            UNIT_TABS_SELECTOR,
            FakeElement::new("div", "Unit 2").attr("id", "id-2-tab"),
        );
        let _row = fake.add_element(TASK_ITEM_SELECTOR, FakeElement::new("div", "Quiz"));
        let state_calls = Arc::new(AtomicUsize::new(0));
        let state_calls_for_script = state_calls.clone();
        fake.on_script(move |script, _args| {
            if script == SELECT_UNIT_STATE_JS {
                let call = state_calls_for_script.fetch_add(1, Ordering::SeqCst);
                return Ok(ScriptValue::Json(if call == 0 {
                    json!({
                        "active": false,
                        "linked": false,
                        "ready": true,
                        "loading": false,
                        "taskCount": 1,
                        "pendingStatus": false,
                        "signature": "before"
                    })
                } else {
                    json!({
                        "active": true,
                        "linked": true,
                        "ready": true,
                        "loading": false,
                        "taskCount": 1,
                        "pendingStatus": false,
                        "signature": "after"
                    })
                }));
            }
            Ok(ScriptValue::Null)
        });

        let driver = Arc::new(fake);
        let mut browser = DriverCatalogBrowser::new(driver.clone(), StopToken::new());
        browser
            .select_unit(&UnitTab {
                index: 0,
                unit_id: "2".into(),
                label: "Unit 2".into(),
                display: "Unit 2".into(),
                is_preview: false,
            })
            .unwrap();
        assert!(driver
            .call_log()
            .iter()
            .any(|call| call.starts_with("script ")));
        assert!(state_calls.load(Ordering::SeqCst) >= 2);
        assert_eq!(unit.0, 1);
    }

    #[test]
    fn refuses_to_click_task_when_its_section_changed() {
        let mut fake = FakeDriver::new();
        fake.set_url("https://ucloud.unipus.cn/app/cmgt/resource-detail/123");
        fake.add_element(
            UNIT_TABS_SELECTOR,
            FakeElement::new("div", "Unit 7").attr("id", "id-unit-7-tab"),
        );
        let row = fake.add_element(TASK_ITEM_SELECTOR, FakeElement::new("div", "Quiz"));
        fake.add_child(row, TASK_NAME_SELECTOR, FakeElement::new("span", "Quiz"));
        fake.on_script(|script, _args| {
            if script == UNIT_LABEL_JS {
                return Ok(ScriptValue::Json(json!("Unit 7")));
            }
            if script == SELECT_UNIT_STATE_JS {
                return Ok(ScriptValue::Json(json!({
                    "active": true,
                    "linked": true,
                    "ready": true,
                    "loading": false,
                    "taskCount": 1,
                    "pendingStatus": false,
                    "signature": "stable"
                })));
            }
            if script == catalog::READ_TASKS_JS {
                return Ok(ScriptValue::Json(json!([{
                    "index": 0,
                    "name": "Quiz",
                    "status": "未开始",
                    "compulsory": true,
                    "section": "Section B"
                }])));
            }
            Ok(ScriptValue::Null)
        });
        let driver = Arc::new(fake);
        let mut browser = DriverCatalogBrowser::new(driver.clone(), StopToken::new());
        let task = catalog::TaskInfo {
            element: Some(3),
            l1_title: "Quiz".into(),
            unit_idx: 0,
            unit_id: "unit-7".into(),
            unit_label: "Unit 7".into(),
            section_title: "Section A".into(),
            directory_url: "https://ucloud.unipus.cn/app/cmgt/resource-detail/123".into(),
            ..catalog::TaskInfo::default()
        };

        let error = browser
            .open_task(&task, Duration::from_millis(1))
            .unwrap_err();

        assert!(error.contains("章节与扫描结果不一致"));
        assert_eq!(
            driver
                .call_log()
                .iter()
                .filter(|call| call.as_str() == "script arguments[0].click();")
                .count(),
            1,
            "仅允许选择单元，不应点击目标任务。错误为：{error}"
        );
    }

    #[test]
    fn opens_the_scanned_task_and_waits_for_task_page_marker() {
        use std::sync::{Mutex, Weak};

        let mut fake = FakeDriver::new();
        let home = "https://ucloud.unipus.cn/app/cmgt/resource-detail/123";
        fake.set_url(home);
        fake.add_element(
            UNIT_TABS_SELECTOR,
            FakeElement::new("div", "Unit 7").attr("id", "id-unit-7-tab"),
        );
        let row = fake.add_element(TASK_ITEM_SELECTOR, FakeElement::new("div", "Quiz"));
        fake.add_child(row, TASK_NAME_SELECTOR, FakeElement::new("span", "Quiz"));
        let weak_driver: Arc<Mutex<Option<Weak<FakeDriver>>>> = Arc::default();
        let weak_for_script = weak_driver.clone();
        fake.script_handler = Some(Box::new(move |script, args| {
            if script == UNIT_LABEL_JS {
                return Ok(ScriptValue::Json(json!("Unit 7")));
            }
            if script == SELECT_UNIT_STATE_JS {
                return Ok(ScriptValue::Json(json!({
                    "active": true,
                    "linked": true,
                    "ready": true,
                    "loading": false,
                    "taskCount": 1,
                    "pendingStatus": false,
                    "signature": "stable"
                })));
            }
            if script == catalog::READ_TASKS_JS {
                return Ok(ScriptValue::Json(json!([{
                    "index": 0,
                    "name": "Quiz",
                    "status": "未开始",
                    "compulsory": true,
                    "section": "Section A"
                }])));
            }
            if script == "arguments[0].click();" {
                if matches!(args.first(), Some(ScriptArg::Element(ElementId(3)))) {
                    if let Some(driver) = weak_for_script
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(Weak::upgrade)
                    {
                        driver.set_url("https://ucontent.unipus.cn/course/task#loaded");
                    }
                }
                return Ok(ScriptValue::Null);
            }
            if script == unipus_browser::scripts::TASK_PAGE_MARKER_JS {
                return Ok(ScriptValue::Json(json!(true)));
            }
            Ok(ScriptValue::Null)
        }));
        let driver = Arc::new(fake);
        *weak_driver.lock().unwrap() = Some(Arc::downgrade(&driver));
        let mut browser = DriverCatalogBrowser::new(driver.clone(), StopToken::new());
        let task = catalog::TaskInfo {
            element: Some(3),
            l1_title: "Quiz".into(),
            unit_idx: 0,
            unit_id: "unit-7".into(),
            unit_label: "Unit 7".into(),
            section_title: "Section A".into(),
            directory_url: home.into(),
            ..catalog::TaskInfo::default()
        };

        browser
            .open_task(&task, Duration::from_millis(250))
            .unwrap();

        assert_eq!(
            driver.current_url().unwrap(),
            "https://ucontent.unipus.cn/course/task#loaded"
        );
    }

    #[test]
    fn opens_legacy_chapter_tab_tasks_without_directory_row_handles() {
        let fake = FakeDriver::new();
        let selectors = unipus_strategies::webdriver::selectors::LEVEL1_TABS.join(", ");
        fake.add_element(&selectors, FakeElement::new("button", "Reading"));
        let driver = Arc::new(fake);
        let mut browser = DriverCatalogBrowser::new(driver.clone(), StopToken::new());
        let task = catalog::TaskInfo {
            l1_idx: 0,
            l2_idx: -1,
            l1_title: "Reading".into(),
            directory_url: String::new(),
            ..catalog::TaskInfo::default()
        };

        browser.open_task(&task, Duration::from_secs(1)).unwrap();

        assert!(driver.call_log().iter().any(|call| call == "click #1"));
    }

    #[test]
    fn study_record_fetch_uses_same_origin_credentials_and_returns_json() {
        let mut driver = FakeDriver::new();
        driver.on_async_script(|script, args| {
            assert!(script.contains("credentials: 'same-origin'"));
            assert!(script.contains("Authorization: jwt"));
            assert!(matches!(
                args.first(),
                Some(ScriptArg::Json(value)) if value == "/api/account/user/info"
            ));
            Ok(ScriptValue::Json(
                json!({"code": 1, "value": {"userInfo": {}}}),
            ))
        });
        let browser = DriverCatalogBrowser::new(Arc::new(driver), StopToken::new());
        assert_eq!(
            browser.fetch_json("/api/account/user/info").unwrap(),
            json!({"code": 1, "value": {"userInfo": {}}})
        );
        assert!(browser.fetch_json("api/account/user/info").is_err());
    }
}
