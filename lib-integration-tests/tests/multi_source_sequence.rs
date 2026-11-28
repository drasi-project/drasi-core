// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Multi-source sequence isolation (issue #828).
//!
//! When a continuous query joins two sources, each input is ordered by its
//! source's own monotonic `sequence`. That only works if every source owns an
//! **independent** sequence counter, not a single process-global one.
//!
//! This test drives two sources with **interleaved** writes (A, B, A, B, A, B)
//! and asserts each source stamps its own `1, 2, 3`. A shared global counter
//! would instead interleave the values (A = `1, 3, 5`, B = `2, 4, 6`), so the
//! equality check below is what proves per-source isolation.

#![allow(clippy::unwrap_used)]

use std::{num::NonZeroUsize, time::Duration};

use drasi_lib::application::{ApplicationSource, PropertyMapBuilder};
use drasi_lib::computation::v1::{
    CancellationToken, ComputationComponent, EnvelopeSource, OperationScope, StartContext,
    StopContext, StopMode, StreamId,
};

fn scope() -> OperationScope {
    OperationScope::new("test", "component", 1, None, CancellationToken::new())
}

fn source(
    id: &str,
) -> (
    ApplicationSource,
    drasi_lib::application::ApplicationSourceHandle,
) {
    ApplicationSource::channel(
        "sequence-test",
        "sequence-graph",
        drasi_core::ComponentId::try_new(id).expect("fixture UUID"),
        StreamId::try_new(format!("{id}/out")).unwrap(),
        NonZeroUsize::new(8).unwrap(),
    )
    .unwrap()
}

/// Receive the next envelope and return the sequence the source stamped on it.
async fn next_sequence(source: &mut ApplicationSource) -> u64 {
    tokio::time::timeout(Duration::from_secs(3), source.next())
        .await
        .expect("timed out waiting for event")
        .unwrap()
        .expect("event stream closed unexpectedly")
        .envelope
        .system()
        .sequence()
}

#[tokio::test]
async fn two_joined_sources_maintain_independent_sequences() {
    // Two independent sources, as a cross-source join would read.
    let (mut source_a, handle_a) = source("00000000-0000-0000-0000-00000000012e");
    let (mut source_b, handle_b) = source("00000000-0000-0000-0000-00000000012f");
    source_a.start(&StartContext::new(scope())).await.unwrap();
    source_b.start(&StartContext::new(scope())).await.unwrap();

    // Interleave writes across the two sources.
    for i in 1..=3 {
        let order_props = PropertyMapBuilder::new()
            .with_string("kind", "order")
            .build();
        handle_a
            .send_node_insert(format!("order-{i}"), vec!["Order"], order_props)
            .await
            .unwrap();

        let customer_props = PropertyMapBuilder::new()
            .with_string("kind", "customer")
            .build();
        handle_b
            .send_node_insert(format!("customer-{i}"), vec!["Customer"], customer_props)
            .await
            .unwrap();
    }

    // Collect the sequences each source stamped on its own stream.
    let mut seqs_a = Vec::new();
    let mut seqs_b = Vec::new();
    for _ in 0..3 {
        seqs_a.push(next_sequence(&mut source_a).await);
    }
    for _ in 0..3 {
        seqs_b.push(next_sequence(&mut source_b).await);
    }

    for source in [&mut source_a, &mut source_b] {
        source
            .stop(&StopContext::new(scope(), StopMode::Drain))
            .await
            .unwrap();
    }

    // Each source counts from 1 independently.
    assert_eq!(
        seqs_a,
        vec![1, 2, 3],
        "source A must stamp its own monotonic sequence"
    );
    assert_eq!(
        seqs_b,
        vec![1, 2, 3],
        "source B must stamp its own monotonic sequence"
    );

    // The decisive check: both sources produced the SAME sequence values,
    // which is only possible if each has its own counter. A shared global
    // counter would have interleaved them (A = 1,3,5 / B = 2,4,6).
    assert_eq!(
        seqs_a, seqs_b,
        "sources must not share a global sequence counter"
    );
}
