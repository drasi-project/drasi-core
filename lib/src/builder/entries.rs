// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Components written in code as graph definition entries
//! ([`DrasiLibBuilder::with_source`](super::DrasiLibBuilder::with_source) and
//! the other role methods): the builder adds them to the definition it
//! compiles, so they are checked, stored and exported like written entries.

use std::collections::BTreeSet;

use crate::definition::{
    ComponentEntry, DefinitionError, GraphDefinition, InputEntry, RoleSection,
};

/// One component of a graph definition, written in code: what
/// [`with_source`](crate::DrasiLibBuilder::with_source),
/// [`with_continuous_model`](crate::DrasiLibBuilder::with_continuous_model)
/// and [`with_reaction`](crate::DrasiLibBuilder::with_reaction) take.
///
/// It is the definition's [`ComponentEntry`]; a complete entry converts into
/// it. `build` reports its problems, with those of the rest of the
/// definition: for example a kind no registered factory provides, a kind of
/// another role, settings the kind's schema refuses, or an input naming no
/// component.
///
/// ```
/// use drasi_lib::Entry;
/// use serde_json::json;
///
/// let reaction = Entry::kind("drasi.standard/log")
///     .input("hot-sensors")
///     .config(json!({"format": "compact"}));
/// # let _ = reaction;
/// ```
#[derive(Debug, Clone)]
pub struct Entry {
    entry: ComponentEntry,
    /// The first problem a setter found, reported by `build`.
    problem: Option<String>,
}

impl Entry {
    /// A component of the registered factory kind `kind` (for example a
    /// plugin's kind constant), or `application` for one the program
    /// constructs ([`with_application_component`]).
    ///
    /// [`with_application_component`]: crate::DrasiLibBuilder::with_application_component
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
    /// as `json!({...})` or the plugin's own configuration type. They are
    /// checked against the kind's published schema at `build`. A later call
    /// replaces them.
    pub fn config(mut self, config: impl serde::Serialize) -> Self {
        match serde_json::to_value(config) {
            Ok(serde_json::Value::Object(settings)) => self.entry.config = Some(settings),
            Ok(other) => self.note(format!(
                "`config` must be a map of settings, not {}",
                value_kind(&other)
            )),
            Err(error) => self.note(format!("`config` does not serialize: {error}")),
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
    /// `defaults.storage`, else `memory`.
    pub fn storage(mut self, store: impl Into<String>) -> Self {
        self.entry.storage = Some(store.into());
        self
    }

    /// Sets whether the component starts with the instance. Default: the
    /// definition's `defaults.autoStart`, else `true`.
    pub fn auto_start(mut self, auto_start: bool) -> Self {
        self.entry.auto_start = Some(auto_start);
        self
    }

    /// Keeps the first problem, which `build` reports.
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

fn value_kind(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "nothing",
        serde_json::Value::Bool(_) => "a boolean",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::String(_) => "a string",
        serde_json::Value::Array(_) => "a list",
        serde_json::Value::Object(_) => "a map",
    }
}

/// The components the builder's role methods added, in call order.
pub(super) type Added = Vec<(RoleSection, String, Entry)>;

/// Adds `added` to `definition`, or to an empty definition when there is
/// none. Names are unique across every section, so a name the definition or
/// an earlier call already has is refused.
pub(super) fn merge(
    definition: Option<GraphDefinition>,
    added: Added,
) -> Result<Option<GraphDefinition>, DefinitionError> {
    if added.is_empty() {
        return Ok(definition);
    }
    // `GraphDefinition::new`, not the default: the default's format version
    // is 0, which compiling refuses.
    let mut definition = match definition {
        Some(definition) => definition,
        None => GraphDefinition::new(),
    };
    let mut names = BTreeSet::new();
    for (section, name, entry) in added {
        let location = format!("{}.{name}", section.key());
        if let Some(problem) = entry.problem {
            return Err(DefinitionError::single(location, problem));
        }
        if !names.insert(name.clone()) {
            return Err(DefinitionError::single(
                location,
                format!("the builder adds `{name}` twice; component names are unique across all sections"),
            ));
        }
        if let Some(declared) = RoleSection::ALL
            .into_iter()
            .find(|declared| definition.section(*declared).contains_key(&name))
        {
            return Err(DefinitionError::single(
                location,
                format!(
                    "the graph definition already declares `{name}` in `{}`; component names are unique across all sections",
                    declared.key()
                ),
            ));
        }
        definition.section_mut(section).insert(name, entry.entry);
    }
    Ok(Some(definition))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn added(entries: impl IntoIterator<Item = (RoleSection, &'static str, Entry)>) -> Added {
        entries
            .into_iter()
            .map(|(section, name, entry)| (section, name.to_owned(), entry))
            .collect()
    }

    #[test]
    fn entries_without_a_definition_make_one_of_the_current_version() {
        let merged = merge(
            None,
            added([
                (RoleSection::Sources, "events", Entry::kind("application")),
                (
                    RoleSection::Reactions,
                    "log",
                    Entry::kind("drasi.standard/log")
                        .input("events")
                        .config(json!({"format": "compact"}))
                        .storage("memory")
                        .auto_start(false),
                ),
            ]),
        )
        .expect("merges")
        .expect("a definition");
        assert_eq!(merged.version, crate::definition::GRAPH_DEFINITION_VERSION);
        assert_eq!(merged.sources["events"].kind, "application");
        let log = &merged.reactions["log"];
        assert_eq!(log.inputs, vec![InputEntry::Name("events".into())]);
        assert_eq!(
            log.config.as_ref().map(|config| &config["format"]),
            Some(&json!("compact"))
        );
        assert_eq!(log.storage.as_deref(), Some("memory"));
        assert_eq!(log.auto_start, Some(false));
    }

    #[test]
    fn no_entries_leave_the_definition_as_it_is() {
        assert_eq!(merge(None, Vec::new()).expect("merges"), None);
    }

    #[test]
    fn entries_join_the_given_definition() {
        let mut definition = GraphDefinition::new();
        definition
            .sources
            .insert("events".into(), ComponentEntry::default());
        let merged = merge(
            Some(definition),
            added([(
                RoleSection::Reactions,
                "log",
                Entry::kind("drasi.standard/log"),
            )]),
        )
        .expect("merges")
        .expect("a definition");
        assert!(merged.sources.contains_key("events"));
        assert!(merged.reactions.contains_key("log"));
    }

    #[test]
    fn a_name_is_refused_when_the_definition_has_it_in_any_section() {
        let mut definition = GraphDefinition::new();
        definition
            .continuous_models
            .insert("shared".into(), ComponentEntry::default());
        let error = merge(
            Some(definition),
            added([(RoleSection::Sources, "shared", Entry::kind("application"))]),
        )
        .expect_err("a clash");
        let text = error.to_string();
        assert!(text.contains("sources.shared"), "{text}");
        assert!(text.contains("continuousModels"), "{text}");
    }

    #[test]
    fn a_name_added_twice_is_refused() {
        let error = merge(
            None,
            added([
                (RoleSection::Sources, "events", Entry::kind("application")),
                (RoleSection::Reactions, "events", Entry::kind("application")),
            ]),
        )
        .expect_err("a clash");
        let text = error.to_string();
        assert!(text.contains("reactions.events"), "{text}");
        assert!(text.contains("twice"), "{text}");
    }

    #[test]
    fn settings_that_are_not_a_map_are_refused_at_their_entry() {
        let error = merge(
            None,
            added([(
                RoleSection::Sources,
                "events",
                Entry::kind("drasi.network/http-source").config(json!([9000])),
            )]),
        )
        .expect_err("not a map");
        let text = error.to_string();
        assert!(text.contains("sources.events"), "{text}");
        assert!(text.contains("not a list"), "{text}");
    }

    #[test]
    fn a_later_config_replaces_an_earlier_one() {
        let merged = merge(
            None,
            added([(
                RoleSection::Sources,
                "events",
                Entry::kind("k")
                    .config(json!({"a": 1}))
                    .config(json!({"b": 2})),
            )]),
        )
        .expect("merges")
        .expect("a definition");
        let config = merged.sources["events"].config.clone().expect("settings");
        assert!(!config.contains_key("a"));
        assert_eq!(config["b"], json!(2));
    }
}
