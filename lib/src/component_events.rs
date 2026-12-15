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
/// Status is available through runtime information methods on [`DrasiLib`](crate::DrasiLib):
///
/// - [`get_source_status_by_name()`](crate::DrasiLib::get_source_status_by_name)
/// - [`get_continuous_model_status_by_name()`](crate::DrasiLib::get_continuous_model_status_by_name)
/// - [`get_reaction_status_by_name()`](crate::DrasiLib::get_reaction_status_by_name)
///
/// And through runtime info structs:
///
/// - [`SourceRuntime`](crate::SourceRuntime)
/// - [`ContinuousModelRuntime`](crate::ContinuousModelRuntime)
/// - [`ReactionRuntime`](crate::ReactionRuntime)
///
/// # Examples
///
/// ## Monitoring Component Status
///
/// ```no_run
/// use drasi_lib::{DrasiLib, ComponentStatus};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder().with_id("my-server").build().await?;
/// core.start().await?;
///
/// // Check source status
/// let source_status = core.get_source_status_by_name(&drasi_lib::ComponentName::try_new("orders_db")?).await?;
/// match source_status {
///     ComponentStatus::Running => println!("Source is running"),
///     ComponentStatus::Error => println!("Source has errors"),
///     ComponentStatus::Starting => println!("Source is starting up"),
///     _ => println!("Source status: {:?}", source_status),
/// }
///
/// // Get detailed info with status
/// let source_info = core.get_source_info_by_name(&drasi_lib::ComponentName::try_new("orders_db")?).await?;
/// if source_info.status == ComponentStatus::Error {
///     if let Some(error) = source_info.error_message {
///         eprintln!("Error: {}", error);
///     }
/// }
/// # Ok(())
/// # }
/// ```
///
/// ## Waiting for Component to Start
///
/// [`wait_for_status_by_name`](crate::wait_for_status_by_name) waits on the
/// graph's publications instead of polling.
///
/// ## Checking All Components
///
/// ```no_run
/// use drasi_lib::{DrasiLib, ComponentStatus};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder().with_id("my-server").build().await?;
/// core.start().await?;
///
/// // Check all sources
/// let sources = core.list_sources().await?;
/// for component in sources {
///     println!("Source {}: {:?}", component.id, component.status);
/// }
///
/// // Check all queries
/// let queries = core.list_continuous_models().await?;
/// for component in queries {
///     println!("Query {}: {:?}", component.id, component.status);
/// }
///
/// // Check all reactions
/// let reactions = core.list_reactions().await?;
/// for component in reactions {
///     println!("Reaction {}: {:?}", component.id, component.status);
/// }
/// # Ok(())
/// # }
/// ```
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
/// happen and broadcast to every subscriber
/// ([`crate::DrasiLib::subscribe_all_component_events`]); each component's
/// recent events are also kept in a bounded history.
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
