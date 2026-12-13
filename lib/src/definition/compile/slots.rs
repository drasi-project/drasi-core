// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Admission journals (3.5), dependency slots and the resource entries bound
//! to them (5.3), and `waitForReaders` (3.3).
//!
//! A slot is looked up by its name and role together, because one name can
//! mean two things: `source_progress` is a store for a Host SDK plugin and
//! saved input positions for DrasiLib's own transformers.

use std::{num::NonZeroUsize, sync::Arc};

use drasi_contracts::resources::{
    DeliveryReaction, OutputSnapshotSelector, OutputSnapshots, QosChannelSettings, QosRecovery,
};

use super::super::{error::Location, Admission, Retention, RoleSection, NO_IDENTITY};
use super::{failure_mode, inputs::Journal, lit, Compiler};
use crate::graph as g;
use crate::management::{references, ResourceOrigin, ResourceSetting};

/// The resource of the graph's one catalog of results (5.3).
const CATALOG_RESOURCE: &str = "query-catalog";
/// The default capacity of an admission journal (3.5).
pub(super) const ADMISSION_CAPACITY: u64 = 10_000;
/// The default number of writers an admission journal keeps sessions for.
pub(super) const ADMISSION_MAX_PRODUCERS: u64 = 64;
/// The default number of retry receipts kept per writer.
pub(super) const ADMISSION_RECEIPTS: u64 = 128;
/// The default limits of a reader of current output (3.9).
pub(super) const SNAPSHOT_MAX_READERS: u64 = 16;
pub(super) const SNAPSHOT_TIMEOUT_MS: u64 = 300_000;

/// What a dependency slot is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Binding {
    /// A `processing` entry on the component's store, with its publication.
    Processing,
    /// The component's store itself, for component state.
    State,
    /// The component's store, when it is durable.
    DurableStore,
    /// A `sourceProgress` entry on the component's store, when it is durable.
    DurableProgress,
    /// A `sourceProgress` entry on the component's store.
    InputProgress,
    /// The source's admission journal.
    Admission,
    /// The component's identity provider.
    Identity,
    /// A `deliveryReaction` entry on the component's store.
    Delivery,
    /// An `outputSnapshots` entry.
    OutputSnapshots,
    /// The graph's `middleware` entry.
    Middleware,
    /// The graph's `transactionalTransformers` entry.
    Transformers,
    /// The graph's `queryCatalog` entry, when it has one.
    Catalog,
    /// A `scheduling` entry for the component, served by a generated
    /// scheduled source.
    Scheduling,
    /// The graph's `inspection` entry, which DrasiLib resolves itself.
    Inspection,
    /// The graph's `configurationJournal` entry, which DrasiLib resolves
    /// itself.
    Journal,
    /// The graph's `childSupervisor` entry: the host's ability to run child
    /// instances.
    ChildSupervisor,
    /// A `sourceTimeMergeStorage` entry on the component's store, when it
    /// is durable.
    TimeMergeStorage,
    /// A `queryRecovery` entry for the port the component's one input reads.
    QueryRecovery,
    /// A `deliveryProgress` entry on the store of the component's one
    /// reader, which records its position there too.
    ReaderProgress,
}

impl Binding {
    /// The binding of the slot `name` with `role`; `None` for a slot no
    /// definition can bind.
    fn of(name: &str, role: g::ResourceRole) -> Option<Self> {
        use g::ResourceRole as R;
        Some(match (name, role) {
            ("processing", R::StateStore) => Self::Processing,
            ("state", R::IndexBackend) => Self::State,
            ("source_progress" | "indexes", R::IndexBackend) => Self::DurableStore,
            ("source_progress", R::Checkpoint) => Self::DurableProgress,
            ("input_progress", R::Checkpoint) => Self::InputProgress,
            ("admission", R::StateStore) => Self::Admission,
            ("identity", R::Identity) => Self::Identity,
            ("delivery", R::IndexBackend) => Self::Delivery,
            ("output_snapshots", R::OutputCatalogue) => Self::OutputSnapshots,
            ("middleware", R::Middleware) => Self::Middleware,
            ("transformers", R::Component) => Self::Transformers,
            ("catalog", R::QueryCatalog) => Self::Catalog,
            ("scheduling", R::FutureQueue) => Self::Scheduling,
            ("inspection", R::Inspection) => Self::Inspection,
            ("journal", R::Inspection) => Self::Journal,
            ("owner", R::Component) => Self::ChildSupervisor,
            ("storage", R::IndexBackend) => Self::TimeMergeStorage,
            ("results", R::LiveResults) => Self::QueryRecovery,
            ("progress", R::IndexBackend) => Self::ReaderProgress,
            _ => return None,
        })
    }

    /// Whether the slot keeps something in the component's store.
    fn uses_store(self) -> bool {
        matches!(
            self,
            Self::Processing
                | Self::State
                | Self::DurableStore
                | Self::DurableProgress
                | Self::InputProgress
                | Self::Delivery
                | Self::TimeMergeStorage
        )
    }
}

/// Whether `factory` declares the slot `name` with `role`.
pub(super) fn declares(
    factory: &dyn g::ComponentFactory,
    name: &str,
    role: g::ResourceRole,
) -> bool {
    factory
        .dependency_slots()
        .get(name)
        .is_some_and(|requirement| requirement.role == role)
}

fn positive(value: u64) -> Option<NonZeroUsize> {
    usize::try_from(value).ok().and_then(NonZeroUsize::new)
}

impl Compiler<'_, '_> {
    /// Each source's admission journal: one `qos` channel on the source's
    /// output port, in the admission's store (3.5).
    pub(super) fn admission(&mut self) {
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.kept {
                continue;
            }
            let Some(admission) = member.entry.admission.clone() else {
                continue;
            };
            if !member.valid || member.section != RoleSection::Sources {
                continue;
            }
            let (Some(id), Some(_)) = (member.id.clone(), member.descriptor.as_ref()) else {
                continue;
            };
            let location = member.location.key("admission");
            let kind = member.entry.kind.clone();
            let admits = member.application
                || member.factory.as_deref().is_some_and(|factory| {
                    declares(factory, "admission", g::ResourceRole::StateStore)
                });
            if !admits {
                self.issue(
                    &location,
                    format!("kind `{kind}` does not admit writes from outside the graph"),
                );
                continue;
            }
            let outputs: Vec<g::PortId> = member
                .ports()
                .iter()
                .filter(|port| {
                    port.direction() == g::PortDirection::Output && port.kind().is_data()
                })
                .map(|port| port.id().clone())
                .collect();
            let [port] = outputs.as_slice() else {
                self.issue(
                    &location,
                    format!(
                        "a source with `admission` has exactly one output port; kind `{kind}` has {}",
                        outputs.len()
                    ),
                );
                continue;
            };
            let port = port.clone();
            let Some(stream) = member.streams.get(&port).cloned() else {
                continue;
            };
            if let Some(journal) = self.journal(&id, &port, stream, &admission, &location) {
                self.members[index].journal = Some(journal);
            }
        }
    }

    fn journal(
        &mut self,
        component: &g::ComponentId,
        port: &g::PortId,
        stream: g::StreamId,
        admission: &Admission,
        location: &Location,
    ) -> Option<Journal> {
        let storage = admission.storage.clone();
        let Some(volatile) = self.stores.get(&storage).map(|store| store.volatile) else {
            self.issue(&location.key("storage"), super::undeclared_store(&storage));
            return None;
        };
        // The engine's admission refuses a volatile channel ("client
        // admission requires a persistent QoS channel").
        if volatile {
            self.issue(
                &location.key("storage"),
                format!(
                    "store `{storage}` is volatile: an admission journal keeps every write it accepts across a restart, so it needs a durable store"
                ),
            );
            return None;
        }
        let entry_reference = self
            .expressions
            .contains_key(location.key("maxEntryBytes").as_str());
        let mut limit = |key: &str, value: Option<u64>, default: u64| {
            let limit = positive(value.unwrap_or(default));
            if limit.is_none() {
                self.issue(&location.key(key), format!("{key} is at least 1"));
            }
            limit
        };
        let capacity = limit("capacity", lit(&admission.capacity), ADMISSION_CAPACITY);
        let max_producers = limit(
            "maxProducers",
            lit(&admission.max_producers),
            ADMISSION_MAX_PRODUCERS,
        );
        let receipts = limit(
            "receiptsPerProducer",
            lit(&admission.receipts_per_producer),
            ADMISSION_RECEIPTS,
        );
        let max_entry_bytes = match lit(&admission.max_entry_bytes) {
            None => None,
            Some(bytes) => super::inputs::written_limit(
                true,
                limit("maxEntryBytes", Some(bytes), bytes)?,
                entry_reference,
            ),
        };
        let (capacity, max_producers, receipts) = (capacity?, max_producers?, receipts?);
        let retention = lit(&admission.retention).unwrap_or(Retention::Backpressure);
        let durable = !volatile;
        let resource = g::ResourceId::try_new(format!("qos/{component}/{port}/{storage}")).ok()?;
        if durable {
            self.store_dependency(&resource, &storage);
        }
        self.resource(
            resource.clone(),
            g::ResourceRole::StateStore,
            resource.as_str(),
            g::ResourceEntry::Qos {
                channel: QosChannelSettings {
                    stream: stream.clone(),
                    capacity,
                    durable,
                    retention: references::qos_retention(retention),
                    max_entry_bytes,
                },
                provider: None,
                recovery: Some(QosRecovery::Admission {
                    component: component.clone(),
                    failure_scope: failure_mode(
                        lit(&admission.failure_scope)
                            .unwrap_or(super::super::FailureScope::ProcessRestart),
                    ),
                    max_producers,
                    receipts_per_producer: receipts,
                }),
            },
            ResourceOrigin::Channel {
                component: component.clone(),
                port: port.clone(),
                storage,
            },
        );
        self.resource_sites(
            &resource,
            [
                (location.key("capacity"), ResourceSetting::Capacity),
                (location.key("retention"), ResourceSetting::Retention),
                (
                    location.key("maxEntryBytes"),
                    ResourceSetting::MaxEntryBytes,
                ),
                (location.key("failureScope"), ResourceSetting::FailureScope),
                (location.key("maxProducers"), ResourceSetting::MaxProducers),
                (
                    location.key("receiptsPerProducer"),
                    ResourceSetting::ReceiptsPerProducer,
                ),
            ],
        );
        Some(Journal {
            resource,
            definition: g::QosChannelDefinition {
                stream,
                capacity,
                durable,
                retention: references::retention_policy(retention),
            },
            field: location.clone(),
        })
    }

    /// Binds every plugin component's dependency slots (5.3), refuses the
    /// fields that do not apply to it (3.3) and records `waitForReaders`.
    pub(super) fn bind(&mut self) {
        for index in 0..self.members.len() {
            if !self.members[index].valid || self.members[index].kept {
                continue;
            }
            self.wait_for_readers(index);
            if self.members[index].application {
                self.bind_application(index);
                continue;
            }
            if self.members[index].specification.is_none() {
                continue;
            }
            if self.members[index].entry.kind == g::LIB_QUERY_REPLAY && !self.replay(index) {
                self.members[index].valid = false;
                continue;
            }
            self.bind_slots(index);
        }
    }

    /// The stored form of an application component (3.12): a component of
    /// DrasiLib's application kind of its role, which records its output
    /// streams and binds what the definition gives it. Its
    /// constructor receives these when DrasiLib creates it.
    fn bind_application(&mut self, index: usize) {
        use crate::application::kinds;
        let member = &self.members[index];
        let (Some(id), Some(descriptor)) = (member.id.clone(), member.descriptor.clone()) else {
            return;
        };
        let entry = member.entry;
        let role = member.section.role();
        let location = member.location.clone();
        let mut dependencies = std::collections::BTreeMap::new();
        let reads_replay = self.members[index]
            .inputs
            .iter()
            .any(|input| self.members[input.producer].entry.kind == g::LIB_QUERY_REPLAY);
        let storage = if reads_replay {
            if entry.delivery.is_some() {
                self.issue(
                    &location.key("delivery"),
                    "a reaction that reads a `drasi.lib/query-replay` records how far it got in the replay's progress, so it takes no `delivery`",
                );
                self.members[index].valid = false;
                return;
            }
            self.reader_progress(index)
        } else if entry.delivery.is_some() {
            let slot = Arc::from(kinds::STORAGE_SLOT);
            match self.slot_resource(index, &id, &slot, Binding::Delivery) {
                Ok(resource) => resource,
                Err(()) => {
                    self.members[index].valid = false;
                    return;
                }
            }
        } else if let Some(store) = &entry.storage {
            self.use_store(store)
        } else {
            None
        };
        let identity = self
            .slot_resource(
                index,
                &id,
                &Arc::from(kinds::IDENTITY_SLOT),
                Binding::Identity,
            )
            .unwrap_or_default();
        let journal = self.members[index]
            .journal
            .as_ref()
            .map(|journal| journal.resource.clone());
        for (slot, resource) in [
            (kinds::STORAGE_SLOT, storage),
            (kinds::IDENTITY_SLOT, identity),
            (kinds::ADMISSION_SLOT, journal),
        ] {
            if let Some(resource) = resource {
                dependencies.insert(Arc::from(slot), vec![resource]);
            }
        }
        let streams: serde_json::Map<String, serde_json::Value> = self.members[index]
            .streams
            .iter()
            .map(|(port, stream)| (port.to_string(), serde_json::Value::from(stream.as_str())))
            .collect();
        let implementation = match kinds::implementation(role) {
            Ok(implementation) => implementation,
            Err(error) => {
                self.issue(&location.key("kind"), error.to_string());
                self.members[index].valid = false;
                return;
            }
        };
        // The component is not named here: its constructor is found by the
        // component's current name, so a rename changes nothing stored.
        let mut configuration = std::collections::BTreeMap::new();
        if !streams.is_empty() {
            configuration.insert(
                Arc::from(kinds::STREAMS_FIELD),
                g::ConfigurationValue::Literal(serde_json::Value::Object(streams)),
            );
        }
        self.members[index].specification = Some(g::ComponentSpecification {
            descriptor,
            role,
            completion: entry.completion.map(|completion| match completion {
                super::super::Completion::Accepted => g::ReactionCompletion::Accepted,
                super::super::Completion::Handled => g::ReactionCompletion::Handled,
            }),
            implementation,
            configuration_version: 1,
            configuration,
            dependencies,
        });
    }

    fn wait_for_readers(&mut self, index: usize) {
        let member = &self.members[index];
        let Some(wait) = member.entry.wait_for_readers else {
            return;
        };
        if !member
            .ports()
            .iter()
            .any(|port| port.direction() == g::PortDirection::Output)
        {
            let location = member.location.key("waitForReaders");
            let message = format!(
                "`waitForReaders` applies to a component with output ports; kind `{}` has none",
                member.entry.kind
            );
            self.issue(&location, message);
            return;
        }
        if let (true, Some(id)) = (wait, member.id.clone()) {
            self.readiness.insert(id);
        }
    }

    fn bind_slots(&mut self, index: usize) {
        let member = &self.members[index];
        let (Some(factory), Some(id)) = (member.factory.clone(), member.id.clone()) else {
            return;
        };
        let location = member.location.clone();
        let entry = member.entry;
        let kind = entry.kind.clone();
        let mut bound = std::collections::BTreeMap::new();
        let mut uses_store = member.takes(super::DerivedSetting::Volatile);
        let mut failed = false;
        let provider = member.section == RoleSection::BootstrapProviders;
        for (slot, requirement) in factory.dependency_slots() {
            // A bootstrap provider's `source_progress` is the progress of the
            // source it serves, not an entry of its own (9.4, unsettled).
            let binding = Binding::of(slot, requirement.role)
                .filter(|_| !(provider && slot.as_ref() == "source_progress"));
            let Some(binding) = binding else {
                self.issue(
                    &location.key("kind"),
                    format!(
                        "kind `{kind}` has the dependency slot `{slot}` ({:?}), which a definition cannot bind; such a factory is used through the low-level API",
                        requirement.role
                    ),
                );
                failed = true;
                continue;
            };
            uses_store |= binding.uses_store();
            match self.slot_resource(index, &id, slot, binding) {
                Ok(Some(resource)) => {
                    if requirement.maximum.is_some_and(|maximum| maximum < 1) {
                        self.issue(
                            &location.key("kind"),
                            format!("kind `{kind}` accepts no resource in its `{slot}` slot"),
                        );
                        failed = true;
                    }
                    bound.insert(slot.clone(), vec![resource]);
                }
                Ok(None) if requirement.minimum > 0 => {
                    let at = match binding {
                        Binding::DurableStore | Binding::DurableProgress
                            if entry.storage.is_some() =>
                        {
                            location.key("storage")
                        }
                        _ => location.clone(),
                    };
                    let message = match binding {
                        Binding::Delivery => format!("kind `{kind}` needs `delivery`"),
                        Binding::Identity => format!("kind `{kind}` needs `identity`"),
                        Binding::Admission => format!("kind `{kind}` needs `admission`"),
                        Binding::DurableStore | Binding::DurableProgress => format!(
                            "kind `{kind}` needs a durable store, and store `{}` is volatile",
                            self.members[index].store
                        ),
                        Binding::ReaderProgress => format!(
                            "kind `{kind}` keeps how far its reader got in that reader's store, and it has no reader to keep it for"
                        ),
                        _ => format!(
                            "kind `{kind}` needs its `{slot}` slot bound, and this definition gives nothing for it"
                        ),
                    };
                    self.issue(&at, message);
                    failed = true;
                }
                Ok(None) => {}
                Err(()) => failed = true,
            }
        }
        self.fields_that_do_not_apply(index, &factory, uses_store);
        if failed {
            self.members[index].valid = false;
            return;
        }
        let Some(specification) = self.members[index].specification.as_mut() else {
            return;
        };
        specification.dependencies.extend(bound);
        if let Err(error) = factory.validate(specification) {
            let message = format!("{error:#}");
            self.issue(&location.key("kind"), message);
            self.members[index].valid = false;
        }
    }

    /// The resource bound to one slot, generating its entry; `Ok(None)` when
    /// the definition gives nothing for it, `Err` after reporting a problem.
    fn slot_resource(
        &mut self,
        index: usize,
        id: &g::ComponentId,
        slot: &Arc<str>,
        binding: Binding,
    ) -> Result<Option<g::ResourceId>, ()> {
        let member = &self.members[index];
        let entry = member.entry;
        let store = member.store.clone();
        let journal = member
            .journal
            .as_ref()
            .map(|journal| journal.resource.clone());
        let delivery_location = member.location.key("delivery");
        let volatile = self.stores.get(&store).is_none_or(|store| store.volatile);
        let origin = || ResourceOrigin::Slot {
            component: id.clone(),
            slot: slot.to_string(),
        };
        let own = |prefix: &str| g::ResourceId::try_new(format!("{prefix}/{id}")).map_err(|_| ());
        Ok(match binding {
            Binding::Processing => {
                let resource = own("processing")?;
                self.store_dependency(&resource, &store);
                self.resource(
                    resource.clone(),
                    g::ResourceRole::StateStore,
                    resource.as_str(),
                    g::ResourceEntry::Processing {
                        publication: match entry.publication {
                            Some(super::super::Publication::NonAtomic) => {
                                g::QueryPublicationMode::NonAtomic
                            }
                            _ => g::QueryPublicationMode::Atomic,
                        },
                    },
                    origin(),
                );
                Some(resource)
            }
            Binding::State => {
                if journal.is_some() && entry.storage.is_none() {
                    None
                } else {
                    self.use_store(&store)
                }
            }
            Binding::DurableStore => {
                if volatile {
                    None
                } else {
                    self.use_store(&store)
                }
            }
            Binding::DurableProgress | Binding::InputProgress => {
                if binding == Binding::DurableProgress && volatile {
                    return Ok(None);
                }
                let Some(indexes) = self.use_store(&store) else {
                    return Ok(None);
                };
                let resource = own("source-progress")?;
                self.store_dependency(&resource, &store);
                self.resource(
                    resource.clone(),
                    g::ResourceRole::Checkpoint,
                    resource.as_str(),
                    g::ResourceEntry::SourceProgress {
                        component: id.clone(),
                        indexes,
                    },
                    origin(),
                );
                Some(resource)
            }
            Binding::Admission => journal,
            Binding::Identity => {
                let name = match &entry.identity {
                    Some(name) if name == NO_IDENTITY => None,
                    Some(name) => Some(name.clone()),
                    None => self
                        .definition
                        .defaults
                        .as_ref()
                        .and_then(|defaults| defaults.identity.clone()),
                };
                name.and_then(|name| self.identity_providers.get(&name).cloned())
            }
            Binding::Delivery => {
                let Some(delivery) = entry.delivery.clone() else {
                    return Ok(None);
                };
                let location = delivery_location;
                let (Some(&failure_scope), Some(&max_streams), Some(&receipts)) = (
                    delivery.failure_scope.value(),
                    delivery.max_streams.value(),
                    delivery.receipts_per_stream.value(),
                ) else {
                    return Err(());
                };
                let max_streams = positive(max_streams);
                let receipts = positive(receipts);
                let (Some(max_streams), Some(receipts_per_stream)) = (max_streams, receipts) else {
                    for (key, value) in
                        [("maxStreams", max_streams), ("receiptsPerStream", receipts)]
                    {
                        if value.is_none() {
                            self.issue(&location.key(key), format!("{key} is at least 1"));
                        }
                    }
                    return Err(());
                };
                let resource = own("delivery")?;
                self.store_dependency(&resource, &store);
                self.resource(
                    resource.clone(),
                    g::ResourceRole::IndexBackend,
                    resource.as_str(),
                    g::ResourceEntry::DeliveryReaction(DeliveryReaction {
                        failure_scope: failure_mode(failure_scope),
                        max_streams,
                        receipts_per_stream,
                    }),
                    origin(),
                );
                self.resource_sites(
                    &resource,
                    [
                        (location.key("failureScope"), ResourceSetting::FailureScope),
                        (location.key("maxStreams"), ResourceSetting::MaxStreams),
                        (
                            location.key("receiptsPerStream"),
                            ResourceSetting::ReceiptsPerStream,
                        ),
                    ],
                );
                Some(resource)
            }
            Binding::OutputSnapshots => {
                let Some((snapshots, fields)) = self.output_snapshots(index)? else {
                    return Ok(None);
                };
                let resource = own("output-snapshots")?;
                self.resource(
                    resource.clone(),
                    g::ResourceRole::OutputCatalogue,
                    resource.as_str(),
                    g::ResourceEntry::OutputSnapshots(snapshots),
                    origin(),
                );
                self.resource_sites(&resource, fields);
                Some(resource)
            }
            Binding::Middleware => Some(self.graph_resource(
                "middleware",
                g::ResourceRole::Middleware,
                g::ResourceEntry::Middleware {},
            )?),
            Binding::Transformers => Some(self.graph_resource(
                "transactional-transformers",
                g::ResourceRole::Component,
                g::ResourceEntry::TransactionalTransformers {},
            )?),
            Binding::Catalog => self.catalog_resource(),
            Binding::Inspection => Some(self.graph_resource(
                "inspection",
                g::ResourceRole::Inspection,
                g::ResourceEntry::Inspection {},
            )?),
            Binding::Journal => Some(self.graph_resource(
                "configuration-journal",
                g::ResourceRole::Inspection,
                g::ResourceEntry::ConfigurationJournal {},
            )?),
            Binding::ChildSupervisor => Some(self.graph_resource(
                "child-supervisor",
                g::ResourceRole::Component,
                g::ResourceEntry::ChildSupervisor {},
            )?),
            Binding::TimeMergeStorage => {
                if volatile {
                    return Ok(None);
                }
                let Some(indexes) = self.use_store(&store) else {
                    return Ok(None);
                };
                let resource = own("time-merge-storage")?;
                self.store_dependency(&resource, &store);
                self.resource(
                    resource.clone(),
                    g::ResourceRole::IndexBackend,
                    resource.as_str(),
                    g::ResourceEntry::SourceTimeMergeStorage(
                        drasi_contracts::resources::SourceTimeMergeStorage {
                            implementation: g::ImplementationIdentity::try_new(
                                drasi_contracts::resources::SOURCE_TIME_MERGE_STORAGE,
                                "1",
                            )
                            .map_err(|_| ())?,
                            configuration_version: 1,
                            component: id.clone(),
                            indexes,
                        },
                    ),
                    origin(),
                );
                Some(resource)
            }
            Binding::QueryRecovery => {
                let Some(input) = self.members[index].inputs.first() else {
                    return Ok(None);
                };
                let port = input.from_port.clone();
                let Some(component) = self.members[input.producer].id.clone() else {
                    return Ok(None);
                };
                let resource = g::ResourceId::try_new(format!("query-recovery/{component}/{port}"))
                    .map_err(|_| ())?;
                self.resource(
                    resource.clone(),
                    g::ResourceRole::LiveResults,
                    resource.as_str(),
                    g::ResourceEntry::QueryRecovery { component, port },
                    origin(),
                );
                Some(resource)
            }
            Binding::ReaderProgress => match self.readers(index).as_slice() {
                [reader] => self.reader_progress(*reader),
                _ => None,
            },
            Binding::Scheduling => {
                let resource = own("scheduling")?;
                self.resource(
                    resource.clone(),
                    g::ResourceRole::FutureQueue,
                    resource.as_str(),
                    g::ResourceEntry::Scheduling {
                        component: id.clone(),
                    },
                    origin(),
                );
                self.scheduled.push((index, resource.clone()));
                Some(resource)
            }
        })
    }

    /// A query replay's input and reader (4.5): it reads exactly one port
    /// with query reads, and exactly one application reaction reads it,
    /// recording how far it got in the progress the replay reads.
    fn replay(&mut self, index: usize) -> bool {
        let member = &self.members[index];
        let location = member.location.clone();
        let name = member.name.to_owned();
        let mut ok = true;
        match member.inputs.as_slice() {
            [input] => {
                let producer = &self.members[input.producer];
                let reads = match (&producer.factory, &producer.specification) {
                    (Some(factory), Some(specification)) => factory
                        .query_read_ports(specification)
                        .contains(&input.from_port),
                    _ => false,
                };
                if !reads {
                    let message = format!(
                        "`{}` port `{}` has no query reads, so there are no results to replay",
                        producer.name, input.from_port
                    );
                    self.issue(&location.key("inputs"), message);
                    ok = false;
                }
            }
            inputs => {
                self.issue(
                    &location.key("inputs"),
                    format!(
                        "a query replay reads exactly one input; it has {}",
                        inputs.len()
                    ),
                );
                ok = false;
            }
        }
        let readers = self.readers(index);
        match readers.as_slice() {
            [reader] => {
                let reader = &self.members[*reader];
                if reader.section != RoleSection::Reactions || !reader.application {
                    let at = reader.location.key("inputs");
                    let message = format!(
                        "`{name}` is a query replay, which brings a reaction up to date from the position that reaction records in the replay's progress; only an application reaction records it there"
                    );
                    self.issue(&at, message);
                    ok = false;
                }
            }
            [] => {
                self.issue(
                    &location,
                    "a query replay has exactly one reader, a reaction, and nothing reads it",
                );
                ok = false;
            }
            readers => {
                for reader in readers {
                    let at = self.members[*reader].location.key("inputs");
                    self.issue(
                        &at,
                        format!("`{name}` is a query replay, which has exactly one reader"),
                    );
                }
                ok = false;
            }
        }
        ok
    }

    /// The components that read an output of the member at `index`.
    pub(super) fn readers(&self, index: usize) -> Vec<usize> {
        self.members
            .iter()
            .enumerate()
            .filter(|(_, member)| member.inputs.iter().any(|input| input.producer == index))
            .map(|(reader, _)| reader)
            .collect()
    }

    /// The `deliveryProgress` entry of the reaction at `reader`: the
    /// position it has handled, kept in its store. A query replay it reads
    /// reads the same entry.
    pub(super) fn reader_progress(&mut self, reader: usize) -> Option<g::ResourceId> {
        let member = &self.members[reader];
        let component = member.id.clone()?;
        let store = member.store.clone();
        self.use_store(&store)?;
        let resource = g::ResourceId::try_new(format!("delivery-progress/{component}")).ok()?;
        self.store_dependency(&resource, &store);
        self.resource(
            resource.clone(),
            g::ResourceRole::IndexBackend,
            resource.as_str(),
            g::ResourceEntry::DeliveryProgress {
                component: component.clone(),
            },
            ResourceOrigin::Slot {
                component,
                slot: crate::application::kinds::STORAGE_SLOT.to_owned(),
            },
        );
        Some(resource)
    }

    /// A graph-wide entry, generated once.
    pub(super) fn graph_resource(
        &mut self,
        name: &str,
        role: g::ResourceRole,
        entry: g::ResourceEntry,
    ) -> Result<g::ResourceId, ()> {
        let resource = g::ResourceId::try_new(name).map_err(|_| ())?;
        self.resource(resource.clone(), role, name, entry, ResourceOrigin::Graph);
        Ok(resource)
    }

    /// The graph's catalog of results. A definition generates none while
    /// results reads from a definition are deferred.
    pub(super) fn catalog_resource(&self) -> Option<g::ResourceId> {
        g::ResourceId::try_new(CATALOG_RESOURCE)
            .ok()
            .filter(|resource| self.entries.contains_key(resource))
    }

    /// The `outputSnapshots` entry of a component that reads current
    /// output: its `snapshots`, with `defaults.snapshots` and the
    /// component's inputs as defaults.
    fn output_snapshots(
        &mut self,
        index: usize,
    ) -> Result<Option<(OutputSnapshots, [(Location, ResourceSetting); 2])>, ()> {
        let member = &self.members[index];
        let location = member.location.key("snapshots");
        let authored = member.entry.snapshots.clone().unwrap_or_default();
        let defaults = self
            .definition
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.snapshots.clone())
            .unwrap_or_default();
        let defaults_field = Location::root().key("defaults").key("snapshots");
        let pick =
            |key: &str, own: Option<u64>, default: Option<u64>, fallback: u64| match (own, default)
            {
                (Some(value), _) => (value, location.key(key)),
                (None, Some(value)) => (value, defaults_field.key(key)),
                (None, None) => (fallback, location.key(key)),
            };
        let (max_readers, readers_field) = pick(
            "maxReaders",
            lit(&authored.max_readers),
            lit(&defaults.max_readers),
            SNAPSHOT_MAX_READERS,
        );
        let (timeout_ms, timeout_field) = pick(
            "timeoutMs",
            lit(&authored.timeout_ms),
            lit(&defaults.timeout_ms),
            SNAPSHOT_TIMEOUT_MS,
        );
        let fields = [
            (readers_field, ResourceSetting::MaxReaders),
            (timeout_field, ResourceSetting::TimeoutMs),
        ];
        let mut outputs = Vec::new();
        let mut failed = false;
        if authored.outputs.is_empty() {
            for input in &member.inputs {
                if let Some(component) = self.members[input.producer].id.clone() {
                    outputs.push(OutputSnapshotSelector {
                        component,
                        port: Some(input.from_port.clone()),
                    });
                }
            }
        } else {
            let mut issues = Vec::new();
            for (position, output) in authored.outputs.iter().enumerate() {
                let at = location.key("outputs").index(position);
                let Some((name, port)) = self.producer_name(output) else {
                    issues.push((
                        at,
                        format!("`{output}` names no component declared in this definition"),
                    ));
                    continue;
                };
                let producer = &self.members[self.by_name[name]];
                let Some(component) = producer.id.clone() else {
                    continue;
                };
                let port = match port {
                    None => None,
                    Some(port) => match producer.ports().iter().find(|known| {
                        known.id().as_str() == port
                            && known.direction() == g::PortDirection::Output
                            && known.kind().is_data()
                    }) {
                        Some(known) => Some(known.id().clone()),
                        None => {
                            issues.push((
                                at,
                                format!(
                                    "`{name}` (kind `{}`) has no data output port `{port}`",
                                    producer.entry.kind
                                ),
                            ));
                            continue;
                        }
                    },
                };
                outputs.push(OutputSnapshotSelector { component, port });
            }
            for (at, message) in issues {
                self.issue(&at, message);
                failed = true;
            }
        }
        let max_readers = match usize::try_from(max_readers).ok().filter(|value| *value > 0) {
            Some(value) => value,
            None => {
                self.issue(&location.key("maxReaders"), "maxReaders is at least 1");
                return Err(());
            }
        };
        if failed {
            return Err(());
        }
        Ok((!outputs.is_empty()).then_some((
            OutputSnapshots {
                outputs,
                timeout_ms,
                max_readers,
            },
            fields,
        )))
    }

    /// The authored fields that do not apply to a plugin component (3.3).
    fn fields_that_do_not_apply(
        &mut self,
        index: usize,
        factory: &Arc<dyn g::ComponentFactory>,
        uses_store: bool,
    ) {
        let member = &self.members[index];
        let entry = member.entry;
        let location = member.location.clone();
        let kind = entry.kind.clone();
        let mut issues = Vec::new();
        let slot = |name: &str, role| declares(factory.as_ref(), name, role);
        if entry.delivery.is_some() && !slot("delivery", g::ResourceRole::IndexBackend) {
            issues.push((
                "delivery",
                format!("kind `{kind}` has no delivery tracking"),
            ));
        }
        if entry.snapshots.is_some() && !slot("output_snapshots", g::ResourceRole::OutputCatalogue)
        {
            issues.push((
                "snapshots",
                format!("kind `{kind}` reads no current output"),
            ));
        }
        if entry
            .identity
            .as_deref()
            .is_some_and(|identity| identity != NO_IDENTITY)
            && !slot("identity", g::ResourceRole::Identity)
        {
            issues.push(("identity", format!("kind `{kind}` takes no credentials")));
        }
        if entry.storage.is_some() && !uses_store {
            issues.push(("storage", format!("kind `{kind}` keeps no state")));
        }
        for (field, message) in issues {
            self.issue(&location.key(field), message);
        }
    }
}
