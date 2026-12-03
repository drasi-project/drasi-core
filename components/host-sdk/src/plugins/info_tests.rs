// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

const SOURCE: &str = "test/presented-source";

fn exported() -> &'static sdk::__host::ExportedPlugin {
    static EXPORT: std::sync::OnceLock<sdk::__host::ExportedPlugin> = std::sync::OnceLock::new();
    EXPORT.get_or_init(|| {
        sdk::__host::ExportedPlugin::new(
            sdk::PluginDefinition::new(
                "test/info",
                "1",
                vec![Arc::new(TestFactory {
                    role: ComponentRole::Source,
                    name: SOURCE,
                    controlled: false,
                    transactional: false,
                })],
                vec![GraphChangeCodec::schema()],
            )
            .and_then(|definition| {
                definition.with_factory_presentation(
                    SOURCE,
                    sdk::Presentation::new().with_display_name("Presented source"),
                )
            })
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
unsafe extern "C" fn info() -> *const abi::info::PluginInfo {
    exported().info()
}

fn table(manifest: &'static [u8]) -> *const abi::info::PluginInfo {
    Box::into_raw(Box::new(abi::info::PluginInfo {
        header: abi::Header::new::<abi::info::PluginInfo>(),
        manifest: abi::BorrowedBytes::new(manifest),
    }))
}
unsafe extern "C" fn incompatible_info() -> *const abi::info::PluginInfo {
    let table = table(b"{}").cast_mut();
    unsafe { (*table).header.size += 1 };
    table
}
unsafe extern "C" fn malformed_info() -> *const abi::info::PluginInfo {
    table(br#"{"version":1}"#)
}
unsafe extern "C" fn undeclared_info() -> *const abi::info::PluginInfo {
    let mut implementation = ImplementationIdentity::try_new("test/undeclared", "1").unwrap();
    implementation.plugin = Some(drasi_contracts::PluginIdentity {
        id: "test/info".into(),
        version: "1".into(),
    });
    let info = sdk::PluginInfo {
        factories: vec![sdk::FactoryPresentation {
            implementation,
            presentation: sdk::Presentation::new().with_display_name("Undeclared"),
        }],
        ..Default::default()
    };
    table(Box::leak(
        serde_json::to_vec(&info).unwrap().into_boxed_slice(),
    ))
}

#[test]
fn info_extension_presents_factories_and_build_provenance() -> anyhow::Result<()> {
    let plugin = unsafe {
        PluginLibrary::from_entry_points(
            metadata,
            entry,
            crate::plugins::EntryPoints {
                info: Some(info),
                ..crate::plugins::tests::foreign_entry_points()
            },
        )?
    };
    let implementation = &plugin.factories()[0].metadata().implementation;
    assert_eq!(
        plugin
            .factory_presentation(implementation)
            .and_then(|presentation| presentation.display_name.as_deref()),
        Some("Presented source")
    );
    let build = plugin.build_info().expect("build info");
    assert_eq!(build.sdk_version, sdk::BuildInfo::sdk().sdk_version);
    Ok(())
}

#[test]
fn libraries_with_empty_info_load_without_presentation() -> anyhow::Result<()> {
    let plugin = unsafe {
        PluginLibrary::from_entry_points(
            metadata,
            entry,
            crate::plugins::tests::foreign_entry_points(),
        )?
    };
    assert!(plugin.presentation().is_none());
    let kinds = crate::PluginRegistry::new().register_plugin(plugin)?;
    assert!(kinds.iter().all(|kind| kind.display_name.is_none()));
    Ok(())
}

#[test]
fn malformed_info_is_refused() {
    for (extension, expected) in [
        (
            incompatible_info as abi::ExtensionFn<abi::info::PluginInfo>,
            "invalid plugin information extension",
        ),
        (malformed_info, "invalid plugin information"),
        (undeclared_info, "undeclared factory test/undeclared"),
    ] {
        let error = unsafe {
            PluginLibrary::from_entry_points(
                metadata,
                entry,
                crate::plugins::EntryPoints {
                    info: Some(extension),
                    ..crate::plugins::tests::foreign_entry_points()
                },
            )
        }
        .err()
        .expect("malformed information refused");
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }
}
