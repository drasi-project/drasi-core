// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Each component's settings: its `config` as stored values, its derived
//! settings, and the factory's description of it (4.1 to 4.3).

use std::{collections::BTreeMap, sync::Arc};

use drasi_contracts::definition::{NestedKind, KEYS_KEYWORD, NESTED_KEYWORD};
use serde_json::{json, Value};

use super::super::{error::Location, DefinitionIssue, DerivedSetting, InputEntry, Publication};
use super::{derived_setting, values, Compiler};
use crate::graph::{self as g, ConfigurationValue};
use crate::management::references::escape;
use crate::management::ReferenceAddress;

/// One input as a derived setting sees it.
struct View {
    component: String,
    port: Option<String>,
    stream: String,
    label: String,
    config: Option<ConfigurationValue>,
    config_sites: Vec<values::ConfigSite>,
}

impl Compiler<'_, '_> {
    /// Each component's `config` as stored values, a first description of
    /// its ports and its output streams.
    pub(super) fn describe(&mut self) {
        for index in 0..self.members.len() {
            if !self.members[index].valid || self.members[index].kept {
                continue;
            }
            if self.members[index].application {
                self.describe_application(index);
            } else {
                self.describe_plugin(index);
            }
            if self.members[index].descriptor.is_some() {
                self.streams(index);
            }
        }
    }

    fn describe_plugin(&mut self, index: usize) {
        let member = &self.members[index];
        let Some(factory) = member.factory.clone() else {
            return;
        };
        let location = member.location.clone();
        let entry = member.entry;
        let descriptor = factory.descriptor();
        let mut failed = false;
        let derived: BTreeMap<Arc<str>, DerivedSetting> = descriptor
            .configuration
            .fields
            .iter()
            .filter_map(|(name, field)| Some((name.clone(), derived_setting(field)?)))
            .collect();
        if entry.publication.is_some()
            && !derived
                .values()
                .any(|setting| *setting == DerivedSetting::Publication)
            && !factory.dependency_slots().contains_key("processing")
        {
            self.issue(
                &location.key("publication"),
                format!(
                    "kind `{}` takes no `publication`: it has no indexed processing",
                    entry.kind
                ),
            );
        }
        self.members[index].derived = derived;
        let (config, issues, _) = self.convert_config(index, None);
        failed |= !issues.is_empty();
        self.issues.extend(issues);
        self.members[index].config = config;
        if failed {
            self.members[index].valid = false;
            self.members[index].config_refused = true;
            return;
        }
        let mut configuration = self.members[index].config.clone();
        configuration.extend(self.derived_values(index, false));
        match self.specify(index, configuration) {
            Some(specification) => {
                let member = &mut self.members[index];
                member.descriptor = Some(specification.descriptor.clone());
                member.specification = Some(specification);
            }
            None => {
                self.members[index].valid = false;
                self.members[index].config_refused = true;
            }
        }
    }

    /// The ports of an application component, which has no factory to
    /// declare them: a source's `out`, a transformer's `in` and `out`, a
    /// reaction's `in` (an input's schema is its producers') and, when its
    /// constructor declares a snapshot input, a bootstrap input for `in`, a
    /// bootstrap provider's `snapshot`; a service has none.
    fn describe_application(&mut self, index: usize) {
        let member = &self.members[index];
        let Some(id) = member.id.clone() else {
            return;
        };
        let snapshot_input = self
            .context
            .host
            .application_snapshot_inputs
            .contains(member.name);
        let schema = g::GraphChangeCodec::schema().descriptor().clone();
        let port = |name: &str| g::PortId::try_new(name);
        let ports = match member.section {
            super::RoleSection::Sources => port("out").map(|id| {
                vec![g::PortDescriptor::new(
                    id,
                    g::PortDirection::Output,
                    schema,
                    g::PipeRequirements::default(),
                )]
            }),
            super::RoleSection::Reactions => port("in").and_then(|id| {
                let mut ports = vec![g::PortDescriptor::new(
                    id.clone(),
                    g::PortDirection::Input,
                    schema.clone(),
                    g::PipeRequirements::default(),
                )];
                if snapshot_input {
                    ports.push(
                        g::PortDescriptor::bootstrap(
                            port(drasi_contracts::BOOTSTRAP_INPUT_PORT)?,
                            g::PortDirection::Input,
                            schema,
                            g::PipeRequirements::default(),
                        )
                        .for_data_port(id),
                    );
                }
                Ok(ports)
            }),
            super::RoleSection::BootstrapProviders => port(drasi_contracts::BOOTSTRAP_OUTPUT_PORT)
                .map(|id| {
                    vec![g::PortDescriptor::bootstrap(
                        id,
                        g::PortDirection::Output,
                        schema,
                        g::PipeRequirements::default(),
                    )]
                }),
            super::RoleSection::Transformers => port("in").and_then(|input| {
                Ok(vec![
                    g::PortDescriptor::new(
                        input,
                        g::PortDirection::Input,
                        schema.clone(),
                        g::PipeRequirements::default(),
                    ),
                    g::PortDescriptor::new(
                        port("out")?,
                        g::PortDirection::Output,
                        schema,
                        g::PipeRequirements::default(),
                    ),
                ])
            }),
            super::RoleSection::Services => Ok(Vec::new()),
        };
        let kind = g::ComponentSemanticKind::from(member.section.role());
        match ports.and_then(|ports| g::ComponentDescriptor::try_new(id, ports)) {
            Ok(descriptor) => {
                self.members[index].descriptor = Some(descriptor.with_semantic_kind(kind));
            }
            Err(error) => {
                let location = member.location.clone();
                self.issue(&location, error.to_string());
                self.members[index].valid = false;
            }
        }
    }

    /// The stream of each data output port: the one `streams` names, else
    /// `<component id>/<port>`.
    fn streams(&mut self, index: usize) {
        let member = &self.members[index];
        let (Some(id), Some(descriptor)) = (&member.id, &member.descriptor) else {
            return;
        };
        let location = member.location.key("streams");
        let mut streams = BTreeMap::new();
        let mut issues = Vec::new();
        for port in descriptor
            .ports()
            .iter()
            .filter(|port| port.direction() == g::PortDirection::Output && port.kind().is_data())
        {
            let stream = match member.entry.streams.get(port.id().as_str()) {
                Some(stream) => g::StreamId::try_new(stream.as_str()),
                None => g::StreamId::try_new(format!("{id}/{}", port.id())),
            };
            match stream {
                Ok(stream) => {
                    streams.insert(port.id().clone(), stream);
                }
                Err(error) => issues.push(DefinitionIssue::new(
                    location.key(port.id().as_str()).as_str(),
                    error.to_string(),
                )),
            }
        }
        for port in member.entry.streams.keys() {
            if !streams.keys().any(|known| known.as_str() == port) {
                issues.push(DefinitionIssue::new(
                    location.key(port).as_str(),
                    format!(
                        "`{port}` is not a data output port of kind `{}`",
                        member.entry.kind
                    ),
                ));
            }
        }
        self.issues.extend(issues);
        self.members[index].streams = streams;
    }

    /// The authored `config` as stored values. A derived setting the author
    /// wrote is refused.
    fn convert_config(
        &self,
        index: usize,
        namespaces: Option<&dyn Fn(&str) -> Result<String, String>>,
    ) -> (
        BTreeMap<Arc<str>, ConfigurationValue>,
        Vec<DefinitionIssue>,
        Vec<values::ConfigSite>,
    ) {
        let member = &self.members[index];
        let mut issues = Vec::new();
        let mut converted = BTreeMap::new();
        let Some(factory) = &member.factory else {
            return (converted, issues, Vec::new());
        };
        let schema = &factory.descriptor().configuration;
        let sites = std::cell::RefCell::new(Vec::new());
        let scope = values::Scope {
            components: &self.ids,
            secret_stores: &self.secret_stores,
            own_secret_store: None,
            namespaces,
            uses_configuration: &self.uses_configuration,
            run: self.run(),
            sites: &sites,
        };
        let location = member.location.key("config");
        for (key, value) in member.entry.config.iter().flatten() {
            let at = location.key(key);
            if let Some(setting) = member.derived.get(key.as_str()) {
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
            let pointer = format!("/{}", escape(key));
            if position.keyword(NESTED_KEYWORD).and_then(Value::as_str)
                == Some(NestedKind::Steps.as_str())
            {
                converted.insert(
                    Arc::from(key.as_str()),
                    self.steps(index, key, value, &at, &pointer, &scope, &mut issues),
                );
                continue;
            }
            let place = values::At::new(&position, &at, &pointer)
                .with_type(field.and_then(|field| json_type(field.value_type)));
            converted.insert(
                Arc::from(key.as_str()),
                values::convert(value, &place, secret, &scope, &mut issues),
            );
        }
        (converted, issues, sites.into_inner())
    }

    /// The factory's description of a component from its stored settings;
    /// a refusal carries the plugin's own message at the setting it names.
    fn specify(
        &mut self,
        index: usize,
        configuration: BTreeMap<Arc<str>, ConfigurationValue>,
    ) -> Option<g::ComponentSpecification> {
        let member = &self.members[index];
        let (Some(factory), Some(id)) = (member.factory.clone(), member.id.clone()) else {
            return None;
        };
        let location = member.location.clone();
        let authored = member.entry.config.clone().unwrap_or_default();
        match factory.specification_from_config(id.clone(), values::collapse_object(configuration))
        {
            Err(error) => {
                let message = format!("{error:#}");
                let at = setting_location(&location.key("config"), &authored, &message);
                self.issue(&at, message);
                None
            }
            Ok(specification) => {
                let registered = factory.descriptor();
                if specification.descriptor.id() != &id
                    || specification.implementation != registered.implementation
                    || specification.role != registered.role
                {
                    self.issue(
                        &location.key("kind"),
                        format!(
                            "the factory of kind `{}` described a component that disagrees with its registered identity",
                            registered.implementation.name
                        ),
                    );
                    return None;
                }
                Some(specification)
            }
        }
    }

    /// Whether the factory accepts `configuration` with its environment
    /// references resolved now: a check of 5.4 that needs a referenced value
    /// runs on the value of this compile (3.10). A refusal names the
    /// setting and the references in it.
    fn environment_accepted(
        &mut self,
        index: usize,
        configuration: &BTreeMap<Arc<str>, ConfigurationValue>,
    ) -> bool {
        let member = &self.members[index];
        let (Some(factory), Some(id)) = (member.factory.clone(), member.id.clone()) else {
            return true;
        };
        let location = member.location.key("config");
        let mut resolved = Vec::new();
        let mut problems = Vec::new();
        let values = values::with_environment(
            configuration,
            &factory.descriptor().configuration,
            &mut resolved,
            &mut problems,
        );
        let accepted = problems.is_empty();
        for (field, message) in problems {
            self.issue(&location.key(&field), message);
        }
        if resolved.is_empty() || !accepted {
            return accepted;
        }
        let Err(error) = factory.specification_from_config(id, values::collapse_object(values))
        else {
            return true;
        };
        let message = format!("{error:#}");
        let authored = self.members[index].entry.config.clone().unwrap_or_default();
        let at = setting_location(&location, &authored, &message);
        let named: Vec<&str> = resolved
            .iter()
            .filter(|reference| {
                let field = location.key(&reference.field);
                at == field
                    || at
                        .as_str()
                        .strip_prefix(field.as_str())
                        .is_some_and(|rest| rest.starts_with(['.', '[']))
            })
            .map(|reference| reference.expression.as_str())
            .collect();
        self.issue(
            &at,
            format!(
                "with {} as resolved now: {message}",
                if named.is_empty() {
                    resolved
                        .iter()
                        .map(|reference| reference.expression.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    named.join(", ")
                }
            ),
        );
        false
    }

    /// The derived settings the factory takes. With `resolved`, from the
    /// resolved inputs and ports; otherwise the best values known before the
    /// factory has described any component, for that first description.
    fn derived_values(
        &self,
        index: usize,
        resolved: bool,
    ) -> BTreeMap<Arc<str>, ConfigurationValue> {
        let member = &self.members[index];
        let id = member
            .id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let views = if resolved {
            self.resolved_views(index)
        } else {
            self.first_views(index)
        };
        let mut values = BTreeMap::new();
        for (field, setting) in &member.derived {
            let value = match setting {
                DerivedSetting::Stream => {
                    let port = if resolved {
                        member
                            .primaries()
                            .resolve(member.ports(), g::PortDirection::Output, None)
                            .ok()
                    } else {
                        member
                            .primaries()
                            .primary(g::PortDirection::Output)
                            .cloned()
                            .or_else(|| g::PortId::try_new("out").ok())
                    };
                    let Some(port) = port else {
                        continue;
                    };
                    let stream = member
                        .streams
                        .get(&port)
                        .map(ToString::to_string)
                        .or_else(|| member.entry.streams.get(port.as_str()).cloned())
                        .unwrap_or_else(|| format!("{id}/{port}"));
                    ConfigurationValue::Literal(Value::String(stream))
                }
                DerivedSetting::Inputs => {
                    let items = views
                        .iter()
                        .map(|view| {
                            let mut item: BTreeMap<Arc<str>, ConfigurationValue> =
                                match &view.config {
                                    Some(ConfigurationValue::Object(members)) => members.clone(),
                                    Some(ConfigurationValue::Literal(Value::Object(members))) => {
                                        members
                                            .iter()
                                            .map(|(key, value)| {
                                                (
                                                    Arc::from(key.as_str()),
                                                    ConfigurationValue::Literal(value.clone()),
                                                )
                                            })
                                            .collect()
                                    }
                                    _ => BTreeMap::new(),
                                };
                            for (key, value) in endpoint(view) {
                                item.insert(Arc::from(key), ConfigurationValue::Literal(value));
                            }
                            values::collapse_object(item)
                        })
                        .collect::<Vec<_>>();
                    match items
                        .iter()
                        .map(ConfigurationValue::literal)
                        .collect::<Option<Vec<_>>>()
                    {
                        Some(items) => ConfigurationValue::Literal(Value::Array(items)),
                        None => ConfigurationValue::Array(items),
                    }
                }
                DerivedSetting::InputLabels => ConfigurationValue::Literal(Value::Object(
                    views
                        .iter()
                        .map(|view| {
                            (
                                view.label.clone(),
                                Value::Object(
                                    endpoint(view)
                                        .into_iter()
                                        .map(|(k, v)| (k.to_owned(), v))
                                        .collect(),
                                ),
                            )
                        })
                        .collect(),
                )),
                DerivedSetting::InputStreams => ConfigurationValue::Literal(Value::Array(
                    views
                        .iter()
                        .map(|view| Value::String(view.stream.clone()))
                        .collect(),
                )),
                DerivedSetting::Bootstrap => {
                    ConfigurationValue::Literal(Value::Bool(if resolved {
                        member.bootstrap
                    } else {
                        matches!(
                            member.entry.bootstrap,
                            Some(super::super::BootstrapEntry::Provider(_))
                        ) || !matches!(
                            member.entry.bootstrap,
                            Some(super::super::BootstrapEntry::Mode(
                                super::super::BootstrapMode::None
                            ))
                        ) && !member.entry.inputs.is_empty()
                    }))
                }
                DerivedSetting::Volatile => ConfigurationValue::Literal(Value::Bool(
                    self.stores
                        .get(&member.store)
                        .is_some_and(|store| store.volatile),
                )),
                DerivedSetting::Publication => ConfigurationValue::Literal(json!(match member
                    .entry
                    .publication
                    .unwrap_or(Publication::Atomic)
                {
                    Publication::Atomic => "atomic",
                    Publication::NonAtomic => "nonAtomic",
                })),
                DerivedSetting::ComponentId => {
                    ConfigurationValue::Literal(Value::String(id.clone()))
                }
                DerivedSetting::InstanceId => {
                    ConfigurationValue::Literal(Value::String(self.context.instance_id.to_owned()))
                }
                DerivedSetting::GraphId => {
                    ConfigurationValue::Literal(Value::String(self.context.graph_id.to_owned()))
                }
            };
            values.insert(field.clone(), value);
        }
        values
    }

    /// The inputs as written, before any component is described.
    fn first_views(&self, index: usize) -> Vec<View> {
        let member = &self.members[index];
        member
            .entry
            .inputs
            .iter()
            .filter_map(|input| {
                let (name, port, label) = match input {
                    InputEntry::Name(text) => {
                        let (name, port) = self.producer_name(text)?;
                        (name, port.map(str::to_owned), None)
                    }
                    InputEntry::Map(settings) => (
                        settings.from.as_str(),
                        settings.port.clone(),
                        settings.label.clone(),
                    ),
                };
                let producer = &self.members[*self.by_name.get(name)?];
                let id = producer.id.as_ref()?.to_string();
                let primary = producer
                    .primaries()
                    .primary(g::PortDirection::Output)
                    .map(ToString::to_string);
                let label = label.unwrap_or_else(|| match &port {
                    Some(port) if Some(port) != primary.as_ref() => format!("{name}.{port}"),
                    _ => name.to_owned(),
                });
                let port = port.or(primary);
                let stream = port
                    .as_deref()
                    .and_then(|port| producer.entry.streams.get(port).cloned())
                    .unwrap_or_else(|| format!("{id}/{}", port.as_deref().unwrap_or("out")));
                Some(View {
                    component: id,
                    port,
                    stream,
                    label,
                    config: None,
                    config_sites: Vec::new(),
                })
            })
            .collect()
    }

    /// The resolved inputs.
    fn resolved_views(&self, index: usize) -> Vec<View> {
        self.members[index]
            .inputs
            .iter()
            .filter_map(|input| {
                // A bridged input reads the bridge source beside it (4.6).
                if let Some(bridge) = &input.bridge {
                    return Some(View {
                        component: bridge.source.to_string(),
                        port: Some(super::isolation::bridge_port().to_string()),
                        stream: bridge.stream.to_string(),
                        label: input.label.clone(),
                        config: input.config.clone(),
                        config_sites: input.config_sites.clone(),
                    });
                }
                let producer = &self.members[input.producer];
                Some(View {
                    component: producer.id.as_ref()?.to_string(),
                    port: Some(input.from_port.to_string()),
                    stream: producer.streams.get(&input.from_port)?.to_string(),
                    label: input.label.clone(),
                    config: input.config.clone(),
                    config_sites: input.config_sites.clone(),
                })
            })
            .collect()
    }

    /// Final settings: namespaces filled and derived settings from the
    /// resolved graph; then each application reaction's input schema.
    pub(super) fn settle(&mut self) {
        let declarations = self.declarations();
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if !member.valid || member.application || member.kept {
                continue;
            }
            let Some(first) = member.specification.clone() else {
                continue;
            };
            let resolver = |text: &str| self.namespace(text);
            let (config, issues, mut sites) = self.convert_config(index, Some(&resolver));
            let mut failed = false;
            for issue in issues {
                if !self.issues.contains(&issue) {
                    self.issues.push(issue);
                    failed = true;
                }
            }
            if failed {
                continue;
            }
            let mut configuration = config;
            configuration.extend(self.derived_values(index, true));
            let unresolved = configuration.clone();
            if let Some((field, _)) = self.members[index]
                .derived
                .iter()
                .find(|(_, setting)| **setting == DerivedSetting::Inputs)
            {
                for (item, view) in self.resolved_views(index).into_iter().enumerate() {
                    for site in view.config_sites {
                        sites.push(values::ConfigSite {
                            pointer: format!("/{}/{item}{}", escape(field), site.pointer),
                            ..site
                        });
                    }
                }
            }
            let Some(specification) = self.specify(index, configuration) else {
                self.members[index].valid = false;
                continue;
            };
            if !self.environment_accepted(index, &unresolved) {
                self.members[index].valid = false;
                continue;
            }
            if let Some(id) = self.members[index].id.clone() {
                for site in sites {
                    self.record_site(
                        &site.field,
                        site.expression,
                        ReferenceAddress::Configuration {
                            component: id.clone(),
                            pointer: site.pointer,
                            json_type: site.json_type,
                        },
                    );
                }
            }
            let location = self.members[index].location.key("config");
            if specification.descriptor.ports() != first.descriptor.ports() {
                self.issue(
                    &location,
                    "the component's ports changed when DrasiLib added its derived settings; a plugin's ports cannot depend on a derived setting",
                );
                continue;
            }
            if let Some(factory) = &self.members[index].factory {
                if let Err(error) = factory.descriptor().configuration.validate_values(
                    &specification.configuration,
                    &declarations,
                    &BTreeMap::new(),
                ) {
                    let message = error.to_string();
                    let authored = self.members[index].entry.config.clone().unwrap_or_default();
                    let at = setting_location(&location, &authored, &message);
                    self.issue(&at, message);
                    continue;
                }
                let labels: Vec<String> = self
                    .resolved_views(index)
                    .into_iter()
                    .map(|view| view.label)
                    .collect();
                let mut unselected = Vec::new();
                let authored = self.members[index].entry.config.clone().unwrap_or_default();
                for (field, schema) in &factory.descriptor().configuration.fields {
                    if let (Some(constraint), Some(value)) =
                        (&schema.constraint, authored.get(field.as_ref()))
                    {
                        label_keys(
                            constraint.schema(),
                            value,
                            &location.key(field),
                            &labels,
                            &mut unselected,
                        );
                    }
                }
                if !unselected.is_empty() {
                    for (at, key) in unselected {
                        self.issue(
                            &at,
                            format!(
                                "`{key}` selects no input of `{}`: a key is an input's label or the last dotted segment of one (labels: {})",
                                self.members[index].name,
                                labels.join(", ")
                            ),
                        );
                    }
                    continue;
                }
            }
            self.members[index].specification = Some(specification);
        }
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if !member.valid
                || member.kept
                || !member.application
                || !matches!(
                    member.section,
                    super::RoleSection::Reactions | super::RoleSection::Transformers
                )
            {
                continue;
            }
            let schemas: Vec<_> = member
                .inputs
                .iter()
                .filter_map(|input| {
                    self.members[input.producer]
                        .ports()
                        .iter()
                        .find(|port| {
                            port.id() == &input.from_port
                                && port.direction() == g::PortDirection::Output
                        })
                        .map(|port| port.schema().clone())
                })
                .collect();
            let Some(schema) = schemas.first().cloned() else {
                continue;
            };
            if schemas.iter().any(|other| *other != schema) {
                let location = member.location.key("inputs");
                self.issue(
                    &location,
                    "an application component has one input port, so its inputs must carry one record schema",
                );
                continue;
            }
            let Some(id) = member.id.clone() else {
                continue;
            };
            let kind = g::ComponentSemanticKind::from(member.section.role());
            let ports = member
                .ports()
                .iter()
                .map(|port| match (port.direction(), port.kind()) {
                    // An application component's one bootstrap input is the
                    // snapshot input of its one data input.
                    (g::PortDirection::Input, g::PortKind::Bootstrap) => {
                        Ok(g::PortDescriptor::bootstrap(
                            port.id().clone(),
                            g::PortDirection::Input,
                            schema.clone(),
                            g::PipeRequirements::default(),
                        )
                        .for_data_port(g::PortId::try_new("in")?))
                    }
                    (g::PortDirection::Input, _) => Ok(g::PortDescriptor::new(
                        port.id().clone(),
                        g::PortDirection::Input,
                        schema.clone(),
                        g::PipeRequirements::default(),
                    )),
                    _ => Ok(port.clone()),
                })
                .collect::<anyhow::Result<Vec<_>>>();
            if let Ok(descriptor) =
                ports.and_then(|ports| Ok(g::ComponentDescriptor::try_new(id, ports)?))
            {
                self.members[index].descriptor = Some(descriptor.with_semantic_kind(kind));
            }
        }
    }

    /// The namespace of the records of `name` or `name.port`, as its factory
    /// declares it (4.3).
    fn namespace(&self, text: &str) -> Result<String, String> {
        let (name, port) = self.producer_name(text).ok_or_else(|| {
            format!("`{text}` names no component declared in this definition [R3]")
        })?;
        let producer = &self.members[self.by_name[name]];
        let (Some(factory), Some(specification), Some(id)) =
            (&producer.factory, &producer.specification, &producer.id)
        else {
            return Err(format!(
                "`{name}` declares no record namespace: it has no factory to declare one"
            ));
        };
        let port = match port {
            Some(port) => g::PortId::try_new(port).map_err(|error| error.to_string())?,
            None => producer
                .primaries()
                .resolve(producer.ports(), g::PortDirection::Output, None)
                .map_err(|error| format!("`{name}`: {error}"))?,
        };
        match factory.record_namespace(specification, &port) {
            Some(super::super::RecordNamespace::ComponentId) => Ok(id.to_string()),
            Some(super::super::RecordNamespace::OutputDataset) => {
                drasi_contracts::output::identity::dataset_namespace(
                    self.context.instance_id,
                    self.context.graph_id,
                    id,
                    &port,
                )
                .map_err(|error| error.to_string())
            }
            Some(super::super::RecordNamespace::FromInput) => Err(format!(
                "`{name}` passes on the namespace each record arrives with, so the namespace of its records cannot be named"
            )),
            None => Err(format!(
                "kind `{}` declares no record namespace for its port `{port}`, so `{text}` cannot be named here",
                producer.entry.kind
            )),
        }
    }

    /// A producer named `name` or `name.port`: a declared component `a.b`
    /// wins over port `b` of `a`.
    pub(super) fn producer_name<'t>(&self, text: &'t str) -> Option<(&'t str, Option<&'t str>)> {
        if self.by_name.contains_key(text) {
            return Some((text, None));
        }
        let (name, port) = text.rsplit_once('.')?;
        self.by_name
            .contains_key(name)
            .then_some((name, Some(port)))
    }
}

fn endpoint(view: &View) -> [(&'static str, Value); 2] {
    [
        ("component", Value::String(view.component.clone())),
        (
            "port",
            view.port.clone().map(Value::String).unwrap_or(Value::Null),
        ),
    ]
}

/// The place of the setting a plugin's message names ("configuration field
/// X"), when the author wrote it; otherwise the `config` block.
pub(super) fn setting_location(
    config: &Location,
    authored: &super::super::PluginConfig,
    message: &str,
) -> Location {
    let named = message
        .split("configuration field ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .map(|token| token.trim_end_matches([',', ';', ':', ')', '.']))
        .or_else(|| {
            let start = message.rfind('(')?;
            message[start + 1..].strip_suffix(')')
        });
    match named {
        Some(token) => {
            let first = token.split(['.', '[']).next().unwrap_or_default();
            if authored.contains_key(first) || message.contains("missing configuration field") {
                config.key(token)
            } else {
                config.clone()
            }
        }
        None => config.clone(),
    }
}

/// The JSON type a top-level configuration field declares.
pub(super) fn json_type(value_type: g::ConfigurationType) -> Option<&'static str> {
    match value_type {
        g::ConfigurationType::Boolean => Some("boolean"),
        g::ConfigurationType::Integer => Some("integer"),
        g::ConfigurationType::String
        | g::ConfigurationType::ComponentId
        | g::ConfigurationType::ComponentName => Some("string"),
        g::ConfigurationType::Object => Some("object"),
        g::ConfigurationType::Array => Some("array"),
        g::ConfigurationType::Json => None,
    }
}

/// The keys of each object `schema` marks [`KEYS_KEYWORD`] in `value` that
/// select no input: a key selects an input whose label is the key or ends in
/// `.` and the key (4.3).
fn label_keys(
    schema: &serde_json::Map<String, Value>,
    value: &Value,
    at: &Location,
    labels: &[String],
    unselected: &mut Vec<(Location, String)>,
) {
    let Some(object) = value.as_object() else {
        return;
    };
    if schema.get(KEYS_KEYWORD).and_then(Value::as_str)
        == Some(DerivedSetting::InputLabels.as_str())
    {
        for key in object.keys() {
            let selects = labels.iter().any(|label| {
                label == key
                    || label
                        .rsplit_once('.')
                        .is_some_and(|(_, segment)| segment == key)
            });
            if !selects {
                unselected.push((at.key(key), key.clone()));
            }
        }
    }
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            if let (Some(property), Some(member)) = (property.as_object(), object.get(name)) {
                label_keys(property, member, &at.key(name), labels, unselected);
            }
        }
    }
    for schema in schema
        .get("allOf")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        label_keys(schema, value, at, labels, unselected);
    }
}
