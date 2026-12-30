// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GPU Cluster Lab's own host.
//!
//! It embeds DrasiLib: it links the plugins the lab's graph names, runs the
//! graph (`shared/gpu-demo.yaml`) as the `gpu-demo` instance, and serves two
//! reads of its own: `/health`, and `/graph`, the states of the graph's
//! components as the lab's page reads them. The SSE reaction of the graph
//! serves its event stream and its snapshots on its own listener. Everything
//! the lab does is in the graph, the database and the control service; the
//! host adds nothing to them.

use anyhow::{ensure, Context, Result};
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Json, Router};
use drasi_host_sdk::plugin_registry::PluginRegistry;
use drasi_host_sdk::plugins::PluginLibrary;
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::status::{Cause, ChangeStatus, ComponentFilter, ComponentInfo};
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

#[cfg(test)]
mod tests;

/// The lab's graph.
const DEFINITION: &str = include_str!("../../shared/gpu-demo.yaml");
/// What the graph reads from the environment and has no default for.
const REQUIRED: [&str; 5] = [
    "PGHOST",
    "REPLICATION_PASSWORD",
    "GPU_STATE_DIR",
    "PLAN_ENDPOINT",
    "INTERNAL_TOKEN",
];

/// The plugins the lab's graph names, linked statically: the RocksDB state
/// store, DrasiLib's built-in bridge, Drasi Core's plugins and the lab's
/// telemetry simulator.
fn plugins() -> Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    for definition in [
        drasi_state_store_rocksdb::provider::plugin(),
        drasi_bridge::built_in(),
        gpu_lab::plugin(),
        drasi_source_postgres::plugin(),
        drasi_bootstrap_provider_postgres::plugin(),
        drasi_continuous_model_middleware::plugin(),
        drasi_continuous_model_query::plugin(),
        drasi_continuous_model_policy::plugin(),
        drasi_continuous_model_optimizer::plugin(),
        drasi_reaction_http::plugin(),
        drasi_reaction_sse::plugin(),
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(definition?)?)?;
    }
    Ok(plugins)
}

/// The builder of the instance that runs `definition` with `plugins`.
fn builder(plugins: &PluginRegistry, definition: GraphDefinition) -> Result<DrasiLibBuilder> {
    Ok(DrasiLib::builder()
        .with_plugins(plugins)
        // The source's replication slot and the relay's store are found
        // again after a restart by the components' IDs.
        .with_predictable_component_ids(true)
        .with_definition(definition))
}

/// What keeps `component` from running, in DrasiLib's words: the problem it
/// has itself, the problem of another component that holds it back, or what
/// it waits for; else the failure on record. `None` for a component with
/// nothing in its way.
fn problem(component: &ComponentInfo, causes: &[Cause]) -> Option<String> {
    if let Some(cause) = causes
        .iter()
        .find(|cause| cause.component == component.name)
    {
        return Some(format!("{}; fix: {}", cause.problem, cause.fix));
    }
    let holding: Vec<String> = causes
        .iter()
        .filter(|cause| cause.holds_back.contains(&component.name))
        .map(ToString::to_string)
        .collect();
    if !holding.is_empty() {
        return Some(format!("held back by {}", holding.join("; ")));
    }
    if !component.waiting_for.is_empty() {
        let waits: Vec<String> = component
            .waiting_for
            .iter()
            .map(ToString::to_string)
            .collect();
        return Some(format!("waits for {}", waits.join(", ")));
    }
    component
        .failure
        .as_ref()
        .map(|failure| failure.cause.clone())
}

/// The graph as the lab's page reads it (`shared/ui/src/labGraph.ts`):
/// whether the instance runs, whether the graph is Settled, and each
/// component with its role, kind, state and problem.
async fn graph_view(core: &DrasiLib) -> drasi_lib::Result<Value> {
    let status = core.status().await?;
    let mut components = core.components(ComponentFilter::all()).await?;
    components.sort_by(|left, right| left.name.cmp(&right.name));
    let components: Vec<Value> = components
        .iter()
        .map(|component| {
            json!({
                "name": component.name,
                "role": component.role.as_str(),
                "kind": component.kind,
                "state": component.state.name(),
                "problem": problem(component, &status.needs_fixing),
            })
        })
        .collect();
    Ok(json!({
        "running": status.running,
        "settled": status.change == ChangeStatus::Settled,
        "components": components,
    }))
}

async fn graph(State(core): State<Arc<DrasiLib>>) -> axum::response::Response {
    match graph_view(&core).await {
        Ok(view) => ([("cache-control", "no-store")], Json(view)).into_response(),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [("cache-control", "no-store")],
            Json(json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

/// The host's routes over `core`.
fn router(core: Arc<DrasiLib>) -> Router {
    Router::new()
        .route("/health", get(|| async { Json(json!({"status": "ok"})) }))
        .route("/graph", get(graph))
        .with_state(core)
}

/// Completes on Ctrl+C or, on Unix, a termination signal.
async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            signal = tokio::signal::ctrl_c() => signal?,
            signal = terminate.recv() => ensure!(signal.is_some(), "the termination signal stream closed"),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    // DrasiLib's default logging service prints with the RUST_LOG filter and
    // captures component logs. The instance this host builds uses it; a
    // subscriber of the host's own would make that build fail.
    let _logging = drasi_lib::init_default_subscriber()?;
    for variable in REQUIRED {
        let value = std::env::var(variable).with_context(|| format!("{variable} is required"))?;
        ensure!(!value.trim().is_empty(), "{variable} is empty");
    }
    let address = std::env::var("LISTEN_ADDRESS").unwrap_or_else(|_| "0.0.0.0:8080".into());

    let core = Arc::new(
        builder(&plugins()?, GraphDefinition::from_yaml(DEFINITION)?)?
            .build()
            .await?,
    );
    let listener = tokio::net::TcpListener::bind(&address).await?;
    tracing::info!(address = %listener.local_addr()?, "serving /health and /graph");

    core.start().await?;
    let served = axum::serve(listener, router(core.clone()))
        .with_graceful_shutdown(async {
            if let Err(error) = shutdown_signal().await {
                tracing::error!("waiting for a shutdown signal failed: {error:#}");
            }
        })
        .await;
    tokio::time::timeout(Duration::from_secs(60), core.shutdown())
        .await
        .context("the instance did not shut down in 60 seconds")?
        .result?;
    served?;
    Ok(())
}
