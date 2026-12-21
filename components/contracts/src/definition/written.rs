// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Component entries written in code, for DrasiLib's builder
//! (`with_source`, `with_continuous_model`, `with_reaction`).

use serde::Serialize;
use serde_json::Value;

use super::{ComponentEntry, InputEntry};

/// One component of a graph definition, written in code: its kind, settings
/// and inputs. A plugin's settings struct, generated from its schema (the
/// plugin SDK's `settings` module), converts into it with the kind and the
/// settings filled in.
///
/// It is the definition's [`ComponentEntry`]; a complete entry converts into
/// it. DrasiLib's `build` reports its problems, with those of the rest of
/// the definition: for example a kind no registered factory provides, a kind
/// of another role, settings the kind's schema refuses, or an input naming
/// no component.
///
/// ```
/// use drasi_contracts::definition::Entry;
/// use serde_json::json;
///
/// let reaction = Entry::kind("drasi.reaction/log")
///     .input("hot-sensors")
///     .setting("format", "compact");
/// let source = Entry::kind("drasi.source/http").config(json!({"port": 9000}));
/// # let _ = (reaction, source);
/// ```
#[derive(Debug, Clone)]
#[must_use]
pub struct Entry {
    entry: ComponentEntry,
    /// The first problem a setter found, reported when DrasiLib builds.
    problem: Option<String>,
}

impl Entry {
    /// A component of the registered factory kind `kind` (for example a
    /// plugin's kind constant), or `application` for one the program
    /// constructs.
    pub fn kind(kind: impl Into<String>) -> Self {
        Self {
            entry: ComponentEntry {
                kind: kind.into(),
                ..ComponentEntry::default()
            },
            problem: None,
        }
    }

    /// Sets the factory's implementation version, needed only when more
    /// than one version of the kind is registered.
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.entry.version = Some(version.into());
        self
    }

    /// Sets the plugin's settings: any value that serializes to a map, such
    /// as `json!({...})`. They are checked against the kind's published
    /// schema when DrasiLib builds. A later call replaces them.
    pub fn config(mut self, config: impl Serialize) -> Self {
        match serde_json::to_value(config) {
            Ok(Value::Object(settings)) => self.entry.config = Some(settings),
            Ok(other) => self.note(format!(
                "`config` must be a map of settings, not {}",
                value_kind(&other)
            )),
            Err(error) => self.note(format!("`config` does not serialize: {error}")),
        }
        self
    }

    /// Sets the setting `key`, as the kind's schema spells it, keeping the
    /// other settings: any value that serializes, or a reference such as
    /// `${param:port}` or `${secret:token}`. A later value replaces an
    /// earlier one.
    pub fn setting(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        let key = key.into();
        match serde_json::to_value(value) {
            Ok(value) => {
                self.entry
                    .config
                    .get_or_insert_with(Default::default)
                    .insert(key, value);
            }
            Err(error) => self.note(format!("setting `{key}` does not serialize: {error}")),
        }
        self
    }

    /// Adds an input: a producer's name, or `name.port`. Inputs are read in
    /// the order they are added.
    pub fn input(mut self, producer: impl Into<String>) -> Self {
        self.entry.inputs.push(InputEntry::Name(producer.into()));
        self
    }

    /// Sets the store for the component's state. Default: the definition's
    /// `defaults.stateStore`, else `memory`.
    pub fn state_store(mut self, store: impl Into<String>) -> Self {
        self.entry.state_store = Some(store.into());
        self
    }

    /// Sets whether the component starts with the instance. Default: the
    /// definition's `defaults.autoStart`, else `true`.
    pub fn auto_start(mut self, auto_start: bool) -> Self {
        self.entry.auto_start = Some(auto_start);
        self
    }

    /// Edits the entry's fields directly, for what has no setter here (a
    /// bootstrap provider, an input written as a map, the component's `id`).
    pub fn edit(mut self, edit: impl FnOnce(&mut ComponentEntry)) -> Self {
        edit(&mut self.entry);
        self
    }

    /// Returns the entry, or the first problem found while it was written,
    /// such as a setting that does not serialize. DrasiLib's builder reports
    /// the problem at the entry's location when it builds.
    ///
    /// # Errors
    ///
    /// Returns the problem as text.
    pub fn into_component_entry(self) -> Result<ComponentEntry, String> {
        match self.problem {
            Some(problem) => Err(problem),
            None => Ok(self.entry),
        }
    }

    /// Keeps the first problem.
    fn note(&mut self, problem: String) {
        self.problem.get_or_insert(problem);
    }
}

impl From<ComponentEntry> for Entry {
    fn from(entry: ComponentEntry) -> Self {
        Self {
            entry,
            problem: None,
        }
    }
}

fn value_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "nothing",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "a map",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn an_entry_carries_what_its_methods_set() {
        let entry = Entry::kind("drasi.reaction/log")
            .version("2")
            .input("orders")
            .input("east.out")
            .config(json!({"format": "compact"}))
            .setting("level", "debug")
            .state_store("durable")
            .auto_start(false)
            .into_component_entry()
            .expect("an entry");
        assert_eq!(entry.kind, "drasi.reaction/log");
        assert_eq!(entry.version.as_deref(), Some("2"));
        assert_eq!(
            entry.inputs,
            vec![
                InputEntry::Name("orders".into()),
                InputEntry::Name("east.out".into())
            ]
        );
        assert_eq!(
            Value::Object(entry.config.expect("settings")),
            json!({"format": "compact", "level": "debug"})
        );
        assert_eq!(entry.state_store.as_deref(), Some("durable"));
        assert_eq!(entry.auto_start, Some(false));
    }

    #[test]
    fn a_later_config_replaces_the_settings_and_a_later_setting_one_of_them() {
        let entry = Entry::kind("k")
            .setting("a", 1)
            .config(json!({"b": 2, "c": 3}))
            .setting("c", "${param:c}")
            .into_component_entry()
            .expect("an entry");
        assert_eq!(
            Value::Object(entry.config.expect("settings")),
            json!({"b": 2, "c": "${param:c}"})
        );
    }

    #[test]
    fn settings_that_are_not_a_map_are_the_entry_problem() {
        let problem = Entry::kind("k")
            .config(json!([9000]))
            .into_component_entry()
            .expect_err("not a map");
        assert!(problem.contains("not a list"), "{problem}");
    }

    #[test]
    fn a_setting_that_does_not_serialize_is_the_entry_problem() {
        // JSON maps need text keys.
        let problem = Entry::kind("k")
            .setting("routes", BTreeMap::from([((1, 2), "x")]))
            .into_component_entry()
            .expect_err("a problem");
        assert!(problem.contains("`routes`"), "{problem}");
    }
}
