// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The mock bootstrap provider: a fixed batch of node inserts in the
//! namespace of the source it serves, as `drasi-source-mock`'s provider
//! emits. Its `Arc<str>` labels and properties cross the library boundary
//! as serialized envelopes, so it also exercises the bootstrap path of a
//! dynamically loaded library (issue #602).

use anyhow::Result;
use async_trait::async_trait;
use drasi_computation_contracts::{
    BootstrapLabels, ComponentId, ComputationBootstrapSnapshot, GraphChangeCodec,
    ImplementationIdentity,
};
use drasi_computation_plugin_sdk::{
    BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, ConfigDefinition, CreateRequest,
    ElementNamespace, NativeBootstrapProvider, NativeSourceProgress, QuiescentBootstrapProvider,
    Scope, ServedSource,
};
use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use std::sync::Arc;

/// The bootstrap provider's implementation name.
pub const MOCK_BOOTSTRAP: &str = "drasi.standard/mock-bootstrap";
/// Number of nodes each bootstrap session emits.
pub const MOCK_BOOTSTRAP_EVENT_COUNT: u64 = 10;
/// Label of the bootstrap nodes.
pub const BOOTSTRAP_LABEL: &str = "Bootstrap";

/// The provider takes no configuration: the served source and stream come
/// from the graph relation.
pub(crate) fn definition() -> ConfigDefinition {
    ConfigDefinition::try_new([]).expect("constant mock bootstrap configuration")
}

/// Creates [`MOCK_BOOTSTRAP`] providers.
pub struct MockBootstrapFactory;

impl BootstrapFactory for MockBootstrapFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata {
            implementation: ImplementationIdentity::try_new(MOCK_BOOTSTRAP, "1")
                .expect("constant implementation"),
            configuration_version: 1,
            configuration: definition().schema(),
            source_progress: false,
            independent_state: false,
            pairing: None,
        }
    }

    /// A quiescent, unpaired provider in the namespace of the source it is
    /// connected to.
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        self.metadata().configuration.validate(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: None,
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<NativeSourceProgress>,
    ) -> Result<NativeBootstrapProvider> {
        anyhow::ensure!(
            progress.is_none(),
            "the mock bootstrap does not establish a persistent source boundary"
        );
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        Ok(NativeBootstrapProvider::Quiescent(Arc::new(
            MockBootstrapProvider {
                served: session.served()?.clone(),
                labels: session.labels.clone(),
                query_scope: request
                    .scope
                    .clone()
                    .map(|scope| (scope, request.id.clone())),
            },
        )))
    }
}

/// Emits [`MOCK_BOOTSTRAP_EVENT_COUNT`] `Bootstrap` nodes `bootstrap_1` ...
/// with `value` (the sequence number) and `name` (the element ID).
pub struct MockBootstrapProvider {
    served: ServedSource,
    labels: Option<BootstrapLabels>,
    query_scope: Option<(Scope, ComponentId)>,
}

/// The bootstrap changes for `source`, in order.
pub fn bootstrap_changes(source: &ComponentId) -> Vec<SourceChange> {
    (1..=MOCK_BOOTSTRAP_EVENT_COUNT)
        .map(|sequence| {
            let id = format!("bootstrap_{sequence}");
            let mut properties = ElementPropertyMap::new();
            properties.insert(
                "value",
                ElementValue::Integer(i64::try_from(sequence).unwrap_or(i64::MAX)),
            );
            properties.insert("name", ElementValue::String(Arc::from(id.as_str())));
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(source.as_str(), &id),
                        labels: Arc::from([Arc::from(BOOTSTRAP_LABEL)]),
                        effective_from: 0,
                    },
                    properties,
                },
            }
        })
        .collect()
}

#[async_trait]
impl QuiescentBootstrapProvider for MockBootstrapProvider {
    fn validate_query_scope(
        &self,
        instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<()> {
        if let Some((scope, query)) = &self.query_scope {
            anyhow::ensure!(
                scope.instance_id == instance_id
                    && scope.graph_id == graph_id
                    && query == component_id,
                "mock bootstrap belongs to another query"
            );
        }
        Ok(())
    }

    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        let selected = self
            .labels
            .as_ref()
            .is_none_or(|labels| labels.requests_node(BOOTSTRAP_LABEL));
        let changes = if selected {
            bootstrap_changes(&self.served.source)
        } else {
            Vec::new()
        };
        let envelopes = changes
            .into_iter()
            .zip(1u64..)
            .map(|(change, sequence)| {
                GraphChangeCodec::encode_change(change, self.served.stream.clone(), sequence, None)
                    .map_err(anyhow::Error::from)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures::stream::iter(envelopes.into_iter().map(Ok))),
            watermarks: Vec::new(),
        })
    }

    /// The snapshot stream owns no workers or connections.
    async fn stop(&self) -> Result<()> {
        Ok(())
    }
}
