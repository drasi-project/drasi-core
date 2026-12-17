// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::plugins::*;
use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_plugin_sdk::{self as sdk, Credentials};
use futures::poll;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

// The fixture is also built as a separate library, which exports its items.
#[allow(unreachable_pub)]
#[path = "../../../../tests/fixtures/activation_credentials_fixture.rs"]
pub(crate) mod fixture;

struct Fixture {
    plugin: Arc<PluginLibrary>,
    probe: extern "C" fn(u32) -> u64,
    reset: extern "C" fn(),
    /// The statically linked copy, whose `fixture::SERVICE` tests can drive.
    linked: bool,
}

fn fixtures() -> anyhow::Result<Vec<Fixture>> {
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let target = match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => workspace.join(path),
        None => workspace.join("target"),
    };
    let directory = std::env::var_os("DRASI_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("debug/plugins"));
    let path = directory.join("examples").join(format!(
        "{}activation_credentials_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX,
    ));
    let plugin = load(&path)?;
    let library = unsafe { libloading::Library::new(&path)? };
    let probe =
        unsafe { *library.get::<extern "C" fn(u32) -> u64>(b"drasi_activation_fixture_probe\0")? };
    let reset = unsafe { *library.get::<extern "C" fn()>(b"drasi_activation_fixture_reset\0")? };
    // The native loader process-pins this same binary.
    drop(library);
    Ok(vec![
        Fixture {
            plugin: PluginLibrary::from_definition(fixture::definition()?)?,
            probe: fixture::drasi_activation_fixture_probe,
            reset: fixture::drasi_activation_fixture_reset,
            linked: true,
        },
        Fixture {
            plugin,
            probe,
            reset,
            linked: false,
        },
    ])
}

#[derive(Clone)]
struct Provider {
    reads: Arc<AtomicUsize>,
    value: Arc<Mutex<Credentials>>,
    failed: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    contexts: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
}

impl Provider {
    fn new() -> Self {
        Self {
            reads: Arc::new(AtomicUsize::new(0)),
            value: Arc::new(Mutex::new(Credentials::UsernamePassword {
                username: "provider-user".into(),
                password: "first-secret".into(),
            })),
            failed: Arc::new(AtomicBool::new(false)),
            pending: Arc::new(AtomicBool::new(false)),
            active: Arc::new(AtomicUsize::new(0)),
            contexts: Arc::new(Mutex::new(Vec::new())),
        }
    }
    async fn resource(&self) -> Arc<IdentityResource> {
        self.resource_with(BTreeMap::new()).await
    }

    /// The provider as a statically linked identity plugin, through the same
    /// provider tables as a loaded one.
    async fn resource_with(&self, context: BTreeMap<String, String>) -> Arc<IdentityResource> {
        let plugin = PluginLibrary::from_definition(
            sdk::PluginDefinition::new_with_providers(
                "controlled-identity",
                "1",
                vec![sdk::ProviderFactory::IdentityProvider(Arc::new(
                    ControlledFactory(self.clone()),
                ))],
            )
            .unwrap(),
        )
        .unwrap();
        Arc::new(
            IdentityResource::new(create_provider(&plugin, json!({})).await.unwrap(), context)
                .unwrap(),
        )
    }
}

/// Create and open the plugin's only provider with `configuration`.
async fn create_provider(
    plugin: &PluginLibrary,
    configuration: Value,
) -> anyhow::Result<Arc<ProviderProxy>> {
    let factory = &plugin.provider_factories()[0];
    factory
        .create(sdk::ProviderCreateRequest {
            implementation: factory.metadata().implementation.clone(),
            configuration_version: factory.metadata().configuration_version,
            configuration,
            scope: sdk::ProviderScope {
                instance: "test".into(),
                graph: None,
                resource: "identity".into(),
            },
        })
        .await
}

struct ControlledFactory(Provider);
impl sdk::IdentityProviderFactory for ControlledFactory {
    fn metadata(&self) -> sdk::ProviderFactoryMetadata {
        sdk::ProviderFactoryMetadata::new(
            ImplementationIdentity::try_new("test.identity-provider/controlled-identity", "1")
                .unwrap(),
            sdk::ResourceRole::IdentityProvider,
            1,
            &sdk::config::Schema::new([]),
        )
    }
    fn create(
        &self,
        _: &sdk::ProviderCreateRequest,
    ) -> anyhow::Result<Arc<dyn sdk::IdentityProvider>> {
        Ok(Arc::new(self.0.clone()))
    }
}
struct Active(Arc<AtomicUsize>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
#[async_trait]
impl sdk::IdentityProvider for Provider {
    async fn get_credentials(
        &self,
        request: &sdk::CredentialRequest,
    ) -> std::result::Result<Credentials, sdk::ProviderError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.contexts
            .lock()
            .unwrap()
            .push(request.properties.clone());
        self.active.fetch_add(1, Ordering::SeqCst);
        let _active = Active(self.active.clone());
        if self.pending.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if self.failed.load(Ordering::SeqCst) {
            return Err(sdk::ProviderError::unavailable(
                "must-not-leak-first-secret",
            ));
        }
        Ok(self.value.lock().unwrap().clone())
    }
}

fn id() -> ComponentId {
    ComponentId::try_new("6fd5211d-e0d8-537e-b2af-984dddc5e491").unwrap()
}

async fn refresh_and_failure_matrix() -> anyhow::Result<()> {
    for fixture in fixtures()? {
        (fixture.reset)();
        let factory = &fixture.plugin.factories()[0];
        let provider = Provider::new();
        let configuration = fixture::configuration();
        let mut proxy = factory.create_component_with_services(
            id(),
            configuration.clone(),
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        proxy
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        assert_eq!(provider.reads.load(Ordering::SeqCst), 0);
        assert_eq!((fixture.probe)(fixture::CONSTRUCTED), 1);
        assert_eq!(proxy.configuration()?, configuration);
        proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        assert_eq!((fixture.probe)(fixture::LAST_SECRET), 1);
        assert_eq!((fixture.probe)(fixture::LAST_KIND), 1);
        proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        *provider.value.lock().unwrap() = Credentials::Token {
            username: "provider-user".into(),
            token: "second-secret".into(),
            expires_at_ms: None,
        };
        proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        assert_eq!((fixture.probe)(fixture::LAST_SECRET), 2);
        assert_eq!((fixture.probe)(fixture::LAST_KIND), 2);
        proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert_eq!(provider.reads.load(Ordering::SeqCst), 2);
        assert_eq!((fixture.probe)(fixture::CONSTRUCTED), 1);
        assert_eq!(proxy.configuration()?, configuration);
        assert!(provider
            .contexts
            .lock()
            .unwrap()
            .iter()
            .all(|context| context
                == &BTreeMap::from([
                    ("hostname".into(), "exact.database.test".into()),
                    ("port".into(), "3307".into()),
                ])));

        provider.failed.store(true, Ordering::SeqCst);
        let error = proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await
            .unwrap_err();
        assert!(!format!("{error:#}").contains("first-secret"));
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 2);
        assert_eq!((fixture.probe)(fixture::LITERAL), 0);
        provider.failed.store(false, Ordering::SeqCst);
        *provider.value.lock().unwrap() = Credentials::Certificate {
            cert_pem: "secret-certificate".into(),
            key_pem: "secret-key".into(),
            username: None,
        };
        let error = proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("certificate"), "{error:#}");
        assert!(!format!("{error:#}").contains("secret-key"));
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 2);
        *provider.value.lock().unwrap() = Credentials::Token {
            username: "provider-user".into(),
            token: "x".repeat(sdk::abi::activation_credentials::MAX_CREDENTIAL_FIELD_BYTES + 1),
            expires_at_ms: None,
        };
        assert!(proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await
            .is_err());
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 2);
        proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;

        let mut literal = configuration.clone();
        literal["user"] = json!("literal-user");
        literal["password"] = json!("literal-password");
        let mut literal_proxy = factory.create_component(id(), literal.clone())?;
        literal_proxy
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        literal_proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        literal_proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        literal_proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        literal_proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert_eq!((fixture.probe)(fixture::LITERAL), 2);
        assert_eq!(literal_proxy.configuration()?, literal);
        assert!(factory
            .create_component(id(), configuration.clone())
            .is_err());
        let mut missing_auth = configuration;
        missing_auth.as_object_mut().unwrap().remove("user");
        missing_auth.as_object_mut().unwrap().remove("password");
        assert!(factory
            .create_component_with_services(
                id(),
                missing_auth,
                None,
                crate::plugins::PluginServices {
                    identity: Some(Provider::new().resource().await),
                    ..Default::default()
                },
                Vec::new()
            )
            .is_ok());
    }
    Ok(())
}

async fn cancellation_matrix() -> anyhow::Result<()> {
    for fixture in fixtures()? {
        (fixture.reset)();
        let factory = &fixture.plugin.factories()[0];
        let provider = Provider::new();
        provider.pending.store(true, Ordering::SeqCst);
        let mut old = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        old.initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        let start_context = drasi_lib::test_support::lifecycle_contexts::start();
        let mut start = Box::pin(old.start(&start_context));
        assert!(poll!(start.as_mut()).is_pending());
        assert_eq!(provider.active.load(Ordering::SeqCst), 1);
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 0);
        drop(start);
        assert_eq!(provider.active.load(Ordering::SeqCst), 0);
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(10),
            old.start(&drasi_lib::test_support::lifecycle_contexts::start())
        )
        .await
        .is_err());
        assert_eq!(provider.active.load(Ordering::SeqCst), 0);
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 0);
        old.stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        drop(old);
        provider.pending.store(false, Ordering::SeqCst);
        *provider.value.lock().unwrap() = Credentials::Token {
            username: "provider-user".into(),
            token: "second-secret".into(),
            expires_at_ms: None,
        };
        let mut replacement = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        replacement
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        replacement
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 1);
        assert_eq!((fixture.probe)(fixture::LAST_SECRET), 2);
        replacement
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;

        let mut configuration = fixture::configuration();
        configuration["mode"] = json!("pending");
        let mut pending = factory.create_component_with_services(
            id(),
            configuration,
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        pending
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        let inner = pending.inner.clone();
        let start_context = drasi_lib::test_support::lifecycle_contexts::start();
        let mut start = Box::pin(pending.start(&start_context));
        assert!(poll!(start.as_mut()).is_pending());
        assert_eq!((fixture.probe)(fixture::IN_FLIGHT), 1);
        let stop_request = sdk::wire::encode(
            &sdk::wire::LifecycleRequest::new("busy-stop", id().to_string(), 1)
                .with_stop_mode(sdk::lifecycle::StopMode::Drain),
        )?;
        let busy = inner
            .begin(sdk::abi::operation::STOP, &stop_request, None)
            .err()
            .unwrap();
        assert!(format!("{busy:#}").contains("already active"));
        drop(start);
        assert_eq!((fixture.probe)(fixture::IN_FLIGHT), 0);
        pending
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert_eq!((fixture.probe)(fixture::COMPLETED), 1);
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(10),
            pending.start(&drasi_lib::test_support::lifecycle_contexts::start())
        )
        .await
        .is_err());
        assert_eq!((fixture.probe)(fixture::IN_FLIGHT), 0);
        pending
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        let mut replacement = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        replacement
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        replacement
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        replacement
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert_eq!((fixture.probe)(fixture::COMPLETED), 2);

        let mut configuration = fixture::configuration();
        configuration["mode"] = json!("failure");
        let mut failed = factory.create_component_with_services(
            id(),
            configuration,
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        failed
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        let error = failed
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await
            .unwrap_err();
        assert!(!format!("{error:#}").contains("second-secret"));
        failed
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        let mut configuration = fixture::configuration();
        configuration["mode"] = json!("panic");
        let mut panicked = factory.create_component_with_services(
            id(),
            configuration,
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        panicked
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        assert!(format!(
            "{:#}",
            panicked
                .start(&drasi_lib::test_support::lifecycle_contexts::start())
                .await
                .unwrap_err()
        )
        .contains("panicked"));
        assert_eq!((fixture.probe)(fixture::IN_FLIGHT), 0);
        panicked
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert!(
            panicked
                .start(&drasi_lib::test_support::lifecycle_contexts::start())
                .await
                .is_err(),
            "a panic must quarantine the original instance"
        );

        let mut malformed = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        malformed
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        let before = (fixture.probe)(fixture::AUTHENTICATED);
        for payload in [
            vec![0; sdk::abi::activation_credentials::MAX_CREDENTIAL_PAYLOAD_BYTES + 1],
            sdk::wire::encode(&json!({"kind":"certificate","secret":"do-not-leak-certificate"}))?,
            sdk::wire::encode(&json!({"kind":"token","username":"provider-user","token":false}))?,
            Vec::new(),
        ] {
            let error = malformed
                .inner
                .unit(sdk::abi::operation::START, &payload)
                .await
                .unwrap_err();
            assert!(!format!("{error:#}").contains("do-not-leak-certificate"));
            assert_eq!((fixture.probe)(fixture::AUTHENTICATED), before);
        }
        malformed
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        malformed
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
    }
    Ok(())
}

/// An erasing dispose of a credential-bound component receives freshly
/// resolved credentials even when the object never started (as after a
/// process restart); a preserving dispose and an unbound component receive
/// none.
async fn erase_without_start_matrix() -> anyhow::Result<()> {
    for fixture in fixtures()? {
        (fixture.reset)();
        let factory = &fixture.plugin.factories()[0];
        let provider = Provider::new();
        let mut never_started = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        never_started
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        never_started
            .dispose(&drasi_lib::test_support::lifecycle_contexts::erase())
            .await?;
        assert_eq!((fixture.probe)(fixture::ERASED), 1);
        // The pushed credentials and one on-demand request during the erase.
        assert_eq!((fixture.probe)(fixture::ERASE_ON_DEMAND), 1);
        assert_eq!(provider.reads.load(Ordering::SeqCst), 2);
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 0);

        let mut preserved = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        preserved
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        preserved
            .dispose(&drasi_lib::test_support::lifecycle_contexts::dispose())
            .await?;
        assert_eq!(
            provider.reads.load(Ordering::SeqCst),
            2,
            "preserve resolves nothing"
        );

        let mut literal = fixture::configuration();
        literal["user"] = json!("literal-user");
        let mut unbound = factory.create_component(id(), literal)?;
        unbound
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        unbound
            .dispose(&drasi_lib::test_support::lifecycle_contexts::erase())
            .await?;
        assert_eq!((fixture.probe)(fixture::ERASED), 1);
        assert_eq!((fixture.probe)(fixture::UNEXPECTED_DISPOSE_CREDENTIALS), 0);

        provider.failed.store(true, Ordering::SeqCst);
        let mut failing = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(provider.resource().await),
                ..Default::default()
            },
            Vec::new(),
        )?;
        failing
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        let error = failing
            .dispose(&drasi_lib::test_support::lifecycle_contexts::erase())
            .await
            .unwrap_err();
        assert!(!format!("{error:#}").contains("first-secret"));
        provider.failed.store(false, Ordering::SeqCst);
        failing
            .dispose(&drasi_lib::test_support::lifecycle_contexts::erase())
            .await?;
        assert_eq!(
            (fixture.probe)(fixture::ERASED),
            2,
            "a failed resolution is retried"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[serial_test::serial(activation_credentials)]
async fn activation_credentials_current_thread() -> anyhow::Result<()> {
    refresh_and_failure_matrix().await?;
    cancellation_matrix().await?;
    recipe_identity_matrix().await?;
    on_demand_matrix().await?;
    erase_without_start_matrix().await?;
    graph_binding_matrix().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(activation_credentials)]
async fn activation_credentials_multi_thread() -> anyhow::Result<()> {
    refresh_and_failure_matrix().await?;
    cancellation_matrix().await?;
    recipe_identity_matrix().await?;
    on_demand_matrix().await?;
    erase_without_start_matrix().await?;
    graph_binding_matrix().await
}

struct PendingSource(ComponentDescriptor);
#[async_trait]
impl Component for PendingSource {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Source for PendingSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

async fn graph_binding_matrix() -> anyhow::Result<()> {
    for fixture in fixtures()? {
        for wrong_type in [false, true] {
            let factory = &fixture.plugin.factories()[0];
            let provider = Provider::new();
            let resource_id = ResourceId::try_new("identity")?;
            let mut configuration = fixture::configuration();
            configuration.as_object_mut().unwrap().remove("password");
            let mut specification = factory.specification(id(), configuration)?;
            specification
                .dependencies
                .insert("identity".into(), vec![resource_id.clone()]);
            let resource = if wrong_type {
                ResourceHandle::new(
                    ResourcePurpose::Identity,
                    Arc::new(String::from("not a provider")),
                )
            } else {
                provider.resource().await.resource()
            };
            let source_id = ComponentId::try_new("7cbaa829-f2f9-5db0-9662-76334affaae0")?;
            let out = PortId::try_new("out")?;
            let graph = Graph::builder("activation-identity-graph")
                .declare_resource(ResourceSpecification {
                    id: resource_id.clone(),
                    purpose: ResourcePurpose::Identity,
                    ownership: ResourceOwnership::Borrowed,
                    binding: "identity".into(),
                })?
                .provide_resource(resource_id, resource)?
                .source(
                    ComponentName::try_new("input")?,
                    Box::new(PendingSource(ComponentDescriptor::try_new(
                        source_id.clone(),
                        vec![PortDescriptor::new(
                            out.clone(),
                            PortDirection::Output,
                            GraphChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?)),
                )
                .component(
                    ComponentName::try_new("credential-source")?,
                    specification,
                    factory.clone(),
                )
                .bind_stream(
                    Endpoint::new(source_id.clone(), out.clone()),
                    StreamId::try_new("input/out")?,
                )
                .connect(
                    EdgeDefinition::new(
                        Endpoint::new(source_id, out),
                        Endpoint::new(id(), PortId::try_new("in")?),
                    ),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                )
                .build();
            assert_eq!(provider.reads.load(Ordering::SeqCst), 0);
            if wrong_type {
                assert!(graph.is_err());
                continue;
            }
            let mut graph = graph?;
            let run = graph.start()?;
            let control = run.control();
            let (result, started) =
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    tokio::join!(run, async {
                        let started = control.startup_report().await;
                        control.cancel();
                        started
                    })
                })
                .await?;
            assert_eq!(started?.summary, OperationSummary::Completed);
            assert!(matches!(result, Ok(()) | Err(GraphError::Cancelled)));
            assert_eq!(provider.reads.load(Ordering::SeqCst), 1);
            graph.shutdown().await?;
        }
    }
    Ok(())
}

fn entry(recipe: Value) -> drasi_lib::graph::ResourceEntry {
    serde_json::from_value(recipe).expect("resource entry")
}

fn topology(
    specification: &ResourceSpecification,
    recipe: drasi_lib::graph::ResourceEntry,
    dependencies: BTreeMap<ResourceId, ResourcePurpose>,
) -> DesiredTopology {
    let mut topology = drasi_lib::management::DesiredInstance::default().topology;
    topology.resources.push(specification.clone());
    topology
        .resource_configurations
        .insert(specification.id.clone(), recipe);
    if !dependencies.is_empty() {
        topology
            .resource_dependencies
            .insert(specification.id.clone(), dependencies);
    }
    topology
}

/// `identity` recipes: a graph-owned provider whose configuration references
/// a secret-store resource, a host instance with a pinned context, and the
/// refused declarations.
async fn recipe_identity_matrix() -> anyhow::Result<()> {
    use crate::{
        management::{HostManagementResources, ProviderSelector},
        PluginRegistry,
    };
    use drasi_identity_provider_test_fixture::TEST_KIND;
    use drasi_lib::management::ManagementResourceResolver;
    use drasi_secret_store_file::FILE_KIND;
    let directory = tempfile::tempdir()?;
    let secrets_path = directory.path().join("secrets.json");
    std::fs::write(&secrets_path, r#"{"database-user":"provider-user"}"#)?;
    let mut registry = PluginRegistry::new();
    registry.register_plugin(PluginLibrary::from_definition(
        drasi_identity_provider_test_fixture::plugin()?,
    )?)?;
    registry.register_plugin(PluginLibrary::from_definition(
        drasi_secret_store_file::plugin()?,
    )?)?;
    let resolver = HostManagementResources::new(
        &registry,
        std::sync::Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_provider_instance(
        "secrets",
        ProviderSelector::new(FILE_KIND, 1)
            .with_literal("path", secrets_path.to_string_lossy().as_ref()),
    )
    .await?
    .with_provider_instance(
        "test-identity",
        ProviderSelector::new(TEST_KIND, 1).with_reference(
            "username",
            "secrets",
            "secret:database-user",
            true,
        ),
    )
    .await?;
    let store = ResourceSpecification {
        id: ResourceId::try_new("store")?,
        purpose: ResourcePurpose::SecretStore,
        ownership: ResourceOwnership::Graph,
        binding: "store".into(),
    };
    let specification = ResourceSpecification {
        id: ResourceId::try_new("database-identity")?,
        purpose: ResourcePurpose::Identity,
        ownership: ResourceOwnership::Graph,
        binding: "database-identity".into(),
    };
    let recipe = entry(json!({"kind":"identityProvider","provider":{
        "kind":TEST_KIND,"configurationVersion":1,
        "configuration":{"username":{"Reference":{
            "resource":"store","key":"secret:database-user","secret":true}}}
    }}));
    let persisted = serde_json::to_string(&recipe)?;
    let empty = drasi_lib::management::DesiredInstance::default().topology;
    resolver.validate_transition(
        &empty,
        &topology(
            &specification,
            recipe.clone(),
            BTreeMap::from([(store.id.clone(), ResourcePurpose::SecretStore)]),
        ),
    )?;
    for fixture in fixtures()? {
        (fixture.reset)();
        let factory = &fixture.plugin.factories()[0];
        let store_handle = resolver
            .resolve(
                "instance",
                "graph",
                &store,
                &entry(json!({"kind":"secretStore","provider":"secrets"})),
            )
            .await?;
        assert!(!store_handle.has_cleanup(), "the host owns its instances");
        let handle = resolver
            .resolve_with_dependencies(
                "instance",
                "graph",
                &specification,
                &recipe,
                &BTreeMap::from([(store.id.clone(), store_handle)]),
            )
            .await?;
        assert!(
            handle.has_cleanup(),
            "a graph-owned provider closes with it"
        );
        let mut proxy = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(handle.get::<IdentityResource>()?),
                ..Default::default()
            },
            Vec::new(),
        )?;
        proxy
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 1);
        // The fixture's password is test-pass: neither fixture secret.
        assert_eq!((fixture.probe)(fixture::LAST_SECRET), 3);
        assert_eq!(serde_json::to_string(&recipe)?, persisted);

        let instance = resolver
            .resolve(
                "instance",
                "graph",
                &specification,
                &entry(json!({"kind":"identityProvider","provider":"test-identity","context":{"scope":"pinned"}})),
            )
            .await?;
        assert!(!instance.has_cleanup());
        assert_eq!(
            instance.get::<IdentityResource>()?.context()["scope"],
            "pinned"
        );
        let mut proxy = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(instance.get::<IdentityResource>()?),
                ..Default::default()
            },
            Vec::new(),
        )?;
        proxy
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert_eq!((fixture.probe)(fixture::AUTHENTICATED), 2);

        let requirement = &factory.descriptor().dependencies["identity"];
        assert_eq!(requirement.purpose, ResourcePurpose::Identity);
        assert_eq!(requirement.minimum, 0);
        assert_eq!(requirement.maximum, Some(1));
        assert_eq!(
            requirement.concrete_type,
            Some(std::any::TypeId::of::<IdentityResource>())
        );
        let mut component = factory.specification(id(), fixture::configuration())?;
        component
            .dependencies
            .insert("identity".into(), vec![specification.id.clone()]);
        factory.validate(&component)?;
        component
            .dependencies
            .get_mut("identity")
            .unwrap()
            .push(specification.id.clone());
        assert!(factory.validate(&component).is_err());
        component.dependencies.clear();
        component
            .dependencies
            .insert("unknown".into(), vec![specification.id.clone()]);
        assert!(factory.validate(&component).is_err());
    }

    let selector = |kind: &str, version: u32| json!({"kind":"identityProvider","provider":{"kind":kind,"configurationVersion":version}});
    let mut wrong_role = specification.clone();
    wrong_role.purpose = ResourcePurpose::Checkpoint;
    let mut borrowed = specification.clone();
    borrowed.ownership = ResourceOwnership::Borrowed;
    let mut oversized = serde_json::Map::new();
    for index in 0..=sdk::__host::identity::MAX_PROPERTIES {
        oversized.insert(format!("key{index}"), json!("value"));
    }
    for (declaration, recipe) in [
        (&wrong_role, selector(TEST_KIND, 1)),
        (&borrowed, selector(TEST_KIND, 1)),
        (
            &specification,
            selector("drasi.identity-provider/test-unknown", 1),
        ),
        (&specification, selector(TEST_KIND, 2)),
        (&specification, selector(FILE_KIND, 1)),
        (
            &specification,
            json!({"kind":"identityProvider","provider":"missing"}),
        ),
        (
            &specification,
            json!({"kind":"identityProvider","provider":"secrets"}),
        ),
        (
            &specification,
            json!({"kind":"identityProvider","provider":"test-identity","context":oversized}),
        ),
        (
            &specification,
            json!({"kind":"retiredIdentity","provider":{"kind":TEST_KIND,
                "config_version":"1","config":{}}}),
        ),
    ] {
        // A structurally invalid entry is refused when it is read.
        let refused = serde_json::from_value(recipe.clone()).map_or(true, |parsed| {
            resolver
                .validate_transition(&empty, &topology(declaration, parsed, BTreeMap::new()))
                .is_err()
        });
        assert!(refused, "{recipe}");
    }
    let selector: ProviderSelector = serde_json::from_value(json!({
        "kind":TEST_KIND,"configurationVersion":1,
        "configuration":{"username":{"Literal":"must-not-print"}}
    }))?;
    assert!(!format!("{selector:?}").contains("must-not-print"));
    Ok(())
}

/// On-demand credentials: refused outside an activation, requested with the
/// component's context (overridden by the resource's fixed context) during
/// START and an erasing DISPOSE, refreshed on every request, bounded and
/// limited in flight.
async fn on_demand_matrix() -> anyhow::Result<()> {
    use futures::FutureExt as _;
    let identity = PluginLibrary::from_definition(drasi_identity_provider_test_fixture::plugin()?)?;
    for fixture in fixtures()? {
        (fixture.reset)();
        let factory = &fixture.plugin.factories()[0];
        let echo = create_provider(
            &identity,
            json!({"credentials":"token","echoProperties":true,"username":"provider-user"}),
        )
        .await?;
        let mut configuration = fixture::configuration();
        configuration["mode"] = json!("on-demand");
        let mut proxy = factory.create_component_with_services(
            id(),
            configuration.clone(),
            None,
            crate::plugins::PluginServices {
                identity: Some(Arc::new(IdentityResource::new(
                    echo.clone(),
                    BTreeMap::new(),
                )?)),
                ..Default::default()
            },
            Vec::new(),
        )?;
        let service = fixture
            .linked
            .then(|| fixture::SERVICE.lock().unwrap().clone())
            .flatten();
        assert_eq!(service.is_some(), fixture.linked);
        proxy
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        assert_eq!((fixture.probe)(fixture::ON_DEMAND_CLOSED), 1);
        proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        assert_eq!((fixture.probe)(fixture::ON_DEMAND), 2);
        // Call 1 is the pushed activation credential.
        assert_eq!((fixture.probe)(fixture::LAST_ON_DEMAND_CALL), 3);
        assert_eq!((fixture.probe)(fixture::PINNED_SCOPE), 0);
        let mut calls = 3;
        if let Some(service) = &service {
            service
                .request(sdk::CredentialRequest::new().with("scope", "read"))
                .await?;
            calls += 1;
        }
        proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        if let Some(service) = &service {
            let error = service
                .request(sdk::CredentialRequest::new())
                .await
                .unwrap_err();
            assert_eq!(error.kind, sdk::CredentialErrorKind::Closed);
        }
        proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        assert_eq!((fixture.probe)(fixture::ON_DEMAND), 4);
        assert_eq!(
            (fixture.probe)(fixture::LAST_ON_DEMAND_CALL),
            calls + 3,
            "each activation and request refreshes the credentials"
        );
        proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;

        let mut pinned = factory.create_component_with_services(
            id(),
            configuration.clone(),
            None,
            crate::plugins::PluginServices {
                identity: Some(Arc::new(IdentityResource::new(
                    echo.clone(),
                    BTreeMap::from([("scope".into(), "pinned".into())]),
                )?)),
                ..Default::default()
            },
            Vec::new(),
        )?;
        let service = fixture
            .linked
            .then(|| fixture::SERVICE.lock().unwrap().clone())
            .flatten();
        pinned
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        pinned
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        assert_eq!((fixture.probe)(fixture::PINNED_SCOPE), 1);
        if let Some(service) = &service {
            // The fixed context adds a key, so a full request is oversized.
            let mut full = sdk::CredentialRequest::new();
            for index in 0..sdk::__host::identity::MAX_PROPERTIES {
                full = full.with(format!("key{index}"), "value");
            }
            let error = service.request(full).await.unwrap_err();
            assert_eq!(error.kind, sdk::CredentialErrorKind::Invalid);
        }
        pinned
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;

        if fixture.linked {
            let controlled = Provider::new();
            let mut busy = factory.create_component_with_services(
                id(),
                fixture::configuration(),
                None,
                crate::plugins::PluginServices {
                    identity: Some(controlled.resource().await),
                    ..Default::default()
                },
                Vec::new(),
            )?;
            let service = fixture::SERVICE
                .lock()
                .unwrap()
                .clone()
                .expect("bound credential service");
            busy.initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
                .await?;
            busy.start(&drasi_lib::test_support::lifecycle_contexts::start())
                .await?;
            controlled.pending.store(true, Ordering::SeqCst);
            let mut pending: Vec<_> = (0..MAX_CREDENTIAL_REQUESTS)
                .map(|_| service.request(sdk::CredentialRequest::new()).boxed())
                .collect();
            for request in &mut pending {
                assert!(poll!(request.as_mut()).is_pending());
            }
            let error = service
                .request(sdk::CredentialRequest::new())
                .await
                .unwrap_err();
            assert_eq!(error.kind, sdk::CredentialErrorKind::Busy);
            drop(pending);
            controlled.pending.store(false, Ordering::SeqCst);
            busy.stop(&drasi_lib::test_support::lifecycle_contexts::stop())
                .await?;
        }

        // A component without certificate support refuses a certificate.
        let certificate = create_provider(
            &identity,
            json!({"credentials":"certificate","username":"provider-user"}),
        )
        .await?;
        let mut refused = factory.create_component_with_services(
            id(),
            fixture::configuration(),
            None,
            crate::plugins::PluginServices {
                identity: Some(Arc::new(IdentityResource::new(
                    certificate,
                    BTreeMap::new(),
                )?)),
                ..Default::default()
            },
            Vec::new(),
        )?;
        refused
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        let error = refused
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("certificate credentials are not supported"));
        assert!(!format!("{error:#}").contains("PRIVATE KEY"));
        refused
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
    }
    Ok(())
}

const DECLARING: &str = "test.source/identity-declaring";

/// A plugin source whose declaration reads the identity provider bound to
/// it, as the GitHub source and the stored-procedure reactions do: it
/// requires one, and refuses to be declared without it.
struct IdentityDeclaringFactory(Arc<AtomicUsize>);

impl sdk::Factory for IdentityDeclaringFactory {
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: sdk::contracts::ImplementationIdentity::try_new(DECLARING, "1")
                .unwrap(),
            role: sdk::contracts::ComponentRole::Source,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema::default(),
            ports: vec![PortDescriptor::new(
                PortId::output(),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: None,
            capabilities: sdk::Capabilities {
                services: sdk::HostServices {
                    credentials: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            kind_capabilities: sdk::contracts::KindCapabilities::new().with_may_require(
                sdk::contracts::Claim::component(sdk::contracts::Capability::Identity),
            ),
            fingerprint_version: 1,
        }
    }
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as sdk::Factory>::metadata(self).configuration,
            sdk::config::PublishedDetails::default(),
        )
    }
    fn declare(
        &self,
        request: &sdk::wire::DeclareRequest,
    ) -> anyhow::Result<sdk::contracts::InstanceDeclaration> {
        anyhow::ensure!(
            request.bound("identity"),
            "the source needs an identity provider bound to it"
        );
        Ok(sdk::contracts::InstanceDeclaration::undeclared().requiring(
            sdk::contracts::Claim::component(sdk::contracts::Capability::Identity),
        ))
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        anyhow::ensure!(
            services.credentials.is_some(),
            "on-demand credentials are bound"
        );
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(sdk::Component::Source(Box::new(DeclaringSource(
            <Self as sdk::Factory>::metadata(self).descriptor(request.id.clone())?,
        )))
        .into())
    }
}

struct DeclaringSource(ComponentDescriptor);

#[async_trait]
impl sdk::PluginComponent for DeclaringSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    fn configuration(&self) -> anyhow::Result<Value> {
        Ok(json!({}))
    }
    drasi_plugin_sdk::passive_lifecycle!();
}

#[async_trait]
impl sdk::PluginSource for DeclaringSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

/// A component is constructed with a declaration that sees every slot bound
/// to it, as its declaration at definition time does: a source whose
/// `declare` requires its bound identity provider constructs and starts in a
/// graph, and outside one.
#[tokio::test]
async fn construction_declares_with_every_bound_slot() -> anyhow::Result<()> {
    let created = Arc::new(AtomicUsize::new(0));
    let plugin = PluginLibrary::from_definition(sdk::PluginDefinition::new(
        DECLARING,
        "1",
        vec![Arc::new(IdentityDeclaringFactory(created.clone()))],
        vec![GraphChangeCodec::schema()],
    )?)?;
    let factory = &plugin.factories()[0];
    let provider = Provider::new();
    let resource_id = ResourceId::try_new("identity")?;
    let mut specification = factory.specification(id(), json!({}))?;
    specification
        .dependencies
        .insert("identity".into(), vec![resource_id.clone()]);
    let mut graph = Graph::builder("identity-declaration-graph")
        .declare_resource(ResourceSpecification {
            id: resource_id.clone(),
            purpose: ResourcePurpose::Identity,
            ownership: ResourceOwnership::Borrowed,
            binding: "identity".into(),
        })?
        .provide_resource(resource_id, provider.resource().await.resource())?
        .component(
            ComponentName::try_new("declaring-source")?,
            specification,
            factory.clone(),
        )
        .bind_stream(
            Endpoint::new(id(), PortId::output()),
            StreamId::try_new("declaring-source/out")?,
        )
        .build()?;
    let run = graph.start()?;
    let control = run.control();
    let (result, started) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(run, async {
            let started = control.startup_report().await;
            control.cancel();
            started
        })
    })
    .await?;
    let started = started?;
    assert_eq!(started.summary, OperationSummary::Completed, "{started:#?}");
    assert!(matches!(result, Ok(()) | Err(GraphError::Cancelled)));
    assert_eq!(created.load(Ordering::SeqCst), 1);
    graph.shutdown().await?;
    // Outside a graph, the identity bound to the construction is declared too.
    let component = factory.create_component_with_services(
        id(),
        json!({}),
        None,
        crate::plugins::PluginServices {
            identity: Some(provider.resource().await),
            ..Default::default()
        },
        Vec::new(),
    )?;
    drop(component);
    assert_eq!(created.load(Ordering::SeqCst), 2);
    Ok(())
}
