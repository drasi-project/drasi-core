// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{borrow::Cow, cell::Cell, fmt, sync::Arc};

use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{
    de::{Error as _, IgnoredAny},
    Deserialize, Deserializer,
};

/// What a component reads in `ports` in the place of a secret.
const STAND_IN: &str = "(a secret, which is not read here)";

thread_local! {
    /// Whether the settings that this thread reads get stand-ins.
    static STAND_INS: Cell<bool> = const { Cell::new(false) };
}

/// Runs `read` so that each [`Secret`] in it becomes a stand-in.
pub(super) fn with_stand_ins<T>(read: impl FnOnce() -> T) -> T {
    /// Puts back what was there, after a panic too.
    struct Before(bool);
    impl Drop for Before {
        fn drop(&mut self) {
            STAND_INS.set(self.0);
        }
    }
    let _before = Before(STAND_INS.replace(true));
    read()
}

/// The value of a secret setting: a text that no log, error or schema shows. It
/// cannot be written back to JSON.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Arc<str>);

impl Secret {
    /// The secret with this text.
    pub fn new(text: impl Into<Arc<str>>) -> Self {
        Self(text.into())
    }

    /// The text, to give to the system that wants it.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if STAND_INS.get() {
            IgnoredAny::deserialize(deserializer)?;
            return Ok(Self::new(STAND_IN));
        }
        // The error of the text would show the value.
        let text = String::deserialize(deserializer);
        text.map(Self::new)
            .map_err(|_| D::Error::custom("a secret is a text; its value is not shown"))
    }
}

impl JsonSchema for Secret {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Secret".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "writeOnly": true })
    }
}
