// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only cdylib: recovery, consumer-progress and processing fixtures.
//! Includes a synthetic query-owned bootstrap provider, not production plugin registration.

mod native_bootstrap;
mod native_consumer;
mod native_consumer_progress;
mod native_deprovision;
mod native_durable_source;
mod native_input_bindings;
mod native_processing;

use drasi_computation_plugin_sdk::{self as sdk, Factory};
use drasi_lib::computation::v1::*;
use std::sync::Arc;

sdk::export_computation_plugin!(sdk::PluginDefinition::new(
    "fixture/native-recovery",
    env!("CARGO_PKG_VERSION"),
    vec![
        Arc::new(native_consumer::Factory(sdk::ConsumerMode::External)) as Arc<dyn Factory>,
        Arc::new(native_consumer::Factory(sdk::ConsumerMode::Transactional)),
        Arc::new(native_deprovision::Factory),
        Arc::new(native_durable_source::Factory),
        Arc::new(native_input_bindings::Factory),
        Arc::new(native_input_bindings::ConsumerFactory),
        Arc::new(native_input_bindings::TransactionalFactory),
        Arc::new(native_processing::Factory),
    ]
    .into_iter()
    .chain(native_consumer_progress::factories())
    .collect(),
    vec![GraphChangeCodec::schema()],
)
.and_then(|definition| definition.with_bootstrap_factories(vec![
    Arc::new(native_bootstrap::Factory { progress: false }),
    Arc::new(native_bootstrap::Factory { progress: true }),
])));
