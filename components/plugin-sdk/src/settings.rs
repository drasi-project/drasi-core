// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Settings structs: each kind's settings as a Rust struct, generated from
//! the configuration schema the plugin already publishes, for DrasiLib's
//! builder (`with_source`, `with_continuous_model`, `with_reaction`).
//!
//! A program then writes a component as a struct literal and the compiler
//! checks its field names and types:
//!
//! ```ignore
//! DrasiLib::builder()
//!     .with_plugins(&plugins)
//!     .with_source("numbers", CounterSource { count: 10, ..Default::default() })
//!     .with_reaction("printer", LogReaction::default().input("numbers"))
//! ```
//!
//! # What a plugin does
//!
//! Nothing is written by hand. The plugin keeps a generated file, usually
//! `src/settings.rs` (`pub mod settings;`, created empty), and one test
//! that keeps it current:
//!
//! ```ignore
//! #[test]
//! fn the_settings_structs_are_current() -> anyhow::Result<()> {
//!     drasi_plugin_sdk::settings::check(
//!         &plugin()?,
//!         concat!(env!("CARGO_MANIFEST_DIR"), "/src/settings.rs"),
//!     )
//! }
//! ```
//!
//! [`check`] rewrites the file when a schema changed and fails once, so the
//! change is seen and committed.
//!
//! # What is generated
//!
//! One struct for each source, continuous model and reaction kind, named
//! after the kind's name and role (`drasi.source/counter` is `CounterSource`,
//! `drasi.reaction/log` is `LogReaction` and `drasi.continuous-model/query`
//! is `ContinuousQuery`), with one public field for each setting an author
//! writes (a derived setting has none):
//!
//! - A setting with a default has that default, and a struct without
//!   required settings implements `Default`. A struct with required
//!   settings has `new`, which takes them.
//! - A setting without a default is an `Option`.
//! - A setting with a list of allowed values is an enum, an object with
//!   declared members a struct, and a list or map a `Vec` or `BTreeMap`.
//! - A field left at its default is not written to the entry, so the
//!   plugin's own default applies.
//!
//! The struct writes its kind and the kind's version to its entry, so with
//! several versions of a kind registered each struct selects its own.
//! `entry()` gives the [`Entry`](drasi_contracts::definition::Entry), for
//! what a struct has no field for: a reference such as `${param:port}` in a
//! setting that is not text (`setting(key, value)`), the component's store,
//! or whether it starts.

use std::path::Path;

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

mod generate;
#[cfg(test)]
mod tests;

/// The serialization traits the generated code names.
#[doc(hidden)]
pub use serde;
/// A setting the schema gives no structure, as any JSON value (`json!`).
pub use serde_json::Value;

/// Returns the Rust source of the settings structs of `plugin`'s source,
/// continuous model and reaction kinds, not yet formatted. [`check`] keeps
/// a file of it current.
///
/// # Errors
///
/// Returns an error when two settings of one kind, or two types, would get
/// the same Rust name.
pub fn generate(plugin: &crate::PluginDefinition) -> anyhow::Result<String> {
    let metadata = plugin.metadata();
    let none = crate::config::PublishedDetails::default();
    let kinds: Vec<_> = metadata
        .factories
        .iter()
        .map(|factory| generate::Kind {
            name: &factory.implementation.name,
            version: &factory.implementation.version,
            role: factory.role,
            schema: &factory.configuration,
            details: plugin
                .configurations
                .factories
                .iter()
                .find(|details| details.implementation == factory.implementation)
                .map_or(&none, |details| &details.details),
        })
        .collect();
    generate::source(&kinds)
}

/// Keeps the generated settings file at `path` current with `plugin`'s
/// schemas; a plugin calls it from one test.
///
/// A current file is left alone. Otherwise the file is written, formatted
/// with `rustfmt`, and an error says so: run the tests again and commit the
/// file. Comment lines above the generated part, such as a license header,
/// are kept.
///
/// # Errors
///
/// Returns an error when the file was rewritten, when it is not a generated
/// settings file, or when it cannot be generated, formatted, read or
/// written.
pub fn check(plugin: &crate::PluginDefinition, path: impl AsRef<Path>) -> anyhow::Result<()> {
    generate::keep_current(&generate(plugin)?, path.as_ref())
}

/// Writes a settings struct's fields as a map. The generated `Serialize`
/// implementations call it.
pub struct Writer<M> {
    map: M,
}

impl<M: SerializeMap> Writer<M> {
    /// Starts the map.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error.
    pub fn new<S>(serializer: S) -> Result<Self, S::Error>
    where
        S: Serializer<SerializeMap = M, Ok = M::Ok, Error = M::Error>,
    {
        Ok(Self {
            map: serializer.serialize_map(None)?,
        })
    }

    /// Writes a setting.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error.
    pub fn required<T: Serialize + ?Sized>(
        &mut self,
        key: &str,
        value: &T,
    ) -> Result<(), M::Error> {
        self.map.serialize_entry(key, value)
    }

    /// Writes a setting that has a value.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error.
    pub fn optional<T: Serialize>(&mut self, key: &str, value: &Option<T>) -> Result<(), M::Error> {
        match value {
            Some(value) => self.map.serialize_entry(key, value),
            None => Ok(()),
        }
    }

    /// Writes a setting unless it has its default value.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error.
    pub fn unless<T, D>(&mut self, key: &str, value: &T, default: &D) -> Result<(), M::Error>
    where
        T: Serialize + PartialEq<D> + ?Sized,
        D: ?Sized,
    {
        if value == default {
            Ok(())
        } else {
            self.map.serialize_entry(key, value)
        }
    }

    /// Ends the map.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error.
    pub fn end(self) -> Result<M::Ok, M::Error> {
        self.map.end()
    }
}
