// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Runtime context types for plugin service injection.
//!
//! This module provides `SourceRuntimeContext` and `ReactionRuntimeContext` structs
//! that contain `Arc<T>` instances for drasi-lib provided services. These contexts
//! are provided to plugins when they are added to DrasiLib via the `initialize()` method.
//!
//! # Overview
//!
//! Instead of multiple `inject_*` methods, plugins now receive all services through
//! a single `initialize(context)` call. This provides:
//!
//! - **Single initialization point**: One call instead of multiple inject calls
//! - **Guaranteed complete initialization**: Context is complete or doesn't exist
//! - **Clearer API contract**: All available services visible at a glance
//! - **Extensibility**: New services can be added without changing traits
//!
//! # Example - Source Plugin
//!
//! ```no_run
//! use drasi_lib::context::SourceRuntimeContext;
//! use drasi_lib::sources::SourceBase;
//!
//! async fn initialize_source(base: &SourceBase, context: SourceRuntimeContext) {
//!     // Called from the source's initialize method.
//!     base.bind_runtime_context(context).await;
//! }
//! ```
//!
//! # Example - Reaction Plugin
//!
//! ```no_run
//! use drasi_lib::context::ReactionRuntimeContext;
//! use drasi_lib::reactions::ReactionBase;
//!
//! async fn initialize_reaction(base: &ReactionBase, context: ReactionRuntimeContext) {
//!     // Called from the reaction's initialize method.
//!     base.bind_runtime_context(context).await;
//! }
//! ```

use std::sync::Arc;

use crate::channels::ComponentUpdateSender;
use crate::identity::IdentityProvider;
use crate::reactions::SnapshotFetcher;
use crate::state_store::StateStoreProvider;
use crate::wal::WalProvider;

pub mod resource_observer;
pub use crate::workers;

pub use resource_observer::{ComponentResource, ComponentResourceObserver, PluginOrigin};

/// Context provided to Source plugins during initialization.
///
/// Contains `Arc<T>` instances for all drasi-lib provided services.
/// DrasiLib constructs this context when a source is added via `add_source()`.
///
/// # Available Services
///
/// - `instance_id`: The DrasiLib instance ID (for log routing isolation)
/// - `source_id`: The unique identifier for this source instance
/// - `state_store`: Optional persistent state storage (if configured)
/// - `update_tx`: lifecycle sender observed by the graph-owned adapter
/// - `resource_observer`: Optional observation of the source's selected provider instances
///
/// # Clone
///
/// This struct implements `Clone` and all fields use `Arc` internally,
/// making cloning cheap (just reference count increments).
#[derive(Clone)]
pub struct SourceRuntimeContext {
    /// Host-local log destination. Never serialized or passed as a Rust pointer across FFI.
    pub log_binding: Option<crate::observability::ComponentLogBinding>,
    /// DrasiLib instance ID (for log routing isolation)
    pub instance_id: String,

    /// Unique identifier for this source instance
    pub source_id: crate::ComponentId,

    /// Optional persistent state storage.
    ///
    /// This is `Some` if a state store provider was configured on DrasiLib,
    /// otherwise `None`. Sources can use this to persist state across restarts.
    pub state_store: Option<Arc<dyn StateStoreProvider>>,

    /// Lifecycle sender for graph-owned status observation.
    ///
    /// The graph-owned plugin adapter observes updates and reports lifecycle
    /// outcomes to ComputationGraph, which publishes component events.
    pub update_tx: ComponentUpdateSender,

    /// Optional identity provider for credential injection.
    ///
    /// This is `Some` if the host has configured an identity provider for this component.
    /// Sources can use this to obtain authentication credentials (passwords, tokens,
    /// certificates) for connecting to external systems.
    pub identity_provider: Option<Arc<dyn IdentityProvider>>,

    /// Optional Write-Ahead Log provider for durable event persistence.
    ///
    /// This is `Some` if a WAL provider was configured on DrasiLib. Transient sources
    /// (HTTP, gRPC, Application) use this to persist incoming events before ACKing
    /// the caller, enabling crash recovery and replay for persistent queries.
    pub wal_provider: Option<Arc<dyn WalProvider>>,

    /// Optional host-local observer for providers selected by this source.
    ///
    /// The computation runtime supplies an observer scoped to one component
    /// generation. Legacy contexts and plugin-side FFI contexts leave this unset.
    pub resource_observer: Option<Arc<dyn ComponentResourceObserver>>,
}

impl SourceRuntimeContext {
    /// Create a new source runtime context.
    ///
    /// This is typically called by `SourceManager` when adding a source to DrasiLib.
    /// Plugin developers do not need to call this directly.
    ///
    /// # Arguments
    ///
    /// * `instance_id` - The DrasiLib instance ID
    /// * `source_id` - The unique identifier for this source
    /// * `state_store` - Optional persistent state storage
    /// * `update_tx` - lifecycle sender, or an ordinary MPSC sender for compatibility
    /// * `identity_provider` - Optional identity provider for credential injection
    pub fn new(
        instance_id: impl Into<String>,
        source_id: crate::ComponentId,
        state_store: Option<Arc<dyn StateStoreProvider>>,
        update_tx: impl Into<ComponentUpdateSender>,
        identity_provider: Option<Arc<dyn IdentityProvider>>,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            source_id,
            log_binding: None,
            state_store,
            update_tx: update_tx.into(),
            identity_provider,
            wal_provider: None,
            resource_observer: None,
        }
    }

    /// Get the DrasiLib instance ID.
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// Get the source's unique identifier.
    pub fn source_id(&self) -> &crate::ComponentId {
        &self.source_id
    }

    /// Get a reference to the state store if configured.
    ///
    /// Returns `Some(&Arc<dyn StateStoreProvider>)` if a state store was configured,
    /// otherwise `None`.
    pub fn state_store(&self) -> Option<&Arc<dyn StateStoreProvider>> {
        self.state_store.as_ref()
    }
}

impl std::fmt::Debug for SourceRuntimeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceRuntimeContext")
            .field("instance_id", &self.instance_id)
            .field("source_id", &self.source_id)
            .field(
                "state_store",
                &self.state_store.as_ref().map(|_| "<StateStoreProvider>"),
            )
            .field("update_tx", &"<ComponentUpdateSender>")
            .field(
                "identity_provider",
                &self
                    .identity_provider
                    .as_ref()
                    .map(|_| "<IdentityProvider>"),
            )
            .field(
                "wal_provider",
                &self.wal_provider.as_ref().map(|_| "<WalProvider>"),
            )
            .field(
                "resource_observer",
                &self
                    .resource_observer
                    .as_ref()
                    .map(|_| "<ComponentResourceObserver>"),
            )
            .finish()
    }
}

/// Context provided to Reaction plugins during initialization.
///
/// Contains `Arc<T>` instances for all drasi-lib provided services.
/// DrasiLib constructs this context when a reaction is added via `add_reaction()`.
///
/// # Available Services
///
/// - `instance_id`: The DrasiLib instance ID (for log routing isolation)
/// - `reaction_id`: The unique identifier for this reaction instance
/// - `state_store`: Optional persistent state storage (if configured)
/// - `update_tx`: lifecycle sender observed by the graph-owned adapter
/// - `identity_provider`: Optional identity provider for credential injection
/// - `resource_observer`: Optional observation of the reaction's selected provider instances
///
/// # Clone
///
/// This struct implements `Clone` and all fields use `Arc` internally,
/// making cloning cheap (just reference count increments).
#[derive(Clone)]
pub struct ReactionRuntimeContext {
    /// Host-local log destination. Never serialized or passed as a Rust pointer across FFI.
    pub log_binding: Option<crate::observability::ComponentLogBinding>,
    /// DrasiLib instance ID (for log routing isolation)
    pub instance_id: String,

    /// Unique identifier for this reaction instance
    pub reaction_id: crate::ComponentId,

    /// Ordered, graph-resolved query bindings for this reaction generation.
    pub query_ids: Vec<crate::ComponentId>,

    /// Optional persistent state storage.
    ///
    /// This is `Some` if a state store provider was configured on DrasiLib,
    /// otherwise `None`. Reactions can use this to persist state across restarts.
    pub state_store: Option<Arc<dyn StateStoreProvider>>,

    /// Lifecycle sender for graph-owned status observation.
    ///
    /// The graph-owned plugin adapter observes updates and reports lifecycle
    /// outcomes to ComputationGraph, which publishes component events.
    pub update_tx: ComponentUpdateSender,

    /// Optional identity provider for credential injection.
    ///
    /// This is `Some` if the host has configured an identity provider for this component.
    /// Reactions can use this to obtain authentication credentials (passwords, tokens,
    /// certificates) for connecting to external systems.
    pub identity_provider: Option<Arc<dyn IdentityProvider>>,

    /// Optional snapshot fetcher for on-demand query snapshot access.
    ///
    /// This is `Some` when the host supplies graph-owned query readers. Reactions can
    /// use this to fetch the current result set of any subscribed query at any time,
    /// not just during bootstrap.
    ///
    /// The fetcher is scoped to the reaction's configured query IDs — attempting to
    /// fetch a snapshot for an unsubscribed query will return an error.
    pub snapshot_fetcher: Option<Arc<dyn SnapshotFetcher>>,

    /// Optional host-local observer for providers selected by this reaction.
    ///
    /// The computation runtime supplies an observer scoped to one component
    /// generation. Legacy contexts and plugin-side FFI contexts leave this unset.
    pub resource_observer: Option<Arc<dyn ComponentResourceObserver>>,

    /// Optional lookup between permanent component IDs and their current names.
    ///
    /// The computation runtime supplies this so a reaction can translate
    /// user-facing names (for example route keys) into the permanent IDs carried
    /// by delivered results. Names can change at runtime; IDs cannot.
    pub component_directory: Option<Arc<dyn ComponentDirectory>>,
}

/// Lookup between permanent component IDs and their current names.
///
/// Answers reflect the latest published graph, so a name returned now may differ
/// after a rename. Plugins that key behavior by name should resolve names once
/// and retain the resulting IDs.
pub trait ComponentDirectory: Send + Sync {
    /// The current name of the component with this ID, if it exists.
    fn name_of(&self, id: &crate::ComponentId) -> Option<crate::ComponentName>;
    /// The ID of the component that currently has this name, if any.
    fn id_of(&self, name: &crate::ComponentName) -> Option<crate::ComponentId>;
}

/// A reaction input identified by its permanent ID and its current name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputBinding {
    pub id: crate::ComponentId,
    /// `None` when no directory is available or the component is not found.
    pub name: Option<crate::ComponentName>,
}

impl ReactionRuntimeContext {
    /// The reaction's bound query inputs, each with its current name when known.
    pub fn query_bindings(&self) -> Vec<InputBinding> {
        self.query_ids
            .iter()
            .map(|id| InputBinding {
                id: id.clone(),
                name: self
                    .component_directory
                    .as_ref()
                    .and_then(|directory| directory.name_of(id)),
            })
            .collect()
    }

    /// Create a new reaction runtime context.
    ///
    /// This is typically called by `ReactionManager` when adding a reaction to DrasiLib.
    /// Plugin developers do not need to call this directly.
    ///
    /// # Arguments
    ///
    /// * `instance_id` - The DrasiLib instance ID
    /// * `reaction_id` - The unique identifier for this reaction
    /// * `state_store` - Optional persistent state storage
    /// * `update_tx` - lifecycle sender, or an ordinary MPSC sender for compatibility
    /// * `identity_provider` - Optional identity provider for credential injection
    pub fn new(
        instance_id: impl Into<String>,
        reaction_id: crate::ComponentId,
        query_ids: Vec<crate::ComponentId>,
        state_store: Option<Arc<dyn StateStoreProvider>>,
        update_tx: impl Into<ComponentUpdateSender>,
        identity_provider: Option<Arc<dyn IdentityProvider>>,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            reaction_id,
            query_ids,
            log_binding: None,
            state_store,
            update_tx: update_tx.into(),
            identity_provider,
            snapshot_fetcher: None,
            resource_observer: None,
            component_directory: None,
        }
    }

    /// Get the DrasiLib instance ID.
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// Get the reaction's unique identifier.
    pub fn reaction_id(&self) -> &crate::ComponentId {
        &self.reaction_id
    }

    /// Get a reference to the state store if configured.
    pub fn state_store(&self) -> Option<&Arc<dyn StateStoreProvider>> {
        self.state_store.as_ref()
    }
}

impl std::fmt::Debug for ReactionRuntimeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReactionRuntimeContext")
            .field("instance_id", &self.instance_id)
            .field("reaction_id", &self.reaction_id)
            .field(
                "state_store",
                &self.state_store.as_ref().map(|_| "<StateStoreProvider>"),
            )
            .field("update_tx", &"<ComponentUpdateSender>")
            .field(
                "identity_provider",
                &self
                    .identity_provider
                    .as_ref()
                    .map(|_| "<IdentityProvider>"),
            )
            .field(
                "snapshot_fetcher",
                &self.snapshot_fetcher.as_ref().map(|_| "<SnapshotFetcher>"),
            )
            .field(
                "resource_observer",
                &self
                    .resource_observer
                    .as_ref()
                    .map(|_| "<ComponentResourceObserver>"),
            )
            .field(
                "component_directory",
                &self
                    .component_directory
                    .as_ref()
                    .map(|_| "<ComponentDirectory>"),
            )
            .finish()
    }
}

/// Context provided to Query components during initialization.
///
/// Contains the DrasiLib instance ID and update channel for status reporting.
/// Constructed by `QueryManager` when a query is added via `add_query()`.
///
/// Unlike sources and reactions, queries are internal to drasi-lib (not plugins),
/// but still follow the same context-based initialization pattern for consistency.
///
/// # Clone
///
/// This struct implements `Clone` and uses `Arc` internally for the update channel,
/// making cloning cheap (just reference count increments).
#[derive(Clone)]
pub struct QueryRuntimeContext {
    /// DrasiLib instance ID (for log routing isolation)
    pub instance_id: String,

    /// Unique identifier for this query instance
    pub query_id: crate::ComponentId,

    /// Lifecycle sender for graph-owned status observation.
    ///
    /// Plugin-facing status channel. Graph-owned adapters report lifecycle
    /// outcomes to ComputationGraph, which publishes component events.
    pub update_tx: ComponentUpdateSender,
}

impl QueryRuntimeContext {
    /// Create a new query runtime context.
    ///
    /// This is typically called by `QueryManager` when adding a query to DrasiLib.
    ///
    /// # Arguments
    ///
    /// * `instance_id` - The DrasiLib instance ID
    /// * `query_id` - The unique identifier for this query
    /// * `update_tx` - lifecycle sender, or an ordinary MPSC sender for compatibility
    pub fn new(
        instance_id: impl Into<String>,
        query_id: crate::ComponentId,
        update_tx: impl Into<ComponentUpdateSender>,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            query_id,
            update_tx: update_tx.into(),
        }
    }

    /// Get the DrasiLib instance ID.
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// Get the query's unique identifier.
    pub fn query_id(&self) -> &crate::ComponentId {
        &self.query_id
    }
}

impl std::fmt::Debug for QueryRuntimeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueryRuntimeContext")
            .field("instance_id", &self.instance_id)
            .field("query_id", &self.query_id)
            .field("update_tx", &"<ComponentUpdateSender>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state_store::MemoryStateStoreProvider;
    use std::sync::Arc;

    fn test_update_tx() -> ComponentUpdateSender {
        tokio::sync::mpsc::channel(32).0.into()
    }

    #[tokio::test]
    async fn test_source_runtime_context_creation() {
        let state_store = Arc::new(MemoryStateStoreProvider::new());
        let update_tx = test_update_tx();

        let context = SourceRuntimeContext::new(
            "test-instance",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            Some(state_store),
            update_tx,
            None,
        );

        assert_eq!(context.instance_id(), "test-instance");
        assert_eq!(
            context.source_id(),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID")
        );
        assert!(context.state_store().is_some());
    }

    #[tokio::test]
    async fn test_source_runtime_context_without_state_store() {
        let update_tx = test_update_tx();

        let context = SourceRuntimeContext::new(
            "test-instance",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            None,
            update_tx,
            None,
        );

        assert_eq!(
            context.source_id(),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID")
        );
        assert!(context.state_store().is_none());
    }

    #[tokio::test]
    async fn test_source_runtime_context_clone() {
        let state_store = Arc::new(MemoryStateStoreProvider::new());
        let update_tx = test_update_tx();

        let context = SourceRuntimeContext::new(
            "test-instance",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            Some(state_store),
            update_tx,
            None,
        );

        let cloned = context.clone();
        assert_eq!(cloned.source_id(), context.source_id());
    }

    #[tokio::test]
    async fn test_reaction_runtime_context_creation() {
        let state_store = Arc::new(MemoryStateStoreProvider::new());
        let update_tx = test_update_tx();

        let context = ReactionRuntimeContext::new(
            "test-instance",
            crate::ComponentId::try_new("00000000-0000-0000-0000-000000000021")
                .expect("fixture UUID"),
            vec![],
            Some(state_store),
            update_tx,
            None,
        );

        assert_eq!(context.instance_id(), "test-instance");
        assert_eq!(
            context.reaction_id(),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000021")
                .expect("fixture UUID")
        );
        assert!(context.state_store().is_some());
    }

    #[tokio::test]
    async fn test_reaction_runtime_context_without_state_store() {
        let update_tx = test_update_tx();

        let context = ReactionRuntimeContext::new(
            "test-instance",
            crate::ComponentId::try_new("00000000-0000-0000-0000-000000000021")
                .expect("fixture UUID"),
            vec![],
            None,
            update_tx,
            None,
        );

        assert_eq!(
            context.reaction_id(),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000021")
                .expect("fixture UUID")
        );
        assert!(context.state_store().is_none());
    }

    #[tokio::test]
    async fn test_reaction_runtime_context_clone() {
        let state_store = Arc::new(MemoryStateStoreProvider::new());
        let update_tx = test_update_tx();

        let context = ReactionRuntimeContext::new(
            "test-instance",
            crate::ComponentId::try_new("00000000-0000-0000-0000-000000000021")
                .expect("fixture UUID"),
            vec![],
            Some(state_store),
            update_tx,
            None,
        );

        let cloned = context.clone();
        assert_eq!(cloned.reaction_id(), context.reaction_id());
    }

    #[test]
    fn test_source_runtime_context_debug() {
        let update_tx = test_update_tx();
        let context = SourceRuntimeContext::new(
            "test-instance",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000051")
                .expect("fixture UUID"),
            None,
            update_tx,
            None,
        );
        let debug_str = format!("{context:?}");
        assert!(debug_str.contains("SourceRuntimeContext"));
        assert!(debug_str.contains("test"));
    }

    #[test]
    fn test_reaction_runtime_context_debug() {
        let update_tx = test_update_tx();
        let context = ReactionRuntimeContext::new(
            "test-instance",
            crate::ComponentId::try_new("00000000-0000-0000-0000-000000000051")
                .expect("fixture UUID"),
            vec![],
            None,
            update_tx,
            None,
        );
        let debug_str = format!("{context:?}");
        assert!(debug_str.contains("ReactionRuntimeContext"));
        assert!(debug_str.contains("test"));
    }

    #[tokio::test]
    async fn test_query_runtime_context_creation() {
        let update_tx = test_update_tx();
        let context = QueryRuntimeContext::new(
            "test-instance",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000050")
                .expect("fixture UUID"),
            update_tx,
        );

        assert_eq!(context.instance_id(), "test-instance");
        assert_eq!(
            context.query_id(),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000050")
                .expect("fixture UUID")
        );
    }

    #[tokio::test]
    async fn test_query_runtime_context_clone() {
        let update_tx = test_update_tx();
        let context = QueryRuntimeContext::new(
            "test-instance",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000050")
                .expect("fixture UUID"),
            update_tx,
        );

        let cloned = context.clone();
        assert_eq!(cloned.query_id(), context.query_id());
        assert_eq!(cloned.instance_id(), context.instance_id());
    }

    #[test]
    fn test_query_runtime_context_debug() {
        let update_tx = test_update_tx();
        let context = QueryRuntimeContext::new(
            "test-instance",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000050")
                .expect("fixture UUID"),
            update_tx,
        );
        let debug_str = format!("{context:?}");
        assert!(debug_str.contains("QueryRuntimeContext"));
        assert!(debug_str.contains(context.query_id().as_str()));
    }
}
