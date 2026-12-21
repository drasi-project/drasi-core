// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_contracts::GraphChangeBatch;
use drasi_host_sdk::plugins::{OutputSelector, PluginOutputSnapshotsResource};
use drasi_reaction_sse::SSE_KIND;
use std::collections::BTreeMap;

async fn roundtrip(statically_linked: bool) -> Result<()> {
    let port = free_port();
    let config = json!({
        "outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},
        "host": "127.0.0.1", "port": port,
        "ssePath": "/events", "heartbeatIntervalMs": 25,
        // CORS is off by default; this round trip opts in explicitly.
        "corsAllowedOrigins": ["*"],
    });
    let mut reaction = if statically_linked {
        let plugin = PluginLibrary::from_definition(drasi_reaction_sse::plugin()?)?;
        network_component(
            &plugin.factories()[0],
            ComponentId::try_new(NETWORK_REACTION_ID)?,
            config,
        )?
    } else {
        component(SSE_KIND, NETWORK_REACTION_ID, config)?
    };
    assert_eq!(reaction.completion(), ReactionCompletion::Accepted);
    assert!(reaction.handle(result_input(1)?).await.is_err());
    reaction.initialize(&crate::hooks::initialize()).await?;
    reaction.start(&crate::hooks::start()).await?;
    let original = reaction.configuration()?;
    let client = drasi_http_common::client::builder()?.build()?;
    assert_eq!(
        client
            .get(format!("http://127.0.0.1:{port}/snapshot/q"))
            .send()
            .await?
            .status(),
        StatusCode::NOT_IMPLEMENTED,
    );
    assert_eq!(
        client
            .get(format!("http://127.0.0.1:{port}/missing"))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    let response = client
        .request(
            reqwest::Method::OPTIONS,
            format!("http://127.0.0.1:{port}/events"),
        )
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let mut response = client
        .get(format!("http://127.0.0.1:{port}/events"))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["access-control-allow-origin"], "*");
    reaction.handle(result_input(42)?).await?;
    let mut frames = Vec::new();
    tokio::time::timeout(DEADLINE, async {
        let mut pending = String::new();
        loop {
            let bytes = response.chunk().await?.context("SSE stream ended")?;
            pending.push_str(std::str::from_utf8(&bytes)?);
            while let Some(end) = pending.find("\n\n") {
                let frame: String = pending.drain(..end + 2).collect();
                for data in frame.lines().filter_map(|line| line.strip_prefix("data:")) {
                    frames.push(serde_json::from_str::<Value>(data.trim())?);
                }
            }
            if frames
                .iter()
                .any(|frame| frame["output"]["component"] == RESULT_QUERY_ID)
                && frames.iter().any(|frame| frame["type"] == "heartbeat")
            {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await??;
    let expected = GraphChangeBatch::from_envelope(&result_input(42)?.envelope)?
        .changes()
        .iter()
        .map(|change| change.to_json())
        .collect::<Result<Vec<_>, _>>()?;
    let frame = frames
        .iter()
        .find(|frame| frame["output"]["component"] == RESULT_QUERY_ID)
        .context("output frame")?;
    assert_eq!(frame["changes"], json!(expected));
    assert_eq!(
        frame["output"],
        json!({"alias": "q", "component": RESULT_QUERY_ID, "port": "out"})
    );
    assert!(frame.get("producer").is_none() && frame.get("timestamp").is_none());
    assert!(
        frame["publishedAt"].as_i64().is_some(),
        "reaction publication time"
    );
    assert_eq!(frame["sequence"], 42);
    assert_eq!(frame["changes"][0]["operation"], "ADD");
    assert_eq!(frame["changes"][0]["after"], json!({"value": 42}));
    assert_eq!(reaction.configuration()?, original);
    reaction.stop(&crate::hooks::stop()).await?;
    tokio::time::timeout(DEADLINE, async {
        while response.chunk().await?.is_some() {}
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert!(reaction.handle(result_input(43)?).await.is_err());
    reaction.start(&crate::hooks::start()).await?;
    reaction.handle(result_input(44)?).await?;
    reaction.stop(&crate::hooks::stop()).await?;
    reaction.dispose(&crate::hooks::dispose()).await?;
    let _released = TcpListener::bind(("127.0.0.1", port)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sse_current_thread() -> Result<()> {
    for statically_linked in [false, true] {
        roundtrip(statically_linked).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sse_multi_thread() -> Result<()> {
    for statically_linked in [false, true] {
        roundtrip(statically_linked).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sse_dynamic_routes_are_bounded_and_recreated_only_after_cleanup() -> Result<()> {
    for linked in [false, true] {
        let port = free_port();
        let config = json!({
            "outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}}, "host": "127.0.0.1", "port": port,
            "heartbeatIntervalMs": 20, "maxPaths": 2,
            "defaultTemplate": {
                "added": {"template": "{\"value\":{{after.value}}}", "path": "values/{{after.value}}"}
            },
        });
        let mut reaction = if linked {
            network_component(
                &PluginLibrary::from_definition(drasi_reaction_sse::plugin()?)?.factories()[0],
                ComponentId::try_new(NETWORK_REACTION_ID)?,
                config,
            )?
        } else {
            component(SSE_KIND, NETWORK_REACTION_ID, config)?
        };
        reaction.initialize(&crate::hooks::initialize()).await?;
        reaction.start(&crate::hooks::start()).await?;
        let client = drasi_http_common::client::builder()?.build()?;
        let path = format!("http://127.0.0.1:{port}/events/values/42");
        assert_eq!(
            client.get(&path).send().await?.status(),
            StatusCode::NOT_FOUND
        );
        reaction.handle(result_input(1)?).await?;
        let mut events = EventReader {
            response: client.get(&path).send().await?.error_for_status()?,
            pending: String::new(),
        };
        reaction.handle(result_input(2)?).await?;
        assert_eq!(events.next().await?, json!({"value": 42}));
        assert!(reaction.handle(result_inputs(3, &[42, 43])?).await.is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), events.next())
                .await
                .is_err(),
            "path exhaustion must fail before broadcasting an existing route's partial batch",
        );
        assert_eq!(
            client
                .get(format!("http://127.0.0.1:{port}/events/values/43"))
                .send()
                .await?
                .status(),
            StatusCode::NOT_FOUND,
        );
        reaction.stop(&crate::hooks::stop()).await?;
        tokio::time::timeout(DEADLINE, async {
            while events.response.chunk().await?.is_some() {}
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        drop(events);
        drop(client);
        reaction.start(&crate::hooks::start()).await?;
        // Route reconstruction must use a connection to the new listener.
        let client = drasi_http_common::client::builder()?.build()?;
        assert_eq!(
            client.get(&path).send().await?.status(),
            StatusCode::NOT_FOUND
        );
        reaction.handle(result_input(4)?).await?;
        assert_eq!(client.get(&path).send().await?.status(), StatusCode::OK);
        reaction.stop(&crate::hooks::stop()).await?;
        reaction.dispose(&crate::hooks::dispose()).await?;
        let _released = TcpListener::bind(("127.0.0.1", port)).await?;
    }
    Ok(())
}

#[test]
fn sse_output_snapshot_policy_rejects_invalid_limits_and_duplicates() -> Result<()> {
    let output = |component: &str, port: Option<&str>| -> Result<OutputSelector> {
        Ok(OutputSelector::new(
            ComponentId::try_new(component)?,
            port.map(PortId::try_new).transpose()?,
        ))
    };
    let second_port = [
        output(RESULT_QUERY_ID, Some("out"))?,
        output(RESULT_QUERY_ID, Some("errors"))?,
    ];
    assert!(PluginOutputSnapshotsResource::new(second_port, Duration::from_secs(1), 1).is_ok());
    for (outputs, timeout, readers) in [
        (vec![], Duration::from_secs(1), 1),
        (
            vec![
                output(RESULT_QUERY_ID, None)?,
                output(RESULT_QUERY_ID, None)?,
            ],
            Duration::from_secs(1),
            1,
        ),
        (vec![output(RESULT_QUERY_ID, None)?], Duration::ZERO, 1),
        (
            vec![output(RESULT_QUERY_ID, None)?],
            Duration::from_secs(1),
            0,
        ),
        (
            vec![output(RESULT_QUERY_ID, None)?],
            Duration::from_secs(1),
            1025,
        ),
    ] {
        assert!(PluginOutputSnapshotsResource::new(outputs, timeout, readers).is_err());
    }
    Ok(())
}

struct EventReader {
    response: reqwest::Response,
    pending: String,
}
impl EventReader {
    async fn next(&mut self) -> Result<Value> {
        tokio::time::timeout(DEADLINE, async {
            loop {
                while let Some(end) = self.pending.find("\n\n") {
                    let frame: String = self.pending.drain(..end + 2).collect();
                    let payload = frame
                        .lines()
                        .filter_map(|line| line.strip_prefix("data:"))
                        .map(str::trim_start)
                        .collect::<Vec<_>>()
                        .join("\n");
                    if payload.is_empty() {
                        continue;
                    }
                    let value: Value = serde_json::from_str(&payload)?;
                    if value["type"] != "heartbeat" {
                        return Ok(value);
                    }
                }
                let bytes = self.response.chunk().await?.context("SSE stream ended")?;
                self.pending.push_str(std::str::from_utf8(&bytes)?);
            }
        })
        .await?
    }
}

async fn instance_snapshots_and_routes(statically_linked: bool) -> Result<()> {
    const QUERY: &str = "scope.q";
    let query_factory = crate::query_factory();
    let core = drasi_lib::DrasiLib::builder()
        .with_component_factories(crate::management_support::query_factories(
            query_factory.clone(),
        )?)
        // The program allocates the IDs of the components it provides.
        .with_allow_external_component_ids(true)
        .with_id(format!("sse-host-{statically_linked}"))
        .build()
        .await?;
    let result = async {
        core.start().await?;
        let graph_id = core.graph_control()?.desired_snapshot().id.to_string();
        let source_port = free_port();
        let sse_port = free_port();
        let source_plugin = if statically_linked {
            PluginLibrary::from_definition(drasi_source_http::plugin()?)?
        } else {
            plugin(drasi_source_http::HTTP_KIND)?
        };
        let sse_plugin = if statically_linked {
            PluginLibrary::from_definition(drasi_reaction_sse::plugin()?)?
        } else {
            plugin(SSE_KIND)?
        };
        let source = source_plugin.factories()[0].clone();
        let reaction = sse_plugin.factories()[0].clone();
        crate::management_support::create_components(&core, move |ids| {
            (|| -> Result<ComponentBatch> {
                let source_id = ids.allocate()?;
                let query_id = ids.allocate()?;
                let reaction_id = ids.allocate()?;
                let indexes_id = ResourceId::try_new("indexes")?;
                let snapshots_id = ResourceId::try_new("snapshots")?;
                let snapshots = Arc::new(PluginOutputSnapshotsResource::new(
                    [OutputSelector::new(
                        query_id.clone(),
                        Some(PortId::try_new("out")?),
                    )],
                    Duration::from_millis(250),
                    4,
                )?);
                let mut query_spec = query_factory.specification_from_config(
                    query_id.clone(),
                    json!({
                        "query": "MATCH (r:Room) RETURN r.value AS value",
                        "stream": "scope.q/out", "outboxCapacity": 32,
                        "inputs": [{"component": source_id, "port": "out"}],
                    })
                    .into(),
                )?;
                query_spec.dependencies =
                    BTreeMap::from([("indexes".into(), vec![indexes_id.clone()])]);
                let mut reaction_spec = reaction.specification(
            reaction_id.clone(),
            json!({
                "outputs": {QUERY: {"component": query_id, "port": "out"}},
                "host": "127.0.0.1", "port": sse_port, "heartbeatIntervalMs": 25,
                "routes": {"q": {
                    "added": {"template": "", "path": "items"},
                    "updated": {"template": "{{json after}}", "path": "items"},
                    "deleted": {"template": "{\"deleted\":{{json before}}}", "path": "items"}
                }}
            }),
        )?;
                reaction_spec
                    .dependencies
                    .insert("output_snapshots".into(), vec![snapshots_id.clone()]);
                let endpoint = |component: &str, port: &str| -> Result<Endpoint> {
                    Ok(Endpoint::new(
                        ComponentId::try_new(component)?,
                        PortId::try_new(port)?,
                    ))
                };
                let live = EdgeDefinition::new(
                    endpoint(source_id.as_str(), "out")?,
                    endpoint(query_id.as_str(), "in")?,
                );
                let mut builder = Graph::builder(graph_id.as_str());
                for (id, role, handle) in [
                    (
                        indexes_id,
                        ResourcePurpose::StateStore,
                        drasi_lib::graph::QueryStateStoreResource::handle(
                            ResourcePurpose::StateStore,
                            Arc::new(InMemoryStateStore),
                        ),
                    ),
                    (
                        snapshots_id,
                        ResourcePurpose::OutputCatalogue,
                        ResourceHandle::new(ResourcePurpose::OutputCatalogue, snapshots),
                    ),
                ] {
                    builder = builder
                        .declare_resource(ResourceSpecification {
                            id: id.clone(),
                            purpose: role,
                            ownership: ResourceOwnership::Borrowed,
                            binding: "sse-fixture".into(),
                        })?
                        .provide_resource(id, handle)?;
                }
                builder
                    .component(
                        drasi_lib::graph::ComponentName::try_new("facilities-db")?,
                        source.specification(
                            source_id.clone(),
                            json!({
                                "stream": "facilities-db",
                                "host": "127.0.0.1", "port": source_port,
                            }),
                        )?,
                        source,
                    )
                    .component(
                        drasi_lib::graph::ComponentName::try_new(QUERY)
                            .expect("fixture component name"),
                        query_spec,
                        query_factory,
                    )
                    .component(
                        drasi_lib::graph::ComponentName::try_new("ui")
                            .expect("fixture component name"),
                        reaction_spec,
                        reaction,
                    )
                    .connect(live.clone(), Box::new(BoundedPipeConfig { capacity: 16 }))
                    .relationship_policy(live, RelationshipPolicy::live_only())
                    .connect(
                        EdgeDefinition::new(
                            endpoint(query_id.as_str(), "out")?,
                            endpoint(reaction_id.as_str(), "in")?,
                        ),
                        Box::new(BoundedPipeConfig { capacity: 16 }),
                    )
                    .bind_stream(
                        endpoint(source_id.as_str(), "out")?,
                        stream("facilities-db"),
                    )
                    .bind_stream(endpoint(query_id.as_str(), "out")?, stream("scope.q/out"))
                    .build_components()
                    .map_err(Into::into)
            })()
            .map_err(|source| GraphError::ReferenceResolution { source })
        })
        .await?;
        let report = core.reconcile_desired_state().await?;
        assert!(report.applied && report.error.is_none(), "{report:?}");
        let source_id = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("facilities-db")?)?
            .id()
            .clone();
        let query_id = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new(QUERY)?)?
            .id()
            .clone();
        for name in ["facilities-db", QUERY, "ui"] {
            tokio::time::timeout(
                DEADLINE,
                core.graph_control()?
                    .component_handle_by_name(&ComponentName::try_new(name)?)?
                    .wait_started(),
            )
            .await??;
        }
        let client = drasi_http_common::client::builder()?.build()?;
        let snapshots = format!("http://127.0.0.1:{sse_port}/snapshot/{QUERY}");
        assert_eq!(
            client
                .get(format!("http://127.0.0.1:{sse_port}/snapshot/foreign"))
                .send()
                .await?
                .status(),
            StatusCode::NOT_FOUND,
        );
        let mut events = EventReader {
            response: client
                .get(format!("http://127.0.0.1:{sse_port}/events/items"))
                .send()
                .await?
                .error_for_status()?,
            pending: String::new(),
        };
        let initial = client.get(&snapshots).send().await?.error_for_status()?;
        assert!(
            initial.headers()["x-drasi-output-epoch"]
                .to_str()?
                .parse::<u64>()
                .is_ok_and(|incarnation| incarnation > 0),
            "the epoch is the producer's decimal incarnation"
        );
        assert!(initial.headers().get("x-drasi-query-sequence").is_none());
        assert_eq!(initial.json::<Value>().await?, json!([]));
        let ingress = format!("http://127.0.0.1:{source_port}/sources/{source_id}/events");
        client
            .post(&ingress)
            .json(&http_event(1))
            .send()
            .await?
            .error_for_status()?;
        let added = events.next().await?;
        assert_eq!(added["output"]["component"], query_id.as_str());
        assert_eq!(added["output"]["port"], "out");
        assert_eq!(added["change"]["operation"], "ADD");
        assert_eq!(added["change"]["after"], json!({"value": 1}));
        let snapshot = client.get(&snapshots).send().await?.error_for_status()?;
        let position: u64 = snapshot.headers()["x-drasi-output-position"]
            .to_str()?
            .parse()?;
        assert!(position > 0);
        let rows = snapshot.json::<Value>().await?;
        let changes = rows.as_array().context("snapshot array")?;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["operation"], "ADD");
        assert_eq!(changes[0]["after"], json!({"value": 1}));
        assert!(changes[0]["identity"]["id"].as_str().is_some());
        for stale in ["row_signature", "rowSignature", "queryId"] {
            assert!(changes[0].get(stale).is_none(), "{stale}");
        }
        let mut update = http_event(2);
        update["operation"] = json!("update");
        update["timestamp"] = json!(1234568890000u64);
        update["element"]["id"] = json!("row-1");
        client
            .post(&ingress)
            .json(&update)
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(events.next().await?, json!({"value": 2}));
        let updated = client
            .get(&snapshots)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        let updated = updated.as_array().context("snapshot array")?;
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0]["after"], json!({"value": 2}));
        client
            .post(&ingress)
            .json(&json!({
                "operation": "delete", "timestamp": 1234569890000u64, "id": "row-1",
            }))
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(events.next().await?, json!({"deleted": {"value": 2}}));
        assert_eq!(
            client
                .get(&snapshots)
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await?,
            json!([]),
        );
        drop(events);
        // A large snapshot is served whole, and the reaction serves the same
        // snapshot after it is stopped and started again.
        for value in 10..110 {
            client
                .post(&ingress)
                .json(&http_event(value))
                .send()
                .await?
                .error_for_status()?;
        }
        let values = |rows: &Value| -> Result<Vec<i64>> {
            let mut values = rows
                .as_array()
                .context("snapshot array")?
                .iter()
                .map(|row| row["after"]["value"].as_i64().context("value"))
                .collect::<Result<Vec<_>>>()?;
            values.sort_unstable();
            Ok(values)
        };
        let expected: Vec<i64> = (10..110).collect();
        tokio::time::timeout(DEADLINE, async {
            loop {
                let response = client.get(&snapshots).send().await?.error_for_status()?;
                assert_eq!(response.headers()["content-type"], "application/json");
                if values(&response.json::<Value>().await?)? == expected {
                    return anyhow::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await??;
        let ui = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("ui")?)?;
        tokio::time::timeout(DEADLINE, ui.stop()).await??;
        assert!(
            client.get(&snapshots).send().await.is_err(),
            "stopped reaction serves nothing"
        );
        tokio::time::timeout(DEADLINE, ui.start()).await??;
        let restarted = client.get(&snapshots).send().await?.error_for_status()?;
        assert_eq!(values(&restarted.json::<Value>().await?)?, expected);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = core.shutdown().await.result;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sse_snapshots_and_templates_share_the_instance_query_on_current_thread() -> Result<()> {
    for statically_linked in [false, true] {
        instance_snapshots_and_routes(statically_linked).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sse_snapshots_and_templates_share_the_instance_query_on_multi_thread() -> Result<()> {
    for statically_linked in [false, true] {
        instance_snapshots_and_routes(statically_linked).await?;
    }
    Ok(())
}

async fn open_events(client: &reqwest::Client, port: u16) -> Result<EventReader> {
    tokio::time::timeout(DEADLINE, async {
        loop {
            if let Ok(response) = client
                .get(format!("http://127.0.0.1:{port}/events"))
                .send()
                .await
            {
                if response.status().is_success() {
                    return EventReader {
                        response,
                        pending: String::new(),
                    };
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .context("SSE listener did not accept a subscriber")
}

async fn post_event(
    client: &reqwest::Client,
    source_port: u16,
    source: &str,
    value: i64,
) -> Result<()> {
    tokio::time::timeout(DEADLINE, async {
        loop {
            let sent = client
                .post(format!(
                    "http://127.0.0.1:{source_port}/sources/{source}/events"
                ))
                .json(&http_event(value))
                .send()
                .await;
            if sent.is_ok_and(|response| response.status().is_success()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .context("source did not accept the event")
}

/// One real loaded SSE reaction is constructed from the host-declared incoming edge,
/// then a managed graph rebind removes that edge and declares another producer.
/// The reaction must be reconstructed (a new generation) with the new mapping, while
/// an untouched reaction on the old producer keeps its instance.
async fn declared_inputs_follow_a_live_rebind(statically_linked: bool) -> Result<()> {
    let core = drasi_lib::DrasiLib::builder()
        .with_component_factories(crate::management_support::query_factories(
            crate::query_factory(),
        )?)
        // The program allocates the IDs of the components it provides.
        .with_allow_external_component_ids(true)
        .with_id(format!("sse-rebind-{statically_linked}"))
        .build()
        .await?;
    let result = async {
        core.start().await?;
        let graph_id = core.graph_control()?.desired_snapshot().id.to_string();
        let (facilities_port, rooms_port, ui_port, mirror_port) =
            (free_port(), free_port(), free_port(), free_port());
        let source_plugin = if statically_linked {
            PluginLibrary::from_definition(drasi_source_http::plugin()?)?
        } else {
            plugin(drasi_source_http::HTTP_KIND)?
        };
        let reaction_plugin = if statically_linked {
            PluginLibrary::from_definition(drasi_reaction_sse::plugin()?)?
        } else {
            plugin(SSE_KIND)?
        };
        let source = source_plugin.factories()[0].clone();
        let reaction = reaction_plugin.factories()[0].clone();
        let initial_source = source.clone();
        crate::management_support::create_components(&core, move |ids| {
            (|| -> Result<ComponentBatch> {
                let facilities_id = ids.allocate()?;
                let ui_id = ids.allocate()?;
                let mirror_id = ids.allocate()?;
                let source = initial_source;
                let endpoint = |component: &str, port: &str| -> Result<Endpoint> {
                    Ok(Endpoint::new(
                        ComponentId::try_new(component)?,
                        PortId::try_new(port)?,
                    ))
                };
                let source_spec = |id: &ComponentId, data_stream: &str, port: u16| {
                    source.specification(
                        id.clone(),
                        json!({"stream": data_stream, "host": "127.0.0.1", "port": port}),
                    )
                };
                let reaction_spec = |id: &ComponentId, port: u16| {
                    reaction.specification(
                        id.clone(),
                        json!({"host": "127.0.0.1", "port": port, "heartbeatIntervalMs": 25}),
                    )
                };
                Graph::builder(graph_id.as_str())
                    .component(
                        drasi_lib::graph::ComponentName::try_new("facilities-db")?,
                        source_spec(&facilities_id, "facilities-db", facilities_port)?,
                        source.clone(),
                    )
                    .component(
                        drasi_lib::graph::ComponentName::try_new("ui")
                            .expect("fixture component name"),
                        reaction_spec(&ui_id, ui_port)?,
                        reaction.clone(),
                    )
                    .component(
                        drasi_lib::graph::ComponentName::try_new("mirror")
                            .expect("fixture component name"),
                        reaction_spec(&mirror_id, mirror_port)?,
                        reaction.clone(),
                    )
                    .connect(
                        EdgeDefinition::new(
                            endpoint(facilities_id.as_str(), "out")?,
                            endpoint(ui_id.as_str(), "in")?,
                        ),
                        Box::new(BoundedPipeConfig { capacity: 16 }),
                    )
                    .connect(
                        EdgeDefinition::new(
                            endpoint(facilities_id.as_str(), "out")?,
                            endpoint(mirror_id.as_str(), "in")?,
                        ),
                        Box::new(BoundedPipeConfig { capacity: 16 }),
                    )
                    .bind_stream(
                        endpoint(facilities_id.as_str(), "out")?,
                        stream("facilities-db"),
                    )
                    .build_components()
                    .map_err(Into::into)
            })()
            .map_err(|source| GraphError::ReferenceResolution { source })
        })
        .await?;
        let id = |name: &str| -> Result<ComponentId> {
            Ok(core
                .graph_control()?
                .component_handle_by_name(&ComponentName::try_new(name)?)?
                .id()
                .clone())
        };
        let endpoint = |component: &str, port: &str| -> Result<Endpoint> {
            Ok(Endpoint::new(id(component)?, PortId::try_new(port)?))
        };
        for name in ["facilities-db", "ui", "mirror"] {
            tokio::time::timeout(
                DEADLINE,
                core.graph_control()?
                    .component_handle_by_name(&ComponentName::try_new(name)?)?
                    .wait_started(),
            )
            .await??;
        }
        let client = drasi_http_common::client::builder()?.build()?;

        // The reaction was built from the declared edge, not from configuration.
        let mut ui = open_events(&client, ui_port).await?;
        let mut mirror = open_events(&client, mirror_port).await?;
        post_event(&client, facilities_port, id("facilities-db")?.as_str(), 1).await?;
        for events in [&mut ui, &mut mirror] {
            let frame = events.next().await?;
            assert_eq!(frame["output"]["alias"], id("facilities-db")?.as_str());
            assert_eq!(frame["output"]["component"], id("facilities-db")?.as_str());
            assert_eq!(frame["output"]["port"], "out");
            assert_eq!(frame["changes"][0]["operation"], "ADD");
        }
        drop(ui);

        // Rebind: ui now takes a different producer's output instead.
        let control = core.graph_control()?;
        let generation = |name: &str| -> Result<ComponentGeneration> {
            Ok(control.observed().components[&id(name)?].generation)
        };
        let (ui_generation, mirror_generation) = (generation("ui")?, generation("mirror")?);
        let rooms_source = source.clone();
        let graph_id = core.graph_control()?.desired_snapshot().id.to_string();
        crate::management_support::create_components(&core, move |ids| {
            (|| -> Result<ComponentBatch> {
                let rooms_id = ids.allocate()?;
                Graph::builder(graph_id)
                    .component(
                        ComponentName::try_new("rooms-db")?,
                        rooms_source.specification(
                            rooms_id.clone(),
                            json!({"stream": "rooms-db", "host": "127.0.0.1", "port": rooms_port}),
                        )?,
                        rooms_source,
                    )
                    .bind_stream(
                        Endpoint::new(rooms_id, PortId::try_new("out")?),
                        stream("rooms-db"),
                    )
                    .build_components()
                    .map_err(Into::into)
            })()
            .map_err(|source| GraphError::ReferenceResolution { source })
        })
        .await?;
        let snapshot = control.desired_snapshot();
        let preview = control
            .preview(
                snapshot.revision,
                vec![
                    DesiredMutation::Unbind {
                        edge: EdgeDefinition::new(
                            endpoint("facilities-db", "out")?,
                            endpoint("ui", "in")?,
                        ),
                        policy: RemovalPolicy::Reject,
                    },
                    DesiredMutation::Bind(DesiredRelationship {
                        definition: EdgeDefinition::new(
                            endpoint("rooms-db", "out")?,
                            endpoint("ui", "in")?,
                        ),
                        policy: RelationshipPolicy::default(),
                        pipe: DesiredPipe::Bounded { capacity: 16 },
                    }),
                ],
            )
            .await?;
        assert!(preview.replaced().contains(&id("ui")?));
        assert!(!preview.replaced().contains(&id("mirror")?));
        let current = core.configuration()?;
        let mut desired = current.desired.clone();
        let old_edge =
            EdgeDefinition::new(endpoint("facilities-db", "out")?, endpoint("ui", "in")?);
        desired
            .topology
            .relationships
            .retain(|relationship| relationship.definition != old_edge);
        desired.topology.relationships.push(DesiredRelationship {
            definition: EdgeDefinition::new(endpoint("rooms-db", "out")?, endpoint("ui", "in")?),
            policy: RelationshipPolicy::default(),
            pipe: DesiredPipe::Bounded { capacity: 16 },
        });
        let accepted =
            crate::management_support::apply_desired(&core, current.revision, "rebind-ui", desired)
                .await?;
        assert!(accepted.revision > current.revision);
        let report = core.reconcile_desired_state().await?;
        assert!(report.converged(), "{report:?}");
        for name in ["rooms-db", "ui", "mirror"] {
            let handle = core
                .graph_control()?
                .component_handle_by_name(&ComponentName::try_new(name)?)?;
            tokio::time::timeout(DEADLINE, handle.wait_started()).await??;
            assert!(handle.observed()?.failure.is_none());
        }
        assert_ne!(generation("ui")?, ui_generation, "ui was not reconstructed");
        assert_eq!(generation("mirror")?, mirror_generation);

        // The old mapping is gone and the new one is live: only the new
        // producer's data reaches ui, labelled with its real component and port.
        let mut ui = open_events(&client, ui_port).await?;
        post_event(&client, facilities_port, id("facilities-db")?.as_str(), 2).await?;
        let frame = mirror.next().await?;
        assert_eq!(frame["output"]["component"], id("facilities-db")?.as_str());
        post_event(&client, rooms_port, id("rooms-db")?.as_str(), 3).await?;
        let frame = ui.next().await?;
        assert_eq!(frame["output"]["alias"], id("rooms-db")?.as_str());
        assert_eq!(frame["output"]["component"], id("rooms-db")?.as_str());
        assert_eq!(frame["output"]["port"], "out");
        assert_eq!(frame["changes"][0]["operation"], "ADD");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = core.shutdown().await.result;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "CW-94: deferred pending graph-change design review"]
async fn sse_declared_inputs_follow_a_live_rebind_on_current_thread() -> Result<()> {
    for statically_linked in [false, true] {
        declared_inputs_follow_a_live_rebind(statically_linked).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "CW-94: deferred pending graph-change design review"]
async fn sse_declared_inputs_follow_a_live_rebind_on_multi_thread() -> Result<()> {
    for statically_linked in [false, true] {
        declared_inputs_follow_a_live_rebind(statically_linked).await?;
    }
    Ok(())
}
