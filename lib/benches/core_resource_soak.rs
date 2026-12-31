// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Isolated-process lifecycle qualification: cycles current-thread|multi-thread [replacement].
//! Measures post-disposal live Rust bytes, Tokio tasks and process descriptors.
//! Each instance owns a real temporary file and loopback listening socket.
//!
//! A sample holds every worker thread of the runtime while it counts the tasks: tokio 1.54.1
//! wakes the joiner of a task before it takes the task off the list that `num_alive_tasks`
//! counts, so a task that is joined could be counted still. A thread that is held has
//! finished both.
//!
//! The price: the count can miss a task that was aborted and not joined, when that task ends
//! before the count. The test
//! `a_close_returns_only_after_the_task_that_reads_the_events_has_ended` in
//! `src/graph/engine/controller/data_flow.rs` guards that for the task that reads the events
//! of the runner.

#![allow(clippy::print_stdout)]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    net::TcpListener,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use drasi_lib::contract::{self, component, Build, Settings};
use drasi_lib::graph::LifecycleState;
use drasi_lib::{status::ComponentFilter, DrasiLib};
use futures::StreamExt as _;
use serde::Serialize;
use tokio::{runtime::RuntimeFlavor, sync::oneshot, task::JoinHandle};

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static LIVE_OWNERS: AtomicUsize = AtomicUsize::new(0);
static STARTED: AtomicUsize = AtomicUsize::new(0);
static STOPPED: AtomicUsize = AtomicUsize::new(0);
struct MeasuredSystem;

// SAFETY: preserve System's allocation/layout contract while accounting for live bytes.
unsafe impl GlobalAlloc for MeasuredSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let ptr = unsafe { System.realloc(ptr, layout, size) };
        if !ptr.is_null() {
            if size >= layout.size() {
                LIVE_BYTES.fetch_add(size - layout.size(), Ordering::Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(layout.size() - size, Ordering::Relaxed);
            }
        }
        ptr
    }
}

#[global_allocator]
static ALLOCATOR: MeasuredSystem = MeasuredSystem;

struct Handles {
    _file: tempfile::NamedTempFile,
    _socket: TcpListener,
}

impl Handles {
    fn new(path: &Path) -> Result<Self> {
        let handles = Self {
            _file: tempfile::NamedTempFile::new_in(path)?,
            _socket: TcpListener::bind(("127.0.0.1", 0))?,
        };
        LIVE_OWNERS.fetch_add(1, Ordering::SeqCst);
        Ok(handles)
    }
}

impl Drop for Handles {
    fn drop(&mut self) {
        LIVE_OWNERS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Settings)]
struct TestSettings {
    /// A new value takes a new object.
    #[setting(default = 0)]
    replacement: u64,
}

struct TestService {
    handles: Option<Handles>,
}

#[component("bench/handles")]
impl contract::Service for TestService {
    type Settings = TestSettings;

    fn build(_: TestSettings, _: &Build) -> contract::Result<Self> {
        Err(contract::Error::permanent(
            "only the program has the folder",
        ))
    }

    async fn start(&mut self) -> contract::Result<()> {
        STARTED.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn run(&self) -> contract::Result<()> {
        std::future::pending().await
    }

    async fn stop(&mut self, _: contract::StopMode) -> contract::Result<()> {
        if self.handles.take().is_some() {
            STOPPED.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

fn descriptors() -> Result<usize> {
    let path = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else if cfg!(target_os = "macos") {
        "/dev/fd"
    } else {
        anyhow::bail!("process descriptor measurement supports Linux and macOS");
    };
    std::fs::read_dir(path)?.try_fold(0, |count, entry| {
        entry?;
        Ok(count + 1)
    })
}

#[derive(Clone, Copy, Serialize)]
struct Sample {
    cycle: usize,
    live_rust_bytes: usize,
    tokio_tasks: usize,
    descriptors: usize,
}

/// Every worker thread of the runtime, each held by one blocking task.
#[derive(Default)]
struct HeldWorkers {
    tasks: Vec<JoinHandle<()>>,
    /// Their end releases the threads, also after an error.
    releases: Vec<mpsc::Sender<()>>,
}

impl HeldWorkers {
    /// Holds none on a current-thread runtime: its one thread is the caller, which has
    /// finished each task that it joined.
    async fn hold() -> Result<Self> {
        let runtime = tokio::runtime::Handle::current();
        let mut held = Self::default();
        if runtime.runtime_flavor() == RuntimeFlavor::CurrentThread {
            return Ok(held);
        }
        for _ in 0..runtime.metrics().num_workers() {
            let (holds, is_held) = oneshot::channel();
            let (release, released) = mpsc::channel();
            held.releases.push(release);
            held.tasks.push(tokio::spawn(async move {
                let _ = holds.send(());
                // It ends with the error of a sender that is gone.
                let _ = released.recv();
            }));
            is_held.await?;
        }
        Ok(held)
    }

    async fn release(self) -> Result<()> {
        drop(self.releases);
        for task in self.tasks {
            task.await?;
        }
        Ok(())
    }
}

async fn sample(cycle: usize) -> Result<Sample> {
    let workers = HeldWorkers::hold().await?;
    ensure!(
        LIVE_OWNERS.load(Ordering::SeqCst) == 0,
        "resource owner leaked"
    );
    let descriptors = descriptors()?;
    let tokio_tasks = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks()
        - workers.tasks.len();
    let sample = Sample {
        cycle,
        live_rust_bytes: LIVE_BYTES.load(Ordering::SeqCst),
        tokio_tasks,
        descriptors,
    };
    workers.release().await?;
    Ok(sample)
}

/// A task that never ends is counted, and is not counted any more after its join.
async fn sampler_sees_a_leak() -> Result<()> {
    let baseline = sample(0).await?.tokio_tasks;
    let leak = tokio::spawn(std::future::pending::<()>());
    let leaked = sample(0).await?.tokio_tasks;
    leak.abort();
    let ended = leak.await;
    let joined = sample(0).await?.tokio_tasks;
    ensure!(
        leaked == baseline + 1
            && ended.is_err_and(|error| error.is_cancelled())
            && joined == baseline,
        "the sampler is broken: it counted {baseline} tasks, {leaked} with one more that never \
         ends, and {joined} after that one was joined"
    );
    Ok(())
}

async fn all_running(core: &DrasiLib) -> Result<()> {
    let mut updates = Box::pin(core.watch());
    loop {
        let components = core.components(ComponentFilter::default()).await?;
        if components
            .iter()
            .all(|component| component.state == LifecycleState::Running)
        {
            return Ok(());
        }
        updates.next().await.context("the instance ended")?;
    }
}

async fn cycle(path: &Path, stopped: bool, replacement: bool) -> Result<()> {
    let before = descriptors()?;
    let owners = if replacement { 16 } else { 1 };
    let mut definition = String::from("version: 1\nservices:\n");
    for index in 0..owners {
        definition += &format!("  handles-{index}: {{ kind: bench.service/handles }}\n");
    }
    let folder = path.to_owned();
    let build = move |_, _: &Build| {
        let handles = Some(Handles::new(&folder).map_err(contract::Error::permanent)?);
        Ok(TestService { handles })
    };
    let core = DrasiLib::builder()
        .with_id("resource-soak")
        .with_component_fn::<TestService>(build)
        .with_definition_yaml(definition)
        .build()
        .await?;
    let ran = async {
        core.start().await?;
        all_running(&core).await?;
        // With those that the instance itself opens.
        let running = descriptors()?;
        ensure!(
            running >= before + 2 * owners,
            "fixture did not open actual handles"
        );
        if replacement {
            for index in 0..64 {
                let name = format!("handles-{}", index % owners);
                let update = core.update_component(name, move |entry| {
                    entry.setting("replacement", index / owners + 1)
                });
                core.settled(update.await?.revision).await?;
                all_running(&core).await?;
                ensure!(
                    LIVE_OWNERS.load(Ordering::SeqCst) == owners,
                    "replacement retained old handles"
                );
                ensure!(descriptors()? == running, "replacement leaked descriptors");
            }
        }
        if stopped {
            core.stop().await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    core.shutdown().await.result?;
    ran
}

async fn measure(cycles: usize, replacement: bool) -> Result<serde_json::Value> {
    const WARMUP: usize = 64;
    const INTERVAL: usize = 32;
    sampler_sees_a_leak().await?;
    let directory = tempfile::tempdir()?;
    let mut samples = Vec::with_capacity(cycles / INTERVAL + 2);
    for index in 0..WARMUP {
        tokio::time::timeout(
            Duration::from_secs(10),
            cycle(directory.path(), index % 2 == 0, replacement),
        )
        .await??;
    }
    samples.push(sample(0).await?);
    for index in 1..=cycles {
        tokio::time::timeout(
            Duration::from_secs(10),
            cycle(directory.path(), index % 2 == 0, replacement),
        )
        .await??;
        if index % INTERVAL == 0 || index == cycles {
            samples.push(sample(index).await?);
        }
    }
    let baseline = samples[0];
    ensure!(
        samples
            .iter()
            .all(|s| s.descriptors == baseline.descriptors),
        "process descriptors did not return to baseline"
    );
    ensure!(
        samples
            .iter()
            .all(|s| s.tokio_tasks == baseline.tokio_tasks),
        "Tokio task count did not return to baseline: {:?}",
        samples.iter().map(|s| s.tokio_tasks).collect::<Vec<_>>()
    );
    let mean_x = samples.iter().map(|s| s.cycle as f64).sum::<f64>() / samples.len() as f64;
    let mean_y = samples
        .iter()
        .map(|s| s.live_rust_bytes as f64)
        .sum::<f64>()
        / samples.len() as f64;
    let slope = samples
        .iter()
        .map(|s| (s.cycle as f64 - mean_x) * (s.live_rust_bytes as f64 - mean_y))
        .sum::<f64>()
        / samples
            .iter()
            .map(|s| (s.cycle as f64 - mean_x).powi(2))
            .sum::<f64>();
    let last = samples.last().context("samples")?;
    let expected = (cycles + WARMUP) * if replacement { 80 } else { 1 };
    ensure!(
        STARTED.load(Ordering::SeqCst) == expected && STOPPED.load(Ordering::SeqCst) == expected,
        "lifecycle did not start and stop every owner exactly once"
    );
    ensure!(
        last.live_rust_bytes <= baseline.live_rust_bytes + 1024 && slope <= 1.0,
        "live Rust retention grew: baseline={}, final={}, slope={slope} bytes/cycle",
        baseline.live_rust_bytes,
        last.live_rust_bytes
    );
    Ok(serde_json::json!({
        "schema_version": 1, "os": std::env::consts::OS, "architecture": std::env::consts::ARCH,
        "cycles": cycles, "warmup_cycles": WARMUP,
        "live_byte_growth_limit": 1024, "live_byte_slope_limit": 1.0,
        "live_byte_slope": slope, "samples": samples,
        "components_per_graph": if replacement { 16 } else { 1 },
        "replacements_per_graph": if replacement { 64 } else { 0 },
        "verified_file_socket_pairs": expected,
        "verified_starts": STARTED.load(Ordering::SeqCst), "verified_stops": STOPPED.load(Ordering::SeqCst),
    }))
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        args.len() == 2 || args.len() == 3 && args[2] == "replacement",
        "expected cycles current-thread|multi-thread [replacement]"
    );
    let cycles: usize = args[0].parse()?;
    ensure!(
        (1024..=1_000_000).contains(&cycles),
        "cycles must be 1024..1000000"
    );
    let mut runtime = match args[1].as_str() {
        "current-thread" => tokio::runtime::Builder::new_current_thread(),
        "multi-thread" => {
            let mut runtime = tokio::runtime::Builder::new_multi_thread();
            runtime.worker_threads(2);
            runtime
        }
        _ => anyhow::bail!("unknown runtime"),
    };
    let mut report = runtime
        .enable_all()
        .build()?
        .block_on(measure(cycles, args.len() == 3))?;
    report["runtime"] = serde_json::json!(args[1]);
    println!("{report}");
    Ok(())
}
