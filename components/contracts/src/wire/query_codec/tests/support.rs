// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use crate::StreamId;
use drasi_core_types::evaluation::variable_value::VariableValue;

pub(super) const SOURCE_ID: &str = "5c3e49cc-32f8-5b75-888d-30b75b572221";

pub(super) fn component(value: &str) -> ComponentId {
    let value = match value {
        "foreign" => "00000000-0000-0000-0000-000000000101",
        "query" => "00000000-0000-0000-0000-000000000102",
        "upstream" => "00000000-0000-0000-0000-000000000103",
        "replay" => "00000000-0000-0000-0000-000000000104",
        "another-query" => "00000000-0000-0000-0000-000000000105",
        "fallback" => "00000000-0000-0000-0000-000000000106",
        "downstream" => "00000000-0000-0000-0000-0000000002d0",
        other => other,
    };
    ComponentId::try_new(value).expect("explicit fixture component ID")
}

pub(super) fn projector(dataset: &str) -> ResultNodeProjector {
    ResultNodeProjector::try_new(dataset, Some("Comfort")).unwrap()
}

pub(super) fn vars(name: &str) -> QueryVariables {
    QueryVariables::from([
        ("name".into(), VariableValue::from(name)),
        ("room".into(), VariableValue::from("r1")),
    ])
}

pub(super) fn system(stream: &str, sequence: u64) -> SystemMetadata {
    SystemMetadata::new(StreamId::try_new(stream).unwrap(), sequence)
}

pub(super) fn metadata(query: &str) -> QueryOutputMetadata {
    QueryOutputMetadata {
        query_id: component(query),
        input_origin: Some(crate::QueryInputOrigin::Source(
            drasi_core_types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
                .expect("fixture UUID"),
        )),
        timestamp: DateTime::from_timestamp_millis(1_000).unwrap(),
        metadata: HashMap::new(),
        profiling: None,
    }
}

pub(super) fn adding(name: &str, row_signature: u64) -> QueryPartEvaluationContext {
    QueryPartEvaluationContext::Adding {
        after: vars(name),
        row_signature,
    }
}

pub(super) fn encode(
    input: Option<&ChangeEnvelope>,
    query: &str,
    projector: &ResultNodeProjector,
    results: &[QueryPartEvaluationContext],
) -> ChangeEnvelope {
    QueryChangeCodec::encode_evaluation(
        input,
        &component(query),
        system(&format!("{query}/out"), 1),
        projector,
        results,
        metadata(query),
    )
    .unwrap()
    .unwrap()
}
