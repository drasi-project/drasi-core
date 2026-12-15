// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! QoS channel and pipe definitions, and the pipe provider that binds edges to a channel.

use super::*;

/// Where a subscriber's read position starts when its edge first binds.
/// A subscriber that already has a position keeps it, so rebinding, restarting
/// or reopening never moves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubscriptionStart {
    Earliest,
    Latest,
    After(u64),
}

/// One producer stream and its retention settings. Subscribers are not part
/// of the definition: each edge's pipe names its subscriber and start, and
/// binding the edge gives that subscriber its own read position. Disconnection
/// does not remove a subscriber's retention obligation; retirement is explicit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QosChannelDefinition {
    pub stream: StreamId,
    pub capacity: NonZeroUsize,
    pub durable: bool,
    pub retention: RetentionPolicy,
}

impl QosChannelDefinition {
    pub fn validate(&self) -> Result<(), PipeError> {
        if self.capacity.get() > tokio::sync::Semaphore::MAX_PERMITS {
            return Err(PipeError::InvalidCapacity);
        }
        Ok(())
    }

    /// The pipe of one edge: `subscriber` reads this channel from its own
    /// position, created from `start` when the edge first binds.
    pub fn pipe(
        &self,
        resource: ResourceId,
        subscriber: impl Into<String>,
        start: SubscriptionStart,
    ) -> QosPipeConfig {
        QosPipeConfig {
            resource,
            subscriber: subscriber.into(),
            definition: self.clone(),
            start,
            gap_policy: ReplayGapPolicy::Strict,
            shared_storage: None,
        }
    }

    pub(super) fn capabilities(&self) -> Result<PipeCapabilities, PipeError> {
        let mut capabilities = vec![
            PipeCapability::FifoPerStream,
            PipeCapability::RetainedHistory,
            PipeCapability::ExplicitAcknowledgement,
        ];
        if self.durable {
            capabilities.extend([PipeCapability::DurableAcceptance, PipeCapability::Replay]);
        }
        if self.retention == RetentionPolicy::Backpressure {
            capabilities.push(PipeCapability::Backpressure);
        }
        Ok(PipeCapabilities::try_new(
            capabilities,
            Some(self.capacity),
        )?)
    }
}

impl From<&drasi_contracts::resources::QosChannelSettings> for QosChannelDefinition {
    fn from(settings: &drasi_contracts::resources::QosChannelSettings) -> Self {
        Self {
            stream: settings.stream.clone(),
            capacity: settings.capacity,
            durable: settings.durable,
            retention: settings.retention.into(),
        }
    }
}

impl QosChannelDefinition {
    /// The channel's resource-entry settings, with an optional journal entry
    /// size limit.
    pub fn settings(
        &self,
        max_entry_bytes: Option<NonZeroUsize>,
    ) -> drasi_contracts::resources::QosChannelSettings {
        drasi_contracts::resources::QosChannelSettings {
            stream: self.stream.clone(),
            capacity: self.capacity,
            durable: self.durable,
            retention: self.retention.into(),
            max_entry_bytes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QosPipeConfig {
    pub resource: ResourceId,
    pub subscriber: String,
    pub definition: QosChannelDefinition,
    /// Where this subscriber's read position starts when it has none yet.
    pub start: SubscriptionStart,
    pub gap_policy: ReplayGapPolicy,
    /// Keep the graph-owned provider live independently of the producer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_storage: Option<ResourceId>,
}

impl QosPipeConfig {
    pub fn with_shared_storage(mut self, resource: ResourceId) -> Self {
        self.shared_storage = Some(resource);
        self
    }

    /// Subscribes and binds this edge's pipe outside a graph, as the graph
    /// does when it binds the edge.
    pub async fn bind(
        &self,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ProvidedPipe, PipeError> {
        self.subscribe(resources).await?;
        self.create_with_resources(resources)
    }
}

impl PipeProvider for QosPipeConfig {
    fn specification(&self) -> Option<DesiredPipe> {
        Some(DesiredPipe::Qos(self.clone()))
    }
    fn multicast_subscription(&self) -> Option<(ResourceId, String)> {
        Some((self.resource.clone(), self.subscriber.clone()))
    }
    fn resource_dependencies(&self) -> BTreeMap<ResourceId, ResourcePurpose> {
        let mut resources = BTreeMap::from([(self.resource.clone(), ResourcePurpose::State)]);
        if let Some(storage) = &self.shared_storage {
            resources.insert(storage.clone(), ResourcePurpose::StateStore);
        }
        resources
    }
    fn capabilities(&self) -> Result<PipeCapabilities, PipeError> {
        self.definition.validate()?;
        if self.shared_storage.as_ref() == Some(&self.resource) {
            return Err(backend(
                "shared storage and QoS journal need distinct resource IDs",
            ));
        }
        drasi_contracts::data::validate_identifier("QoS subscriber", &self.subscriber)?;
        if self.gap_policy == ReplayGapPolicy::SkipWithNotification
            && self.definition.retention != RetentionPolicy::PruneOldest
        {
            return Err(backend("gap skipping requires explicitly lossy retention"));
        }
        self.definition.capabilities()
    }
    fn validate_resources(
        &self,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<(), PipeError> {
        self.capabilities()?;
        if let Some(resource) = resources.get(&self.resource) {
            let channel = resource
                .get::<QosChannel>()
                .map_err(|error| backend(error.to_string()))?;
            if channel.definition != self.definition {
                return Err(backend("QoS channel differs from its pipe declaration"));
            }
            if channel.is_shared() != self.shared_storage.is_some() {
                return Err(backend(
                    "shared QoS requires its graph-owned storage dependency",
                ));
            }
            if let Some(storage) = &self.shared_storage {
                let resource = resources
                    .get(storage)
                    .ok_or_else(|| backend("shared QoS storage resource is unavailable"))?;
                let required =
                    drasi_contracts::InstanceClaims::new().requiring(drasi_contracts::Claim::slot(
                        drasi_contracts::Capability::IndexedState,
                        "shared_storage",
                    ));
                drasi_contracts::check_dependency(&required, "shared_storage", resource.claims())
                    .map_err(|error| PipeError::Backend(error.into()))?;
                let provider = resource
                    .get::<crate::graph::QueryStateStoreResource>()
                    .map_err(|error| PipeError::Backend(error.into()))?;
                let store = channel.storage()?.ok_or(PipeError::Closed)?;
                if !provider
                    .0
                    .transaction_group()
                    .is_some_and(|group| group.contains(&store.transaction))
                {
                    return Err(backend("QoS journal belongs to a different storage group"));
                }
            }
        }
        Ok(())
    }
    fn create(&self) -> Result<ProvidedPipe, PipeError> {
        Err(backend("QoS pipe requires its declared channel resource"))
    }
    fn subscribe<'a>(
        &'a self,
        resources: &'a BTreeMap<ResourceId, ResourceHandle>,
    ) -> futures::future::BoxFuture<'a, Result<(), PipeError>> {
        Box::pin(async move {
            self.validate_resources(resources)?;
            resources
                .get(&self.resource)
                .ok_or_else(|| backend("QoS channel resource is unavailable"))?
                .get::<QosChannel>()
                .map_err(|error| backend(error.to_string()))?
                .subscribe(&self.subscriber, self.start)
                .await
        })
    }
    fn create_with_resources(
        &self,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ProvidedPipe, PipeError> {
        self.validate_resources(resources)?;
        let channel = resources
            .get(&self.resource)
            .ok_or_else(|| backend("QoS channel resource is unavailable"))?
            .get::<QosChannel>()
            .map_err(|error| backend(error.to_string()))?;
        channel.bind(&self.subscriber, self.gap_policy)
    }
}
