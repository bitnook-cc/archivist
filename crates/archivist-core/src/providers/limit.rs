//! Client-side rate limits for online look-ups (Metron, ComicVine): a sliding-window
//! log per limit plus a minimum gap between requests, shared by every worker thread of
//! a provider. Counters live for one run (they are not persisted); the services' own
//! `429` / `Retry-After` answers are honoured on top ([`RateLimiter::hold`]).
//!
//! Waiting is bounded: a request that would have to wait longer than the limiter's
//! `max_wait` (an hourly or daily allowance used up) fails at once with how long to
//! wait, instead of blocking the run for hours.

use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

/// At most `limit` requests in any `per`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window {
    pub limit: usize,
    pub per: Duration,
}

#[derive(Debug, Default)]
struct State {
    /// Start times of recent (and reserved) requests, oldest first; at most the
    /// largest window's limit are kept.
    sent: VecDeque<Instant>,
    /// No request before this (a `Retry-After`).
    held_until: Option<Instant>,
}

#[derive(Debug)]
pub(crate) struct RateLimiter {
    windows: Vec<Window>,
    min_gap: Duration,
    max_wait: Duration,
    state: Mutex<State>,
}

impl RateLimiter {
    pub fn new(windows: Vec<Window>, min_gap: Duration, max_wait: Duration) -> RateLimiter {
        RateLimiter {
            windows,
            min_gap,
            max_wait,
            state: Mutex::new(State::default()),
        }
    }

    /// No limits (an endpoint on this machine: tests, a local mirror).
    pub fn unlimited() -> RateLimiter {
        RateLimiter::new(Vec::new(), Duration::ZERO, Duration::from_secs(3600))
    }

    pub fn max_wait(&self) -> Duration {
        self.max_wait
    }

    /// How long a request starting now would have to wait, from `state`.
    fn wait_at(&self, state: &State, now: Instant) -> Duration {
        let mut start = now;
        if let Some(until) = state.held_until {
            start = start.max(until);
        }
        if let Some(&last) = state.sent.back() {
            start = start.max(last + self.min_gap);
        }
        for window in &self.windows {
            if window.limit == 0 {
                continue;
            }
            // The `limit`-th most recent request must have left the window.
            if state.sent.len() >= window.limit {
                let nth = state.sent[state.sent.len() - window.limit];
                start = start.max(nth + window.per);
            }
        }
        start - now
    }

    /// Reserve the next slot and sleep until it. `Err(wait)`: the slot is more than
    /// `max_wait` away (nothing is reserved).
    pub fn acquire(&self) -> Result<(), Duration> {
        let wait = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let wait = self.wait_at(&state, now);
            if wait > self.max_wait {
                return Err(wait);
            }
            state.sent.push_back(now + wait);
            let keep = self
                .windows
                .iter()
                .map(|w| w.limit)
                .max()
                .unwrap_or(1)
                .max(1);
            while state.sent.len() > keep {
                state.sent.pop_front();
            }
            wait
        };
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        Ok(())
    }

    /// Send nothing for `delay` (the service said so: `Retry-After`, or its counter
    /// is at zero).
    pub fn hold(&self, delay: Duration) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // Clamped: a delay too large for the clock holds for a day (review P9).
        let now = Instant::now();
        let until = now
            .checked_add(delay)
            .or_else(|| now.checked_add(Duration::from_secs(24 * 60 * 60)))
            .unwrap_or(now);
        state.held_until = Some(state.held_until.map_or(until, |u| u.max(until)));
    }
}

/// `65 s` → "1 min", `7200 s` → "2 h", for messages.
pub(crate) fn human(wait: Duration) -> String {
    let secs = (wait.as_secs_f64().ceil() as u64).max(1);
    let minutes = secs.div_ceil(60);
    if secs < 60 {
        format!("{secs} s")
    } else if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h", secs.div_ceil(3600))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_and_gaps_space_requests() {
        let limiter = RateLimiter::new(
            vec![Window {
                limit: 2,
                per: Duration::from_millis(300),
            }],
            Duration::from_millis(20),
            Duration::from_secs(5),
        );
        let start = Instant::now();
        for _ in 0..3 {
            limiter.acquire().unwrap();
        }
        // The third request waits for the first to leave the 300 ms window.
        assert!(
            start.elapsed() >= Duration::from_millis(300),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn shared_across_threads() {
        let limiter = RateLimiter::new(
            vec![Window {
                limit: 3,
                per: Duration::from_millis(250),
            }],
            Duration::ZERO,
            Duration::from_secs(5),
        );
        let start = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| limiter.acquire().unwrap());
            }
        });
        assert!(
            start.elapsed() >= Duration::from_millis(250),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn long_waits_fail_fast_and_holds_are_honoured() {
        let limiter = RateLimiter::new(
            vec![Window {
                limit: 1,
                per: Duration::from_secs(3600),
            }],
            Duration::ZERO,
            Duration::from_secs(1),
        );
        limiter.acquire().unwrap();
        let wait = limiter.acquire().unwrap_err();
        assert!(wait > Duration::from_secs(3500));
        assert_eq!(human(wait), "1 h");

        let open = RateLimiter::unlimited();
        open.hold(Duration::from_millis(200));
        let start = Instant::now();
        open.acquire().unwrap();
        assert!(start.elapsed() >= Duration::from_millis(190));
        assert_eq!(human(Duration::from_secs(61)), "2 min");
    }

    /// Review P9: a huge hold no longer panics; the next request fails fast instead.
    #[test]
    fn a_huge_hold_does_not_overflow() {
        let open = RateLimiter::unlimited();
        open.hold(Duration::MAX);
        assert!(open.acquire().is_err());
    }
}
