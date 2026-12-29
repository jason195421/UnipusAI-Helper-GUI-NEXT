//! 停止令牌：替代原项目的 threading.Event（stop_requested）。
//!
//! 业务线程通过 `is_cancelled` 轮询；等待类逻辑用 `wait` 在被取消或超时时返回。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
struct Inner {
    cancelled: AtomicBool,
    mutex: Mutex<()>,
    condvar: Condvar,
}

fn lock_inner(mutex: &Mutex<()>) -> std::sync::MutexGuard<'_, ()> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 可克隆的停止令牌。
#[derive(Debug, Clone, Default)]
pub struct StopToken {
    inner: Arc<Inner>,
}

impl StopToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// 请求停止并唤醒所有等待者；幂等。
    pub fn cancel(&self) {
        let _guard = lock_inner(&self.inner.mutex);
        self.inner.cancelled.store(true, Ordering::SeqCst);
        self.inner.condvar.notify_all();
    }

    /// 清除停止状态。调用方必须确认所有使用此令牌的操作均已结束。
    pub fn reset(&self) {
        let _guard = lock_inner(&self.inner.mutex);
        self.inner.cancelled.store(false, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// 阻塞至多 `timeout`；返回 true 表示被取消（false 为超时）。
    pub fn wait(&self, timeout: Duration) -> bool {
        if self.is_cancelled() {
            return true;
        }
        let deadline = Instant::now() + timeout;
        let mut guard = lock_inner(&self.inner.mutex);
        while !self.is_cancelled() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .inner
                .condvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_wakes_waiters() {
        let token = StopToken::new();
        let waiter = token.clone();
        let handle = std::thread::spawn(move || waiter.wait(Duration::from_secs(2)));
        std::thread::sleep(Duration::from_millis(50));
        token.cancel();
        assert!(handle.join().unwrap());
        assert!(token.is_cancelled());
    }

    #[test]
    fn wait_times_out_without_cancel() {
        let token = StopToken::new();
        assert!(!token.wait(Duration::from_millis(20)));
    }

    #[test]
    fn wait_returns_immediately_when_already_cancelled() {
        let token = StopToken::new();
        token.cancel();
        let started = Instant::now();
        assert!(token.wait(Duration::from_secs(5)));
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn reset_clears_cancellation_for_all_clones() {
        let token = StopToken::new();
        let clone = token.clone();
        token.cancel();
        assert!(clone.is_cancelled());

        clone.reset();

        assert!(!token.is_cancelled());
        assert!(!clone.is_cancelled());
    }
}
