//! 目标正确率控分（移植自 `unipus_helper/accuracy_control.py`）。
//!
//! 对应规格 `rust/docs/analysis/llm-answer-api.md` §3（3.1–3.7）、§5、§6：
//!
//! - [`parse`]：目标区间解析（[`parse_target_accuracy`]）与客观题答案解析器
//!   （[`normalize_tf`]、[`parse_choice_letters`]、[`parse_sorting_order`]、
//!   [`parse_numbered_letters`]、[`parse_link_pairs`]、[`parse_banked_values`] 等）；
//! - [`perturb`]：答案扰动（[`mutate_word`]、[`perturb_free_text`]、[`pick_wrong_blank_value`]）；
//! - [`controller`]：[`AccuracyController`]（错题数规划与债务夹取、`apply_to_blank_list`、
//!   `apply_to_items`）以及可注入的随机源 [`AccuracyRng`]。
//!
//! 与 Python 保持一致的语义：所有 `round()` 采用「四舍六入五成双」（`f64::round_ties_even`），
//! `uniform(a, b) = a + (b - a) * random()`，`sample` 为不放回均匀抽样；错误文案逐字一致。
//! Python `print` 的控分摘要在这里通过 `tracing::info!` 输出。

mod controller;
mod parse;
mod perturb;

pub use controller::{AccuracyController, AccuracyRng, ItemState, StdRngSource};
pub use parse::{
    clean_extracted, fmt_number, format_numbered, normalize_tf, parse_banked_values,
    parse_choice_letters, parse_link_pairs, parse_numbered_letters, parse_sorting_order,
    parse_target_accuracy, OBJECTIVE_TYPE_NAMES,
};
pub use perturb::{mutate_word, perturb_free_text, pick_wrong_blank_value};

use std::fmt;

/// 目标正确率配置错误（对应 Python `ValueError`，文案逐字一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetAccuracyError {
    /// 错误文案。
    pub message: String,
}

impl fmt::Display for TargetAccuracyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TargetAccuracyError {}

/// 提交分数阈值的默认容差（Python `effective_score_threshold(..., tolerance=10.0)`）。
pub const SCORE_THRESHOLD_TOLERANCE: f64 = 10.0;

/// 计算实际采用的提交分数阈值（Python `effective_score_threshold`，L82–95）。
///
/// - 录音 / 主观题（`is_record_or_subjective`）直接返回 `record_score_threshold`；
/// - 目标区间上下限均不低于 100 时维持原 `score_threshold`；
/// - 否则返回 `min(score_threshold, max(0, low - tolerance))`，容差默认 10 分。
pub fn effective_score_threshold(
    score_threshold: f64,
    target_range: (f64, f64),
    is_record_or_subjective: bool,
    record_score_threshold: f64,
) -> f64 {
    effective_score_threshold_with_tolerance(
        score_threshold,
        target_range,
        is_record_or_subjective,
        record_score_threshold,
        SCORE_THRESHOLD_TOLERANCE,
    )
}

/// 同 [`effective_score_threshold`]，但显式给出容差 `tolerance`。
pub fn effective_score_threshold_with_tolerance(
    score_threshold: f64,
    target_range: (f64, f64),
    is_record_or_subjective: bool,
    record_score_threshold: f64,
    tolerance: f64,
) -> f64 {
    if is_record_or_subjective {
        return record_score_threshold;
    }
    let (low, high) = target_range;
    if low >= 100.0 && high >= 100.0 {
        return score_threshold;
    }
    score_threshold.min((low - tolerance).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_keeps_score_threshold_when_target_is_full() {
        assert_eq!(
            effective_score_threshold(90.0, (100.0, 100.0), false, 60.0),
            90.0
        );
    }

    #[test]
    fn threshold_uses_record_threshold_for_subjective() {
        assert_eq!(
            effective_score_threshold(90.0, (80.0, 90.0), true, 60.0),
            60.0
        );
    }

    #[test]
    fn threshold_lowers_by_tolerance_and_never_below_zero() {
        assert_eq!(
            effective_score_threshold(90.0, (80.0, 90.0), false, 60.0),
            70.0
        );
        assert_eq!(
            effective_score_threshold(90.0, (5.0, 90.0), false, 60.0),
            0.0
        );
        assert_eq!(
            effective_score_threshold(60.0, (80.0, 90.0), false, 60.0),
            60.0
        );
    }

    #[test]
    fn threshold_takes_lower_bound_only() {
        assert_eq!(
            effective_score_threshold_with_tolerance(90.0, (95.0, 95.0), false, 60.0, 20.0),
            75.0
        );
    }

    #[test]
    fn error_displays_message() {
        let err = TargetAccuracyError {
            message: "目标正确率必须是 0–100 之间的数值".to_string(),
        };
        assert_eq!(err.to_string(), "目标正确率必须是 0–100 之间的数值");
        assert_eq!(err.message, "目标正确率必须是 0–100 之间的数值");
    }
}
