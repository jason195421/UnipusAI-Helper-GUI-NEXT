//! 目标正确率控分控制器（对应 accuracy_control.py L364–856）。
//!
//! AccuracyController 负责：按目标区间规划本批要刻意答错的小题数（带债务夹取）、
//! 把错题下标分配到各题、再对每道题应用最小扰动。随机只通过 AccuracyRng 抽象，
//! 生产环境用 StdRngSource，测试可注入固定序列。
//!
//! 与 Python 保持一致的语义：int(round(x)) 采用四舍六入五成双（f64::round_ties_even），
//! uniform(a, b) = a + (b - a) * random()，sample 为不放回均匀抽样。

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::Value;
use unipus_core::model::{LinkItem, Question, QuestionOption, QuestionType};

use super::parse::{
    fmt_number, format_numbered, normalize_tf, parse_banked_values, parse_choice_letters,
    parse_link_pairs, parse_numbered_letters, parse_sorting_order, parse_target_accuracy,
    OBJECTIVE_TYPE_NAMES,
};
use super::perturb::pick_wrong_blank_value;
use super::TargetAccuracyError;

/// 控分使用的随机源（Python random.Random 在本模块用到的子集）。
///
/// 只要求实现两个原语：random() 与 index_below(n)；uniform / randrange / sample 由默认实现
/// 派生，这样测试注入一个固定序列即可复现全部决策。
pub trait AccuracyRng: Send {
    /// [0, 1) 内均匀分布的随机数（Python random()）。
    fn random(&mut self) -> f64;

    /// [0, n) 内均匀分布的整数下标（Python _randbelow(n)，choice / randrange 的基础）。n 必须 > 0。
    fn index_below(&mut self, n: usize) -> usize;

    /// Python uniform(a, b)：a + (b - a) * random()。
    fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }

    /// Python randrange(n)：[0, n) 内的整数。
    fn randrange(&mut self, n: usize) -> usize {
        self.index_below(n)
    }

    /// Python sample(range(n), k)：不放回均匀抽样，返回 k 个互不相同的下标。
    ///
    /// 采用部分 Fisher–Yates：第 i 步从 [i, n) 中取一个与位置 i 交换，取前 k 个。
    fn sample(&mut self, n: usize, k: usize) -> Vec<usize> {
        let k = k.min(n);
        let mut pool: Vec<usize> = (0..n).collect();
        for i in 0..k {
            let j = i + self.index_below(n - i);
            pool.swap(i, j);
        }
        pool.truncate(k);
        pool
    }
}

/// Python random.choice(seq)：从非空序列中随机取一项；空序列返回 None
/// （Python 会抛 IndexError，本模块的所有调用点都已保证非空）。
pub fn choice<'a, T>(rng: &mut dyn AccuracyRng, items: &'a [T]) -> Option<&'a T> {
    if items.is_empty() {
        None
    } else {
        Some(&items[rng.index_below(items.len())])
    }
}

/// 基于 rand 0.9 StdRng 的默认随机源（对应 Python 默认的 random.Random()）。
pub struct StdRngSource {
    rng: StdRng,
}

impl StdRngSource {
    /// 以系统熵作为种子创建。
    pub fn new() -> Self {
        Self::from_rng(&mut rand::rng())
    }

    /// 以给定随机源作为种子创建（便于复现）。
    pub fn from_rng(seed: &mut impl rand::RngCore) -> Self {
        Self {
            rng: StdRng::from_rng(seed),
        }
    }

    /// 以 64 位整数作为种子创建。
    pub fn seed_from_u64(seed: u64) -> Self {
        Self {
            rng: StdRng::seed_from_u64(seed),
        }
    }
}

impl Default for StdRngSource {
    fn default() -> Self {
        Self::new()
    }
}

impl AccuracyRng for StdRngSource {
    fn random(&mut self) -> f64 {
        self.rng.random()
    }

    fn index_below(&mut self, n: usize) -> usize {
        self.rng.random_range(0..n)
    }
}

/// 一道题解析后的答案结构（Python _inspect_item 返回的字典，按 kind 区分）。
#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    /// 单选类：候选字母与当前字母。
    SingleChoice { valid: Vec<String>, current: String },
    /// 判断题：当前 T / F。
    TrueFalse { current: String },
    /// 多选题：候选字母与已选字母。
    MultipleChoice {
        valid: Vec<String>,
        current: Vec<String>,
    },
    /// 排序题：当前字母顺序。
    Sorting { order: Vec<String> },
    /// 匹配 / 段落匹配：候选池与逐空字母（空位为空串）。
    LetterBlanks {
        pool: Vec<String>,
        values: Vec<String>,
    },
    /// 连线题：(题号下标, 选项字母) 列表与选项数量。
    LinkMatch {
        pairs: Vec<(usize, String)>,
        option_count: usize,
    },
    /// 下拉选择题：逐空值与逐空候选池。
    Dropdown {
        values: Vec<String>,
        pools: Vec<Vec<String>>,
    },
    /// 选词填空 / 填空：逐空值、提示与词库。
    TextBlanks {
        values: Vec<String>,
        hints: Vec<String>,
        pool: Vec<String>,
    },
}

/// 可被扰动的小题状态：答案结构 + 可独立出错的小题下标。
#[derive(Debug, Clone, PartialEq)]
pub struct ItemState {
    kind: ItemKind,
    perturbable: Vec<usize>,
}

impl ItemState {
    /// 答案结构种类。
    pub fn kind(&self) -> &ItemKind {
        &self.kind
    }

    /// 可独立出错的小题下标（与答案文本中的空位 / 配对一一对应）。
    pub fn perturbable(&self) -> &[usize] {
        &self.perturbable
    }
}

/// 目标正确率控分控制器。
pub struct AccuracyController {
    low: f64,
    high: f64,
    rng: Box<dyn AccuracyRng>,
    debt: f64,
}

impl AccuracyController {
    /// 以目标区间 [low, high]（百分数）创建控制器，随机源取系统熵。
    pub fn new(low: f64, high: f64) -> Self {
        Self::with_rng(low, high, Box::new(StdRngSource::new()))
    }

    /// 同 new，但注入自定义随机源（测试用）。
    pub fn with_rng(low: f64, high: f64, rng: Box<dyn AccuracyRng>) -> Self {
        Self {
            low,
            high,
            rng,
            debt: 0.0,
        }
    }

    /// 从配置值创建（Python from_config_value）：解析规则见 parse_target_accuracy。
    pub fn from_config_value(raw: &Value) -> Result<Self, TargetAccuracyError> {
        Self::from_config_value_with_rng(raw, Box::new(StdRngSource::new()))
    }

    /// 同 from_config_value，但注入自定义随机源。
    pub fn from_config_value_with_rng(
        raw: &Value,
        rng: Box<dyn AccuracyRng>,
    ) -> Result<Self, TargetAccuracyError> {
        let (low, high, _) = parse_target_accuracy(raw)?;
        Ok(Self::with_rng(low, high, rng))
    }

    /// 目标区间下限（百分数）。
    pub fn low(&self) -> f64 {
        self.low
    }

    /// 目标区间上限（百分数）。
    pub fn high(&self) -> f64 {
        self.high
    }

    /// 是否启用控分：目标不是 100% 才启用。
    pub fn enabled(&self) -> bool {
        self.low < 100.0 || self.high < 100.0
    }

    /// 目标区间 (low, high)。
    pub fn target_range(&self) -> (f64, f64) {
        (self.low, self.high)
    }

    /// 展示文案："85%" 或 "80–90%"（Python label，区间用 en dash）。
    pub fn label(&self) -> String {
        if self.low == self.high {
            format!("{}%", fmt_number(self.low))
        } else {
            format!("{}–{}%", fmt_number(self.low), fmt_number(self.high))
        }
    }

    /// 当前累计的取整债务（Python _debt）。
    pub fn debt(&self) -> f64 {
        self.debt
    }

    /// 清零债务（Python reset）。
    pub fn reset(&mut self) {
        self.debt = 0.0;
    }

    /// 规划本批要刻意答错的下标集合与抽样正确率（Python plan_wrong_indices，L407–425）。
    ///
    /// - 未启用或 total_items 为 0：返回空集合与 1.0；
    /// - enforce_submit_floor：desired = round(total * (1 - rate))，low ≥ 60 时最多错 40%
    ///   ((total * 2) // 5)，且不累计债务；
    /// - 否则：raw_wrong = total * (1 - rate) + 债务，wrong = round(raw_wrong) 夹在 [0, total]，
    ///   债务 = raw_wrong - wrong 夹在 [-1, 1]。
    /// round 均为四舍六入五成双；下标为不放回均匀抽样。
    pub fn plan_wrong_indices(
        &mut self,
        total_items: usize,
        enforce_submit_floor: bool,
    ) -> (BTreeSet<usize>, f64) {
        if !self.enabled() || total_items == 0 {
            return (BTreeSet::new(), 1.0);
        }
        let rate = self.rng.uniform(self.low, self.high) / 100.0;
        let wrong: usize = if enforce_submit_floor {
            let desired = (total_items as f64 * (1.0 - rate)).round_ties_even() as i64;
            let max_wrong: i64 = if self.low >= 60.0 {
                ((total_items * 2) / 5) as i64
            } else {
                total_items as i64
            };
            desired.max(0).min(max_wrong) as usize
        } else {
            let raw_wrong = total_items as f64 * (1.0 - rate) + self.debt;
            let wrong = (raw_wrong.round_ties_even() as i64)
                .max(0)
                .min(total_items as i64) as usize;
            self.debt = (raw_wrong - wrong as f64).clamp(-1.0, 1.0);
            wrong
        };
        let chosen: BTreeSet<usize> = if wrong > 0 {
            self.rng.sample(total_items, wrong).into_iter().collect()
        } else {
            BTreeSet::new()
        };
        (chosen, rate)
    }

    /// 对一批填空答案应用控分（Python apply_to_blank_list，L427–461）。
    ///
    /// 只在非空答案之间规划错题；优先从 banked_options 里挑同类型且不等于原值的答案，
    /// 其次取同批其它空的值，最后对原值做自由文本扰动。返回 (新答案列表, 实际改动数)。
    pub fn apply_to_blank_list(
        &mut self,
        answers: &[String],
        hints: Option<&[String]>,
        banked_options: Option<&[String]>,
        enforce_submit_floor: bool,
    ) -> (Vec<String>, usize) {
        let mut values = answers.to_vec();
        if !self.enabled() || values.is_empty() {
            return (values, 0);
        }
        let valid_indices: Vec<usize> = (0..values.len())
            .filter(|&i| !values[i].trim().is_empty())
            .collect();
        if valid_indices.is_empty() {
            return (values, 0);
        }
        let (wrong_slots, rate) =
            self.plan_wrong_indices(valid_indices.len(), enforce_submit_floor);
        if wrong_slots.is_empty() {
            return (values, 0);
        }
        let target_indices: BTreeSet<usize> = wrong_slots
            .iter()
            .map(|&slot| valid_indices[slot])
            .collect();
        let mut changed = 0;
        let pool: Vec<String> = banked_options
            .unwrap_or(&[])
            .iter()
            .map(|opt| opt.trim().to_string())
            .filter(|opt| !opt.is_empty())
            .collect();
        let original_values = values.clone();
        for &idx in &target_indices {
            let hint = hints
                .and_then(|items| items.get(idx))
                .map(String::as_str)
                .unwrap_or("");
            let new_val =
                pick_wrong_blank_value(&original_values, idx, hint, &pool, self.rng.as_mut());
            let differs = values
                .get(idx)
                .map(|current| new_val.to_lowercase() != current.trim().to_lowercase())
                .unwrap_or(false);
            if !new_val.is_empty() && differs {
                values[idx] = new_val;
                changed += 1;
            }
        }
        if changed > 0 {
            tracing::info!(
                "    正确率控制：目标 {}（抽样 {}%），本批 {} 空，刻意错答 {} 空",
                self.label(),
                percent_text(rate),
                valid_indices.len(),
                changed
            );
        }
        (values, changed)
    }

    /// 对一组 (题目, 答案) 应用控分（Python apply_to_items，L463–520）。
    ///
    /// 只统计可解析的客观小题（见 inspect_item）；错题数按小题总数规划，再按题分组做最小扰动。
    /// 返回 (新答案列表, 实际改动的小题数)。
    pub fn apply_to_items<'a, I>(
        &mut self,
        items: I,
        enforce_submit_floor: bool,
    ) -> (Vec<String>, usize)
    where
        I: IntoIterator<Item = (&'a Question, &'a str)>,
    {
        let items: Vec<(&Question, &str)> = items.into_iter().collect();
        let mut outputs: Vec<String> = items.iter().map(|(_, answer)| answer.to_string()).collect();
        if !self.enabled() || items.is_empty() {
            return (outputs, 0);
        }

        let parsed_states: Vec<Option<ItemState>> = items
            .iter()
            .map(|(question, answer)| inspect_item(question, answer))
            .collect();
        let mut atomic_entries: Vec<(usize, usize)> = Vec::new();
        for (item_idx, state) in parsed_states.iter().enumerate() {
            if let Some(state) = state {
                for &sub_idx in &state.perturbable {
                    atomic_entries.push((item_idx, sub_idx));
                }
            }
        }
        let total_units = atomic_entries.len();
        if total_units == 0 {
            return (outputs, 0);
        }

        let (wrong_slots, rate) = self.plan_wrong_indices(total_units, enforce_submit_floor);
        if wrong_slots.is_empty() {
            return (outputs, 0);
        }

        let mut selected_by_item: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for slot in wrong_slots {
            let (item_idx, sub_idx) = atomic_entries[slot];
            selected_by_item.entry(item_idx).or_default().push(sub_idx);
        }

        let mut changed_units = 0;
        for (item_idx, sub_indices) in &selected_by_item {
            let Some(state) = parsed_states[*item_idx].as_ref() else {
                continue;
            };
            let (new_answer, delta) = self.apply_item_perturbation(
                state,
                sub_indices,
                enforce_submit_floor,
                total_units,
                changed_units,
            );
            if delta > 0 && !new_answer.is_empty() {
                outputs[*item_idx] = new_answer;
                changed_units += delta;
            }
        }
        if changed_units > 0 {
            tracing::info!(
                "    正确率控制：目标 {}（抽样 {}%），共 {} 项客观小题，刻意错答 {} 项",
                self.label(),
                percent_text(rate),
                total_units,
                changed_units
            );
        }
        (outputs, changed_units)
    }

    /// 对一道题应用扰动（Python _apply_item_perturbation，L709–818）。
    ///
    /// 返回 (新答案, 实际改动的小题数)；无法改动时返回空串与 0。
    fn apply_item_perturbation(
        &mut self,
        state: &ItemState,
        sub_indices: &[usize],
        enforce_submit_floor: bool,
        total_units: usize,
        already_changed: usize,
    ) -> (String, usize) {
        match &state.kind {
            ItemKind::SingleChoice { valid, current } => {
                let alts: Vec<&String> = valid.iter().filter(|letter| *letter != current).collect();
                match choice(self.rng.as_mut(), &alts) {
                    Some(alt) => ((*alt).clone(), 1),
                    None => (String::new(), 0),
                }
            }
            ItemKind::TrueFalse { current } => {
                (if current == "T" { "F" } else { "T" }.to_string(), 1)
            }
            ItemKind::MultipleChoice {
                valid,
                current: selected,
            } => {
                let unselected: Vec<String> = valid
                    .iter()
                    .filter(|letter| !selected.contains(letter))
                    .cloned()
                    .collect();
                let mut choices: Vec<Vec<String>> = Vec::new();
                if selected.len() >= 2 {
                    if let Some(drop) = choice(self.rng.as_mut(), selected) {
                        choices.push(
                            selected
                                .iter()
                                .filter(|letter| *letter != drop)
                                .cloned()
                                .collect(),
                        );
                    }
                }
                if !unselected.is_empty() {
                    if let Some(add) = choice(self.rng.as_mut(), &unselected) {
                        let mut with_add = selected.clone();
                        with_add.push(add.clone());
                        choices.push(with_add);
                        if selected.len() == 1 {
                            choices.push(vec![add.clone()]);
                        }
                    }
                }
                let Some(picked) = choice(self.rng.as_mut(), &choices) else {
                    return (String::new(), 0);
                };
                let mut letters = picked.clone();
                letters.sort();
                (letters.concat(), 1)
            }
            ItemKind::Sorting { order } => {
                if order.len() < 2 {
                    return (String::new(), 0);
                }
                let pos = self.rng.randrange(order.len() - 1);
                let mut order = order.clone();
                order.swap(pos, pos + 1);
                (order.join(" "), 1)
            }
            ItemKind::LetterBlanks { pool, values } => {
                let mut values = values.clone();
                let mut changed = 0;
                for &idx in sub_indices {
                    let Some(current) = values.get(idx) else {
                        continue;
                    };
                    let alts: Vec<&String> =
                        pool.iter().filter(|letter| *letter != current).collect();
                    if let Some(alt) = choice(self.rng.as_mut(), &alts) {
                        values[idx] = (*alt).clone();
                        changed += 1;
                    }
                }
                (format_numbered(&values), changed)
            }
            ItemKind::LinkMatch {
                pairs,
                option_count,
            } => {
                let mut pairs = pairs.clone();
                let option_letters: Vec<String> = (0..*option_count)
                    .filter_map(|i| char::from_u32(65 + i as u32))
                    .map(String::from)
                    .collect();
                let used: HashSet<&String> = pairs.iter().map(|(_, letter)| letter).collect();
                let unused: Vec<&String> = option_letters
                    .iter()
                    .filter(|letter| !used.contains(letter))
                    .collect();
                let targets = sub_indices;
                if targets.len() >= 2 {
                    // 两个及以上配对做错：把选中配对的字母循环左移一位，保证每个都变
                    let assigned: Vec<String> = targets
                        .iter()
                        .filter_map(|&i| pairs.get(i).map(|(_, letter)| letter.clone()))
                        .collect();
                    let rotated: Vec<String> = assigned[1..]
                        .iter()
                        .chain(assigned[..1].iter())
                        .cloned()
                        .collect();
                    for (k, &i) in targets.iter().enumerate() {
                        if let Some(slot) = pairs.get_mut(i) {
                            slot.1 = rotated[k].clone();
                        }
                    }
                    return (format_link_pairs(&pairs), targets.len());
                }
                if targets.len() == 1 {
                    let idx = targets[0];
                    if !unused.is_empty() {
                        let picked = choice(self.rng.as_mut(), &unused);
                        if let (Some(slot), Some(letter)) = (pairs.get_mut(idx), picked) {
                            slot.1 = (*letter).clone();
                            return (format_link_pairs(&pairs), 1);
                        }
                    }
                    if pairs.len() >= 2 {
                        // 没有空闲字母时与另一题交换；提交前兜底且 low ≥ 60 时受 40% 上限约束
                        let max_wrong = if enforce_submit_floor && self.low >= 60.0 {
                            (total_units * 2) / 5
                        } else {
                            total_units
                        };
                        if already_changed + 2 <= max_wrong {
                            let others: Vec<usize> =
                                (0..pairs.len()).filter(|&i| i != idx).collect();
                            if let Some(&other) = choice(self.rng.as_mut(), &others) {
                                let (p_letter, o_letter) =
                                    (pairs[idx].1.clone(), pairs[other].1.clone());
                                pairs[idx].1 = o_letter;
                                pairs[other].1 = p_letter;
                                return (format_link_pairs(&pairs), 2);
                            }
                        }
                    }
                }
                (String::new(), 0)
            }
            ItemKind::Dropdown { values, pools } => {
                let mut values = values.clone();
                let mut changed = 0;
                for &idx in sub_indices {
                    let current = values
                        .get(idx)
                        .map(|value| value.trim().to_lowercase())
                        .unwrap_or_default();
                    let alts: Vec<&String> = pools
                        .get(idx)
                        .map(|pool| {
                            pool.iter()
                                .filter(|opt| opt.to_lowercase() != current)
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(alt) = choice(self.rng.as_mut(), &alts) {
                        values[idx] = (*alt).clone();
                        changed += 1;
                    }
                }
                (format_numbered(&values), changed)
            }
            ItemKind::TextBlanks {
                values: original_values,
                hints,
                pool,
            } => {
                let mut values = original_values.clone();
                let mut changed = 0;
                for &idx in sub_indices {
                    let hint = hints.get(idx).map(String::as_str).unwrap_or("");
                    let new_val =
                        pick_wrong_blank_value(original_values, idx, hint, pool, self.rng.as_mut());
                    let differs = values
                        .get(idx)
                        .map(|current| new_val.to_lowercase() != current.trim().to_lowercase())
                        .unwrap_or(false);
                    if !new_val.is_empty() && differs {
                        values[idx] = new_val;
                        changed += 1;
                    }
                }
                (format_numbered(&values), changed)
            }
        }
    }
}

/// Python f"{rate * 100:.0f}%"：四舍六入五成双后不带小数。
fn percent_text(rate: f64) -> String {
    format!("{:.0}", (rate * 100.0).round_ties_even())
}

/// Python " ".join(f"{i + 1}.{l}" for i, l in pairs)：按题号（从 1 起）输出配对。
fn format_link_pairs(pairs: &[(usize, String)]) -> String {
    pairs
        .iter()
        .map(|(index, letter)| format!("{}.{}", index + 1, letter))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 连线题条目的 side 字段（Python item.get("side")）。
fn link_side(item: &LinkItem) -> Option<&str> {
    item.extra.get("side").and_then(Value::as_str)
}

/// 选项字母：优先取选项自带字母，否则按位置取 A、B、C…（Python chr(65 + idx)），统一大写。
fn option_letters(options: &[QuestionOption]) -> Vec<String> {
    options
        .iter()
        .enumerate()
        .map(|(idx, option)| {
            if option.letter.is_empty() {
                char::from_u32(65 + idx as u32)
                    .map(|letter| letter.to_uppercase().to_string())
                    .unwrap_or_default()
            } else {
                option.letter.to_uppercase()
            }
        })
        .collect()
}

/// 去空白后的词库（Python [str(opt).strip() for opt in options if str(opt).strip()]）。
fn non_blank(values: &[String]) -> Vec<String> {
    values
        .iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect()
}

/// 解析一道题的答案，判断它能否参与控分（Python _inspect_item，L522–707）。
///
/// 答案为空、题型不在 OBJECTIVE_TYPE_NAMES、测评题，或答案无法解析成客观答案时返回 None。
fn inspect_item(question: &Question, answer: &str) -> Option<ItemState> {
    if answer.trim().is_empty() {
        return None;
    }
    let name = question.q_type.name();
    if !OBJECTIVE_TYPE_NAMES.contains(&name) || question.is_evaluation {
        return None;
    }

    let kind = match question.q_type {
        QuestionType::SingleChoice
        | QuestionType::ListeningChoice
        | QuestionType::VideoChoice
        | QuestionType::VocabularyTest => {
            let valid = option_letters(&question.options);
            if valid.len() < 2 {
                return None;
            }
            let letters = parse_choice_letters(answer, &valid);
            if letters.len() != 1 {
                return None;
            }
            ItemKind::SingleChoice {
                current: letters[0].clone(),
                valid,
            }
        }
        QuestionType::TrueFalse => {
            let current = normalize_tf(answer);
            if current != "T" && current != "F" {
                return None;
            }
            ItemKind::TrueFalse { current }
        }
        QuestionType::MultipleChoice => {
            let valid = option_letters(&question.options);
            if valid.len() < 2 {
                return None;
            }
            let letters = parse_choice_letters(answer, &valid);
            if letters.is_empty() {
                return None;
            }
            ItemKind::MultipleChoice {
                current: letters,
                valid,
            }
        }
        QuestionType::Sorting => {
            let valid = option_letters(&question.options);
            let order = parse_sorting_order(answer, &valid);
            if order.len() < 2 {
                return None;
            }
            ItemKind::Sorting { order }
        }
        QuestionType::Matching | QuestionType::ParagraphMatch => {
            let total = if !question.inputs.is_empty() {
                question.inputs.len()
            } else {
                question.banked_blanks.len()
            };
            if total == 0 {
                return None;
            }
            let from_options: Vec<String> = question
                .options
                .iter()
                .filter(|option| !option.letter.is_empty())
                .map(|option| option.letter.to_uppercase())
                .collect();
            let from_banked: Vec<String> = question
                .banked_options
                .iter()
                .map(|value| value.to_uppercase())
                .collect();
            let pool: Vec<String> = if question.q_type == QuestionType::Matching {
                if !from_options.is_empty() {
                    from_options
                } else if !from_banked.is_empty() {
                    from_banked
                } else {
                    "ABCDEF".chars().map(String::from).collect()
                }
            } else if !from_banked.is_empty() {
                from_banked
            } else {
                "ABCDEFGHIJKLMNO".chars().map(String::from).collect()
            };
            if pool.len() < 2 {
                return None;
            }
            let values = parse_numbered_letters(answer, total, &pool);
            let perturbable: Vec<usize> = (0..values.len())
                .filter(|&i| !values[i].is_empty())
                .collect();
            if perturbable.is_empty() {
                return None;
            }
            return Some(ItemState {
                kind: ItemKind::LetterBlanks { pool, values },
                perturbable,
            });
        }
        QuestionType::LinkMatch => {
            let prompts = question
                .link_items
                .iter()
                .filter(|item| link_side(item) == Some("right"))
                .count();
            let options = question
                .link_items
                .iter()
                .filter(|item| link_side(item) == Some("left"))
                .count();
            if prompts < 1 || options < 2 {
                return None;
            }
            let pairs = parse_link_pairs(answer, prompts, options);
            if pairs.is_empty() {
                return None;
            }
            let perturbable: Vec<usize> = (0..pairs.len()).collect();
            return Some(ItemState {
                kind: ItemKind::LinkMatch {
                    pairs,
                    option_count: options,
                },
                perturbable,
            });
        }
        QuestionType::DropdownSelect => {
            let blanks = &question.banked_blanks;
            let count = if !blanks.is_empty() {
                blanks.len()
            } else {
                question.answer_count()
            };
            if count == 0 {
                return None;
            }
            let values = parse_banked_values(answer, count);
            if values.len() != count || values.iter().all(|value| value.is_empty()) {
                return None;
            }
            let global_pool = non_blank(&question.banked_options);
            let mut pools: Vec<Vec<String>> = Vec::with_capacity(count);
            let mut perturbable: Vec<usize> = Vec::new();
            for idx in 0..count {
                let blank_pool = blanks
                    .get(idx)
                    .map(|blank| non_blank(&blank.options))
                    .unwrap_or_default();
                let pool = if blank_pool.is_empty() {
                    global_pool.clone()
                } else {
                    blank_pool
                };
                let value = values[idx].trim();
                if !value.is_empty()
                    && pool
                        .iter()
                        .any(|opt| opt.to_lowercase() != value.to_lowercase())
                {
                    perturbable.push(idx);
                }
                pools.push(pool);
            }
            if perturbable.is_empty() {
                return None;
            }
            return Some(ItemState {
                kind: ItemKind::Dropdown { values, pools },
                perturbable,
            });
        }
        QuestionType::BankedCloze | QuestionType::FillIn | QuestionType::ListeningFillIn => {
            let blanks = &question.banked_blanks;
            let count = if question.q_type == QuestionType::BankedCloze && !blanks.is_empty() {
                blanks.len()
            } else {
                let declared = question.answer_count();
                if declared != 0 {
                    declared
                } else {
                    blanks.len()
                }
            };
            if count == 0 {
                return None;
            }
            let values = parse_banked_values(answer, count);
            if values.len() != count || values.iter().all(|value| value.is_empty()) {
                return None;
            }
            let hints: Vec<String> = (0..count)
                .map(|idx| {
                    blanks
                        .get(idx)
                        .map(|blank| blank.hint.trim().to_string())
                        .unwrap_or_default()
                })
                .collect();
            let pool = non_blank(&question.banked_options);
            let perturbable: Vec<usize> = (0..count)
                .filter(|&i| !values[i].trim().is_empty())
                .collect();
            if perturbable.is_empty() {
                return None;
            }
            return Some(ItemState {
                kind: ItemKind::TextBlanks {
                    values,
                    hints,
                    pool,
                },
                perturbable,
            });
        }
        _ => return None,
    };

    let perturbable = vec![0];
    Some(ItemState { kind, perturbable })
}

/// 测试用固定随机源：random() 恒为 value，index_below(n) 恒为 min(pick, n - 1)。
#[cfg(test)]
pub(crate) struct FixedRng {
    value: f64,
    pick: usize,
}

#[cfg(test)]
impl FixedRng {
    pub(crate) fn new(value: f64, pick: usize) -> Self {
        Self { value, pick }
    }
}

#[cfg(test)]
impl AccuracyRng for FixedRng {
    fn random(&mut self) -> f64 {
        self.value
    }

    fn index_below(&mut self, n: usize) -> usize {
        self.pick.min(n.saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;
    use unipus_core::model::BankedBlank;
    use unipus_core::ElementId;

    use super::*;

    fn controller(low: f64, high: f64) -> AccuracyController {
        AccuracyController::with_rng(low, high, Box::new(FixedRng::new(0.0, 0)))
    }

    fn options(count: usize) -> Vec<QuestionOption> {
        (0..count)
            .map(|idx| QuestionOption {
                letter: ((b'A' + idx as u8) as char).to_string(),
                text: format!("option {}", idx),
                element: None,
                is_selected: false,
            })
            .collect()
    }

    fn link_items(sides: &[&str]) -> Vec<LinkItem> {
        sides
            .iter()
            .map(|side| LinkItem {
                text: String::new(),
                element: None,
                extra: BTreeMap::from([("side".to_string(), Value::String(side.to_string()))]),
            })
            .collect()
    }

    fn approx(actual: f64, expected: f64) -> bool {
        (actual - expected).abs() < 1e-9
    }

    #[test]
    fn disabled_controller_passes_everything_through() {
        let mut ctrl = AccuracyController::new(100.0, 100.0);
        assert!(!ctrl.enabled());
        assert_eq!(ctrl.plan_wrong_indices(5, false), (BTreeSet::new(), 1.0));
        assert_eq!(ctrl.label(), "100%");

        let mut q = Question::new(1, "stem", QuestionType::SingleChoice, None);
        q.options = options(4);
        let items = [(q.clone(), "B".to_string()), (q, "A".to_string())];
        let (outputs, changed) =
            ctrl.apply_to_items(items.iter().map(|(q, a)| (q, a.as_str())), false);
        assert_eq!(
            (outputs, changed),
            (vec!["B".to_string(), "A".to_string()], 0)
        );
        let (values, changed) = ctrl.apply_to_blank_list(&["x".to_string()], None, None, false);
        assert_eq!((values, changed), (vec!["x".to_string()], 0));
    }

    #[test]
    fn plan_wrong_indices_uses_bankers_rounding_and_debt() {
        // 目标 50%：5 题应错 2.5 → 四舍六入五成双得 2，欠 0.5 记入债务
        let mut ctrl = controller(50.0, 50.0);
        let (chosen, rate) = ctrl.plan_wrong_indices(5, false);
        assert_eq!(rate, 0.5);
        assert_eq!(chosen, BTreeSet::from([0, 1]));
        assert!(approx(ctrl.debt(), 0.5));
        let (chosen, _) = ctrl.plan_wrong_indices(5, false);
        assert_eq!(chosen.len(), 3);
        assert!(approx(ctrl.debt(), 0.0));

        // 单题 0.5 → 0，累计到下一题才错 1
        let mut ctrl = controller(50.0, 50.0);
        assert!(ctrl.plan_wrong_indices(1, false).0.is_empty());
        assert!(approx(ctrl.debt(), 0.5));
        assert_eq!(ctrl.plan_wrong_indices(1, false).0.len(), 1);
        assert!(approx(ctrl.debt(), 0.0));

        // 债务夹在 [-1, 1]：目标 10% 的单题，按 Python 浮点累积后第六次取 0
        let mut ctrl = controller(10.0, 10.0);
        let mut pattern = Vec::new();
        for _ in 0..10 {
            pattern.push(ctrl.plan_wrong_indices(1, false).0.len());
            assert!((-1.0..=1.0).contains(&ctrl.debt()));
        }
        assert_eq!(pattern, vec![1, 1, 1, 1, 1, 0, 1, 1, 1, 1]);
        assert!(approx(ctrl.debt(), 0.0));
        // 夹取：连续 20 次单题后债务仍停在 -1
        let mut ctrl = controller(0.0, 0.0);
        ctrl.plan_wrong_indices(3, false);
        for _ in 0..20 {
            ctrl.plan_wrong_indices(1, true);
        }
        assert!(ctrl.debt() <= 1.0);

        ctrl.reset();
        assert_eq!(ctrl.debt(), 0.0);
    }

    #[test]
    fn plan_wrong_indices_with_submit_floor_caps_at_40_percent() {
        // 目标 0%：low < 60 时全部答错，low ≥ 60 时最多错 40%，且不动债务
        let mut ctrl = controller(0.0, 0.0);
        assert_eq!(ctrl.plan_wrong_indices(10, true).0.len(), 10);
        assert_eq!(ctrl.plan_wrong_indices(2, true).0.len(), 2);

        let mut ctrl = controller(60.0, 100.0);
        assert_eq!(ctrl.plan_wrong_indices(10, true).0.len(), 4);
        assert_eq!(ctrl.plan_wrong_indices(4, true).0.len(), 1);
        assert_eq!(ctrl.plan_wrong_indices(2, true).0.len(), 0);
        assert!(approx(ctrl.debt(), 0.0));

        // sample 不放回
        let mut ctrl = controller(0.0, 0.0);
        let (chosen, _) = ctrl.plan_wrong_indices(6, false);
        assert_eq!(chosen, BTreeSet::from([0, 1, 2, 3, 4, 5]));
    }

    #[test]
    fn apply_to_blank_list_changes_only_selected_valid_slots() {
        let mut ctrl = controller(0.0, 0.0);
        let answers = ["apple", "banana", "  "].map(String::from).to_vec();
        let pool = ["apple", "banana", "cherry"].map(String::from).to_vec();
        let (values, changed) = ctrl.apply_to_blank_list(&answers, None, Some(&pool), false);
        assert_eq!(changed, 2);
        assert_eq!(
            values,
            vec!["banana".to_string(), "apple".to_string(), "  ".to_string()]
        );

        // 没有词库时退化为同批其它空的值
        let (values, changed) = ctrl.apply_to_blank_list(&answers, None, None, false);
        assert_eq!(changed, 2);
        assert_eq!(values[0].to_lowercase(), "banana");
        assert_eq!(values[1].to_lowercase(), "apple");
    }

    #[test]
    fn single_choice_and_true_false_are_flipped() {
        let mut q = Question::new(1, "stem", QuestionType::SingleChoice, None);
        q.options = options(4);
        let mut ctrl = controller(0.0, 0.0);
        let (outputs, changed) = ctrl.apply_to_items([(&q, "B")], false);
        assert_eq!((outputs[0].as_str(), changed), ("A", 1));

        // 无法解析成字母的答案不参与控分
        let (outputs, changed) = ctrl.apply_to_items([(&q, "Option A is right")], false);
        assert_eq!((outputs[0].as_str(), changed), ("Option A is right", 0));

        let tf = Question::new(2, "stem", QuestionType::TrueFalse, None);
        let (outputs, changed) = ctrl.apply_to_items([(&tf, "T"), (&tf, "正确")], false);
        assert_eq!(outputs, vec!["F".to_string(), "F".to_string()]);
        assert_eq!(changed, 2);
    }

    #[test]
    fn multiple_choice_and_sorting_perturb_minimally() {
        let mut q = Question::new(1, "stem", QuestionType::MultipleChoice, None);
        q.options = options(4);
        let mut ctrl = controller(0.0, 0.0);
        let (outputs, changed) = ctrl.apply_to_items([(&q, "A B")], false);
        assert_eq!((outputs[0].as_str(), changed), ("B", 1));

        let mut sorting = Question::new(2, "stem", QuestionType::Sorting, None);
        sorting.options = options(4);
        let (outputs, changed) = ctrl.apply_to_items([(&sorting, "A B C D")], false);
        assert_eq!((outputs[0].as_str(), changed), ("B A C D", 1));
    }

    #[test]
    fn matching_blanks_and_dropdown_use_pool_alternatives() {
        let mut ctrl = controller(0.0, 0.0);

        let mut matching = Question::new(1, "stem", QuestionType::Matching, None);
        matching.inputs = vec![ElementId(1), ElementId(2)];
        matching.options = options(3);
        let (outputs, changed) = ctrl.apply_to_items([(&matching, "1. B 2. A")], false);
        assert_eq!((outputs[0].as_str(), changed), ("1.A 2.B", 2));

        let mut dropdown = Question::new(2, "stem", QuestionType::DropdownSelect, None);
        dropdown.banked_blanks = vec![
            BankedBlank {
                options: vec!["red".into(), "blue".into()],
                ..Default::default()
            },
            BankedBlank {
                options: vec!["red".into(), "green".into()],
                ..Default::default()
            },
        ];
        let (outputs, changed) = ctrl.apply_to_items([(&dropdown, "1. red 2. red")], false);
        assert_eq!((outputs[0].as_str(), changed), ("1.blue 2.green", 2));
    }

    #[test]
    fn link_match_rotates_or_swaps_letters() {
        let mut q = Question::new(1, "stem", QuestionType::LinkMatch, None);
        q.link_items = link_items(&["left", "left", "right", "right", "right"]);

        // 三题全错：字母循环左移一位
        let mut ctrl = controller(0.0, 0.0);
        let (outputs, changed) = ctrl.apply_to_items([(&q, "1.A 2.B 3.A")], false);
        assert_eq!((outputs[0].as_str(), changed), ("1.B 2.A 3.A", 3));

        // 只错一题且无空闲字母：与另一题交换，计 2 处改动
        let mut ctrl = controller(50.0, 50.0);
        let two = Question::new(1, "stem", QuestionType::LinkMatch, None);
        let mut two = two.clone();
        two.link_items = link_items(&["left", "left", "right", "right"]);
        let (outputs, changed) = ctrl.apply_to_items([(&two, "1.A 2.B")], false);
        assert_eq!((outputs[0].as_str(), changed), ("1.B 2.A", 2));

        // 只错一题且有空闲字母：直接换成空闲字母
        let mut ctrl = controller(50.0, 50.0);
        let (outputs, changed) = ctrl.apply_to_items([(&two, "1.A 2.A")], false);
        assert_eq!((outputs[0].as_str(), changed), ("1.B 2.A", 1));
    }

    #[test]
    fn fill_in_uses_peer_values_when_no_bank() {
        let mut q = Question::new(1, "stem", QuestionType::FillIn, None);
        q.inputs = vec![ElementId(1), ElementId(2)];
        let mut ctrl = controller(0.0, 0.0);
        let (outputs, changed) = ctrl.apply_to_items([(&q, "1. foo 2. bar")], false);
        assert_eq!((outputs[0].as_str(), changed), ("1.bar 2.foo", 2));

        // 带词库时优先取词库
        let mut banked = Question::new(2, "stem", QuestionType::BankedCloze, None);
        banked.banked_blanks = vec![BankedBlank::default(), BankedBlank::default()];
        banked.banked_options = vec!["foo".into(), "bar".into(), "baz".into()];
        let (outputs, changed) = ctrl.apply_to_items([(&banked, "1. foo 2. bar")], false);
        assert_eq!((outputs[0].as_str(), changed), ("1.bar 2.foo", 2));
    }

    #[test]
    fn non_objective_or_evaluation_items_are_skipped() {
        let mut ctrl = controller(0.0, 0.0);
        let text = Question::new(1, "essay", QuestionType::Text, None);
        let mut evaluation = Question::new(2, "stem", QuestionType::TrueFalse, None);
        evaluation.is_evaluation = true;
        let items = [
            (text.clone(), "anything"),
            (evaluation.clone(), "T"),
            (text, ""),
        ];
        let (outputs, changed) = ctrl.apply_to_items(items.iter().map(|(q, a)| (q, *a)), false);
        assert_eq!(
            outputs,
            vec!["anything".to_string(), "T".to_string(), String::new()]
        );
        assert_eq!(changed, 0);
    }

    #[test]
    fn label_and_config_follow_python_format() {
        assert_eq!(controller(85.0, 85.0).label(), "85%");
        assert_eq!(controller(80.0, 90.0).label(), "80–90%");
        assert_eq!(controller(80.5, 90.0).target_range(), (80.5, 90.0));

        let ctrl = AccuracyController::from_config_value_with_rng(
            &json!("80-90"),
            Box::new(FixedRng::new(0.0, 0)),
        )
        .unwrap();
        assert_eq!((ctrl.low(), ctrl.high()), (80.0, 90.0));
        assert!(ctrl.enabled());
        let err = AccuracyController::from_config_value(&json!("abc"))
            .err()
            .expect("invalid target must fail");
        assert_eq!(
            err.message,
            "目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）"
        );
    }

    #[test]
    fn std_rng_source_is_usable_and_seeded_deterministically() {
        let mut a = StdRngSource::seed_from_u64(7);
        let mut b = StdRngSource::seed_from_u64(7);
        let sa = a.sample(10, 4);
        let sb = b.sample(10, 4);
        assert_eq!(sa, sb);
        assert_eq!(sa.len(), 4);
        let set: BTreeSet<usize> = sa.iter().copied().collect();
        assert_eq!(set.len(), 4);
        assert!(sa.iter().all(|&i| i < 10));
        let x = a.random();
        assert!((0.0..1.0).contains(&x));
        assert!(a.index_below(3) < 3);
    }
}
