//! A tiny time-to-live cache for host checks that screens show continuously.
//!
//! The UI redraws about ten times a second. Status panels that call a host
//! probe from `render()` (walking sysfs, spawning `systemctl` or `which`) were
//! running it on every one of those frames. Wrapping the probe in a
//! [`TtlCache`] keeps the panel live - it still refreshes by itself every few
//! seconds - while doing the work once per interval instead of once per frame.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a status-panel probe result is reused.
pub(crate) const STATUS_TTL: Duration = Duration::from_secs(3);

pub(crate) struct TtlCache<T> {
    slot: Mutex<Option<(Instant, Arc<T>)>>,
}

impl<T> TtlCache<T> {
    pub(crate) const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }

    /// The cached value if it is younger than `ttl`, else a fresh `compute()`.
    pub(crate) fn get_or(&self, ttl: Duration, compute: impl FnOnce() -> T) -> Arc<T> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, value)) = slot.as_ref() {
            if at.elapsed() < ttl {
                return Arc::clone(value);
            }
        }
        let value = Arc::new(compute());
        *slot = Some((Instant::now(), Arc::clone(&value)));
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn computes_once_per_interval() {
        let cache = TtlCache::new();
        let calls = Cell::new(0);
        let probe = || {
            calls.set(calls.get() + 1);
            calls.get()
        };
        assert_eq!(*cache.get_or(Duration::from_secs(60), probe), 1);
        assert_eq!(*cache.get_or(Duration::from_secs(60), probe), 1);
        assert_eq!(calls.get(), 1);
        // An expired entry is recomputed.
        assert_eq!(*cache.get_or(Duration::ZERO, probe), 2);
    }
}
