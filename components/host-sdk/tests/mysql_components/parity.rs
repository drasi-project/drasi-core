// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::{Context, Result};
use futures::StreamExt;

struct Graph {
    core: DrasiLib,
    _directory: tempfile::TempDir,
    owners: Vec<Arc<QuerySourceProgress>>,
    rows: Vec<QueryRows>,
    outputs: Vec<mpsc::Receiver<ChangeEnvelope>>,
}

async fn graph(
    database: &Database,
    plugins: &[Arc<PluginLibrary>],
    source_settings: Value,
    bootstrap_settings: Option<(Value, Vec<String>)>,
    query_text: &str,
) -> Result<Graph> {
    graph_mode(
        database,
        plugins,
        source_settings,
        bootstrap_settings,
        query_text,
        false,
    )
    .await
}

async fn graph_mode(
    database: &Database,
    plugins: &[Arc<PluginLibrary>],
    source_settings: Value,
    bootstrap_settings: Option<(Value, Vec<String>)>,
    query_text: &str,
    positional: bool,
) -> Result<Graph> {
    let source_name = if positional {
        drasi_source_mysql::MYSQL_POSITIONAL_CHANGES_KIND
    } else {
        drasi_source_mysql::MYSQL_CHANGES_KIND
    };
    let source_factory = plugins[0]
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == source_name)
        .context("plain-row factory")?
        .clone();
    let reaction_factory = plugins[2]
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_reaction_storedproc_mysql::MYSQL_STOREDPROC_KIND
        })
        .context("procedure factory")?
        .clone();
    let source = source_specification(
        &source_factory,
        &source_settings,
        json!({"stream":"changes"}),
    )?;
    let directory = tempfile::tempdir()?;
    // An untracked source has no committed position to recover a durable
    // query from, so its queries are volatile, and the procedure reaction
    // delivers their volatile outputs at least once.
    let mut reaction_settings = database.reaction_settings();
    reaction_settings["deliveryGuarantee"] = json!("atLeastOnce");
    let reaction =
        super::storedproc::reaction_specification(&reaction_factory, &reaction_settings)?;
    let owners = ["left", "right"]
        .iter()
        .map(|name| {
            Ok(Arc::new(QuerySourceProgress::new(
                ComponentBatch::GRAPH_ID,
                id(name),
            )?))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut builder = super::storedproc::declare_delivery(
        ComponentBatch::builder(),
        &directory.path().join("delivery"),
    )?
    .declare_resource(ResourceSpecification {
        id: resource("settings"),
        purpose: ResourcePurpose::SecretStore,
        ownership: ResourceOwnership::Borrowed,
        binding: "settings".into(),
    })?
    .provide_resource(
        resource("settings"),
        ResourceHandle::new(
            ResourcePurpose::SecretStore,
            Arc::new(ConfigurationResolverResource(Arc::new(Settings {
                source: source_settings,
                reaction: reaction_settings,
            }))),
        ),
    )?
    .component(name("source"), source, source_factory)
    .component(name("procedures"), reaction, reaction_factory)
    .bind_stream(endpoint("source", "out"), stream("changes"));
    let indexes: Arc<dyn StateStore> = Arc::new(InMemoryStateStore);
    let mut rows = Vec::new();
    let mut outputs = Vec::new();
    for (label, owner) in ["left", "right"].into_iter().zip(&owners) {
        let mut definition = query_definition(label);
        definition.query = query_text.into();
        let mut bootstrap = None;
        if let Some((settings, labels)) = &bootstrap_settings {
            let factory = plugins[1]
                .bootstrap_factories()
                .iter()
                .find(|factory| {
                    factory.metadata().implementation.name.as_ref()
                        == drasi_bootstrap_provider_mysql::MYSQL_SNAPSHOT_KIND
                })
                .context("standalone snapshot")?;
            let mut configuration = bootstrap_configuration(settings);
            if !labels.is_empty() {
                configuration["labels"] = json!(labels);
            }
            bootstrap = Some(bootstrap_provider(factory, id(label), configuration, None)?
                as Arc<dyn SubscriberBootstrapProvider>);
        }
        let (query, results) = plugin_query(
            &definition,
            indexes.clone(),
            Some(owner.clone()),
            None,
            bootstrap,
        )?;
        rows.push(results);
        let (sender, receiver) = mpsc::channel(32);
        outputs.push(receiver);
        builder = query_branch(
            builder,
            label,
            query,
            sender,
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )?;
    }
    let core = DrasiLib::builder()
        .with_component_factories(crate::management_support::query_factories(
            crate::query_factory(),
        )?)
        .with_id(INSTANCE)
        .with_allow_external_component_ids(true)
        .with_components(builder.build()?)
        .build()
        .await?;
    Ok(Graph {
        core,
        _directory: directory,
        owners,
        rows,
        outputs,
    })
}

/// Untracked factories and the standalone snapshot reject `retention`.
fn untracked(settings: &mut Value) {
    settings
        .as_object_mut()
        .expect("source settings object")
        .remove("retention");
}

async fn finish(graph: Graph, database: &mut Database, proof: Result<()>) -> Result<()> {
    let stopped = graph
        .core
        .shutdown()
        .await
        .result
        .map_err(anyhow::Error::from);
    let sessions = database.expect_count(
        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER IN ('root','snapshot_reader') AND ID<>CONNECTION_ID()","0",
    ).await;
    let removed = database.cleanup();
    combine(
        "MySQL 5.7 capability proof",
        [proof, stopped, sessions, removed],
    )
}

async fn positional_live(dynamic: bool, gtid: bool) -> Result<()> {
    let mut database = Database::shared(gtid, true).await?;
    database
        .initialize_columns(
            "id INT PRIMARY KEY,value VARCHAR(80) NOT NULL,wide BIGINT UNSIGNED,raw_value VARBINARY(8)",
        )
        .await?;
    let plugins = libraries(dynamic)?;
    let mut settings = database.source_settings();
    untracked(&mut settings);
    if gtid {
        settings["startFrom"] = json!("gtid");
        settings["startGtidSet"] = json!(database.sql("SELECT @@global.gtid_executed").await?);
    } else {
        settings["startFrom"] = json!("end");
    }
    settings["tableKeys"] = json!([{"table":"items","keyColumns":["@0"]}]);
    let mut graph = graph_mode(
        &database,
        &plugins,
        settings,
        None,
        "MATCH (n:items) RETURN n.`@0` AS id,n.`@1` AS value,n.`@2` AS wide,n.`@3` AS bytes",
        true,
    )
    .await?;
    let proof = async {
        tokio::time::timeout(Duration::from_secs(30), graph.core.start()).await??;
        let schema = graph
            .core
            .component_schema("source")
            .await?
            .context("positional catalog schema")?;
        assert_eq!(
            schema.nodes[0]
                .properties
                .iter()
                .map(|property| property.name.as_str())
                .collect::<Vec<_>>(),
            ["@0", "@1", "@2", "@3"],
        );
        database
            .sql(
                "SET NAMES utf8mb4; INSERT INTO items VALUES \
            (2,CONVERT(0x636166C3A9 USING utf8mb4),18446744073709551615,0x00FF)",
            )
            .await?;
        for output in &mut graph.outputs {
            next(output).await?;
        }
        for result in &graph.rows {
            assert_eq!(
                rows(result).await?,
                [json!({
                    "id":2,"value":"caf\u{e9}","wide":"18446744073709551615","bytes":[0,255]
                })]
            );
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", "2")
            .await?;
        database
            .sql("UPDATE items SET id=20,value='rekey' WHERE id=2")
            .await?;
        for output in &mut graph.outputs {
            next(output).await?;
            next(output).await?;
        }
        for result in &graph.rows {
            assert_eq!(
                rows(result).await?,
                [json!({
                    "id":20,"value":"rekey","wide":"18446744073709551615","bytes":[0,255]
                })]
            );
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", "6")
            .await?;
        database.sql("DELETE FROM items WHERE id=20").await?;
        for output in &mut graph.outputs {
            next(output).await?;
        }
        for result in &graph.rows {
            assert!(rows(result).await?.is_empty());
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", "8")
            .await?;
        Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn positional_live_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        for gtid in [false, true] {
            positional_live(dynamic, gtid).await?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn positional_live_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        for gtid in [false, true] {
            positional_live(dynamic, gtid).await?;
        }
    }
    Ok(())
}

async fn positional_historical_catalog_fence(dynamic: bool) -> Result<()> {
    let mut database = Database::shared(false, true).await?;
    database
        .initialize_columns(
            "id BIGINT UNSIGNED PRIMARY KEY,value VARCHAR(80) CHARACTER SET latin1 NOT NULL",
        )
        .await?;
    let status = database.sql("SHOW MASTER STATUS").await?;
    let mut fields = status.split('\t');
    let file = fields.next().context("historical binlog file")?;
    let offset: u32 = fields
        .next()
        .context("historical binlog position")?
        .parse()?;
    database
        .sql(&format!(
            "INSERT INTO items VALUES(18446744073709551615,CONVERT(0xC3A9 USING latin1)); \
        DELETE FROM items WHERE id=18446744073709551615; \
        USE mysql; ALTER TABLE {}.items MODIFY id BIGINT NOT NULL, \
        CHANGE value renamed VARCHAR(80) CHARACTER SET utf8mb4 NOT NULL",
            database.name
        ))
        .await?;
    let plugins = libraries(dynamic)?;
    let mut settings = database.source_settings();
    untracked(&mut settings);
    settings["startFrom"] = json!("position");
    settings["startBinlogFile"] = json!(file);
    settings["startBinlogPosition"] = json!(offset);
    settings["tableKeys"] = json!([{"table":"items","keyColumns":["@0"]}]);
    let mut rejected = graph_mode(
        &database,
        &plugins,
        settings.clone(),
        None,
        "MATCH (n:items) RETURN n.`@0` AS id,n.`@1` AS value",
        true,
    )
    .await?;
    let proof = async {
        let started = tokio::time::timeout(Duration::from_secs(30), rejected.core.start()).await?;
        let error = started.expect_err("historical catalog mismatch must fence before rows");
        anyhow::ensure!(
            format!("{error:#}").contains("catalog-changing"),
            "{error:#}"
        );
        for result in &rejected.rows {
            anyhow::ensure!(
                result.snapshot().await?.as_of_sequence == 0 && rows(result).await?.is_empty(),
                "historical rows were applied using the wrong current catalog"
            );
        }
        for output in &mut rejected.outputs {
            anyhow::ensure!(
                output.try_recv().is_err(),
                "incorrect historical output escaped"
            );
        }
        anyhow::ensure!(
            database.sql("SELECT COUNT(*) FROM audit").await? == "0",
            "wrongly decoded history reached procedures"
        );
        Ok(())
    }
    .await;
    let cleanup = rejected
        .core
        .shutdown()
        .await
        .result
        .map_err(anyhow::Error::from);
    drop(rejected);
    combine(
        "positional historical charset/signedness/name fence",
        [proof, cleanup],
    )?;
    let object = settings.as_object_mut().context("source settings")?;
    object.remove("startBinlogFile");
    object.remove("startBinlogPosition");
    settings["startFrom"] = json!("end");
    let mut matching = graph_mode(
        &database,
        &plugins,
        settings,
        None,
        "MATCH (n:items) RETURN n.`@0` AS id,n.`@1` AS value",
        true,
    )
    .await?;
    let proof = async {
        matching.core.start().await?;
        database
            .sql("INSERT INTO items(id,renamed) VALUES(2,'matching-profile')")
            .await?;
        for output in &mut matching.outputs {
            next(output).await?;
        }
        for result in &matching.rows {
            assert_eq!(
                rows(result).await?,
                [json!({"id":2,"value":"matching-profile"})]
            );
        }
        Ok(())
    }
    .await;
    finish(matching, &mut database, proof).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn positional_catalog_fences_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        positional_historical_catalog_fence(dynamic).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn positional_catalog_fences_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        positional_historical_catalog_fence(dynamic).await?;
    }
    Ok(())
}

async fn mysql57_roles(dynamic: bool) -> Result<()> {
    let mut mysql57 = Database::start(false, true).await?;
    let mut replication = Database::new().await?;
    mysql57.initialize().await?;
    mysql57
        .sql("SET NAMES utf8mb4; UPDATE items SET value=CONVERT(0x636166C3A9 USING utf8mb4) WHERE id=1")
        .await?;
    mysql57
        .sql(
            "CREATE USER snapshot_reader@'%' IDENTIFIED BY 'snapshot-only'; \
        GRANT SELECT ON test.items TO snapshot_reader@'%'",
        )
        .await?;
    replication.initialize().await?;
    replication
        .sql("UPDATE items SET value='not-the-snapshot' WHERE id=1")
        .await?;
    let plugins = libraries(dynamic)?;
    let standalone = |mut settings: Value| {
        untracked(&mut settings);
        settings["startFrom"] = json!("end");
        settings
    };
    let mut snapshot = standalone(mysql57.source_settings());
    snapshot["user"] = json!("snapshot_reader");
    snapshot["password"] = json!("snapshot-only");
    let mut graph = graph(
        &mysql57,
        &plugins,
        standalone(replication.source_settings()),
        Some((snapshot, Vec::new())),
        "MATCH (n:items) RETURN n.id AS id,n.value AS value",
    )
    .await?;
    let proof = async {
        assert!(mysql57.sql("SELECT VERSION()").await?.starts_with("5.7."));
        tokio::time::timeout(Duration::from_secs(30), graph.core.start()).await??;
        for result in &graph.rows {
            assert_eq!(rows(result).await?, [json!({"id":1,"value":"caf\u{e9}"})]);
        }
        for owner in &graph.owners {
            assert!(owner.snapshot().checkpoints.is_empty());
        }
        replication
            .sql(
                "BEGIN; UPDATE items SET value='live' WHERE id=1; \
                INSERT INTO items VALUES(2,'second'); COMMIT;",
            )
            .await?;
        for output in &mut graph.outputs {
            next(output).await?;
            next(output).await?;
        }
        mysql57
            .expect_count("SELECT COUNT(*) FROM audit", "4")
            .await?;
        assert_eq!(
            mysql57
                .sql("SELECT query_id,id,value FROM effects ORDER BY query_id,id")
                .await?,
            "left\t1\tlive\nleft\t2\tsecond\nright\t1\tlive\nright\t2\tsecond"
        );
        replication.sql("DELETE FROM items WHERE id=2").await?;
        for output in &mut graph.outputs {
            next(output).await?;
        }
        mysql57
            .expect_count("SELECT COUNT(*) FROM audit", "6")
            .await?;
        assert_eq!(
            mysql57
                .sql("SELECT COUNT(*) FROM effects WHERE id=2")
                .await?,
            "0"
        );
        Ok(())
    }
    .await;
    let graph_cleanup = finish(graph, &mut mysql57, proof).await;
    let sessions = replication.expect_count(
        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='root' AND ID<>CONNECTION_ID()",
        "0",
    ).await;
    let removed = replication.cleanup();
    combine(
        "MySQL 5.7 SQL roles with modern CDC",
        [graph_cleanup, sessions, removed],
    )
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn mysql57_roles_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        mysql57_roles(dynamic).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn mysql57_roles_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        mysql57_roles(dynamic).await?;
    }
    Ok(())
}

async fn configured_start(dynamic: bool, gtid: bool) -> Result<()> {
    // Without GTIDs the source reads the server's binary logs from the
    // beginning, so it gets a server of its own.
    let mut database = if gtid {
        Database::shared(true, false).await?
    } else {
        Database::new().await?
    };
    database.initialize().await?;
    let plugins = libraries(dynamic)?;
    let mut settings = database.source_settings();
    untracked(&mut settings);
    if gtid {
        settings["startFrom"] = json!("gtid");
        settings["startGtidSet"] = json!(database.sql("SELECT @@global.gtid_executed").await?);
    } else {
        settings["startFrom"] = json!("beginning");
    }
    database
        .sql("INSERT INTO items VALUES(2,'replayed')")
        .await?;
    let mut graph = graph(
        &database,
        &plugins,
        settings,
        None,
        "MATCH (n:items) RETURN n.id AS id,n.value AS value",
    )
    .await?;
    let proof = async {
        tokio::time::timeout(Duration::from_secs(30), graph.core.start()).await??;
        for output in &mut graph.outputs {
            for _ in 0..if gtid { 1 } else { 2 } {
                next(output).await?;
            }
        }
        for result in &graph.rows {
            let mut actual = rows(result).await?;
            actual.sort_by_key(Value::to_string);
            let expected = if gtid {
                vec![json!({"id":2,"value":"replayed"})]
            } else {
                vec![
                    json!({"id":1,"value":"initial"}),
                    json!({"id":2,"value":"replayed"}),
                ]
            };
            assert_eq!(actual, expected);
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", if gtid { "2" } else { "4" })
            .await?;
        database
            .sql("UPDATE items SET value='live' WHERE id=2")
            .await?;
        for output in &mut graph.outputs {
            next(output).await?;
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", if gtid { "4" } else { "6" })
            .await?;
        assert_eq!(
            database
                .sql("SELECT COUNT(*) FROM effects WHERE id=2 AND value='live'")
                .await?,
            "2"
        );
        Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

async fn manual_keys(dynamic: bool) -> Result<()> {
    let mut database = Database::new().await?;
    database.initialize().await?;
    database.sql("ALTER TABLE items DROP PRIMARY KEY; ALTER TABLE items CHANGE id code INT NOT NULL; \
        ALTER TABLE items ADD tenant INT NOT NULL DEFAULT 1; INSERT INTO items(code,value,tenant) VALUES(2,'second',1); \
        CREATE USER snapshot_reader@'%' IDENTIFIED BY 'snapshot-only'; \
        GRANT SELECT ON test.items TO snapshot_reader@'%';").await?;
    let plugins = libraries(dynamic)?;
    let mut settings = database.source_settings();
    untracked(&mut settings);
    settings["startFrom"] = json!("end");
    settings["tableKeys"] = json!([{"table":"items","keyColumns":["tenant","code"]}]);
    let mut snapshot = settings.clone();
    snapshot["user"] = json!("snapshot_reader");
    snapshot["password"] = json!("snapshot-only");
    let mut graph = graph(
        &database,
        &plugins,
        settings,
        Some((snapshot, Vec::new())),
        "MATCH (n:items) RETURN n.code AS id,n.tenant AS tenant,n.value AS value",
    )
    .await?;
    let proof = async {
        tokio::time::timeout(Duration::from_secs(30), graph.core.start()).await??;
        for result in &graph.rows {
            let mut actual = rows(result).await?;
            actual.sort_by_key(Value::to_string);
            assert_eq!(
                actual,
                [
                    json!({"id":1,"tenant":1,"value":"initial"}),
                    json!({"id":2,"tenant":1,"value":"second"})
                ]
            );
        }
        for owner in &graph.owners {
            assert!(owner.snapshot().bootstrap_complete);
            assert!(
                owner.snapshot().checkpoints.is_empty(),
                "a standalone snapshot publishes no replay boundary"
            );
        }
        let schema = graph
            .core
            .component_schema("source")
            .await?
            .context("captured catalog")?;
        assert_eq!(schema.nodes[0].properties.len(), 3);
        database
            .sql("UPDATE items SET code=3,value='changed-key' WHERE code=2")
            .await?;
        for output in &mut graph.outputs {
            next(output).await?;
            next(output).await?;
        }
        for result in &graph.rows {
            let actual = rows(result).await?;
            assert_eq!(actual.len(), 2);
            assert!(!actual.iter().any(|row| row["id"] == 2));
            assert!(actual.contains(&json!({"id":3,"tenant":1,"value":"changed-key"})));
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", "4")
            .await?;
        assert_eq!(
            database
                .sql("SELECT COUNT(*) FROM effects WHERE id=3 AND value='changed-key'")
                .await?,
            "2"
        );
        graph.core.stop().await?;
        database
            .sql("UPDATE items SET value='offline' WHERE code=3")
            .await?;
        tokio::time::timeout(Duration::from_secs(30), graph.core.start()).await??;
        // The queries are volatile (an untracked source has no committed
        // position to recover them from), so a restart takes a new standalone
        // snapshot, which reads the offline update as the table's current
        // row. The untracked source restarts at the end of the binary log, so
        // the offline update never arrives as a change; only later changes do.
        for result in &graph.rows {
            let mut actual = rows(result).await?;
            actual.sort_by_key(Value::to_string);
            assert_eq!(
                actual,
                [
                    json!({"id":1,"tenant":1,"value":"initial"}),
                    json!({"id":3,"tenant":1,"value":"offline"})
                ]
            );
        }
        for owner in &graph.owners {
            let state = owner.snapshot();
            anyhow::ensure!(
                state.bootstrap_complete && !state.persistent && state.checkpoints.is_empty(),
                "{state:?}"
            );
        }
        for output in &mut graph.outputs {
            while let Ok(Some(envelope)) =
                tokio::time::timeout(Duration::from_millis(500), output.recv()).await
            {
                for operation in envelope.changes().operations() {
                    anyhow::ensure!(
                        matches!(operation, ChangeOperation::Added { .. }),
                        "an untracked restart replayed history: {operation:?}"
                    );
                }
            }
        }
        database
            .sql("UPDATE items SET value='restarted' WHERE code=3")
            .await?;
        for output in &mut graph.outputs {
            next(output).await?;
        }
        for result in &graph.rows {
            anyhow::ensure!(
                rows(result)
                    .await?
                    .contains(&json!({"id":3,"tenant":1,"value":"restarted"})),
                "restarted source did not stream"
            );
        }
        // Each query's procedures saw the restarted update and never the
        // offline one.
        if let Err(error) = database
            .expect_count(
                "SELECT COUNT(*) FROM audit WHERE operation='REPLACE' AND id=3",
                "2",
            )
            .await
            .and(
                database
                    .expect_count("SELECT COUNT(*) FROM audit", "6")
                    .await,
            )
        {
            let audit = database
                .sql("SELECT query_id,operation,id FROM audit")
                .await?;
            anyhow::bail!("{error:#}; the procedures saw:\n{audit}");
        }
        Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

async fn database_wide(dynamic: bool) -> Result<()> {
    let mut database = Database::shared(false, false).await?;
    database.initialize().await?;
    let plugins = libraries(dynamic)?;
    let mut settings = database.source_settings();
    untracked(&mut settings);
    settings["startFrom"] = json!("end");
    settings["tables"] = json!([]);
    settings["tableKeys"] = json!([
        {"table":"audit","keyColumns":["query_id","operation","id"]},
        {"table":"fresh","keyColumns":["code"]}
    ]);
    let mut graph = graph(
        &database,
        &plugins,
        settings,
        None,
        "MATCH (n:fresh) RETURN n.code AS id,n.value AS value",
    )
    .await?;
    let proof = async {
        tokio::time::timeout(Duration::from_secs(30), graph.core.start()).await??;
        let before = graph
            .core
            .component_schema("source")
            .await?
            .context("startup catalog")?;
        assert!(!before.nodes.iter().any(|node| node.label == "fresh"));
        database
            .sql(
                "CREATE TABLE fresh(code INT NOT NULL,value VARCHAR(80)) ENGINE=MEMORY; \
            BEGIN; INSERT INTO fresh VALUES(10,'nontransactional'); ROLLBACK",
            )
            .await?;
        for output in &mut graph.outputs {
            next(output).await?;
        }
        for result in &graph.rows {
            assert_eq!(
                rows(result).await?,
                [json!({"id":10,"value":"nontransactional"})]
            );
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", "2")
            .await?;
        let schema = graph
            .core
            .component_schema("source")
            .await?
            .context("live catalog")?;
        let node = schema
            .nodes
            .iter()
            .find(|node| node.label == "fresh")
            .context("new table schema")?;
        assert_eq!(
            node.properties
                .iter()
                .map(|property| property.name.as_str())
                .collect::<Vec<_>>(),
            ["code", "value"]
        );
        database
            .sql("UPDATE fresh SET value='updated' WHERE code=10")
            .await?;
        for output in &mut graph.outputs {
            next(output).await?;
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", "4")
            .await?;
        for result in &graph.rows {
            assert_eq!(rows(result).await?, [json!({"id":10,"value":"updated"})]);
        }
        Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

async fn readonly_view(dynamic: bool) -> Result<()> {
    let mut database = Database::new().await?;
    database.initialize().await?;
    database
        .sql(
            "CREATE VIEW items_view AS SELECT id,value FROM items; \
        CREATE USER snapshot_reader@'%' IDENTIFIED BY 'snapshot-only'; \
        GRANT SELECT ON test.items_view TO snapshot_reader@'%';",
        )
        .await?;
    let plugins = libraries(dynamic)?;
    let mut settings = database.source_settings();
    untracked(&mut settings);
    settings["startFrom"] = json!("end");
    let mut snapshot = settings.clone();
    snapshot["tables"] = json!(["items_view", "missing_allowed"]);
    snapshot["user"] = json!("snapshot_reader");
    snapshot["password"] = json!("snapshot-only");
    // A view has no primary key; its identity is declared, never inferred.
    snapshot["tableKeys"] = json!([{"table":"items_view","keyColumns":["id"]}]);
    let graph = graph(
        &database,
        &plugins,
        settings,
        Some((
            snapshot,
            vec!["items_view".into(), "outside_allowlist".into()],
        )),
        "MATCH (n:items_view) RETURN n.id AS id,n.value AS value",
    )
    .await?;
    let proof = async {
        tokio::time::timeout(Duration::from_secs(30), graph.core.start()).await??;
        for result in &graph.rows {
            assert_eq!(rows(result).await?, [json!({"id":1,"value":"initial"})]);
        }
        for owner in &graph.owners {
            assert!(owner.snapshot().checkpoints.is_empty());
        }
        Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

/// Waits until the server has no session but the checking one. The bound
/// only guards against a hang.
async fn retired(database: &Database) -> Result<()> {
    let mut sessions = String::new();
    let retired = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            sessions = database
                .sql("SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='root' AND ID<>CONNECTION_ID()")
                .await?;
            if sessions == "0" {
                return Result::<()>::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    match retired {
        Ok(retired) => retired,
        Err(_) => anyhow::bail!("the snapshot's {sessions} sessions were not retired"),
    }
}

async fn snapshot_cleanup(dynamic: bool) -> Result<()> {
    let mut database = Database::new().await?;
    database.initialize().await?;
    database
        .sql("INSERT INTO items VALUES(2,'second'),(3,'third'),(4,'fourth')")
        .await?;
    let plugins = libraries(dynamic)?;
    let mut settings = database.source_settings();
    untracked(&mut settings);
    settings["startFrom"] = json!("end");
    // The fixture's I/O timeout applies: nothing below waits for it to
    // expire, and a short one fails the snapshot's own queries when the
    // machine is loaded.
    let factory = plugins[1]
        .bootstrap_factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_bootstrap_provider_mysql::MYSQL_SNAPSHOT_KIND
        })
        .context("standalone factory")?;
    let provider = bootstrap_provider(
        factory,
        id("snapshot-owner"),
        bootstrap_configuration(&settings),
        None,
    )?;
    let mut paused = false;
    let proof = async {
        provider.prepare().await?;
        let mut snapshot = provider.snapshot().await?;
        let first = tokio::time::timeout(Duration::from_secs(5), snapshot.changes.next())
            .await?
            .context("first real snapshot row")??;
        anyhow::ensure!(!first.changes().is_empty(), "snapshot emitted no row");
        let pause = tokio::process::Command::new("podman")
            .args(["pause", &database.container])
            .output()
            .await?;
        anyhow::ensure!(
            pause.status.success(),
            "failed to pause owned snapshot fixture"
        );
        paused = true;
        drop(snapshot);
        anyhow::ensure!(
            tokio::time::timeout(Duration::from_millis(100), provider.stop())
                .await
                .is_err(),
            "paused database cleanup was reported complete"
        );
        anyhow::ensure!(
            provider.snapshot().await.is_err(),
            "pending cleanup permitted a replacement snapshot"
        );
        Ok(())
    }
    .await;
    let resumed = if paused {
        let result = tokio::process::Command::new("podman")
            .args(["unpause", &database.container])
            .output()
            .await?;
        anyhow::ensure!(
            result.status.success(),
            "failed to unpause owned snapshot fixture"
        );
        // The worker retries its cleanup until the server answers again,
        // then retires its sessions and closes its control connection; the
        // stop below only joins it. A stop's own wait is bounded by twice
        // the I/O timeout, which a server just resumed on a loaded machine
        // can exceed.
        retired(&database).await
    } else {
        Ok(())
    };
    let stopped = tokio::time::timeout(Duration::from_secs(10), provider.stop())
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result);
    combine(
        "interrupted standalone MySQL snapshot",
        [proof, resumed, stopped],
    )?;
    let proof = async {
        provider.prepare().await?;
        let mut snapshot = provider.snapshot().await?;
        let mut count = 0;
        while let Some(row) =
            tokio::time::timeout(Duration::from_secs(5), snapshot.changes.next()).await?
        {
            row?;
            count += 1;
        }
        anyhow::ensure!(count == 4, "snapshot restart omitted rows");
        anyhow::ensure!(
            provider.complete_snapshot().await?.is_empty(),
            "standalone snapshot invented a watermark"
        );
        anyhow::ensure!(
            provider.completion_state()?.is_none(),
            "standalone snapshot invented durable handover state"
        );
        Ok(())
    }
    .await;
    let stopped = provider.stop().await;
    let sessions = database.expect_count(
        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='root' AND ID<>CONNECTION_ID()","0",
    ).await;
    let removed = database.cleanup();
    combine(
        "standalone MySQL snapshot restart and cleanup",
        [proof, stopped, sessions, removed],
    )
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn configured_start_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        for gtid in [false, true] {
            configured_start(dynamic, gtid).await?;
        }
    }
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn configured_start_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        for gtid in [false, true] {
            configured_start(dynamic, gtid).await?;
        }
    }
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn standalone_manual_keys_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        manual_keys(dynamic).await?;
    }
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn standalone_manual_keys_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        manual_keys(dynamic).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn database_selection_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        database_wide(dynamic).await?;
        readonly_view(dynamic).await?;
    }
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn database_selection_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        database_wide(dynamic).await?;
        readonly_view(dynamic).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn standalone_cleanup_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        snapshot_cleanup(dynamic).await?;
    }
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn standalone_cleanup_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        snapshot_cleanup(dynamic).await?;
    }
    Ok(())
}
