// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only cdylib: recovery, consumer-progress and processing fixtures.
//! Includes a synthetic query-owned bootstrap provider, not production plugin registration.

mod bootstrap_fixture;
mod consumer_fixture;
mod consumer_progress_fixture;
mod deprovision_fixture;
mod durable_source_fixture;
mod input_bindings_fixture;
mod processing_fixture;

use drasi_lib::computation::v1::*;
use drasi_plugin_sdk::{self as sdk, Factory};
use std::sync::Arc;

sdk::export_computation_plugin!(sdk::PluginDefinition::new(
    "fixture/plugin-recovery",
    env!("CARGO_PKG_VERSION"),
    vec![
        Arc::new(consumer_fixture::Factory(sdk::ConsumerMode::External)) as Arc<dyn Factory>,
        Arc::new(consumer_fixture::Factory(sdk::ConsumerMode::Transactional)),
        Arc::new(deprovision_fixture::Factory),
        Arc::new(durable_source_fixture::Factory),
        Arc::new(input_bindings_fixture::Factory),
        Arc::new(input_bindings_fixture::ConsumerFactory),
        Arc::new(input_bindings_fixture::TransactionalFactory),
        Arc::new(processing_fixture::Factory),
    ]
    .into_iter()
    .chain(consumer_progress_fixture::factories())
    .collect(),
    vec![GraphChangeCodec::schema()],
)
.and_then(|definition| definition.with_bootstrap_factories(vec![
    Arc::new(bootstrap_fixture::Factory { progress: false }),
    Arc::new(bootstrap_fixture::Factory { progress: true }),
])));
