// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use serde_json::Value;

use super::{InstanceId, Result};

pub use crate::configuration_change::Loss;

/// The settings of a kind: what a user writes under `config`.
///
/// `#[derive(Settings)]` writes it from a struct. Each field is one setting,
/// named in camel case. A setting with no default is required, unless its type
/// is written `Option<..>`. The marks of a field are in `#[setting(..)]`:
///
/// - `default = <value>`: the value when the user gives none;
/// - `keeps_data`: a new value needs a new object, which goes on with the data;
/// - `live`: the running object gets a new value through `settings_changed`, which
///   the component must write;
/// - `secret`: the value is never shown. The setting has the type
///   [`super::Secret`], or is a collection of them. The type decides: a setting of that
///   type is a secret without the mark too;
/// - `skip`: the field is no setting, and begins with its default value.
///
/// The type of a setting has `serde::Deserialize`, `schemars::JsonSchema` and
/// `PartialEq`. The type of a setting with a `default` also has `serde::Serialize`,
/// because the schema of the settings shows the default.
///
/// The user sees everything that is wrong with his settings at once, one fault for each
/// setting, with its place ([`super::Error::faults`]).
///
/// ```
/// # use drasi_contracts::contract::prelude::*;
/// #[derive(Settings)]
/// struct Webhook {
///     #[setting(keeps_data)]
///     url: String,
///     #[setting(default = 3, live)]
///     tries: u64,
///     #[setting(secret, keeps_data)]
///     token: Secret,
///     #[setting(skip)]
///     sent: u64,
/// }
/// ```
///
/// What cannot be true together does not compile. `live` keeps the data already:
///
/// ```compile_fail
/// # use drasi_contracts::contract::prelude::*;
/// #[derive(Settings)]
/// struct Webhook {
///     #[setting(live, keeps_data)]
///     tries: u64,
/// }
/// ```
///
/// A field with `skip` is no setting:
///
/// ```compile_fail
/// # use drasi_contracts::contract::prelude::*;
/// #[derive(Settings)]
/// struct Webhook {
///     #[setting(skip, keeps_data)]
///     sent: u64,
/// }
/// ```
///
/// The schema would show the default of a secret, which cannot be written:
///
/// ```compile_fail,E0277
/// # use drasi_contracts::contract::prelude::*;
/// #[derive(Settings)]
/// struct Webhook {
///     #[setting(secret, default = Secret::new("t0ken"))]
///     token: Secret,
/// }
/// ```
///
/// A `String` would show the secret:
///
/// ```compile_fail,E0277
/// # use drasi_contracts::contract::prelude::*;
/// #[derive(Settings)]
/// struct Webhook {
///     #[setting(secret)]
///     token: String,
/// }
/// ```
///
/// Settings are a struct with names:
///
/// ```compile_fail
/// # use drasi_contracts::contract::prelude::*;
/// #[derive(Settings)]
/// enum Webhook {
///     Url(String),
/// }
/// ```
pub trait Settings: Sized + Send + Sync + 'static {
    /// Whether a setting has the mark `live`. The derive sets it.
    #[doc(hidden)]
    const HAS_LIVE: bool = false;

    /// Reads the settings from JSON, with their defaults.
    ///
    /// # Errors
    ///
    /// Returns a permanent error that names the setting, for one that is
    /// missing, does not fit or does not exist. It never holds the value of a
    /// secret.
    fn from_json(json: &Value) -> Result<Self>;

    /// The JSON schema of the settings, with their marks.
    fn json_schema() -> Value;

    /// What the marks say about a change from these settings to `new`.
    fn marked_loss(&self, new: &Self) -> Loss;
}

/// A change of a component that is planned, for the component to judge. The
/// graph has it with the settings in JSON, and the component with its own type.
#[derive(Debug, Clone)]
pub struct Planned<'a, S> {
    /// The id of the instance that the component is in.
    pub instance_id: &'a InstanceId,
    /// The name of the component in the definition.
    pub name: &'a str,
    /// The settings now.
    pub old: &'a S,
    /// The settings after the change.
    pub new: &'a S,
    /// Whether the component gets other inputs.
    pub inputs_changed: bool,
    /// The ports whose transforms change.
    pub transforms_changed: Vec<String>,
}

impl<S: Settings> Planned<'_, S> {
    /// What the marks of the settings say. A change of the inputs or of the
    /// transforms loses the data.
    pub fn from_marks(&self) -> Loss {
        if self.inputs_changed || !self.transforms_changed.is_empty() {
            return Loss::Data;
        }
        self.old.marked_loss(self.new)
    }
}
