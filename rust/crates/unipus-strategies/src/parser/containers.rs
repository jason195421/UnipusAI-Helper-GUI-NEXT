//! 题目容器发现（规格 §3.3–§3.7）：讨论板检测、页面 Directions 提取、
//! 17 步优先级容器发现链、阅读题容器、录音题容器。
//!
//! 链条语义与 Python `_find_containers` 一致：首个命中即返回，不合并后续步骤的结果。

use tracing::debug;
use unipus_browser::Driver;
use unipus_browser::ElementId as WebEl;

use super::common::{
    ancestor_of, displayed_of, find_all, find_first, find_record_buttons, has_any,
    has_visible_dropdown, is_really_visible, parent_of, text_of, VOCAB_READ_ALOUD_SELECTOR,
};
use crate::webdriver::Helper;

/// 讨论板强指标（任一存在 +1，得分 ≥2 判定为讨论板页面）。
const DISCUSSION_INDICATORS: [&str; 7] = [
    ".discussion-view",
    ".discussion-course-page-sdk",
    ".discussion-title",
    ".ds-discussion-title",
    ".ds-discussion-bottom-textArea-container",
    ".discussion-cloud-recordList",
    ".discussion-cloud-recordList-title",
];

/// 是否讨论板页面（Python _is_discussion_board_page）。
pub fn is_discussion_board_page(driver: &dyn Driver) -> bool {
    let score = DISCUSSION_INDICATORS
        .iter()
        .filter(|selector| has_any(driver, None, selector))
        .count();
    if score >= 2 {
        debug!(
            score,
            total = DISCUSSION_INDICATORS.len(),
            "讨论板检测得分: {}/{}",
            score,
            DISCUSSION_INDICATORS.len()
        );
        return true;
    }
    false
}

/// 页面级 Directions（Python _extract_directions_from_page）：依次尝试三个选择器，返回首个找到元素的文本。
pub fn extract_directions_from_page(driver: &dyn Driver) -> String {
    for selector in [
        ".layout-direction-container .component-htmlview",
        ".abs-direction .content",
        ".direction-container",
    ] {
        if let Some(element) = find_first(driver, None, selector) {
            return text_of(driver, element).trim().to_owned();
        }
    }
    String::new()
}

/// 容器是否"真正可见"；失效等异常按不可见处理（与 Python 在容器发现阶段吞异常一致）。
fn really_visible(driver: &dyn Driver, element: WebEl) -> bool {
    matches!(is_really_visible(driver, element), Ok(true))
}

/// 去重保序追加。
fn push_unique(list: &mut Vec<WebEl>, element: WebEl) {
    if !list.contains(&element) {
        list.push(element);
    }
}

fn find_visible_by_selectors(driver: &dyn Driver, selectors: &[&str]) -> Vec<WebEl> {
    for selector in selectors {
        let found: Vec<WebEl> = find_all(driver, None, selector)
            .into_iter()
            .filter(|element| displayed_of(driver, *element))
            .collect();
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// 录音题容器（Python _find_record_containers）：每个录音按钮取首个命中的祖先，按元素身份去重。
pub fn find_record_containers(driver: &dyn Driver) -> Vec<WebEl> {
    let buttons = find_record_buttons(driver, None);
    if buttons.is_empty() {
        return Vec::new();
    }
    let mut containers = Vec::new();
    for button in buttons {
        let found = ancestor_of(driver, button, ".oral-study-sentence")
            .or_else(|| ancestor_of(driver, button, "div.oral-paragraph-container"))
            .or_else(|| ancestor_of(driver, button, "div.record-button-group"))
            .or_else(|| ancestor_of(driver, button, "div.layoutBody-container"))
            .or_else(|| ancestor_of(driver, button, r#"div[class*="question-"]"#));
        if let Some(container) = found {
            push_unique(&mut containers, container);
        }
    }
    containers
}

/// 阅读题容器（Python _find_reading_question_containers）：
/// Directions 含 answer/question/according to/translate 时，在同一 layoutBody 容器下找 ≥2 个带输入框的回复块。
pub fn find_reading_question_containers(driver: &dyn Driver) -> Vec<WebEl> {
    let direction_text = match find_first(
        driver,
        None,
        ".layout-direction-container .component-htmlview",
    ) {
        Some(element) => text_of(driver, element).to_lowercase(),
        None => String::new(),
    };
    let multi_question_type = ["answer", "question", "according to", "translate"]
        .iter()
        .any(|keyword| direction_text.contains(keyword));
    if !multi_question_type {
        return Vec::new();
    }
    for body_selector in [
        ".layoutBody-container.has-material.has-reply",
        ".layoutBody-container.has-reply",
    ] {
        for body in find_all(driver, None, body_selector) {
            if has_any(driver, Some(body), ".fe-scoop") {
                continue;
            }
            if has_any(driver, Some(body), ".option-wrapper, .banked-options") {
                continue;
            }
            let replies: Vec<WebEl> = find_all(driver, Some(body), ".question-common-abs-reply")
                .into_iter()
                .filter(|reply| {
                    displayed_of(driver, *reply)
                        && has_any(driver, Some(*reply), ".question-inputbox")
                })
                .collect();
            if replies.len() >= 2 {
                return replies;
            }
        }
    }
    Vec::new()
}

/// 纯视频容器（链第 13 步）：作用域（最近的 layout 容器）内没有任何作答控件。
fn find_pure_video_containers(driver: &dyn Driver) -> Vec<WebEl> {
    let candidates = find_visible_by_selectors(
        driver,
        &[
            ".layoutBody-container:has(video)",
            ".question-video-point-read",
            ".video-box",
        ],
    );
    for container in candidates {
        let scope = ancestor_of(
            driver,
            container,
            ".layout-container, .layoutBody-container",
        )
        .unwrap_or(container);
        let has_widgets = has_any(
            driver,
            Some(scope),
            concat!(
                ".question-common-abs-choice, .question-common-abs-banked-cloze, .question-inputbox, ",
                r#".option, .fe-scoop, textarea, input[type="text"], .scoop-select-wrapper"#
            ),
        );
        if !has_widgets {
            debug!("找到纯视频容器");
            return vec![container];
        }
    }
    Vec::new()
}

/// 容器发现优先级链（Python _find_containers，17 步，命中即返回）。
pub fn find_containers(driver: &dyn Driver, _helper: &Helper<'_>) -> Vec<WebEl> {
    // 0. 讨论板页面交给发帖处理器
    if is_discussion_board_page(driver) {
        return Vec::new();
    }

    // 1. 新版作业混合题
    let found: Vec<WebEl> = find_all(
        driver,
        None,
        ".question-common-abs-question-container .unipus-test-layout .question-abs-question",
    )
    .into_iter()
    .filter(|container| really_visible(driver, *container))
    .collect();
    if !found.is_empty() {
        debug!(count = found.len(), "找到新版作业混合题容器");
        return found;
    }

    // 2. 角色扮演
    let found: Vec<WebEl> = find_all(driver, None, ".layoutBody-container")
        .into_iter()
        .filter(|container| {
            displayed_of(driver, *container)
                && has_any(driver, Some(*container), ".role-play-wrapper")
        })
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 3. 词汇跟读
    let found: Vec<WebEl> = find_all(driver, None, VOCAB_READ_ALOUD_SELECTOR)
        .into_iter()
        .filter(|container| displayed_of(driver, *container))
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 4. 口语朗读
    let found: Vec<WebEl> = find_all(driver, None, ".p-oral-aloud")
        .into_iter()
        .filter(|container| {
            displayed_of(driver, *container)
                && has_any(driver, Some(*container), ".p-oral-aloud-button")
        })
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 5. 视频配音
    let found: Vec<WebEl> = find_all(driver, None, ".question-video-dub-pc")
        .into_iter()
        .filter(|container| displayed_of(driver, *container))
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 6. 录音题容器 ∪ 个人口语状态容器
    let mut record_containers = find_record_containers(driver);
    for container in find_all(driver, None, ".p-oral-personal-state") {
        if displayed_of(driver, container)
            && has_any(
                driver,
                Some(container),
                ".p-oral-personal-state-flow-wrapper .button-start",
            )
        {
            push_unique(&mut record_containers, container);
        }
    }
    if !record_containers.is_empty() {
        return record_containers;
    }

    // 7. 自评清单（got it 表格）
    let found: Vec<WebEl> = find_all(driver, None, ".layoutBody-container")
        .into_iter()
        .filter(|container| {
            displayed_of(driver, *container)
                && text_of(driver, *container)
                    .to_lowercase()
                    .contains("got it")
                && has_any(driver, Some(*container), "table, .ant-table-tbody")
                && has_any(
                    driver,
                    Some(*container),
                    r#".anticon-border, [aria-label="border"]"#,
                )
        })
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 8. 阅读题
    let found = find_reading_question_containers(driver);
    if !found.is_empty() {
        return found;
    }

    // 9. 排序题
    let found: Vec<WebEl> = find_all(driver, None, ".question-common-abs-reply")
        .into_iter()
        .filter(|container| {
            displayed_of(driver, *container)
                && has_any(
                    driver,
                    Some(*container),
                    ".sequence-view, .sortable-list-wrapper",
                )
        })
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 10. 独立选择题：≥2 个选择块时优先返回其父回复块
    let choice_containers = find_all(
        driver,
        None,
        ".question-common-abs-reply > .question-common-abs-choice, .question-common-abs-reply > .question-common-abs-banked-cloze",
    );
    if choice_containers.len() >= 2 {
        let mut parents: Vec<WebEl> = Vec::new();
        for choice in &choice_containers {
            if let Some(parent) = parent_of(driver, *choice) {
                push_unique(&mut parents, parent);
            }
        }
        if parents.len() >= 2 {
            return parents;
        }
        return choice_containers;
    }

    // 11. 选词填空
    let found: Vec<WebEl> = find_all(driver, None, ".layoutBody-container.has-material.has-reply")
        .into_iter()
        .filter(|container| {
            has_any(driver, Some(*container), ".option-wrapper .option")
                && has_any(driver, Some(*container), ".fe-scoop, .comp-abs-input input")
        })
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 12. Self-check 清单
    let found: Vec<WebEl> = find_all(driver, None, ".layoutBody-container")
        .into_iter()
        .filter(|container| {
            has_any(
                driver,
                Some(*container),
                ".ticket-view table, .ant-table-tbody",
            ) && text_of(driver, *container)
                .to_lowercase()
                .contains("got it")
                && displayed_of(driver, *container)
        })
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 13. 纯视频
    let found = find_pure_video_containers(driver);
    if !found.is_empty() {
        return found;
    }

    // 14. 带作答控件的 layout-container
    let mut found: Vec<WebEl> = Vec::new();
    for container in find_all(driver, None, ".layout-container") {
        let has_inputs = has_any(
            driver,
            Some(container),
            ".question-inputbox, .option, .fe-scoop, textarea",
        ) || has_any(driver, Some(container), r#"input[type="text"]"#);
        if !has_inputs && !has_visible_dropdown(driver, container) {
            continue;
        }
        if !displayed_of(driver, container) {
            continue;
        }
        found.push(container);
    }
    if !found.is_empty() {
        return found;
    }

    // 15. 任意布局容器
    let found = find_visible_by_selectors(
        driver,
        &[
            ".layoutBody-container",
            ".layout-reply-container",
            ".reply-wrap",
        ],
    );
    if !found.is_empty() {
        return found;
    }

    // 16. 带文本作答控件的回复块
    let found: Vec<WebEl> = find_all(driver, None, ".question-common-abs-reply")
        .into_iter()
        .filter(|container| {
            displayed_of(driver, *container)
                && has_any(driver, Some(*container), "textarea, .fe-scoop input")
        })
        .collect();
    if !found.is_empty() {
        return found;
    }

    // 17. 没有找到
    Vec::new()
}

#[cfg(test)]
mod tests {
    use unipus_browser::fake::{FakeDriver, FakeElement};

    use super::*;

    #[test]
    fn discussion_board_needs_two_indicators() {
        let driver = FakeDriver::new();
        driver.add_element(".discussion-title", FakeElement::new("div", "讨论"));
        assert!(!is_discussion_board_page(&driver));
        driver.add_element(".discussion-view", FakeElement::new("div", ""));
        assert!(is_discussion_board_page(&driver));
    }

    #[test]
    fn directions_fall_back_through_selectors() {
        let driver = FakeDriver::new();
        assert_eq!(extract_directions_from_page(&driver), "");
        driver.add_element(
            ".direction-container",
            FakeElement::new("div", "  Read the passage.  "),
        );
        assert_eq!(extract_directions_from_page(&driver), "Read the passage.");
        driver.add_element(".abs-direction .content", FakeElement::new("div", "Listen"));
        assert_eq!(extract_directions_from_page(&driver), "Listen");
    }

    #[test]
    fn record_containers_dedupe_ancestors() {
        let driver = FakeDriver::new();
        let layout = driver.add_element("div.layoutBody-container", FakeElement::new("div", ""));
        let row1 = driver.add_child(
            layout,
            ".oral-study-sentence",
            FakeElement::new("div", "row 1"),
        );
        let row2 = driver.add_child(
            layout,
            ".oral-study-sentence",
            FakeElement::new("div", "row 2"),
        );
        driver.add_child(
            row1,
            ".record-icon.button-record",
            FakeElement::new("button", ""),
        );
        driver.add_child(
            row2,
            ".record-icon.button-record",
            FakeElement::new("button", ""),
        );
        let found = find_record_containers(&driver);
        assert_eq!(found, vec![row1, row2]);
        // 没有录音按钮时为空
        let empty = FakeDriver::new();
        assert!(find_record_containers(&empty).is_empty());
    }

    #[test]
    fn reading_containers_need_direction_keywords_and_two_replies() {
        let driver = FakeDriver::new();
        driver.add_element(
            ".layout-direction-container .component-htmlview",
            FakeElement::new("div", "Answer the questions."),
        );
        let body = driver.add_element(
            ".layoutBody-container.has-material.has-reply",
            FakeElement::new("div", ""),
        );
        let reply1 = driver.add_child(
            body,
            ".question-common-abs-reply",
            FakeElement::new("div", ""),
        );
        let reply2 = driver.add_child(
            body,
            ".question-common-abs-reply",
            FakeElement::new("div", ""),
        );
        driver.add_child(reply1, ".question-inputbox", FakeElement::new("div", ""));
        driver.add_child(reply2, ".question-inputbox", FakeElement::new("div", ""));
        assert_eq!(
            find_reading_question_containers(&driver),
            vec![reply1, reply2]
        );
        // 带 scoops 的 body 跳过
        driver.add_child(body, ".fe-scoop", FakeElement::new("span", ""));
        assert!(find_reading_question_containers(&driver).is_empty());
    }

    #[test]
    fn choice_chain_prefers_reply_parents() {
        let driver = FakeDriver::new();
        let reply1 = driver.add_element(".question-common-abs-reply", FakeElement::new("div", ""));
        let reply2 = driver.add_element(".question-common-abs-reply", FakeElement::new("div", ""));
        driver.add_child(
            reply1,
            ".question-common-abs-reply > .question-common-abs-choice",
            FakeElement::new("div", ""),
        );
        driver.add_child(
            reply2,
            ".question-common-abs-reply > .question-common-abs-choice",
            FakeElement::new("div", ""),
        );
        driver.add_child(
            reply1,
            ".layout-direction-container .component-htmlview",
            FakeElement::new("div", ""),
        );
        assert_eq!(
            find_containers(&driver, &Helper::new(&driver)),
            vec![reply1, reply2]
        );
    }

    #[test]
    fn fallback_to_layout_body() {
        let driver = FakeDriver::new();
        let body = driver.add_element(".layoutBody-container", FakeElement::new("div", "hello"));
        assert_eq!(find_containers(&driver, &Helper::new(&driver)), vec![body]);
        assert!(find_containers(&FakeDriver::new(), &Helper::new(&driver)).is_empty());
    }
}
