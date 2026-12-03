// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use super::support::*;

#[test]
fn live_row_storage_uses_the_same_signatures_payloads_and_scope() {
    let scope = projector("stored-query");
    let output = encode(
        None,
        "query",
        &scope,
        &[adding("first", 0), adding("last", u64::MAX)],
    );
    let mutations = QueryChangeCodec::live_row_mutations(&scope, &output).unwrap();
    assert_eq!(
        mutations
            .iter()
            .map(|mutation| mutation.row_signature)
            .collect::<Vec<_>>(),
        [0, u64::MAX]
    );
    for (mutation, operation) in mutations.iter().zip(output.changes().operations()) {
        let restored = QueryChangeCodec::restore_live_row(
            &scope,
            mutation.row_signature,
            Bytes::copy_from_slice(mutation.data.unwrap()),
        )
        .unwrap();
        assert_eq!(restored.identity(), operation.identity());
        assert_eq!(
            QueryChangeCodec::decode_row(&restored).unwrap().signature,
            Some(mutation.row_signature)
        );
    }
    assert!(matches!(
        QueryChangeCodec::live_row_mutations(&projector("other-query"), &output),
        Err(IndexError::CorruptedData)
    ));
    assert!(QueryChangeCodec::restore_live_row(
        &scope,
        1,
        Bytes::copy_from_slice(mutations[0].data.unwrap())
    )
    .is_err());
    assert!(
        QueryChangeCodec::restore_live_row(&scope, 0, Bytes::from_static(b"invalid row")).is_err()
    );
}

#[test]
fn live_row_storage_preserves_deletion_without_a_replacement_payload() {
    let scope = projector("stored-query");
    let output = encode(
        None,
        "query",
        &scope,
        &[QueryPartEvaluationContext::Removing {
            before: vars("old"),
            row_signature: 0,
        }],
    );
    let mutations = QueryChangeCodec::live_row_mutations(&scope, &output).unwrap();
    assert_eq!(mutations.len(), 1);
    assert_eq!(mutations[0].row_signature, 0);
    assert!(mutations[0].data.is_none());
}
