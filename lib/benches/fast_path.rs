// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Steady-state, recovery-disabled measurement through the ordinary graph API.
//! Run a release build with arguments: <events> <in-flight window>.
//! Startup, warmup and shutdown are excluded from allocation/latency counters.
//! The allocator delegates to System; no alternate allocator or plugins are loaded.

#![allow(clippy::print_stdout)]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        OnceLock,
    },
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_lib::{
    application::{ApplicationReaction, ApplicationSource},
    config::ComponentId,
    definition::GraphDefinition,
    graph::{
        BoundedPipeConfig, ChangeOperation, ComponentBatch, ComponentName, EdgeDefinition,
        Endpoint, FactoryRegistry, PortId, QueryChangeCodec, StreamId,
    },
    management::Request,
    DrasiLib, Query,
};

struct MeasuredSystem;
static MEASURING: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static ALLOCATED_BYTES: AtomicU64 = AtomicU64::new(0);

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}
static ALLOCATION_SIZES: OnceLock<Vec<AtomicU64>> = OnceLock::new();

fn record(size: usize) {
    if MEASURING.load(Ordering::Relaxed) {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        ALLOCATED_BYTES.fetch_add(size as u64, Ordering::Relaxed);
        if let Some(sizes) = ALLOCATION_SIZES.get() {
            sizes[size.min(sizes.len() - 1)].fetch_add(1, Ordering::Relaxed);
        }
    }
}

// SAFETY: every allocation and deallocation retains System's original layout contract.
unsafe impl GlobalAlloc for MeasuredSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let ptr = unsafe { System.realloc(ptr, layout, size) };
        if !ptr.is_null() {
            record(size);
        }
        ptr
    }
}

#[global_allocator]
static ALLOCATOR: MeasuredSystem = MeasuredSystem;

fn change(value: u64) -> SourceChange {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("input", "one"),
            labels: vec!["Bench".into()].into(),
            effective_from: value + 1,
        },
        properties: ElementPropertyMap::from(BTreeMap::from([(
            "value".into(),
            ElementValue::Integer(value as i64),
        )])),
    };
    if value == 0 {
        SourceChange::Insert { element }
    } else {
        SourceChange::update(element)
    }
}

/// The standard kinds plus the query plugin's kinds.
fn query_factories() -> Result<FactoryRegistry> {
    let mut factories = FactoryRegistry::standard();
    drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?
    )?
    .register_factories(&mut factories)?;
    Ok(factories)
}

/// The host's resolver, which resolves the resources of query entries.
fn host_resources() -> Result<drasi_host_sdk::management::HostManagementResources> {
    drasi_host_sdk::management::HostManagementResources::new(
        &drasi_host_sdk::PluginRegistry::new(),
        std::sync::Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )
}

/// The ID of the component `name` in the accepted configuration.
fn declared_id(core: &DrasiLib, name: &str) -> Result<ComponentId> {
    core.configuration()?
        .desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
        .with_context(|| format!("nothing is declared as {name}"))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    if std::env::var_os("DRASI_FAST_PATH_ALLOCATION_SIZES").is_some() {
        let _ = ALLOCATION_SIZES.set((0..=65_536).map(|_| AtomicU64::new(0)).collect());
    }
    let mut args = std::env::args().skip(1);
    let events: usize = args.next().context("expected event count")?.parse()?;
    let window: usize = args.next().context("expected in-flight window")?.parse()?;
    ensure!(
        (1..=10_000_000).contains(&events) && (1..=64).contains(&window) && args.next().is_none(),
        "expected event count 1..10000000 and window 1..64"
    );
    let (reaction, mut receiver) = ApplicationReaction::channel(
        component_id(311),
        QueryChangeCodec::schema().descriptor().clone(),
        std::num::NonZeroUsize::new(64).context("output capacity")?,
    )?;
    let reaction_input = reaction.input();
    let core = DrasiLib::builder()
        .with_component_factories(query_factories()?)
        .with_management_resources(std::sync::Arc::new(host_resources()?))
        .with_allow_external_component_ids(true)
        .with_id("fast-path")
        .build()
        .await?;
    let source_id = component_id(113);
    let stream = StreamId::try_new(format!("{source_id}/out"))?;
    let (source, input) = ApplicationSource::channel(
        "fast-path",
        ComponentBatch::GRAPH_ID,
        source_id.clone(),
        stream.clone(),
        std::num::NonZeroUsize::new(64).context("source capacity")?,
    )?;
    let source_output = source.output();
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(
            ComponentBatch::builder()
                .source(ComponentName::try_new("input")?, Box::new(source))
                .bind_stream(source_output, stream)
                .build()?,
        )
        .await?;
    core.add_continuous_model(
        "projection",
        Query::cypher("MATCH (n:Bench) RETURN n.value AS value")
            .input("input")
            .bootstrap(false),
    )
    .await?;
    let query_id = declared_id(&core, "projection")?;
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(
            ComponentBatch::builder()
                .reaction(ComponentName::try_new("output")?, Box::new(reaction))
                .connect(
                    EdgeDefinition::new(
                        Endpoint::new(query_id, PortId::try_new("out")?),
                        reaction_input,
                    ),
                    Box::new(BoundedPipeConfig { capacity: 64 }),
                )
                .build()?,
        )
        .await?;
    core.start().await?;
    let mut sequence = 0_u64;
    let mut starts = Vec::with_capacity(window);
    let mut latencies = Vec::with_capacity(events);
    let mut seconds = 0.0;
    for (count, measured) in [(2_048, false), (events, true)] {
        let start = Instant::now();
        if measured {
            ALLOCATIONS.store(0, Ordering::Relaxed);
            ALLOCATED_BYTES.store(0, Ordering::Relaxed);
            MEASURING.store(true, Ordering::Relaxed);
        }
        let mut processed = 0;
        while processed < count {
            let batch = window.min(count - processed);
            let first = sequence;
            starts.clear();
            for _ in 0..batch {
                starts.push(Instant::now());
                input.send(change(sequence)).await?;
                sequence += 1;
            }
            for (offset, sent) in starts.iter().enumerate() {
                let result = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
                    .await?
                    .context("output closed")?;
                let row = match result.envelope.changes().operations() {
                    [ChangeOperation::Added { after, .. }
                    | ChangeOperation::Updated { after, .. }] => {
                        QueryChangeCodec::row_values_to_json(
                            &QueryChangeCodec::decode_row(after)?.values,
                        )
                    }
                    operations => anyhow::bail!("expected one projection result: {operations:?}"),
                };
                ensure!(
                    row["value"].as_u64() == Some(first + offset as u64),
                    "output mismatch"
                );
                if measured {
                    latencies.push(sent.elapsed().as_nanos() as u64);
                }
            }
            processed += batch;
        }
        if measured {
            seconds = start.elapsed().as_secs_f64();
            MEASURING.store(false, Ordering::Relaxed);
        }
    }
    let allocations = ALLOCATIONS.load(Ordering::Relaxed);
    let allocated_bytes = ALLOCATED_BYTES.load(Ordering::Relaxed);
    core.shutdown().await.result?;
    latencies.sort_unstable();
    let allocation_sizes: BTreeMap<_, _> = ALLOCATION_SIZES
        .get()
        .into_iter()
        .flat_map(|sizes| sizes.iter().enumerate())
        .filter_map(|(size, count)| {
            let count = count.load(Ordering::Relaxed);
            (count > 0).then_some((size, count))
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({
            "events": events,
            "window": window,
            "seconds": seconds,
            "events_per_second": events as f64 / seconds,
            "latency_p50_ns": latencies[(events - 1) / 2],
            "latency_p99_ns": latencies[(events - 1) * 99 / 100],
            "allocations": allocations,
            "allocated_bytes": allocated_bytes,
            "allocation_sizes": allocation_sizes,
        })
    );
    Ok(())
}
