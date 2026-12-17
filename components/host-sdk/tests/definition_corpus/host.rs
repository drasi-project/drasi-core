// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The test host: every plugin of this workspace, linked statically, the
//! built-in kinds (the bridge among them) and stand-ins for the kinds of one
//! application.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::OnceLock,
};

use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::{
    compile, is_application_kind, CompileContext, DefinitionError, GraphDefinition, HostFacts,
    ProviderRegistry, RoleSection,
};
use drasi_lib::graph::FactoryRegistry;
use drasi_lib::management::DesiredInstance;
use serde_json::Value;

use crate::corpus::run_values;

/// The factories and provider factories the corpus compiles against.
pub struct Host {
    pub plugins: PluginRegistry,
    pub factories: FactoryRegistry,
    pub providers: ProviderRegistry,
}

pub fn host() -> &'static Host {
    static HOST: OnceLock<Host> = OnceLock::new();
    HOST.get_or_init(|| {
        let mut plugins = PluginRegistry::new();
        for definition in [
            drasi_bridge::built_in(),
            drasi_bootstrap_provider_http::plugin(),
            drasi_bootstrap_provider_mssql::plugin(),
            drasi_bootstrap_provider_mysql::plugin(),
            drasi_bootstrap_provider_postgres::plugin(),
            drasi_bootstrap_provider_sqlite::plugin(),
            drasi_identity_provider_test_fixture::plugin(),
            drasi_state_store_garnet::provider::plugin(),
            drasi_state_store_rocksdb::provider::plugin(),
            drasi_reaction_capture::plugin(),
            drasi_reaction_grpc::plugin(),
            drasi_reaction_http::plugin(),
            drasi_reaction_log::plugin(),
            drasi_reaction_profiler::plugin(),
            drasi_reaction_sse::plugin(),
            drasi_reaction_storedproc_mssql::plugin(),
            drasi_reaction_storedproc_mysql::plugin(),
            drasi_reaction_storedproc_postgres::plugin(),
            drasi_secret_store_file::plugin(),
            drasi_source_counter::plugin(),
            drasi_source_grpc::plugin(),
            drasi_source_http::plugin(),
            drasi_mock::plugin(),
            drasi_source_mssql::plugin(),
            drasi_source_mysql::plugin(),
            drasi_source_otel::plugin(),
            drasi_source_postgres::plugin(),
            drasi_source_sqlite::plugin(),
            drasi_continuous_model_arithmetic::plugin(),
            drasi_continuous_model_geometry::plugin(),
            drasi_continuous_model_middleware::plugin(),
            drasi_continuous_model_optimizer::plugin(),
            drasi_continuous_model_policy::plugin(),
            drasi_continuous_model_query::plugin(),
            drasi_continuous_model_scheduler::plugin(),
            drasi_continuous_model_view::plugin(),
        ] {
            let library = PluginLibrary::from_definition(definition.expect("plugin definition"))
                .expect("plugin library");
            plugins
                .register_plugin(library)
                .expect("plugin registration");
        }
        let mut factories = plugins.factory_registry().expect("factory registry");
        for factory in crate::stand_ins::factories() {
            factories.register(factory).expect("stand-in registration");
        }
        let providers = plugins
            .provider_registry()
            .and_then(|registry| registry.definition_registry())
            .expect("provider registry");
        Host {
            plugins,
            factories,
            providers,
        }
    })
}

/// The names of the definition's application components.
pub fn application_components(definition: &GraphDefinition) -> BTreeSet<String> {
    RoleSection::ALL
        .into_iter()
        .flat_map(|section| definition.section(section))
        .filter(|(_, entry)| is_application_kind(&entry.kind))
        .map(|(name, _)| name.clone())
        .collect()
}

/// The instance ID a definition names, or `corpus`.
pub fn instance_id(definition: &GraphDefinition) -> String {
    definition
        .instance
        .as_ref()
        .and_then(|instance| instance.id.clone())
        .unwrap_or_else(|| "corpus".to_owned())
}

/// Compiles `definition` in the test host, with the corpus' run values,
/// every application component supplied and `temporary` as the instance's
/// temporary directory.
pub fn compile_in_host(
    definition: &GraphDefinition,
    temporary: &Path,
) -> Result<DesiredInstance, DefinitionError> {
    compile_with_applications(definition, None, temporary)
}

/// Compiles `definition` as [`compile_in_host`] does, with the program
/// supplying the application components `applications`, when given.
pub fn compile_with_applications(
    definition: &GraphDefinition,
    applications: Option<&BTreeSet<String>>,
    temporary: &Path,
) -> Result<DesiredInstance, DefinitionError> {
    let host = host();
    let parameters = parameters(definition);
    let names = applications
        .cloned()
        .unwrap_or_else(|| application_components(definition));
    let instance = instance_id(definition);
    let facts = host_facts(temporary, names);
    compile(
        definition,
        &CompileContext::new(&host.factories, &instance)
            .with_provider_registry(&host.providers)
            .with_host_facts(&facts)
            .with_parameters(&parameters),
    )
}

/// What the test host contributes to the environment (5.5): like a Drasi
/// Server with a `configurationStore`, a persistent configuration store
/// (which gives every component stable IDs); `temporary` as the instance's
/// temporary directory; and the application components `applications`.
pub fn host_facts(temporary: &Path, applications: BTreeSet<String>) -> HostFacts {
    HostFacts::new()
        .with_configuration_store(drasi_lib::management::persistent_configuration_claims())
        .with_temporary_directory(temporary)
        .with_application_components(applications)
}

/// The corpus' values of the parameters `definition` declares: a value for
/// an undeclared parameter is refused.
pub fn parameters(definition: &GraphDefinition) -> BTreeMap<String, Value> {
    run_values()
        .parameters
        .iter()
        .filter(|(name, _)| definition.parameters.contains_key(*name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// A directory below Cargo's temporary directory for integration tests.
pub fn temporary_directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("definition-corpus")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("temporary directory")
}
