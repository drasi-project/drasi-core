// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Per-port format overrides across the exported boundary: discovery,
//! specification, validation and construction all follow the same resolution,
//! and an unsupported selection fails before a component is constructed.

use super::*;

const ALTERNATIVE_FORMAT: &str = "test.alt-graph-v1";

fn alternative_descriptor() -> SchemaDescriptor {
    SchemaDescriptor::try_new(
        SchemaId::try_new("test.alt-graph").unwrap(),
        SchemaVersion::try_new(1).unwrap(),
        "test-encoding",
        bytes::Bytes::from_static(b"alternative-definition"),
    )
    .unwrap()
}

/// This test never produces records in the alternative format.
struct NoRecords;

impl RecordValidator for NoRecords {
    fn validate_identity(
        &self,
        _: &SchemaDescriptor,
        _: &RecordId,
    ) -> std::result::Result<(), RecordValidationError> {
        Err(RecordValidationError::new("test", "no records expected"))
    }

    fn validate(
        &self,
        schema: &SchemaDescriptor,
        identity: &RecordId,
        _: RecordImage,
        _: &[u8],
    ) -> std::result::Result<(), RecordValidationError> {
        self.validate_identity(schema, identity)
    }
}

struct FormatFactory;

impl sdk::Factory for FormatFactory {
    /// Every field described (fixture).
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            {
                sdk::config::PublishedDetails {
                    fields: sdk::Factory::metadata(self)
                        .configuration
                        .fields
                        .into_keys()
                        .map(|name| {
                            let details = sdk::config::PublishedFieldDetails {
                                description: format!("Fixture field {name}."),
                                ..Default::default()
                            };
                            (name, details)
                        })
                        .collect(),
                }
            },
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> FactoryMetadata {
        let mut metadata = sdk::Factory::metadata(&TestFactory {
            role: ComponentRole::Source,
            name: "test.source/port-formats",
            controlled: false,
            transactional: false,
        });
        metadata.configuration.fields.extend(
            sdk::config::Schema::new([sdk::config::Field::port_formats()])
                .published()
                .fields,
        );
        metadata.capabilities.port_formats = vec![sdk::contracts::PortFormatAlternative {
            port: PortId::try_new("out").unwrap(),
            schema: alternative_descriptor(),
        }];
        metadata.capabilities.primary_ports =
            PortPrimaries::new(None, Some(PortId::try_new("out").unwrap()));
        metadata
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        let metadata = sdk::Factory::metadata(self).for_configuration(&request.configuration)?;
        Ok(sdk::CreatedComponent {
            component: sdk::Component::Source(Box::new(TestComponent {
                descriptor: metadata.descriptor(request.id.clone())?,
                configuration: request.configuration.clone(),
                seen: 0,
                notification: Arc::new(tokio::sync::Notify::new()),
                controlled: false,
            })),
            control_handler: None,
        })
    }
}

fn exported() -> &'static sdk::__host::ExportedPlugin {
    static EXPORT: std::sync::OnceLock<sdk::__host::ExportedPlugin> = std::sync::OnceLock::new();
    EXPORT.get_or_init(|| {
        sdk::__host::ExportedPlugin::new(
            sdk::PluginDefinition::new(
                "test.source/port-formats",
                "1",
                vec![Arc::new(FormatFactory)],
                vec![
                    GraphChangeCodec::schema(),
                    Arc::new(Schema::new(alternative_descriptor(), Arc::new(NoRecords))),
                ],
            )
            .expect("definition"),
        )
        .expect("export")
    })
}

unsafe extern "C" fn metadata(out: *mut *const abi::Metadata) -> abi::Status {
    drasi_plugin_sdk::__host::transport::status_boundary(|| unsafe {
        drasi_plugin_sdk::__host::transport::write_out(out, exported().metadata())
    })
}
unsafe extern "C" fn entry(out: *mut abi::PluginHandle) -> abi::Status {
    sdk::__host::transport::status_boundary(|| unsafe { exported().entry(out) })
}

#[test]
fn selected_format_is_described_validated_and_constructed() -> anyhow::Result<()> {
    let plugin = unsafe {
        PluginLibrary::from_entry_points(metadata, entry, super::foreign_entry_points())?
    };
    let factory = &plugin.factories()[0];
    let id = ComponentId::try_new("cb197930-0ddd-5a6a-9633-9e2c0a2b740a")?;
    let default_schema = GraphChangeCodec::schema().descriptor().clone();

    let default = factory.specification(id.clone(), json!({}))?;
    assert_eq!(default.descriptor.ports()[0].schema(), &default_schema);
    factory.validate(&default)?;
    assert!(factory.port_formats().is_some());
    assert_eq!(
        factory.primary_ports(),
        PortPrimaries::new(None, Some(PortId::try_new("out")?))
    );
    assert_eq!(
        factory
            .primary_ports()
            .resolve(default.descriptor.ports(), PortDirection::Output, None)?,
        PortId::try_new("out")?
    );

    let overrides = json!({"ports": {"out": {"format": ALTERNATIVE_FORMAT}}});
    let selected = factory.specification(id.clone(), overrides.clone())?;
    assert_eq!(
        selected.descriptor.ports()[0].schema(),
        &alternative_descriptor()
    );
    factory.validate(&selected)?;
    let created = factory.create_component(id.clone(), overrides)?;
    assert_eq!(
        created.descriptor().ports()[0].schema(),
        &alternative_descriptor()
    );

    // A specification whose ports do not follow its configuration is rejected.
    let mut forged = default;
    forged.configuration.insert(
        Arc::from("ports"),
        ConfigurationValue::Literal(json!({"out": {"format": ALTERNATIVE_FORMAT}})),
    );
    assert!(factory.validate(&forged).is_err());
    Ok(())
}

#[test]
fn unsupported_selection_is_rejected_before_construction() -> anyhow::Result<()> {
    let plugin = unsafe {
        PluginLibrary::from_entry_points(metadata, entry, super::foreign_entry_points())?
    };
    let factory = &plugin.factories()[0];
    let id = ComponentId::try_new("cb197930-0ddd-5a6a-9633-9e2c0a2b740a")?;
    for ports in [
        json!({"out": {"format": "test.unknown-v1"}}),
        json!({"missing": {"format": ALTERNATIVE_FORMAT}}),
        json!({"out": {}}),
        json!("out"),
    ] {
        let configuration = json!({ "ports": ports });
        assert!(
            factory
                .specification(id.clone(), configuration.clone())
                .is_err(),
            "{configuration}"
        );
        assert!(
            factory.create_component(id.clone(), configuration).is_err(),
            "{ports}"
        );
    }
    Ok(())
}

#[test]
fn stored_references_stay_unresolved_except_where_ports_derive() -> anyhow::Result<()> {
    let plugin = unsafe {
        PluginLibrary::from_entry_points(metadata, entry, super::foreign_entry_points())?
    };
    let factory = &plugin.factories()[0];
    let id = ComponentId::try_new("cb197930-0ddd-5a6a-9633-9e2c0a2b740a")?;
    let reference = ConfigurationValue::Reference {
        resource: ResourceId::try_new("environment")?,
        key: "env:COUNT".into(),
        secret: false,
    };
    let specification = factory.specification_from_config(
        id.clone(),
        ConfigurationValue::Object(BTreeMap::from([
            (Arc::from("count"), reference.clone()),
            (
                Arc::from("ports"),
                json!({"out": {"format": ALTERNATIVE_FORMAT}}).into(),
            ),
        ])),
    )?;
    assert_eq!(specification.configuration["count"], reference);
    assert_eq!(
        specification.descriptor.ports()[0].schema(),
        &alternative_descriptor()
    );
    factory.validate(&specification)?;

    let error = factory
        .specification_from_config(
            id,
            ConfigurationValue::Object(BTreeMap::from([(
                Arc::from("ports"),
                ConfigurationValue::Object(BTreeMap::from([(Arc::from("out"), reference)])),
            )])),
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("configuration field ports.out determines the component's ports"),
        "{error}"
    );
    Ok(())
}

/// A manifest whose primary designation names a port that does not exist.
struct InvalidPrimary;

impl sdk::Factory for InvalidPrimary {
    /// Every field described (fixture).
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            {
                sdk::config::PublishedDetails {
                    fields: sdk::Factory::metadata(self)
                        .configuration
                        .fields
                        .into_keys()
                        .map(|name| {
                            let details = sdk::config::PublishedFieldDetails {
                                description: format!("Fixture field {name}."),
                                ..Default::default()
                            };
                            (name, details)
                        })
                        .collect(),
                }
            },
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> FactoryMetadata {
        let mut metadata = sdk::Factory::metadata(&FormatFactory);
        metadata.capabilities.primary_ports =
            PortPrimaries::new(None, Some(PortId::try_new("missing").unwrap()));
        metadata
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        control: sdk::ControlSender,
        services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        sdk::Factory::create(&FormatFactory, request, control, services)
    }
}

#[test]
fn invalid_primary_designation_is_rejected_at_export() {
    let exported = sdk::PluginDefinition::new(
        "test/invalid-primary",
        "1",
        vec![Arc::new(InvalidPrimary)],
        vec![
            GraphChangeCodec::schema(),
            Arc::new(Schema::new(alternative_descriptor(), Arc::new(NoRecords))),
        ],
    )
    .and_then(sdk::__host::ExportedPlugin::new);
    assert!(exported.is_err());
}
