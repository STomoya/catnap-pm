use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use crate::config::Limits;
use crate::mcp::bucket::TokenBucket;

/// Per-actor protection against runaway agents (spec section 7.2).
pub struct LoopGuard {
    limits: Limits,
    buckets: Mutex<HashMap<String, ActorBuckets>>,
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
}
