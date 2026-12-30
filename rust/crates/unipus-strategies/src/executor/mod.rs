//! 答案解析与页面填写策略。
//!
//! 纯文本解析与浏览器交互分层放置。当前执行器覆盖选择、文本填空、词库填空、
//! 听力填空与匹配题等常见题型。媒体录制、发布页专用控件与 React 排序仍由专用
//! 执行链处理，未实现的题型返回 `false`，不会报告为已作答。

pub mod parse;

use std::time::Duration;

use unipus_browser::{Driver, ElementId as WebElementId};
use unipus_core::model::{ElementId as CoreElementId, Question, QuestionOption, QuestionType};

use crate::{stop::StopToken, webdriver::Helper};

/// 防止执行器单元测试和假驱动等待真实的人类化输入延迟。
fn no_sleep(_: Duration) {}

/// 面向常规答题页面的答案执行器。
pub struct AnswerExecutor<'a> {
    driver: &'a dyn Driver,
    helper: Helper<'a>,
    stop: Option<&'a StopToken>,
}

impl<'a> AnswerExecutor<'a> {
    /// 创建不带外部停止令牌的执行器。
    pub fn new(driver: &'a dyn Driver) -> Self {
        Self::with_stop(driver, None)
    }

    /// 创建可响应批处理停止令牌的执行器。
    pub fn with_stop(driver: &'a dyn Driver, stop: Option<&'a StopToken>) -> Self {
        Self {
            driver,
            helper: Helper::with_sleep(driver, &no_sleep),
            stop,
        }
    }

    /// 根据题型填写答案。所有浏览器异常在单题范围内收敛为失败，调用方可保留任务并重试。
    pub fn execute(&self, question: &Question, answer: &str) -> bool {
        if self.is_stopped() || answer.trim().is_empty() {
            return false;
        }
        let result = match question.q_type {
            QuestionType::SingleChoice
            | QuestionType::ListeningChoice
            | QuestionType::VideoChoice
            | QuestionType::VocabularyTest => self.fill_single_choice(question, answer),
            QuestionType::MultipleChoice => self.fill_multiple_choice(question, answer),
            QuestionType::TrueFalse => self.fill_true_false(question, answer),
            QuestionType::Text => self.fill_text(question, answer, false),
            QuestionType::MyVoiceText => self.fill_text(question, answer, true),
            QuestionType::FillIn | QuestionType::BankedCloze => self.fill_cloze(question, answer),
            QuestionType::ListeningFillIn => self.fill_listening(question, answer),
            QuestionType::Matching => self.fill_matching(question, answer, false),
            QuestionType::ParagraphMatch => self.fill_matching(question, answer, true),
            QuestionType::DropdownSelect => self.fill_dropdowns(question, answer),
            QuestionType::Sorting => self.fill_sorting(question, answer),
            // 媒体、录音和发布页另有执行器。
            QuestionType::Video
            | QuestionType::Audio
            | QuestionType::VocabularyFlashcard
            | QuestionType::DiscussionBoard
            | QuestionType::SelfCheck
            | QuestionType::Record
            | QuestionType::OralAloud
            | QuestionType::LinkMatch => Ok(false),
        };
        result.unwrap_or_else(|error| {
            tracing::warn!(
                question = question.number,
                question_type = question.q_type.name(),
                %error,
                "填写答案失败"
            );
            false
        })
    }

    fn is_stopped(&self) -> bool {
        self.stop.is_some_and(StopToken::is_cancelled)
    }

    fn fill_single_choice(&self, q: &Question, answer: &str) -> unipus_browser::DriverResult<bool> {
        let valid = option_letters(&q.options);
        let mut letters = parse::parse_choice_letters(answer, &valid);
        if letters.is_empty() {
            letters = parse::letters_from_option_text(answer, &q.options);
        }
        if letters.len() != 1 {
            return Ok(false);
        }
        let wanted = &letters[0];
        if let Some(option) = q
            .options
            .iter()
            .find(|option| option_letter(option).eq_ignore_ascii_case(wanted))
        {
            return self.click_option(option);
        }
        let index = wanted
            .chars()
            .next()
            .and_then(|c| c.to_digit(36))
            .map(|n| n.saturating_sub(10) as usize);
        if let Some(option) = index.and_then(|i| q.options.get(i)) {
            return self.click_option(option);
        }
        Ok(false)
    }

    fn fill_multiple_choice(
        &self,
        q: &Question,
        answer: &str,
    ) -> unipus_browser::DriverResult<bool> {
        let valid = option_letters(&q.options);
        let mut letters = parse::parse_choice_letters(answer, &valid);
        if letters.is_empty() {
            letters = parse::letters_from_option_text(answer, &q.options);
        }
        if letters.is_empty() {
            return Ok(false);
        }
        let mut ok = true;
        for option in &q.options {
            if self.is_stopped() {
                return Ok(false);
            }
            let id = option.element.map(WebElementId::from);
            let Some(id) = id else {
                ok = false;
                continue;
            };
            let desired = letters
                .iter()
                .any(|letter| letter.eq_ignore_ascii_case(&option_letter(option)));
            let current = self.driver.is_selected(id).unwrap_or(option.is_selected);
            if desired != current && !self.helper.safe_click(id, 2) {
                ok = false;
            }
        }
        Ok(ok)
    }

    fn fill_true_false(&self, q: &Question, answer: &str) -> unipus_browser::DriverResult<bool> {
        let normalized = answer.trim().to_ascii_lowercase();
        let truth = if ["t", "true", "正确", "是", "对", "√"]
            .iter()
            .any(|v| normalized == *v)
        {
            Some(true)
        } else if ["f", "false", "错误", "否", "错", "×", "x"]
            .iter()
            .any(|v| normalized == *v)
        {
            Some(false)
        } else {
            None
        };
        let Some(truth) = truth else { return Ok(false) };
        let preferred = if truth {
            ["T", "TRUE", "A"]
        } else {
            ["F", "FALSE", "B"]
        };
        let option = q.options.iter().find(|option| {
            let letter = option_letter(option).to_ascii_uppercase();
            let text = option.text.trim().to_ascii_lowercase();
            preferred.iter().any(|v| letter == *v)
                || (truth && ["true", "正确", "是", "对"].contains(&text.as_str()))
                || (!truth && ["false", "错误", "否", "错"].contains(&text.as_str()))
        });
        if let Some(option) = option {
            self.click_option(option)
        } else {
            Ok(false)
        }
    }

    fn fill_text(
        &self,
        q: &Question,
        answer: &str,
        cap_at_500: bool,
    ) -> unipus_browser::DriverResult<bool> {
        if q.inputs.is_empty() {
            return Ok(false);
        }
        if q.inputs.len() > 1 {
            let answers = parse::parse_banked_answer(answer, q.inputs.len());
            return self.fill_many(&q.inputs, &answers, true);
        }
        let extracted = parse::extract_answer_by_number(answer, q.number);
        let direct = parse::clean_direct_text_answer(answer);
        let mut text = if !extracted.is_empty() {
            extracted
        } else {
            direct
        };
        if text.is_empty() {
            text = parse::parse_banked_answer(answer, 1)
                .into_iter()
                .next()
                .unwrap_or_default();
        }
        let platform_limit = self.platform_text_limit(q.inputs[0]);
        let max_chars = if cap_at_500 {
            Some(platform_limit.map_or(500, |limit| limit.min(500)))
        } else {
            platform_limit
        };
        if let Some(limit) = max_chars {
            text = parse::limit_text_answer(&text, limit);
        }
        if text.is_empty() {
            return Ok(false);
        }
        self.fill_input(q.inputs[0], &text)
    }

    /// 读取平台文本题上限：优先用 input/textarea 的 maxlength，再看附近的计数字段。
    fn platform_text_limit(&self, input: CoreElementId) -> Option<usize> {
        let input = WebElementId::from(input);
        if let Some(limit) = self
            .driver
            .attribute(input, "maxlength")
            .ok()
            .flatten()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .filter(|limit| *limit > 0)
        {
            return Some(limit);
        }

        let mut ancestor = self.driver.parent(input).ok().flatten();
        for _ in 0..4 {
            let Some(element) = ancestor else { break };
            if let Some(limit) = self
                .driver
                .attribute(element, "data-count")
                .ok()
                .flatten()
                .and_then(|value| {
                    value
                        .split_once('/')
                        .map(|(_, maximum)| maximum.trim().to_owned())
                })
                .and_then(|maximum| maximum.parse::<usize>().ok())
                .filter(|limit| *limit > 0)
            {
                return Some(limit);
            }
            ancestor = self.driver.parent(element).ok().flatten();
        }
        None
    }

    fn fill_cloze(&self, q: &Question, answer: &str) -> unipus_browser::DriverResult<bool> {
        let count = if !q.banked_blanks.is_empty() {
            q.banked_blanks.len()
        } else {
            q.inputs.len()
        };
        if count == 0 {
            return Ok(false);
        }
        let answers = parse::parse_banked_answer(answer, count);
        if answers.len() != count {
            return Ok(false);
        }
        if !q.banked_blanks.is_empty() {
            let mut ids: Vec<CoreElementId> = Vec::with_capacity(count);
            let mut values = Vec::with_capacity(count);
            for (blank, raw) in q.banked_blanks.iter().zip(answers.iter()) {
                let Some(input) = blank.input else {
                    return Ok(false);
                };
                let cleaned = parse::strip_given_prefix(&blank.hint, raw.trim());
                let matched = match_word_option(&cleaned, &q.banked_options, q.is_phrase_mode());
                ids.push(input);
                values.push(matched.unwrap_or(cleaned));
            }
            self.fill_many(&ids, &values, true)
        } else {
            self.fill_many(&q.inputs, &answers, true)
        }
    }

    fn fill_listening(&self, q: &Question, answer: &str) -> unipus_browser::DriverResult<bool> {
        if q.inputs.is_empty() || q.banked_blanks.len() != q.inputs.len() {
            return Ok(false);
        }
        let answers = parse::parse_banked_answer(answer, q.inputs.len());
        let values: Vec<String> = q
            .banked_blanks
            .iter()
            .zip(answers.iter())
            .map(|(blank, value)| {
                parse::normalize_listening_blank_answer(
                    &blank.left_context,
                    &blank.right_context,
                    value,
                )
            })
            .collect();
        self.fill_many(&q.inputs, &values, true)
    }

    fn fill_matching(
        &self,
        q: &Question,
        answer: &str,
        paragraph: bool,
    ) -> unipus_browser::DriverResult<bool> {
        let total = if q.inputs.is_empty() {
            q.banked_blanks.len()
        } else {
            q.inputs.len()
        };
        if total == 0 {
            return Ok(false);
        }
        let pool: Vec<String> = if paragraph {
            if q.banked_options.is_empty() {
                "ABCDEFGHIJKLMNO".chars().map(|c| c.to_string()).collect()
            } else {
                q.banked_options
                    .iter()
                    .map(|s| s.to_ascii_uppercase())
                    .collect()
            }
        } else if q.options.is_empty() {
            "ABCDEF".chars().map(|c| c.to_string()).collect()
        } else {
            option_letters(&q.options)
        };
        let values = if paragraph {
            parse::parse_paragraph_letters(answer, total, &pool)
        } else {
            parse::parse_matching_letters(answer, total, &pool)
        };
        if values.len() < total || values.iter().all(String::is_empty) {
            return Ok(false);
        }
        let ids: Vec<CoreElementId> = if q.inputs.is_empty() {
            q.banked_blanks.iter().filter_map(|b| b.input).collect()
        } else {
            q.inputs.clone()
        };
        self.fill_many(&ids, &values, true)
    }

    fn fill_dropdowns(&self, q: &Question, answer: &str) -> unipus_browser::DriverResult<bool> {
        if q.banked_blanks.is_empty() {
            return Ok(false);
        }
        let answers = parse::parse_banked_answer(answer, q.banked_blanks.len());
        if answers.len() != q.banked_blanks.len() || answers.iter().any(|s| s.trim().is_empty()) {
            return Ok(false);
        }
        let mut success = 0usize;
        for (blank, answer) in q.banked_blanks.iter().zip(answers.iter()) {
            if self.is_stopped() {
                return Ok(false);
            }
            let (expected, index) = parse::resolve_dropdown_choice(answer, &blank.options);
            let Some(wrapper) = blank.element else {
                continue;
            };
            let id = WebElementId::from(wrapper);
            // 原生 select 支持安全地按选项文本设置；自定义下拉由发布页专用执行器负责。
            let selected = self.driver.execute_script(
                r#"const root=arguments[0], value=arguments[1], index=arguments[2];
                   const el=root.matches('select')?root:root.querySelector('select');
                   if(!el) return false;
                   let option=[...el.options].find(o=>o.text.trim().toLowerCase()===value.trim().toLowerCase());
                   if(!option && index>=0) option=el.options[index];
                   if(!option) return false;
                   el.value=option.value; el.dispatchEvent(new Event('input',{bubbles:true}));
                   el.dispatchEvent(new Event('change',{bubbles:true})); return true;"#,
                &[id.into(), expected.into(), serde_json::json!(index).into()],
            ).map(|v| v.truthy()).unwrap_or(false);
            if selected {
                success += 1;
            }
        }
        Ok(success == q.banked_blanks.len())
    }

    fn fill_sorting(&self, q: &Question, answer: &str) -> unipus_browser::DriverResult<bool> {
        let Some(root) = q.element.map(WebElementId::from) else {
            return Ok(false);
        };
        let order = parse::parse_sorting_order(answer, &option_letters(&q.options));
        if order.is_empty() {
            return Ok(false);
        }
        // 只调用组件公开的 onSortEnd 更新 React 状态。单独调整 DOM 顺序不会提交答案。
        let result = self.driver.execute_script(
            r#"const root=arguments[0], order=arguments[1];
               const wrapper=root.matches('.sortable-list-wrapper,.sequence-view')?root:
                 root.querySelector('.sortable-list-wrapper')||root.querySelector('.sequence-view');
               if(!wrapper) return false;
               const key=Object.keys(wrapper).find(k=>k.startsWith('__reactFiber$'));
               if(!key) return false;
               let fiber=wrapper[key], sortable=null, component=null;
               for(let depth=0;depth<12&&fiber;depth++,fiber=fiber.return){
                 const props=fiber.memoizedProps, state=fiber.memoizedState;
                 if(!sortable&&props&&typeof props.onSortEnd==='function') sortable=fiber;
                 if(!component&&state&&Array.isArray(state.options)) component=fiber;
                 if(sortable&&component) break;
               }
               if(!sortable||!component) return false;
               const getOptions=()=>((component.stateNode&&component.stateNode.state&&component.stateNode.state.options)||component.memoizedState.options||[]);
               let options=getOptions();
               if(!order.every(letter=>options.some(opt=>String(opt.value).toUpperCase()===letter))) return false;
               for(let i=0;i<order.length;i++){
                 options=getOptions();
                 const from=options.findIndex(opt=>String(opt.value).toUpperCase()===order[i]);
                 if(from>=0&&from!==i) sortable.memoizedProps.onSortEnd({oldIndex:from,newIndex:i});
               }
               return true;"#,
            &[root.into(), serde_json::json!(order).into()],
        );
        Ok(result.is_ok_and(|value| value.truthy()))
    }

    fn fill_many(
        &self,
        ids: &[CoreElementId],
        values: &[String],
        require_all: bool,
    ) -> unipus_browser::DriverResult<bool> {
        if ids.is_empty() || values.len() < ids.len() {
            return Ok(false);
        }
        let mut success = 0usize;
        for (id, value) in ids.iter().zip(values.iter()) {
            if self.is_stopped() {
                return Ok(false);
            }
            if value.trim().is_empty() {
                continue;
            }
            if self.fill_input(*id, value)? {
                success += 1;
            }
        }
        Ok(if require_all {
            success == ids.len()
        } else {
            success == ids.len() || success > 0
        })
    }

    fn fill_input(&self, id: CoreElementId, text: &str) -> unipus_browser::DriverResult<bool> {
        let id = WebElementId::from(id);
        self.helper.simulate_typing(id, text);
        let current = self
            .driver
            .execute_script(
                "return arguments[0].value ?? arguments[0].textContent ?? '';",
                &[id.into()],
            )
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .or_else(|| {
                self.driver
                    .property(id, "value")
                    .ok()
                    .flatten()
                    .and_then(|v| v.as_str().map(str::to_owned))
            });
        Ok(current.is_some_and(|value| value.trim() == text.trim()))
    }

    fn click_option(&self, option: &QuestionOption) -> unipus_browser::DriverResult<bool> {
        let Some(id) = option.element.map(WebElementId::from) else {
            return Ok(false);
        };
        Ok(self.helper.safe_click(id, 3))
    }
}

fn option_letter(option: &QuestionOption) -> String {
    option.letter.trim().to_ascii_uppercase()
}

fn option_letters(options: &[QuestionOption]) -> Vec<String> {
    options
        .iter()
        .enumerate()
        .map(|(index, option)| {
            let letter = option_letter(option);
            if letter.is_empty() {
                ((b'A' + index as u8) as char).to_string()
            } else {
                letter
            }
        })
        .collect()
}

fn match_word_option(answer: &str, options: &[String], phrase_mode: bool) -> Option<String> {
    let answer = answer.trim();
    if answer.is_empty() {
        return None;
    }
    options
        .iter()
        .find(|option| option.trim().eq_ignore_ascii_case(answer))
        .map(|option| option.trim().to_owned())
        .or_else(|| {
            if phrase_mode {
                return None;
            }
            options
                .iter()
                .find(|option| {
                    let option = option.trim();
                    let a = answer.to_ascii_lowercase();
                    let o = option.to_ascii_lowercase();
                    option.len() >= 2
                        && (a == format!("{o}s")
                            || a == format!("{o}es")
                            || a == format!("{o}d")
                            || a == format!("{o}ed")
                            || a == format!("{o}ing"))
                })
                .map(|option| option.trim().to_owned())
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use unipus_browser::{FakeDriver, FakeElement, ScriptValue};
    use unipus_core::model::{ElementId, QuestionOption};

    use super::*;

    #[test]
    fn selects_single_choice_by_letter_and_multiple_by_current_state() {
        let mut driver = FakeDriver::new();
        driver.on_script(|_, _| Ok(ScriptValue::Null));
        let a = driver.add_element(".opt", FakeElement::new("button", "A").attr("value", "a"));
        let b = driver.add_element(".opt", FakeElement::new("button", "B").attr("value", "b"));
        let single = Question {
            options: vec![
                QuestionOption {
                    letter: "A".into(),
                    text: "Alpha option".into(),
                    element: Some(a.into()),
                    is_selected: false,
                },
                QuestionOption {
                    letter: "B".into(),
                    text: "Bravo option".into(),
                    element: Some(b.into()),
                    is_selected: false,
                },
            ],
            ..Question::new(1, "pick", QuestionType::SingleChoice, None)
        };
        let executor = AnswerExecutor::new(&driver);
        assert!(executor.execute(&single, "B"));
        assert!(driver
            .call_log()
            .iter()
            .any(|line| line == &format!("click #{}", b.0)));

        let mut driver2 = FakeDriver::new();
        driver2.on_script(|_, _| Ok(ScriptValue::Null));
        let a = driver2.add_element(".opt", FakeElement::new("input", "").attr("value", "a"));
        let b = driver2.add_element(".opt", FakeElement::new("input", "").attr("value", "b"));
        let question = Question {
            options: vec![
                QuestionOption {
                    letter: "A".into(),
                    text: "Alpha option".into(),
                    element: Some(a.into()),
                    is_selected: false,
                },
                QuestionOption {
                    letter: "B".into(),
                    text: "Bravo option".into(),
                    element: Some(b.into()),
                    is_selected: false,
                },
            ],
            ..Question::new(1, "choose", QuestionType::MultipleChoice, None)
        };
        let executor = AnswerExecutor::new(&driver2);
        assert!(executor.execute(&question, "A"));
    }

    #[test]
    fn text_answers_are_written_and_verified_from_the_page() {
        let mut driver = FakeDriver::new();
        let input = driver.add_element("input", FakeElement::new("input", ""));
        driver.on_script(|script, _| {
            if script.contains("arguments[0].value") {
                Ok(ScriptValue::Json(json!("answer")))
            } else {
                Ok(ScriptValue::Null)
            }
        });
        let question = Question {
            inputs: vec![ElementId(input.0)],
            ..Question::new(1, "", QuestionType::Text, None)
        };
        assert!(AnswerExecutor::new(&driver).execute(&question, "1. answer"));
    }

    #[test]
    fn unsupported_question_types_remain_unhandled() {
        let driver = FakeDriver::new();
        let question = Question::new(1, "speak", QuestionType::Record, None);
        assert!(!AnswerExecutor::new(&driver).execute(&question, "hello"));
    }
}
