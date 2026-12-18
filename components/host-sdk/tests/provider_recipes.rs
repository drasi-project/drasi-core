// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider plugins through the Host: loading and listing (static and
//! dynamic), `secretStore` and `indexes` recipes, host instances, what each
//! binding of a provider provides, and the failure rules. Identity recipes
//! and credentials are covered by the identity tests of the plugins module.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::graph::{IndexBundle, StateStore, StorageDurability};
use drasi_host_sdk::{
    management::{HostConfigurationResolver, HostManagementResources, ProviderSelector},
    plugins::{self, PluginLibrary, ResourceRole},
    PluginRegistry, Role,
};
use drasi_identity_provider_test_fixture::TEST_KIND;
use drasi_lib::{
    graph::*,
    management::{DesiredInstance, ManagementResourceResolver},
};
use drasi_plugin_sdk as sdk;
use drasi_secret_store_file::FILE_KIND;
use drasi_state_store_rocksdb::provider::ROCKSDB_KIND;
use serde_json::{json, Value};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace")
        .to_owned()
}

/// A staged dynamic library; see `make build-test-plugins`.
fn load(package: &str) -> Result<Arc<PluginLibrary>> {
    let target = match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => workspace().join(path),
        None => workspace().join("target"),
    };
    let path = std::env::var_os("DRASI_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("debug/plugins"))
        .join(format!(
            "{}{}{}",
            std::env::consts::DLL_PREFIX,
            package.replace('-', "_"),
            std::env::consts::DLL_SUFFIX
        ));
    anyhow::ensure!(
        path.is_file(),
        "missing plugin at {}; run make build-test-plugins",
        path.display()
    );
    plugins::load(&path).with_context(|| format!("load {}", path.display()))
}

/// The file secret store and test identity provider, linked or loaded.
fn provider_plugins(dynamic: bool) -> Result<Vec<Arc<PluginLibrary>>> {
    Ok(if dynamic {
        vec![
            load("drasi-secret-store-file")?,
            load("drasi-identity-provider-test-fixture")?,
        ]
    } else {
        vec![
            PluginLibrary::from_definition(drasi_secret_store_file::plugin()?)?,
            PluginLibrary::from_definition(drasi_identity_provider_test_fixture::plugin()?)?,
        ]
    })
}

fn registry(dynamic: bool) -> Result<PluginRegistry> {
    let mut registry = PluginRegistry::new();
    for plugin in provider_plugins(dynamic)? {
        registry.register_plugin(plugin)?;
    }
    registry.register_plugin(PluginLibrary::from_definition(
        drasi_state_store_rocksdb::provider::plugin()?,
    )?)?;
    Ok(registry)
}

fn middleware() -> Arc<drasi_core::middleware::MiddlewareTypeRegistry> {
    Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new())
}

fn secrets_file(directory: &Path, name: &str, secrets: Value) -> Result<String> {
    let path = directory.join(name);
    std::fs::write(&path, serde_json::to_vec(&secrets)?)?;
    Ok(path.to_string_lossy().into_owned())
}

fn file_store(path: &str) -> ProviderSelector {
    ProviderSelector::new(FILE_KIND, 1).with_literal("path", path)
}

fn specification(id: &str, purpose: ResourcePurpose) -> ResourceSpecification {
    ResourceSpecification {
        id: ResourceId::try_new(id).expect("valid fixture"),
        purpose,
        ownership: ResourceOwnership::Graph,
        binding: id.into(),
    }
}

fn entry(recipe: &Value) -> ResourceEntry {
    serde_json::from_value(recipe.clone()).expect("resource entry")
}

fn topology(
    specification: &ResourceSpecification,
    recipe: Value,
    dependencies: BTreeMap<ResourceId, ResourcePurpose>,
) -> DesiredTopology {
    let mut topology = DesiredInstance::default().topology;
    topology.resources.push(specification.clone());
    topology
        .resource_configurations
        .insert(specification.id.clone(), entry(&recipe));
    if !dependencies.is_empty() {
        topology
            .resource_dependencies
            .insert(specification.id.clone(), dependencies);
    }
    topology
}

fn reference(resource: &str, key: &str) -> ConfigurationValue {
    ConfigurationValue::Reference {
        resource: ResourceId::try_new(resource).expect("valid fixture"),
        key: key.into(),
        secret: true,
    }
}

fn secret_schema(fields: &[&str], value_type: ConfigurationType) -> ConfigurationSchema {
    ConfigurationSchema {
        fields: fields
            .iter()
            .map(|field| {
                (
                    Arc::from(*field),
                    ConfigurationField {
                        value_type,
                        required: true,
                        secret: true,
                        constraint: None,
                    },
                )
            })
            .collect(),
        allow_additional: false,
    }
}

async fn provider_listing_and_uniqueness(dynamic: bool) -> Result<()> {
    let mut registry = PluginRegistry::new();
    let mut kinds = Vec::new();
    for plugin in provider_plugins(dynamic)? {
        kinds.extend(registry.register_plugin(plugin)?);
    }
    kinds.extend(registry.register_plugin(PluginLibrary::from_definition(
        drasi_state_store_rocksdb::provider::plugin()?,
    )?)?);
    let roles: BTreeMap<_, _> = kinds
        .iter()
        .map(|kind| (kind.kind.as_str(), kind.role))
        .collect();
    assert_eq!(roles[FILE_KIND], Role::SecretStore);
    assert_eq!(roles[TEST_KIND], Role::IdentityProvider);
    assert_eq!(roles[ROCKSDB_KIND], Role::StateStore);
    let metadata = registry.provider_metadata();
    assert_eq!(metadata.len(), 3);
    let schema =
        registry.provider_configuration_schema(ResourceRole::SecretStore, FILE_KIND, None)?;
    assert!(schema.to_string().contains("path"));
    assert!(registry
        .provider_configuration_schema(ResourceRole::IdentityProvider, FILE_KIND, None)
        .is_err());
    // Another plugin cannot publish the same provider identity.
    let duplicate = sdk::PluginDefinition::new_with_providers(
        "duplicate-secret-store",
        "1",
        vec![sdk::ProviderFactory::SecretStore(Arc::new(
            drasi_secret_store_file::FileSecretStoreFactory,
        ))],
    )?;
    assert!(registry
        .register_plugin(PluginLibrary::from_definition(duplicate)?)
        .is_err());
    assert_eq!(registry.provider_metadata().len(), 3);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn static_provider_plugins_are_listed_and_unique() -> Result<()> {
    provider_listing_and_uniqueness(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dynamic_provider_plugins_are_listed_and_unique() -> Result<()> {
    provider_listing_and_uniqueness(true).await
}

async fn secret_store_recipes(dynamic: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let first = secrets_file(
        directory.path(),
        "first.json",
        json!({"user":"admin","settings":"{\"pool\":4}"}),
    )?;
    let second = secrets_file(
        directory.path(),
        "second.json",
        json!({"password":"s3cret"}),
    )?;
    std::env::set_var("DRASI_PROVIDER_RECIPES_SECOND", &second);
    let resolver = HostManagementResources::new(&registry(dynamic)?, middleware())?
        .with_provider_instance("first", file_store(&first))
        .await?;
    let empty = DesiredInstance::default().topology;

    // Two named stores, one a host instance and one graph-owned with its
    // path from the environment, both used by one configuration.
    let instance = specification("first-store", ResourcePurpose::SecretStore);
    let owned = specification("second-store", ResourcePurpose::SecretStore);
    let environment = specification("environment", ResourcePurpose::SecretStore);
    let owned_recipe = json!({"kind":"secretStore","provider":{
        "kind":FILE_KIND,"configurationVersion":1,
        "configuration":{"path":{"Reference":{
            "resource":"environment","key":"env:DRASI_PROVIDER_RECIPES_SECOND","secret":false}}}
    }});
    resolver.validate_transition(
        &empty,
        &topology(
            &owned,
            owned_recipe.clone(),
            BTreeMap::from([(environment.id.clone(), ResourcePurpose::SecretStore)]),
        ),
    )?;
    let environment_handle = resolver
        .resolve(
            "instance",
            "graph",
            &environment,
            &ResourceEntry::Configuration {},
        )
        .await?;
    let first_handle = resolver
        .resolve(
            "instance",
            "graph",
            &instance,
            &entry(&json!({"kind":"secretStore","provider":"first"})),
        )
        .await?;
    assert!(!first_handle.has_cleanup());
    let second_handle = resolver
        .resolve_with_dependencies(
            "instance",
            "graph",
            &owned,
            &entry(&owned_recipe),
            &BTreeMap::from([(environment.id.clone(), environment_handle.clone())]),
        )
        .await?;
    assert!(second_handle.has_cleanup());
    let resources = BTreeMap::from([
        (instance.id.clone(), first_handle.clone()),
        (owned.id.clone(), second_handle.clone()),
    ]);
    let schema = secret_schema(&["user", "password"], ConfigurationType::String);
    let values = BTreeMap::from([
        (Arc::from("user"), reference("first-store", "secret:user")),
        (
            Arc::from("password"),
            reference("second-store", "secret:password"),
        ),
    ]);
    schema.validate_values(
        &values,
        &resources
            .iter()
            .map(|(id, handle)| (id.clone(), handle.purpose()))
            .collect(),
        &resources,
    )?;
    let resolved = schema.resolve_values(&values, &resources).await?;
    assert_eq!(resolved["user"], "admin");
    assert_eq!(resolved["password"], "s3cret");
    let json_schema = secret_schema(&["settings"], ConfigurationType::Object);
    let resolved = json_schema
        .resolve_values(
            &BTreeMap::from([(
                Arc::from("settings"),
                reference("first-store", "secret-json:settings"),
            )]),
            &resources,
        )
        .await?;
    assert_eq!(resolved["settings"], json!({"pool":4}));

    // A missing secret is terminal and names the secret, never a value.
    let error = json_schema
        .resolve_values(
            &BTreeMap::from([(
                Arc::from("settings"),
                reference("second-store", "secret-json:absent"),
            )]),
            &resources,
        )
        .await
        .err()
        .context("missing secret")?;
    assert_eq!(error.disposition, FailureDisposition::Terminal);
    let message = format!("{:#}", error.source);
    assert!(
        message.contains("absent") && message.contains("notFound"),
        "{message}"
    );
    assert!(!message.contains("s3cret"));
    // A store resolves only secrets; a reference must name a stored key.
    let resolver_resource = first_handle.get::<ConfigurationResolverResource>()?;
    assert!(resolver_resource.0.validate_reference("env:HOME").is_err());
    assert!(resolver_resource.0.validate_reference("secret:").is_err());

    // The configuration recipe no longer falls back to a host secret store.
    assert!(HostConfigurationResolver::new()
        .resolve("secret:user")
        .await
        .is_err());

    // Refused declarations and recipes.
    let selector = |kind: &str, version: u32| {
        json!({"kind":"secretStore","provider":{"kind":kind,"configurationVersion":version,
            "configuration":{"path":{"Literal":"/secrets.json"}}}})
    };
    let mut wrong_role = owned.clone();
    wrong_role.purpose = ResourcePurpose::Identity;
    let mut borrowed = owned.clone();
    borrowed.ownership = ResourceOwnership::Borrowed;
    for (declaration, recipe, dependencies) in [
        (&wrong_role, selector(FILE_KIND, 1), BTreeMap::new()),
        (&borrowed, selector(FILE_KIND, 1), BTreeMap::new()),
        (
            &owned,
            selector("drasi.secret-store/file-unknown", 1),
            BTreeMap::new(),
        ),
        (&owned, selector(FILE_KIND, 2), BTreeMap::new()),
        (&owned, selector(TEST_KIND, 1), BTreeMap::new()),
        (&owned, selector(ROCKSDB_KIND, 1), BTreeMap::new()),
        (
            &owned,
            json!({"kind":"secretStore","provider":"missing"}),
            BTreeMap::new(),
        ),
        // A store's own configuration may reference only the environment.
        (
            &owned,
            json!({"kind":"secretStore","provider":{"kind":FILE_KIND,
                "configurationVersion":1,"configuration":{"path":{"Reference":{
                    "resource":"first-store","key":"secret:path","secret":true}}}}}),
            BTreeMap::from([(instance.id.clone(), ResourcePurpose::SecretStore)]),
        ),
    ] {
        assert!(
            resolver
                .validate_transition(&empty, &topology(declaration, recipe.clone(), dependencies))
                .is_err(),
            "{recipe}"
        );
    }
    // A store-to-store reference with an environment key is refused by the
    // referenced store itself.
    assert!(resolver
        .resolve_with_dependencies(
            "instance",
            "graph",
            &owned,
            &entry(&json!({"kind":"secretStore","provider":{"kind":FILE_KIND,
                "configurationVersion":1,"configuration":{"path":{"Reference":{
                    "resource":"first-store","key":"env:HOME","secret":false}}}}})),
            &BTreeMap::from([(instance.id.clone(), first_handle)]),
        )
        .await
        .is_err());
    // Instances: a store's own configuration uses only the environment, and
    // names are unique.
    let builder = HostManagementResources::new(&registry(dynamic)?, middleware())?;
    let mut referencing = file_store(&first);
    referencing.configuration.insert(
        Arc::from("path"),
        ConfigurationValue::Reference {
            resource: ResourceId::try_new("first")?,
            key: "secret:user".into(),
            secret: false,
        },
    );
    assert!(builder
        .with_provider_instance("first", file_store(&first))
        .await?
        .with_provider_instance("second", referencing)
        .await
        .is_err());
    assert!(
        HostManagementResources::new(&registry(dynamic)?, middleware())?
            .with_provider_instance("first", file_store(&first))
            .await?
            .with_provider_instance("first", file_store(&second))
            .await
            .is_err()
    );
    assert!(
        HostManagementResources::new(&registry(dynamic)?, middleware())?
            .with_provider_instance("environment", file_store(&first))
            .await
            .is_err()
    );
    // An unreadable file fails the instance when it is constructed.
    assert!(
        HostManagementResources::new(&registry(dynamic)?, middleware())?
            .with_provider_instance("missing", file_store("/nonexistent/secrets.json"))
            .await
            .is_err()
    );
    // A recipe change recreates the store; its users keep their state.
    let plan = resolver.plan_update(
        &owned.id,
        &empty,
        &topology(&owned, owned_recipe, BTreeMap::new()),
    )?;
    assert_eq!(plan.mode, ComponentUpdateMode::Recreate);
    assert_eq!(plan.data, ComponentUpdateData::Preserve);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(provider_environment)]
async fn static_secret_store_recipes() -> Result<()> {
    secret_store_recipes(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(provider_environment)]
async fn dynamic_secret_store_recipes() -> Result<()> {
    secret_store_recipes(true).await
}

/// A store whose failures and panics tests choose by secret name.
struct ScriptedStore;

#[async_trait]
impl sdk::SecretStore for ScriptedStore {
    async fn get_secret(&self, name: &str) -> Result<sdk::SecretValue, sdk::ProviderError> {
        match name {
            "later" => Err(sdk::ProviderError::unavailable("backend offline")),
            "panic" => panic!("scripted store panic"),
            _ => sdk::SecretValue::new("value"),
        }
    }
}

impl sdk::SecretStoreFactory for ScriptedStore {
    fn metadata(&self) -> sdk::ProviderFactoryMetadata {
        sdk::ProviderFactoryMetadata::new(
            ImplementationIdentity::try_new("test.secret-store/scripted-secrets", "1")
                .expect("valid fixture"),
            sdk::ResourceRole::SecretStore,
            1,
            &sdk::config::Schema::new([]),
        )
    }
    fn create(&self, _: &sdk::ProviderCreateRequest) -> Result<Arc<dyn sdk::SecretStore>> {
        Ok(Arc::new(ScriptedStore))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_secrets_retry_panics_damage_and_retirement_closes() -> Result<()> {
    let mut registry = PluginRegistry::new();
    let plugin = PluginLibrary::from_definition(sdk::PluginDefinition::new_with_providers(
        "scripted-secrets",
        "1",
        vec![sdk::ProviderFactory::SecretStore(Arc::new(ScriptedStore))],
    )?)?;
    registry.register_plugin(plugin.clone())?;
    let resolver = HostManagementResources::new(&registry, middleware())?;
    let store = specification("store", ResourcePurpose::SecretStore);
    let recipe = json!({"kind":"secretStore","provider":{
        "kind":"test.secret-store/scripted-secrets","configurationVersion":1}});
    let handle = resolver
        .resolve("instance", "graph", &store, &entry(&recipe))
        .await?;
    let resources = BTreeMap::from([(store.id.clone(), handle)]);
    let schema = secret_schema(&["value"], ConfigurationType::String);
    let resolve = |key: &'static str| {
        let schema = schema.clone();
        let resources = resources.clone();
        async move {
            schema
                .resolve_values(
                    &BTreeMap::from([(Arc::from("value"), reference("store", key))]),
                    &resources,
                )
                .await
        }
    };
    assert_eq!(resolve("secret:ok").await?["value"], "value");
    let error = resolve("secret:later").await.err().context("unavailable")?;
    assert_eq!(error.disposition, FailureDisposition::Retryable);
    let error = resolve("secret:panic").await.err().context("panic")?;
    assert!(format!("{:#}", error.source).contains("panicked"));
    let error = resolve("secret:ok").await.err().context("damaged")?;
    assert!(format!("{:#}", error.source).contains("panicked"));

    // Retiring a graph-owned store closes it: later requests fail closed.
    let factory = &plugin.provider_factories()[0];
    let provider = factory
        .create(sdk::ProviderCreateRequest {
            implementation: factory.metadata().implementation.clone(),
            configuration_version: 1,
            configuration: json!({}),
            scope: sdk::ProviderScope {
                instance: "instance".into(),
                graph: Some("graph".into()),
                resource: "store".into(),
            },
        })
        .await?;
    let resolver = plugins::SecretStoreResolver::new(provider.clone(), "store")?;
    assert_eq!(resolver.resolve("secret:ok").await?, "value");
    ResourceCleanup::shutdown(provider.as_ref()).await?;
    let error = resolver.resolve("secret:ok").await.unwrap_err();
    assert!(format!("{error:#}").contains("closed"), "{error:#}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ambiguous_provider_versions_require_a_version() -> Result<()> {
    struct Versioned(&'static str);
    impl sdk::SecretStoreFactory for Versioned {
        fn metadata(&self) -> sdk::ProviderFactoryMetadata {
            sdk::ProviderFactoryMetadata::new(
                ImplementationIdentity::try_new("test.secret-store/versioned-secrets", self.0)
                    .expect("valid fixture"),
                sdk::ResourceRole::SecretStore,
                1,
                &sdk::config::Schema::new([]),
            )
        }
        fn create(&self, _: &sdk::ProviderCreateRequest) -> Result<Arc<dyn sdk::SecretStore>> {
            Ok(Arc::new(ScriptedStore))
        }
    }
    let mut registry = PluginRegistry::new();
    for version in ["1", "2"] {
        registry.register_plugin(PluginLibrary::from_definition(
            sdk::PluginDefinition::new_with_providers(
                format!("versioned-{version}"),
                "1",
                vec![sdk::ProviderFactory::SecretStore(Arc::new(Versioned(
                    version,
                )))],
            )?,
        )?)?;
    }
    let resolver = HostManagementResources::new(&registry, middleware())?;
    let store = specification("store", ResourcePurpose::SecretStore);
    let empty = DesiredInstance::default().topology;
    let recipe = |version: Option<&str>| {
        let mut provider =
            json!({"kind":"test.secret-store/versioned-secrets","configurationVersion":1});
        if let Some(version) = version {
            provider["version"] = json!(version);
        }
        json!({"kind":"secretStore","provider":provider})
    };
    assert!(resolver
        .validate_transition(&empty, &topology(&store, recipe(None), BTreeMap::new()))
        .is_err());
    resolver.validate_transition(
        &empty,
        &topology(&store, recipe(Some("2")), BTreeMap::new()),
    )?;
    assert!(resolver
        .validate_transition(
            &empty,
            &topology(&store, recipe(Some("3")), BTreeMap::new())
        )
        .is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rocksdb_index_recipes_by_kind_recover_and_are_protected() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut registry = PluginRegistry::new();
    registry.register_plugin(PluginLibrary::from_definition(
        drasi_state_store_rocksdb::provider::plugin()?,
    )?)?;
    let resolver = HostManagementResources::new(&registry, middleware())?
        .with_storage_root(directory.path())
        .with_provider_instance(
            "disk",
            ProviderSelector::new(ROCKSDB_KIND, 1).with_literal("path", "data"),
        )
        .await?;
    let indexes = specification("indexes", ResourcePurpose::StateStore);
    let owned = json!({"kind":"stateStore","provider":{
        "kind":ROCKSDB_KIND,"configurationVersion":1,
        "configuration":{"path":{"Literal":"query"}}}});
    let empty = DesiredInstance::default().topology;
    let desired = topology(&indexes, owned.clone(), BTreeMap::new());
    resolver.validate_transition(&empty, &desired)?;
    // Durable graph-owned indexes are protected recovery domains.
    let error = resolver
        .validate_transition(&desired, &empty)
        .expect_err("protected");
    assert!(error.is::<drasi_lib::management::RecoveryTransitionRequired>());

    let query = ComponentId::try_new("6fd5211d-e0d8-537e-b2af-984dddc5e491")?;
    let element = drasi_core::models::Element::Node {
        metadata: drasi_core::models::ElementMetadata {
            reference: drasi_core::models::ElementReference::new("source", "one"),
            labels: Arc::from([Arc::from("Item")]),
            effective_from: 1,
        },
        properties: drasi_core::models::ElementPropertyMap::new(),
    };
    for restart in [false, true] {
        let handle = resolver
            .resolve("instance", "graph", &indexes, &entry(&owned))
            .await?;
        let provider = handle.get::<QueryStateStoreResource>()?.0.clone();
        assert!(!provider.durability().is_volatile());
        let bundle = provider.create_indexes("graph", &query).await?;
        let index = bundle.indexes().element_index.clone();
        let session = bundle.indexes().session_control.clone();
        session.begin().await?;
        if restart {
            assert!(
                index.get_element(element.reference()).await?.is_some(),
                "durable indexes recover their data"
            );
        } else {
            index.set_element(&element, &Vec::new()).await?;
        }
        session.commit().await?;
        if let Some(cleanup) = bundle.cleanup() {
            cleanup.shutdown().await?;
        }
        drop(bundle);
    }
    assert!(directory
        .path()
        .join("instance")
        .join("graph")
        .join("indexes")
        .join("query")
        .exists());

    // The instance form keeps its pins; the factory form has none.
    let pinned = json!({"kind":"stateStore","provider":"disk",
        "implementation":{"name":ROCKSDB_KIND,"version":"1",
            "plugin":{"id":"drasi-state-store-rocksdb","version":env!("CARGO_PKG_VERSION")}},
        "configurationVersion":1});
    let pinned_error = resolver
        .resolve("instance", "graph", &indexes, &entry(&pinned))
        .await
        .err();
    let unpinned = json!({"kind":"stateStore","provider":"disk"});
    resolver
        .resolve("instance", "graph", &indexes, &entry(&unpinned))
        .await?;
    let mut wrong = pinned.clone();
    wrong["configurationVersion"] = json!(2);
    assert!(resolver
        .resolve("instance", "graph", &indexes, &entry(&wrong))
        .await
        .is_err());
    assert!(
        pinned_error.is_none(),
        "the instance's actual identity satisfies its pins: {pinned_error:?}"
    );
    let mut owned_with_pins = owned.clone();
    owned_with_pins["configurationVersion"] = json!(1);
    assert!(resolver
        .validate_transition(
            &empty,
            &topology(&indexes, owned_with_pins, BTreeMap::new())
        )
        .is_err());
    Ok(())
}

/// An application store whose durability is what it declares.
struct DeclaredStore(StorageDurability);

#[async_trait]
impl StateStore for DeclaredStore {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &ComponentId,
    ) -> std::result::Result<IndexBundle, drasi_core::interface::IndexError> {
        drasi_core::graph::InMemoryStateStore
            .create_indexes(graph, component)
            .await
    }
    fn durability(&self) -> StorageDurability {
        self.0
    }
}

/// Every binding of a provider carries what the provider provides: a
/// secret store `secrets`, an identity provider `identity`, a store its two
/// storage services, and `persistence` exactly when its data survives a
/// process restart (not when temporary, not when its durability is
/// unknown), whether a factory or the program built it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_binding_of_a_provider_carries_its_claims() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let secrets = secrets_file(directory.path(), "secrets.json", json!({"user": "u"}))?;
    let temporary = directory.path().join("temporary");
    let services = drasi_contracts::state_services().to_vec();
    let persistence = drasi_contracts::state_store_claims(StorageDurability::LOCAL_PROCESS_RESTART);
    let secret_claims = vec![Claim::component(Capability::Secrets)];
    let identity_claims = vec![Claim::component(Capability::Identity)];
    let resolver = HostManagementResources::new(&registry(false)?, middleware())?
        .with_storage_root(directory.path().join("root"))
        .with_provider_instance("vault", file_store(&secrets))
        .await?
        .with_provider_instance("login", ProviderSelector::new(TEST_KIND, 1))
        .await?
        .with_provider_instance(
            "disk",
            ProviderSelector::new(ROCKSDB_KIND, 1).with_literal("path", "data"),
        )
        .await?
        .with_application_provider(
            "program-vault",
            drasi_host_sdk::management::ApplicationProvider::SecretStore(Arc::new(
                HostConfigurationResolver::new(),
            )),
        )?
        .with_application_provider(
            "program-memory",
            drasi_host_sdk::management::ApplicationProvider::StateStore(Arc::new(
                drasi_core::graph::InMemoryStateStore,
            )),
        )?
        .with_application_provider(
            "program-disk",
            drasi_host_sdk::management::ApplicationProvider::StateStore(Arc::new(DeclaredStore(
                StorageDurability::LOCAL_PROCESS_RESTART,
            ))),
        )?
        .with_application_provider(
            "program-unknown",
            drasi_host_sdk::management::ApplicationProvider::StateStore(Arc::new(DeclaredStore(
                StorageDurability::UNKNOWN,
            ))),
        )?
        .with_state_store(
            "registered",
            Arc::new(DeclaredStore(StorageDurability::LOCAL_PROCESS_RESTART)),
        )?;
    let rocksdb = |path: &str, temporary: bool| {
        json!({"kind":"stateStore","temporary":temporary,"provider":{
            "kind":ROCKSDB_KIND,"configurationVersion":1,
            "configuration":{"path":{"Literal":path}}}})
    };
    let cases = [
        (
            ResourcePurpose::SecretStore,
            json!({"kind":"secretStore","provider":"vault"}),
            secret_claims.clone(),
        ),
        (
            ResourcePurpose::SecretStore,
            json!({"kind":"secretStore","provider":{"kind":FILE_KIND,
                "configurationVersion":1,"configuration":{"path":{"Literal":secrets}}}}),
            secret_claims.clone(),
        ),
        (
            ResourcePurpose::SecretStore,
            json!({"kind":"secretStore","provider":"program-vault"}),
            secret_claims,
        ),
        (
            ResourcePurpose::Identity,
            json!({"kind":"identityProvider","provider":"login"}),
            identity_claims.clone(),
        ),
        (
            ResourcePurpose::Identity,
            json!({"kind":"identityProvider","provider":{"kind":TEST_KIND,
                "configurationVersion":1,"configuration":{}}}),
            identity_claims,
        ),
        (
            ResourcePurpose::StateStore,
            json!({"kind":"stateStore","provider":"disk"}),
            persistence.clone(),
        ),
        (
            ResourcePurpose::StateStore,
            rocksdb("owned", false),
            persistence.clone(),
        ),
        (
            ResourcePurpose::StateStore,
            rocksdb(temporary.to_string_lossy().as_ref(), true),
            services.clone(),
        ),
        (
            ResourcePurpose::StateStore,
            json!({"kind":"stateStore","provider":"program-memory"}),
            services.clone(),
        ),
        (
            ResourcePurpose::StateStore,
            json!({"kind":"stateStore","provider":"program-disk"}),
            persistence.clone(),
        ),
        (
            ResourcePurpose::StateStore,
            json!({"kind":"stateStore","provider":"program-unknown"}),
            services,
        ),
        (
            ResourcePurpose::StateStore,
            json!({"kind":"stateStore","provider":"registered"}),
            persistence,
        ),
    ];
    for (role, recipe, expected) in cases {
        let handle = resolver
            .resolve(
                "instance",
                "graph",
                &specification("resource", role),
                &entry(&recipe),
            )
            .await
            .with_context(|| recipe.to_string())?;
        assert_eq!(handle.claims(), expected.as_slice(), "{recipe}");
    }
    Ok(())
}

/// A changed provider entry is planned from its fingerprints: a store's
/// runtime change (RocksDB's `memoryBudgetBytes`), a change no fingerprint
/// sees and any change of a secret store or identity provider rebuild the
/// resource with its users' state kept; a store's state change (`path`), or
/// a different store kind, discards it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_provider_entry_is_planned_from_its_fingerprints() -> Result<()> {
    let resolver = HostManagementResources::new(&registry(false)?, middleware())?;
    let keep = ComponentUpdatePlan {
        mode: ComponentUpdateMode::Recreate,
        data: ComponentUpdateData::Preserve,
    };
    let reset = ComponentUpdatePlan {
        mode: ComponentUpdateMode::Recreate,
        data: ComponentUpdateData::Reset,
    };
    let rocksdb = |configuration: Value| {
        json!({"kind":"stateStore","provider":{
            "kind":ROCKSDB_KIND,"configurationVersion":1,"configuration":configuration}})
    };
    let file = |path: &str| {
        json!({"kind":"secretStore","provider":{
            "kind":FILE_KIND,"configurationVersion":1,
            "configuration":{"path":{"Literal":path}}}})
    };
    let store = specification("main", ResourcePurpose::StateStore);
    let vault = specification("vault", ResourcePurpose::SecretStore);
    let base = rocksdb(json!({"path":{"Literal":"data"}}));
    let cases = [
        (&store, base.clone(), base.clone(), keep),
        (
            &store,
            base.clone(),
            rocksdb(json!({"path":{"Literal":"data"},"memoryBudgetBytes":{"Literal":8388608}})),
            keep,
        ),
        (
            &store,
            base.clone(),
            rocksdb(json!({"path":{"Literal":"data"},"syncWrites":{"Literal":true}})),
            keep,
        ),
        (
            &store,
            base.clone(),
            rocksdb(json!({"path":{"Literal":"elsewhere"}})),
            reset,
        ),
        (
            &store,
            base.clone(),
            json!({"kind":"stateStore","provider":"disk"}),
            reset,
        ),
        (&vault, file("/a"), file("/b"), keep),
        (
            &vault,
            file("/a"),
            json!({"kind":"secretStore","provider":"vault"}),
            keep,
        ),
    ];
    for (specification, before, after, expected) in cases {
        let previous = topology(specification, before.clone(), BTreeMap::new());
        let desired = topology(specification, after.clone(), BTreeMap::new());
        assert_eq!(
            resolver.plan_update(&specification.id, &previous, &desired)?,
            expected,
            "{before} -> {after}"
        );
    }
    Ok(())
}
