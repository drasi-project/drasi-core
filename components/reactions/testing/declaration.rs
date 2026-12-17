// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test support for a reaction kind's declaration, shared by the reaction
//! crates (each includes this file with `#[path]`): the kind's published
//! lists, an instance's claims, its refusals and its fingerprints, from
//! which the Host plans every change.
// Each crate uses what its kinds need.
#![allow(dead_code)]

use drasi_plugin_sdk::config::ValueType;
use drasi_plugin_sdk::contracts::definition::DerivedSetting;
use drasi_plugin_sdk::contracts::ComponentUpdateMode;
use drasi_plugin_sdk::contracts::{
    ChangeClass, ComponentId, ConfigurationRefusal, FingerprintChange, Fingerprints, InputBinding,
    InstanceClaims, InstanceDeclaration, KindCapabilities,
};
use drasi_plugin_sdk::wire::{CreateRequest, DeclareRequest, DeclareResponse};
use drasi_plugin_sdk::{checked_declaration, Factory, FactoryMetadata, PluginDefinition};
use serde_json::Value;

/// The component every request describes.
pub(crate) const ID: &str = "0b7c2f5e-3a71-4c1e-9d55-1f2a6e0c4d11";

/// A kind as its plugin publishes it.
pub(crate) struct Kind<'a> {
    factory: &'a dyn Factory,
    metadata: FactoryMetadata,
    inputs: Vec<InputBinding>,
}

impl<'a> Kind<'a> {
    /// The kind of `factory` as `plugin` publishes it. Loading the plugin
    /// checks its lists, as a host's load does.
    pub(crate) fn of(plugin: anyhow::Result<PluginDefinition>, factory: &'a dyn Factory) -> Self {
        let plugin = plugin.expect("the plugin loads with valid lists");
        let name = factory.metadata().implementation.name;
        let metadata = plugin
            .metadata()
            .factories
            .iter()
            .find(|metadata| metadata.implementation.name == name)
            .expect("the plugin publishes the factory")
            .clone();
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())
            .expect("the published lists are valid");
        Self {
            factory,
            metadata,
            inputs: Vec::new(),
        }
    }

    /// The same kind, with every request bound to `inputs`.
    pub(crate) fn with_inputs(mut self, inputs: Vec<InputBinding>) -> Self {
        self.inputs = inputs;
        self
    }

    /// Asserts that the kind publishes `expected`, with the laws applied.
    pub(crate) fn assert_lists(&self, expected: KindCapabilities) {
        assert_eq!(
            self.metadata.kind_capabilities,
            expected.with_laws(),
            "lists of {}",
            self.metadata.implementation.name
        );
    }

    /// Asserts that the alias map `outputs` is published as what it is: the
    /// derived `inputLabels` setting, which DrasiLib fills from the
    /// definition's input labels and an author never writes.
    pub(crate) fn assert_outputs_are_the_input_labels(&self) {
        assert_eq!(
            self.metadata.configuration.fields["outputs"].derived_setting(),
            Some(DerivedSetting::InputLabels)
        );
        let details = self.factory.configuration().details();
        let description = &details.fields["outputs"].description;
        assert!(
            description.starts_with("The derived `inputLabels` setting")
                && description.contains("refuses a definition that writes it"),
            "`outputs` must be described as derived, never written: {description}"
        );
    }

    /// A request to declare `configuration` with the kind's inputs and
    /// nothing bound.
    pub(crate) fn request(&self, configuration: Value) -> DeclareRequest {
        let id = ComponentId::try_new(ID).expect("valid component ID");
        DeclareRequest {
            descriptor: self.metadata.descriptor(id).expect("descriptor"),
            request: self.create(configuration),
            bound: Default::default(),
            unresolved: Vec::new(),
        }
    }

    fn create(&self, configuration: Value) -> CreateRequest {
        CreateRequest {
            id: ComponentId::try_new(ID).expect("valid component ID"),
            implementation: self.metadata.implementation.clone(),
            configuration_version: self.metadata.configuration_version,
            configuration,
            scope: None,
            inputs: self.inputs.clone(),
            activation_credentials_bound: false,
            update_directive: None,
        }
    }

    /// The declaration as the SDK checks it, or the refusal. A plugin
    /// defect (a claim outside the lists, an inconsistent declaration)
    /// fails the test.
    pub(crate) fn declare(
        &self,
        request: &DeclareRequest,
    ) -> Result<InstanceDeclaration, ConfigurationRefusal> {
        match checked_declaration(self.factory, &self.metadata, request)
            .unwrap_or_else(|defect| panic!("plugin defect: {defect:#}"))
        {
            DeclareResponse::Declared(declaration) => Ok(declaration),
            DeclareResponse::Refused(refusal) => Err(refusal),
        }
    }

    /// Asserts that `request` declares exactly `expected` (laws applied),
    /// within the kind's lists.
    pub(crate) fn assert_claims(&self, request: &DeclareRequest, expected: InstanceClaims) {
        let declared = self
            .declare(request)
            .unwrap_or_else(|refusal| panic!("refused: {refusal}"));
        assert_eq!(
            declared.claims().with_laws(),
            expected.with_laws(),
            "claims of {}",
            request.request.configuration
        );
    }

    /// Asserts that `request` is refused at `field`.
    pub(crate) fn assert_refused(&self, request: &DeclareRequest, field: &str) {
        match self.declare(request) {
            Ok(_) => panic!("{} is accepted", request.request.configuration),
            Err(refusal) => assert_eq!(
                refusal.field.as_deref(),
                Some(field),
                "{refusal} for {}",
                request.request.configuration
            ),
        }
    }

    /// The fingerprints of `configuration`.
    pub(crate) fn fingerprints(&self, configuration: Value) -> Fingerprints {
        self.declare(&self.request(configuration))
            .unwrap_or_else(|refusal| panic!("refused: {refusal}"))
            .fingerprints
            .expect("every declaration carries fingerprints")
    }

    /// Asserts, for every top-level field the kind publishes (derived ones
    /// aside), that `changes` changes it from `base`, that its change class
    /// is marked explicitly, that the fingerprints move as its class says
    /// (a secret's value never moves them), and that only a kind whose live
    /// component applies changes in place (update mode InPlace) has a
    /// `live` field: the Host applies a change neither fingerprint sees in
    /// place only where the live component takes it.
    ///
    /// A change is the field's new value; an object given for a field that
    /// is not an object is a patch of several fields of the same class (one
    /// that cannot change alone), merged into `base`.
    pub(crate) fn assert_changes(&self, base: &Value, changes: &[(&str, Value)]) {
        let fields = &self.metadata.configuration.fields;
        for name in changes.iter().map(|(name, _)| name) {
            assert!(fields.contains_key(*name), "unknown field {name}");
        }
        let before = self.fingerprints(base.clone());
        assert_eq!(before, self.fingerprints(base.clone()), "deterministic");
        for (name, field) in fields {
            if field.derived_setting().is_some() {
                continue;
            }
            let class = field
                .change
                .unwrap_or_else(|| panic!("{name} has no explicit change class"));
            let value = changes
                .iter()
                .find(|(changed, _)| changed == name)
                .unwrap_or_else(|| panic!("no change of {name}"))
                .1
                .clone();
            let proposed = match value {
                Value::Object(_) if field.value_type != ValueType::Object => {
                    merged(base.clone(), &value)
                }
                value => with(base, name, value),
            };
            let expected = match class {
                _ if field.secret => FingerprintChange::None,
                ChangeClass::State => FingerprintChange::State,
                ChangeClass::Runtime => FingerprintChange::Runtime,
                ChangeClass::Live => FingerprintChange::None,
            };
            assert_eq!(
                self.fingerprints(proposed.clone()).change_from(&before),
                expected,
                "fingerprints of a change of {name} ({class:?})"
            );
            assert!(
                class != ChangeClass::Live
                    || self
                        .metadata
                        .capabilities
                        .update_modes
                        .contains(&ComponentUpdateMode::InPlace),
                "{name} is live, but the kind's live component takes no change in place"
            );
        }
    }
}

/// `base` with its top-level `name` set to `value`.
pub(crate) fn with(base: &Value, name: &str, value: Value) -> Value {
    let mut configuration = base.clone();
    configuration
        .as_object_mut()
        .expect("an object configuration")
        .insert(name.to_owned(), value);
    configuration
}

/// `base` with every top-level member of `extra` set; a `null` member
/// removes it.
pub(crate) fn merged(base: Value, extra: &Value) -> Value {
    extra
        .as_object()
        .into_iter()
        .flatten()
        .fold(base, |value, (name, member)| match member {
            Value::Null => {
                let mut value = value;
                value.as_object_mut().map(|object| object.remove(name));
                value
            }
            member => with(&value, name, member.clone()),
        })
}
