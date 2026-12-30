//! 可恢复学习时长计划与分段执行逻辑。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use rand::Rng;
use serde::{Deserialize, Serialize};
use unipus_browser::{Driver, ScriptArg};
use url::Url;

use crate::catalog::TaskInfo;
use crate::catalog_driver::TaskOpener;
use crate::solver::{mark_task_after_solve, Solver};
use unipus_strategies::stop::StopToken;

use super::{ensure_ready_idle, State, WorkbenchController, WorkbenchError};

const MIN_STUDY_MS: u64 = 45_000;
const MAX_STUDY_MS: u64 = 720_000;
pub(super) const MAX_STUDY_SEGMENTS: usize = 200;

/// 学习计划在工作台 API 中使用的快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudySnapshot {
    pub available: bool,
    pub running: bool,
    pub paused: bool,
    pub submitting: bool,
    #[serde(rename = "autoSubmit")]
    pub auto_submit: bool,
    #[serde(rename = "muteMedia")]
    pub mute_media: bool,
    #[serde(rename = "canResume")]
    pub can_resume: bool,
    #[serde(rename = "pendingSubmit")]
    pub pending_submit: bool,
    pub current: usize,
    pub segments: usize,
    #[serde(rename = "elapsedMs")]
    pub elapsed_ms: u64,
    #[serde(rename = "totalMs")]
    pub total_ms: u64,
    #[serde(rename = "remainingMs")]
    pub remaining_ms: u64,
    #[serde(rename = "elapsedText")]
    pub elapsed_text: String,
    #[serde(rename = "totalText")]
    pub total_text: String,
    #[serde(rename = "remainingText")]
    pub remaining_text: String,
    #[serde(rename = "taskTitle")]
    pub task_title: String,
    pub warning: String,
}

/// 一段学习计划的提交状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubmitState {
    Pending,
    Done,
    Failed,
    Skipped,
}

/// 学习计划中的一个计时任务。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudySegment {
    /// 与课程目录任务匹配的稳定键。
    pub task_key: String,
    /// 展示用任务标题。
    #[serde(default)]
    pub title: String,
    /// 目标学习时长，毫秒。
    pub target_ms: u64,
    /// 已累计学习时长，毫秒。
    #[serde(default)]
    pub elapsed_ms: u64,
    /// 自动提交状态。未设置时在 JSON 中省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_state: Option<SubmitState>,
    /// 用户主动跳过该分段。
    #[serde(default, skip_serializing_if = "is_false")]
    pub skipped: bool,
}

/// 可持久化学习时长计划。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudyPlan {
    /// 持久化格式版本。
    #[serde(default = "plan_version")]
    pub version: u32,
    /// 批量任务或当前题目页。
    pub kind: StudyPlanKind,
    /// 创建计划时输入的分钟数。
    pub minutes: u64,
    /// 计划总时长，毫秒。
    pub total_ms: u64,
    /// 到达时长后自动作答并提交。
    #[serde(default)]
    pub auto_submit: bool,
    /// 学习计时期间静音媒体。
    #[serde(default = "default_true")]
    pub mute_media: bool,
    /// 当前页计划记录的页面 URL。
    #[serde(default)]
    pub current_url: String,
    /// 当前页计划记录的页面标题。
    #[serde(default)]
    pub current_title: String,
    /// 批量计划所属课程键。
    #[serde(default)]
    pub course_key: String,
    /// 混合勾选时从学习时长计划中自动排除的非必修任务数。
    #[serde(default)]
    pub skipped_elective_count: usize,
    /// 所选任务全部为非必修时为 true；保留执行并向用户提醒。
    #[serde(default)]
    pub all_elective: bool,
    /// 创建计划时需要向用户展示的提示。
    #[serde(default)]
    pub warning: String,
    /// 当前分段下标，可等于 segments.len() 表示完成。
    #[serde(default)]
    pub current_index: usize,
    /// 按顺序执行的学习分段。
    pub segments: Vec<StudySegment>,
}

/// 学习计划类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StudyPlanKind {
    Batch,
    Current,
}

impl WorkbenchController {
    /// 创建按目录任务分配的学习时长计划。
    pub fn create_study_plan(
        &self,
        minutes: u64,
        auto_submit: bool,
        mute_media: bool,
    ) -> Result<StudyPlan, WorkbenchError> {
        validate_minutes(minutes)?;
        let mut state = self.lock();
        ensure_ready_idle(&state)?;
        if has_unfinished_plan(&state) {
            return Err(WorkbenchError::ExistingPlan);
        }
        if state.selected.is_empty() {
            return Err(WorkbenchError::NoSelectedTasks);
        }

        let selected: Vec<&TaskInfo> = state
            .tasks
            .iter()
            .filter(|task| state.selected.contains(&task.id))
            .collect();
        let required: Vec<&TaskInfo> = selected
            .iter()
            .copied()
            .filter(|task| task.is_compulsory)
            .collect();
        let skipped_elective_count = selected.len().saturating_sub(required.len());
        let all_elective = !selected.is_empty() && required.is_empty();
        let selected = if required.is_empty() {
            selected
        } else {
            required
        };
        let warning = if all_elective {
            "所选任务均为非必修，平台可能不计入学习时长。".to_owned()
        } else if skipped_elective_count > 0 {
            format!("学习时长模式已跳过 {skipped_elective_count} 项非必修任务。")
        } else {
            String::new()
        };
        let course_keys: BTreeSet<String> = selected
            .iter()
            .map(|task| study_course_key(task))
            .filter(|key| !key.is_empty())
            .collect();
        if course_keys.len() > 1 {
            return Err(WorkbenchError::MixedCourses);
        }
        let course_key = course_keys.into_iter().next().unwrap_or_default();
        let mut task_keys = Vec::new();
        let mut titles = Vec::new();
        let mut seen = HashSet::new();
        for task in selected {
            let key = study_task_key(task);
            if seen.insert(key.clone()) {
                task_keys.push(key);
                titles.push(task_title(task));
            }
        }
        let total_ms = minutes.saturating_mul(60_000);
        let (chosen_keys, chosen_titles) = choose_tasks(&task_keys, &titles, total_ms);
        let targets = distribute_time(total_ms, chosen_keys.len());
        let segments = chosen_keys
            .into_iter()
            .zip(chosen_titles)
            .zip(targets)
            .map(|((task_key, title), target_ms)| StudySegment {
                task_key,
                title,
                target_ms,
                elapsed_ms: 0,
                submit_state: None,
                skipped: false,
            })
            .collect();
        let plan = StudyPlan {
            version: plan_version(),
            kind: StudyPlanKind::Batch,
            minutes,
            total_ms,
            auto_submit,
            mute_media,
            current_url: String::new(),
            current_title: String::new(),
            course_key,
            skipped_elective_count,
            all_elective,
            warning,
            current_index: 0,
            segments,
        };
        state.study_plan = Some(plan.clone());
        state.study_paused = true;
        persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())?;
        Ok(plan)
    }

    /// 为当前题目页创建学习时长计划。
    pub fn create_current_study_plan(
        &self,
        minutes: u64,
        current_url: &str,
        current_title: &str,
        auto_submit: bool,
        mute_media: bool,
    ) -> Result<StudyPlan, WorkbenchError> {
        validate_minutes(minutes)?;
        let mut state = self.lock();
        ensure_ready_idle(&state)?;
        if has_unfinished_plan(&state) {
            return Err(WorkbenchError::ExistingPlan);
        }
        if current_url.trim().is_empty() {
            return Err(WorkbenchError::CurrentPageUnavailable);
        }
        let total_ms = minutes.saturating_mul(60_000);
        let plan = StudyPlan {
            version: plan_version(),
            kind: StudyPlanKind::Current,
            minutes,
            total_ms,
            auto_submit,
            mute_media,
            current_url: current_url.to_owned(),
            current_title: current_title.to_owned(),
            course_key: String::new(),
            skipped_elective_count: 0,
            all_elective: false,
            warning: String::new(),
            current_index: 0,
            segments: vec![StudySegment {
                task_key: "__current_page__".to_owned(),
                title: current_title.to_owned(),
                target_ms: total_ms,
                elapsed_ms: 0,
                submit_state: None,
                skipped: false,
            }],
        };
        state.study_plan = Some(plan.clone());
        state.study_paused = true;
        persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())?;
        Ok(plan)
    }

    /// 验证并准备恢复计划，当前页计划必须仍处于原 URL。开始前会清除求解器共享停止令牌。
    pub fn resume_study(
        &self,
        current_url: &str,
        solver: &Solver,
    ) -> Result<StudyPlan, WorkbenchError> {
        let mut state = self.lock();
        ensure_ready_idle(&state)?;
        let plan = state.study_plan.as_ref().ok_or(WorkbenchError::NoPlan)?;
        if plan.kind == StudyPlanKind::Current && plan.current_url != current_url {
            return Err(WorkbenchError::OriginalPageMismatch);
        }
        if plan.current_index >= plan.segments.len() {
            return Err(WorkbenchError::PlanComplete);
        }
        let plan = plan.clone();
        solver.clear_stop();
        state.study_paused = false;
        state.operation = Some("study_resume".to_owned());
        state.status = "正在学习".to_owned();
        Ok(plan)
    }

    /// 记录计划开始运行并清除求解器共享停止令牌。目录打开器应复用 `solver.stop_token()`。
    pub fn begin_study(&self, solver: &Solver) -> Result<StudyPlan, WorkbenchError> {
        let mut state = self.lock();
        ensure_ready_idle(&state)?;
        let plan = state.study_plan.as_ref().ok_or(WorkbenchError::NoPlan)?;
        if plan.current_index >= plan.segments.len() {
            return Err(WorkbenchError::PlanComplete);
        }
        let plan = plan.clone();
        solver.clear_stop();
        state.study_paused = false;
        state.study_submitting = false;
        state.study_skip_requested = false;
        state.operation = Some("study".to_owned());
        state.status = "正在学习".to_owned();
        Ok(plan)
    }

    /// 运行当前题目页学习计划。计时可暂停、跳过并在进程重启后恢复。
    /// `stop` 应来自 `solver.stop_token()`，以便工作台停止请求同步中断计时和求解。
    pub fn run_current_study_plan(&self, solver: &Solver, stop: &StopToken) -> anyhow::Result<()> {
        let result = self.run_current_study_inner(solver, stop);
        self.finish_study_run(result)
    }

    /// 运行可恢复学习计划。批量计划会逐项打开课程任务，当前页计划留在原题页执行。
    /// `stop` 应来自 `solver.stop_token()`，并传给对应的 `TaskOpener`。
    pub fn run_study_plan(
        &self,
        solver: &Solver,
        opener: &mut dyn TaskOpener,
        stop: &StopToken,
    ) -> anyhow::Result<()> {
        let kind = self
            .lock()
            .study_plan
            .as_ref()
            .map(|plan| plan.kind)
            .ok_or_else(|| anyhow::anyhow!("没有可以继续的学习时长进度。"))?;
        let result = match kind {
            StudyPlanKind::Current => self.run_current_study_inner(solver, stop),
            StudyPlanKind::Batch => self.run_batch_study_inner(solver, opener, stop),
        };
        self.finish_study_run(result)
    }

    fn finish_study_run(&self, result: anyhow::Result<bool>) -> anyhow::Result<()> {
        let mut state = self.lock();
        state.operation = None;
        state.study_submitting = false;
        match &result {
            Ok(completed) if *completed => {
                state.study_paused = false;
                state.status = "就绪".to_owned();
                state.error.clear();
                if state
                    .study_plan
                    .as_ref()
                    .is_some_and(|plan| plan.current_index >= plan.segments.len())
                {
                    state.study_plan = None;
                }
            }
            Ok(_) => {
                state.study_paused = state.study_plan.is_some();
                state.status = "已停止".to_owned();
                state.error.clear();
            }
            Err(error) => {
                state.study_paused = state.study_plan.is_some();
                state.status = "需要检查".to_owned();
                state.error = format!("{error:#}").chars().take(250).collect();
            }
        }
        persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())
            .map_err(anyhow::Error::new)?;
        result.map(|_| ())
    }

    fn run_batch_study_inner(
        &self,
        solver: &Solver,
        opener: &mut dyn TaskOpener,
        stop: &StopToken,
    ) -> anyhow::Result<bool> {
        let (plan, tasks) = {
            let mut state = self.lock();
            if !matches!(state.operation.as_deref(), Some("study" | "study_resume")) {
                anyhow::bail!("当前没有正在运行的学习时长。");
            }
            let plan = state
                .study_plan
                .clone()
                .ok_or_else(|| anyhow::anyhow!("没有可以继续的学习时长进度。"))?;
            if plan.kind != StudyPlanKind::Batch {
                anyhow::bail!("当前学习时长计划属于当前题目页，请通过当前页面入口运行。");
            }
            let task_by_key: HashMap<String, TaskInfo> = state
                .tasks
                .iter()
                .cloned()
                .map(|task| (study_task_key(&task), task))
                .collect();
            if !plan.course_key.is_empty()
                && !state
                    .tasks
                    .iter()
                    .any(|task| study_course_key(task) == plan.course_key)
            {
                anyhow::bail!("当前扫描的课程与学习时长进度不一致，请切回原课程并重新扫描。");
            }
            let missing: Vec<String> = plan.segments[plan.current_index.min(plan.segments.len())..]
                .iter()
                .filter(|segment| !task_by_key.contains_key(&segment.task_key))
                .map(|segment| {
                    if segment.title.trim().is_empty() {
                        segment.task_key.clone()
                    } else {
                        segment.title.clone()
                    }
                })
                .collect();
            if !missing.is_empty() {
                anyhow::bail!(
                    "学习时长进度中的课程任务未找到，请重新扫描课程目录后继续：{}",
                    missing.join("、")
                );
            }
            state.total = plan.segments.len();
            state.completed = plan.current_index;
            (plan, task_by_key)
        };

        for index in plan.current_index..plan.segments.len() {
            if stop.is_cancelled() {
                return Ok(false);
            }
            if self.take_skip_request() {
                self.skip_current_study_segment(index)?;
                continue;
            }
            let segment = {
                let state = self.lock();
                state
                    .study_plan
                    .as_ref()
                    .and_then(|plan| plan.segments.get(index))
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("当前学习时长分段已不存在"))?
            };
            let task = tasks.get(&segment.task_key).cloned().ok_or_else(|| {
                anyhow::anyhow!("学习时长进度中的课程任务未找到，请重新扫描课程目录后继续。")
            })?;
            let auto_submit = plan.auto_submit;
            let pending_submit = auto_submit && segment.submit_state == Some(SubmitState::Pending);
            if pending_submit {
                let mut state = self.lock();
                state.study_submitting = true;
                state.status = "学习中 · 正在提交".to_owned();
            }
            opener
                .open_task(&task, Duration::from_secs(12))
                .map_err(|error| anyhow::anyhow!("无法打开学习任务 {}：{error}", segment.title))?;
            let current_url = solver
                .driver()
                .current_url()
                .map_err(|error| anyhow::anyhow!("读取已打开学习任务的页面地址失败：{error}"))?;
            if current_url.trim().is_empty() {
                anyhow::bail!("学习任务页面地址为空，学习时长已暂停并保留进度。");
            }
            if !wait_study_page_ready(solver.driver(), stop, self) {
                if stop.is_cancelled() {
                    return Ok(false);
                }
                if self.take_skip_request() {
                    self.skip_current_study_segment(index)?;
                    continue;
                }
                anyhow::bail!("题目页面未就绪，学习时长已暂停并保留进度。");
            }

            if plan.mute_media {
                set_study_media_muted(solver.driver(), true);
            }
            resume_study_media(solver.driver(), plan.mute_media);
            let timer_result = if pending_submit {
                Ok(StudyTimerOutcome::ReachedTarget)
            } else {
                self.run_study_timer(index, &segment, Some(&current_url), solver.driver(), stop)
            };
            if plan.mute_media {
                set_study_media_muted(solver.driver(), false);
            }
            match timer_result? {
                StudyTimerOutcome::Stopped => return Ok(false),
                StudyTimerOutcome::Skipped => continue,
                StudyTimerOutcome::ReachedTarget => {}
            }
            if !auto_submit {
                continue;
            }
            if stop.is_cancelled() {
                self.keep_current_submission_pending()?;
                return Ok(false);
            }

            solver.clear_processed();
            let report = match solver.solve_current_page_for_task(Some(&segment.title)) {
                Ok(report) if report.submitted => report,
                Ok(_) => {
                    self.keep_current_submission_pending()?;
                    anyhow::bail!("当前页面作答或提交未确认，学习时长已暂停并保留进度。");
                }
                Err(error) => {
                    self.keep_current_submission_pending()?;
                    if stop.is_cancelled() {
                        return Ok(false);
                    }
                    return Err(error.context("当前页面作答或提交未确认，学习时长已暂停并保留进度"));
                }
            };
            {
                let mut state = self.lock();
                let updated_id = state
                    .tasks
                    .iter_mut()
                    .find(|candidate| study_task_key(candidate) == segment.task_key)
                    .map(|updated_task| {
                        let _ = mark_task_after_solve(updated_task, &report, &segment.title);
                        updated_task.id.clone()
                    });
                if let Some(updated_id) = updated_id {
                    state.selected.remove(&updated_id);
                }
            }
            self.confirm_current_segment()?;
        }
        Ok(true)
    }

    fn run_current_study_inner(&self, solver: &Solver, stop: &StopToken) -> anyhow::Result<bool> {
        let plan = {
            let state = self.lock();
            if !matches!(state.operation.as_deref(), Some("study" | "study_resume")) {
                anyhow::bail!("当前没有正在运行的学习时长。");
            }
            state
                .study_plan
                .clone()
                .ok_or_else(|| anyhow::anyhow!("没有可以继续的学习时长进度。"))?
        };
        if plan.kind != StudyPlanKind::Current {
            anyhow::bail!("当前学习时长计划属于课程任务，请通过批量学习入口运行。");
        }
        if solver.driver().current_url()? != plan.current_url {
            anyhow::bail!("当前页面与学习时长进度不一致，请切回原题页后继续。");
        }
        if !wait_study_page_ready(solver.driver(), stop, self) {
            if stop.is_cancelled() {
                return Ok(false);
            }
            anyhow::bail!("当前题目页尚未就绪，学习时长已暂停并保留进度。");
        }

        let mute_media = plan.mute_media;
        if mute_media {
            set_study_media_muted(solver.driver(), true);
        }
        resume_study_media(solver.driver(), mute_media);
        let result = self.run_current_study_segment(solver, stop, &plan);
        if mute_media {
            set_study_media_muted(solver.driver(), false);
        }
        result
    }

    fn run_current_study_segment(
        &self,
        solver: &Solver,
        stop: &StopToken,
        plan: &StudyPlan,
    ) -> anyhow::Result<bool> {
        let (index, segment) = {
            let mut state = self.lock();
            let plan = state
                .study_plan
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("没有可以继续的学习时长进度。"))?;
            let index = plan.current_index;
            let segment = plan
                .segments
                .get(index)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("学习时长计划已经完成，请清除后创建新计划。"))?;
            state.study_submitting =
                plan.auto_submit && segment.submit_state == Some(SubmitState::Pending);
            (index, segment)
        };
        let pending_submit = plan.auto_submit && segment.submit_state == Some(SubmitState::Pending);
        if !pending_submit {
            match self.run_study_timer(
                index,
                &segment,
                Some(plan.current_url.as_str()),
                solver.driver(),
                stop,
            )? {
                StudyTimerOutcome::Stopped => return Ok(false),
                StudyTimerOutcome::Skipped => return Ok(true),
                StudyTimerOutcome::ReachedTarget => {}
            }
        }
        if !plan.auto_submit {
            return Ok(true);
        }
        if stop.is_cancelled() {
            self.keep_current_submission_pending()?;
            return Ok(false);
        }
        solver.clear_processed();
        let report = match solver.solve_current_page() {
            Ok(report) if report.submitted => report,
            Ok(_) => {
                self.keep_current_submission_pending()?;
                anyhow::bail!("当前页面作答或提交未确认，学习时长已暂停并保留进度。");
            }
            Err(error) => {
                self.keep_current_submission_pending()?;
                return Err(error.context("当前页面作答或提交未确认，学习时长已暂停并保留进度"));
            }
        };
        let _ = report;
        self.confirm_current_segment()?;
        Ok(true)
    }

    fn run_study_timer(
        &self,
        index: usize,
        segment: &StudySegment,
        expected_url: Option<&str>,
        driver: &dyn Driver,
        stop: &StopToken,
    ) -> anyhow::Result<StudyTimerOutcome> {
        let target_ms = segment.target_ms.max(1);
        let mut elapsed_ms = segment.elapsed_ms.min(target_ms);
        let mut previous = Instant::now();
        let mut last_persist = previous;
        let mut next_keep_alive = previous + Duration::from_secs(60);
        loop {
            if stop.is_cancelled() {
                self.update_segment_elapsed(index, elapsed_ms, true, true)?;
                return Ok(StudyTimerOutcome::Stopped);
            }
            if self.take_skip_request() {
                self.redistribute_current_study_segment(index, elapsed_ms)?;
                return Ok(StudyTimerOutcome::Skipped);
            }
            if let Some(expected_url) = expected_url {
                if driver.current_url()? != expected_url {
                    anyhow::bail!("当前题目页已变化，学习时长已暂停并保留进度。");
                }
            }
            let now = Instant::now();
            let paused = self.lock().study_paused;
            if paused {
                previous = now;
            } else {
                let delta_ms = now
                    .duration_since(previous)
                    .as_millis()
                    .min(u64::MAX as u128) as u64;
                if delta_ms <= 30_000 {
                    elapsed_ms = elapsed_ms.saturating_add(delta_ms).min(target_ms);
                }
                if now >= next_keep_alive {
                    study_keep_alive(driver);
                    next_keep_alive = now + Duration::from_secs(60);
                }
                self.update_segment_elapsed(index, elapsed_ms, false, false)?;
                if elapsed_ms >= target_ms {
                    self.mark_timer_complete(index, target_ms)?;
                    return Ok(StudyTimerOutcome::ReachedTarget);
                }
                if now.duration_since(last_persist) >= Duration::from_secs(5) {
                    let state = self.lock();
                    persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())
                        .map_err(anyhow::Error::new)?;
                    last_persist = now;
                }
                previous = now;
            }
            if stop.wait(Duration::from_millis(250)) {
                self.update_segment_elapsed(index, elapsed_ms, true, true)?;
                return Ok(StudyTimerOutcome::Stopped);
            }
        }
    }

    fn update_segment_elapsed(
        &self,
        index: usize,
        elapsed_ms: u64,
        paused: bool,
        persist: bool,
    ) -> anyhow::Result<()> {
        let mut state = self.lock();
        let plan = state
            .study_plan
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("学习时长计划已不存在"))?;
        let segment = plan
            .segments
            .get_mut(index)
            .ok_or_else(|| anyhow::anyhow!("当前学习时长分段已不存在"))?;
        segment.elapsed_ms = elapsed_ms.min(segment.target_ms);
        state.study_paused = paused;
        state.status = format!("学习中 {}", format_study_time(elapsed_ms));
        if persist {
            persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())
                .map_err(anyhow::Error::new)
        } else {
            Ok(())
        }
    }

    fn mark_timer_complete(&self, index: usize, target_ms: u64) -> anyhow::Result<()> {
        let mut state = self.lock();
        let plan = state
            .study_plan
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("学习时长计划已不存在"))?;
        let auto_submit = plan.auto_submit;
        let segment = plan
            .segments
            .get_mut(index)
            .ok_or_else(|| anyhow::anyhow!("当前学习时长分段已不存在"))?;
        segment.elapsed_ms = target_ms;
        if auto_submit {
            segment.submit_state = Some(SubmitState::Pending);
        } else {
            plan.current_index = index + 1;
            state.completed = index + 1;
        }
        state.study_submitting = auto_submit;
        state.status = if auto_submit {
            "学习时长完成 · 正在作答提交".to_owned()
        } else {
            "学习时长完成".to_owned()
        };
        persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())
            .map_err(anyhow::Error::new)
    }

    pub(super) fn redistribute_current_study_segment(
        &self,
        index: usize,
        elapsed_ms: u64,
    ) -> anyhow::Result<()> {
        let mut state = self.lock();
        let plan = state
            .study_plan
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("学习时长计划已不存在"))?;
        let (unspent, remaining_weights) = {
            let segment = plan
                .segments
                .get_mut(index)
                .ok_or_else(|| anyhow::anyhow!("当前学习时长分段已不存在"))?;
            let unspent = segment.target_ms.saturating_sub(elapsed_ms);
            segment.elapsed_ms = elapsed_ms.min(segment.target_ms);
            segment.target_ms = segment.elapsed_ms;
            segment.skipped = true;
            let remaining_weights = plan.segments[index + 1..]
                .iter()
                .map(|part| part.target_ms.saturating_sub(part.elapsed_ms).max(1))
                .collect::<Vec<_>>();
            (unspent, remaining_weights)
        };
        if unspent > 0 && !remaining_weights.is_empty() {
            let weight_sum = remaining_weights
                .iter()
                .fold(0_u64, |sum, weight| sum.saturating_add(*weight))
                .max(1);
            let mut assigned = 0_u64;
            let final_position = remaining_weights.len() - 1;
            for (offset, weight) in remaining_weights.iter().enumerate() {
                let addition = if offset == final_position {
                    unspent.saturating_sub(assigned)
                } else {
                    (round_ties_even(unspent as f64 * *weight as f64 / weight_sum as f64) as u64)
                        .min(unspent.saturating_sub(assigned))
                };
                let target = &mut plan.segments[index + 1 + offset].target_ms;
                *target = target.saturating_add(addition);
                assigned = assigned.saturating_add(addition);
            }
        } else if unspent > 0 {
            plan.total_ms = plan.total_ms.saturating_sub(unspent).max(1);
        }
        plan.current_index = index + 1;
        state.completed = index + 1;
        state.study_skip_requested = false;
        state.study_submitting = false;
        persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())
            .map_err(anyhow::Error::new)
    }

    fn skip_current_study_segment(&self, index: usize) -> anyhow::Result<()> {
        let elapsed_ms = self
            .lock()
            .study_plan
            .as_ref()
            .and_then(|plan| plan.segments.get(index))
            .map(|segment| segment.elapsed_ms)
            .ok_or_else(|| anyhow::anyhow!("当前学习时长分段已不存在"))?;
        self.redistribute_current_study_segment(index, elapsed_ms)
    }

    /// 暂停或继续当前计时。
    pub fn pause_study(&self, paused: bool) -> Result<(), WorkbenchError> {
        let mut state = self.lock();
        if !matches!(state.operation.as_deref(), Some("study" | "study_resume")) {
            return Err(WorkbenchError::NotRunning);
        }
        if paused && state.study_submitting {
            return Err(WorkbenchError::SubmittingCannotPause);
        }
        state.study_paused = paused;
        Ok(())
    }

    /// 请求跳过当前分段。计时运行层应在安全边界完成时长重分配。
    pub fn skip_study_segment(&self) -> Result<(), WorkbenchError> {
        let mut state = self.lock();
        if !matches!(state.operation.as_deref(), Some("study" | "study_resume")) {
            return Err(WorkbenchError::NotRunning);
        }
        if state.study_submitting {
            return Err(WorkbenchError::SubmittingCannotSkip);
        }
        state.study_skip_requested = true;
        Ok(())
    }

    /// 读取并清除跳过请求。
    pub fn take_skip_request(&self) -> bool {
        let mut state = self.lock();
        std::mem::take(&mut state.study_skip_requested)
    }

    /// 标记当前分段进入提交阶段。
    pub fn set_study_submitting(&self, submitting: bool) {
        self.lock().study_submitting = submitting;
    }

    /// 标记当前分段的提交成功，并推进到下一个分段。
    pub fn confirm_current_segment(&self) -> Result<(), WorkbenchError> {
        let mut state = self.lock();
        let plan = state.study_plan.as_mut().ok_or(WorkbenchError::NoPlan)?;
        let segment = plan
            .segments
            .get_mut(plan.current_index)
            .ok_or(WorkbenchError::NoCurrentSegment)?;
        segment.elapsed_ms = segment.target_ms;
        segment.submit_state = Some(SubmitState::Done);
        plan.current_index += 1;
        state.completed = plan.current_index;
        state.study_submitting = false;
        persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())?;
        Ok(())
    }

    /// 保留待提交状态并暂停计划，便于在平台未确认时安全续跑。
    pub fn keep_current_submission_pending(&self) -> Result<(), WorkbenchError> {
        let mut state = self.lock();
        let plan = state.study_plan.as_mut().ok_or(WorkbenchError::NoPlan)?;
        let segment = plan
            .segments
            .get_mut(plan.current_index)
            .ok_or(WorkbenchError::NoCurrentSegment)?;
        segment.elapsed_ms = segment.target_ms;
        segment.submit_state = Some(SubmitState::Pending);
        state.study_paused = true;
        state.study_submitting = false;
        persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())?;
        Ok(())
    }

    /// 停止当前学习操作并保留计划。
    pub fn stop_study(&self) -> Result<(), WorkbenchError> {
        let mut state = self.lock();
        if !matches!(state.operation.as_deref(), Some("study" | "study_resume")) {
            return Err(WorkbenchError::NotRunning);
        }
        state.operation = None;
        state.study_paused = state.study_plan.is_some();
        state.study_submitting = false;
        state.status = "已停止".to_owned();
        persist_plan(self.study_state_path.as_deref(), state.study_plan.as_ref())?;
        Ok(())
    }

    /// 删除暂停的学习计划。
    pub fn clear_study_plan(&self) -> Result<(), WorkbenchError> {
        let mut state = self.lock();
        if matches!(state.operation.as_deref(), Some("study" | "study_resume")) {
            return Err(WorkbenchError::MustStopBeforeClear);
        }
        state.study_plan = None;
        state.study_paused = false;
        state.study_submitting = false;
        state.study_skip_requested = false;
        persist_plan(self.study_state_path.as_deref(), None)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StudyTimerOutcome {
    Stopped,
    Skipped,
    ReachedTarget,
}

fn wait_study_page_ready(
    driver: &dyn Driver,
    stop: &StopToken,
    controller: &WorkbenchController,
) -> bool {
    const PROBE: &str = r#"
        const visible = el => !!el && !!el.getClientRects().length &&
            getComputedStyle(el).visibility !== 'hidden';
        if (!document.body || document.readyState === 'loading') return false;
        if (document.querySelector('[class*="unitTabScrollContainer"]')) return false;
        const selectors = [
            '.layoutBody-container', '.question-common-abs-question-container',
            '.question-abs-question', '.question-common-course-page',
            '.oral-study-sentence', '.p-oral-personal-state',
            '[class*="question-container"]', '[class*="playerContent"]',
            'video', 'audio'
        ];
        return selectors.some(selector => [...document.querySelectorAll(selector)].some(visible)) ||
            (document.body.innerText || '').trim().length > 80;
    "#;
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        if stop.is_cancelled() || controller.lock().study_skip_requested {
            return false;
        }
        if driver
            .execute_script(PROBE, &[])
            .is_ok_and(|value| value.truthy())
        {
            return true;
        }
        if stop.wait(Duration::from_millis(250)) {
            return false;
        }
    }
    false
}

fn set_study_media_muted(driver: &dyn Driver, muted: bool) {
    const SCRIPT: &str = r#"
        const enable = !!arguments[0];
        const visited = new Set();
        const applyDocument = doc => {
            if (!doc || visited.has(doc)) return;
            visited.add(doc);
            const win = doc.defaultView;
            if (!win) return;
            let state = win.__unipusStudyMediaMute;
            if (enable) {
                if (!state) {
                    const touched = new Set();
                    const silence = node => {
                        if (!node || !node.matches || !node.matches('audio,video')) return;
                        if (!touched.has(node)) {
                            touched.add(node);
                            node.__unipusStudyAudioState = {muted: node.muted, volume: node.volume};
                        }
                        node.muted = true;
                    };
                    const observer = new MutationObserver(records => {
                        for (const record of records) for (const node of record.addedNodes) {
                            if (node.nodeType !== 1) continue;
                            silence(node);
                            node.querySelectorAll?.('audio,video').forEach(silence);
                        }
                    });
                    observer.observe(doc.documentElement || doc, {childList: true, subtree: true});
                    state = {observer, touched};
                    win.__unipusStudyMediaMute = state;
                }
                doc.querySelectorAll('audio,video').forEach(node => {
                    if (!state.touched.has(node)) {
                        state.touched.add(node);
                        node.__unipusStudyAudioState = {muted: node.muted, volume: node.volume};
                    }
                    node.muted = true;
                });
            } else if (state) {
                state.observer.disconnect();
                for (const node of state.touched) {
                    try {
                        const previous = node.__unipusStudyAudioState;
                        if (previous) {
                            node.muted = previous.muted;
                            node.volume = previous.volume;
                            delete node.__unipusStudyAudioState;
                        }
                    } catch (_) {}
                }
                delete win.__unipusStudyMediaMute;
            }
            for (const frame of doc.querySelectorAll('iframe')) {
                try { if (frame.contentDocument) applyDocument(frame.contentDocument); } catch (_) {}
            }
        };
        applyDocument(document);
        return true;
    "#;
    let _ = driver.execute_script(SCRIPT, &[ScriptArg::from(serde_json::Value::Bool(muted))]);
}

fn resume_study_media(driver: &dyn Driver, muted: bool) {
    const SCRIPT: &str = r#"
        const mute = !!arguments[0], visited = new Set();
        const resumeFirst = doc => {
            if (!doc || visited.has(doc)) return;
            visited.add(doc);
            for (const media of doc.querySelectorAll('video, audio')) {
                const isAudio = media.tagName === 'AUDIO';
                const playableAudio = isAudio && Boolean(
                    media.currentSrc || media.src || media.querySelector('source[src]'));
                if (!playableAudio && !media.getClientRects().length) continue;
                if (mute) media.muted = true;
                if (media.paused) {
                    try { const result = media.play(); if (result?.catch) result.catch(() => {}); }
                    catch (_) {}
                }
                break;
            }
            for (const frame of doc.querySelectorAll('iframe')) {
                try { if (frame.contentDocument) resumeFirst(frame.contentDocument); } catch (_) {}
            }
        };
        resumeFirst(document);
    "#;
    let _ = driver.execute_script(SCRIPT, &[ScriptArg::from(serde_json::Value::Bool(muted))]);
}

fn study_keep_alive(driver: &dyn Driver) {
    const SCRIPT: &str = r#"
        const x = Math.max(1, Math.min(innerWidth - 2, innerWidth / 2));
        const y = Math.max(1, Math.min(innerHeight - 2, innerHeight / 2));
        const target = document.elementFromPoint(x, y) || document;
        target.dispatchEvent(new MouseEvent('mousemove', {
            bubbles: true, clientX: x, clientY: y, view: window
        }));
        const before = window.scrollY;
        if (document.documentElement.scrollHeight > innerHeight + 2) {
            window.scrollBy(0, 1);
            window.scrollTo(0, before);
        }
    "#;
    let _ = driver.execute_script(SCRIPT, &[]);
}

fn plan_version() -> u32 {
    1
}

fn default_true() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn validate_minutes(minutes: u64) -> Result<(), WorkbenchError> {
    if !(1..=1440).contains(&minutes) {
        Err(WorkbenchError::MinutesOutOfRange)
    } else {
        Ok(())
    }
}

fn has_unfinished_plan(state: &State) -> bool {
    state
        .study_plan
        .as_ref()
        .is_some_and(|plan| plan.current_index < plan.segments.len())
}

pub(super) fn task_title(task: &TaskInfo) -> String {
    if task.l1_title.trim().is_empty() {
        task.display.clone()
    } else {
        task.l1_title.clone()
    }
}

fn study_task_key(task: &TaskInfo) -> String {
    let unit = if task.unit_label.is_empty() {
        task.unit_name.as_str()
    } else {
        task.unit_label.as_str()
    };
    let unit_id = if task.unit_id.is_empty() {
        format!("index:{}", task.unit_idx)
    } else {
        task.unit_id.clone()
    };
    let section = if task.section.is_empty() {
        task.l2_title.as_str()
    } else {
        task.section.as_str()
    };
    serde_json::to_string(&[
        unit.to_owned(),
        unit_id,
        section.to_owned(),
        task_title(task),
        task.name_occurrence.to_string(),
    ])
    .unwrap_or_default()
}

pub(super) fn study_course_key(task: &TaskInfo) -> String {
    let url = task.directory_url.trim();
    if url.is_empty() {
        return String::new();
    }
    if let Ok(parsed) = Url::parse(url) {
        let mut previous = None;
        for segment in parsed.path_segments().into_iter().flatten() {
            if previous == Some("resource-detail") && !segment.is_empty() {
                return format!("resource:{segment}");
            }
            previous = Some(segment);
        }
        if let Some((_, resource_id)) = parsed
            .query_pairs()
            .find(|(name, _)| name == "courseResourceId")
        {
            return format!("resource:{resource_id}");
        }
    }
    url.trim_end_matches('/').to_owned()
}

fn choose_tasks(
    task_keys: &[String],
    titles: &[String],
    total_ms: u64,
) -> (Vec<String>, Vec<String>) {
    if task_keys.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut count = task_keys.len();
    if count > 1 && total_ms < MIN_STUDY_MS {
        count = 1;
    } else if count > 1 && total_ms / (count as u64) < MIN_STUDY_MS {
        count = ((total_ms / MIN_STUDY_MS) as usize).clamp(1, task_keys.len());
    }
    let mut chosen: Vec<usize> = if count == task_keys.len() {
        (0..count).collect()
    } else {
        (0..count)
            .map(|index| ((index * task_keys.len()) / count).min(task_keys.len() - 1))
            .collect()
    };
    chosen.truncate(MAX_STUDY_SEGMENTS);
    if total_ms / count.max(1) as u64 > MAX_STUDY_MS {
        let rounds = ((total_ms as f64 / (count as f64 * MAX_STUDY_MS as f64)).ceil() as usize)
            .min((MAX_STUDY_SEGMENTS / count).max(1));
        let base = chosen.clone();
        chosen = base
            .into_iter()
            .cycle()
            .take(count.saturating_mul(rounds).min(MAX_STUDY_SEGMENTS))
            .collect();
    }
    (
        chosen
            .iter()
            .map(|index| task_keys[*index].clone())
            .collect(),
        chosen.iter().map(|index| titles[*index].clone()).collect(),
    )
}

fn distribute_time(total_ms: u64, count: usize) -> Vec<u64> {
    if count == 0 {
        return Vec::new();
    }
    let mut rng = rand::rng();
    let weights: Vec<f64> = (0..count)
        .map(|_| (1.0 + rng.random_range(-0.18_f64..=0.18_f64)).max(0.2))
        .collect();
    let weight_sum: f64 = weights.iter().sum();
    let mut targets: Vec<u64> = weights
        .iter()
        .map(|weight| round_ties_even(total_ms as f64 * weight / weight_sum).max(1.0) as u64)
        .collect();
    let assigned: i128 = targets.iter().map(|value| *value as i128).sum();
    let difference = total_ms as i128 - assigned;
    if let Some(last) = targets.last_mut() {
        *last = (*last as i128 + difference).max(1) as u64;
    }
    let assigned: u64 = targets.iter().sum();
    if assigned < total_ms {
        targets[0] = targets[0].saturating_add(total_ms - assigned);
    }
    targets
}

fn round_ties_even(value: f64) -> f64 {
    let floor = value.floor();
    let fraction = value - floor;
    if fraction < 0.5 {
        floor
    } else if fraction > 0.5 || (floor as i128) % 2 != 0 {
        floor + 1.0
    } else {
        floor
    }
}

pub(super) fn build_study_snapshot(state: &State) -> StudySnapshot {
    let Some(plan) = state.study_plan.as_ref() else {
        return empty_study_snapshot();
    };
    let index = plan.current_index.min(plan.segments.len());
    let elapsed_ms = plan
        .segments
        .iter()
        .fold(0_u64, |sum, segment| sum.saturating_add(segment.elapsed_ms));
    let can_resume = if plan.kind == StudyPlanKind::Current {
        state.ready
    } else {
        state.ready
            && (plan.course_key.is_empty()
                || state
                    .tasks
                    .iter()
                    .any(|task| study_course_key(task) == plan.course_key))
            && plan.segments[index..].iter().all(|segment| {
                state
                    .tasks
                    .iter()
                    .any(|task| study_task_key(task) == segment.task_key)
            })
    };
    let current = plan.segments.get(index);
    let remaining_ms = current
        .map(|segment| segment.target_ms.saturating_sub(segment.elapsed_ms))
        .unwrap_or(0);
    StudySnapshot {
        available: !plan.segments.is_empty() && index < plan.segments.len(),
        running: matches!(state.operation.as_deref(), Some("study" | "study_resume")),
        paused: state.study_paused,
        submitting: state.study_submitting,
        auto_submit: plan.auto_submit,
        mute_media: plan.mute_media,
        can_resume: can_resume && state.operation.is_none(),
        pending_submit: current
            .is_some_and(|segment| segment.submit_state == Some(SubmitState::Pending)),
        current: index,
        segments: plan.segments.len(),
        elapsed_ms,
        total_ms: plan.total_ms,
        remaining_ms,
        elapsed_text: format_study_time(elapsed_ms),
        total_text: format_study_time(plan.total_ms),
        remaining_text: format_study_time(remaining_ms),
        task_title: current
            .map(|segment| segment.title.clone())
            .unwrap_or_default(),
        warning: plan.warning.clone(),
    }
}

fn empty_study_snapshot() -> StudySnapshot {
    StudySnapshot {
        available: false,
        running: false,
        paused: false,
        submitting: false,
        auto_submit: false,
        mute_media: true,
        can_resume: false,
        pending_submit: false,
        current: 0,
        segments: 0,
        elapsed_ms: 0,
        total_ms: 0,
        remaining_ms: 0,
        elapsed_text: "0:00".to_owned(),
        total_text: "0:00".to_owned(),
        remaining_text: "0:00".to_owned(),
        task_title: String::new(),
        warning: String::new(),
    }
}

/// 将毫秒格式化为 `M:SS` 或 `H:MM:SS`，向上取整到秒。
pub fn format_study_time(milliseconds: u64) -> String {
    let seconds = milliseconds.saturating_add(999) / 1000;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let seconds = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub(super) fn load_study_plan(path: &Path) -> Option<StudyPlan> {
    let text = fs::read_to_string(path).ok()?;
    let payload: serde_json::Value = serde_json::from_str(&text).ok()?;
    let raw_segments = payload.get("segments")?.as_array()?;
    let mut segments = Vec::with_capacity(raw_segments.len());
    for raw in raw_segments {
        let Some(object) = raw.as_object() else {
            continue;
        };
        let task_key = value_as_text(object.get("task_key"));
        if task_key.trim().is_empty() {
            continue;
        }
        let target = match object.get("target_ms") {
            None | Some(serde_json::Value::Null) => 0,
            Some(value) => match value_as_i64(value) {
                Some(value) => value,
                None => continue,
            },
        };
        let elapsed = match object.get("elapsed_ms") {
            None | Some(serde_json::Value::Null) => 0,
            Some(value) => match value_as_i64(value) {
                Some(value) => value,
                None => continue,
            },
        };
        let target_ms = target.max(1) as u64;
        let elapsed_ms = elapsed.max(0).min(target_ms as i64) as u64;
        let submit_state = match object
            .get("submit_state")
            .and_then(serde_json::Value::as_str)
        {
            Some("pending") => Some(SubmitState::Pending),
            Some("done") => Some(SubmitState::Done),
            Some("failed") => Some(SubmitState::Failed),
            Some("skipped") => Some(SubmitState::Skipped),
            _ => None,
        };
        segments.push(StudySegment {
            task_key,
            title: value_as_text(object.get("title")),
            target_ms,
            elapsed_ms,
            submit_state,
            skipped: object.get("skipped").is_some_and(value_truthy),
        });
    }
    if segments.is_empty() {
        return None;
    }
    let total_ms = payload
        .get("total_ms")
        .and_then(value_as_i64)
        .filter(|value| *value > 0)
        .map(|value| value as u64)
        .unwrap_or_else(|| {
            segments
                .iter()
                .fold(0_u64, |sum, segment| sum.saturating_add(segment.target_ms))
                .max(1)
        });
    let minutes = match payload.get("minutes") {
        None => (total_ms / 60_000).max(1),
        Some(serde_json::Value::Null) => 1,
        Some(value) => value_as_i64(value)?.max(1) as u64,
    };
    let current_index = payload
        .get("current_index")
        .and_then(value_as_i64)
        .unwrap_or(0)
        .max(0) as usize;
    Some(StudyPlan {
        version: plan_version(),
        kind: if payload.get("kind").and_then(serde_json::Value::as_str) == Some("current") {
            StudyPlanKind::Current
        } else {
            StudyPlanKind::Batch
        },
        minutes,
        total_ms,
        auto_submit: payload.get("auto_submit").is_some_and(value_truthy),
        mute_media: !matches!(
            payload.get("mute_media"),
            Some(serde_json::Value::Bool(false))
        ),
        current_url: value_as_text(payload.get("current_url")),
        current_title: value_as_text(payload.get("current_title")),
        course_key: value_as_text(payload.get("course_key")),
        skipped_elective_count: payload
            .get("skipped_elective_count")
            .and_then(value_as_i64)
            .unwrap_or(0)
            .max(0) as usize,
        all_elective: payload.get("all_elective").is_some_and(value_truthy),
        warning: value_as_text(payload.get("warning")),
        current_index: current_index.min(segments.len()),
        segments,
    })
}

fn value_as_i64(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|number| number as i64)),
        serde_json::Value::String(text) => text.parse().ok(),
        serde_json::Value::Bool(value) => Some(i64::from(*value)),
        _ => None,
    }
}

fn value_as_text(value: Option<&serde_json::Value>) -> String {
    match value {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Number(number)) => number.to_string(),
        Some(serde_json::Value::Bool(true)) => "True".to_owned(),
        Some(serde_json::Value::Bool(false)) => "False".to_owned(),
        _ => String::new(),
    }
}

fn value_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(value) => *value,
        serde_json::Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(values) => !values.is_empty(),
        serde_json::Value::Object(values) => !values.is_empty(),
    }
}

pub(super) fn persist_plan(
    path: Option<&Path>,
    plan: Option<&StudyPlan>,
) -> Result<(), WorkbenchError> {
    let Some(path) = path else {
        return Ok(());
    };
    if plan.is_none() {
        if path.exists() {
            fs::remove_file(path).map_err(|_| WorkbenchError::Persistence)?;
        }
        return Ok(());
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent).map_err(|_| WorkbenchError::Persistence)?;
    }
    let temporary = path.with_extension("json.tmp");
    let payload =
        serde_json::to_vec_pretty(plan.unwrap()).map_err(|_| WorkbenchError::Persistence)?;
    fs::write(&temporary, payload).map_err(|_| WorkbenchError::Persistence)?;
    fs::rename(&temporary, path).map_err(|_| WorkbenchError::Persistence)
}
