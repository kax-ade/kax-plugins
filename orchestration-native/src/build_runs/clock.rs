use super::{invalid, Result};
use std::time::Duration;

/// Accumulates an explicit union of active monotonic intervals. The runtime, not this primitive,
/// must supply suspend-aware samples and mark approval/quota/pause intervals inactive.
#[derive(Debug, Default)]
pub struct ActiveClock {
    last: Duration,
    active: bool,
    total: Duration,
}

impl ActiveClock {
    /// Measure until this sample, then change whether the next interval counts as active.
    ///
    /// # Errors
    /// A backwards sample or accumulated-duration overflow. Failed samples leave the clock intact.
    pub fn sample(&mut self, now: Duration, active_after: bool) -> Result<u64> {
        let delta = now
            .checked_sub(self.last)
            .ok_or_else(|| invalid("monotonic sample moved backwards"))?;
        let total = if self.active {
            self.total
                .checked_add(delta)
                .ok_or_else(|| invalid("clock overflow"))?
        } else {
            self.total
        };
        let millis =
            u64::try_from(total.as_millis()).map_err(|_| invalid("clock milliseconds overflow"))?;
        self.last = now;
        self.total = total;
        self.active = active_after;
        Ok(millis)
    }
}
