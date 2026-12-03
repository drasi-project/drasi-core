// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::plugins::config::ValueType;

struct ConfigurationFactory(TestFactory);

impl sdk::Factory for ConfigurationFactory {
    fn describe(
        &self,
        _request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        Ok(drasi_plugin_sdk::contracts::ComponentDescription::undeclared())
    }
    fn metadata(&self) -> FactoryMetadata {
        sdk::Factory::metadata(&self.0)
    }
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            sdk::config::Schema::new([sdk::config::Field::new(
                "count",
                ValueType::Integer,
                false,
                "Number of events.",
            )
            .default(2)
            .minimum(0)
            .maximum(4)])
            .details(),
        )
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        control: sdk::ControlSender,
        services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        sdk::Factory::create(&self.0, request, control, services)
    }
}

fn exported() -> &'static sdk::__host::ExportedPlugin {
    static EXPORT: std::sync::OnceLock<sdk::__host::ExportedPlugin> = std::sync::OnceLock::new();
    EXPORT.get_or_init(|| {
        sdk::__host::ExportedPlugin::new(
            sdk::PluginDefinition::new(
                "test/configuration",
                "1",
                vec![Arc::new(ConfigurationFactory(TestFactory {
                    role: ComponentRole::Source,
                    name: "test/described-source",
                    controlled: false,
                    transactional: false,
                }))],
                vec![GraphChangeCodec::schema()],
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
unsafe extern "C" fn configuration() -> *const abi::configuration::ConfigurationMetadata {
    exported().configuration()
}
unsafe extern "C" fn entry(out: *mut abi::PluginHandle) -> abi::Status {
    sdk::__host::transport::status_boundary(|| unsafe { exported().entry(out) })
}
unsafe extern "C" fn incompatible_configuration() -> *const abi::configuration::ConfigurationMetadata
{
    let mut header = abi::Header::new::<abi::configuration::ConfigurationMetadata>();
    header.size += 1;
    Box::into_raw(Box::new(abi::configuration::ConfigurationMetadata {
        header,
        manifest: abi::BorrowedBytes::new(br#"{"version":1,"factories":[]}"#),
    }))
}

#[test]
fn configuration_extension_enriches_discovery_and_validates_before_construction(
) -> anyhow::Result<()> {
    let plugin = unsafe {
        PluginLibrary::from_entry_points(
            metadata,
            entry,
            crate::plugins::EntryPoints {
                configuration: Some(configuration),
                ..crate::plugins::tests::foreign_entry_points()
            },
        )?
    };
    let factory = &plugin.factories()[0];
    assert!(factory.configuration_details().is_some());
    let schema = factory.configuration_schema();
    assert_eq!(schema["properties"]["count"]["default"], 2);
    assert_eq!(schema["properties"]["count"]["maximum"], 4);
    assert!(factory
        .specification(
            ComponentId::try_new("85e5f698-5a7c-51f4-8fe4-7ed2f3aa670e")?,
            json!({"count":5})
        )
        .is_err());
    assert!(factory
        .create_component(
            ComponentId::try_new("85e5f698-5a7c-51f4-8fe4-7ed2f3aa670e")?,
            json!({"count":5})
        )
        .is_err());
    factory.create_component(
        ComponentId::try_new("85e5f698-5a7c-51f4-8fe4-7ed2f3aa670e")?,
        json!({"count":4}),
    )?;
    Ok(())
}

#[test]
fn old_entry_points_keep_the_original_metadata_contract() -> anyhow::Result<()> {
    let plugin = unsafe {
        PluginLibrary::from_entry_points(
            metadata,
            entry,
            crate::plugins::tests::foreign_entry_points(),
        )?
    };
    let factory = &plugin.factories()[0];
    assert!(factory.configuration_details().is_none());
    assert!(factory.configuration_schema()["properties"]["count"]
        .get("maximum")
        .is_none());
    factory.specification(
        ComponentId::try_new("7901ce5e-2a32-551d-a6d2-71bc91a9af4c")?,
        json!({"count":5}),
    )?;
    // New plugins still validate their own description if an older host does not.
    assert!(factory
        .create_component(
            ComponentId::try_new("7901ce5e-2a32-551d-a6d2-71bc91a9af4c")?,
            json!({"count":5})
        )
        .is_err());
    let base = serde_json::to_value(plugin.metadata())?;
    assert!(base["factories"][0]["configuration"]["fields"]["count"]
        .get("description")
        .is_none());
    Ok(())
}

#[test]
fn malformed_configuration_table_is_refused() {
    let result = unsafe {
        PluginLibrary::from_entry_points(
            metadata,
            entry,
            crate::plugins::EntryPoints {
                configuration: Some(incompatible_configuration),
                ..crate::plugins::tests::foreign_entry_points()
            },
        )
    };
    let error = result.err().expect("invalid extension rejected");
    assert!(error
        .to_string()
        .contains("configuration description extension"));
}
