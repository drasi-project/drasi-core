// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! GitHub source (`drasi.source/github`, factory [`GitHubSourceFactory`]).
//!
//! The source turns GitHub's webhook deliveries and its REST API into the
//! GitHub domain model (`DOMAIN-MODEL.md`): each issue, pull request,
//! review, check run and workflow run is one node keyed by its GitHub ID,
//! and each delivery is an event node about the object it names.
//!
//! - **Admission.** Its own HTTP listener verifies `X-Hub-Signature-256` in
//!   constant time, limits the body, ignores repositories it does not serve,
//!   and commits each delivery (its event node, its ID and the reads it calls
//!   for) to the source's journal before answering 2xx; a failed write
//!   answers 5xx, so GitHub records the failure.
//! - **Reads.** Deliveries are signals: the source reads the object's current
//!   state from the REST API, one read at a time per object, so late or
//!   repeated deliveries never move an object backwards.
//! - **Recovery.** Each configured delivery log is read back to the last
//!   delivery seen, and failed deliveries are admitted; when a log no longer
//!   reaches that far, every served repository is read again.
//! - **Output.** Every change is journaled in a redb file and replayed in
//!   order from where the source's subscribers stand. The paired provider
//!   (`drasi-bootstrap-provider-github`) gives a new subscriber the source's state at
//!   the journal head, and a returning one the records after its position.
//!
//! See `DESIGN.md` and `CONFIGURATION.md` in this crate.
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
pub mod config;
mod coordinator;
mod dispatcher;
mod engine;
mod listener;
mod store;

use anyhow::{Context, Result};
use config::GitHubSourceConfig;
use drasi_plugin_sdk::contracts::{
    definition::RecordNamespace, BootstrapCoordination, Capability, Claim, ComponentDescriptor,
    ComponentId, GraphChangeCodec, InstanceDeclaration, KindCapabilities, PipeRequirements,
    PortDescriptor, PortDirection, PortId,
};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    HostServices, PluginDefinition, PluginSourceBootstrapCoordinator, ServiceBindings,
    SourceBootstrapCoordination, SourceBootstrapProgress,
};
use std::sync::Arc;

pub use component::GitHubSource;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The source's factory kind.
pub const GITHUB_KIND: &str = "drasi.source/github";

/// Creates [`GITHUB_KIND`] sources.
pub struct GitHubSourceFactory;

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(GitHubSourceFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

/// The source's one output port.
fn ports() -> Vec<PortDescriptor> {
    vec![PortDescriptor::new(
        PortId::output(),
        PortDirection::Output,
        GraphChangeCodec::schema().descriptor().clone(),
        PipeRequirements::default(),
    )]
}

/// The descriptor of a source with `id`.
pub(crate) fn describe(id: ComponentId) -> Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(id, ports())?)
}

/// What every GitHub source provides and requires: it keeps a journal and
/// its output restarts from its subscribers' positions, which must be
/// durable; it may require an identity provider for its tokens.
fn kind_capabilities() -> KindCapabilities {
    KindCapabilities::new()
        .with_provides(Claim::component(Capability::Persistence))
        .with_provides(Claim::any_output(Capability::RestartableOutput))
        .with_requires(Claim::slot(Capability::Persistence, "source_progress"))
        .with_requires(Claim::component(Capability::StableComponentIds))
        .with_may_require(Claim::component(Capability::Identity))
}

fn metadata() -> FactoryMetadata {
    FactoryMetadata::source(GITHUB_KIND, &config::definition())
        .with_ports(ports())
        .with_capabilities(Capabilities {
            // Erasing removal deletes the journal file.
            erases_owned_state: true,
            services: HostServices {
                source_progress: true,
                bootstrap_coordination: true,
                // Tokens from the identity provider the source is bound to,
                // unless `token` is configured.
                credentials: true,
                ..HostServices::default()
            },
            // The journal is re-read for a returning subscriber that its
            // paired provider does not catch up.
            reread_check: true,
            ..Capabilities::default()
        })
        .with_record_namespace(RecordNamespace::ComponentId)
        .with_kind_capabilities(kind_capabilities())
}

/// The declaration of a source with `descriptor`: the claims of
/// [`kind_capabilities`] (identity only when the source takes its tokens
/// from a bound identity provider, without a `token`),
/// the domain model's element identities, the coordination its paired
/// providers use (optional: a subscriber without one starts from the live
/// stream), and re-reads of the journal.
fn declaration(request: &DeclareRequest, config: &GitHubSourceConfig) -> InstanceDeclaration {
    let mut declaration = InstanceDeclaration::undeclared()
        .providing(Claim::component(Capability::Persistence))
        .providing_on_outputs(&request.descriptor, Capability::RestartableOutput)
        .requiring(Claim::slot(Capability::Persistence, "source_progress"))
        .requiring(Claim::component(Capability::StableComponentIds));
    if config.token.is_none() && request.bound("identity") {
        declaration = declaration.requiring(Claim::component(Capability::Identity));
    }
    let relations = declaration
        .relations
        .clone()
        .with_element_identity(drasi_github_common::element_identity())
        .with_coordination(BootstrapCoordination {
            protocol: drasi_github_common::coordination_protocol(),
            required: false,
            catch_up: true,
        })
        .with_rereads();
    declaration.with_relations(relations)
}

/// Parses and validates a request. No I/O. The crate's own checks run
/// first, so a value out of range is refused at its setting; the schema's
/// rules after them.
fn parse(request: &CreateRequest) -> Result<GitHubSourceConfig> {
    let config = GitHubSourceConfig::from_value(&request.configuration)?;
    metadata().configuration.validate(&request.configuration)?;
    config::definition()
        .details()
        .validate(&request.configuration)?;
    Ok(config)
}

impl SourceBootstrapCoordination for GitHubSourceFactory {
    fn create_bootstrap_coordinator(
        &self,
        request: &CreateRequest,
        progress: SourceBootstrapProgress,
    ) -> Result<Arc<dyn PluginSourceBootstrapCoordinator>> {
        Ok(Arc::new(coordinator::Coordinator::new(
            request,
            parse(request)?,
            progress,
        )?))
    }
}

impl Factory for GitHubSourceFactory {
    /// Parses the configuration as `create` does, and refuses one with
    /// neither a `token` nor a bound identity provider to issue its tokens.
    fn declare(&self, request: &DeclareRequest) -> Result<InstanceDeclaration> {
        let config = parse(&request.request)?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            config.token.is_some() || request.bound("identity"),
            "token",
            "the GitHub source needs a token, or an identity provider bound to it to issue its tokens",
        )?;
        Ok(declaration(request, &config))
    }

    fn metadata(&self) -> FactoryMetadata {
        metadata()
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
        Some(self)
    }

    /// A source no coordinator constructs: its subscribers start from its
    /// live stream.
    fn create(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let config = parse(request)?;
        let progress = services
            .source_progress
            .context("the GitHub source requires durable source progress from the Host")?;
        let graph = &request
            .scope
            .as_ref()
            .context("the GitHub source requires graph scope")?
            .graph_id;
        anyhow::ensure!(
            graph == progress.reader().graph_id(),
            "the GitHub source's progress belongs to another graph"
        );
        let source = GitHubSource::new(
            describe(request.id.clone())?,
            config,
            progress.reader(),
            services.credentials,
            control,
            Arc::default(),
            None,
        )?;
        Ok(Component::Source(Box::new(source)).into())
    }
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests;
