// Copyright 2025 The Drasi Authors.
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

//! Timestamp helpers preserving the HTTP source's existing conversion policy.

use anyhow::{Context, Result};
use std::time::{SystemTime, UNIX_EPOCH};

/// Get the current SystemTime duration since Unix epoch in milliseconds.
///
/// This function properly handles the case where system time is before Unix epoch.
///
/// # Returns
///
/// Returns the duration in milliseconds, or an error if system time is before Unix epoch.
pub fn get_system_time_millis() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("System time is before Unix epoch (January 1, 1970)")
        .map(|duration| duration.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Validates that get_system_time_millis produces a value in the
    /// correct millisecond range, not nanoseconds or seconds.
    #[test]
    fn test_millis_timestamp_in_valid_range() {
        use drasi_core_types::models::validate_effective_from;

        let ts = get_system_time_millis().unwrap();
        assert!(
            validate_effective_from(ts).is_ok(),
            "HTTP source timestamp ({ts}) should be in millisecond range"
        );
    }
}
