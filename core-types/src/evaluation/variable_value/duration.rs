// Copyright 2024 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use chrono::Duration as ChronoDuration;
use core::fmt::{self, Display};
use std::hash::Hash;

/// A duration: an exact time span plus calendar years and months, whose length
/// depends on the date they are added to.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct Duration {
    duration: ChronoDuration,
    year: i64,
    month: i64,
    // Rust does not support specifying the year or month as a duration (leap year concerns, etc.)
    // so we need to store them separately.
    // For years/months, we can't know the exact "duration" without knowing the starting date.
    // For example, 1 month could be 28, 29, 30, or 31 days depending on the starting date and
    // 1 year could be 365 or 366 days depending on the starting date.
}

impl Duration {
    /// Returns a duration of an exact span plus calendar years and months.
    pub fn new(duration: ChronoDuration, year: i64, month: i64) -> Self {
        Duration {
            duration,
            year,
            month,
        }
    }

    /// Returns the exact time span.
    pub fn duration(&self) -> &ChronoDuration {
        &self.duration
    }

    /// Returns the calendar years.
    pub fn year(&self) -> &i64 {
        &self.year
    }

    /// Returns the calendar months.
    pub fn month(&self) -> &i64 {
        &self.month
    }

    /// Returns the sum of two durations, or `None` if a part overflows.
    pub fn checked_add(&self, other: &Duration) -> Option<Duration> {
        let duration = self.duration.checked_add(&other.duration)?;
        let mut year = self.year.checked_add(other.year)?;
        let mut month = self.month.checked_add(other.month)?;
        if month > 12 {
            year = year.checked_add(1)?;
            month -= 12;
        }
        Some(Duration::new(duration, year, month))
    }

    /// Returns `self` minus `other`, or `None` if a part overflows.
    pub fn checked_sub(&self, other: &Duration) -> Option<Duration> {
        let duration = self.duration.checked_sub(&other.duration)?;
        let mut year = self.year.checked_sub(other.year)?;
        let mut month = self.month.checked_sub(other.month)?;
        if month < 1 {
            year = year.checked_sub(1)?;
            month += 12;
        }
        Some(Duration::new(duration, year, month))
    }
}

impl Display for Duration {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        self.duration.fmt(formatter)
    }
}
