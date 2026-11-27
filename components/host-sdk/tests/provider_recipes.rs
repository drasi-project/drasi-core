// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider plugins through the Host: loading and listing (static and
//! dynamic), `secretStore` and `indexes` recipes, host instances and the
//! failure rules. Identity recipes and credentials are covered by the
//! identity tests of the computation module.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_computation_identity_test_fixture::TEST_IDENTITY;
use drasi_computation_plugin_sdk as sdk;
use drasi_computation_secret_store_file::FILE_SECRET_STORE;
use drasi_host_sdk::{
    computation::{self, NativePlugin, ProviderCategory},
    management::{HostConfigurationResolver, HostManagementResources, ProviderSelector},
    PluginCategory, PluginRegistry,
};
use drasi_index_rocksdb::computation::ROCKSDB_INDEXES;
use drasi_lib::{
    computation::v1::*,
    management::{DesiredInstance, ManagementResourceResolver},
};
use serde_json::{json, Value};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace")
        .to_owned()
}

/// A staged dynamic library; see `make build-test-plugins`.
fn load(package: &str) -> Result<Arc<NativePlugin>> {
    let target = match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => workspace().join(path),
        None => workspace().join("target"),
    };
    let path = std::env::var_os("DRASI_NATIVE_PLUGIN_DIR")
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
        "missing native plugin at {}; run make build-test-plugins",
        path.display()
    );
    computation::load(&path).with_context(|| format!("load {}", path.display()))
}

/// The file secret store and test identity provider, linked or loaded.
fn provider_plugins(dynamic: bool) -> Result<Vec<Arc<NativePlugin>>> {
    Ok(if dynamic {
        vec![
            load("drasi-computation-secret-store-file")?,
            load("drasi-computation-identity-test-fixture")?,
        ]
    } else {
        vec![
            NativePlugin::from_definition(drasi_computation_secret_store_file::plugin()?)?,
            NativePlugin::from_definition(drasi_computation_identity_test_fixture::plugin()?)?,
        ]
    })
}

fn registry(dynamic: bool) -> Result<PluginRegistry> {
    let mut registry = PluginRegistry::new();
    for plugin in provider_plugins(dynamic)? {
        registry.register_computation_plugin(plugin)?;
    }
    registry.register_computation_plugin(NativePlugin::from_definition(
        drasi_index_rocksdb::computation::plugin()?,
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
    ProviderSelector::new(FILE_SECRET_STORE, 1).with_literal("path", path)
}

fn specification(id: &str, role: ResourceRole) -> ResourceSpecification {
    ResourceSpecification {
        id: ResourceId::try_new(id).expect("valid fixture"),
        role,
        ownership: ResourceOwnership::Graph,
        binding: id.into(),
    }
}

fn topology(
    specification: &ResourceSpecification,
    recipe: Value,
    dependencies: BTreeMap<ResourceId, ResourceRole>,
) -> DesiredTopology {
    let mut topology = DesiredInstance::default().topology;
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
        kinds.extend(registry.register_computation_plugin(plugin)?);
    }
    kinds.extend(
        registry.register_computation_plugin(NativePlugin::from_definition(
            drasi_index_rocksdb::computation::plugin()?,
        )?)?,
    );
    let categories: BTreeMap<_, _> = kinds
        .iter()
        .map(|kind| (kind.kind.as_str(), kind.category))
        .collect();
    assert_eq!(categories[FILE_SECRET_STORE], PluginCategory::SecretStore);
    assert_eq!(categories[TEST_IDENTITY], PluginCategory::IdentityProvider);
    assert_eq!(categories[ROCKSDB_INDEXES], PluginCategory::IndexProvider);
    let metadata = registry.provider_metadata();
    assert_eq!(metadata.len(), 3);
    let schema = registry.provider_configuration_schema(
        ProviderCategory::SecretStore,
        FILE_SECRET_STORE,
        None,
    )?;
    assert!(schema.to_string().contains("path"));
    assert!(registry
        .provider_configuration_schema(ProviderCategory::Identity, FILE_SECRET_STORE, None)
        .is_err());
    // Another plugin cannot publish the same provider identity.
    let duplicate = sdk::PluginDefinition::new_with_providers(
        "duplicate-secret-store",
        "1",
        vec![sdk::ProviderFactory::SecretStore(Arc::new(
            drasi_computation_secret_store_file::FileSecretStoreFactory,
        ))],
    )?;
    assert!(registry
        .register_computation_plugin(NativePlugin::from_definition(duplicate)?)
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
    let instance = specification("first-store", ResourceRole::SecretStore);
    let owned = specification("second-store", ResourceRole::SecretStore);
    let environment = specification("environment", ResourceRole::SecretStore);
    let owned_recipe = json!({"kind":"secretStore","provider":{
        "kind":FILE_SECRET_STORE,"configurationVersion":1,
        "configuration":{"path":{"Reference":{
            "resource":"environment","key":"env:DRASI_PROVIDER_RECIPES_SECOND","secret":false}}}
    }});
    resolver.validate_transition(
        &empty,
        &topology(
            &owned,
            owned_recipe.clone(),
            BTreeMap::from([(environment.id.clone(), ResourceRole::SecretStore)]),
        ),
    )?;
    let environment_handle = resolver
        .resolve(
            "instance",
            "graph",
            &environment,
            &json!({"kind":"configuration"}),
        )
        .await?;
    let first_handle = resolver
        .resolve(
            "instance",
            "graph",
            &instance,
            &json!({"kind":"secretStore","provider":"first"}),
        )
        .await?;
    assert!(!first_handle.has_cleanup());
    let second_handle = resolver
        .resolve_with_dependencies(
            "instance",
            "graph",
            &owned,
            &owned_recipe,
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
            .map(|(id, handle)| (id.clone(), handle.role()))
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
    wrong_role.role = ResourceRole::Identity;
    let mut borrowed = owned.clone();
    borrowed.ownership = ResourceOwnership::Borrowed;
    for (declaration, recipe, dependencies) in [
        (&wrong_role, selector(FILE_SECRET_STORE, 1), BTreeMap::new()),
        (&borrowed, selector(FILE_SECRET_STORE, 1), BTreeMap::new()),
        (&owned, selector("drasi.file/unknown", 1), BTreeMap::new()),
        (&owned, selector(FILE_SECRET_STORE, 2), BTreeMap::new()),
        (&owned, selector(TEST_IDENTITY, 1), BTreeMap::new()),
        (&owned, selector(ROCKSDB_INDEXES, 1), BTreeMap::new()),
        (
            &owned,
            json!({"kind":"secretStore","provider":"missing"}),
            BTreeMap::new(),
        ),
        // A store's own configuration may reference only the environment.
        (
            &owned,
            json!({"kind":"secretStore","provider":{"kind":FILE_SECRET_STORE,
                "configurationVersion":1,"configuration":{"path":{"Reference":{
                    "resource":"first-store","key":"secret:path","secret":true}}}}}),
            BTreeMap::from([(instance.id.clone(), ResourceRole::SecretStore)]),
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
            &json!({"kind":"secretStore","provider":{"kind":FILE_SECRET_STORE,
                "configurationVersion":1,"configuration":{"path":{"Reference":{
                    "resource":"first-store","key":"env:HOME","secret":false}}}}}),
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
            ImplementationIdentity::try_new("test/scripted-secrets", "1").expect("valid fixture"),
            sdk::ProviderCategory::SecretStore,
            1,
            &sdk::ConfigDefinition::try_new([]).expect("valid fixture"),
        )
    }
    fn create(&self, _: &sdk::ProviderCreateRequest) -> Result<Arc<dyn sdk::SecretStore>> {
        Ok(Arc::new(ScriptedStore))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_secrets_retry_panics_damage_and_retirement_closes() -> Result<()> {
    let mut registry = PluginRegistry::new();
    let plugin = NativePlugin::from_definition(sdk::PluginDefinition::new_with_providers(
        "scripted-secrets",
        "1",
        vec![sdk::ProviderFactory::SecretStore(Arc::new(ScriptedStore))],
    )?)?;
    registry.register_computation_plugin(plugin.clone())?;
    let resolver = HostManagementResources::new(&registry, middleware())?;
    let store = specification("store", ResourceRole::SecretStore);
    let recipe = json!({"kind":"secretStore","provider":{
        "kind":"test/scripted-secrets","configurationVersion":1}});
    let handle = resolver
        .resolve("instance", "graph", &store, &recipe)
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
    let resolver = computation::SecretStoreResolver::new(provider.clone(), "store")?;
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
                ImplementationIdentity::try_new("test/versioned-secrets", self.0)
                    .expect("valid fixture"),
                sdk::ProviderCategory::SecretStore,
                1,
                &sdk::ConfigDefinition::try_new([]).expect("valid fixture"),
            )
        }
        fn create(&self, _: &sdk::ProviderCreateRequest) -> Result<Arc<dyn sdk::SecretStore>> {
            Ok(Arc::new(ScriptedStore))
        }
    }
    let mut registry = PluginRegistry::new();
    for version in ["1", "2"] {
        registry.register_computation_plugin(NativePlugin::from_definition(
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
    let store = specification("store", ResourceRole::SecretStore);
    let empty = DesiredInstance::default().topology;
    let recipe = |version: Option<&str>| {
        let mut provider = json!({"kind":"test/versioned-secrets","configurationVersion":1});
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
    use drasi_core::computation::ComputationIndexProvider as _;
    let directory = tempfile::tempdir()?;
    let mut registry = PluginRegistry::new();
    registry.register_computation_plugin(NativePlugin::from_definition(
        drasi_index_rocksdb::computation::plugin()?,
    )?)?;
    let resolver = HostManagementResources::new(&registry, middleware())?
        .with_storage_root(directory.path())
        .with_provider_instance(
            "disk",
            ProviderSelector::new(ROCKSDB_INDEXES, 1).with_literal("path", "data"),
        )
        .await?;
    let indexes = specification("indexes", ResourceRole::IndexBackend);
    let owned = json!({"kind":"indexes","provider":{
        "kind":ROCKSDB_INDEXES,"configurationVersion":1,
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
            .resolve("instance", "graph", &indexes, &owned)
            .await?;
        let provider = handle.get::<QueryIndexProviderResource>()?.0.clone();
        assert!(!provider.is_volatile());
        let bundle = provider.create_indexes("graph", &query).await?;
        let index = bundle.indexes().element_index.clone();
        let session = bundle.indexes().session_control.clone();
        session.begin().await?;
        if restart {
            assert!(
                index.get_element(element.get_reference()).await?.is_some(),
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
    let pinned = json!({"kind":"indexes","provider":"disk",
        "implementation":{"name":ROCKSDB_INDEXES,"version":"1",
            "plugin":{"id":"drasi-index-rocksdb","version":env!("CARGO_PKG_VERSION")}},
        "configurationVersion":1});
    let pinned_error = resolver
        .resolve("instance", "graph", &indexes, &pinned)
        .await
        .err();
    let unpinned = json!({"kind":"indexes","provider":"disk"});
    resolver
        .resolve("instance", "graph", &indexes, &unpinned)
        .await?;
    let mut wrong = pinned.clone();
    wrong["configurationVersion"] = json!(2);
    assert!(resolver
        .resolve("instance", "graph", &indexes, &wrong)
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
