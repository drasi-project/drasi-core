// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use std::sync::OnceLock;

#[derive(Default)]
struct Observations {
    descriptions: AtomicUsize,
    snapshots: AtomicUsize,
    subscriptions: AtomicUsize,
}

struct Export {
    exported: sdk::__host::ExportedPlugin,
    state: Arc<State>,
    observations: Mutex<Option<Arc<Observations>>>,
}

fn export() -> &'static Export {
    static EXPORT: OnceLock<Export> = OnceLock::new();
    EXPORT.get_or_init(|| {
        let state = Arc::new(State::default());
        Export {
            exported: sdk::__host::ExportedPlugin::new(source_definition(state.clone()).unwrap())
                .unwrap(),
            state,
            observations: Mutex::new(None),
        }
    })
}

unsafe extern "C" fn single_metadata(out: *mut *const abi::Metadata) -> abi::Status {
    drasi_plugin_sdk::__host::transport::status_boundary(|| unsafe {
        drasi_plugin_sdk::__host::transport::write_out(out, export().exported.metadata())
    })
}
unsafe extern "C" fn single_entry(out: *mut abi::PluginHandle) -> abi::Status {
    transport::status_boundary(|| unsafe { export().exported.entry(out) })
}
unsafe extern "C" fn recovery() -> *const abi::recovery::PluginRecovery {
    export().exported.recovery()
}
unsafe extern "C" fn extension() -> *const PluginBootstrapCoordination {
    static TABLE: OnceLock<PluginBootstrapCoordination> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = unsafe { *export().exported.bootstrap_coordination() };
        table.create = Some(create);
        table
    })
}

struct Tap {
    raw: abi::recovery::SourceProgress,
    observations: Arc<Observations>,
}
unsafe impl Send for Tap {}
unsafe impl Sync for Tap {}

impl Tap {
    fn new(raw: abi::recovery::SourceProgress, observations: Arc<Observations>) -> Arc<Self> {
        unsafe { raw.retain.unwrap()(raw.context) };
        Arc::new(Self { raw, observations })
    }
    fn single(self: &Arc<Self>) -> abi::recovery::SourceProgress {
        abi::recovery::SourceProgress {
            header: abi::Header::new::<abi::recovery::SourceProgress>(),
            context: Arc::as_ptr(self).cast_mut().cast(),
            retain: Some(retain),
            release: Some(release),
            describe: Some(describe),
            snapshot: Some(snapshot),
            subscribe: Some(subscribe_single),
        }
    }
}
impl Drop for Tap {
    fn drop(&mut self) {
        unsafe { self.raw.release.unwrap()(self.raw.context) }
    }
}
unsafe extern "C" fn retain(context: *mut c_void) {
    unsafe { Arc::increment_strong_count(context.cast::<Tap>()) };
}
unsafe extern "C" fn release(context: *mut c_void) {
    unsafe { Arc::decrement_strong_count(context.cast::<Tap>()) };
}
unsafe extern "C" fn describe(context: *mut c_void) -> abi::Reply {
    let tap = unsafe { &*context.cast::<Tap>() };
    tap.observations.descriptions.fetch_add(1, Ordering::SeqCst);
    unsafe { tap.raw.describe.unwrap()(tap.raw.context) }
}
unsafe extern "C" fn snapshot(context: *mut c_void) -> abi::Reply {
    let tap = unsafe { &*context.cast::<Tap>() };
    tap.observations.snapshots.fetch_add(1, Ordering::SeqCst);
    unsafe { tap.raw.snapshot.unwrap()(tap.raw.context) }
}
unsafe extern "C" fn subscribe_single(
    context: *mut c_void,
    out: *mut abi::recovery::ProgressSubscription,
) -> abi::Status {
    let tap = unsafe { &*context.cast::<Tap>() };
    tap.observations
        .subscriptions
        .fetch_add(1, Ordering::SeqCst);
    unsafe { tap.raw.subscribe.unwrap()(tap.raw.context, out) }
}

static ORIGINAL: OnceLock<BootstrapCoordinatorVtable> = OnceLock::new();
static BAD_STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn malformed_stop(
    context: *mut c_void,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    if BAD_STOP.swap(false, Ordering::SeqCst) {
        transport::status_boundary(|| unsafe {
            transport::write_out(
                out,
                transport::export_operation(async { Ok(vec![1]) }, None),
            )
        })
    } else {
        unsafe { ORIGINAL.get().unwrap().stop.unwrap()(context, out) }
    }
}

unsafe extern "C" fn changed_description(context: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| {
        let bytes = unsafe { take_reply(ORIGINAL.get().unwrap().describe.unwrap()(context))? };
        let mut described: sdk::CoordinatorDescription =
            bootstrap::decode(&bytes).map_err(Failure::from)?;
        let request = &mut described.source;
        match request.configuration["describeMismatch"].as_str().unwrap() {
            "source" => {
                request.id = ComponentId::try_new("14fc8e0c-3927-5cea-ab9d-1845e4431b0a").unwrap()
            }
            "instance" => request.scope.as_mut().unwrap().instance_id = "foreign".into(),
            "graph" => request.scope.as_mut().unwrap().graph_id = "foreign".into(),
            "factory" => {
                request.implementation = ImplementationIdentity::try_new("foreign", "1").unwrap()
            }
            "version" => request.configuration_version += 1,
            "configuration" => request.configuration["changed"] = json!(true),
            _ => unreachable!(),
        }
        bootstrap::encode(&described).map_err(Failure::from)
    })
}

unsafe extern "C" fn create(
    factory: *mut c_void,
    input: abi::BorrowedBytes,
    progress: *const BootstrapProgress,
    out: *mut BootstrapCoordinatorHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        let input_value: CreateRequest = bootstrap::decode(unsafe {
            transport::borrowed_bytes(input, abi::bootstrap::MAX_CONTROL_BYTES)?
        })
        .map_err(Failure::from)?;
        let raw = *unsafe { checked_table(progress)? };
        let observations = Arc::new(Observations::default());
        *export().observations.lock().unwrap() = Some(observations.clone());
        let tap = Tap::new(unsafe { *raw.single }, observations.clone());
        let single = tap.single();
        let readers = BootstrapProgress {
            single: &single,
            ..raw
        };
        unsafe {
            take_status((*export().exported.bootstrap_coordination())
                .create
                .unwrap()(factory, input, &readers, out))?;
            ORIGINAL.get_or_init(|| *(*out).vtable);
        }
        if input_value.configuration.get("describeMismatch").is_some() {
            static CHANGED: OnceLock<BootstrapCoordinatorVtable> = OnceLock::new();
            unsafe {
                (*out).vtable = CHANGED.get_or_init(|| BootstrapCoordinatorVtable {
                    describe: Some(changed_description),
                    ..*ORIGINAL.get().unwrap()
                });
            }
        }
        if input_value.configuration["badStop"] == true {
            static CHANGED: OnceLock<BootstrapCoordinatorVtable> = OnceLock::new();
            BAD_STOP.store(true, Ordering::SeqCst);
            unsafe {
                (*out).vtable = CHANGED.get_or_init(|| BootstrapCoordinatorVtable {
                    stop: Some(malformed_stop),
                    ..*ORIGINAL.get().unwrap()
                });
            }
        }
        Ok(())
    })
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_coordination_constructor_only_describes_and_validates_immutable_metadata(
) -> anyhow::Result<()> {
    let exported = unsafe {
        PluginLibrary::from_entry_points(
            single_metadata,
            single_entry,
            crate::plugins::EntryPoints {
                recovery: Some(recovery),
                bootstrap_coordination: Some(extension),
                ..crate::plugins::tests::foreign_entry_points()
            },
        )?
    };
    let factory = &exported.factories()[0];
    let query = owner("query");
    let make = |configuration| {
        factory.create_source_bootstrap(
            ComponentId::try_new("1c154521-8577-54dc-863e-d6d044881ba2")?,
            configuration,
            scope(0),
            progress(&query),
            None,
        )
    };
    let coordinator = make(json!({}))?;
    let counts = export().observations.lock().unwrap().clone().unwrap();
    assert!(counts.descriptions.load(Ordering::SeqCst) > 0);
    assert_eq!(
        counts.snapshots.load(Ordering::SeqCst),
        0,
        "coordinator construction cannot snapshot real readers"
    );
    assert_eq!(
        counts.subscriptions.load(Ordering::SeqCst),
        0,
        "coordinator construction cannot subscribe to real readers"
    );
    readers_active(&export().state, true);
    let _subscriptions = Subscriptions::new(&export().state)?;
    assert_eq!(counts.snapshots.load(Ordering::SeqCst), 1);
    assert_eq!(counts.subscriptions.load(Ordering::SeqCst), 1);
    coordinator.shutdown().await?;
    let malformed = make(json!({"badStop":true}))?;
    let before = export().state.stop_started.load(Ordering::SeqCst);
    assert!(malformed
        .shutdown()
        .await
        .unwrap_err()
        .to_string()
        .contains("unexpected payload"));
    assert_eq!(export().state.stop_started.load(Ordering::SeqCst), before);
    assert!(malformed
        .bind_query(query.component_id(), &scope(0), &query, None)
        .is_err());
    readers_active(&export().state, true);
    let mut pending = Subscriptions::new(&export().state)?;
    pending.verify(true).await?;
    malformed.shutdown().await?;
    assert_eq!(
        export().state.stop_started.load(Ordering::SeqCst),
        before + 1
    );
    pending.verify(false).await?;
    for mismatch in [
        "source",
        "instance",
        "graph",
        "factory",
        "version",
        "configuration",
    ] {
        assert!(
            make(json!({"describeMismatch":mismatch})).is_err(),
            "foreign description mismatch {mismatch} must be rejected"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_coordination_validates_every_returned_handle_field() -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    let plugin = PluginLibrary::from_definition(source_definition(state)?)?;
    let resource = plugin.factories()[0].create_source_bootstrap(
        ComponentId::try_new("1c154521-8577-54dc-863e-d6d044881ba2")?,
        json!({}),
        scope(0),
        PluginSourceBootstrapProgress::Single(owner("query")),
        None,
    )?;
    let raw = resource.raw;
    assert!(unsafe { coordinator_table(BootstrapCoordinatorHandle::null()) }.is_err());
    assert!(unsafe {
        coordinator_table(BootstrapCoordinatorHandle {
            vtable: raw.vtable.cast::<u8>().wrapping_add(1).cast(),
            ..raw
        })
    }
    .is_err());
    let prefix = abi::Header::new::<abi::Header>();
    assert!(unsafe {
        coordinator_table(BootstrapCoordinatorHandle {
            vtable: (&prefix as *const abi::Header).cast(),
            ..raw
        })
    }
    .is_err());
    assert!(unsafe {
        coordinator_table(BootstrapCoordinatorHandle {
            state: std::ptr::null_mut(),
            ..raw
        })
    }
    .is_err());
    for field in 0..9 {
        let mut table = unsafe { *raw.vtable };
        match field {
            0 => table.header.magic ^= 1,
            1 => table.header.major += 1,
            2 => table.header.minor += 1,
            3 => table.header.size += 1,
            4 => table.retain = None,
            5 => table.release = None,
            6 => table.describe = None,
            7 => table.open = None,
            _ => table.stop = None,
        }
        assert!(unsafe {
            coordinator_table(BootstrapCoordinatorHandle {
                vtable: &table,
                ..raw
            })
        }
        .is_err());
    }
    resource.shutdown().await?;
    Ok(())
}

struct CoordinationFreeFactory(bool);
impl sdk::Factory for CoordinationFreeFactory {
    /// Every field described (fixture).
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            {
                sdk::config::PublishedDetails {
                    fields: sdk::Factory::metadata(self)
                        .configuration
                        .fields
                        .into_keys()
                        .map(|name| {
                            let details = sdk::config::PublishedFieldDetails {
                                description: format!("Fixture field {name}."),
                                ..Default::default()
                            };
                            (name, details)
                        })
                        .collect(),
                }
            },
        )
    }
    fn describe(
        &self,
        _request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        Ok(drasi_plugin_sdk::contracts::ComponentDescription::undeclared())
    }
    /// The flag declares coordination without a progress mode: a
    /// contradiction refused when the plugin is defined.
    fn metadata(&self) -> sdk::FactoryMetadata {
        let mut metadata = metadata();
        metadata.capabilities.services.bootstrap_coordination = self.0;
        metadata
    }
    fn create(
        &self,
        request: &CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        Ok(sdk::Component::Source(Box::new(CoordinationFreeSource(
            ComponentDescriptor::try_new(request.id.clone(), metadata().ports)?,
        )))
        .into())
    }
}

struct CoordinationFreeSource(ComponentDescriptor);
#[async_trait]
impl sdk::PluginComponent for CoordinationFreeSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(json!({}))
    }
    drasi_plugin_sdk::passive_lifecycle!();
}
#[async_trait]
impl sdk::PluginSource for CoordinationFreeSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(None)
    }
}
fn coordination_free_definition(supported: bool) -> anyhow::Result<sdk::PluginDefinition> {
    sdk::PluginDefinition::new(
        "fixture/uncoordinated-source",
        "1",
        vec![Arc::new(CoordinationFreeFactory(supported))],
        vec![GraphChangeCodec::schema()],
    )
}
fn coordination_free_export() -> &'static sdk::__host::ExportedPlugin {
    static EXPORT: OnceLock<sdk::__host::ExportedPlugin> = OnceLock::new();
    EXPORT.get_or_init(|| {
        sdk::__host::ExportedPlugin::new(coordination_free_definition(false).unwrap()).unwrap()
    })
}
unsafe extern "C" fn coordination_free_metadata(out: *mut *const abi::Metadata) -> abi::Status {
    drasi_plugin_sdk::__host::transport::status_boundary(|| unsafe {
        drasi_plugin_sdk::__host::transport::write_out(out, coordination_free_export().metadata())
    })
}
unsafe extern "C" fn coordination_free_entry(out: *mut abi::PluginHandle) -> abi::Status {
    transport::status_boundary(|| unsafe { coordination_free_export().entry(out) })
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_coordination_absent_and_opted_out_factories_preserve_uncoordinated_sources(
) -> anyhow::Result<()> {
    for present in [false, true] {
        let plugin = if present {
            PluginLibrary::from_definition(coordination_free_definition(false)?)?
        } else {
            unsafe {
                PluginLibrary::from_entry_points(
                    coordination_free_metadata,
                    coordination_free_entry,
                    crate::plugins::tests::foreign_entry_points(),
                )?
            }
        };
        let mut registry = crate::PluginRegistry::new();
        registry.register_plugin(plugin.clone())?;
        let factory = &plugin.factories()[0];
        assert!(!factory.supports_source_bootstrap());
        assert!(!factory
            .descriptor()
            .dependencies
            .contains_key("source_bootstrap"));
        assert!(factory
            .create_source_bootstrap(
                ComponentId::try_new("1c154521-8577-54dc-863e-d6d044881ba2")?,
                json!({}),
                scope(0),
                PluginSourceBootstrapProgress::Single(owner("query")),
                None
            )
            .is_err());
        let mut spec = factory.specification(
            ComponentId::try_new("1c154521-8577-54dc-863e-d6d044881ba2")?,
            json!({}),
        )?;
        spec.dependencies.insert(
            "source_bootstrap".into(),
            vec![ResourceId::try_new("coordinator")?],
        );
        assert!(factory.validate(&spec).is_err());
        let mut live = factory.create_component(
            ComponentId::try_new("1c154521-8577-54dc-863e-d6d044881ba2")?,
            json!({}),
        )?;
        live.initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        live.start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        assert!(live.next().await?.is_none());
        live.stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
    }
    // Merely advertising the extension cannot grant coordination without its
    // required source progress service.
    assert!(coordination_free_definition(true).is_err());
    Ok(())
}
