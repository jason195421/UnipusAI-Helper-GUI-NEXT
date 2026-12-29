//! 答案预取（UnipusAI_Helper.py:11630-11668 的纯逻辑部分）。
//!
//! Python 的 AnswerPrefetch 是一条后台线程：把整批题目交给 ai_client.ask，主线程在视频
//! 播放等等待间隙用 wait(timeout) 取结果。Rust 版不内置线程：网络获取抽象为
//! [PrefetchSource]，本模块只负责登记、缓存、去重与失败退避，由调用方在等待间隙调用
//! [AnswerPrefetch::fetch] 逐题预取。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use unipus_core::model::Question;

/// 答案来源（OfficialAnswerProvider 或 LLM 客户端的抽象）。
pub trait PrefetchSource: Send + Sync {
    /// 返回某题答案；None 表示本次获取失败（对应 Python 中的异常）。
    fn fetch(&self, question: &Question) -> Option<String>;
}

impl<F> PrefetchSource for F
where
    F: Fn(&Question) -> Option<String> + Send + Sync,
{
    fn fetch(&self, question: &Question) -> Option<String> {
        self(question)
    }
}

/// 整批预取的状态（对应 Python 的 answer / error / done）。
#[derive(Debug, Clone, PartialEq)]
pub enum PrefetchStatus {
    /// 仍有题目未取得答案且未放弃。
    Pending,
    /// 全部登记的题目都已有答案。
    Ready,
    /// 调用方记录的整批失败（对应 Python 的 error 字段）。
    Failed(String),
}

/// 单题预取记录。
#[derive(Debug, Clone, PartialEq)]
pub struct PrefetchEntry {
    pub answer: Option<String>,
    /// 已尝试次数（成功与失败都计入）。
    pub attempts: u32,
    pub last_error: Option<String>,
    pub started_at: Option<Instant>,
    pub finished_at: Option<Instant>,
}

impl PrefetchEntry {
    pub fn is_ready(&self) -> bool {
        self.answer.is_some()
    }

    /// 首次开始到完成（或到现在）的耗时。
    pub fn elapsed(&self, now: Instant) -> Option<Duration> {
        let started = self.started_at?;
        Some(
            self.finished_at
                .unwrap_or(now)
                .saturating_duration_since(started),
        )
    }
}

/// 预取去重键：优先题目 id，否则用题型 + 题号 + 题干。
pub fn prefetch_key(question: &Question) -> String {
    let id = question.question_id.trim();
    if !id.is_empty() {
        return format!("id:{id}");
    }
    format!(
        "{:?}:{}:{}",
        question.q_type,
        question.number,
        question.text.trim()
    )
}

/// 预取缓存：按 key 去重，失败按指数退避重试。
#[derive(Debug, Clone)]
pub struct PrefetchCache {
    entries: HashMap<String, PrefetchEntry>,
    /// 单题最多尝试次数（含首次）。
    pub max_attempts: u32,
    /// 首次失败后的等待时长。
    pub base_backoff: Duration,
    /// 退避上限。
    pub max_backoff: Duration,
}

impl Default for PrefetchCache {
    fn default() -> Self {
        Self::new(3, Duration::from_secs(2), Duration::from_secs(30))
    }
}

impl PrefetchCache {
    pub fn new(max_attempts: u32, base_backoff: Duration, max_backoff: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            max_attempts: max_attempts.max(1),
            base_backoff,
            max_backoff,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&PrefetchEntry> {
        self.entries.get(key)
    }

    /// 登记一道待预取的题目；已登记返回 false（去重）。
    pub fn register(&mut self, key: String) -> bool {
        if self.entries.contains_key(&key) {
            return false;
        }
        self.entries.insert(
            key,
            PrefetchEntry {
                answer: None,
                attempts: 0,
                last_error: None,
                started_at: None,
                finished_at: None,
            },
        );
        true
    }

    /// 第 attempts 次失败后的等待时长：base * 2^(attempts-1)，不超过上限。
    pub fn backoff_after(failures: u32, base: Duration, max: Duration) -> Duration {
        if failures == 0 {
            return Duration::ZERO;
        }
        let shift = u32::try_from(failures - 1).unwrap_or(u32::MAX).min(31);
        base.saturating_mul(1u32 << shift).min(max)
    }

    pub fn backoff_for(&self, key: &str) -> Option<Duration> {
        let entry = self.entries.get(key)?;
        if entry.answer.is_some() {
            return Some(Duration::ZERO);
        }
        let failures = entry.attempts;
        if failures >= self.max_attempts {
            return None;
        }
        Some(Self::backoff_after(
            failures,
            self.base_backoff,
            self.max_backoff,
        ))
    }

    /// 现在是否允许再次请求该题。
    pub fn should_retry(&self, key: &str, now: Instant) -> bool {
        let Some(entry) = self.entries.get(key) else {
            return true;
        };
        if entry.answer.is_some() {
            return false;
        }
        if entry.attempts >= self.max_attempts {
            return false;
        }
        match entry.finished_at {
            None => true,
            Some(last) => {
                let backoff =
                    Self::backoff_after(entry.attempts, self.base_backoff, self.max_backoff);
                now.saturating_duration_since(last) >= backoff
            }
        }
    }

    pub fn record_success(&mut self, key: &str, answer: String, now: Instant) {
        let entry = self
            .entries
            .entry(key.to_string())
            .or_insert_with(Self::blank);
        entry.answer = Some(answer);
        entry.last_error = None;
        entry.attempts += 1;
        if entry.started_at.is_none() {
            entry.started_at = Some(now);
        }
        entry.finished_at = Some(now);
    }

    pub fn record_failure(&mut self, key: &str, error: String, now: Instant) {
        let entry = self
            .entries
            .entry(key.to_string())
            .or_insert_with(Self::blank);
        entry.answer = None;
        entry.last_error = Some(error);
        entry.attempts += 1;
        if entry.started_at.is_none() {
            entry.started_at = Some(now);
        }
        entry.finished_at = Some(now);
    }

    /// 已有答案的 (key, answer) 列表，按 key 排序以便稳定比较。
    pub fn ready_answers(&self) -> Vec<(String, String)> {
        let mut answers: Vec<(String, String)> = self
            .entries
            .iter()
            .filter_map(|(key, entry)| entry.answer.clone().map(|answer| (key.clone(), answer)))
            .collect();
        answers.sort();
        answers
    }

    fn blank() -> PrefetchEntry {
        PrefetchEntry {
            answer: None,
            attempts: 0,
            last_error: None,
            started_at: None,
            finished_at: None,
        }
    }
}

/// 一次 fetch 的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum FetchOutcome {
    /// 命中缓存，未发起请求。
    Cached(String),
    /// 本次请求成功。
    Fetched(String),
    /// 上次失败，仍在退避期内。
    Backoff(Duration),
    /// 已达最大尝试次数。
    GaveUp,
}

/// 答案预取：对后续题目提前取答案，与视频播放等等待并行。
#[derive(Debug, Clone)]
pub struct AnswerPrefetch {
    started: Instant,
    finished: Option<Instant>,
    error: Option<String>,
    cache: PrefetchCache,
}

impl AnswerPrefetch {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            finished: None,
            error: None,
            cache: PrefetchCache::default(),
        }
    }

    /// 登记一批待预取的题目（去重后返回新增数量）。
    pub fn start(questions: &[Question], now: Instant) -> Self {
        let mut prefetch = Self::new(now);
        prefetch.register_all(questions);
        prefetch
    }

    pub fn register_all(&mut self, questions: &[Question]) -> usize {
        questions
            .iter()
            .filter(|question| self.register(question))
            .count()
    }

    /// 登记一道题；已登记返回 false。
    pub fn register(&mut self, question: &Question) -> bool {
        self.cache.register(prefetch_key(question))
    }

    pub fn cache(&self) -> &PrefetchCache {
        &self.cache
    }

    pub fn cache_mut(&mut self) -> &mut PrefetchCache {
        &mut self.cache
    }

    /// 整批失败的描述（Python 的 error）。
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, message: impl Into<String>) {
        self.error = Some(message.into());
    }

    /// 向来源请求某题答案；命中缓存或处于退避期时不请求。
    pub fn fetch(
        &mut self,
        source: &dyn PrefetchSource,
        question: &Question,
        now: Instant,
    ) -> FetchOutcome {
        let key = prefetch_key(question);
        self.cache.register(key.clone());
        if let Some(answer) = self.cache.get(&key).and_then(|entry| entry.answer.clone()) {
            return FetchOutcome::Cached(answer);
        }
        if !self.cache.should_retry(&key, now) {
            let entry = self.cache.get(&key).expect("刚登记的键必然存在");
            return if entry.attempts >= self.cache.max_attempts {
                FetchOutcome::GaveUp
            } else {
                FetchOutcome::Backoff(self.cache.backoff_for(&key).unwrap_or_default())
            };
        }
        match source.fetch(question) {
            Some(answer) => {
                self.cache.record_success(&key, answer, now);
                let answer = self
                    .cache
                    .get(&key)
                    .and_then(|entry| entry.answer.clone())
                    .unwrap_or_default();
                self.refresh_finished(now);
                FetchOutcome::Fetched(answer)
            }
            None => {
                self.cache.record_failure(&key, "预取失败".to_string(), now);
                self.refresh_finished(now);
                // 返回本次失败对应的冷却时长；达到上限后下一次 fetch 会返回 GaveUp。
                FetchOutcome::Backoff(PrefetchCache::backoff_after(
                    self.cache.get(&key).map_or(1, |entry| entry.attempts),
                    self.cache.base_backoff,
                    self.cache.max_backoff,
                ))
            }
        }
    }

    fn refresh_finished(&mut self, now: Instant) {
        if self.is_done() && self.finished.is_none() {
            self.finished = Some(now);
        }
    }

    /// 某题已预取的答案。
    pub fn answer(&self, question: &Question) -> Option<&str> {
        self.cache
            .get(&prefetch_key(question))
            .and_then(|entry| entry.answer.as_deref())
    }

    /// 取走某题答案（取过一次后不再返回，用于避免重复使用）。
    pub fn take_answer(&mut self, question: &Question) -> Option<String> {
        let entry = self.cache.entries.get_mut(&prefetch_key(question))?;
        entry.answer.take()
    }

    /// 尚未取得答案且未放弃的题目数。
    pub fn pending(&self) -> usize {
        self.cache
            .entries
            .values()
            .filter(|entry| entry.answer.is_none() && entry.attempts < self.cache.max_attempts)
            .count()
    }

    /// 所有登记的题目都已有答案（或整批失败已记录）。
    pub fn is_done(&self) -> bool {
        self.error.is_some()
            || (!self.cache.is_empty() && self.cache.entries.values().all(PrefetchEntry::is_ready))
    }

    /// 从开始到完成（或到现在）的耗时（Python 的 elapsed）。
    pub fn elapsed(&self, now: Instant) -> Duration {
        self.finished
            .unwrap_or(now)
            .saturating_duration_since(self.started)
    }

    pub fn status(&self) -> PrefetchStatus {
        if let Some(error) = &self.error {
            return PrefetchStatus::Failed(error.clone());
        }
        if !self.cache.is_empty() && self.cache.entries.values().all(PrefetchEntry::is_ready) {
            PrefetchStatus::Ready
        } else {
            PrefetchStatus::Pending
        }
    }

    /// 所有已预取的 (key, 答案)，按 key 排序。
    pub fn answers(&self) -> Vec<(String, String)> {
        self.cache.ready_answers()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use unipus_core::model::QuestionType;

    fn question(number: usize, text: &str, id: &str) -> Question {
        let mut question = Question::new(number, text, QuestionType::SingleChoice, None);
        question.question_id = id.to_string();
        question
    }

    fn counting_source<'a>(
        calls: &'a AtomicUsize,
        answer: Option<&'a str>,
    ) -> impl PrefetchSource + 'a {
        move |_: &Question| {
            calls.fetch_add(1, Ordering::SeqCst);
            answer.map(str::to_string)
        }
    }

    #[test]
    fn key_dedupes_by_question_id_then_by_type_number_text() {
        assert_eq!(prefetch_key(&question(1, "A", "q-9")), "id:q-9");
        assert_eq!(
            prefetch_key(&question(3, " Read the passage ", "")),
            prefetch_key(&question(3, "Read the passage", ""))
        );
        assert_ne!(
            prefetch_key(&question(3, "a", "")),
            prefetch_key(&question(4, "a", ""))
        );
    }

    #[test]
    fn fetched_answers_are_cached_and_not_refetched() {
        let now = Instant::now();
        let mut prefetch = AnswerPrefetch::new(now);
        let q = question(1, "q", "id-1");
        let calls = AtomicUsize::new(0);
        let source = counting_source(&calls, Some("B"));
        assert_eq!(
            prefetch.fetch(&source, &q, now),
            FetchOutcome::Fetched("B".into())
        );
        assert_eq!(
            prefetch.fetch(&source, &q, now),
            FetchOutcome::Cached("B".into())
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(prefetch.answer(&q), Some("B"));
        assert_eq!(prefetch.status(), PrefetchStatus::Ready);
        assert_eq!(
            prefetch.elapsed(now + Duration::from_secs(4)),
            Duration::ZERO,
            "完成后 elapsed 固定"
        );
        assert_eq!(prefetch.take_answer(&q).as_deref(), Some("B"));
        assert_eq!(prefetch.take_answer(&q), None, "答案只能取走一次");
    }

    #[test]
    fn failures_back_off_exponentially_and_give_up() {
        let now = Instant::now();
        let mut cache = PrefetchCache::new(3, Duration::from_secs(1), Duration::from_secs(4));
        assert_eq!(
            PrefetchCache::backoff_after(0, Duration::from_secs(1), Duration::from_secs(4)),
            Duration::ZERO
        );
        assert_eq!(
            PrefetchCache::backoff_after(1, Duration::from_secs(1), Duration::from_secs(4)),
            Duration::from_secs(1)
        );
        assert_eq!(
            PrefetchCache::backoff_after(2, Duration::from_secs(1), Duration::from_secs(4)),
            Duration::from_secs(2)
        );
        assert_eq!(
            PrefetchCache::backoff_after(3, Duration::from_secs(1), Duration::from_secs(4)),
            Duration::from_secs(4)
        );
        assert_eq!(
            PrefetchCache::backoff_after(9, Duration::from_secs(1), Duration::from_secs(4)),
            Duration::from_secs(4)
        );

        assert!(cache.register("k".into()));
        assert!(!cache.register("k".into()));
        let mut last = now;
        for attempt in 1..=3 {
            assert!(
                cache.should_retry("k", last),
                "第 {attempt} 次尝试前应允许请求"
            );
            cache.record_failure("k", format!("fail {attempt}"), last);
            if attempt < 3 {
                assert!(!cache.should_retry("k", last), "失败后立即重试应被退避拦截");
                let wait = cache.backoff_for("k").unwrap();
                assert!(!cache.should_retry("k", last + wait - Duration::from_millis(1)));
                assert!(cache.should_retry("k", last + wait));
                last += wait;
            }
        }
        assert_eq!(cache.backoff_for("k"), None);
        assert!(!cache.should_retry("k", last + Duration::from_secs(100)));
        let entry = cache.get("k").unwrap();
        assert_eq!(
            (entry.attempts, entry.last_error.as_deref()),
            (3, Some("fail 3"))
        );
    }

    #[test]
    fn fetch_respects_backoff_and_max_attempts() {
        let now = Instant::now();
        let mut prefetch = AnswerPrefetch::new(now);
        prefetch.cache_mut().max_attempts = 2;
        prefetch.cache_mut().base_backoff = Duration::from_secs(1);
        let q = question(2, "q2", "id-2");
        let calls = AtomicUsize::new(0);
        let source = counting_source(&calls, None);
        assert_eq!(
            prefetch.fetch(&source, &q, now),
            FetchOutcome::Backoff(Duration::from_secs(1))
        );
        assert_eq!(
            prefetch.fetch(&source, &q, now + Duration::from_millis(500)),
            FetchOutcome::Backoff(Duration::from_secs(1))
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1, "退避期内不应请求");
        assert_eq!(
            prefetch.fetch(&source, &q, now + Duration::from_secs(1)),
            FetchOutcome::Backoff(Duration::from_secs(2))
        );
        assert_eq!(
            prefetch.fetch(&source, &q, now + Duration::from_secs(10)),
            FetchOutcome::GaveUp
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2, "达到上限后不再请求");
        assert_eq!(prefetch.pending(), 0);
        assert_eq!(prefetch.status(), PrefetchStatus::Pending);
        assert_eq!(prefetch.error(), None);
    }

    #[test]
    fn start_registers_questions_and_tracks_batch_status() {
        let now = Instant::now();
        let questions = vec![
            question(1, "one", "a"),
            question(2, "two", "b"),
            question(1, "one", "a"),
        ];
        let mut prefetch = AnswerPrefetch::start(&questions, now);
        assert_eq!(prefetch.cache().len(), 2, "重复登记应去重");
        assert_eq!(prefetch.pending(), 2);
        assert_eq!(prefetch.status(), PrefetchStatus::Pending);
        assert!(!prefetch.is_done());

        let source = |q: &Question| Some(format!("answer for {}", q.question_id));
        assert_eq!(
            prefetch.fetch(&source, &questions[0], now),
            FetchOutcome::Fetched("answer for a".into())
        );
        assert_eq!(prefetch.status(), PrefetchStatus::Pending);
        assert_eq!(
            prefetch.elapsed(now + Duration::from_secs(3)),
            Duration::from_secs(3)
        );
        assert_eq!(
            prefetch.fetch(&source, &questions[1], now + Duration::from_secs(3)),
            FetchOutcome::Fetched("answer for b".into())
        );
        assert_eq!(prefetch.status(), PrefetchStatus::Ready);
        assert!(prefetch.is_done());
        assert_eq!(
            prefetch.elapsed(now + Duration::from_secs(99)),
            Duration::from_secs(3),
            "完成后不再增长"
        );
        assert_eq!(
            prefetch.answers(),
            vec![
                ("id:a".to_string(), "answer for a".to_string()),
                ("id:b".to_string(), "answer for b".to_string())
            ]
        );

        prefetch.set_error("模型接口不可用");
        assert_eq!(
            prefetch.status(),
            PrefetchStatus::Failed("模型接口不可用".into())
        );
        assert!(prefetch.is_done());
    }
}
