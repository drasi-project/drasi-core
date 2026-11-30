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

//! Shared serde DTOs for MySQL plugin configuration.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// SSL mode of the MySQL replication connection (`MySqlTlsMode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SslModeDto {
    Disabled,
    #[default]
    IfAvailable,
    Require,
    RequireVerifyCa,
    RequireVerifyFull,
}

impl FromStr for SslModeDto {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "disabled" => Ok(SslModeDto::Disabled),
            "if_available" | "ifavailable" => Ok(SslModeDto::IfAvailable),
            "require" => Ok(SslModeDto::Require),
            "require_verify_ca" | "requireverifyca" => Ok(SslModeDto::RequireVerifyCa),
            "require_verify_full" | "requireverifyfull" => Ok(SslModeDto::RequireVerifyFull),
            _ => Err(format!("Invalid SSL mode: {s}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_str_parses_canonical_and_alias_forms() {
        assert_eq!("disabled".parse(), Ok(SslModeDto::Disabled));
        assert_eq!("if_available".parse(), Ok(SslModeDto::IfAvailable));
        assert_eq!("ifavailable".parse(), Ok(SslModeDto::IfAvailable));
        assert_eq!("require".parse(), Ok(SslModeDto::Require));
        assert_eq!("require_verify_ca".parse(), Ok(SslModeDto::RequireVerifyCa));
        assert_eq!("requireverifyca".parse(), Ok(SslModeDto::RequireVerifyCa));
        assert_eq!(
            "require_verify_full".parse(),
            Ok(SslModeDto::RequireVerifyFull)
        );
        assert_eq!(
            "requireverifyfull".parse(),
            Ok(SslModeDto::RequireVerifyFull)
        );
    }

    #[test]
    fn from_str_is_case_insensitive() {
        assert_eq!("IfAvailable".parse(), Ok(SslModeDto::IfAvailable));
        assert_eq!("REQUIRE".parse(), Ok(SslModeDto::Require));
    }

    #[test]
    fn from_str_rejects_unknown_values() {
        assert!("bogus".parse::<SslModeDto>().is_err());
        assert!("".parse::<SslModeDto>().is_err());
    }
}
