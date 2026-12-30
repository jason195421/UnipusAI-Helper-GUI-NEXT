use std::fs;
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::catalog::TaskInfo;
use crate::catalog::TaskStatus;
use crate::catalog_driver::TaskOpener;
use crate::solver::{Solver, SolverAnswerer};
use tempfile::tempdir;
use unipus_browser::{FakeDriver, ScriptValue};
use unipus_strategies::stop::StopToken;

fn task(id: &str, title: &str, course: &str, required: bool) -> TaskInfo {
    TaskInfo {
        id: id.to_owned(),
        l1_title: title.to_owned(),
        display: title.to_owned(),
        directory_url: course.to_owned(),
        unit_label: "Unit 1".to_owned(),
        unit_id: "unit-1".to_owned(),
        section: "Section 1".to_owned(),
        is_compulsory: required,
        status: TaskStatus::Todo,
        ..TaskInfo::default()
    }
}

fn no_answer_solver() -> Solver {
    Solver::with_answerer(Arc::new(FakeDriver::new()), Arc::new(NoAnswer))
}

struct NoAnswer;

impl SolverAnswerer for NoAnswer {
    fn is_available(&self) -> bool {
        false
    }

    fn answer(&self, _prompt: &str, _stop: &StopToken) -> Option<String> {
        None
    }
}

struct RecordingOpener {
    driver: Arc<FakeDriver>,
    opened: Vec<String>,
}

impl TaskOpener for RecordingOpener {
    fn open_task(&mut self, task: &TaskInfo, _timeout: Duration) -> Result<(), String> {
        self.opened.push(task.id.clone());
        self.driver
            .set_url(&format!("https://ucontent.unipus.cn/course/{}", task.id));
        Ok(())
    }
}

#[test]
fn current_page_plan_persists_and_restores_submission_state() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("study_session.json");
    let controller = WorkbenchController::new(Some(path.clone()));
    controller.set_ready(true);
    let plan = controller
        .create_current_study_plan(
            7,
            "https://ucontent.unipus.cn/course/task-1",
            "题目一",
            true,
            false,
        )
        .unwrap();
    assert_eq!(plan.kind, StudyPlanKind::Current);
    assert_eq!(plan.segments[0].target_ms, 420_000);

    controller.keep_current_submission_pending().unwrap();
    let restored = WorkbenchController::new(Some(path));
    restored.set_ready(true);
    let snapshot = restored.snapshot();
    assert!(snapshot.study.pending_submit);
    assert!(snapshot.study.paused);
    assert!(snapshot.study.can_resume);
    assert_eq!(snapshot.study.segments, 1);
}

#[test]
fn resume_requires_the_original_page_url() {
    let controller = WorkbenchController::new(None);
    let solver = no_answer_solver();
    controller.set_ready(true);
    controller
        .create_current_study_plan(1, "https://site/task-1", "Task", false, true)
        .unwrap();
    assert_eq!(
        controller
            .resume_study("https://site/task-2", &solver)
            .unwrap_err(),
        WorkbenchError::OriginalPageMismatch
    );
    assert_eq!(
        controller
            .resume_study("https://site/task-1", &solver)
            .unwrap()
            .kind,
        StudyPlanKind::Current
    );
}

#[test]
fn batch_plan_uses_selected_tasks_and_allocates_the_full_duration() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![
        task(
            "a",
            "Task A",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
        task(
            "b",
            "Task B",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
        task(
            "c",
            "Task C",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            false,
        ),
    ]);
    let plan = controller.create_study_plan(3, false, true).unwrap();
    assert_eq!(plan.kind, StudyPlanKind::Batch);
    assert!(!plan.segments.is_empty());
    assert_eq!(plan.total_ms, 180_000);
    assert_eq!(
        plan.segments.iter().map(|part| part.target_ms).sum::<u64>(),
        180_000
    );
    assert!(plan
        .segments
        .iter()
        .all(|part| part.task_key.contains("Task")));
}

#[test]
fn batch_plan_filters_electives_when_required_tasks_are_selected() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![
        task(
            "required",
            "Required",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
        task(
            "elective",
            "Elective",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            false,
        ),
    ]);
    controller
        .set_selection(&["required".to_owned(), "elective".to_owned()], true)
        .unwrap();

    let plan = controller.create_study_plan(10, false, true).unwrap();

    assert_eq!(plan.segments.len(), 1);
    assert!(plan.segments[0].title.contains("Required"));
    assert_eq!(plan.skipped_elective_count, 1);
    assert!(!plan.all_elective);
    assert!(plan.warning.contains("跳过 1 项非必修"));
    assert_eq!(controller.snapshot().study.warning, plan.warning);
}

#[test]
fn batch_plan_keeps_all_electives_and_warns() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![task(
        "elective",
        "Elective",
        "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
        false,
    )]);
    controller
        .set_selection(&["elective".to_owned()], true)
        .unwrap();

    let plan = controller.create_study_plan(10, false, true).unwrap();

    assert_eq!(plan.segments.len(), 1);
    assert!(plan.all_elective);
    assert!(plan.warning.contains("可能不计入学习时长"));
}

#[test]
fn plan_validation_rejects_mixed_courses_and_invalid_minutes() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![
        task(
            "a",
            "Task A",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
        task(
            "b",
            "Task B",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/43",
            true,
        ),
    ]);
    assert_eq!(
        controller.create_study_plan(0, false, true).unwrap_err(),
        WorkbenchError::MinutesOutOfRange
    );
    assert_eq!(
        controller.create_study_plan(1, false, true).unwrap_err(),
        WorkbenchError::MixedCourses
    );
}

#[test]
fn empty_selection_scope_does_not_change_task_selection() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![task(
        "required",
        "Required task",
        "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
        true,
    )]);
    controller.select_tasks("none", &[]).unwrap();
    assert!(controller.snapshot().tasks[0].selected);
    controller.select_tasks("all", &[]).unwrap();
    assert!(controller.snapshot().tasks[0].selected);
}

#[test]
fn skip_request_is_consumed_once_and_submitting_blocks_skip() {
    let controller = WorkbenchController::new(None);
    let solver = no_answer_solver();
    controller.set_ready(true);
    controller
        .create_current_study_plan(1, "https://site/task", "Task", false, true)
        .unwrap();
    controller.begin_study(&solver).unwrap();
    controller.skip_study_segment().unwrap();
    assert!(controller.take_skip_request());
    assert!(!controller.take_skip_request());
    controller.set_study_submitting(true);
    assert_eq!(
        controller.skip_study_segment().unwrap_err(),
        WorkbenchError::SubmittingCannotSkip
    );
    assert_eq!(
        controller.pause_study(true).unwrap_err(),
        WorkbenchError::SubmittingCannotPause
    );
}

#[test]
fn resume_controls_allow_pause_and_skip() {
    let controller = WorkbenchController::new(None);
    let solver = no_answer_solver();
    controller.set_ready(true);
    let url = "https://site/task";
    controller
        .create_current_study_plan(1, url, "Task", false, true)
        .unwrap();
    controller.resume_study(url, &solver).unwrap();
    controller.pause_study(true).unwrap();
    controller.pause_study(false).unwrap();
    controller.skip_study_segment().unwrap();
    assert!(controller.take_skip_request());
    controller.stop_study().unwrap();
}

#[test]
fn confirm_advances_segment_and_clear_removes_persisted_plan() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("nested/study_session.json");
    let controller = WorkbenchController::new(Some(path.clone()));
    controller.set_ready(true);
    controller
        .create_current_study_plan(1, "https://site/task", "Task", true, true)
        .unwrap();
    controller.keep_current_submission_pending().unwrap();
    controller.confirm_current_segment().unwrap();
    assert_eq!(controller.snapshot().study.current, 1);
    assert_eq!(controller.snapshot().progress_completed, 1);
    assert!(!controller.snapshot().study.available);
    assert!(path.exists());
    controller.clear_study_plan().unwrap();
    assert!(!path.exists());
}

#[test]
fn restored_segments_coerce_values_and_clamp_elapsed_time() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("study_session.json");
    fs::write(
        &path,
        r#"{
            "kind":"current",
            "current_url":"https://site/task",
            "minutes":null,
            "total_ms":null,
            "auto_submit":true,
            "mute_media":false,
            "segments":[
                {"task_key":"__current_page__","title":"Task","target_ms":"5000","elapsed_ms":"9000","submit_state":"pending"},
                {"task_key":"bad","target_ms":"invalid","elapsed_ms":0},
                {"task_key":"","target_ms":1000,"elapsed_ms":0}
            ]
        }"#,
    )
    .unwrap();
    let controller = WorkbenchController::new(Some(path));
    let solver = no_answer_solver();
    controller.set_ready(true);
    let plan = controller
        .resume_study("https://site/task", &solver)
        .unwrap();
    assert_eq!(plan.minutes, 1);
    assert_eq!(plan.total_ms, 5000);
    assert!(plan.auto_submit);
    assert!(!plan.mute_media);
    assert_eq!(plan.segments.len(), 1);
    assert_eq!(plan.segments[0].elapsed_ms, 5000);
    assert_eq!(plan.segments[0].submit_state, Some(SubmitState::Pending));
    assert!(!controller.snapshot().study.can_resume);
    assert_eq!(controller.snapshot().study.remaining_ms, 0);
}

#[test]
fn batch_plan_ignores_missing_course_keys_and_caps_repeat_count() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    let mut tasks = vec![task("a", "Task A", "", true)];
    tasks.extend((0..250).map(|index| {
        task(
            &format!("task-{index}"),
            &format!("Task {index}"),
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        )
    }));
    controller.replace_tasks(tasks);
    let plan = controller.create_study_plan(1440, false, true).unwrap();
    assert_eq!(plan.course_key, "resource:42");
    assert_eq!(plan.segments.len(), MAX_STUDY_SEGMENTS);
    assert_eq!(
        plan.segments
            .iter()
            .fold(0_u64, |sum, segment| sum.saturating_add(segment.target_ms)),
        plan.total_ms
    );
}

#[test]
fn batch_runner_opens_and_finishes_each_precompleted_segment() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![
        task(
            "a",
            "Task A",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
        task(
            "b",
            "Task B",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
    ]);
    let plan = controller.create_study_plan(2, false, true).unwrap();
    assert_eq!(plan.segments.len(), 2);
    {
        let mut state = controller.lock();
        let plan = state.study_plan.as_mut().unwrap();
        for segment in &mut plan.segments {
            segment.elapsed_ms = segment.target_ms;
        }
    }
    let mut fake = FakeDriver::new();
    fake.on_script(|script, _| {
        if script.contains("layoutBody-container") {
            Ok(ScriptValue::Json(serde_json::Value::Bool(true)))
        } else {
            Ok(ScriptValue::Null)
        }
    });
    let driver = Arc::new(fake);
    let solver = Solver::with_answerer(driver.clone(), Arc::new(NoAnswer));
    controller.begin_study(&solver).unwrap();
    let mut opener = RecordingOpener {
        driver,
        opened: Vec::new(),
    };
    controller
        .run_study_plan(&solver, &mut opener, &solver.stop_token())
        .unwrap();

    assert_eq!(opener.opened, ["a", "b"]);
    assert!(!controller.snapshot().study.available);
    assert_eq!(controller.snapshot().progress_completed, 2);
    assert_eq!(controller.snapshot().status, "就绪");
}

#[test]
fn batch_skip_redistributes_remaining_time_to_later_segments() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![
        task(
            "a",
            "Task A",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
        task(
            "b",
            "Task B",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
        task(
            "c",
            "Task C",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
            true,
        ),
    ]);
    let original = controller.create_study_plan(3, false, true).unwrap();
    assert_eq!(original.segments.len(), 3);
    let initial_total = original.total_ms;
    let initial_later_total: u64 = original.segments[1..]
        .iter()
        .map(|segment| segment.target_ms)
        .sum();
    let elapsed = original.segments[0].target_ms / 2;

    controller
        .redistribute_current_study_segment(0, elapsed)
        .unwrap();

    let state = controller.lock();
    let plan = state.study_plan.as_ref().unwrap();
    assert_eq!(plan.current_index, 1);
    assert_eq!(plan.total_ms, initial_total);
    assert_eq!(plan.segments[0].target_ms, elapsed);
    assert!(plan.segments[0].skipped);
    assert_eq!(
        plan.segments[1..]
            .iter()
            .map(|segment| segment.target_ms)
            .sum::<u64>(),
        initial_later_total + original.segments[0].target_ms - elapsed
    );
    assert_eq!(
        plan.segments
            .iter()
            .map(|segment| segment.target_ms)
            .sum::<u64>(),
        initial_total
    );
}

#[test]
fn batch_pending_submit_failure_keeps_plan_resumable() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![task(
        "a",
        "Task A",
        "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
        true,
    )]);
    controller.create_study_plan(1, true, false).unwrap();
    let mut fake = FakeDriver::new();
    fake.on_script(|script, _| {
        if script.contains("layoutBody-container") {
            Ok(ScriptValue::Json(serde_json::Value::Bool(true)))
        } else {
            Ok(ScriptValue::Null)
        }
    });
    let driver = Arc::new(fake);
    let solver = Solver::with_answerer(driver.clone(), Arc::new(NoAnswer));
    controller.begin_study(&solver).unwrap();
    controller.keep_current_submission_pending().unwrap();
    let mut opener = RecordingOpener {
        driver,
        opened: Vec::new(),
    };
    let error = controller
        .run_study_plan(&solver, &mut opener, &solver.stop_token())
        .unwrap_err();

    assert!(error.to_string().contains("当前页面作答或提交未确认"));
    let snapshot = controller.snapshot();
    assert!(snapshot.study.paused);
    assert!(snapshot.study.pending_submit);
    assert_eq!(snapshot.study.current, 0);
    assert_eq!(opener.opened, ["a"]);
}

#[test]
fn batch_stop_persists_elapsed_time_and_can_resume() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("study_session.json");
    let controller = WorkbenchController::new(Some(path.clone()));
    controller.set_ready(true);
    controller.replace_tasks(vec![task(
        "a",
        "Task A",
        "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
        true,
    )]);
    controller.create_study_plan(1, false, false).unwrap();
    let mut fake = FakeDriver::new();
    fake.on_script(|script, _| {
        if script.contains("layoutBody-container") {
            Ok(ScriptValue::Json(serde_json::Value::Bool(true)))
        } else {
            Ok(ScriptValue::Null)
        }
    });
    let driver = Arc::new(fake);
    let solver = Solver::with_answerer(driver.clone(), Arc::new(NoAnswer));
    controller.begin_study(&solver).unwrap();
    let mut opener = RecordingOpener {
        driver,
        opened: Vec::new(),
    };
    let stop = solver.stop_token();
    let stop_after_delay = stop.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        stop_after_delay.cancel();
    });
    controller
        .run_study_plan(&solver, &mut opener, &stop)
        .unwrap();
    stopper.join().unwrap();

    let snapshot = controller.snapshot();
    assert!(snapshot.study.available);
    assert!(snapshot.study.paused);
    assert!(snapshot.study.can_resume);
    assert!(snapshot.study.elapsed_ms > 0);
    assert!(snapshot.study.elapsed_ms < snapshot.study.total_ms);
    let restored = WorkbenchController::new(Some(path));
    restored.set_ready(true);
    assert_eq!(
        restored.snapshot().study.elapsed_ms,
        snapshot.study.elapsed_ms
    );
}

#[test]
fn stop_requested_after_begin_is_preserved_when_runner_starts() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![task(
        "a",
        "Task A",
        "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
        true,
    )]);
    controller.create_study_plan(1, false, false).unwrap();
    let driver = Arc::new(FakeDriver::new());
    let solver = Solver::with_answerer(driver.clone(), Arc::new(NoAnswer));
    controller.begin_study(&solver).unwrap();
    controller.request_stop(&solver);
    let mut opener = RecordingOpener {
        driver,
        opened: Vec::new(),
    };

    controller
        .run_study_plan(&solver, &mut opener, &solver.stop_token())
        .unwrap();

    assert!(opener.opened.is_empty());
    assert!(controller.snapshot().study.paused);
    assert!(controller.snapshot().study.can_resume);
}

#[test]
fn skipping_final_batch_segment_reduces_total_to_spent_time() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    controller.replace_tasks(vec![task(
        "a",
        "Task A",
        "https://ucloud.unipus.cn/app/cmgt/resource-detail/42",
        true,
    )]);
    let plan = controller.create_study_plan(1, false, false).unwrap();
    let elapsed = plan.segments[0].target_ms / 3;

    controller
        .redistribute_current_study_segment(0, elapsed)
        .unwrap();

    let snapshot = controller.snapshot();
    assert!(!snapshot.study.available);
    assert_eq!(snapshot.study.total_ms, elapsed);
}

#[test]
fn completed_current_plan_finishes_without_sleeping() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    let url = "https://ucontent.unipus.cn/course/task-1";
    controller
        .create_current_study_plan(1, url, "Task", false, false)
        .unwrap();
    {
        let mut state = controller.lock();
        let plan = state.study_plan.as_mut().unwrap();
        plan.segments[0].elapsed_ms = plan.segments[0].target_ms;
    }
    let mut driver = FakeDriver::new();
    driver.set_url(url);
    driver.on_script(|_, _| Ok(ScriptValue::Json(serde_json::Value::Bool(true))));
    let solver = Solver::with_answerer(Arc::new(driver), Arc::new(NoAnswer));
    controller.begin_study(&solver).unwrap();
    controller
        .run_current_study_plan(&solver, &solver.stop_token())
        .unwrap();

    let snapshot = controller.snapshot();
    assert!(!snapshot.study.available);
    assert!(!snapshot.busy);
    assert_eq!(snapshot.status, "就绪");
}

#[test]
fn pending_current_submit_failure_keeps_plan_resumable() {
    let controller = WorkbenchController::new(None);
    controller.set_ready(true);
    let url = "https://ucontent.unipus.cn/course/task-1";
    controller
        .create_current_study_plan(1, url, "Task", true, false)
        .unwrap();
    controller.keep_current_submission_pending().unwrap();
    let mut driver = FakeDriver::new();
    driver.set_url(url);
    driver.on_script(|_, _| Ok(ScriptValue::Json(serde_json::Value::Bool(true))));
    let solver = Solver::with_answerer(Arc::new(driver), Arc::new(NoAnswer));
    controller.resume_study(url, &solver).unwrap();
    let error = controller
        .run_current_study_plan(&solver, &solver.stop_token())
        .unwrap_err();

    assert!(error.to_string().contains("当前页面作答或提交未确认"));
    let snapshot = controller.snapshot();
    assert!(!snapshot.busy);
    assert!(snapshot.study.paused);
    assert!(snapshot.study.pending_submit);
    assert_eq!(snapshot.study.current, 0);
}

#[test]
fn time_format_and_course_key_follow_python_shapes() {
    assert_eq!(format_study_time(1), "0:01");
    assert_eq!(format_study_time(3_600_000), "1:00:00");
    assert_eq!(
        study_course_key(&task(
            "a",
            "A",
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/123?x=1",
            true,
        )),
        "resource:123"
    );
}

#[test]
fn study_snapshot_serialization_preserves_ui_field_names() {
    let controller = WorkbenchController::new(None);
    let value = serde_json::to_value(controller.snapshot()).unwrap();
    let study = &value["study"];

    for key in [
        "autoSubmit",
        "muteMedia",
        "canResume",
        "pendingSubmit",
        "elapsedMs",
        "totalMs",
        "remainingMs",
        "elapsedText",
        "totalText",
        "remainingText",
        "taskTitle",
    ] {
        assert!(study.get(key).is_some(), "missing UI field {key}");
    }
    assert!(study.get("auto_submit").is_none());
}
