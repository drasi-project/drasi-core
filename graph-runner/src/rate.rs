// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

/// How many of the last seconds count.
const SECONDS: usize = 10;

/// S7: how many records a second a component processes, over the last ten
/// seconds.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rate {
    /// The records of each second, by the second modulo [`SECONDS`].
    counts: [u32; SECONDS],
    /// The first and the last second that count.
    seconds: Option<(u64, u64)>,
}

fn place(second: u64) -> usize {
    usize::try_from(second % SECONDS as u64).unwrap_or_default()
}

impl Rate {
    /// One more record at this time, in milliseconds.
    pub(crate) fn count(&mut self, now: u64) {
        let now = now / 1000;
        let (first, last) = self.seconds.unwrap_or((now, now));
        for second in (last + 1..=now).take(SECONDS) {
            self.counts[place(second)] = 0;
        }
        self.seconds = Some((first, last.max(now)));
        let count = &mut self.counts[place(now)];
        *count = count.saturating_add(1);
    }

    /// The records in a second, seen at this time, in milliseconds.
    pub(crate) fn per_second(&self, now: u64) -> f64 {
        let now = now / 1000;
        let Some((first, last)) = self.seconds else {
            return 0.0;
        };
        let oldest = (now + 1).saturating_sub(SECONDS as u64).max(first);
        let counted = (oldest..=last).map(|second| self.counts[place(second)]);
        let records: u64 = counted.map(u64::from).sum();
        records as f64 / (now.saturating_sub(oldest) + 1) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s7_the_rate_is_over_the_last_ten_seconds() {
        let mut rate = Rate::default();
        assert_eq!(rate.per_second(0), 0.0);
        for ms in (0..20_000).step_by(100) {
            rate.count(ms);
        }
        assert_eq!(rate.per_second(19_999), 10.0);
        // Five seconds without a record.
        assert_eq!(rate.per_second(24_999), 5.0);
        assert_eq!(rate.per_second(60_000), 0.0);
        rate.count(60_000);
        assert_eq!(rate.per_second(60_000), 0.1);
    }

    #[test]
    fn s7_the_rate_of_a_component_that_has_just_begun_is_over_its_own_time() {
        let mut rate = Rate::default();
        for _ in 0..6 {
            rate.count(5_000);
        }
        assert_eq!(rate.per_second(5_500), 6.0);
        assert_eq!(rate.per_second(7_000), 2.0);
    }
}
