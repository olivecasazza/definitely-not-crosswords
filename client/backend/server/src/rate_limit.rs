//! Sliding-window rate limiting for keyed checks.
//!
//! Used by the mail-sending procedures (`signup`, `requestPasswordReset`,
//! `resendVerification`): without a limit a caller can bomb one target address
//! or burn the SMTP quota across many. That abuse is per-recipient, which a
//! per-IP middleware cannot express, so this is a small keyed counter instead.
//! Password login uses the same window as a failure counter: failed attempts
//! are recorded per account and per client IP, and a key over its budget is
//! refused until old failures age out of the window.
//! In-process state is enough for abuse prevention; a cluster-wide limit would
//! need a shared store, which this service does not run.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Hit window key shared by the global backstop.
const GLOBAL_KEY: &str = "__global__";

/// Map size above which failure recording sweeps out fully expired keys.
const SWEEP_AT: usize = 10_000;

/// At most `per_key` hits per `window` for one key, plus `global` hits per
/// `window` across all keys.
pub struct RateLimiter {
    window: Duration,
    per_key: usize,
    global: usize,
    hits: Mutex<HashMap<String, Vec<Instant>>>,
}

impl RateLimiter {
    pub fn new(window: Duration, per_key: usize, global: usize) -> Self {
        Self {
            window,
            per_key,
            global,
            hits: Mutex::new(HashMap::new()),
        }
    }

    /// Record one hit for `key`; false when the call should be refused.
    ///
    /// The keyed check runs before the global one, so a bombed recipient is
    /// refused even while the global quota still has room.
    pub fn allow(&self, key: &str) -> bool {
        let mut hits = match self.hits.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let now = Instant::now();
        self.record(&mut hits, key, self.per_key, now)
            && self.record(&mut hits, GLOBAL_KEY, self.global, now)
    }

    fn record(
        &self,
        hits: &mut HashMap<String, Vec<Instant>>,
        key: &str,
        max: usize,
        now: Instant,
    ) -> bool {
        let entries = hits.entry(key.to_string()).or_default();
        entries.retain(|at| now.duration_since(*at) < self.window);
        if entries.len() >= max {
            return false;
        }
        entries.push(now);
        true
    }

    /// Whether `key` (or the global backstop) is over budget, without
    /// recording a hit. For failure counting: check first, record only when
    /// the attempt fails.
    pub fn blocked(&self, key: &str) -> bool {
        let mut hits = match self.hits.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let now = Instant::now();
        self.over(&mut hits, key, self.per_key, now)
            || self.over(&mut hits, GLOBAL_KEY, self.global, now)
    }

    /// Record one failure for `key` (and the global backstop), unconditionally.
    pub fn record_failure(&self, key: &str) {
        let mut hits = match self.hits.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let now = Instant::now();
        // Spraying random keys would otherwise grow the map without bound:
        // once it is large, drop every key whose hits have all aged out.
        if hits.len() > SWEEP_AT {
            let window = self.window;
            hits.retain(|_, entries| {
                entries.retain(|at| now.duration_since(*at) < window);
                !entries.is_empty()
            });
        }
        for k in [key, GLOBAL_KEY] {
            let entries = hits.entry(k.to_string()).or_default();
            entries.retain(|at| now.duration_since(*at) < self.window);
            entries.push(now);
        }
    }

    /// Forget `key`'s failures (after a successful login).
    pub fn clear(&self, key: &str) {
        let mut hits = match self.hits.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        hits.remove(key);
    }

    fn over(
        &self,
        hits: &mut HashMap<String, Vec<Instant>>,
        key: &str,
        max: usize,
        now: Instant,
    ) -> bool {
        let Some(entries) = hits.get_mut(key) else {
            return false;
        };
        entries.retain(|at| now.duration_since(*at) < self.window);
        entries.len() >= max
    }
}

/// Failed password logins: 10 per account per 15 minutes. No global backstop,
/// so an attacker spraying many accounts cannot lock everyone out.
pub fn login_by_account() -> &'static RateLimiter {
    static LIMIT: LazyLock<RateLimiter> =
        LazyLock::new(|| RateLimiter::new(Duration::from_secs(900), 10, usize::MAX));
    &LIMIT
}

/// Failed password logins: 50 per client IP per 15 minutes (password spraying
/// across many accounts from one address).
pub fn login_by_ip() -> &'static RateLimiter {
    static LIMIT: LazyLock<RateLimiter> =
        LazyLock::new(|| RateLimiter::new(Duration::from_secs(900), 50, usize::MAX));
    &LIMIT
}

/// Procedures that send mail and therefore take the limit.
pub fn is_mail_proc(proc: &str) -> bool {
    matches!(
        proc,
        "user.signup" | "user.requestPasswordReset" | "user.resendVerification"
    )
}

/// The mail limiter: 3 per recipient per 10 minutes, 200 globally per window.
pub fn mail() -> &'static RateLimiter {
    static MAIL: LazyLock<RateLimiter> =
        LazyLock::new(|| RateLimiter::new(Duration::from_secs(600), 3, 200));
    &MAIL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyed_limit_allows_exactly_per_key() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 2, 100);
        assert!(limiter.allow("a@example.com"));
        assert!(limiter.allow("a@example.com"));
        assert!(
            !limiter.allow("a@example.com"),
            "third hit exceeds per_key=2"
        );
        // A different key has its own budget.
        assert!(limiter.allow("b@example.com"));
    }

    #[test]
    fn global_backstop_refuses_across_keys() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 10, 2);
        assert!(limiter.allow("a"));
        assert!(limiter.allow("b"));
        assert!(!limiter.allow("c"), "third distinct key exceeds global=2");
    }

    #[test]
    fn only_mail_procs_are_limited() {
        assert!(is_mail_proc("user.signup"));
        assert!(is_mail_proc("user.requestPasswordReset"));
        assert!(is_mail_proc("user.resendVerification"));
        assert!(!is_mail_proc("activeGame.addActions"));
        assert!(!is_mail_proc("gameList.get"));
    }

    #[test]
    fn failures_block_only_at_the_budget_and_success_clears() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 3, usize::MAX);
        for attempt in 1..=3 {
            assert!(!limiter.blocked("a"), "attempt {attempt} is still allowed");
            limiter.record_failure("a");
        }
        assert!(limiter.blocked("a"), "three failures reach per_key=3");
        assert!(!limiter.blocked("b"), "other accounts keep their budget");
        limiter.clear("a");
        assert!(!limiter.blocked("a"), "a successful login clears the count");
    }

    #[test]
    fn checking_does_not_consume_budget() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 1, usize::MAX);
        for _ in 0..5 {
            assert!(!limiter.blocked("a"));
        }
        limiter.record_failure("a");
        assert!(limiter.blocked("a"));
    }

    #[test]
    fn failures_age_out_of_the_window() {
        let limiter = RateLimiter::new(Duration::from_millis(30), 1, usize::MAX);
        limiter.record_failure("a");
        assert!(limiter.blocked("a"));
        std::thread::sleep(Duration::from_millis(40));
        assert!(
            !limiter.blocked("a"),
            "the lockout ends when the window passes"
        );
    }
}
