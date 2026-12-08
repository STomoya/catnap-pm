use std::time::Instant;

/// A token bucket that refills continuously at `per_minute`; `per_minute == 0` disables it.
#[derive(Debug)]
pub struct TokenBucket {
    capacity: f64,
    per_sec: f64,
    tokens: f64,
    last: Option<Instant>,
}

impl TokenBucket {
    pub fn new(capacity: u32, per_minute: u32) -> TokenBucket {
        let capacity = f64::from(capacity.max(1));
        TokenBucket {
            capacity,
            per_sec: f64::from(per_minute) / 60.0,
            tokens: capacity,
            last: None,
        }
    }

    /// Without taking a token: `Some(seconds)` until one is available, `None` if one is available now.
    pub fn exhausted(&mut self, now: Instant) -> Option<u64> {
        if self.per_sec == 0.0 {
            return None;
        }
        self.refill(now);
        (self.tokens < 1.0).then(|| ((1.0 - self.tokens) / self.per_sec).ceil().max(1.0) as u64)
    }

    fn refill(&mut self, now: Instant) {
        if let Some(last) = self.last {
            let elapsed = now.saturating_duration_since(last).as_secs_f64();
            self.tokens = (self.tokens + elapsed * self.per_sec).min(self.capacity);
        }
        self.last = Some(now);
    }

    /// Takes one token, or returns the whole seconds until one is available.
    pub fn take(&mut self, now: Instant) -> Result<(), u64> {
        if self.per_sec == 0.0 {
            return Ok(());
        }
        self.refill(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            return Ok(());
        }
        let wait = (1.0 - self.tokens) / self.per_sec;
        Err(wait.ceil().max(1.0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn bucket_refills() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(2, 60);
        assert!(b.take(t0).is_ok());
        assert!(b.take(t0).is_ok());
        assert_eq!(b.take(t0), Err(1));
        assert!(b.take(t0 + Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn bucket_zero_disables() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(1, 0);
        for _ in 0..100 {
            assert!(b.take(t0).is_ok());
        }
    }
}
