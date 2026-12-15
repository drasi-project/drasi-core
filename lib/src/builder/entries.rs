// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Components written in code as graph definition entries
//! ([`DrasiLibBuilder::with_source`](super::DrasiLibBuilder::with_source) and
//! the other role methods): the builder adds them to the definition it
//! compiles, so they are checked, stored and exported like written entries.

use std::collections::BTreeSet;

use crate::definition::{ComponentEntry, DefinitionError, GraphDefinition, RoleSection};

/// The components the builder's role methods added, in call order: each
/// entry, or the problem found while it was written.
pub(super) type Added = Vec<(RoleSection, String, Result<ComponentEntry, String>)>;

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
        let entry = entry.map_err(|problem| DefinitionError::single(location.clone(), problem))?;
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
        definition.section_mut(section).insert(name, entry);
    }
    Ok(Some(definition))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::{Entry, InputEntry};
    use serde_json::json;

    fn added(entries: impl IntoIterator<Item = (RoleSection, &'static str, Entry)>) -> Added {
        entries
            .into_iter()
            .map(|(section, name, entry)| (section, name.to_owned(), entry.into_component_entry()))
            .collect()
    }

    #[test]
    fn entries_without_a_definition_make_one_of_the_current_version() {
        let merged = merge(
            None,
            added([
                (
                    RoleSection::Sources,
                    "events",
                    Entry::kind("drasi.source/application"),
                ),
                (
                    RoleSection::Reactions,
                    "log",
                    Entry::kind("drasi.reaction/log")
                        .input("events")
                        .config(json!({"format": "compact"}))
                        .state_store("memory")
                        .auto_start(false),
                ),
            ]),
        )
        .expect("merges")
        .expect("a definition");
        assert_eq!(merged.version, crate::definition::GRAPH_DEFINITION_VERSION);
        assert_eq!(merged.sources["events"].kind, "drasi.source/application");
        let log = &merged.reactions["log"];
        assert_eq!(log.inputs, vec![InputEntry::Name("events".into())]);
        assert_eq!(
            log.config.as_ref().map(|config| &config["format"]),
            Some(&json!("compact"))
        );
        assert_eq!(log.state_store.as_deref(), Some("memory"));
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
                Entry::kind("drasi.reaction/log"),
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
            added([(
                RoleSection::Sources,
                "shared",
                Entry::kind("drasi.source/application"),
            )]),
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
                (
                    RoleSection::Sources,
                    "events",
                    Entry::kind("drasi.source/application"),
                ),
                (
                    RoleSection::Reactions,
                    "events",
                    Entry::kind("drasi.reaction/application"),
                ),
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
                Entry::kind("drasi.source/http").config(json!([9000])),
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
