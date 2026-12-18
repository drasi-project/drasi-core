// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The test identity provider's configuration and its published schema.

use crate::TEST_USERNAME;
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::{ChangeClass, ConfigurationRefusal};
use drasi_plugin_sdk::ProviderErrorReason;
use serde_json::Value;

/// The form of credentials a provider returns (`credentials`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CredentialForm {
    UsernamePassword,
    Token,
    Certificate,
}

impl CredentialForm {
    pub(crate) const ALL: [Self; 3] = [Self::UsernamePassword, Self::Token, Self::Certificate];

    /// The setting's value, which is the credentials' kind name.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::UsernamePassword => "usernamePassword",
            Self::Token => "token",
            Self::Certificate => "certificate",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|form| form.as_str() == value)
    }
}

pub(crate) const FAILURE_REASONS: [ProviderErrorReason; 4] = [
    ProviderErrorReason::NotFound,
    ProviderErrorReason::Denied,
    ProviderErrorReason::Invalid,
    ProviderErrorReason::Unavailable,
];

/// The published configuration. The provider keeps no data, so a change of
/// any setting builds it again (`runtime`).
pub(crate) fn definition() -> Schema {
    Schema::new([
        Field::new(
            "credentials",
            ValueType::String,
            false,
            "The kind of credentials returned: usernamePassword (password test-pass), token \
             (token test-token) or certificate (a fixed test certificate and key).",
        )
        .default(Value::from(CredentialForm::UsernamePassword.as_str()))
        .allowed(CredentialForm::ALL.map(|form| Value::from(form.as_str())))
        .change(ChangeClass::Runtime),
        Field::new(
            "username",
            ValueType::String,
            false,
            "The username of the returned credentials.",
        )
        .default(Value::from(TEST_USERNAME))
        .change(ChangeClass::Runtime),
        Field::new(
            "failWith",
            ValueType::String,
            false,
            "Fail every request with this provider failure reason instead.",
        )
        .allowed(FAILURE_REASONS.map(|reason| Value::from(reason.as_str())))
        .change(ChangeClass::Runtime),
        Field::new(
            "echoProperties",
            ValueType::Boolean,
            false,
            "Return the request properties and the provider's call number as JSON in the \
             password or token, so tests can observe the context and refreshes.",
        )
        .default(Value::from(false))
        .change(ChangeClass::Runtime),
    ])
}

/// A provider's parsed configuration, with the published defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestIdentityProviderConfig {
    pub(crate) credentials: CredentialForm,
    pub(crate) username: String,
    pub(crate) fail_with: Option<ProviderErrorReason>,
    pub(crate) echo_properties: bool,
}

impl TestIdentityProviderConfig {
    /// Parses a configuration the published schema has accepted. A refusal
    /// names its setting and never quotes the value.
    pub(crate) fn parse(configuration: &Value) -> anyhow::Result<Self> {
        let text = |key: &str| match configuration.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_str()
                .map(Some)
                .ok_or_else(|| ConfigurationRefusal::at(key, "must be a string")),
        };
        let credentials = match text("credentials")? {
            None => CredentialForm::UsernamePassword,
            Some(value) => CredentialForm::parse(value).ok_or_else(|| {
                ConfigurationRefusal::at("credentials", "is not a supported credential kind")
            })?,
        };
        let fail_with = text("failWith")?
            .map(|value| {
                ProviderErrorReason::parse(value).ok_or_else(|| {
                    ConfigurationRefusal::at("failWith", "is not a provider failure reason")
                })
            })
            .transpose()?;
        let echo_properties = match configuration.get("echoProperties") {
            None => false,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| ConfigurationRefusal::at("echoProperties", "must be a boolean"))?,
        };
        Ok(Self {
            credentials,
            username: text("username")?.unwrap_or(TEST_USERNAME).to_owned(),
            fail_with,
            echo_properties,
        })
    }
}
