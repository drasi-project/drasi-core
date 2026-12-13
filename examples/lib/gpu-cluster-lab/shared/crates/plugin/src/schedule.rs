// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! When the next GPU report is due.
//!
//! `gpu-simulator` keeps each GPU's report deadline to itself, so this module
//! keeps the same deadlines by the same rules. The component arms one wakeup
//! at the earliest of them instead of polling. All times are milliseconds on
//! the component's monotonic clock, passed in by the caller.

use std::collections::BTreeMap;
use uuid::Uuid;

/// The telemetry settings of one GPU that decide when it reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reporting {
    pub powered_on: bool,
    pub reporting_enabled: bool,
    pub interval_ms: u64,
}

impl Reporting {
    fn reports(&self) -> bool {
        self.powered_on && self.reporting_enabled
    }
}

#[derive(Clone, Copy, Debug)]
struct Timer {
    deadline: u64,
    reporting: Reporting,
}

/// The report deadline of every configured GPU.
#[derive(Clone, Debug, Default)]
pub(crate) struct Schedule {
    timers: BTreeMap<Uuid, Timer>,
}

impl Schedule {
    /// A schedule in which every GPU is due at `now`.
    pub(crate) fn starting(settings: &BTreeMap<Uuid, Reporting>, now: u64) -> Self {
        Self {
            timers: settings
                .iter()
                .map(|(id, reporting)| {
                    (
                        *id,
                        Timer {
                            deadline: now,
                            reporting: *reporting,
                        },
                    )
                })
                .collect(),
        }
    }

    /// Applies new settings. A GPU is due at `now` when it is new, its
    /// interval changed, its reporting was enabled or its power restored; a
    /// GPU that left the settings has no deadline.
    pub(crate) fn observe(&mut self, settings: &BTreeMap<Uuid, Reporting>, now: u64) {
        self.timers.retain(|id, _| settings.contains_key(id));
        for (id, reporting) in settings {
            let restart = self.timers.get(id).is_none_or(|timer| {
                timer.reporting.interval_ms != reporting.interval_ms
                    || (!timer.reporting.reporting_enabled && reporting.reporting_enabled)
                    || (!timer.reporting.powered_on && reporting.powered_on)
            });
            let deadline = match self.timers.get(id) {
                Some(timer) if !restart => timer.deadline,
                _ => now,
            };
            self.timers.insert(
                *id,
                Timer {
                    deadline,
                    reporting: *reporting,
                },
            );
        }
    }

    /// Records that every due GPU reported at `now`, and returns them. Each
    /// is next due one interval later.
    pub(crate) fn reported(&mut self, now: u64) -> Vec<Uuid> {
        let mut reported = Vec::new();
        for (id, timer) in &mut self.timers {
            if timer.reporting.reports() && now >= timer.deadline {
                timer.deadline = now.saturating_add(timer.reporting.interval_ms);
                reported.push(*id);
            }
        }
        reported
    }

    /// The earliest deadline among the GPUs that report, if any does.
    pub(crate) fn next_due(&self) -> Option<u64> {
        self.timers
            .values()
            .filter(|timer| timer.reporting.reports())
            .map(|timer| timer.deadline)
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(index: u128) -> Uuid {
        Uuid::from_u128(index)
    }

    fn on(interval_ms: u64) -> Reporting {
        Reporting {
            powered_on: true,
            reporting_enabled: true,
            interval_ms,
        }
    }

    #[test]
    fn every_gpu_is_due_at_the_start_and_then_once_per_interval() {
        let settings = BTreeMap::from([(gpu(1), on(250)), (gpu(2), on(1000))]);
        let mut schedule = Schedule::starting(&settings, 40);
        assert_eq!(schedule.next_due(), Some(40));
        assert_eq!(schedule.reported(39), Vec::<Uuid>::new());
        assert_eq!(schedule.reported(40), vec![gpu(1), gpu(2)]);
        assert_eq!(schedule.next_due(), Some(290));
        // A late wakeup moves only the GPU that was due, from the late time.
        assert_eq!(schedule.reported(300), vec![gpu(1)]);
        assert_eq!(schedule.next_due(), Some(550));
        assert_eq!(schedule.reported(1040), vec![gpu(1), gpu(2)]);
        assert_eq!(schedule.next_due(), Some(1290));
    }

    #[test]
    fn a_gpu_that_does_not_report_has_no_wakeup() {
        let mut off = on(500);
        off.powered_on = false;
        let mut silent = on(500);
        silent.reporting_enabled = false;
        let mut schedule =
            Schedule::starting(&BTreeMap::from([(gpu(1), off), (gpu(2), silent)]), 0);
        assert_eq!(schedule.next_due(), None);
        assert!(schedule.reported(10_000).is_empty());
        assert_eq!(Schedule::default().next_due(), None);
    }

    #[test]
    fn settings_restart_the_timer_only_for_the_changes_that_count() {
        let mut schedule = Schedule::starting(&BTreeMap::from([(gpu(1), on(1000))]), 0);
        schedule.reported(0);
        assert_eq!(schedule.next_due(), Some(1000));

        // Unchanged settings (for example a new background load) keep the deadline.
        schedule.observe(&BTreeMap::from([(gpu(1), on(1000))]), 300);
        assert_eq!(schedule.next_due(), Some(1000));

        // A new interval is due at once.
        schedule.observe(&BTreeMap::from([(gpu(1), on(250))]), 400);
        assert_eq!(schedule.next_due(), Some(400));
        schedule.reported(400);
        assert_eq!(schedule.next_due(), Some(650));

        // Disabling reporting removes the wakeup; enabling it is due at once.
        let mut silent = on(250);
        silent.reporting_enabled = false;
        schedule.observe(&BTreeMap::from([(gpu(1), silent)]), 500);
        assert_eq!(schedule.next_due(), None);
        schedule.observe(&BTreeMap::from([(gpu(1), on(250))]), 5000);
        assert_eq!(schedule.next_due(), Some(5000));
        schedule.reported(5000);

        // So is restored power.
        let mut off = on(250);
        off.powered_on = false;
        schedule.observe(&BTreeMap::from([(gpu(1), off)]), 5100);
        assert_eq!(schedule.next_due(), None);
        schedule.observe(&BTreeMap::from([(gpu(1), on(250))]), 9000);
        assert_eq!(schedule.next_due(), Some(9000));
    }

    #[test]
    fn a_new_gpu_is_due_at_once_and_a_removed_one_is_forgotten() {
        let mut schedule = Schedule::starting(&BTreeMap::from([(gpu(1), on(1000))]), 0);
        schedule.reported(0);
        schedule.observe(
            &BTreeMap::from([(gpu(1), on(1000)), (gpu(2), on(2000))]),
            600,
        );
        assert_eq!(schedule.next_due(), Some(600));
        assert_eq!(schedule.reported(600), vec![gpu(2)]);
        assert_eq!(schedule.next_due(), Some(1000));
        schedule.observe(&BTreeMap::from([(gpu(2), on(2000))]), 700);
        assert_eq!(schedule.next_due(), Some(2600));
    }
}
