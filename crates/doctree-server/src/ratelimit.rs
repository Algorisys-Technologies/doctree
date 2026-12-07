//! A small in-memory rate limiter: at most N events per key in a sliding window.
//! Enough for one server process; a shared store comes with horizontal scaling.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct RateLimiter {
    events: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimiter {
    /// Count one event for `key`. False when it would exceed `max` within `window`.
    pub fn allow(&self, key: &str, max: usize, window: Duration) -> bool {
        let now = Instant::now();
        let mut events = self.events.lock().expect("rate limiter lock");
        if events.len() > 50_000 {
            events.retain(|_, times| {
                times
                    .back()
                    .is_some_and(|t| now.duration_since(*t) < window)
            });
        }
        let times = events.entry(key.to_owned()).or_default();
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= window)
        {
            times.pop_front();
        }
        if times.len() >= max {
            return false;
        }
        times.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_up_to_max_per_key() {
        let limiter = RateLimiter::default();
        let window = Duration::from_secs(60);
        assert!(limiter.allow("a", 2, window));
        assert!(limiter.allow("a", 2, window));
        assert!(!limiter.allow("a", 2, window));
        assert!(limiter.allow("b", 2, window));
        assert!(
            limiter.allow("c", 1, Duration::ZERO),
            "events outside the window do not count"
        );
        assert!(limiter.allow("c", 1, Duration::ZERO));
    }
}
