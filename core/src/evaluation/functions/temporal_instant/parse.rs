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

//! Parsing of temporal strings and time zones.

use super::*;

pub(super) fn handle_iana_timezone(input: &str) -> Option<Tz> {
    let timezone_str = input.replace(' ', "_").replace(['[', ']'], "");
    if timezone_str == "Z" || timezone_str.contains('+') || timezone_str.contains('-') {
        return Some(Tz::UTC);
    }
    let tz: Tz = match timezone_str.parse() {
        Ok(tz) => tz,
        Err(_) => return None,
    };
    Some(tz)
}

pub(super) async fn parse_date_string(
    date_str: &str,
) -> Result<NaiveDate, FunctionEvaluationError> {
    let temp = date_str_formatter(date_str).await?;
    let input = temp.as_str();

    // YYYYMMDD
    if let Ok(date) = NaiveDate::parse_from_str(input, "%Y%m%d") {
        return Ok(date);
    }
    if let Some(_week_index) = input.find('W') {
        if let Ok(date) = NaiveDate::parse_from_str(input, "%YW%U%u") {
            return Ok(date);
        }

        return Err(FunctionEvaluationError::InvalidFormat {
            expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
        });
    }

    // YYYYDDD
    if input.len() == 7 {
        // Number of days since the day 1 of that year
        if let Ok(date) = NaiveDate::parse_from_str(input, "%Y%j") {
            return Ok(date);
        }
    }
    Err(FunctionEvaluationError::InvalidFormat {
        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
    })
}

pub(super) async fn date_str_formatter(input: &str) -> Result<String, FunctionEvaluationError> {
    // Removes dash
    let temp = input.replace('-', "");
    let date_str = temp.as_str();

    // NaiveDate parser does not support date in the format of YYYYMM
    // Changing this to YYYYMM01 (as suggested by Neo4j)
    if date_str.len() == 6 && !date_str.contains('Q') && !date_str.contains('W') {
        return Ok(format!("{date_str}01"));
    }

    // YYYYWwwD, YYYYWww
    if let Some(week_index) = date_str.find('W') {
        // Extract the two characters immediately after 'W'
        if let Some(week_digits) = date_str.get((week_index + 1)..(week_index + 3)) {
            // Attempt to parse the extracted characters as an i32 (week number)
            if let Ok(mut parsed_week_number) = week_digits.parse::<i32>() {
                // Subtract 1 from the week number
                parsed_week_number -= 1;
                if date_str.len() == 7 {
                    return Ok(format!(
                        "{}W{}{}1",
                        &date_str[..week_index],
                        parsed_week_number,
                        &date_str[week_index + 3..]
                    ));
                }
                // Create the modified string
                return Ok(format!(
                    "{}W{}{}",
                    &date_str[..week_index],
                    parsed_week_number,
                    &date_str[week_index + 3..]
                ));
            }
        }
    }

    if date_str.contains('Q') {
        // Attempt to parse as a quarter-based date
        let date = parse_quarter_date(input).await?;
        return Ok(date);
    }

    // YYYY
    if date_str.len() == 4 {
        let formatted_input = format!("{date_str}0101");
        return Ok(formatted_input);
    }

    Ok(date_str.to_string())
}

pub(super) async fn parse_quarter_date(date_str: &str) -> Result<String, FunctionEvaluationError> {
    let parts: Vec<&str> = date_str.split('-').collect();
    if parts.len() < 2 {
        return Err(FunctionEvaluationError::InvalidFormat {
            expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
        });
    }

    let year = match parts[0].parse::<i32>() {
        Ok(y) => y,
        Err(_) => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            })
        }
    };
    let quarter = match parts[1].chars().nth(1) {
        Some(q) if q.is_ascii_digit() => match q.to_digit(10) {
            Some(q) => q as i32,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                })
            }
        },
        Some(_) => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            });
        }
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            })
        }
    };

    if !(1..=4).contains(&quarter) {
        return Err(FunctionEvaluationError::InvalidFormat {
            expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
        });
    }

    let day_of_quarter = match parts[2].parse::<i32>() {
        Ok(d) => d,
        Err(_) => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            })
        }
    };

    if !(1..=92).contains(&day_of_quarter) {
        return Err(FunctionEvaluationError::InvalidFormat {
            expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
        });
    }

    let month = match quarter {
        1 => 1,
        2 => 4,
        3 => 7,
        4 => 10,
        // INVARIANT: the quarter is parsed from a single digit checked to be 1 to 4.
        #[allow(clippy::unreachable)]
        _ => unreachable!(),
    };

    let temp_date = match NaiveDate::from_ymd_opt(year, month, 1) {
        Some(date) => date,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            })
        }
    };

    let date = match temp_date.checked_add_days(Days::new(day_of_quarter as u64 - 1)) {
        Some(d) => d,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            })
        }
    };

    let date_format = date.to_string();
    Ok(date_format)
}

pub(super) async fn parse_local_time_input(
    input: &str,
) -> Result<chrono::NaiveTime, FunctionEvaluationError> {
    let mut input_string = input.to_string().replace(':', "");

    let contains_fractional_seconds = input_string.contains('.');
    if contains_fractional_seconds {
        let time = match NaiveTime::parse_from_str(&input_string, "%H%M%S%.f") {
            Ok(t) => t,
            Err(_) => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                })
            }
        };
        return Ok(time);
    }

    // HHMM case; Append 01 to the end
    if input_string.len() == 4 {
        input_string.push_str("00");
    } else if input_string.len() == 2 {
        input_string.push_str("0000");
    }
    let time = match NaiveTime::parse_from_str(&input_string, "%H%M%S") {
        Ok(t) => t,
        Err(_) => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
            })
        }
    };
    Ok(time)
}

pub(super) async fn parse_local_date_time_input(
    input: &str,
) -> Result<NaiveDateTime, FunctionEvaluationError> {
    let input_string = input.to_string().replace([':', '-'], "");

    let date_string = match input_string.split('T').next() {
        Some(date) => date,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR.to_string(),
            })
        }
    };

    let time_string = match input_string.split('T').next_back() {
        Some(time) => time,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR.to_string(),
            })
        }
    };

    let naive_date = parse_date_string(date_string).await?;

    let naive_time = parse_local_time_input(time_string).await?;

    Ok(NaiveDateTime::new(naive_date, naive_time))
}

pub(super) async fn parse_zoned_time_input(
    input: &str,
) -> Result<ZonedTime, FunctionEvaluationError> {
    let input_string = input.to_string().replace(':', "");
    let contains_frac = input.contains('.');
    let is_utc = input.contains('Z');

    let time_string = match input_string.split(['Z', '+', '-']).next() {
        Some(time) => time,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
            })
        }
    };

    let timezone = match extract_timezone(&input_string).await {
        Some(tz) => tz,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
            })
        }
    };

    if is_utc {
        let offset = *temporal_constants::UTC_FIXED_OFFSET;
        if contains_frac {
            let naive_time = match NaiveTime::parse_from_str(time_string, "%H%M%S%.f") {
                Ok(t) => t,
                Err(_) => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                    })
                }
            };
            return Ok(ZonedTime::new(naive_time, offset));
        }
        let naive_time = match NaiveTime::parse_from_str(time_string, "%H%M%S") {
            Ok(t) => t,
            Err(_) => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                })
            }
        };
        return Ok(ZonedTime::new(naive_time, offset));
    }

    let naive_time = parse_local_time_input(time_string).await?;

    let offset = match FixedOffset::from_str(timezone) {
        Ok(o) => o,
        Err(_) => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
            })
        }
    };

    if contains_frac {
        let naive_time = match NaiveTime::parse_from_str(time_string, "%H%M%S%.f") {
            Ok(t) => t,
            Err(_) => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                })
            }
        };
        let zoned_time = ZonedTime::new(naive_time, offset);
        return Ok(zoned_time);
    }

    let zoned_time = ZonedTime::new(naive_time, offset);
    Ok(zoned_time)
}

pub(super) async fn extract_timezone(input: &str) -> Option<&str> {
    let re = match Regex::new(r"(\d{2,6}(\.\d{1,9})?)(([+-].*)|Z|(\[.*?\])?)?") {
        Ok(re) => re,
        Err(_) => return None,
    };

    if let Some(captures) = re.captures(input) {
        captures.get(3).map(|m| m.as_str())
    } else {
        None
    }
}
