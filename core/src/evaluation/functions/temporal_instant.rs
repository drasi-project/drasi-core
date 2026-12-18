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

mod clock;
mod components;
mod date;
mod date_time;
mod local_date_time;
mod local_time;
mod parse;
#[cfg(test)]
mod tests;
mod time;
mod truncate;

use crate::evaluation::temporal_constants;
use crate::evaluation::variable_value::zoned_datetime::{parse_iana_timezone, ZonedDateTime};
use crate::evaluation::variable_value::zoned_time::ZonedTime;
use crate::evaluation::variable_value::VariableValue;
use async_trait::async_trait;
use drasi_query_ast::ast;

use crate::evaluation::functions::ScalarFunction;
use crate::evaluation::{ExpressionEvaluationContext, FunctionError, FunctionEvaluationError};
use chrono::{
    prelude::*, Datelike, Days, Duration, FixedOffset, LocalResult, NaiveDate, NaiveDateTime,
    NaiveTime, TimeZone, Timelike, Weekday,
};
use chrono_tz::Tz;
use log::error;
use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;

use components::*;
use parse::*;
use regex::Regex;

pub use clock::Clock;
pub use clock::ClockFunction;
pub use clock::ClockResult;
pub use date::Date;
pub use date_time::DateTime;
pub use local_date_time::LocalDateTime;
pub use local_time::LocalTime;
pub use time::Time;
pub use truncate::Truncate;
