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

use std::sync::LazyLock;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

/// The Unix epoch date, 1970-01-01.
pub static EPOCH_NAIVE_DATE: LazyLock<NaiveDate> =
    LazyLock::new(|| const { NaiveDate::from_ymd_opt(1970, 1, 1).expect("1970-01-01 is a date") });
/// Midnight, 00:00:00.
pub static MIDNIGHT_NAIVE_TIME: LazyLock<NaiveTime> =
    LazyLock::new(|| const { NaiveTime::from_hms_opt(0, 0, 0).expect("00:00:00 is a time") });
/// Midnight at the Unix epoch, 1970-01-01T00:00:00.
pub static EPOCH_MIDNIGHT_NAIVE_DATETIME: LazyLock<NaiveDateTime> =
    LazyLock::new(|| NaiveDateTime::new(*EPOCH_NAIVE_DATE, *MIDNIGHT_NAIVE_TIME));
/// The UTC offset, zero seconds.
pub static UTC_FIXED_OFFSET: LazyLock<chrono::FixedOffset> =
    LazyLock::new(|| const { chrono::FixedOffset::east_opt(0).expect("UTC is an offset") });

/// The expected-format hint for a `localdatetime` that cannot be parsed.
pub const INVALID_LOCAL_DATETIME_FORMAT_ERROR: &str = "A valid string representation of a local datetime or a map of local datetime components.\n\
                                Examples include: localdatetime('2015-07-21T21:40:32.142'), localdatetime('2015202T21'), localdatetime({year: 1984, week: 10, dayOfWeek: 3,hour: 12, minute: 31, second: 14, millisecond: 645})";

/// The expected-format hint for a `time` that cannot be parsed.
pub const INVALID_ZONED_TIME_FORMAT_ERROR: &str = "A valid string representation of a zoned time or a map of zoned time components. \n\
                                Examples include: time('214032.142Z'), time('21:40:32+01:00'), time('214032-0100'), time({hour: 12, minute: 31, second: 14, microsecond: 645876, timezone: '+01:00'})";

/// The expected-format hint for a `datetime` that cannot be parsed.
pub const INVALID_ZONED_DATETIME_FORMAT_ERROR: &str = "A valid string representation of an RFC 3339 datetime or a map of zoned datetime components.\n\
                                Examples include: datetime('20150721T21:40-01:30'), datetime('2015-07-21T21:40:32.142+01:00'), datetime({year: 1984, ordinalDay: 202, hour: 12, minute: 31, second: 14, timezone: '+01:00'})";

/// The expected-format hint for a `localtime` that cannot be parsed.
pub const INVALID_LOCAL_TIME_FORMAT_ERROR: &str = "A valid string representation of a local time or a map of local time components.\n\
                                Examples include: localtime('21:40:32.142'), localtime('214032.142'), localtime({hour: 12, minute: 31, second: 14, nanosecond: 789, millisecond: 123, microsecond: 456})";

/// The expected-format hint for a `duration` that cannot be parsed.
pub const INVALID_DURATION_FORMAT_ERROR: &str = "A valid string representation of a duration or a map of duration components \n\
                        Examples include: duration({days: 14, hours:16, minutes: 12}), duration({minutes: 1.5, seconds: 1, nanoseconds: 123456789}), duration('P14DT16H12M'), duration('PT0.75M'),";

/// The expected-format hint for a `date` that cannot be parsed.
pub const INVALID_DATE_FORMAT_ERROR: &str = "A valid string representation of a date or a map of date components.\n\
                        Examples include: date('2015-07-21'), date('2015202'), date({year: 1984, week: 10, dayOfWeek: 3})";
