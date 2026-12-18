// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Continuous Scheduler: reads schedules (`Schedule` nodes) from
//! graph-change records and outputs a fire each time one comes due. Its
//! output holds each schedule's latest fire and, optionally, a status row
//! per schedule.
//!
//! A schedule is a one-time `at` (a local date and time in an IANA zone), an
//! `after` (a duration from the change that set it) or a recurring five-field
//! `cron` pattern in an IANA zone. Times missed while the scheduler was
//! stopped follow a catch-up policy, daylight saving time follows croner's
//! cron rules, and the IANA database is bundled.
//!
//! [`validate_schedule`] checks a schedule's properties exactly as the
//! scheduler checks a `Schedule` node, so an application can refuse an
//! invalid schedule before it writes it.
//!
//! It is one implementation of the shared stateful continuous model runtime:
//! each fire commits with its schedule's advance and the output, unconfirmed
//! output replays after a restart with the same fire IDs, and the scheduler
//! fires again only after downstream confirms its previous output. See the
//! crate README for configuration and semantics. Factory:
//! [`ContinuousSchedulerFactory`], of the kind [`SCHEDULER_KIND`]
//! (`drasi.continuous-model/scheduler`).

#![deny(unused, missing_docs)]
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
mod component;
mod config;
mod recurrence;
mod schedule;
mod state;

#[cfg(test)]
mod tests;

pub use schedule::{validate as validate_schedule, ScheduleError};

use anyhow::Context;
use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec};
use drasi_plugin_sdk::{
    continuous_model::{self, StatefulContinuousModel},
    wire::CreateRequest,
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginDefinition, ServiceBindings,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The continuous model's factory kind.
pub const SCHEDULER_KIND: &str = "drasi.continuous-model/scheduler";

/// Constructs Continuous Scheduler components.
pub struct ContinuousSchedulerFactory;

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(ContinuousSchedulerFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

impl Factory for ContinuousSchedulerFactory {
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let config = component::SchedulerLogic::check(&request.request)?;
        let mut declaration = continuous_model::declare(request)?;
        declaration.relations = declaration
            .relations
            .with_bootstrap_labels(config::bootstrap_labels(&config));
        Ok(declaration)
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(SCHEDULER_KIND, &config::definition())
            .with_capabilities(Capabilities {
                update_modes: vec![ComponentUpdateMode::InPlace],
                ..continuous_model::capabilities(true)
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
            )
            .with_kind_capabilities(continuous_model::kind_capabilities())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        continuous_model::validate_reconstruction(request)?;
        let (logic, settings) = component::SchedulerLogic::create(request)?;
        Ok(
            Component::ContinuousModel(Box::new(StatefulContinuousModel::new(
                request,
                self.metadata().descriptor(request.id.clone())?,
                services
                    .processing
                    .context("the Continuous Scheduler requires host-owned processing")?,
                logic,
                settings,
            )?))
            .into(),
        )
    }
}
