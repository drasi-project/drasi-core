// Copyright 2026 The Drasi Authors.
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

//! A retained query-result subscription that nobody reads must not block
//! `stop_query` or terminal shutdown. The storage-release scenarios of terminal
//! shutdown are in `shutdown_release.rs`.

use anyhow::{Context, Result};
use drasi_lib::ComponentName;
use std::time::Duration;
use tokio::time::timeout;

/// A retained query-result subscription that is never read backpressures
/// publication, but must not block `stop_query` or terminal shutdown.
#[tokio::test(flavor = "current_thread")]
async fn retained_subscription_does_not_block_shutdown() -> Result<()> {
    retained_subscription_case(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retained_subscription_does_not_block_shutdown_multi_thread() -> Result<()> {
    retained_subscription_case(true).await
}

#[tokio::test(flavor = "current_thread")]
async fn retained_subscription_does_not_block_query_stop_or_shutdown() -> Result<()> {
    retained_subscription_case(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retained_subscription_does_not_block_query_stop_or_shutdown_multi_thread() -> Result<()> {
    retained_subscription_case(false).await
}

async fn retained_subscription_case(terminal_shutdown: bool) -> Result<()> {
    use drasi_lib::application::{ApplicationSource, PropertyMapBuilder};
    use drasi_lib::computation::v1::{ComponentBatch, StreamId};

    let query_name = ComponentName::try_new("query").expect("fixture component name");
    let source_id = drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000005d1")
        .expect("fixture UUID");
    let stream = StreamId::try_new(format!("{source_id}/out"))?;
    let (source, input) = ApplicationSource::channel(
        "input",
        ComponentBatch::GRAPH_ID,
        source_id,
        stream.clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )?;
    let output = source.output();
    let source = ComponentBatch::builder()
        .source(
            ComponentName::try_new("input").expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(output, stream)
        .build()?;
    let core = lib_integration_tests::query_builder()
        .with_priority_queue_capacity(1)
        .with_dispatch_buffer_capacity(1)
        .with_components(source)
        .with_query(
            drasi_lib::Query::cypher(query_name.clone())
                .query("MATCH (n:Item) RETURN n.value AS value")
                .from_input_by_name(
                    ComponentName::try_new("input").expect("fixture component name"),
                )
                .enable_bootstrap(false)
                .auto_start(true)
                .with_dispatch_mode(drasi_lib::DispatchMode::Channel)
                .with_dispatch_buffer_capacity(1)
                .build()?,
        )
        .build()
        .await?;
    core.start().await?;
    timeout(
        Duration::from_secs(10),
        core.component_by_name(&query_name)?.wait_started(),
    )
    .await??;
    let retained = core.subscribe_query_results_by_name(&query_name).await?;
    let producer = tokio::spawn(async move {
        for value in 0..32_i64 {
            let properties = PropertyMapBuilder::new()
                .with_integer("value", value)
                .build();
            if input
                .send_node_insert(value.to_string(), vec!["Item"], properties)
                .await
                .is_err()
            {
                return;
            }
        }
    });
    // Let publication fill the unread subscriber's bounded buffer.
    assert!(
        timeout(Duration::from_millis(200), async {
            while core.get_query_results_by_name(&query_name).await?.len() < 32 {
                tokio::task::yield_now().await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .is_err(),
        "an unread bounded subscription must backpressure publication"
    );

    if terminal_shutdown {
        timeout(Duration::from_secs(10), core.shutdown())
            .await
            .context("retained subscription blocked shutdown")??;
    } else {
        timeout(
            Duration::from_secs(10),
            core.stop_query_by_name(&query_name),
        )
        .await
        .context("retained subscription blocked stop_query")??;
        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }
    producer.abort();
    let _ = producer.await;
    drop(retained);
    Ok(())
}
