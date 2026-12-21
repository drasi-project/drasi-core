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

//! Builders for [`DrasiLib`] instances and query configurations.
//!
//! - [`DrasiLibBuilder`] builds a DrasiLib instance.
//! - [`Query`] writes the definition entry of a Continuous Query.
//!
//! # Components
//!
//! Sources, continuous models and reactions are graph components: built-in
//! [`crate::application`] components, plugin components loaded through the
//! Host SDK, or components assembled in process with [`crate::graph`].
//! Declare them by kind in the graph definition, from YAML
//! ([`DrasiLibBuilder::with_definition_yaml`]) or one by one in code
//! ([`DrasiLibBuilder::with_source`],
//! [`DrasiLibBuilder::with_continuous_model`],
//! [`DrasiLibBuilder::with_reaction`]), or add assembled components with
//! [`DrasiLibBuilder::with_components`] or
//! [`DrasiLibBuilder::with_component_batch_factory`]. DrasiLib assigns
//! component UUIDs unless the instance opts into external IDs with
//! [`DrasiLibBuilder::with_allow_external_component_ids`]; that immutable
//! policy also applies to run-time additions and batches.
//!
//! # Examples
//!
//! ## An instance seeded from a graph definition
//!
//! ```no_run
//! use drasi_lib::application::{ApplicationContext, ApplicationSource};
//! use drasi_lib::graph::{ConstructedComponent, FactoryRegistry};
//! use drasi_lib::management::ManagementResourceResolver;
//! use drasi_lib::DrasiLib;
//! use std::{num::NonZeroUsize, sync::Arc};
//!
//! # async fn example(
//! #     factories: FactoryRegistry,
//! #     resources: Arc<dyn ManagementResourceResolver>,
//! # ) -> Result<(), Box<dyn std::error::Error>> {
//! // `factories` registers the query plugin's `drasi.continuous-model/query` kind and
//! // `resources` resolves the query's store, for example both through the
//! // Host SDK.
//! let core = DrasiLib::builder()
//!     .with_id("my-server")
//!     .with_component_factories(factories)
//!     .with_management_resources(resources)
//!     .with_application_component("events", |context: ApplicationContext| {
//!         let capacity = NonZeroUsize::new(64).expect("nonzero");
//!         let (source, _input) = ApplicationSource::channel_for(&context, capacity)?;
//!         Ok(ConstructedComponent::source(Box::new(source)))
//!     })
//!     .with_definition_yaml(
//!         r#"
//! version: 1
//! sources:
//!   events: {kind: drasi.source/application}
//! continuousModels:
//!   my-query:
//!     kind: drasi.continuous-model/query
//!     inputs: [events]
//!     config: {query: "MATCH (n:Person) RETURN n"}
//! "#,
//!     )
//!     .build()
//!     .await?;
//!
//! core.start().await?;
//! # Ok(())
//! # }
//! ```

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use crate::config::{
    DrasiLibConfig, QueryConfig, QueryInputConfig, QueryJoinConfig, QueryLanguage,
    QueryResultConfig,
};
use crate::error::{DrasiError, Result};
use crate::lib_core::DrasiLib;
use crate::state_stores::StateStore;
use crate::{ComponentId, ComponentName};
use drasi_contracts::PortId;
use drasi_core::models::SourceMiddlewareConfig;

mod entries;
mod plugins;
mod query;

pub use query::{IntoEntry, Query};

pub use crate::definition::Entry;
pub use plugins::PluginSet;

// ============================================================================
// DrasiLibBuilder
// ============================================================================

/// The builder of a [`DrasiLib`] instance.
///
/// Get one with [`DrasiLib::builder`], set options with the `with_*` methods
/// and finish with [`build`](Self::build).
///
/// # Components
///
/// Graph components receive library-assigned UUIDs by default. Preconstructed
/// components with caller-chosen UUIDs require explicit external-ID opt-in. No
/// constructor, configuration record or runtime call can change that
/// creation-time policy.
///
/// # Settings
///
/// Each `with_*` setting is independent: calling it again replaces only that
/// setting (the last call wins), whatever the order of the other calls. For
/// example, the factory registry, configuration store and management
/// resources are three settings. `with_components` and
/// `with_component_batch_factory` add to the instance instead,
/// [`with_source`](Self::with_source),
/// [`with_continuous_model`](Self::with_continuous_model) and
/// [`with_reaction`](Self::with_reaction) add entries to the graph
/// definition, and `with_state_store` adds or replaces the provider of
/// one name.
/// [`with_plugins`](Self::with_plugins) supplies the factory registry,
/// provider registry and management resources, each only where its own
/// method is not called, and the query factory with the factory registry.
///
/// # Queries
///
/// DrasiLib has no built-in query evaluator. A graph definition
/// ([`with_definition_yaml`](Self::with_definition_yaml)) declares a query as
/// a continuous model of the query plugin's kind, registered with
/// [`with_component_factories`](Self::with_component_factories), normally
/// loaded through the Host SDK. A query added with
/// [`with_continuous_model`](Self::with_continuous_model) or
/// [`DrasiLib::add_continuous_model`] is an entry of that kind too, written
/// with [`crate::Query`]. [`with_plugins`](Self::with_plugins) sets the
/// factories from a host's plugin registry.
///
/// # Results
///
/// Results leave the graph only through a reaction the graph declares, for
/// example an application reaction
/// ([`with_application_component`](Self::with_application_component)).
///
/// # Example
///
/// ```no_run
/// use drasi_lib::application::{ApplicationContext, ApplicationSource};
/// use drasi_lib::graph::{ConstructedComponent, FactoryRegistry};
/// use drasi_lib::management::ManagementResourceResolver;
/// use drasi_lib::DrasiLib;
/// use std::{num::NonZeroUsize, sync::Arc};
///
/// # async fn example(
/// #     factories: FactoryRegistry,
/// #     resources: Arc<dyn ManagementResourceResolver>,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// // `factories` registers the query plugin's `drasi.continuous-model/query` kind and
/// // `resources` resolves the query's store, for example both through the
/// // Host SDK.
/// let core = DrasiLib::builder()
///     .with_id("my-server")
///     .with_component_factories(factories)
///     .with_management_resources(resources)
///     .with_application_component("my-source", |context: ApplicationContext| {
///         let capacity = NonZeroUsize::new(64).expect("nonzero");
///         let (source, _input) = ApplicationSource::channel_for(&context, capacity)?;
///         Ok(ConstructedComponent::source(Box::new(source)))
///     })
///     .with_definition_yaml(
///         r#"
/// version: 1
/// sources:
///   my-source: {kind: drasi.source/application}
/// continuousModels:
///   my-query:
///     kind: drasi.continuous-model/query
///     inputs: [my-source]
///     config: {query: "MATCH (n) RETURN n"}
/// "#,
///     )
///     .build()
///     .await?;
/// # Ok(())
/// # }
/// ```
pub struct DrasiLibBuilder {
    management: Option<crate::management::ManagementOptions>,
    telemetry: crate::observability::TelemetryOptions,
    component_logging: Option<crate::observability::ComponentLogRuntime>,
    allow_external_component_ids: Option<bool>,
    server_id: Option<String>,
    priority_queue_capacity: Option<usize>,
    activation_timeout_ms: Option<u64>,
    startup_timeout_ms: Option<u64>,
    shutdown_timeout_ms: Option<u64>,
    construction_timeout_ms: Option<u64>,
    resource_construction_timeout_ms: Option<u64>,
    cleanup_timeout_ms: Option<u64>,
    feedback_shutdown: Option<bool>,
    query_factory: Option<Arc<dyn crate::graph::ComponentFactory>>,
    #[cfg(feature = "test-support")]
    test_controls: Vec<(
        ComponentName,
        crate::test_support::ContinuousModelTestControl,
    )>,
    state_stores: HashMap<String, Arc<dyn StateStore>>,
    default_state_store: Option<crate::state_stores::StateStoreRef>,
    component_batches: Vec<crate::graph::ComponentBatch>,
    component_batch_factories: Vec<crate::graph::instance::components::ComponentBatchDeclaration>,
    definition: Option<DefinitionSource>,
    temporary_directory: Option<PathBuf>,
    predictable_component_ids: bool,
    applications: crate::application::ApplicationComponents,
    provider_registry: Option<crate::definition::ProviderRegistry>,
    /// What `with_plugins` derived, or its failure, returned by `build`.
    plugins: Option<Result<plugins::PluginParts>>,
    /// Whether `with_component_factories` was called.
    explicit_factories: bool,
    /// Whether `with_management_resources` was called.
    explicit_resources: bool,
    /// The components `with_source` and the other role methods added.
    added: entries::Added,
}

/// A graph definition given to the builder, read at `build`.
enum DefinitionSource {
    Definition(Box<crate::definition::GraphDefinition>),
    Yaml(String),
    File(PathBuf),
}

impl DefinitionSource {
    fn load(self) -> Result<crate::definition::GraphDefinition> {
        use crate::definition::GraphDefinitionExt;
        let loaded = match self {
            Self::Definition(definition) => return Ok(*definition),
            Self::Yaml(text) => crate::definition::GraphDefinition::from_yaml(&text),
            Self::File(path) => crate::definition::GraphDefinition::from_path(path),
        };
        loaded.map_err(definition_error)
    }
}

/// A definition's problems, each at its place in the document.
fn definition_error(error: crate::definition::DefinitionError) -> DrasiError {
    DrasiError::invalid_config(format!("invalid graph definition: {error}")).with_cause(error)
}

impl Default for DrasiLibBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl DrasiLibBuilder {
    /// Sets whether the instance accepts caller-assigned component UUIDs and
    /// already constructed component objects.
    ///
    /// The default is `false`; the policy cannot change after `build`.
    pub fn with_allow_external_component_ids(mut self, allow: bool) -> Self {
        self.allow_external_component_ids = Some(allow);
        self
    }

    /// Seeds the instance from a graph definition.
    ///
    /// With the default memory store the definition always seeds the
    /// instance. With a durable store it seeds the instance only when the
    /// store holds no configuration for it; otherwise the stored
    /// configuration is used and the whole definition, `instance` included,
    /// is ignored. [`DrasiLib::seed_outcome`] reports which happened. The
    /// definition is not kept, and the builder never changes configuration
    /// that already exists.
    ///
    /// The definition is compiled at `build` with the
    /// [provider registry](Self::with_provider_registry), the
    /// [parameters](Self::with_parameters) and the
    /// [temporary directory](Self::with_temporary_directory) of this run, and
    /// its components get IDs DrasiLib allocates. A definition's
    /// `instance.id` is the instance's ID unless [`Self::with_id`] sets one;
    /// a definition for a different instance is refused.
    pub fn with_definition(mut self, definition: crate::definition::GraphDefinition) -> Self {
        self.definition = Some(DefinitionSource::Definition(Box::new(definition)));
        self
    }

    /// Seeds the instance from a graph definition written as YAML text, as
    /// [`Self::with_definition`] does. Its problems are reported by `build`.
    pub fn with_definition_yaml(mut self, text: impl Into<String>) -> Self {
        self.definition = Some(DefinitionSource::Yaml(text.into()));
        self
    }

    /// Seeds the instance from the graph definition in the YAML file at
    /// `path`, as [`Self::with_definition`] does. The file is read by
    /// `build`, which reports its problems.
    pub fn with_definition_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.definition = Some(DefinitionSource::File(path.into()));
        self
    }

    /// Adds the source `name` to the graph definition the instance is
    /// seeded from, as its `sources` entry.
    ///
    /// `source` is a plugin's settings struct for its kind, generated from
    /// the kind's schema (such as the counter plugin's
    /// `CounterSource { count: 10, ..Default::default() }`), an [`Entry`]
    /// for any kind, or a whole
    /// [`ComponentEntry`](crate::definition::ComponentEntry). The entry
    /// joins the definition given with [`Self::with_definition`]
    /// (or its YAML and file forms), whichever is called first, or makes one
    /// when none is given; it then seeds the instance as the definition does
    /// (with a durable store, only when the store holds no configuration),
    /// and is stored and exported like a written entry. `build` refuses it
    /// with the rest of the definition: for example a kind no registered
    /// factory provides (register its plugin, for example with
    /// [`Self::with_plugins`]), a kind of another role, settings its schema
    /// refuses, an input naming no component, or a name the definition or
    /// another call already has (names are unique across all sections).
    ///
    /// ```no_run
    /// use drasi_lib::{DrasiLib, Entry};
    /// use serde_json::json;
    ///
    /// # async fn example(plugins: &dyn drasi_lib::PluginSet) -> Result<(), Box<dyn std::error::Error>> {
    /// // `plugins` registers the HTTP source, query and log reaction plugins.
    /// let core = DrasiLib::builder()
    ///     .with_plugins(plugins)
    ///     .with_source(
    ///         "sensors",
    ///         Entry::kind("drasi.source/http").config(json!({"port": 9000})),
    ///     )
    ///     .with_continuous_model(
    ///         "hot",
    ///         Entry::kind("drasi.continuous-model/query")
    ///             .input("sensors")
    ///             .config(json!({"query": "MATCH (s:Sensor) WHERE s.temperature > 75 RETURN s.id AS id"})),
    ///     )
    ///     .with_reaction("log", Entry::kind("drasi.reaction/log").input("hot"))
    ///     .build()
    ///     .await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// An [`crate::application::ApplicationEntry`] (for example from
    /// [`crate::application::on_change`]) also supplies the code that builds
    /// the component, as [`Self::with_application_component`] does, so the
    /// component is named once.
    pub fn with_source(self, name: impl Into<String>, source: impl IntoEntry) -> Self {
        self.add(crate::definition::RoleSection::Sources, name, source)
    }

    /// Adds the continuous model `name` (a query is a continuous model of
    /// the query plugin's kind, `drasi.continuous-model/query`) to the graph
    /// definition the instance is seeded from, as its `continuousModels`
    /// entry. Otherwise as [`Self::with_source`].
    pub fn with_continuous_model(self, name: impl Into<String>, model: impl IntoEntry) -> Self {
        self.add(
            crate::definition::RoleSection::ContinuousModels,
            name,
            model,
        )
    }

    /// Adds the reaction `name` to the graph definition the instance is
    /// seeded from, as its `reactions` entry. Otherwise as
    /// [`Self::with_source`].
    pub fn with_reaction(self, name: impl Into<String>, reaction: impl IntoEntry) -> Self {
        self.add(crate::definition::RoleSection::Reactions, name, reaction)
    }

    fn add(
        mut self,
        section: crate::definition::RoleSection,
        name: impl Into<String>,
        entry: impl IntoEntry,
    ) -> Self {
        let name = name.into();
        let (entry, code) = entry.into_entry();
        if let Some(code) = code {
            self.applications.insert(name.clone(), code);
        }
        self.added
            .push((section, name, entry.into_component_entry()));
        self
    }

    /// Sets where this instance may create temporary content: a new
    /// subdirectory for each `temporary: true` store. The directory is not
    /// stored, and is required only when the configuration has a temporary
    /// store. DrasiLib removes what it created there at shutdown. A
    /// `temporaryFile` state transfer still uses the system temporary
    /// directory.
    pub fn with_temporary_directory(mut self, path: impl Into<PathBuf>) -> Self {
        self.temporary_directory = Some(path.into());
        self
    }

    /// Sets whether a new component without an `id` gets a predictable ID
    /// (7.2): a domain-separated SHA-256, truncated to a UUID, over the
    /// instance ID, the component's name, its kind, its plugin's state
    /// fingerprint with its version, the IDs of its producers (feedback and
    /// control connections left out) and the name and kind of each store it
    /// is bound to. The default is `false`: such a component gets a random
    /// ID.
    ///
    /// The option governs only how a new component's ID is allocated: with a
    /// persistent configuration store, existing components keep their stored
    /// IDs. With the memory configuration store every start seeds, so the
    /// hash carries a component's identity across restarts: a component
    /// whose state fingerprint is unchanged finds its data again, and one
    /// whose state fingerprint changed is a new component, whose old data is
    /// pruned. It provides `stableComponentIds` (5.5). It is a process
    /// option, not stored and not part of a definition; an export with
    /// authored IDs only never writes a predictable ID.
    pub fn with_predictable_component_ids(mut self, predictable: bool) -> Self {
        self.predictable_component_ids = predictable;
        self
    }

    /// Supplies the constructor of the application component `name`
    /// (`kind: drasi.<role>/application` in the definition). DrasiLib calls
    /// it when it creates the component, and again whenever it recreates it.
    ///
    /// `build` refuses a declared application component with no
    /// constructor, and a constructor for a name the configuration does not
    /// declare, listing the names.
    pub fn with_application_component(
        self,
        name: &str,
        constructor: impl crate::application::ApplicationConstructor,
    ) -> Self {
        self.applications
            .insert(name.to_owned(), Arc::new(constructor));
        self
    }

    /// Sets the registry of the provider factories the host offers for
    /// stores, secret stores and identity providers. The host may register
    /// more factories in it while the instance runs; DrasiLib reads it each
    /// time it compiles a definition. Default: an empty registry.
    pub fn with_provider_registry(mut self, registry: crate::definition::ProviderRegistry) -> Self {
        self.provider_registry = Some(registry);
        self
    }

    /// Sets the query factory that constructs and replaces declared queries.
    ///
    /// Use the query plugin's query factory (for example the Host SDK's
    /// `PluginLibrary::query_factory`). The factory must support query
    /// authoring; execution failures never fall back to another
    /// implementation. Without a factory, [`DrasiLib::add_continuous_model`] fails.
    pub fn with_query_factory(mut self, factory: Arc<dyn crate::graph::ComponentFactory>) -> Self {
        self.query_factory = Some(factory);
        self
    }

    /// Gives the runtime the unit tests' query factory, as
    /// [`with_query_factory`](Self::with_query_factory) does.
    #[cfg(test)]
    pub(crate) fn with_test_query_factory(mut self) -> Self {
        self.query_factory = Some(crate::graph::test_query_factory());
        self
    }

    /// Supplies what a host's registered plugins provide: the component
    /// factories, the provider registry, the management resources and, when
    /// a registered plugin provides one, the query factory.
    ///
    /// Each applies only where its own method
    /// ([`with_component_factories`](Self::with_component_factories),
    /// [`with_provider_registry`](Self::with_provider_registry),
    /// [`with_management_resources`](Self::with_management_resources),
    /// [`with_query_factory`](Self::with_query_factory)) is not called,
    /// before or after this one; a host with resources of its own sets them
    /// with that method. The query factory is one of the component factories,
    /// so it is supplied only with them. Everything is derived from the
    /// plugins registered now. A failure to derive it is returned by
    /// [`build`](Self::build). Calling this again replaces what the earlier
    /// call supplied.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
    /// use drasi_lib::DrasiLib;
    ///
    /// # async fn example() -> anyhow::Result<()> {
    /// let mut plugins = PluginRegistry::new();
    /// plugins.register_plugin(PluginLibrary::from_definition(drasi_continuous_model_query::plugin()?)?)?;
    /// let core = DrasiLib::builder()
    ///     .with_plugins(&plugins)
    ///     .with_definition_yaml(
    ///         r#"
    /// version: 1
    /// sources:
    ///   events: {kind: drasi.source/application}
    /// continuousModels:
    ///   my-query:
    ///     kind: drasi.continuous-model/query
    ///     inputs: [events]
    ///     config: {query: "MATCH (n:Person) RETURN n"}
    /// "#,
    ///     )
    ///     .build()
    ///     .await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_plugins(mut self, plugins: &(impl PluginSet + ?Sized)) -> Self {
        self.plugins = Some(plugins::PluginParts::derive(plugins));
        self
    }

    /// Sets the factory registry that constructs managed component definitions.
    ///
    /// Default: [`crate::graph::FactoryRegistry::standard`].
    pub fn with_component_factories(mut self, factories: crate::graph::FactoryRegistry) -> Self {
        self.management
            .get_or_insert_with(Default::default)
            .factories = factories;
        self.explicit_factories = true;
        self
    }

    /// Sets the store that keeps the accepted desired configuration.
    ///
    /// Default: the instance's private memory store. A store that requires
    /// reconstructible definitions (a persistent store) restores its
    /// definitions at build, so `build` then refuses the component batches
    /// of [`Self::with_components`] and [`Self::with_component_batch_factory`];
    /// seed it with a definition ([`Self::with_definition`]) or apply one
    /// with [`DrasiLib::apply`] instead.
    pub fn with_configuration_store(
        mut self,
        store: Arc<dyn crate::management::ConfigurationStore>,
    ) -> Self {
        self.management.get_or_insert_with(Default::default).store = Some(store);
        self
    }

    /// Sets the resolver of the resources that managed definitions require.
    ///
    /// Default: [`crate::management::NoManagementResources`], so a definition
    /// that needs a resource fails to construct.
    pub fn with_management_resources(
        mut self,
        resources: Arc<dyn crate::management::ManagementResourceResolver>,
    ) -> Self {
        self.management
            .get_or_insert_with(Default::default)
            .resources = resources;
        self.explicit_resources = true;
        self
    }

    /// Sets the host that runs the child instances of isolation groups
    /// (4.6). Without one, a definition that gives a component `isolation`
    /// is refused at that field.
    pub fn with_isolation_host(
        mut self,
        host: Arc<dyn crate::management::isolation::IsolationHost>,
    ) -> Self {
        self.management
            .get_or_insert_with(Default::default)
            .isolation = Some(host);
        self
    }

    /// Declares a host that adds components of its own to the instance
    /// (4.7), for example `drasi-server`. Names that begin with its reserved
    /// prefix, `<owner>.`, are refused in an author's definition, and the
    /// host changes its own components with
    /// [`DrasiLib::apply`](crate::DrasiLib::apply) and
    /// [`Request::host`](crate::management::Request::host).
    pub fn with_host_owner(mut self, owner: impl Into<String>) -> Self {
        self.management
            .get_or_insert_with(Default::default)
            .host_owners
            .insert(owner.into());
        self
    }

    /// Sets the parameter values of this run.
    ///
    /// They fill `${param:NAME}` references whether the configuration is
    /// compiled from a definition or loaded from the configuration store,
    /// and each start uses them. They are never stored. A value for a
    /// parameter the configuration does not declare refuses the start.
    pub fn with_parameters(mut self, values: BTreeMap<String, serde_json::Value>) -> Self {
        self.management
            .get_or_insert_with(Default::default)
            .parameters = values;
        self
    }

    /// Adds components and their connections to the instance graph.
    ///
    /// The batch is accepted at build time, in the same acceptance as the
    /// other component batches.
    pub fn with_components(mut self, components: crate::graph::ComponentBatch) -> Self {
        self.component_batches.push(components);
        self
    }

    /// Adds graph components whose UUIDs DrasiLib allocates through the callback.
    ///
    /// The callback runs at build time, in the same initial acceptance as the
    /// other component batches. It supplies metadata and deferred factories, not
    /// already constructed component objects. Persistent instances instead
    /// accept definitions after restoration.
    pub fn with_component_batch_factory(
        mut self,
        declare: impl FnOnce(
                &mut crate::graph::ComponentIds,
            ) -> crate::graph::GraphResult<crate::graph::ComponentBatch>
            + Send
            + 'static,
    ) -> Self {
        self.component_batch_factories.push(Box::new(declare));
        self
    }

    /// Returns a builder with default settings; same as [`DrasiLib::builder`].
    pub fn new() -> Self {
        Self {
            management: None,
            telemetry: crate::observability::TelemetryOptions::default(),
            component_logging: None,
            allow_external_component_ids: None,
            server_id: None,
            priority_queue_capacity: None,
            activation_timeout_ms: None,
            startup_timeout_ms: None,
            shutdown_timeout_ms: None,
            construction_timeout_ms: None,
            resource_construction_timeout_ms: None,
            cleanup_timeout_ms: None,
            feedback_shutdown: None,
            query_factory: None,
            #[cfg(feature = "test-support")]
            test_controls: Vec::new(),
            state_stores: HashMap::new(),
            default_state_store: None,
            component_batches: Vec::new(),
            component_batch_factories: Vec::new(),
            definition: None,
            temporary_directory: None,
            predictable_component_ids: false,
            applications: Default::default(),
            provider_registry: None,
            plugins: None,
            explicit_factories: false,
            explicit_resources: false,
            added: Vec::new(),
        }
    }

    /// Sets the trace and metric collection settings.
    ///
    /// Telemetry is configured independently of component logging.
    pub fn with_telemetry(
        mut self,
        settings: impl Into<crate::observability::TelemetryOptions>,
    ) -> Self {
        self.telemetry = settings.into();
        self
    }

    /// Uses a host-composed component logging runtime instead of the default one.
    ///
    /// Without this setting, `build` installs the process-wide default logging
    /// service ([`crate::init_default_subscriber`]), which fails if the process
    /// already has another global `tracing` subscriber. A host with its own
    /// subscriber creates a runtime (for example with
    /// [`crate::init_component_logging`]) and attaches its layer to the host
    /// subscriber before building.
    pub fn with_component_logging(
        mut self,
        logging: crate::observability::ComponentLogRuntime,
    ) -> Self {
        self.component_logging = Some(logging);
        self
    }

    /// Sets the instance ID, which scopes the instance's storage, logs and telemetry.
    ///
    /// Default: `drasi-lib`.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.server_id = Some(id.into());
        self
    }

    /// Sets the default input queue capacity of queries.
    ///
    /// A query's own setting overrides it. Default: 10,000 events.
    pub fn with_priority_queue_capacity(mut self, capacity: usize) -> Self {
        self.priority_queue_capacity = Some(capacity);
        self
    }

    /// Registers a named state store for query storage.
    ///
    /// State stores are static-only plugins: the host constructs the
    /// provider from a provider plugin's factory (for example
    /// `drasi_state_store_rocksdb::provider::plugin()`, through the Host SDK's
    /// provider registry) or directly, and registers it here under a name. A
    /// query selects it by that name through its `state_store`
    /// ([`crate::state_stores::StateStoreRef::Named`]). Each query uses its own
    /// namespace of the provider, scoped by instance, graph and query.
    ///
    /// The provider also supplies a graph definition's store of the same
    /// name declared `kind: drasi.state-store/application` (`stateStores:
    /// {rocks: {kind: drasi.state-store/application}}`), ahead of a host
    /// resolver that supplies that name too
    /// ([`ManagementResourceResolver::application_stores`](crate::management::ManagementResourceResolver::application_stores)).
    /// `build` refuses a configuration with an application store that
    /// neither supplies.
    ///
    /// Without a provider, queries keep their storage in memory.
    ///
    /// # Example
    /// ```no_run
    /// use drasi_state_store_rocksdb::{
    ///     provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
    /// };
    /// use drasi_lib::DrasiLib;
    /// use std::sync::Arc;
    ///
    /// # async fn example() -> anyhow::Result<()> {
    /// let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
    /// let provider = RocksDbGraphStateStore::new(
    ///     "/data/drasi",
    ///     RocksIndexOptions::new(false, false, budget),
    /// );
    /// let core = DrasiLib::builder()
    ///     .with_state_store("rocks", Arc::new(provider))
    ///     .build()
    ///     .await?;
    /// # core.shutdown().await.result?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_state_store(
        mut self,
        name: impl Into<String>,
        provider: Arc<dyn StateStore>,
    ) -> Self {
        self.state_stores.insert(name.into(), provider);
        self
    }

    /// Registers a state store and makes it the default storage of queries
    /// that do not specify a `state_store`.
    ///
    /// This is equivalent to [`with_state_store`](Self::with_state_store)
    /// followed by marking that named provider as the default: every query whose
    /// `state_store` is `None` uses this provider instead of in-memory
    /// indexes. Queries may still opt out per-query by setting an
    /// explicit `state_store` (e.g. an inline `Memory` backend).
    ///
    /// Calling this more than once replaces the default with the most recent name.
    ///
    /// # Example
    /// ```no_run
    /// use drasi_state_store_rocksdb::{
    ///     provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
    /// };
    /// use drasi_lib::DrasiLib;
    /// use std::sync::Arc;
    ///
    /// # async fn example() -> anyhow::Result<()> {
    /// let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
    /// let provider = RocksDbGraphStateStore::new(
    ///     "/data/drasi",
    ///     RocksIndexOptions::new(false, false, budget),
    /// );
    /// let core = DrasiLib::builder()
    ///     .with_default_state_store("rocks", Arc::new(provider))
    ///     .build()
    ///     .await?;
    /// // All queries without an explicit state_store now persist to RocksDB.
    /// # core.shutdown().await.result?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_default_state_store(
        mut self,
        name: impl Into<String>,
        provider: Arc<dyn StateStore>,
    ) -> Self {
        let name = name.into();
        self.state_stores.insert(name.clone(), provider);
        self.default_state_store = Some(crate::state_stores::StateStoreRef::Named(name));
        self
    }

    /// Sets the deadline of each component's activation, including input,
    /// start and output binding, in milliseconds.
    ///
    /// Default: 300000 (5 minutes). Zero or an unrepresentable deadline fails
    /// `build`, as for every timeout setting.
    pub fn with_activation_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.activation_timeout_ms = Some(milliseconds);
        self
    }

    /// Sets the deadline of the whole instance startup, including managed
    /// reconciliation, in milliseconds.
    ///
    /// Default: 600000 (10 minutes).
    pub fn with_startup_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.startup_timeout_ms = Some(milliseconds);
        self
    }

    /// Sets the deadline of instance stop and shutdown, in milliseconds.
    ///
    /// An expired deadline does not abandon unfinished work; it stays owned
    /// for a retry. Default: 60000 (1 minute).
    pub fn with_shutdown_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.shutdown_timeout_ms = Some(milliseconds);
        self
    }

    /// Sets the deadline of each component construction or configuration
    /// callback, in milliseconds.
    ///
    /// Default: 5000 (5 seconds).
    pub fn with_construction_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.construction_timeout_ms = Some(milliseconds);
        self
    }

    /// Sets the deadline of each resource constructor, in milliseconds.
    ///
    /// Default: 30000 (30 seconds).
    pub fn with_resource_construction_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.resource_construction_timeout_ms = Some(milliseconds);
        self
    }

    /// Sets the deadline of each owner's cleanup, in milliseconds, separately
    /// from the total shutdown deadline.
    ///
    /// Default: 5000 (5 seconds).
    pub fn with_cleanup_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.cleanup_timeout_ms = Some(milliseconds);
        self
    }

    /// Sets whether a whole-graph stop first drains finite same-graph feedback.
    ///
    /// When enabled, the stop fences external admission and keeps feedback
    /// callbacks (`SourceAdmission::feedback`) running until the graph is idle;
    /// wakeups not yet admitted remain pending. Deadlocked or infinite feedback
    /// fails within the cleanup budget without acknowledging unfinished input.
    /// Default: disabled.
    pub fn with_feedback_shutdown(mut self, enabled: bool) -> Self {
        self.feedback_shutdown = Some(enabled);
        self
    }

    /// Attaches a deterministic physical clock and output frontier to the
    /// continuous model named `name`: a query
    /// [`DrasiLib::add_continuous_model`] declares, or any continuous model
    /// with scheduled work that a graph definition or a later change adds.
    /// The continuous model reads only the
    /// control's time and wakes only when the control asks
    /// ([`crate::test_support::ContinuousModelTestControl`]).
    ///
    /// Requires `test-support`. Controls do not change configuration
    /// identities, source timestamps, logical evaluation clocks or continuous
    /// models without a control.
    #[cfg(feature = "test-support")]
    pub fn with_continuous_model_test_control_by_name(
        mut self,
        name: ComponentName,
        control: crate::test_support::ContinuousModelTestControl,
    ) -> Self {
        self.test_controls.push((name, control));
        self
    }

    /// Builds and initializes the instance.
    ///
    /// Validates the settings, installs logging, opens the configuration store
    /// and accepts the builder's components. The instance is
    /// stopped: call [`DrasiLib::start`] to begin processing.
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidConfig`] if a persistent configuration store is
    ///   combined with builder components, the configuration or the
    ///   telemetry settings are invalid, a timeout is zero or
    ///   unrepresentable, or two test controls name one continuous model.
    /// * [`DrasiError::Validation`] if the default state store names no
    ///   registered store.
    /// * [`DrasiError::InvalidState`] if the component logging runtime is
    ///   closed or the default logging service cannot be installed.
    /// * An error if opening the configuration store or accepting the initial
    ///   components fails.
    pub async fn build(self) -> Result<DrasiLib> {
        let mut builder = self;
        let plugins = builder.plugins.take().transpose()?;
        let management = builder.management.take().unwrap_or_default();
        if management.store.as_ref().is_some_and(|store| {
            crate::management::StoreFacts::of(&store.capabilities()).requires_reconstructible
        }) && (!builder.component_batches.is_empty()
            || !builder.component_batch_factories.is_empty())
        {
            return Err(DrasiError::invalid_config(
                "persistent instances restore authoritative definitions; add reconstructible components through apply_desired_state instead of preconstructed builder objects",
            ));
        }
        let mut management = management;
        // What the plugins supply fills each setting not set by its own method.
        if let Some(parts) = plugins {
            // The query factory is one of the plugins' component factories,
            // so it comes only with them.
            if !builder.explicit_factories {
                management.factories = parts.factories;
                if builder.query_factory.is_none() {
                    builder.query_factory = parts.query_factory;
                }
            }
            if !builder.explicit_resources {
                management.resources = parts.resources;
            }
            builder.provider_registry.get_or_insert(parts.providers);
        }
        management.predictable_component_ids = builder.predictable_component_ids;
        let definition = builder
            .definition
            .take()
            .map(DefinitionSource::load)
            .transpose()?;
        let definition = entries::merge(definition, std::mem::take(&mut builder.added))
            .map_err(definition_error)?;
        let id = builder
            .server_id
            .clone()
            .or_else(|| {
                definition
                    .as_ref()
                    .and_then(|definition| definition.instance.as_ref())
                    .and_then(|instance| instance.id.clone())
            })
            .unwrap_or_else(crate::config::schema::default_instance_id);
        let factory_error = |error: crate::graph::GraphError| {
            DrasiError::invalid_config(error.to_string()).with_cause(error)
        };
        if let Some(factory) = &builder.query_factory {
            management
                .factories
                .select_query_factory(factory.clone())
                .map_err(factory_error)?;
        }
        for factory in builder
            .applications
            .factories()
            .map_err(DrasiError::invalid_config_cause)?
        {
            management
                .factories
                .register(factory)
                .map_err(factory_error)?;
        }
        let store = management
            .store
            .get_or_insert_with(
                || Arc::new(crate::management::memory::MemoryConfigStore::default()),
            )
            .clone();
        let providers = builder.provider_registry.clone().unwrap_or_default();
        let applications = builder.applications.names();
        let snapshot_inputs = builder.applications.snapshot_inputs();
        // A named state store supplies the definition's application store
        // of its name, ahead of the host's resolver.
        management.application_stores = Arc::new(
            builder
                .state_stores
                .iter()
                .map(|(name, provider)| (name.clone(), provider.clone()))
                .collect(),
        );
        // What this process contributes to the environment (5.5).
        let mut host = crate::definition::HostFacts::new()
            .with_configuration_store(store.capabilities())
            .with_child_instances(management.isolation.is_some())
            .with_predictable_component_ids(builder.predictable_component_ids)
            .with_application_components(applications.iter().cloned())
            .with_application_snapshot_inputs(snapshot_inputs.iter().cloned());
        if let Some(directory) = &builder.temporary_directory {
            host = host.with_temporary_directory(directory.clone());
        }
        for (name, claims) in management.resources.application_stores() {
            host = host.with_application_store(name, claims);
        }
        for (name, provider) in management.application_stores.iter() {
            host = host.with_application_store(
                name.clone(),
                crate::graph::state_store_claims(provider.as_ref()),
            );
        }
        let opened = crate::management::seed::open(
            &store,
            &id,
            crate::management::seed::Seed {
                definition: definition.as_ref(),
                factories: &management.factories,
                providers: &providers,
                parameters: &management.parameters,
                host: &host,
                host_owners: &management.host_owners,
                allow_external_ids: builder.allow_external_component_ids.unwrap_or_else(|| {
                    definition
                        .as_ref()
                        .and_then(|definition| definition.instance.as_ref())
                        .and_then(|instance| instance.allow_external_component_ids)
                        .unwrap_or(false)
                }),
            },
        )
        .await
        .map_err(
            |error| match error.downcast::<crate::definition::DefinitionError>() {
                Ok(error) => definition_error(error),
                Err(error) => DrasiError::invalid_config(format!(
                    "{chain_error}",
                    chain_error = drasi_contracts::ErrorChain(&error)
                ))
                .with_cause(error),
            },
        )?;
        drop(definition);
        let stored =
            crate::definition::resolved_instance(&opened.committed.desired, &management.parameters);
        let started = stored
            .map_err(definition_error)
            .and_then(|stored| builder.apply_stored(stored))
            .and_then(|()| {
                // Check point 2 at this start (5.5).
                crate::management::creation::check_start(
                    &opened.committed.desired,
                    &management.factories,
                    &providers,
                    &host,
                )
                .map_err(DrasiError::invalid_config_cause)
            });
        if let Err(error) = started {
            if let Err(cleanup) = opened.session.close().await {
                log::warn!(
                    "configuration session did not close: {chain_cleanup}",
                    chain_cleanup = drasi_contracts::ErrorChain(&cleanup)
                );
            }
            return Err(error);
        }
        builder.server_id = Some(id);
        management.session = Some(opened.session);
        management.committed = Some(opened.committed);
        management.outcome = opened.outcome;
        management.applications = builder.applications.clone();
        management.temporary = crate::management::temporary::TemporaryStores {
            area: builder
                .temporary_directory
                .as_deref()
                .map(crate::management::temporary::TemporaryArea::new),
            providers,
        };
        let batches = std::mem::take(&mut builder.component_batches);
        crate::graph::instance::build_instance(
            move |batches| Box::pin(builder.build_inner(management, batches)),
            batches,
        )
        .await
    }

    /// Takes each instance setting the builder did not set from the stored
    /// `instance` (3.8). A builder call overrides the setting for this
    /// process only; the stored value stays as the definition said.
    fn apply_stored(&mut self, stored: Option<crate::definition::InstanceSettings>) -> Result<()> {
        let Some(stored) = stored else {
            return Ok(());
        };
        let value = |setting: &Option<crate::definition::Setting<u64>>| {
            setting
                .as_ref()
                .and_then(|setting| setting.value())
                .copied()
        };
        self.allow_external_component_ids = self
            .allow_external_component_ids
            .or(stored.allow_external_component_ids);
        for (builder, stored) in [
            (
                &mut self.activation_timeout_ms,
                value(&stored.activation_timeout_ms),
            ),
            (
                &mut self.startup_timeout_ms,
                value(&stored.startup_timeout_ms),
            ),
            (
                &mut self.shutdown_timeout_ms,
                value(&stored.shutdown_timeout_ms),
            ),
            (
                &mut self.construction_timeout_ms,
                value(&stored.construction_timeout_ms),
            ),
            (
                &mut self.resource_construction_timeout_ms,
                value(&stored.resource_construction_timeout_ms),
            ),
            (
                &mut self.cleanup_timeout_ms,
                value(&stored.cleanup_timeout_ms),
            ),
        ] {
            *builder = builder.or(stored);
        }
        self.feedback_shutdown = self.feedback_shutdown.or(stored
            .feedback_shutdown
            .as_ref()
            .and_then(|setting| setting.value())
            .copied());
        if let Some(telemetry) = &stored.telemetry {
            let (settings, directives, limits) = stored_telemetry(telemetry)?;
            self.telemetry =
                std::mem::take(&mut self.telemetry).with_stored(Some(settings), directives, limits);
        }
        Ok(())
    }

    async fn build_inner(
        mut self,
        management: crate::management::ManagementOptions,
        batches: Vec<Arc<crate::graph::instance::PendingComponents>>,
    ) -> Result<DrasiLib> {
        // Until the runtime owns it, a failed build closes the session it
        // opened.
        let prepared = self.runtime_settings();
        let RuntimeSettings {
            runtime_config,
            telemetry,
            logging,
            #[cfg(feature = "test-support")]
            test_controls,
        } = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return Err(close_session(&management, error).await),
        };
        crate::graph::runtime::build(
            runtime_config,
            crate::graph::runtime::InitialDeclarations {
                graph_batches: batches,
                graph_factories: self.component_batch_factories,
            },
            crate::observability::RuntimeObservability {
                logging: Some(logging),
                telemetry,
            },
            self.query_factory,
            management,
            #[cfg(feature = "test-support")]
            test_controls,
        )
        .await
    }

    /// The runtime configuration, telemetry and logging of the instance.
    fn runtime_settings(&mut self) -> Result<RuntimeSettings> {
        #[cfg(feature = "test-support")]
        let test_controls = {
            let mut controls = std::collections::BTreeMap::new();
            for (id, control) in std::mem::take(&mut self.test_controls) {
                if controls.insert(id.clone(), control).is_some() {
                    return Err(DrasiError::invalid_config(format!(
                        "duplicate test control for continuous model '{id}'"
                    )));
                }
            }
            for control in controls.values() {
                control.bind()?;
            }
            controls
        };
        // Build the configuration
        let config = DrasiLibConfig {
            id: self
                .server_id
                .clone()
                .unwrap_or_else(crate::config::schema::default_instance_id),
            allow_external_component_ids: self.allow_external_component_ids.unwrap_or(false),
            priority_queue_capacity: self.priority_queue_capacity,
            activation_timeout_ms: self.activation_timeout_ms,
            startup_timeout_ms: self.startup_timeout_ms,
            shutdown_timeout_ms: self.shutdown_timeout_ms,
            construction_timeout_ms: self.construction_timeout_ms,
            resource_construction_timeout_ms: self.resource_construction_timeout_ms,
            cleanup_timeout_ms: self.cleanup_timeout_ms,
            feedback_shutdown: self.feedback_shutdown.unwrap_or(false),
            continuous_models: Vec::new(),
        };
        config.validate()?;

        // A default must name a registered provider.
        let state_stores = crate::state_stores::StateStores::new(
            std::mem::take(&mut self.state_stores),
            self.default_state_store.take(),
        )
        .map_err(|error| DrasiError::validation(error.to_string()).with_cause(error))?;

        let runtime_config = Arc::new(crate::config::RuntimeConfig::new(config, state_stores));
        let telemetry = self
            .telemetry
            .resolve("__drasi_lib_runtime__", Some(&runtime_config.id))
            .map_err(|error| {
                DrasiError::invalid_config("invalid telemetry settings").with_cause(error)
            })?;
        let logging = match self.component_logging.take() {
            Some(runtime) if runtime.is_closed() => {
                return Err(DrasiError::invalid_state("component logging is closed")
                    .with_cause(crate::observability::LoggingError::Closed));
            }
            Some(runtime) => runtime,
            None => crate::observability::init_default_subscriber().map_err(|error| {
                DrasiError::invalid_state("automatic component logging failed").with_cause(error)
            })?,
        };
        Ok(RuntimeSettings {
            runtime_config,
            telemetry,
            logging,
            #[cfg(feature = "test-support")]
            test_controls,
        })
    }
}

/// The runtime configuration, telemetry and logging a build prepares.
struct RuntimeSettings {
    runtime_config: Arc<crate::config::RuntimeConfig>,
    telemetry: crate::observability::GraphTelemetry,
    logging: crate::observability::ComponentLogRuntime,
    #[cfg(feature = "test-support")]
    test_controls: BTreeMap<ComponentName, crate::test_support::ContinuousModelTestControl>,
}

/// Closes the configuration session a failed build opened.
async fn close_session(
    management: &crate::management::ManagementOptions,
    error: DrasiError,
) -> DrasiError {
    if let Some(session) = &management.session {
        if let Err(cleanup) = session.close().await {
            log::warn!(
                "configuration session did not close: {chain_cleanup}",
                chain_cleanup = drasi_contracts::ErrorChain(&cleanup)
            );
        }
    }
    error
}

/// DrasiLib's telemetry settings from a stored `instance.telemetry`, its
/// references resolved.
fn stored_telemetry(
    telemetry: &crate::definition::TelemetryEntry,
) -> Result<(
    crate::observability::TelemetrySettings,
    Option<String>,
    Option<crate::observability::TraceLinkLimits>,
)> {
    let invalid = |error: serde_json::Error| {
        DrasiError::invalid_config(format!("invalid instance.telemetry: {error}")).with_cause(error)
    };
    let mut value = serde_json::to_value(telemetry).map_err(invalid)?;
    if let serde_json::Value::Object(members) = &mut value {
        members.remove("traceDirectives");
        members.remove("linkLimits");
    }
    let settings = serde_json::from_value(value).map_err(invalid)?;
    let directives = telemetry
        .trace_directives
        .as_ref()
        .and_then(|setting| setting.value())
        .cloned();
    let limits = telemetry.link_limits.as_ref().map(|limits| {
        let mut resolved = crate::observability::TraceLinkLimits::default();
        let size = |setting: &Option<crate::definition::Setting<u64>>| {
            setting
                .as_ref()
                .and_then(|setting| setting.value())
                .map(|value| usize::try_from(*value).unwrap_or(usize::MAX))
        };
        if let Some(links) = size(&limits.max_links) {
            resolved.max_links = links;
        }
        if let Some(bytes) = size(&limits.max_bytes) {
            resolved.max_bytes = bytes;
        }
        resolved
    });
    Ok((settings, directives, limits))
}

// ============================================================================
// Query Builder
// ============================================================================

/// The builder of a [`QueryConfig`], DrasiLib's query form, which does not
/// go through a definition.
///
/// It keeps this name until the callers of the query form move to
/// definition entries ([`Query`]); then it goes.
///
/// # Example
///
/// ```no_run
/// use drasi_lib::builder::QueryConfigBuilder;
///
/// let query_config = QueryConfigBuilder::cypher(drasi_lib::ComponentName::try_new("my-query")?)
///     .query("MATCH (n:Person) RETURN n.name, n.age")
///     .with_input_by_name(drasi_lib::ComponentName::try_new("my-source")?)
///     .auto_start(true)
///     .build();
/// # Ok::<(), anyhow::Error>(())
/// ```
#[doc(hidden)]
pub struct QueryConfigBuilder {
    id: Option<crate::config::ComponentId>,
    name: ComponentName,
    query: String,
    query_language: QueryLanguage,
    inputs: Vec<QueryInputConfig>,
    result: QueryResultConfig,
    middleware: Vec<SourceMiddlewareConfig>,
    auto_start: bool,
    joins: Option<Vec<QueryJoinConfig>>,
    enable_bootstrap: bool,
    priority_queue_capacity: Option<usize>,
    state_store: Option<crate::state_stores::StateStoreRef>,
    recovery_policy: Option<crate::RecoveryPolicy>,
    outbox_capacity: usize,
    bootstrap_timeout_ms: u64,
    bootstrap_provider: Option<crate::config::ComponentReference>,
}

impl QueryConfigBuilder {
    /// Returns a builder for an openCypher query with this name.
    pub fn cypher(name: ComponentName) -> Self {
        Self {
            id: None,
            name,
            query: String::new(),
            query_language: QueryLanguage::Cypher,
            inputs: Vec::new(),
            result: QueryResultConfig::default(),
            middleware: Vec::new(),
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            state_store: None,
            recovery_policy: None,
            outbox_capacity: crate::query_results::DEFAULT_OUTBOX_CAPACITY,
            bootstrap_timeout_ms: 300_000,
            bootstrap_provider: None,
        }
    }

    /// Returns a builder for a GQL (ISO/IEC 39075:2024) query with this name.
    pub fn gql(name: ComponentName) -> Self {
        Self {
            id: None,
            name,
            query: String::new(),
            query_language: QueryLanguage::Gql,
            inputs: Vec::new(),
            result: QueryResultConfig::default(),
            middleware: Vec::new(),
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            state_store: None,
            recovery_policy: None,
            outbox_capacity: crate::query_results::DEFAULT_OUTBOX_CAPACITY,
            bootstrap_timeout_ms: 300_000,
            bootstrap_provider: None,
        }
    }

    /// Sets a caller-chosen UUID.
    ///
    /// The instance accepts it only with
    /// [`DrasiLibBuilder::with_allow_external_component_ids`].
    pub fn with_id(mut self, id: crate::config::ComponentId) -> Self {
        self.id = Some(id);
        self
    }

    /// Sets the query text.
    pub fn query(mut self, query: impl Into<String>) -> Self {
        self.query = query.into();
        self
    }

    /// Adds the primary output of the named upstream component as an input.
    ///
    /// The component may be a source, another query or a continuous model. Buffered
    /// same-timestamp events are grouped by the order inputs are added, then
    /// ordered by sequence within each input. This merge policy can affect
    /// intermediate join results; it is not arrival ordering. The queue does not
    /// wait for other inputs or reorder events already processed.
    pub fn with_input_by_name(mut self, component: ComponentName) -> Self {
        self.inputs.push(QueryInputConfig::by_name(component));
        self
    }

    /// Adds the primary output of the upstream component with this UUID as an input.
    ///
    /// Ordering follows [`Self::with_input_by_name`].
    pub fn with_input_by_id(self, component: ComponentId) -> Self {
        self.with_input(QueryInputConfig::by_id(component))
    }

    /// Adds an output port of the named upstream component as an input.
    pub fn with_input_port_by_name(mut self, component: ComponentName, port: PortId) -> Self {
        self.inputs
            .push(QueryInputConfig::by_name(component).with_port(port));
        self
    }

    /// Adds an output port of the upstream component with this UUID as an input.
    pub fn with_input_port_by_id(self, component: ComponentId, port: PortId) -> Self {
        self.with_input(QueryInputConfig::by_id(component).with_port(port))
    }

    /// Adds the named upstream component as an input with a middleware pipeline.
    ///
    /// The pipeline lists the names of middleware declared with
    /// [`with_middleware`](Self::with_middleware), applied in order to this
    /// input's data before it reaches the query.
    /// Input ordering follows the same merge policy as [`Self::with_input_by_name`].
    pub fn with_input_pipeline_by_name(
        mut self,
        component: ComponentName,
        pipeline: Vec<String>,
    ) -> Self {
        self.inputs
            .push(QueryInputConfig::by_name(component).with_pipeline(pipeline));
        self
    }

    /// Adds the upstream component with this UUID as an input with a
    /// middleware pipeline.
    pub fn with_input_pipeline_by_id(self, component: ComponentId, pipeline: Vec<String>) -> Self {
        self.with_input(QueryInputConfig::by_id(component).with_pipeline(pipeline))
    }

    /// Adds a fully specified input.
    pub fn with_input(mut self, input: QueryInputConfig) -> Self {
        self.inputs.push(input);
        self
    }

    /// Sets the label of published result nodes; the output schema is unchanged.
    pub fn with_result_label(mut self, label: impl Into<String>) -> Self {
        self.result.label = Some(label.into());
        self
    }

    /// Declares a middleware that input pipelines can name.
    pub fn with_middleware(mut self, middleware: SourceMiddlewareConfig) -> Self {
        self.middleware.push(middleware);
        self
    }

    /// Sets whether the query starts with the instance. Default: `true`.
    pub fn auto_start(mut self, auto_start: bool) -> Self {
        self.auto_start = auto_start;
        self
    }

    /// Sets the synthetic joins: relationships derived from equal property values.
    pub fn with_joins(mut self, joins: Vec<QueryJoinConfig>) -> Self {
        self.joins = Some(joins);
        self
    }

    /// Sets whether the query loads initial data before live changes. Default: `true`.
    pub fn enable_bootstrap(mut self, enable: bool) -> Self {
        self.enable_bootstrap = enable;
        self
    }

    /// Bootstraps only from this local bootstrap provider component.
    ///
    /// The query then never asks its inputs for bootstrap data. Requires
    /// enabled bootstrap.
    pub fn with_bootstrap_provider(mut self, provider: crate::config::ComponentReference) -> Self {
        self.bootstrap_provider = Some(provider);
        self
    }

    /// Sets the capacity of the query's input queue, overriding the instance default.
    pub fn with_priority_queue_capacity(mut self, capacity: usize) -> Self {
        self.priority_queue_capacity = Some(capacity);
        self
    }

    /// Sets the query's storage: a named state store or inline storage.
    ///
    /// Default: the instance's default provider, else in-memory storage.
    pub fn with_state_store(mut self, backend: crate::state_stores::StateStoreRef) -> Self {
        self.state_store = Some(backend);
        self
    }

    /// Sets the recovery policy; it applies only to queries with persistent storage.
    ///
    /// See [`RecoveryPolicy`](crate::RecoveryPolicy).
    pub fn with_recovery_policy(mut self, policy: crate::RecoveryPolicy) -> Self {
        self.recovery_policy = Some(policy);
        self
    }

    /// Sets how many recent result emissions the query's outbox retains.
    ///
    /// Default: 1,000. Values below 1 are clamped to 1.
    pub fn with_outbox_capacity(mut self, capacity: usize) -> Self {
        self.outbox_capacity = capacity;
        self
    }

    /// Sets `bootstrap_timeout_ms`, in milliseconds. Accepted for
    /// compatibility; DrasiLib no longer reads it. Default: 300000
    /// (5 minutes).
    pub fn with_bootstrap_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.bootstrap_timeout_ms = milliseconds;
        self
    }

    /// Returns the query configuration. Validation happens when the query is
    /// declared.
    pub fn build(self) -> QueryConfig {
        QueryConfig {
            id: self.id,
            name: self.name,
            query: self.query,
            query_language: self.query_language,
            inputs: self.inputs,
            result: self.result,
            middleware: self.middleware,
            auto_start: self.auto_start,
            joins: self.joins,
            enable_bootstrap: self.enable_bootstrap,
            priority_queue_capacity: self.priority_queue_capacity,
            state_store: self.state_store,
            recovery_policy: self.recovery_policy,
            outbox_capacity: self.outbox_capacity,
            bootstrap_timeout_ms: self.bootstrap_timeout_ms,
            bootstrap_provider: self.bootstrap_provider,
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests;
