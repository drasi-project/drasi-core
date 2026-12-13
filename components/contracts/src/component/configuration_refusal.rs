// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A factory's refusal of a component's configuration, at the setting it
//! names.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A factory's refusal of a component's configuration by one of its own
/// rules that its schema cannot express. `field` is the refused setting's
/// path within the configuration, written as a definition writes it below
/// `config` (`startFrom`, `tables[0].name`); `None` refuses the
/// configuration as a whole.
///
/// A plugin returns it as an error (or a cause in an error's chain), and a
/// host finds it there with [`ConfigurationRefusal::of`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigurationRefusal {
    /// The refused setting, when the rule names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Why the configuration is refused.
    pub message: String,
}

impl ConfigurationRefusal {
    /// A refusal of the setting at `field`.
    pub fn at(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: Some(field.into()),
            message: message.into(),
        }
    }

    /// A refusal of the configuration as a whole.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            field: None,
            message: message.into(),
        }
    }

    /// `Ok` when `condition` holds, else a refusal of the setting at `field`.
    pub fn ensure(
        condition: bool,
        field: impl Into<String>,
        message: impl Into<String>,
    ) -> anyhow::Result<()> {
        if condition {
            Ok(())
        } else {
            Err(Self::at(field, message).into())
        }
    }

    /// The first refusal in `error`'s chain.
    pub fn of(error: &anyhow::Error) -> Option<&Self> {
        error.chain().find_map(|cause| cause.downcast_ref::<Self>())
    }

    /// The refusal `error` carries, else a refusal of the configuration as a
    /// whole with `error`'s message.
    pub fn from_error(error: &anyhow::Error) -> Self {
        Self::of(error)
            .cloned()
            .unwrap_or_else(|| Self::new(format!("{error:#}")))
    }
}

impl fmt::Display for ConfigurationRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{field}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ConfigurationRefusal {}

/// Names the setting an error refuses: `result.at_setting("startFrom")`
/// turns an error into a [`ConfigurationRefusal`] of that setting, with the
/// error's message, unless it already carries one.
pub trait RefusesSetting<T> {
    /// The result, with an error refusing the setting at `field`.
    fn at_setting(self, field: &str) -> anyhow::Result<T>;
    /// The result of checking the setting at `field`, whose own refusals
    /// name settings within it: a refusal of `path` becomes one of
    /// `field.path`, and any other error one of `field`.
    fn within(self, field: &str) -> anyhow::Result<T>;
}

impl<T, E: Into<anyhow::Error>> RefusesSetting<T> for Result<T, E> {
    fn at_setting(self, field: &str) -> anyhow::Result<T> {
        self.map_err(|error| {
            let error = error.into();
            if ConfigurationRefusal::of(&error).is_some() {
                error
            } else {
                ConfigurationRefusal::at(field, format!("{error:#}")).into()
            }
        })
    }

    fn within(self, field: &str) -> anyhow::Result<T> {
        self.map_err(|error| {
            let error = error.into();
            let refusal = match ConfigurationRefusal::of(&error) {
                Some(ConfigurationRefusal {
                    field: Some(inner),
                    message,
                }) => ConfigurationRefusal::at(
                    if inner.starts_with('[') {
                        format!("{field}{inner}")
                    } else {
                        format!("{field}.{inner}")
                    },
                    message.clone(),
                ),
                _ => ConfigurationRefusal::at(field, format!("{error:#}")),
            };
            refusal.into()
        })
    }
}
