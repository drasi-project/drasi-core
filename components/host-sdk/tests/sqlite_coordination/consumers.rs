// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::lifecycle_ctx;

use super::*;
use async_trait::async_trait;

const FIRST_ID: &str = "00000000-0000-0000-0000-000000000601";
const SECOND_ID: &str = "00000000-0000-0000-0000-000000000602";
const THIRD_ID: &str = "00000000-0000-0000-0000-000000000603";

struct RetainedInitialSnapshot(ChangeEnvelope);
#[async_trait]
impl ComputationBootstrapProvider for RetainedInitialSnapshot {
    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        let transaction = SourceTransactionCodec::decode(&self.0, limits())?;
        let changes = transaction
            .into_changes()
            .into_iter()
            .enumerate()
            .map(|(index, change)| {
                GraphChangeCodec::encode_change(change, stream("snapshot"), index as u64 + 1, None)
                    .map_err(Into::into)
            })
            .collect::<Vec<Result<ChangeEnvelope>>>();
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures_util::stream::iter(changes)),
            watermarks: vec![BootstrapWatermark {
                producer: None,
                stream: stream("changes"),
                source_id: Some(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                        .expect("fixture UUID"),
                ),
                sequence: 1,
                position: self.0.system().source_position().cloned(),
            }],
        })
    }
}

fn owner(component_id: &str) -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new(GRAPH, id(component_id)).expect("consumer owner"))
}

fn group(owners: &[Arc<QuerySourceProgress>]) -> Arc<ConsumerProgressSet> {
    Arc::new(
        ConsumerProgressSet::new(GRAPH, id(SOURCE_ID), owners.iter().cloned())
            .expect("consumer set"),
    )
}

async fn consumer(
    path: &Path,
    owner: Arc<QuerySourceProgress>,
    output_stream: &str,
) -> Result<ContinuousQueryTransformer> {
    consumer_with_recovery(path, owner, output_stream, QueryRecoveryPolicy::Strict).await
}

async fn consumer_with_recovery(
    path: &Path,
    owner: Arc<QuerySourceProgress>,
    output_stream: &str,
    recovery: QueryRecoveryPolicy,
) -> Result<ContinuousQueryTransformer> {
    consumer_with_text(
        path,
        owner,
        output_stream,
        recovery,
        "MATCH (n:items) RETURN n.id AS id, n.value AS value",
    )
    .await
}

async fn consumer_with_text(
    path: &Path,
    owner: Arc<QuerySourceProgress>,
    output_stream: &str,
    recovery: QueryRecoveryPolicy,
    text: &str,
) -> Result<ContinuousQueryTransformer> {
    let provider = Arc::new(RocksDbComputationProvider::new(
        path.join(owner.component_id().as_str()),
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
        ),
    ));
    ContinuousQueryTransformer::new_configured(
        ContinuousQueryDefinition {
            graph_id: GRAPH.into(),
            id: owner.component_id().clone(),
            query: text.into(),
            language: ComputationQueryLanguage::Cypher,
            output_stream: stream(output_stream),
            outbox_capacity: size(8),
        },
        provider,
        QueryOptions {
            recovery,
            ..Default::default()
        },
        QueryExecutionSettings {
            source_transactions: Some(limits()),
            ..Default::default()
        },
        None,
    )
    .await?
    .with_source_progress(owner)
}

async fn group_replay() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = port()?;
    let sql = Sql::new(port)?;
    let first = owner(FIRST_ID);
    let second = owner(SECOND_ID);
    let owners = group(&[first.clone(), second.clone()]);
    let mut source = shared_source(config(directory.path(), port), owners).await?;
    let mut one = consumer(directory.path(), first, "first/out").await?;
    let mut two = consumer(directory.path(), second, "second/out").await?;
    one.start(&lifecycle_ctx::start()).await?;
    two.start(&lifecycle_ctx::start()).await?;
    source.start(&lifecycle_ctx::start()).await?;
    sql.execute(&[
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)",
        "INSERT INTO items VALUES(1,'first')",
    ])
    .await?;
    let original = next(&mut source).await?;
    apply(&mut one, original.clone()).await?;
    sql.query("SELECT id FROM items").await?;
    source.stop(&lifecycle_ctx::stop()).await?;
    assert_eq!(journal_state(directory.path())?.0, 1);
    assert_eq!(
        journal_state(directory.path())?.1,
        0,
        "slow consumer must retain the record"
    );
    source.start(&lifecycle_ctx::start()).await?;
    let replay = next(&mut source).await?;
    assert_eq!(
        replay.envelope.system().source_position(),
        original.envelope.system().source_position()
    );
    assert!(replay.envelope.system().sequence() > original.envelope.system().sequence());
    assert!(apply(&mut one, replay.clone()).await?.is_empty());
    apply(&mut two, replay).await?;
    assert_eq!(rows(&one), rows(&two));
    sql.query("SELECT id FROM items").await?;
    source.stop(&lifecycle_ctx::stop()).await?;
    assert_eq!(journal_state(directory.path())?, (1, 1, 0));
    one.stop(&lifecycle_ctx::stop()).await?;
    two.stop(&lifecycle_ctx::stop()).await?;
    drop(source);
    drop(one);
    drop(two);

    let first = owner(FIRST_ID);
    let second = owner(SECOND_ID);
    let mut one = consumer(directory.path(), first.clone(), "first/out").await?;
    let mut two = consumer(directory.path(), second.clone(), "second/out").await?;
    one.start(&lifecycle_ctx::start()).await?;
    two.start(&lifecycle_ctx::start()).await?;
    let mut source = shared_source(config(directory.path(), port), group(&[first, second])).await?;
    source.start(&lifecycle_ctx::start()).await?;
    assert!(timeout(Duration::from_millis(30), source.next())
        .await
        .is_err());
    sql.execute(&["UPDATE items SET value='reopened'"]).await?;
    let update = next(&mut source).await?;
    apply(&mut one, update.clone()).await?;
    apply(&mut two, update).await?;
    assert_eq!(rows(&one), [serde_json::json!({"id":1,"value":"reopened"})]);
    assert_eq!(rows(&one), rows(&two));
    source.stop(&lifecycle_ctx::stop()).await?;
    one.stop(&lifecycle_ctx::stop()).await?;
    two.stop(&lifecycle_ctx::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn shared_journal_replays_for_every_consumer_current_thread() -> Result<()> {
    group_replay().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_journal_replays_for_every_consumer_multi_thread() -> Result<()> {
    group_replay().await
}

/// The shared journal needs durable consumer progress: the graph refuses a
/// volatile consumer set at binding, before the source opens SQLite.
async fn volatile_consumer_progress() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let factory = source_factory(drasi_computation_source_sqlite::SQLITE_SHARED)?;
    let mut settings = config(directory.path(), port()?);
    for rest in ["restApi", "restPort", "authToken", "sqlApi"] {
        settings
            .as_object_mut()
            .context("flat configuration")?
            .remove(rest);
    }
    let mut specification = factory.specification(id(SOURCE_ID), settings)?;
    let resource = ResourceId::try_new("consumers")?;
    specification
        .dependencies
        .insert(Arc::from("consumer_progress"), vec![resource.clone()]);
    let consumers = group(&[owner(FIRST_ID), owner(SECOND_ID)]);
    let mut graph = ComputationGraph::builder(GRAPH)
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            role: ResourceRole::Checkpoint,
            ownership: ResourceOwnership::Borrowed,
            binding: "consumers".into(),
        })?
        .provide_resource(
            resource,
            ResourceHandle::new(ResourceRole::Checkpoint, consumers)
                .with_capabilities(ResourceCapabilities::VOLATILE),
        )?
        .component(
            ComponentName::try_new("source").expect("fixture component name"),
            specification,
            factory,
        )
        .bind_stream(
            Endpoint::new(id(SOURCE_ID), PortId::try_new("out")?),
            stream("changes"),
        )
        .build()?;
    let run = graph.run()?;
    let control = run.control();
    let (run, outcome) = timeout(DEADLINE, async {
        tokio::join!(run, async {
            let outcome = async {
                control
                    .start_components(GraphRevision(1), GraphSelection::All)
                    .await?;
                let node = control.observed().components[&id(SOURCE_ID)].clone();
                let failure = node.failure.context("binding failure")?;
                anyhow::ensure!(
                    failure.phase == FailurePhase::Binding
                        && matches!(
                            failure.cause.underlying(),
                            GraphError::Incompatible {
                                source: Incompatibility::ResourceDurability { .. },
                                ..
                            }
                        ),
                    "{failure:?}"
                );
                control
                    .stop_components(GraphRevision(1), GraphSelection::All)
                    .await?;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            control.cancel();
            outcome
        })
    })
    .await?;
    let cleanup = graph.shutdown().await;
    outcome?;
    assert!(matches!(run, Ok(()) | Err(GraphError::Cancelled)));
    cleanup?;
    assert!(!directory.path().join("source.db").exists());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn shared_factory_refuses_volatile_consumer_progress_current_thread() -> Result<()> {
    volatile_consumer_progress().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_factory_refuses_volatile_consumer_progress_multi_thread() -> Result<()> {
    volatile_consumer_progress().await
}

async fn conservative_guards() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = port()?;
    let sql = Sql::new(port)?;
    let first = owner(FIRST_ID);
    let second = owner(SECOND_ID);
    let mut one = consumer(directory.path(), first.clone(), "first/out").await?;
    let mut two = consumer(directory.path(), second.clone(), "second/out").await?;
    one.start(&lifecycle_ctx::start()).await?;
    two.start(&lifecycle_ctx::start()).await?;
    let mut settings = config(directory.path(), port);
    settings["maxJournalTransactions"] = json!(1);
    let mut source =
        shared_source(settings.clone(), group(&[first.clone(), second.clone()])).await?;
    source.start(&lifecycle_ctx::start()).await?;
    sql.execute(&[
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)",
        "INSERT INTO items VALUES(1,'first')",
    ])
    .await?;
    let input = next(&mut source).await?;
    apply(&mut one, input.clone()).await?;
    let error = sql
        .execute(&["INSERT INTO items VALUES(2,'blocked')"])
        .await
        .expect_err("the lagging member holds the only journal slot");
    assert!(
        format!("{error:#}").contains("journal is full"),
        "{error:#}"
    );
    assert_eq!(sql.query("SELECT id FROM items").await?.len(), 1);
    source.stop(&lifecycle_ctx::stop()).await?;
    assert_eq!(journal_state(directory.path())?.1, 0);
    let mut removed = shared_source(settings.clone(), group(std::slice::from_ref(&first))).await?;
    let error = removed
        .start(&lifecycle_ctx::start())
        .await
        .expect_err("slow member removal");
    assert!(
        format!("{error:#}").contains(&format!("cannot remove consumer {SECOND_ID}")),
        "{error:#}"
    );
    removed.stop(&lifecycle_ctx::stop()).await?;
    source.start(&lifecycle_ctx::start()).await?;
    let replay = next(&mut source).await?;
    apply(&mut two, replay).await?;
    source.stop(&lifecycle_ctx::stop()).await?;
    assert_eq!(journal_state(directory.path())?, (1, 1, 0));

    let third = owner(THIRD_ID);
    let mut three = consumer(directory.path(), third.clone(), "third/out").await?;
    three.start(&lifecycle_ctx::start()).await?;
    let mut late = shared_source(
        settings.clone(),
        group(&[first.clone(), second.clone(), third]),
    )
    .await?;
    let error = late
        .start(&lifecycle_ctx::start())
        .await
        .expect_err("late replay cannot fabricate a cursor for retired history");
    assert!(
        format!("{error:#}").contains("no cursor for already retired history"),
        "{error:#}"
    );
    late.stop(&lifecycle_ctx::stop()).await?;
    let mut single = replay_source(settings, first).await?;
    let error = single
        .start(&lifecycle_ctx::start())
        .await
        .expect_err("shared state cannot become single-owner state");
    assert!(
        format!("{error:#}").contains("journal belongs to a different"),
        "{error:#}"
    );
    single.stop(&lifecycle_ctx::stop()).await?;
    one.stop(&lifecycle_ctx::stop()).await?;
    two.stop(&lifecycle_ctx::stop()).await?;
    three.stop(&lifecycle_ctx::stop()).await?;

    let single_directory = tempfile::tempdir()?;
    let first = owner(FIRST_ID);
    let mut one = consumer(single_directory.path(), first.clone(), "first/out").await?;
    one.start(&lifecycle_ctx::start()).await?;
    let mut single = replay_source(config(single_directory.path(), port), first.clone()).await?;
    single.start(&lifecycle_ctx::start()).await?;
    single.stop(&lifecycle_ctx::stop()).await?;
    let mut shared = shared_source(config(single_directory.path(), port), group(&[first])).await?;
    let error = shared
        .start(&lifecycle_ctx::start())
        .await
        .expect_err("single-owner state cannot become shared state");
    assert!(
        format!("{error:#}").contains("journal belongs to a different"),
        "{error:#}"
    );
    shared.stop(&lifecycle_ctx::stop()).await?;
    one.stop(&lifecycle_ctx::stop()).await?;
    Ok(())
}

async fn member_failures() -> Result<()> {
    for reset in [false, true] {
        let directory = tempfile::tempdir()?;
        let port = port()?;
        let sql = Sql::new(port)?;
        let first = owner(FIRST_ID);
        let second = owner(SECOND_ID);
        let mut one = consumer(directory.path(), first.clone(), "first/out").await?;
        let mut two = consumer(directory.path(), second.clone(), "second/out").await?;
        one.start(&lifecycle_ctx::start()).await?;
        two.start(&lifecycle_ctx::start()).await?;
        let mut source = shared_source(
            config(directory.path(), port),
            group(&[first, second.clone()]),
        )
        .await?;
        source.start(&lifecycle_ctx::start()).await?;
        sql.execute(&[
            "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)",
            "INSERT INTO items VALUES(1,'retained')",
        ])
        .await?;
        let retained = next(&mut source).await?;
        let generation = second.snapshot().reset_generation;
        if reset {
            two.stop(&lifecycle_ctx::stop()).await?;
            drop(two);
            two = consumer_with_text(
                directory.path(),
                second.clone(),
                "second/out",
                QueryRecoveryPolicy::AutoReset,
                "MATCH (n:items) RETURN n.id AS id, n.value AS changed",
            )
            .await?
            // This retained, committed transaction is the entire one-row database.
            .with_bootstrap(Arc::new(RetainedInitialSnapshot(retained.envelope)));
            two.start(&lifecycle_ctx::start()).await?;
            assert!(second.snapshot().reset_generation > generation);
        } else {
            two.stop(&lifecycle_ctx::stop()).await?;
        }
        let error = next(&mut source)
            .await
            .expect_err("every member must remain ready");
        assert!(
            format!("{error:#}").contains(&format!("consumer {SECOND_ID}")),
            "{error:#}"
        );
        assert!(sql
            .execute(&["INSERT INTO items VALUES(2,'unadmitted')"])
            .await
            .is_err());
        source.stop(&lifecycle_ctx::stop()).await?;
        assert_eq!(journal_state(directory.path())?.0, 1);
        assert_eq!(journal_state(directory.path())?.1, 0);
        one.stop(&lifecycle_ctx::stop()).await?;
        two.stop(&lifecycle_ctx::stop()).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn shared_journal_guards_capacity_identity_and_missing_history_current_thread() -> Result<()>
{
    conservative_guards().await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_journal_guards_capacity_identity_and_missing_history_multi_thread() -> Result<()> {
    conservative_guards().await
}
#[tokio::test(flavor = "current_thread")]
async fn shared_members_fence_failure_and_reset_current_thread() -> Result<()> {
    member_failures().await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_members_fence_failure_and_reset_multi_thread() -> Result<()> {
    member_failures().await
}
