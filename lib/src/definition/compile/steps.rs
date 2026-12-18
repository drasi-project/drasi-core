// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Step entries (4.5): a setting marked `x-drasi-nested: steps` holds steps
//! that run as one component with one commit.
//!
//! Each step's kind resolves among the registered factories and must take
//! part in a transaction ([`g::ComponentFactory::transactional_step`]). The
//! step's `config` becomes stored values against that factory's schema, and
//! the factory describes the step from it with the derived settings a step
//! takes as a component: its own ID as `componentId`, the instance and
//! graph IDs, and the step's own stream as `stream`. A step has no inputs,
//! store, bootstrap or publication of its own, so it is given none of
//! those. The description gives the step's ports: one input and one output,
//! each taking what the step before gives. The stored step keeps its name,
//! ID, kind, stored settings and the record schemas of its two ports.
//!
//! A step keeps its ID while its name stays in the list: an authored `id`,
//! else the ID of the current step of that name, else a fresh ID, as for a
//! new component (7.2).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde_json::Value;

use super::super::{error::Location, DefinitionIssue, DerivedSetting, StepEntry};
use super::settings::{json_type, setting_location};
use super::{derived_setting, values, Compiler};
use crate::graph::{self as g, ConfigurationValue};
use crate::management::references::escape;

/// The stream a step's output is given inside its transaction.
fn step_stream(id: &g::ComponentId) -> String {
    format!("transaction-step/{id}/out")
}

impl Compiler<'_, '_> {
    /// The stored steps of the setting written at `location`, whose JSON
    /// pointer in the component's settings is `pointer`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn steps(
        &self,
        index: usize,
        field: &str,
        value: &Value,
        location: &Location,
        pointer: &str,
        scope: &values::Scope<'_>,
        issues: &mut Vec<DefinitionIssue>,
    ) -> ConfigurationValue {
        let unchanged = || ConfigurationValue::Literal(value.clone());
        let Some(owner) = self.members[index].id.clone() else {
            return unchanged();
        };
        let entries: Vec<StepEntry> = match serde_json::from_value(value.clone()) {
            Ok(entries) => entries,
            Err(error) => {
                issues.push(DefinitionIssue::new(
                    location.as_str(),
                    format!(
                        "a list of steps, each with a `name` and a `kind` and optionally a `version`, an `id` and a `config`: {error}"
                    ),
                ));
                return unchanged();
            }
        };
        if entries.is_empty() {
            issues.push(DefinitionIssue::new(
                location.as_str(),
                "a transaction runs at least one step",
            ));
            return unchanged();
        }
        let current = self.current_steps(&owner, field);
        let mut names: BTreeMap<&str, usize> = BTreeMap::new();
        let mut ids = BTreeSet::new();
        let mut stored = Vec::new();
        let mut previous: Option<(&str, g::SchemaDescriptor)> = None;
        for (position, entry) in entries.iter().enumerate() {
            let at = location.index(position);
            if entry.name.trim().is_empty() {
                issues.push(DefinitionIssue::new(
                    at.key("name").as_str(),
                    "a step's name is not empty",
                ));
                continue;
            }
            if let Some(first) = names.insert(entry.name.as_str(), position) {
                issues.push(DefinitionIssue::new(
                    at.key("name").as_str(),
                    format!(
                        "steps[{first}] is also named `{}`; step names are unique in the list",
                        entry.name
                    ),
                ));
                continue;
            }
            let factory = match self.find_kind(&at, &entry.kind, entry.version.as_deref()) {
                Ok(factory) => factory,
                Err(issue) => {
                    issues.push(issue);
                    continue;
                }
            };
            if !factory.transactional_step()
                || factory.descriptor().role != g::ComponentRole::ContinuousModel
            {
                issues.push(DefinitionIssue::new(
                    at.key("kind").as_str(),
                    format!(
                        "step `{}`: kind `{}` cannot take part in a transaction; a step is the built-in `drasi.continuous-model/transactional-middleware` or a plugin continuous model whose factory declares it transactional",
                        entry.name, entry.kind
                    ),
                ));
                continue;
            }
            let id = match entry
                .id
                .clone()
                .or_else(|| current.get(entry.name.as_str()).cloned())
            {
                Some(id) => id,
                // A new step gets a fresh ID, as a new component does, so a
                // step removed and added again does not get its old data back;
                // with predictable IDs, one derived from its component's ID,
                // which changes with the component's state fingerprint (7.2).
                // Both descriptions of the component use the same one.
                None => self
                    .new_step_ids
                    .borrow_mut()
                    .entry((index, entry.name.clone()))
                    .or_insert_with(|| {
                        if self.predictable() {
                            g::ComponentId::predictable([
                                ("owner", owner.as_str()),
                                ("step", entry.name.as_str()),
                            ])
                        } else {
                            g::ComponentId::generate()
                        }
                    })
                    .clone(),
            };
            self.step_ids
                .borrow_mut()
                .entry(index)
                .or_default()
                .insert(id.clone());
            if entry.id.is_some() {
                self.authored_step_ids
                    .borrow_mut()
                    .entry(index)
                    .or_default()
                    .insert(id.clone());
            }
            if !ids.insert(id.clone()) {
                issues.push(DefinitionIssue::new(
                    at.key("id").as_str(),
                    format!("two steps have the ID {id}"),
                ));
                continue;
            }
            let config_location = at.key("config");
            let Some(configuration) = self.step_settings(
                factory.as_ref(),
                entry,
                &id,
                &config_location,
                &format!("{pointer}/{position}/configuration"),
                scope,
                issues,
            ) else {
                continue;
            };
            let specification = match factory
                .specification_from_config(id.clone(), values::collapse_object(configuration))
            {
                Ok(specification) => specification,
                Err(error) => {
                    let message = format!(
                        "{chain_error}",
                        chain_error = drasi_contracts::ErrorChain(&error)
                    );
                    let authored = entry.config.clone().unwrap_or_default();
                    issues.push(DefinitionIssue::new(
                        setting_location(&config_location, &authored, &message).as_str(),
                        format!("step `{}`: {message}", entry.name),
                    ));
                    continue;
                }
            };
            let port = |direction| {
                let ports: Vec<_> = specification
                    .descriptor
                    .ports()
                    .iter()
                    .filter(|port| port.direction() == direction)
                    .collect();
                match ports.as_slice() {
                    [port] if port.kind().is_data() => Some(port.schema().clone()),
                    _ => None,
                }
            };
            let (Some(input), Some(output)) = (
                port(g::PortDirection::Input),
                port(g::PortDirection::Output),
            ) else {
                issues.push(DefinitionIssue::new(
                    at.key("kind").as_str(),
                    format!(
                        "step `{}`: a step takes one input and gives one output, and kind `{}` described other ports",
                        entry.name, entry.kind
                    ),
                ));
                continue;
            };
            if let Some((before, given)) = &previous {
                if let Err(error) = drasi_contracts::data::validate_schema(given, &input) {
                    issues.push(DefinitionIssue::new(
                        at.as_str(),
                        format!(
                            "step `{}` does not take what step `{before}` gives: {error}",
                            entry.name
                        ),
                    ));
                }
            }
            previous = Some((entry.name.as_str(), output.clone()));
            stored.push(stored_step(entry, &id, specification, input, output));
        }
        match stored
            .iter()
            .map(ConfigurationValue::literal)
            .collect::<Option<Vec<_>>>()
        {
            Some(items) => ConfigurationValue::Literal(Value::Array(items)),
            None => ConfigurationValue::Array(stored),
        }
    }

    /// The IDs of the current steps of `owner` in its setting `field`, by
    /// name.
    fn current_steps(
        &self,
        owner: &g::ComponentId,
        field: &str,
    ) -> BTreeMap<String, g::ComponentId> {
        let Some(current) = self.context.current else {
            return BTreeMap::new();
        };
        let Some(g::ComponentConstruction::Factory(specification)) = current
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == owner)
            .map(|component| &component.construction)
        else {
            return BTreeMap::new();
        };
        let items = match specification.configuration.get(field) {
            Some(ConfigurationValue::Literal(Value::Array(items))) => items
                .iter()
                .cloned()
                .map(ConfigurationValue::Literal)
                .collect::<Vec<_>>(),
            Some(ConfigurationValue::Array(items)) => items.clone(),
            _ => return BTreeMap::new(),
        };
        let text = |item: &ConfigurationValue, key: &str| match item {
            ConfigurationValue::Literal(Value::Object(members)) => {
                members.get(key).and_then(Value::as_str).map(str::to_owned)
            }
            ConfigurationValue::Object(members) => members
                .get(key)
                .and_then(ConfigurationValue::literal)
                .and_then(|value| value.as_str().map(str::to_owned)),
            _ => None,
        };
        items
            .iter()
            .filter_map(|item| {
                let name = text(item, "name")?;
                let id = g::ComponentId::try_new(text(item, "id")?).ok()?;
                Some((name, id))
            })
            .collect()
    }

    /// A step's `config` as stored values against its kind's schema, with
    /// the derived settings a step takes; `None` after reporting a problem.
    #[allow(clippy::too_many_arguments)]
    fn step_settings(
        &self,
        factory: &dyn g::ComponentFactory,
        entry: &StepEntry,
        id: &g::ComponentId,
        location: &Location,
        pointer: &str,
        scope: &values::Scope<'_>,
        issues: &mut Vec<DefinitionIssue>,
    ) -> Option<BTreeMap<Arc<str>, ConfigurationValue>> {
        let schema = &factory.descriptor().configuration;
        let derived: BTreeMap<&str, DerivedSetting> = schema
            .fields
            .iter()
            .filter_map(|(name, field)| Some((name.as_ref(), derived_setting(field)?)))
            .collect();
        let before = issues.len();
        let mut settings = BTreeMap::new();
        for (key, value) in entry.config.iter().flatten() {
            let at = location.key(key);
            if let Some(setting) = derived.get(key.as_str()) {
                issues.push(DefinitionIssue::new(
                    at.as_str(),
                    format!(
                        "`{key}` is a derived setting (`{setting}`): DrasiLib fills it in from the graph, and an author never writes it"
                    ),
                ));
                continue;
            }
            let field = schema.fields.get(key.as_str());
            let position = field
                .and_then(|field| field.constraint.as_ref())
                .map(|constraint| constraint.position())
                .unwrap_or_default();
            let secret = field.is_some_and(|field| field.secret) || position.is_secret();
            let place = values::At::new(&position, &at, &format!("{pointer}/{}", escape(key)))
                .with_type(field.and_then(|field| json_type(field.value_type)));
            settings.insert(
                Arc::from(key.as_str()),
                values::convert(value, &place, secret, scope, issues),
            );
        }
        if issues.len() > before {
            return None;
        }
        for (field, setting) in derived {
            let value = match setting {
                DerivedSetting::ComponentId => id.to_string(),
                DerivedSetting::InstanceId => self.context.instance_id.to_owned(),
                DerivedSetting::GraphId => self.context.graph_id.to_owned(),
                DerivedSetting::Stream => step_stream(id),
                _ => continue,
            };
            settings.insert(
                Arc::from(field),
                ConfigurationValue::Literal(Value::String(value)),
            );
        }
        Some(settings)
    }
}

/// The stored form of one step.
fn stored_step(
    entry: &StepEntry,
    id: &g::ComponentId,
    specification: g::ComponentSpecification,
    input: g::SchemaDescriptor,
    output: g::SchemaDescriptor,
) -> ConfigurationValue {
    let literal = |value: Value| ConfigurationValue::Literal(value);
    let schema =
        |descriptor: g::SchemaDescriptor| serde_json::to_value(descriptor).unwrap_or(Value::Null);
    values::collapse_object(BTreeMap::from([
        (Arc::from("name"), literal(Value::from(entry.name.as_str()))),
        (Arc::from("id"), literal(Value::from(id.to_string()))),
        (
            Arc::from("implementation"),
            literal(serde_json::to_value(&specification.implementation).unwrap_or(Value::Null)),
        ),
        (
            Arc::from("configurationVersion"),
            literal(Value::from(specification.configuration_version)),
        ),
        (
            Arc::from("configuration"),
            values::collapse_object(specification.configuration),
        ),
        (Arc::from("input"), literal(schema(input))),
        (Arc::from("output"), literal(schema(output))),
    ]))
}
