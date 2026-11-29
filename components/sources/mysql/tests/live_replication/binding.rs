// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Single-owner progress and bootstrap binding checks that need no server.

use crate::lifecycle_ctx;

use super::*;
use anyhow::Result;
use drasi_core::computation::ComputationIndexProvider;
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::computation::v1::*;
use std::{path::Path, sync::Arc};

fn id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}
fn stream(name: &str) -> StreamId {
    StreamId::try_new(name).expect("stream")
}
fn owner(graph: &str) -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new(graph, id(743)).expect("owner"))
}

fn resource(
    builder: ComputationGraphBuilder,
    name: &str,
    role: ResourceRole,
    handle: ResourceHandle,
) -> Result<ComputationGraphBuilder> {
    let id = ResourceId::try_new(name)?;
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: id.clone(),
            role,
            ownership: ResourceOwnership::Borrowed,
            binding: Arc::from(name),
        })?
        .provide_resource(id, handle)?)
}

fn indexes(path: &Path) -> Result<Arc<dyn ComputationIndexProvider>> {
    Ok(Arc::new(RocksDbComputationProvider::new(
        path,
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
        ),
    )))
}

/// Replay requires durable progress, declared in the source's description:
/// the graph refuses binding it to volatile (or undeclared) progress, records
/// the incompatibility on the source node and never starts it. Port 9 has no
/// MySQL server, so a start would fail differently.
#[tokio::test(flavor = "current_thread")]
async fn replay_bound_to_volatile_progress_is_refused_at_binding() -> Result<()> {
    for capabilities in [Some(ResourceCapabilities::VOLATILE), None] {
        let owner = owner("plugin-mysql");
        let mut settings = config(9, MySqlOutput::Transactions);
        settings.replay = Some(MySqlRetention::Server);
        settings.start = MySqlStartPosition::Position {
            file: "mysql-bin.000001".into(),
            position: 4,
        };
        let factory = plugin::source_factory(drasi_source_mysql::MYSQL_TRANSACTIONS)?;
        // The source's progress is its own port view; this binding names
        // the storage that keeps it, which replay requires to be durable.
        drop(owner);
        let handle = ResourceHandle::new(
            ResourceRole::IndexBackend,
            Arc::new(drasi_lib::computation::v1::QueryIndexProviderResource(
                Arc::new(drasi_core::computation::InMemoryComputationProvider),
            )),
        );
        let handle = match capabilities {
            Some(capabilities) => handle.with_capabilities(capabilities),
            None => handle,
        };
        let mut specification = plugin::specification(&factory, id(77), &settings, "changes")?;
        specification.dependencies.insert(
            Arc::from("source_progress"),
            vec![ResourceId::try_new("progress")?],
        );
        let builder = resource(
            ComputationGraph::builder("plugin-mysql"),
            "progress",
            ResourceRole::IndexBackend,
            handle,
        )?;
        let builder = resource(
            builder,
            "settings",
            ResourceRole::SecretStore,
            ResourceHandle::new(
                ResourceRole::SecretStore,
                Arc::new(ConfigurationResolverResource(plugin::Secrets::of(
                    &settings,
                ))),
            ),
        )?;
        let builder = builder
            .component(
                ComponentName::try_new("source").expect("fixture component name"),
                specification,
                factory,
            )
            .bind_stream(
                Endpoint::new(id(77), PortId::try_new("out")?),
                stream("changes"),
            );
        let failure = plugin::node_failure(builder, &id(77)).await?;
        anyhow::ensure!(
            failure.phase == FailurePhase::Binding
                && matches!(
                    failure.cause.underlying(),
                    GraphError::Incompatible {
                        source: Incompatibility::ResourceDurability { .. },
                        ..
                    }
                ),
            "{capabilities:?}: {failure:?}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_query_rejects_a_same_named_bootstrap_reader_substitute_before_database_io() -> Result<()>
{
    let actual = owner("graph");
    let substitute = owner("graph");
    let mut settings = config(9, MySqlOutput::Transactions);
    settings.replay = Some(MySqlRetention::UntilProcessed);
    settings.start = MySqlStartPosition::Snapshot {
        lock_timeout_ms: NonZeroU64::new(1000).expect("timeout"),
    };
    let snapshot = Arc::new(MySqlSnapshot::new(
        id(77),
        stream("changes"),
        settings,
        substitute,
    )?);
    let path = tempfile::tempdir()?;
    let definition = ContinuousQueryDefinition {
        graph_id: actual.graph_id().into(),
        id: actual.component_id().clone(),
        query: "MATCH (n:items) RETURN n.id AS id, n.value AS value".into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: stream(&format!("{}/results", actual.component_id())),
        outbox_capacity: NonZeroUsize::new(20).expect("capacity"),
    };
    let mut query = LiveQuery::new(definition, indexes(path.path())?)?
        .configured(
            QueryRecoveryPolicy::Strict,
            Some(config(3306, MySqlOutput::Transactions).transactions),
        )?
        .with_source_progress(actual)?
        .with_bootstrap(snapshot);
    let started = query.start(&lifecycle_ctx::start()).await;
    let stopped = query.stop(&lifecycle_ctx::stop()).await;
    let failure = started.expect_err("same name cannot substitute the actual owner");
    anyhow::ensure!(
        // The query plugin refuses the provider when it is bound.
        failure.to_string().contains("actual progress owner")
            || failure.to_string().contains("actual processing owner"),
        "{failure:#}"
    );
    stopped?;
    Ok(())
}
