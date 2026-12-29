//! 工作台应用状态与学习计划。
//!
//! 这一层保存任务选择、可恢复学习计划和面向界面的快照。浏览器控制与桌面 UI
//! 通过后续适配层接入，避免把 QML/HTTP 桥逻辑耦合进求解器。

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::catalog::TaskInfo;
use crate::catalog_driver::TaskOpener;
use crate::grading::selectable_task;
use crate::solver::{BatchReport, SolveReport, Solver};

mod study;
#[cfg(test)]
use study::study_course_key;
#[cfg(test)]
use study::MAX_STUDY_SEGMENTS;
use study::{build_study_snapshot, load_study_plan, persist_plan, task_title};
pub use study::{
    format_study_time, StudyPlan, StudyPlanKind, StudySegment, StudySnapshot, SubmitState,
};

/// 工作台对外的任务行快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSnapshot {
    pub id: String,
    pub title: String,
    pub unit: String,
    #[serde(rename = "unitName")]
    pub unit_name: String,
    pub section: String,
    pub required: bool,
    pub scored: Option<bool>,
    pub score: Option<f64>,
    pub score_abnormal: bool,
    pub progress: Option<i64>,
    pub status: String,
    #[serde(rename = "statusText")]
    pub status_text: String,
    #[serde(rename = "uploadNotes")]
    pub upload_notes: Vec<String>,
    pub leaves: Vec<serde_json::Value>,
    #[serde(rename = "leafSummary")]
    pub leaf_summary: Option<serde_json::Value>,
    pub selected: bool,
}

/// 工作台快照，供桌面端或其他 UI 定时读取。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkbenchSnapshot {
    pub ready: bool,
    pub busy: bool,
    pub operation: Option<String>,
    pub status: String,
    pub error: String,
    #[serde(rename = "excludeUngraded")]
    pub exclude_ungraded: bool,
    pub tasks: Vec<TaskSnapshot>,
    pub progress_completed: usize,
    pub progress_total: usize,
    pub study: StudySnapshot,
}

/// 工作台可恢复学习计划的错误。
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum WorkbenchError {
    #[error("学习时长需在 1–1440 分钟之间。")]
    MinutesOutOfRange,
    #[error("请等待登录或当前操作完成。")]
    NotReady,
    #[error("已有学习时长进度，请先继续上次或清除进度。")]
    ExistingPlan,
    #[error("请先选择至少一项任务。")]
    NoSelectedTasks,
    #[error("所选任务来自不同课程，请只选择同一课程的任务。")]
    MixedCourses,
    #[error("请先在浏览器中打开一个已加载的课程题目页。")]
    CurrentPageUnavailable,
    #[error("没有可以继续的学习时长进度。")]
    NoPlan,
    #[error("请切回开始计时的题目页，再继续学习时长。")]
    OriginalPageMismatch,
    #[error("学习时长计划已经完成，请清除后创建新计划。")]
    PlanComplete,
    #[error("当前没有正在运行的学习时长。")]
    NotRunning,
    #[error("正在作答提交，暂时不能暂停计时。")]
    SubmittingCannotPause,
    #[error("正在作答提交，暂时不能跳过。")]
    SubmittingCannotSkip,
    #[error("请先停止当前学习时长，再清除进度。")]
    MustStopBeforeClear,
    #[error("没有正在运行的学习时长分段。")]
    NoCurrentSegment,
    #[error("任务选择无效。")]
    InvalidSelection,
    #[error("选择方式无效。")]
    InvalidSelectionMode,
    #[error("请先停止当前操作，再调整任务。")]
    Busy,
    #[error("当前操作进行中。")]
    OperationInProgress,
    #[error("无法写入学习时长进度文件。")]
    Persistence,
}

/// 工作台内部状态。
#[derive(Debug)]
struct State {
    ready: bool,
    closed: bool,
    operation: Option<String>,
    status: String,
    error: String,
    tasks: Vec<TaskInfo>,
    selected: BTreeSet<String>,
    exclude_ungraded: bool,
    completed: usize,
    total: usize,
    study_plan: Option<StudyPlan>,
    study_paused: bool,
    study_submitting: bool,
    study_skip_requested: bool,
}

/// 工作台状态和学习时长计划服务。
///
/// 学习计划文件与 Python 版 `study_session.json` 兼容。页面执行和图形界面由调用方提供。
pub struct WorkbenchController {
    state: Mutex<State>,
    study_state_path: Option<PathBuf>,
}

impl WorkbenchController {
    /// 创建工作台状态服务，并从指定路径恢复学习计划。
    pub fn new(study_state_path: Option<PathBuf>) -> Self {
        let study_plan = study_state_path.as_deref().and_then(load_study_plan);
        let study_paused = study_plan.is_some();
        Self {
            state: Mutex::new(State {
                ready: false,
                closed: false,
                operation: None,
                status: "正在登录".to_owned(),
                error: String::new(),
                tasks: Vec::new(),
                selected: BTreeSet::new(),
                exclude_ungraded: false,
                completed: 0,
                total: 0,
                study_plan,
                study_paused,
                study_submitting: false,
                study_skip_requested: false,
            }),
            study_state_path,
        }
    }

    /// 标记登录和初始加载已完成。
    pub fn set_ready(&self, ready: bool) {
        let mut state = self.lock();
        state.ready = ready;
        if ready && state.status == "正在登录" {
            state.status = "就绪".to_owned();
        }
    }

    /// 关闭工作台状态服务并阻止后续操作。
    pub fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.ready = false;
        state.operation = None;
        state.study_paused = state.study_plan.is_some();
    }

    /// 请求停止正在运行的浏览器操作。
    pub fn request_stop(&self, solver: &Solver) {
        {
            let mut state = self.lock();
            if state.operation.is_some() {
                state.status = "正在停止".to_owned();
            }
        }
        solver.request_stop();
    }

    /// 替换扫描到的任务，并按 Python 工作台规则默认选择必修未完成任务。
    pub fn replace_tasks(&self, mut tasks: Vec<TaskInfo>) {
        let mut state = self.lock();
        for (index, task) in tasks.iter_mut().enumerate() {
            if task.id.trim().is_empty() {
                task.id = format!("task-{index}");
            }
        }
        state.selected = tasks
            .iter()
            .filter(|task| {
                task.is_compulsory
                    && task.status.as_str() != "done"
                    && selectable_task(task, state.exclude_ungraded)
            })
            .map(|task| task.id.clone())
            .collect();
        state.tasks = tasks;
        state.completed = 0;
        state.total = 0;
    }

    /// 更新是否排除明确标记为不计分的任务。
    pub fn set_exclude_ungraded(&self, enabled: bool) -> Result<(), WorkbenchError> {
        let mut state = self.lock();
        ensure_no_operation(&state, WorkbenchError::OperationInProgress)?;
        state.exclude_ungraded = enabled;
        if enabled {
            let excluded: HashSet<_> = state
                .tasks
                .iter()
                .filter(|task| task.is_scored == Some(false))
                .map(|task| task.id.clone())
                .collect();
            state.selected.retain(|id| !excluded.contains(id));
        }
        Ok(())
    }

    /// 按任务 ID 选择或取消任务。
    pub fn set_selection(&self, ids: &[String], selected: bool) -> Result<(), WorkbenchError> {
        let mut state = self.lock();
        ensure_no_operation(&state, WorkbenchError::Busy)?;
        let valid: HashSet<String> = state
            .tasks
            .iter()
            .filter(|task| !selected || selectable_task(task, state.exclude_ungraded))
            .map(|task| task.id.clone())
            .collect();
        for id in ids {
            if valid.contains(id) {
                if selected {
                    state.selected.insert(id.clone());
                } else {
                    state.selected.remove(id);
                }
            }
        }
        Ok(())
    }

    /// 按 all / required / pending / none 选择指定范围内的任务。
    pub fn select_tasks(&self, mode: &str, ids: &[String]) -> Result<(), WorkbenchError> {
        if !matches!(mode, "all" | "required" | "pending" | "none") {
            return Err(WorkbenchError::InvalidSelectionMode);
        }
        let mut state = self.lock();
        ensure_no_operation(&state, WorkbenchError::OperationInProgress)?;
        let scope: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let in_scope: Vec<&TaskInfo> = state
            .tasks
            .iter()
            .filter(|task| scope.contains(task.id.as_str()))
            .collect();
        let scope_ids: HashSet<String> = in_scope.iter().map(|task| task.id.clone()).collect();
        let mut selected = state.selected.clone();
        selected.retain(|id| !scope_ids.contains(id));
        if mode != "none" {
            for task in in_scope {
                let include = selectable_task(task, state.exclude_ungraded)
                    && (mode == "all" || task.is_compulsory)
                    && (mode != "pending" || task.status.as_str() != "done");
                if include {
                    selected.insert(task.id.clone());
                }
            }
        }
        state.selected = selected;
        Ok(())
    }

    /// 运行当前选中的目录任务，并将求解结果回写到工作台任务列表。
    pub fn run_selected_tasks(
        &self,
        solver: &Solver,
        opener: &mut dyn TaskOpener,
    ) -> Result<BatchReport, WorkbenchError> {
        let mut tasks = {
            let mut state = self.lock();
            ensure_ready_idle(&state)?;
            let selected: Vec<TaskInfo> = state
                .tasks
                .iter()
                .filter(|task| state.selected.contains(&task.id))
                .cloned()
                .collect();
            if selected.is_empty() {
                return Err(WorkbenchError::NoSelectedTasks);
            }
            state.operation = Some("run".to_owned());
            state.status = "正在处理".to_owned();
            state.error.clear();
            state.completed = 0;
            state.total = selected.len();
            solver.clear_stop();
            selected
        };

        let report = solver.process_tasks(opener, &mut tasks);
        let mut state = self.lock();
        for updated in tasks {
            let updated_id = updated.id.clone();
            let completed = updated.status.as_str() == "done";
            if let Some(task) = state.tasks.iter_mut().find(|task| task.id == updated_id) {
                *task = updated;
            }
            if completed {
                state.selected.remove(&updated_id);
            }
        }
        state.completed = report.completed;
        state.total = report.total;
        state.operation = None;
        state.status = if report.stopped {
            "已停止".to_owned()
        } else if report.aborted || report.failed > 0 || report.unconfirmed > 0 {
            "需要检查".to_owned()
        } else {
            "就绪".to_owned()
        };
        state.error = if report.unconfirmed > 0 {
            format!("{} 项任务等待平台确认", report.unconfirmed)
        } else if report.failed > 0 {
            format!("{} 项任务未能完成", report.failed)
        } else {
            String::new()
        };
        Ok(report)
    }

    /// 处理当前打开的题目页。
    pub fn run_current_page(&self, solver: &Solver) -> anyhow::Result<SolveReport> {
        {
            let mut state = self.lock();
            ensure_ready_idle(&state).map_err(anyhow::Error::new)?;
            state.operation = Some("quick".to_owned());
            state.status = "正在处理".to_owned();
            state.error.clear();
            state.completed = 0;
            state.total = 1;
            solver.clear_stop();
        }
        let result = solver.solve_current_page();
        let mut state = self.lock();
        state.operation = None;
        match &result {
            Ok(report) => {
                state.completed = usize::from(report.submitted);
                state.status = "就绪".to_owned();
            }
            Err(error) => {
                state.status = "需要检查".to_owned();
                state.error = format!("{error:#}").chars().take(250).collect();
            }
        }
        result
    }

    /// 返回适合 UI 轮询的当前工作台快照。
    pub fn snapshot(&self) -> WorkbenchSnapshot {
        let state = self.lock();
        let tasks = state
            .tasks
            .iter()
            .map(|task| {
                let (leaves, leaf_summary) = match &task.leaf_summary {
                    Some(serde_json::Value::Object(map)) => {
                        let leaves = map
                            .get("leaves")
                            .and_then(serde_json::Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let mut summary = map.clone();
                        summary.remove("leaves");
                        (leaves, Some(serde_json::Value::Object(summary)))
                    }
                    other => (Vec::new(), other.clone()),
                };
                TaskSnapshot {
                    id: task.id.clone(),
                    title: task_title(task),
                    unit: if task.unit_label.is_empty() {
                        "当前单元".to_owned()
                    } else {
                        task.unit_label.clone()
                    },
                    unit_name: task.unit_name.clone(),
                    section: if !task.section.is_empty() {
                        task.section.clone()
                    } else if !task.l2_title.is_empty() {
                        task.l2_title.clone()
                    } else {
                        "课程任务".to_owned()
                    },
                    required: task.is_compulsory,
                    scored: task.is_scored,
                    score: task.score,
                    score_abnormal: task.score_abnormal,
                    progress: task.progress,
                    status: task.status.as_str().to_owned(),
                    status_text: task.status_text.clone(),
                    upload_notes: task.upload_notes.clone(),
                    leaves,
                    leaf_summary,
                    selected: state.selected.contains(&task.id),
                }
            })
            .collect();
        WorkbenchSnapshot {
            ready: state.ready,
            busy: state.operation.is_some(),
            operation: state.operation.clone(),
            status: state.status.clone(),
            error: state.error.clone(),
            exclude_ungraded: state.exclude_ungraded,
            tasks,
            progress_completed: state.completed,
            progress_total: state.total,
            study: build_study_snapshot(&state),
        }
    }

    /// 将异步操作的结束状态回写到工作台。
    pub fn finish_operation(&self, status: impl Into<String>, error: impl Into<String>) {
        let mut state = self.lock();
        state.operation = None;
        state.status = status.into();
        state.error = error.into();
        state.study_submitting = false;
        if state.study_plan.is_some() {
            state.study_paused = true;
        }
        let _ = persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref());
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn ensure_idle(state: &State) -> Result<(), WorkbenchError> {
    if state.closed || !state.ready || state.operation.is_some() {
        Err(WorkbenchError::NotReady)
    } else {
        Ok(())
    }
}

fn ensure_no_operation(
    state: &State,
    operation_error: WorkbenchError,
) -> Result<(), WorkbenchError> {
    if state.operation.is_some() {
        Err(operation_error)
    } else {
        Ok(())
    }
}

fn ensure_ready_idle(state: &State) -> Result<(), WorkbenchError> {
    ensure_idle(state)
}

#[cfg(test)]
#[path = "workbench/tests.rs"]
mod tests;
