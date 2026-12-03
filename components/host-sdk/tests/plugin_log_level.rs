// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `plugins::set_max_log_level` changes the level of a library that is
//! already loaded: its records are filtered inside the library at the new
//! level. This target installs its own process-wide logger and changes the
//! process's level, so it is a separate test binary.

#[path = "common/hooks.rs"]
mod hooks;

use anyhow::{Context, Result};
use drasi_contracts::{InputBinding, OutputEndpoint};
use drasi_core::models::{Element, ElementMetadata, ElementPropertyMap, ElementReference};
use drasi_host_sdk::plugins::{self, PluginLibrary};
use drasi_lib::graph::*;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const REACTION_ID: &str = "00000000-0000-0000-0000-0000000007b1";
const SOURCE_ID: &str = "00000000-0000-0000-0000-0000000007b2";

static RECORDS: Mutex<Vec<(log::Level, String)>> = Mutex::new(Vec::new());

struct HostLogger;

impl log::Log for HostLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        if record.target() == "drasi.log" {
            RECORDS
                .lock()
                .expect("records")
                .push((record.level(), record.args().to_string()));
        }
    }
    fn flush(&self) {}
}

fn take_records() -> Vec<(log::Level, String)> {
    std::mem::take(&mut *RECORDS.lock().expect("records"))
}

fn library(package: &str) -> Result<Arc<PluginLibrary>> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .context("workspace")?
        .to_owned();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("target"));
    let target = if target.is_absolute() {
        target
    } else {
        workspace.join(target)
    };
    let directory = std::env::var_os("DRASI_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("debug/plugins"));
    let path = directory.join(format!(
        "{}{}{}",
        std::env::consts::DLL_PREFIX,
        package.replace('-', "_"),
        std::env::consts::DLL_SUFFIX,
    ));
    anyhow::ensure!(
        path.is_file(),
        "missing {}; first run make build-test-plugins",
        path.display()
    );
    plugins::load(path).map_err(anyhow::Error::from)
}

fn input(sequence: u64) -> Result<InputEnvelope> {
    let mut properties = ElementPropertyMap::new();
    properties.insert(
        "name",
        drasi_core::models::ElementValue::String("Alice".into()),
    );
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(SOURCE_ID, &format!("change-{sequence}")),
            labels: Arc::from([Arc::from("Item")]),
            effective_from: sequence,
        },
        properties,
    };
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_changes(
            &[drasi_core::models::SourceChange::Insert { element }],
            StreamId::try_new("source/out")?,
            sequence,
            None,
        )?,
    })
}

#[tokio::test(flavor = "current_thread")]
async fn a_loaded_library_follows_host_level_changes_after_load() -> Result<()> {
    log::set_logger(&HostLogger).expect("test host logger");
    log::set_max_level(log::LevelFilter::Warn);
    let plugin = library("drasi-reaction-log")?;
    let factory = &plugin.factories()[0];
    let inputs = if factory.metadata().capabilities.binds_inputs {
        vec![InputBinding {
            input_port: PortId::try_new("in")?,
            output: OutputEndpoint::new(ComponentId::try_new(SOURCE_ID)?, PortId::try_new("out")?),
            stream: StreamId::try_new("source/out")?,
        }]
    } else {
        Vec::new()
    };
    let mut reaction = factory.create_component_with_inputs(
        ComponentId::try_new(REACTION_ID)?,
        json!({"outputs": {"items": {"component": SOURCE_ID, "port": "out"}}}),
        inputs,
    )?;
    reaction.initialize(&hooks::initialize_ctx()).await?;
    reaction.start(&hooks::start_ctx()).await?;

    // Loaded at Warn: the reaction's Info output is filtered inside the library.
    reaction.handle(input(1)?).await?;
    assert!(take_records().is_empty());

    plugins::set_max_log_level(log::LevelFilter::Info)?;
    assert_eq!(log::max_level(), log::LevelFilter::Info);
    reaction.handle(input(2)?).await?;
    let records = take_records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].0, log::Level::Info);
    assert!(records[0].1.contains("change-2"), "{records:?}");

    plugins::set_max_log_level(log::LevelFilter::Warn)?;
    reaction.handle(input(3)?).await?;
    assert!(take_records().is_empty());

    reaction.stop(&hooks::stop_ctx()).await?;
    Ok(())
}
