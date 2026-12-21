// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Component lifecycle status and the events that report its changes.

use drasi_contracts::ComponentRole;
use drasi_core_types::ComponentId;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::broadcast;

/// The lifecycle status of a component, as DrasiLib reports it.
///
/// Sources, queries, reactions and other graph components report it; it is
/// derived from the graph's observed lifecycle, realization and failure.
///
/// # Status Lifecycle
///
/// A typical component lifecycle follows this progression:
///
/// ```text
/// Added → Starting → Running → Stopping → Stopped
///              ↓                              ↓
///            Error                         Removed
/// ```
///
/// # Status Values
///
/// - **Added**: Component has been registered in the graph but not yet started
/// - **Starting**: Component is initializing (connecting to resources, loading data, etc.)
/// - **Running**: Component is actively processing (ingesting, querying, or delivering),
///   including a reaction retrying a delivery in place (its health is Degraded)
/// - **Stopping**: Component is shutting down gracefully
/// - **Stopped**: Component is not running (stopped after previously running)
/// - **Removed**: Component has been removed from the graph
/// - **Reconfiguring**: Component is paused for an update, or was replaced by a
///   new generation
/// - **Error**: Component failed (see `error_message` in its runtime information)
///
/// # Usage
///
/// The graph view ([`ComponentGraphView`](crate::ComponentGraphView)) and the
/// component events report this status. [`DrasiLib`](crate::DrasiLib) itself
/// reports a component's one state ([`crate::graph::LifecycleState`]) in
/// [`DrasiLib::component`](crate::DrasiLib::component) and
/// [`DrasiLib::components`](crate::DrasiLib::components):
///
/// ```no_run
/// use drasi_lib::graph::LifecycleState;
/// use drasi_lib::status::ComponentFilter;
/// use drasi_lib::{ComponentRole, DrasiLib};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder().with_id("my-server").build().await?;
/// core.start().await?;
///
/// // Check source state
/// let source = core.component("orders_db").await?;
/// match source.state {
///     LifecycleState::Running => println!("Source is running"),
///     LifecycleState::Failed => println!("Source failed: {:?}", source.failure),
///     state => println!("Source state: {state:?}"),
/// }
///
/// // Check every source, query and reaction
/// for role in [
///     ComponentRole::Source,
///     ComponentRole::ContinuousModel,
///     ComponentRole::Reaction,
/// ] {
///     for component in core.components(ComponentFilter::role(role)).await? {
///         println!("{role:?} {}: {:?}", component.name, component.state);
///     }
/// }
/// # Ok(())
/// # }
/// ```
///
/// ## Waiting for Component to Start
///
/// [`DrasiLib::watch`](crate::DrasiLib::watch) follows the instance's status
/// without polling.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum ComponentStatus {
    /// Component has been registered in the graph but not yet started.
    Added,
    /// Component is starting.
    Starting,
    /// Component is running.
    Running,
    /// Component is stopping.
    Stopping,
    /// Component is stopped, or its creation failure was acknowledged by a stop.
    Stopped,
    /// Component has been removed from the graph.
    Removed,
    /// Component is paused for an update, or was replaced by a new generation.
    Reconfiguring,
    /// Component failed.
    Error,
}

/// An event reporting a component's status change, addition or removal.
///
/// Events are translated from the graph's registry publications as they
/// happen and broadcast to every subscriber of the graph view
/// ([`crate::ComponentGraphView`]); each component's recent events are also
/// kept in a bounded history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentEvent {
    /// The component's UUID.
    pub component_id: ComponentId,
    /// The component's role.
    pub role: ComponentRole,
    /// The component's kind, `<publisher>.<role>/<name>`; `None` for a
    /// component a program built without a factory.
    #[serde(default)]
    pub kind: Option<Arc<str>>,
    /// The component's new status.
    pub status: ComponentStatus,
    /// When the graph published the change.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// A human-readable description, such as a failure message.
    pub message: Option<String>,
}

/// The sending side of the component event broadcast.
pub type ComponentEventBroadcastSender = broadcast::Sender<ComponentEvent>;
/// A receiver of the component event broadcast.
pub type ComponentEventBroadcastReceiver = broadcast::Receiver<ComponentEvent>;
