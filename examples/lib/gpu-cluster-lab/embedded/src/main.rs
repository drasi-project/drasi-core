// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GPU Cluster Lab's own host.
//!
//! It embeds DrasiLib: it links the plugins the lab's graph names, runs the
//! graph (`shared/gpu-demo.yaml`) as the `gpu-demo` instance, and serves Drasi
//! Server's management API and admin UI over that instance. Everything the lab
//! does is in the graph, the database and the control service; the host adds
//! nothing to them.

use anyhow::{ensure, Context, Result};
use axum::{routing::get, Json, Router};
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use drasi_server::{instance_registry::InstanceRegistry, InstanceHost, PluginRegistry};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::sync::RwLock;

#[cfg(test)]
mod tests;

const INSTANCE: &str = "gpu-demo";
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

/// The plugins the lab's graph names, linked statically: Drasi Core's, the
/// RocksDB store and the lab's telemetry simulator.
fn plugins() -> Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    drasi_server::register_core_plugins(&mut plugins)?;
    for definition in [
        gpu_lab::plugin(),
        drasi_source_postgres::plugin(),
        drasi_bootstrap_postgres::plugin(),
        drasi_continuous_middleware::plugin(),
        drasi_continuous_query::plugin(),
        drasi_continuous_policy::plugin(),
        drasi_continuous_optimizer::plugin(),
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
        .with_component_factories(plugins.factory_registry()?)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(HostManagementResources::new(
            plugins,
            drasi_continuous_query::default_middleware_registry(),
        )?))
        // The source's replication slot and the relay's store are found
        // again after a restart by the components' IDs.
        .with_predictable_component_ids(true)
        .with_definition(definition))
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
    ensure!(
        drasi_server::ui_assets::has_embedded_ui(),
        "Drasi Server UI assets are missing. Build drasi-server/ui before compiling gpu-runtime, or use ./demo build drasi."
    );
    for variable in REQUIRED {
        let value = std::env::var(variable).with_context(|| format!("{variable} is required"))?;
        ensure!(!value.trim().is_empty(), "{variable} is empty");
    }
    let address = std::env::var("LISTEN_ADDRESS").unwrap_or_else(|_| "0.0.0.0:8080".into());

    let plugins = plugins()?;
    let core = Arc::new(
        builder(&plugins, GraphDefinition::from_yaml(DEFINITION)?)?
            .build()
            .await?,
    );
    let registry = InstanceRegistry::new();
    registry
        .add(INSTANCE.into(), core.clone())
        .await
        .map_err(anyhow::Error::msg)?;
    let api = drasi_server::api::build_v1_router(
        registry,
        Arc::new(true),
        None,
        InstanceHost::new(Arc::new(RwLock::new(plugins)), Default::default()),
    );
    let app = Router::new()
        .route("/health", get(|| async { Json(json!({"status": "ok"})) }))
        .nest("/api/v1", api)
        .merge(drasi_server::ui_assets::embedded_ui_routes())
        .route(
            "/",
            get(|| async { axum::response::Redirect::temporary("/ui/?instance=gpu-demo") }),
        );
    let listener = tokio::net::TcpListener::bind(&address).await?;
    tracing::info!(address = %listener.local_addr()?, "serving the management API and the admin UI at /ui/?instance=gpu-demo");

    core.start().await?;
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            if let Err(error) = shutdown_signal().await {
                tracing::error!("waiting for a shutdown signal failed: {error:#}");
            }
        })
        .await;
    tokio::time::timeout(Duration::from_secs(60), core.shutdown())
        .await
        .context("the instance did not shut down in 60 seconds")??;
    served?;
    Ok(())
}
