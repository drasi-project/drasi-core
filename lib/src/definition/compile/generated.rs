// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The internal components a definition asks for (4.5): a scheduled source
//! for each component whose factory asks for its scheduled work to arrive on
//! its input, by declaring a `scheduling` slot. A generated component is
//! stored with the component and field it was generated for, and keeps its
//! ID while that component keeps it. Results outlets (`results`, 3.3) are
//! not generated yet: results reads from a definition are deferred.

use std::{collections::BTreeMap, sync::Arc};

use super::Compiler;
use crate::graph::{self as g, ComponentFactory};
use crate::management::{ComponentRecord, GeneratedFor};

/// The slot a scheduled source is generated for.
const SCHEDULING_FIELD: &str = "scheduling";

/// The stored form of a scheduled source: one typed `out` port and its
/// `stream`, as [`g::QueryScheduledSourceFactory`] describes it.
fn scheduled_specification(
    id: g::ComponentId,
    stream: &g::StreamId,
) -> Option<g::ComponentSpecification> {
    let factory = g::QueryScheduledSourceFactory::default();
    let descriptor = factory.descriptor();
    Some(g::ComponentSpecification {
        descriptor: g::ComponentDescriptor::try_new(
            id,
            vec![g::PortDescriptor::new(
                g::PortId::try_new("out").ok()?,
                g::PortDirection::Output,
                g::GraphChangeCodec::schema().descriptor().clone(),
                g::PipeRequirements::default(),
            )],
        )
        .ok()?,
        role: descriptor.role,
        completion: None,
        implementation: descriptor.implementation.clone(),
        configuration_version: descriptor.configuration_version,
        configuration: BTreeMap::from([(
            Arc::from("stream"),
            g::ConfigurationValue::Literal(stream.as_str().into()),
        )]),
        dependencies: BTreeMap::new(),
    })
}

impl Compiler<'_, '_> {
    /// The scheduled sources and the bridge pairs of isolated components.
    pub(super) fn generate(&mut self, mut ids: Option<&mut g::ComponentIds>) {
        for (index, scheduling) in std::mem::take(&mut self.scheduled) {
            if self.members[index].valid {
                self.scheduled_source(index, scheduling, ids.as_deref_mut());
            }
        }
        self.bridges();
    }

    fn scheduled_source(
        &mut self,
        index: usize,
        scheduling: g::ResourceId,
        ids: Option<&mut g::ComponentIds>,
    ) {
        let member = &self.members[index];
        let Some(served_id) = member.id.clone() else {
            return;
        };
        let location = member.location.clone();
        let kind = member.entry.kind.clone();
        let auto_start = self.auto_start(member.entry);
        let input = match member
            .primaries()
            .resolve(member.ports(), g::PortDirection::Input, None)
        {
            Ok(port) => port,
            Err(error) => {
                self.issue(
                    &location.key("kind"),
                    format!(
                        "kind `{kind}` asks for its scheduled work on its input and has no primary input port: {error}"
                    ),
                );
                return;
            }
        };
        let ranked = member.ports().iter().any(|port| {
            port.id() == &input
                && port
                    .requirements()
                    .required()
                    .contains(&g::PipeCapability::RankedEventOrder)
        });
        if ranked {
            self.issue(
                &location.key("kind"),
                format!(
                    "kind `{kind}` needs ranked inputs, and a definition cannot generate the ranked queue its scheduled source needs"
                ),
            );
            return;
        }
        let name = format!("__internal/{served_id}/scheduled");
        let Some(id) = self.generated_id(
            &served_id,
            SCHEDULING_FIELD,
            &name,
            crate::graph::QUERY_SCHEDULED_HELPER,
            ids,
        ) else {
            self.issue(&location, "no ID can be allocated for the scheduled source");
            return;
        };
        let Ok(stream) = g::StreamId::try_new(format!("{id}/out")) else {
            return;
        };
        let Some(mut source) = scheduled_specification(id.clone(), &stream) else {
            return;
        };
        source
            .dependencies
            .insert(Arc::from("scheduling"), vec![scheduling]);
        if let Some(catalog) = self.catalog_resource() {
            source
                .dependencies
                .insert(Arc::from("catalog"), vec![catalog]);
        }
        let Ok(out) = g::PortId::try_new("out") else {
            return;
        };
        let edge = g::EdgeDefinition::new(
            g::Endpoint::new(id.clone(), out.clone()),
            g::Endpoint::new(served_id.clone(), input),
        );
        self.site(
            &Self::default_capacity_field(),
            crate::management::ReferenceAddress::Connection {
                edge: edge.clone(),
                setting: crate::management::ConnectionSetting::Capacity,
            },
        );
        self.relationships.push(g::DesiredRelationship {
            definition: edge,
            policy: g::RelationshipPolicy {
                initial_state: Some(false),
                activation: g::ActivationCoupling::RequiresRunning,
                rebind_on_consumer_replace: true,
                propagate_failure: true,
                fence_producer_on_failure: true,
                ..Default::default()
            },
            pipe: g::DesiredPipe::Bounded {
                capacity: usize::try_from(self.pipe_capacity()).unwrap_or(usize::MAX),
            },
        });
        let group = self.members[index].isolation.clone();
        self.push_generated(
            &name,
            source,
            auto_start,
            &served_id,
            SCHEDULING_FIELD,
            group,
        );
        if let Some(component) = self.generated.last_mut() {
            component.streams = BTreeMap::from([(out, stream)]);
        }
    }

    /// The ID of a generated component: the current one generated for the
    /// same component and field, else one derived from its owner.
    pub(super) fn generated_id(
        &self,
        owner: &g::ComponentId,
        field: &str,
        name: &str,
        key: &str,
        ids: Option<&mut g::ComponentIds>,
    ) -> Option<g::ComponentId> {
        let current = self.context.current.and_then(|current| {
            current.topology.components.iter().find(|component| {
                component.name.as_str() == name
                    && current
                        .configuration
                        .origin(component.descriptor.id())
                        .is_some_and(|origin| &origin.component == owner && origin.field == field)
            })
        });
        if let Some(component) = current {
            return Some(component.descriptor.id().clone());
        }
        match ids {
            None => g::ComponentId::derive_owned(owner, key).ok(),
            Some(ids) => ids
                .derive_owned(owner, key)
                .or_else(|_| ids.allocate())
                .ok(),
        }
    }

    pub(super) fn push_generated(
        &mut self,
        name: &str,
        specification: g::ComponentSpecification,
        auto_start: bool,
        owner: &g::ComponentId,
        field: &str,
        isolation: Option<String>,
    ) {
        let Ok(name) = g::ComponentName::try_new(name) else {
            return;
        };
        self.configuration.components.insert(
            specification.descriptor.id().clone(),
            ComponentRecord {
                origin: Some(GeneratedFor {
                    component: owner.clone(),
                    field: field.to_owned(),
                }),
                isolation,
                ..Default::default()
            },
        );
        self.generated.push(g::DesiredComponent {
            name,
            descriptor: specification.descriptor.clone(),
            role: specification.role,
            completion: specification.completion,
            streams: BTreeMap::new(),
            lifecycle: g::LifecyclePolicy { auto_start },
            input_merge: g::InputMergePolicy::Arrival,
            construction: g::ComponentConstruction::Factory(specification),
        });
    }

    /// Whether the component starts with the instance.
    pub(super) fn auto_start(&self, entry: &super::super::ComponentEntry) -> bool {
        entry.auto_start.unwrap_or_else(|| {
            self.definition
                .defaults
                .as_ref()
                .and_then(|defaults| defaults.auto_start)
                .unwrap_or(true)
        })
    }
}
