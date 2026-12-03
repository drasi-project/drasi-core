// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use std::sync::OnceLock;

#[derive(Default)]
struct Counts {
    releases: AtomicUsize,
    drops: AtomicUsize,
}

struct Fixture {
    exported: sdk::__host::ExportedPlugin,
    counts: Mutex<Option<Arc<Counts>>>,
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| Fixture {
        exported: sdk::__host::ExportedPlugin::new(
            source_definition(Arc::new(State::default())).unwrap(),
        )
        .unwrap(),
        counts: Mutex::new(None),
    })
}

struct Counted {
    raw: BootstrapCoordinatorHandle,
    counts: Arc<Counts>,
}
unsafe impl Send for Counted {}
unsafe impl Sync for Counted {}
impl Drop for Counted {
    fn drop(&mut self) {
        self.counts.drops.fetch_add(1, Ordering::SeqCst);
        unsafe { (*self.raw.vtable).release.unwrap()(self.raw.state) };
    }
}

unsafe extern "C" fn retain(context: *mut c_void) {
    unsafe { Arc::increment_strong_count(context.cast::<Counted>()) };
}
unsafe extern "C" fn release(context: *mut c_void) {
    let state = unsafe { &*context.cast::<Counted>() };
    state.counts.releases.fetch_add(1, Ordering::SeqCst);
    unsafe { Arc::decrement_strong_count(context.cast::<Counted>()) };
}
unsafe extern "C" fn describe(context: *mut c_void) -> abi::Reply {
    let raw = unsafe { &*context.cast::<Counted>() }.raw;
    unsafe { (*raw.vtable).describe.unwrap()(raw.state) }
}
unsafe extern "C" fn invalid_description(_: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| bootstrap::encode(&"not a create request").map_err(Failure::from))
}
unsafe extern "C" fn open(
    context: *mut c_void,
    query: abi::BorrowedBytes,
    progress: *const abi::recovery::SourceProgress,
    out: *mut abi::bootstrap::BootstrapHandle,
) -> abi::Status {
    let raw = unsafe { &*context.cast::<Counted>() }.raw;
    unsafe { (*raw.vtable).open.unwrap()(raw.state, query, progress, out) }
}
unsafe extern "C" fn stop(context: *mut c_void, out: *mut abi::OperationHandle) -> abi::Status {
    let raw = unsafe { &*context.cast::<Counted>() }.raw;
    unsafe { (*raw.vtable).stop.unwrap()(raw.state, out) }
}

fn tables() -> &'static [BootstrapCoordinatorVtable; 6] {
    static TABLES: OnceLock<[BootstrapCoordinatorVtable; 6]> = OnceLock::new();
    TABLES.get_or_init(|| {
        let complete = BootstrapCoordinatorVtable {
            header: abi::Header::new::<BootstrapCoordinatorVtable>(),
            retain: Some(retain),
            release: Some(release),
            describe: Some(describe),
            open: Some(open),
            stop: Some(stop),
        };
        [
            complete,
            BootstrapCoordinatorVtable {
                retain: None,
                ..complete
            },
            BootstrapCoordinatorVtable {
                describe: None,
                ..complete
            },
            BootstrapCoordinatorVtable {
                open: None,
                ..complete
            },
            BootstrapCoordinatorVtable {
                stop: None,
                ..complete
            },
            BootstrapCoordinatorVtable {
                describe: Some(invalid_description),
                ..complete
            },
        ]
    })
}

unsafe extern "C" fn create(
    factory: *mut c_void,
    input: abi::BorrowedBytes,
    progress: *const BootstrapProgress,
    out: *mut BootstrapCoordinatorHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        let request: CreateRequest = bootstrap::decode(unsafe {
            transport::borrowed_bytes(input, abi::bootstrap::MAX_CONTROL_BYTES)?
        })
        .map_err(Failure::from)?;
        let index = request.configuration["table"].as_u64().unwrap() as usize;
        let mut raw = BootstrapCoordinatorHandle::null();
        unsafe {
            take_status((*fixture().exported.bootstrap_coordination())
                .create
                .unwrap()(factory, input, progress, &mut raw))?;
        }
        let counts = Arc::new(Counts::default());
        *fixture().counts.lock().unwrap() = Some(counts.clone());
        let state = Arc::new(Counted { raw, counts });
        unsafe {
            transport::write_out(
                out,
                BootstrapCoordinatorHandle {
                    state: Arc::into_raw(state).cast_mut().cast(),
                    vtable: &tables()[index],
                },
            )
        }
    })
}

unsafe extern "C" fn metadata(out: *mut *const abi::Metadata) -> abi::Status {
    drasi_plugin_sdk::__host::transport::status_boundary(|| unsafe {
        drasi_plugin_sdk::__host::transport::write_out(out, fixture().exported.metadata())
    })
}
unsafe extern "C" fn entry(out: *mut abi::PluginHandle) -> abi::Status {
    transport::status_boundary(|| unsafe { fixture().exported.entry(out) })
}
unsafe extern "C" fn recovery() -> *const abi::recovery::PluginRecovery {
    fixture().exported.recovery()
}
unsafe extern "C" fn extension() -> *const PluginBootstrapCoordination {
    static TABLE: OnceLock<PluginBootstrapCoordination> = OnceLock::new();
    TABLE.get_or_init(|| PluginBootstrapCoordination {
        create: Some(create),
        ..unsafe { *fixture().exported.bootstrap_coordination() }
    })
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_coordination_releases_transferred_owner_exactly_once_on_rejection(
) -> anyhow::Result<()> {
    let plugin = unsafe {
        PluginLibrary::from_entry_points(
            metadata,
            entry,
            crate::plugins::EntryPoints {
                recovery: Some(recovery),
                bootstrap_coordination: Some(extension),
                ..crate::plugins::tests::foreign_entry_points()
            },
        )?
    };
    let make = |table| {
        plugin.factories()[0].create_source_bootstrap(
            ComponentId::try_new("b46e36f4-fe0f-515c-83a2-9da878eb53a6")?,
            json!({"table":table}),
            scope(0),
            PluginSourceBootstrapProgress::Single(owner("query")),
            None,
        )
    };
    // Every rejected table has a valid header, non-null state, and valid release.
    // The last case fails after ownership has transferred into the resource.
    for table in 1..6 {
        assert!(make(table).is_err(), "table {table} should be rejected");
        let counts = fixture().counts.lock().unwrap().take().unwrap();
        assert_eq!(
            counts.releases.load(Ordering::SeqCst),
            1,
            "table {table} leaked or double-released"
        );
        assert_eq!(
            counts.drops.load(Ordering::SeqCst),
            1,
            "producer owner must be reclaimed"
        );
    }
    let resource = make(0)?;
    let counts = fixture().counts.lock().unwrap().take().unwrap();
    assert_eq!(
        counts.releases.load(Ordering::SeqCst),
        0,
        "successful transfer disarms the guard"
    );
    let retained = resource.clone();
    drop(resource);
    retained.shutdown().await?;
    assert_eq!(counts.releases.load(Ordering::SeqCst), 0);
    drop(retained);
    assert_eq!(counts.releases.load(Ordering::SeqCst), 1);
    assert_eq!(counts.drops.load(Ordering::SeqCst), 1);
    Ok(())
}
