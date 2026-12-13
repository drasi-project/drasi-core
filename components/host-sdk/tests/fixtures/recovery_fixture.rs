// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only cdylib: recovery, position-policy and processing fixtures.
//! Includes a synthetic query-owned bootstrap provider, not production plugin registration.

mod bootstrap_fixture;
mod delivery_reaction_fixture;
mod deprovision_fixture;
mod durable_source_fixture;
mod input_bindings_fixture;
mod position_policy_fixture;
mod processing_fixture;

use drasi_lib::graph::*;
use drasi_plugin_sdk::{self as sdk, Factory};
use std::sync::Arc;

sdk::export_plugin!(sdk::PluginDefinition::new(
    "fixture/plugin-recovery",
    env!("CARGO_PKG_VERSION"),
    vec![
        Arc::new(delivery_reaction_fixture::Factory(
            sdk::DeliveryReactionMode::External
        )) as Arc<dyn Factory>,
        Arc::new(delivery_reaction_fixture::Factory(
            sdk::DeliveryReactionMode::Transactional
        )),
        Arc::new(deprovision_fixture::Factory),
        Arc::new(durable_source_fixture::Factory),
        Arc::new(input_bindings_fixture::Factory),
        Arc::new(input_bindings_fixture::SubscriberFactory),
        Arc::new(input_bindings_fixture::TransactionalFactory),
        Arc::new(processing_fixture::Factory),
    ]
    .into_iter()
    .chain(position_policy_fixture::factories())
    .collect(),
    vec![GraphChangeCodec::schema()],
)
.and_then(|definition| definition.with_bootstrap_factories(vec![
    Arc::new(bootstrap_fixture::Factory { progress: false }),
    Arc::new(bootstrap_fixture::Factory { progress: true }),
])));
