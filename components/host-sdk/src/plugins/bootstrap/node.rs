// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bootstrap factories as graph bootstrap provider nodes.
//!
//! Every bootstrap factory a plugin publishes is registered as a
//! [`ComponentRole::BootstrapProvider`] component factory. The node has one
//! bootstrap output, [`BOOTSTRAP_PROVIDER_OUTPUT_PORT`], connected to a
//! source's bootstrap input (the source relays its subscribers' sessions) or
//! directly to a continuous model or query as its exclusive local provider.
//!
//! The node's description is the plugin's pure declaration of the provider's
//! bootstrap output (completion, pairing protocol, element namespace and
//! identity), forwarded unchanged; the graph checks the provider's edge
//! against it when the edge binds. The Host reads none of the provider's
//! configuration.
//!
//! Each session creates its own provider for the requesting
//! component, `BootstrapRequest::origin`, with that request's declared labels.
//! A provider serving a source's namespace serves the source that relays its
//! sessions (`BootstrapRequest::subscriber`), or, connected to a query, the
//! single source that query reads, with that source's output stream: the
//! graph relation, never a configuration key. A paired factory's provider
//! is opened from that source's coordinator, bound to the origin's actual
//! progress owner. Any other factory declaring source progress receives the
//! origin's progress from the node's `source_progress` dependency, which lists
//! one progress resource per bootstrapping query.

use crate::plugins::{PluginBootstrapFactory, PluginSourceBootstrapResource};
use async_trait::async_trait;
use drasi_lib::graph::served_source;
use drasi_lib::graph::{
    BootstrapProviderComponent, BootstrapProviderFactory, ComponentCreationError,
    ComponentDescriptor, ComponentFactory, ComponentId, ComponentRole, ComponentSpecification,
    ConfigurationValue, ConstructedComponent, ConstructionContext, FactoryDescriptor,
    GraphChangeCodec, OutputCatalogue, PipeRequirements, PortDescriptor, PortDirection, PortId,
    QuerySourceProgress, QuerySourceProgressResource, ResourcePurpose, ResourceRequirement,
    BOOTSTRAP_PROVIDER_OUTPUT_PORT,
};
use drasi_plugin_sdk::{BootstrapSession, ElementNamespace, ServedSource};
use std::{any::TypeId, collections::BTreeMap, sync::Arc};

pub(crate) const SOURCE_PROGRESS: &str = "source_progress";

/// A graph component factory for one bootstrap factory.
pub struct PluginBootstrapNodeFactory {
    factory: Arc<PluginBootstrapFactory>,
    descriptor: FactoryDescriptor,
}

impl PluginBootstrapNodeFactory {
    pub fn new(factory: Arc<PluginBootstrapFactory>) -> Self {
        let metadata = factory.metadata();
        let mut dependencies = BTreeMap::new();
        if metadata.source_progress && !factory.requires_source_bootstrap() {
            dependencies.insert(
                Arc::from(SOURCE_PROGRESS),
                ResourceRequirement {
                    purpose: ResourcePurpose::Checkpoint,
                    minimum: 1,
                    maximum: None,
                    concrete_type: Some(TypeId::of::<QuerySourceProgressResource>()),
                },
            );
        }
        let descriptor = FactoryDescriptor {
            implementation: metadata.implementation.clone(),
            role: ComponentRole::BootstrapProvider,
            configuration_version: metadata.configuration_version,
            configuration: crate::plugins::runtime_configuration_schema(&metadata.configuration),
            dependencies,
        };
        Self {
            factory,
            descriptor,
        }
    }

    pub fn bootstrap_factory(&self) -> &Arc<PluginBootstrapFactory> {
        &self.factory
    }

    /// The node's component descriptor: a single bootstrap output.
    pub fn component_descriptor(id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
        Ok(ComponentDescriptor::try_new(
            id,
            vec![PortDescriptor::bootstrap(
                PortId::try_new(BOOTSTRAP_PROVIDER_OUTPUT_PORT)?,
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?)
    }
}

#[async_trait]
impl ComponentFactory for PluginBootstrapNodeFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    /// The plugin's published schema, with each setting's description.
    fn configuration_json_schema(&self) -> serde_json::Value {
        let metadata = self.factory.metadata();
        crate::plugins::config::json_schema(&metadata.configuration, Some(&metadata.details))
    }

    fn pairs_with_source(&self) -> bool {
        self.factory.requires_source_bootstrap()
    }

    /// The plugin's own declaration for this configuration, on the node's
    /// bootstrap output; a provider claims nothing (its pairing is a
    /// relational fact). A bootstrap provider's own rules are those of its
    /// pure describer, which reads only its configuration. Its fingerprints
    /// are computed from its schema's change marks, secrets as placeholders.
    fn declare(
        &self,
        request: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        let configuration = serde_json::to_value(request.configuration)?;
        let output = self
            .factory
            .describe(&configuration)
            .map_err(|error| drasi_contracts::ConfigurationRefusal::from_error(&error))?;
        let metadata = self.factory.metadata();
        let mut declaration = drasi_lib::graph::InstanceDeclaration::new(
            BootstrapProviderComponent::declared_description(
                &request.specification.descriptor,
                output,
            ),
        );
        declaration.fingerprints = Some(drasi_plugin_sdk::config::fingerprints(
            &metadata.configuration,
            metadata.fingerprint_version,
            &configuration,
            request.unresolved,
        ));
        Ok(declaration)
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let (_, configuration) = crate::plugins::factory::stored_configuration(
            &self.factory.metadata().configuration,
            None,
            &self.descriptor.configuration,
            None,
            configuration,
        )?;
        Ok(ComponentSpecification {
            descriptor: Self::component_descriptor(id)?,
            role: ComponentRole::BootstrapProvider,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }

    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
        anyhow::ensure!(
            specification.implementation == self.descriptor.implementation
                && specification.configuration_version == self.descriptor.configuration_version
                && specification.role == ComponentRole::BootstrapProvider
                && specification.completion.is_none(),
            "bootstrap provider implementation, version or role mismatch"
        );
        anyhow::ensure!(
            specification
                .dependencies
                .keys()
                .all(|name| self.descriptor.dependencies.contains_key(name)),
            "bootstrap provider declares an unsupported dependency"
        );
        for (name, requirement) in &self.descriptor.dependencies {
            let count = specification.dependencies.get(name).map_or(0, Vec::len);
            anyhow::ensure!(
                count >= requirement.minimum
                    && requirement.maximum.is_none_or(|maximum| count <= maximum),
                "bootstrap provider requires {}{} '{name}' resource(s)",
                requirement.minimum,
                requirement
                    .maximum
                    .map_or_else(|| "+".to_string(), |maximum| format!("..{maximum}")),
            );
        }
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        self.validate(&context.specification)
            .map_err(ComponentCreationError::terminal)?;
        let progress: BTreeMap<ComponentId, Arc<QuerySourceProgress>> =
            if self.descriptor.dependencies.contains_key(SOURCE_PROGRESS) {
                context
                    .resources::<QuerySourceProgressResource>(SOURCE_PROGRESS)
                    .map_err(ComponentCreationError::terminal)?
                    .into_iter()
                    .map(|resource| {
                        anyhow::ensure!(
                            resource.0.graph_id() == context.graph_id.as_ref(),
                            "bootstrap progress belongs to another graph"
                        );
                        Ok((resource.0.query_id().clone(), resource.0.clone()))
                    })
                    .collect::<anyhow::Result<_>>()
                    .map_err(ComponentCreationError::terminal)?
            } else {
                BTreeMap::new()
            };
        let paired = self.factory.requires_source_bootstrap();
        let description = context
            .declare(self)
            .map_err(ComponentCreationError::terminal)?
            .relations;
        let serves_source =
            description
                .bootstrap_output(&PortId::try_new(BOOTSTRAP_PROVIDER_OUTPUT_PORT).map_err(
                    |error| ComponentCreationError::terminal(anyhow::Error::from(error)),
                )?)
                .namespace
                == ElementNamespace::ServedSource;
        let configuration = serde_json::to_value(context.configuration())
            .map_err(ComponentCreationError::terminal)?;
        let scope = drasi_plugin_sdk::wire::Scope {
            instance_id: context.instance_id.to_string(),
            graph_id: context.graph_id.to_string(),
            generation: context.generation.0,
        };
        let factory = self.factory.clone();
        let running = context.output_catalogue().clone();
        let requires_progress = self.factory.metadata().source_progress;
        let sessions: BootstrapProviderFactory = Arc::new(move |request| {
            let origin = request.origin().clone();
            let labels = request.labels.clone();
            if paired {
                let source = PluginSourceBootstrapResource::registered(
                    &scope.instance_id,
                    &scope.graph_id,
                    &request.subscriber,
                    Some(&running),
                )
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "paired bootstrap provider must be connected to the bootstrap input of a \
                         coordination-capable source; '{}' is not one",
                        request.subscriber
                    )
                })?;
                let owner = source.owner_for(&origin).ok_or_else(|| {
                    anyhow::anyhow!(
                        "source '{}' has no progress for bootstrap subscriber '{origin}'",
                        request.subscriber
                    )
                })?;
                // Only a coordinator that answers catch-up requests gets one;
                // any other provider fails the session typed as unsupported.
                let catch_up_after = request
                    .catch_up_after
                    .as_deref()
                    .filter(|_| source.catches_up())
                    .cloned();
                let provider = factory.create_paired_catch_up_provider(
                    origin,
                    configuration.clone(),
                    scope.clone(),
                    owner,
                    source,
                    labels,
                    catch_up_after,
                )?;
                return Ok(provider as Arc<dyn drasi_lib::graph::SubscriberBootstrapProvider>);
            }
            let progress = if requires_progress {
                Some(progress.get(&origin).cloned().ok_or_else(|| {
                    anyhow::anyhow!(
                        "bootstrap provider has no source progress for subscriber '{origin}'"
                    )
                })?)
            } else {
                None
            };
            // The source the subscriber relays for, or the single source it
            // reads: the rule the graph applied when it bound this edge.
            let served = if serves_source {
                Some(served(&running, &request.subscriber)?)
            } else {
                None
            };
            let provider = factory.create_subscriber_provider(
                origin,
                configuration.clone(),
                scope.clone(),
                progress,
                BootstrapSession::new(served, labels),
            )?;
            Ok(provider as Arc<dyn drasi_lib::graph::SubscriberBootstrapProvider>)
        });
        let component = BootstrapProviderComponent::with_descriptor(
            context.specification.descriptor.clone(),
            sessions,
        )
        .map_err(ComponentCreationError::terminal)?
        .with_description(description);
        let component = if self.factory.metadata().independent_state {
            component
                .with_independent_read(
                    PortId::try_new(BOOTSTRAP_PROVIDER_OUTPUT_PORT)
                        .map_err(ComponentCreationError::terminal)?,
                )
                .map_err(ComponentCreationError::terminal)?
        } else {
            component
        };
        Ok(ConstructedComponent::bootstrap_provider(Box::new(
            component,
        )))
    }
}

/// The source whose namespace a provider connected to `subscriber` serves, and
/// its stream, from the running graph's declared relations.
fn served(running: &OutputCatalogue, subscriber: &ComponentId) -> anyhow::Result<ServedSource> {
    let graph = running.desired_graph();
    let (source, stream) = served_source(
        subscriber,
        |id| graph.nodes.iter().find(|node| node.descriptor.id() == id),
        graph.edges.iter().map(|edge| &edge.definition),
    )
    .ok_or_else(|| {
        anyhow::anyhow!(
            "bootstrap subscriber '{subscriber}' neither relays for a source nor reads a single \
             source stream"
        )
    })?;
    Ok(ServedSource { source, stream })
}
