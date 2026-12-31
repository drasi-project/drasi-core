// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The archive (C7): only a query that reads the past asks for it.

use drasi_contracts::contract::{graph_side::ReadPorts, ComponentType};

use super::*;

/// What a query with this text needs.
fn needs(text: &str, language: &str) -> Result<Vec<Need>> {
    let settings = json!({ "query": text, "language": language });
    let ports = ComponentType::of::<ContinuousQuery>()?.ports(&settings)?;
    Ok(ports.needed().to_vec())
}

#[test]
fn k4_c7_a_query_needs_an_archive_exactly_when_it_reads_the_past() -> Result<()> {
    let both = [Need::IndexStore, Need::Archive];
    let version = "drasi.getVersionByTimestamp(o, 1700000000000)";
    let versions = "drasi.getVersionsByTimeRange(o, 1700000000000, 1700000060000)";
    for text in [
        format!("MATCH (o:Order) RETURN {version} AS before"),
        format!("MATCH (o:Order) WHERE {version}.total > 10 RETURN o.id AS id"),
        format!("MATCH (o:Order) RETURN max(size({versions})) AS most, o.id AS id"),
        format!("MATCH (o:Order) WITH o, {versions} AS all RETURN size(all) AS count"),
        format!("MATCH (o:Order) RETURN CASE WHEN o.big THEN [{version}] ELSE [] END AS list"),
    ] {
        assert_eq!(needs(&text, "cypher")?, both, "{text}");
    }
    let gql = format!("MATCH (o:Order) LET before = {version} RETURN before");
    assert_eq!(needs(&gql, "gql")?, both);

    for text in [
        BIG_ORDERS,
        "MATCH (o:Order) RETURN 'drasi.getVersionByTimestamp' AS name",
        "MATCH (o:Order) WHERE drasi.trueFor(o.big, duration({ minutes: 1 })) RETURN o.id AS id",
    ] {
        assert_eq!(needs(text, "cypher")?, [Need::IndexStore], "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn c7_a_query_over_the_past_reads_it_from_the_archive() -> Result<()> {
    let text = "MATCH (o:Order) RETURN o.id AS id, o.total AS total, \
                drasi.getVersionByTimestamp(o, 1700000000000).total AS at_first";
    let settings = json!({ "query": text });
    let (index, session) = memory();
    let refused = LoneComponent::with_index::<ContinuousQuery>(settings.clone(), index, session);
    assert!(refused.is_err());

    let (index, session) = memory_with(true);
    let graph = started(settings, &["orders"], index, session).await?;
    graph.step("orders", order("7", 100)).await?;
    graph.side().set_graph_time(BEGIN + Duration::from_secs(60));
    graph.step("orders", update("7", 250)).await?;
    let [first, last] =
        [100, 250].map(|total| json!({ "id": "7", "total": total, "at_first": 100 }));
    let update = format!("{first} > {last}");
    assert_eq!(sent(&graph), [[format!("+ {first}")], [update]]);
    Ok(())
}
