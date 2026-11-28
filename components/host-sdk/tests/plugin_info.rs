// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Plugin presentation, build provenance and kind listings of the
//! computation-family plugins, linked in process and loaded from a built
//! library (see `make build-test-plugins`).

use anyhow::Result;
use drasi_computation_contracts::GraphChangeCodec;
use drasi_computation_plugin_sdk::{PluginDefinition, Presentation};
use drasi_host_sdk::computation::NativePlugin;
use drasi_host_sdk::plugin_types::PluginCategory;
use drasi_host_sdk::PluginRegistry;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn definition() -> Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        "test/presented",
        "1.2.3",
        vec![Arc::new(drasi_computation_source_http::HttpSourceFactory)],
        vec![Arc::new(
            drasi_computation_bootstrap_http::HttpBootstrapFactory,
        )],
        vec![GraphChangeCodec::schema()],
    )?
    .with_presentation(
        Presentation::new()
            .with_display_name("Presented HTTP")
            .with_description("HTTP source and bootstrap for presentation tests.")
            .with_icon("https://example.com/http.svg"),
    )?
    .with_factory_presentation(
        drasi_computation_source_http::HTTP_SOURCE,
        Presentation::new().with_display_name("HTTP source"),
    )
}

#[test]
fn linked_plugins_list_every_kind_with_presentation_and_build_info() -> Result<()> {
    let plugin = NativePlugin::from_definition(definition()?)?;
    let build = plugin.build_info().expect("SDK plugins publish build info");
    assert!(!build.git_commit.is_empty() && !build.build_timestamp.is_empty());
    assert!(!build.sdk_version.is_empty());
    assert!(build.core_version.is_some());
    assert_eq!(
        plugin
            .presentation()
            .and_then(|presentation| presentation.display_name.as_deref()),
        Some("Presented HTTP")
    );

    let mut registry = PluginRegistry::new();
    let kinds = registry.register_computation_plugin(plugin)?;
    assert_eq!(kinds, registry.computation_kinds());
    let source = kinds
        .iter()
        .find(|kind| kind.kind == drasi_computation_source_http::HTTP_SOURCE)
        .expect("component kind listed");
    assert_eq!(source.category, PluginCategory::Computation);
    assert_eq!(source.display_name.as_deref(), Some("HTTP source"));
    // Unset factory fields fall back to the plugin's presentation.
    assert_eq!(source.icon.as_deref(), Some("https://example.com/http.svg"));
    let bootstrap = kinds
        .iter()
        .find(|kind| kind.kind == drasi_computation_bootstrap_http::HTTP_BOOTSTRAP)
        .expect("bootstrap kind listed");
    assert_eq!(bootstrap.category, PluginCategory::Bootstrap);
    assert_eq!(bootstrap.config_version, "1");
    assert_eq!(bootstrap.display_name.as_deref(), Some("Presented HTTP"));
    assert_eq!(
        bootstrap.description.as_deref(),
        Some("HTTP source and bootstrap for presentation tests.")
    );
    let json = serde_json::to_value(bootstrap)?;
    assert_eq!(json["displayName"], "Presented HTTP");
    Ok(())
}

#[test]
fn presentation_must_name_a_declared_factory() -> Result<()> {
    let error = definition()?
        .with_factory_presentation(
            "test/undeclared",
            Presentation::new().with_display_name("Missing"),
        )
        .err()
        .expect("undeclared factory refused");
    assert!(error.to_string().contains("undeclared factory"));
    assert!(definition()?
        .with_presentation(Presentation::new().with_display_name("bad\u{0}name"))
        .is_err());
    Ok(())
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace")
        .to_owned()
}

/// A staged computation-family library; see `make build-test-plugins`.
fn staged(package: &str) -> Result<PathBuf> {
    let target = match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => workspace().join(path),
        None => workspace().join("target"),
    };
    let path = std::env::var_os("DRASI_NATIVE_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("debug/plugins"))
        .join(format!(
            "{}{}{}",
            std::env::consts::DLL_PREFIX,
            package.replace('-', "_"),
            std::env::consts::DLL_SUFFIX
        ));
    anyhow::ensure!(
        path.is_file(),
        "missing plugin library at {}; run make build-test-plugins (or set DRASI_NATIVE_PLUGIN_DIR)",
        path.display()
    );
    Ok(path)
}

#[test]
fn loaded_library_reports_build_provenance_and_bootstrap_kinds() -> Result<()> {
    let path = staged("drasi-computation-source-mock")?;
    let summary = drasi_host_sdk::scan_plugin_metadata(&path).expect("metadata summary");
    assert!(!summary.git_commit.is_empty(), "{summary:?}");
    assert!(!summary.build_timestamp.is_empty(), "{summary:?}");
    assert!(!summary.core_version.is_empty(), "{summary:?}");

    let plugin = drasi_host_sdk::computation::load(&path)?;
    let build = plugin.build_info().expect("build info");
    assert_eq!(build.git_commit, summary.git_commit);
    assert_eq!(build.build_timestamp, summary.build_timestamp);
    assert_eq!(build.sdk_version, summary.sdk_version);
    let mut registry = PluginRegistry::new();
    let kinds = registry.register_computation_plugin(plugin)?;
    assert!(kinds
        .iter()
        .any(|kind| kind.category == PluginCategory::Bootstrap
            && kind.kind == "drasi.standard/mock-bootstrap"));
    assert!(kinds
        .iter()
        .any(|kind| kind.category == PluginCategory::Computation
            && kind.kind == "drasi.standard/mock"));
    Ok(())
}
