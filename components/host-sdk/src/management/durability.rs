// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The durability shortcut for a source that supports durable admission:
//! `{"enabled": true, "capacity": 10000, "provider": "disk"}` expands into a
//! graph-owned persistent QoS channel with client admission (a `qos` recipe
//! resolved by [`super::HostManagementResources`]), the source's `admission`
//! binding, and QoS pipes on every outgoing edge. The journal belongs to the
//! source: it is removed with it, and an erasing removal deletes its data.

use std::num::NonZeroUsize;

use anyhow::{Context, Result};
use drasi_core::interface::FailureMode;
use drasi_lib::graph::*;
use serde::{Deserialize, Serialize};

// INVARIANT: constant capacity
#[allow(clippy::expect_used)]
fn default_capacity() -> NonZeroUsize {
    NonZeroUsize::new(10_000).expect("constant capacity")
}
fn default_failure_scope() -> FailureMode {
    FailureMode::ProcessRestart
}
fn default_max_producers() -> NonZeroUsize {
    const { NonZeroUsize::new(64).expect("constant producer limit") }
}
fn default_receipts_per_producer() -> NonZeroUsize {
    const { NonZeroUsize::new(128).expect("constant receipt limit") }
}
fn default_retention() -> RetentionPolicy {
    RetentionPolicy::Backpressure
}

/// A source's durability settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceDurability {
    pub enabled: bool,
    /// Events the journal retains (default 10000).
    #[serde(default = "default_capacity")]
    pub capacity: NonZeroUsize,
    /// The host index-provider instance that stores the journal.
    pub provider: String,
    /// The failure the journal must survive (default `processRestart`;
    /// `powerLoss` needs a provider that syncs its commits).
    #[serde(default = "default_failure_scope")]
    pub failure_scope: FailureMode,
    /// `Backpressure` (default) refuses input while the journal is full;
    /// `PruneOldest` drops the oldest input and reports the gap to lagging
    /// consumers.
    #[serde(default = "default_retention")]
    pub retention: RetentionPolicy,
    #[serde(default = "default_max_producers")]
    pub max_producers: NonZeroUsize,
    #[serde(default = "default_receipts_per_producer")]
    pub receipts_per_producer: NonZeroUsize,
}

impl SourceDurability {
    /// The journal resource of `source`.
    pub fn resource(source: &ComponentId) -> Result<ResourceId> {
        Ok(ResourceId::try_new(format!("{source}.journal"))?)
    }

    /// Expands the shortcut for `source` in `topology`. Disabled durability
    /// changes nothing. The source must be a factory-constructed component
    /// with one output port bound to a stream.
    pub fn apply(&self, topology: &mut DesiredTopology, source: &ComponentId) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let resource = Self::resource(source)?;
        let component = topology
            .components
            .iter_mut()
            .find(|component| component.descriptor.id() == source)
            .with_context(|| format!("durable source {source} is not in the topology"))?;
        let (port, stream) = match component.streams.iter().collect::<Vec<_>>().as_slice() {
            [(port, stream)] => ((*port).clone(), (*stream).clone()),
            _ => anyhow::bail!("durable source {source} must bind exactly one output stream"),
        };
        let ComponentConstruction::Factory(specification) = &mut component.construction else {
            anyhow::bail!("durable source {source} must be constructed by a factory");
        };
        specification
            .dependencies
            .insert("admission".into(), vec![resource.clone()]);
        let definition = QosChannelDefinition {
            stream,
            capacity: self.capacity,
            durable: true,
            retention: self.retention,
        };
        definition.validate()?;
        // Each consumer edge is one subscriber with its own read position; the
        // journal definition does not list them, so adding or removing a
        // consumer leaves the journal and every other edge unchanged. Without
        // consumers, admission refuses input until one subscribes.
        for relationship in &mut topology.relationships {
            if &relationship.definition.from.component != source
                || relationship.definition.from.port != port
            {
                continue;
            }
            let to = &relationship.definition.to;
            relationship.pipe = DesiredPipe::Qos(definition.pipe(
                resource.clone(),
                format!("{}/{}", to.component, to.port),
                SubscriptionStart::Earliest,
            ));
        }
        topology
            .resources
            .retain(|specification| specification.id != resource);
        topology.resources.push(ResourceSpecification {
            id: resource.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Graph,
            binding: resource.as_str().into(),
        });
        topology.resource_configurations.insert(
            resource.clone(),
            serde_json::json!({
                "kind": "qos",
                "definition": definition,
                "provider": self.provider,
                "recovery": {
                    "kind": "admission",
                    "component": source.as_str(),
                    "failureScope": self.failure_scope,
                    "maxProducers": self.max_producers,
                    "receiptsPerProducer": self.receipts_per_producer,
                },
            }),
        );
        topology
            .component_resources
            .entry(source.clone())
            .or_default()
            .insert(resource);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::HostManagementResources;
    use drasi_lib::management::{DesiredInstance, ManagementResourceResolver};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn id(value: u128) -> ComponentId {
        ComponentId::try_new(format!("{value:032x}")).expect("fixture UUID")
    }

    fn port(direction: PortDirection, name: &str) -> PortDescriptor {
        PortDescriptor::new(
            PortId::try_new(name).expect("port"),
            direction,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )
    }

    fn component(
        id: ComponentId,
        role: ComponentRole,
        port: PortDescriptor,
        streams: BTreeMap<PortId, StreamId>,
    ) -> Result<DesiredComponent> {
        let descriptor = ComponentDescriptor::try_new(id, vec![port])?;
        Ok(DesiredComponent {
            name: ComponentName::try_new(format!("c{}", descriptor.id()))?,
            role,
            completion: None,
            streams,
            lifecycle: LifecyclePolicy::default(),
            input_merge: InputMergePolicy::default(),
            construction: ComponentConstruction::Factory(ComponentSpecification {
                descriptor: descriptor.clone(),
                role,
                completion: None,
                implementation: ImplementationIdentity::try_new(
                    drasi_source_http::NETWORK_HTTP_SOURCE,
                    "1",
                )?,
                configuration_version: 1,
                configuration: BTreeMap::new(),
                dependencies: BTreeMap::new(),
            }),
            descriptor,
        })
    }

    fn topology() -> Result<DesiredTopology> {
        let mut topology = DesiredInstance::default().topology;
        let out = PortId::try_new("out")?;
        topology.components.push(component(
            id(1),
            ComponentRole::Source,
            port(PortDirection::Output, "out"),
            BTreeMap::from([(out.clone(), StreamId::try_new("source/out")?)]),
        )?);
        for consumer in [2, 3] {
            topology.components.push(component(
                id(consumer),
                ComponentRole::Reaction,
                port(PortDirection::Input, "in"),
                BTreeMap::new(),
            )?);
            topology.relationships.push(DesiredRelationship {
                definition: EdgeDefinition::new(
                    Endpoint::new(id(1), out.clone()),
                    Endpoint::new(id(consumer), PortId::try_new("in")?),
                ),
                policy: RelationshipPolicy::default(),
                pipe: DesiredPipe::Bounded { capacity: 16 },
            });
        }
        Ok(topology)
    }

    fn durability(enabled: bool) -> SourceDurability {
        serde_json::from_value(serde_json::json!({
            "enabled": enabled, "capacity": 32, "provider": "disk"
        }))
        .expect("shortcut")
    }

    /// The shortcut produces exactly the wiring durable admission requires: a
    /// graph-owned persistent journal with admission for the source, owned
    /// by the source, the source's binding to it, and one QoS subscriber per
    /// consumer edge. The recipe resolves through the standard Host resources
    /// into an admission-enabled channel matching every edge.
    #[tokio::test(flavor = "current_thread")]
    async fn durability_shortcut_expands_to_a_journal_admission_and_qos_edges() -> Result<()> {
        let mut disabled = topology()?;
        durability(false).apply(&mut disabled, &id(1))?;
        assert_eq!(disabled, topology()?, "disabled durability changes nothing");

        let mut desired = topology()?;
        durability(true).apply(&mut desired, &id(1))?;
        let resource = SourceDurability::resource(&id(1))?;
        let ComponentConstruction::Factory(source) = &desired.components[0].construction else {
            anyhow::bail!("factory construction");
        };
        assert_eq!(
            source.dependencies["admission"],
            std::slice::from_ref(&resource)
        );
        assert_eq!(
            desired.component_resources[&id(1)],
            [resource.clone()].into()
        );
        let specification = desired
            .resources
            .iter()
            .find(|specification| specification.id == resource)
            .context("journal resource")?
            .clone();
        assert_eq!(specification.role, ResourceRole::StateStore);
        assert_eq!(specification.ownership, ResourceOwnership::Graph);
        let pipes: Vec<_> = desired
            .relationships
            .iter()
            .map(|relationship| match &relationship.pipe {
                DesiredPipe::Qos(pipe) => Ok(pipe.clone()),
                other => anyhow::bail!("expected a QoS edge, got {other:?}"),
            })
            .collect::<Result<_>>()?;
        assert_eq!(pipes.len(), 2);
        assert_eq!(
            pipes
                .iter()
                .map(|pipe| pipe.subscriber.clone())
                .collect::<Vec<_>>(),
            [format!("{}/in", id(2)), format!("{}/in", id(3))]
        );
        assert!(pipes.iter().all(|pipe| pipe.resource == resource
            && pipe.start == SubscriptionStart::Earliest
            && pipe.definition.durable
            && pipe.definition.capacity.get() == 32
            && pipe.gap_policy == ReplayGapPolicy::Strict));

        let directory = tempfile::tempdir()?;
        let resolver = HostManagementResources::new(
            &crate::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?
        .with_index_provider(
            "disk",
            Arc::new(
                drasi_index_rocksdb::provider::RocksDbGraphIndexProvider::new(
                    directory.path(),
                    drasi_index_rocksdb::RocksIndexOptions::new(false, false, Default::default()),
                ),
            ),
        )?;
        resolver.validate_transition(&DesiredInstance::default().topology, &desired)?;
        let handle = resolver
            .resolve(
                "instance",
                &desired.graph_id,
                &specification,
                &desired.resource_configurations[&resource],
            )
            .await?;
        let resources = BTreeMap::from([(resource.clone(), handle.clone())]);
        for pipe in &pipes {
            pipe.validate_resources(&resources)?;
        }
        let channel = handle.get::<QosChannel>()?;
        let session = channel.register_producer(id(9)).await?;
        assert_eq!(
            channel.producer_status(&session).await?.next_sequence,
            Some(1),
            "the journal has admission enabled for the source"
        );
        channel.shutdown().await?;
        Ok(())
    }

    /// A consumer subscribing to a durable source adds one QoS edge. The
    /// journal recipe and every existing edge stay exactly as they were, so
    /// reconciliation neither replaces the journal and its source nor rebinds
    /// the other subscribers. Removing it restores the original wiring.
    #[test]
    fn subscribing_to_a_durable_source_changes_only_the_new_edge() -> Result<()> {
        let mut before = topology()?;
        durability(true).apply(&mut before, &id(1))?;
        let mut after = topology()?;
        after.components.push(component(
            id(4),
            ComponentRole::Reaction,
            port(PortDirection::Input, "in"),
            BTreeMap::new(),
        )?);
        after.relationships.push(DesiredRelationship {
            definition: EdgeDefinition::new(
                Endpoint::new(id(1), PortId::try_new("out")?),
                Endpoint::new(id(4), PortId::try_new("in")?),
            ),
            policy: RelationshipPolicy::default(),
            pipe: DesiredPipe::Bounded { capacity: 16 },
        });
        durability(true).apply(&mut after, &id(1))?;
        assert_eq!(after.resources, before.resources);
        assert_eq!(
            after.resource_configurations,
            before.resource_configurations
        );
        assert_eq!(after.relationships[..2], before.relationships[..]);
        let DesiredPipe::Qos(added) = &after.relationships[2].pipe else {
            anyhow::bail!("the new consumer reads the journal");
        };
        assert_eq!(added.subscriber, format!("{}/in", id(4)));

        let mut removed = topology()?;
        removed.relationships.pop();
        durability(true).apply(&mut removed, &id(1))?;
        assert_eq!(
            removed.resource_configurations,
            before.resource_configurations
        );
        assert_eq!(removed.relationships[..], before.relationships[..1]);
        Ok(())
    }
}
