use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::Limits;
use crate::core::Error;
use crate::mcp::bucket::TokenBucket;

/// Per-actor protection against runaway agents (spec section 7.2).
pub struct LoopGuard {
    limits: Limits,
    buckets: Mutex<HashMap<String, ActorBuckets>>,
    history: Mutex<HashMap<String, VecDeque<Recorded>>>,
}

const WINDOW: Duration = Duration::from_secs(60);

/// One finished tool call, kept for `WINDOW`.
struct Recorded {
    at: Instant,
    tool: String,
    hash: String,
    write: bool,
    error: Option<&'static str>,
}

struct ActorBuckets {
    calls: TokenBucket,
    writes: TokenBucket,
}

impl LoopGuard {
    pub fn new(limits: &Limits) -> LoopGuard {
        LoopGuard {
            limits: limits.clone(),
            buckets: Mutex::new(HashMap::new()),
            history: Mutex::new(HashMap::new()),
        }
    }

    /// Charges one call (and one write for a mutating tool); `Err` carries `retry_after_seconds`.
    pub fn check_rate(&self, actor: &str, write: bool, now: Instant) -> Result<(), u64> {
        let Ok(mut map) = self.buckets.lock() else {
            return Ok(());
        };
        let b = map
            .entry(actor.to_string())
            .or_insert_with(|| ActorBuckets {
                calls: TokenBucket::new(
                    self.limits.calls_per_minute / 4,
                    self.limits.calls_per_minute,
                ),
                writes: TokenBucket::new(
                    self.limits.writes_per_minute / 3,
                    self.limits.writes_per_minute,
                ),
            });
        b.calls.take(now)?;
        if write {
            b.writes.take(now)?;
        }
        Ok(())
    }

    /// Rejects a call repeated too often in the last 60 s (spec 7.2, Decision 8).
    pub fn before_call(
        &self,
        actor: &str,
        tool: &str,
        hash: &str,
        write: bool,
        now: Instant,
    ) -> Result<(), Error> {
        let Ok(mut map) = self.history.lock() else {
            return Ok(());
        };
        let Some(h) = map.get_mut(actor) else {
            return Ok(());
        };
        prune(h, now);
        let same: Vec<&Recorded> = h
            .iter()
            .filter(|r| r.tool == tool && r.hash == hash)
            .collect();
        // Errors first: a write that keeps failing must get the "stop and report" message.
        let error_limit = self.limits.identical_error_limit as usize;
        if error_limit > 0 {
            let mut per_code: HashMap<&str, usize> = HashMap::new();
            for code in same.iter().filter_map(|r| r.error) {
                *per_code.entry(code).or_default() += 1;
            }
            if per_code.values().any(|&n| n >= error_limit) {
                return Err(Error::RepeatedErrors);
            }
        }
        let call_limit = self.limits.identical_call_limit as usize;
        if write && call_limit > 0 && same.iter().filter(|r| r.write).count() >= call_limit {
            return Err(Error::LoopDetected);
        }
        Ok(())
    }

    /// Records a finished call; the guard's own rejections are never passed here.
    pub fn after_call(
        &self,
        actor: &str,
        tool: &str,
        hash: &str,
        write: bool,
        error: Option<&'static str>,
        now: Instant,
    ) {
        let Ok(mut map) = self.history.lock() else {
            return;
        };
        let h = map.entry(actor.to_string()).or_default();
        prune(h, now);
        h.push_back(Recorded {
            at: now,
            tool: tool.to_string(),
            hash: hash.to_string(),
            write,
            error,
        });
    }
}

fn prune(h: &mut VecDeque<Recorded>, now: Instant) {
    while h.front().is_some_and(|r| now.duration_since(r.at) > WINDOW) {
        h.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::core::Error;

    fn guard(calls: u32, errors: u32) -> LoopGuard {
        LoopGuard::new(&Limits {
            identical_call_limit: calls,
            identical_error_limit: errors,
            ..Limits::default()
        })
    }

    fn ok_call(g: &LoopGuard, hash: &str, write: bool, now: Instant) -> Result<(), Error> {
        g.before_call("agent:a", "t", hash, write, now)?;
        g.after_call("agent:a", "t", hash, write, None, now);
        Ok(())
    }

    fn failing_call(g: &LoopGuard, now: Instant) -> Result<(), Error> {
        g.before_call("agent:a", "get_task", "h", false, now)?;
        g.after_call("agent:a", "get_task", "h", false, Some("not_found"), now);
        Ok(())
    }

    #[test]
    fn sixth_identical_write_loop_detected() {
        let g = guard(5, 5);
        let now = Instant::now();
        for _ in 0..5 {
            ok_call(&g, "h", true, now).unwrap();
        }
        let e = ok_call(&g, "h", true, now).unwrap_err();
        assert_eq!(e.code(), "loop_detected");
    }

    #[test]
    fn identical_reads_not_limited() {
        let g = guard(5, 5);
        let now = Instant::now();
        for _ in 0..20 {
            ok_call(&g, "h", false, now).unwrap();
        }
    }

    #[test]
    fn window_slides() {
        let g = guard(5, 5);
        let now = Instant::now();
        for _ in 0..5 {
            ok_call(&g, "h", true, now).unwrap();
        }
        assert!(ok_call(&g, "h", true, now + Duration::from_secs(30)).is_err());
        ok_call(&g, "h", true, now + Duration::from_secs(61)).unwrap();
    }

    #[test]
    fn sixth_identical_error_blocked_until_window_clears() {
        let g = guard(5, 5);
        let now = Instant::now();
        for _ in 0..5 {
            failing_call(&g, now).unwrap();
        }
        let e = failing_call(&g, now + Duration::from_secs(10)).unwrap_err();
        assert_eq!(e.code(), "repeated_errors");
        // The guard's own rejection is not recorded, so the block ends when the window clears.
        failing_call(&g, now + Duration::from_secs(61)).unwrap();
    }

    #[test]
    fn failing_write_gets_repeated_errors_not_loop_detected() {
        let g = guard(5, 5);
        let now = Instant::now();
        for _ in 0..5 {
            g.before_call("agent:a", "update_task", "h", true, now)
                .unwrap();
            g.after_call("agent:a", "update_task", "h", true, Some("conflict"), now);
        }
        let e = g
            .before_call("agent:a", "update_task", "h", true, now)
            .unwrap_err();
        assert_eq!(e.code(), "repeated_errors");
    }

    #[test]
    fn different_args_not_identical() {
        let g = guard(5, 5);
        let now = Instant::now();
        for i in 0..10 {
            ok_call(&g, &format!("h{i}"), true, now).unwrap();
        }
    }

    #[test]
    fn zero_limit_disables() {
        let g = guard(0, 0);
        let now = Instant::now();
        for _ in 0..10 {
            ok_call(&g, "h", true, now).unwrap();
            failing_call(&g, now).unwrap();
        }
    }
}
