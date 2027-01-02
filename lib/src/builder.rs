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

//! The builder of a [`DrasiLib`] instance, and the entries of its definition.
//!
//! - [`DrasiLibBuilder`] builds a DrasiLib instance.
//! - [`Query`] writes the definition entry of a Continuous Query.
//!
//! # Components
//!
//! Sources, continuous models and reactions are graph components: built-in
//! [`crate::application`] components, plugin components loaded through the
//! Host SDK, or components of the program ([`DrasiLibBuilder::with_component`]).
//! Declare them by kind in the graph definition, from YAML
//! ([`DrasiLibBuilder::with_definition_yaml`]) or one by one in code
//! ([`DrasiLibBuilder::with_source`],
//! [`DrasiLibBuilder::with_continuous_model`],
//! [`DrasiLibBuilder::with_reaction`]). The three also take an object that the
//! program built itself ([`Entry::object`](crate::Entry::object)). DrasiLib assigns
//! component UUIDs unless the definition opts into external IDs with
//! `instance.allowExternalComponentIds`; that immutable policy also applies to
//! those components.
//!
//! # Examples
//!
//! ## An instance seeded from a graph definition
//!
//! ```no_run
//! use drasi_continuous_model_query::continuous_query::ContinuousQuery;
//! use drasi_lib::DrasiLib;
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let core = DrasiLib::builder()
//!     .with_id("my-server")
//!     .with_component::<ContinuousQuery>()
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

use crate::application::{Builds, ByFunction, Kind, Program};
use crate::config::RuntimeConfig;
use crate::error::{DrasiError, Result};
use crate::lib_core::DrasiLib;
use crate::state_stores::{StateStore, StateStores};
use drasi_contracts::contract;

mod entries;
mod graph;
mod plugins;
mod query;

pub(crate) use query::Beside;
pub use query::{FromEntry, FromObject, IntoEntry, Query, WrittenEntry};

pub use crate::definition::{Bootstrap, Entry, Graph, ObjectEntry};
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
/// components with caller-chosen UUIDs require the opt-in of the definition,
/// `instance.allowExternalComponentIds`. No constructor, configuration record
/// or runtime call can change that creation-time policy.
///
/// # Settings
///
/// Each `with_*` setting is independent: calling it again replaces only that
/// setting (the last call wins), whatever the order of the other calls. For
/// example, the configuration store and the parameters are two settings.
/// [`with_source`](Self::with_source),
/// [`with_continuous_model`](Self::with_continuous_model) and
/// [`with_reaction`](Self::with_reaction) add entries to the graph
/// definition instead, [`with_graph`](Self::with_graph) is its `graph`, and
/// `with_state_store` adds or replaces the provider
/// of one name. The time limits of the instance are settings of the
/// definition (`instance`).
/// [`with_plugins`](Self::with_plugins) supplies the component types, the
/// provider registry and the resources of a host's plugins, and
/// [`with_component`](Self::with_component) adds a component type to them.
///
/// # Queries
///
/// DrasiLib has no built-in query evaluator. A graph definition
/// ([`with_definition_yaml`](Self::with_definition_yaml)) declares a query as
/// a continuous model of the query plugin's kind, registered with
/// [`with_component`](Self::with_component) or
/// [`with_plugins`](Self::with_plugins). A query added with
/// [`with_continuous_model`](Self::with_continuous_model) or
/// [`DrasiLib::add_continuous_model`] is an entry of that kind too, written
/// with [`crate::Query`].
///
/// # Results
///
/// Results leave the graph only through a reaction the graph declares, for
/// example a function of the program ([`crate::application::on_change`]).
///
/// # Example
///
/// The component types that this program gives, and a definition that names
/// their kinds. The scripted components of the tests stand for its own types.
///
/// ```
/// use drasi_lib::DrasiLib;
/// use drasi_scripted_components::{ScriptedModel, ScriptedReaction, ScriptedSource};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> anyhow::Result<()> {
/// let core = DrasiLib::builder()
///     .with_id("shop")
///     .with_component::<ScriptedSource>()
///     .with_component::<ScriptedModel>()
///     .with_component::<ScriptedReaction>()
///     .with_definition_yaml(
///         r#"
/// version: 1
/// sources:
///   orders: {kind: test.source/scripted}
/// continuousModels:
///   big-orders:
///     kind: test.continuous-model/scripted
///     bootstrap: none
///     inputs: [orders]
/// reactions:
///   email:
///     kind: test.reaction/scripted
///     bootstrap: none
///     inputs: [big-orders]
/// "#,
///     )
///     .build()
///     .await?;
///
/// core.start().await?;
/// core.stop().await?;
/// core.shutdown().await.result?;
/// # Ok(())
/// # }
/// ```
pub struct DrasiLibBuilder {
    management: Option<crate::management::ManagementOptions>,
    telemetry: crate::observability::TelemetryOptions,
    component_logging: Option<crate::observability::ComponentLogRuntime>,
    /// Set by `test_support` only; a program writes `instance.allowExternalComponentIds`.
    pub(crate) allow_external_component_ids: Option<bool>,
    server_id: Option<String>,
    /// The time limits, from the `instance` section of the configuration.
    limits: crate::definition::InstanceSettings,
    /// In this process, whatever the definition says.
    retry_limit: Option<u32>,
    state_stores: HashMap<String, Arc<dyn StateStore>>,
    graph_clock: Option<crate::GraphClock>,
    definition: Option<DefinitionSource>,
    temporary_directory: Option<PathBuf>,
    /// What the program gave for its own components.
    program: Program,
    /// The kinds that `with_component` and `with_component_fn` were given.
    component_types: Vec<(&'static str, contract::Result<Kind>)>,
    /// What `with_plugins` derived, or its failure, returned by `build`.
    plugins: Option<Result<plugins::PluginParts>>,
    /// The components `with_source` and the other role methods added.
    added: entries::Added,
    /// What `with_graph` was given.
    graph: Option<Graph>,
    /// The objects among them that the program built, each with the place of its entry.
    supplied: Vec<(String, crate::application::supplied::SuppliedObject)>,
}

/// Registers a type that [`DrasiLibBuilder::with_component`] or
/// [`DrasiLibBuilder::with_component_fn`] was given, or one of the program's own
/// components. The error names the kind.
fn register_component_type(
    component_types: &mut crate::graph::ComponentTypeRegistry,
    kind: &str,
    component: contract::Result<Kind>,
) -> Result<()> {
    let refused = |why: String| {
        DrasiError::invalid_config(format!("the component type `{kind}` is refused: {why}"))
    };
    let (component, code) = component.map_err(|error| refused(error.to_string()))?;
    let known = component_types
        .implementations()
        .any(|(identity, _)| identity.name.as_ref() == kind);
    if known {
        return Err(refused("its kind is registered twice".to_owned()));
    }
    let component_type = crate::graph::component_type::ContractType::new(component, code)
        .map_err(|error| refused(format!("{error:#}")).with_cause(error))?;
    component_types
        .insert(Arc::new(component_type))
        .map_err(|error| refused(error.to_string()).with_cause(error))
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
    /// Seeds the instance from a graph definition.
    ///
    /// With the default memory store the definition always seeds the
    /// instance. With a durable store it seeds the instance only when the
    /// store holds no configuration for it; otherwise the stored
    /// configuration is used and the whole definition, `instance` included,
    /// is ignored. [`DrasiLib::seed_outcome`] reports which happened. Only a
    /// definition that names another kind of `graph` than the stored
    /// configuration has is refused. The
    /// definition is not kept, and the builder never changes configuration
    /// that already exists.
    ///
    /// The definition is compiled at `build` with the providers of the
    /// [plugins](Self::with_plugins), the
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
    /// component type provides (register its plugin, for example with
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
    /// An entry from [`crate::application::on_change`] also has a function of the
    /// program. The configuration that a store on disk has already needs the same call
    /// again at each start: a store keeps the entry and no function.
    ///
    /// An object that the program built itself ([`Entry::object`]) is taken by an instance
    /// that keeps its configuration in memory. One that keeps it on disk is refused here: add
    /// the object after the build. A logged graph takes none: give it a function or a kind.
    pub fn with_source<W>(self, name: impl Into<String>, source: impl IntoEntry<W>) -> Self {
        self.add(crate::definition::RoleSection::Sources, name, source)
    }

    /// Adds the continuous model `name` (a query is a continuous model of
    /// the query plugin's kind, `drasi.continuous-model/query`) to the graph
    /// definition the instance is seeded from, as its `continuousModels`
    /// entry. Otherwise as [`Self::with_source`].
    pub fn with_continuous_model<W>(
        self,
        name: impl Into<String>,
        model: impl IntoEntry<W>,
    ) -> Self {
        self.add(
            crate::definition::RoleSection::ContinuousModels,
            name,
            model,
        )
    }

    /// Adds the reaction `name` to the graph definition the instance is
    /// seeded from, as its `reactions` entry. Otherwise as
    /// [`Self::with_source`].
    pub fn with_reaction<W>(self, name: impl Into<String>, reaction: impl IntoEntry<W>) -> Self {
        self.add(crate::definition::RoleSection::Reactions, name, reaction)
    }

    fn add<W>(
        mut self,
        section: crate::definition::RoleSection,
        name: impl Into<String>,
        entry: impl IntoEntry<W>,
    ) -> Self {
        let name = name.into();
        let WrittenEntry { mut entry, beside } = entry.into_entry();
        match beside {
            Some(Beside::Function(function)) => {
                self.program.give(&name, function);
            }
            Some(Beside::Object(object)) => {
                if let Ok(entry) = &mut entry {
                    entry.version = Some(object.implementation().version.to_string());
                }
                let place = format!("{}.{name}", section.key());
                self.supplied.push((place, object));
            }
            None => {}
        }
        self.added.push((section, name, entry));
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

    /// Supplies what a host's registered plugins provide: the component
    /// component types, the provider registry and the resolver of the resources that
    /// a definition requires. Everything is derived from the
    /// plugins registered now. A failure to derive it is returned by
    /// [`build`](Self::build). Calling this again replaces what the earlier
    /// call supplied.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use drasi_lib::{DrasiLib, PluginSet};
    ///
    /// # async fn example(plugins: &impl PluginSet) -> anyhow::Result<()> {
    /// // `plugins` is the plugin registry of the host, with the query plugin.
    /// let core = DrasiLib::builder()
    ///     .with_plugins(plugins)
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

    /// Gives DrasiLib the component type `C`, so that a definition can name its
    /// kind (`C::KIND`). Call it once for each type.
    ///
    /// It adds to the kinds that the other methods give, whatever the order of
    /// the calls. [`build`](Self::build) refuses a kind that is registered
    /// twice, and a type that cannot be used, such as one whose kind is not
    /// `<publisher>.<role>/<name>`. The example of [`DrasiLibBuilder`] uses it.
    pub fn with_component<C: contract::Component>(mut self) -> Self {
        let component = contract::ComponentType::of::<C>();
        let component = component.map(|component| (component, None));
        self.component_types.push((C::KIND, component));
        self
    }

    /// The same as [`Self::with_component`], for a type whose objects need something
    /// that only the program has: `build` makes them, in the place of `C::build`. It
    /// gets the settings of the definition. DrasiLib calls it for each component of the
    /// kind, and again when it builds an object again.
    ///
    /// ```
    /// use drasi_lib::{contract::prelude::*, DrasiLib};
    ///
    /// /// The settings.
    /// #[derive(Settings)]
    /// pub struct EmailSettings {
    ///     /// Who gets the mails.
    ///     to: String,
    /// }
    ///
    /// /// Sends a mail for each change.
    /// pub struct Email {
    ///     settings: EmailSettings,
    ///     client: std::sync::Arc<MailClient>,
    /// }
    ///
    /// # pub struct MailClient;
    /// # impl MailClient { async fn send(&self, _to: &str, _what: &str) -> Result<()> { Ok(()) } }
    /// #[component("example/email")]
    /// impl Reaction for Email {
    ///     type Settings = EmailSettings;
    ///
    ///     fn ports(_: &EmailSettings, ports: &mut Ports) -> Result<()> {
    ///         ports.input("in");
    ///         Ok(())
    ///     }
    ///
    ///     fn build(_: EmailSettings, _: &Build) -> Result<Self> {
    ///         Err(Error::permanent("only a program with a mail client builds this"))
    ///     }
    ///
    ///     async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
    ///         for change in record.changes() {
    ///             self.client.send(&self.settings.to, change.id()).await?;
    ///         }
    ///         Ok(())
    ///     }
    /// }
    ///
    /// # let client = std::sync::Arc::new(MailClient);
    /// let builder = DrasiLib::builder().with_component_fn::<Email>(move |settings, _| {
    ///     Ok(Email { settings, client: client.clone() })
    /// });
    /// # let _ = builder;
    /// ```
    pub fn with_component_fn<C: contract::Component>(
        mut self,
        build: impl Fn(C::Settings, &contract::Build) -> contract::Result<C> + Send + Sync + 'static,
    ) -> Self {
        let code: Arc<dyn Builds> = Arc::new(ByFunction::<C, _>::new(build));
        let component = contract::ComponentType::of::<C>();
        let component = component.map(|component| (component, Some(code)));
        self.component_types.push((C::KIND, component));
        self
    }

    /// Sets the store that keeps the accepted desired configuration.
    ///
    /// Default: the instance's private memory store. A store that requires
    /// reconstructible definitions (a persistent store) restores its
    /// definitions at build and refuses an object that the program built
    /// ([`Entry::object`](crate::Entry::object)); seed it with a definition ([`Self::with_definition`]) or apply one
    /// with [`DrasiLib::apply`] instead.
    pub fn with_configuration_store(
        mut self,
        store: Arc<dyn crate::management::ConfigurationStore>,
    ) -> Self {
        self.management.get_or_insert_with(Default::default).store = Some(store);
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

    /// Returns a builder with default settings; same as [`DrasiLib::builder`].
    pub fn new() -> Self {
        Self {
            management: None,
            telemetry: crate::observability::TelemetryOptions::default(),
            component_logging: None,
            allow_external_component_ids: None,
            server_id: None,
            limits: Default::default(),
            retry_limit: None,
            state_stores: HashMap::new(),
            graph_clock: None,
            definition: None,
            temporary_directory: None,
            program: Program::default(),
            component_types: Vec::new(),
            plugins: None,
            added: Vec::new(),
            graph: None,
            supplied: Vec::new(),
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
    /// subscriber creates a runtime ([`crate::observability::ComponentLogRuntime::new`], for example
    /// with the policy [`crate::observability::LogPolicy::from_env`]) and attaches its layer to the
    /// host subscriber before building.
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

    /// The Graph Time follows this clock forward, and never back: it is the latest time that
    /// the clock has said. Without this it is the time of the system.
    ///
    /// The Graph Time is what a component reads with `step.graph_time()`, when a notice is
    /// due, how long a join waits for an input that lags, and the time of a change that says
    /// none. While the clock stands still, none of these goes on. A change of the clock is
    /// seen when something happens in the graph, at [`DrasiLib::idle`], and within a second
    /// otherwise. The time limits of the hooks and the retries of the graph follow the time
    /// of the system.
    ///
    /// The ids of the records begin at the time of the clock when this process makes the
    /// graph (C9). A clock that says the same time when the program begins again gives two
    /// records one id, so a program whose ids an outside system keeps gives a clock that
    /// has gone on.
    ///
    /// The clock is read often, so it must be fast, and it must not call this instance.
    ///
    /// ```
    /// use std::sync::{atomic::{AtomicU64, Ordering::SeqCst}, Arc};
    ///
    /// use drasi_lib::{contract::GraphTime, DrasiLib};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> drasi_lib::Result<()> {
    /// let time = Arc::new(AtomicU64::new(1_577_836_800_000));
    /// let read = time.clone();
    /// let core = DrasiLib::builder()
    ///     .with_graph_clock(Arc::new(move || GraphTime::from_millis(read.load(SeqCst))))
    ///     .build()
    ///     .await?;
    /// time.fetch_add(60_000, SeqCst); // A minute has passed in the graph.
    /// # core.shutdown().await.result
    /// # }
    /// ```
    pub fn with_graph_clock(mut self, clock: crate::GraphClock) -> Self {
        self.graph_clock = Some(clock);
        self
    }

    /// How many times the graph tries a component that failed again by itself in this process;
    /// zero for never. It wins over `instance.retryLimit` of the definition, and over the default
    /// of 5 where the definition says nothing.
    ///
    /// The number is not stored and not exported, and it is no change of the configuration: the
    /// definition keeps its own, and the next process without this call uses that one. Components
    /// of an isolation group run in a process of their own, which this call does not reach.
    ///
    /// ```
    /// use drasi_lib::DrasiLib;
    ///
    /// # #[tokio::main]
    /// # async fn main() -> drasi_lib::Result<()> {
    /// let core = DrasiLib::builder().with_retry_limit(0).build().await?;
    /// assert_eq!(core.settings().retry_limit, Some(0));
    /// # core.shutdown().await.result
    /// # }
    /// ```
    pub fn with_retry_limit(mut self, limit: u32) -> Self {
        self.retry_limit = Some(limit);
        self
    }

    /// Supplies the object of a state store that the definition declares.
    ///
    /// The definition has to name the store too, with the kind
    /// `drasi.state-store/application`: `stateStores: {rocks: {kind:
    /// drasi.state-store/application}}`. This call alone declares none, and
    /// `build` refuses a configuration with such a store that nobody supplies.
    /// A query selects the store by its name with its `stateStore`
    /// ([`Query::state_store`]), and a logged graph with the `stateStore` of
    /// `graph`. Each query uses its own namespace of the provider, scoped by
    /// instance, graph and query.
    ///
    /// State stores are static-only plugins: the host constructs the
    /// provider from a provider plugin's factory (for example
    /// `drasi_state_store_rocksdb::provider::plugin()`, through the Host SDK's
    /// provider registry) or directly. This one goes ahead of a host resolver
    /// that supplies the same name
    /// ([`ManagementResourceResolver::application_stores`](crate::management::ManagementResourceResolver::application_stores)).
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
    ///     .with_definition_yaml(
    ///         "version: 1\nstateStores:\n  rocks: {kind: drasi.state-store/application}\n",
    ///     )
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

    /// Builds and initializes the instance.
    ///
    /// Validates the settings, installs logging, opens the configuration store
    /// and accepts the definition. The instance is
    /// stopped: call [`DrasiLib::start`] to begin processing.
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidConfig`] if the definition or the telemetry
    ///   settings are invalid, or a timeout is zero or unrepresentable.
    /// * [`DrasiError::InvalidState`] if the component logging runtime is
    ///   closed or the default logging service cannot be installed.
    /// * An error if opening the configuration store fails.
    pub async fn build(self) -> Result<DrasiLib> {
        let mut builder = self;
        let plugins = builder.plugins.take().transpose()?;
        let mut management = builder.management.take().unwrap_or_default();
        let mut providers = crate::definition::ProviderRegistry::default();
        if let Some(parts) = plugins {
            management.component_types = parts.component_types;
            management.resources = parts.resources;
            providers = parts.providers;
        }
        let definition = builder
            .definition
            .take()
            .map(DefinitionSource::load)
            .transpose()?;
        let definition = entries::merge(definition, std::mem::take(&mut builder.added))
            .map_err(definition_error)?;
        let definition =
            graph::merge(definition, builder.graph.take()).map_err(definition_error)?;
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
        for (kind, component) in builder.program.kinds() {
            register_component_type(&mut management.component_types, kind, component)?;
        }
        for (kind, component) in std::mem::take(&mut builder.component_types) {
            register_component_type(&mut management.component_types, kind, component)?;
        }
        let store = management
            .store
            .get_or_insert_with(
                || Arc::new(crate::management::memory::MemoryConfigStore::default()),
            )
            .clone();
        let graph = definition.as_ref().and_then(|it| it.graph.as_ref());
        let is_logged = crate::definition::is_logged(graph);
        for (place, object) in std::mem::take(&mut builder.supplied) {
            // A logged graph takes none after the build either, and says so itself (L5).
            if store.is_persistent() && !is_logged {
                return Err(definition_error(crate::definition::DefinitionError::single(
                    place,
                    "the program supplies its object, which the configuration store cannot keep; \
                     add it after the build, with `.ending_persistence()`. But a logged graph \
                     takes none: hand over a function of the program (`on_change`, \
                     `with_component_fn`), or write the kind of a registered type",
                )));
            }
            management
                .component_types
                .insert(object.component_type().clone())
                .map_err(anyhow::Error::from)?;
            management.supplied.push(object);
        }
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
            .with_configuration_store(store.is_persistent())
            .with_child_instances(management.isolation.is_some());
        if let Some(directory) = &builder.temporary_directory {
            host = host.with_temporary_directory(directory.clone());
        }
        for name in management.resources.application_stores() {
            host = host.with_application_store(name);
        }
        for name in management.application_stores.keys() {
            host = host.with_application_store(name.clone());
        }
        let opened = crate::management::seed::open(
            &store,
            &id,
            crate::management::seed::Seed {
                definition: definition.as_ref(),
                component_types: &management.component_types,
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
                    &management.component_types,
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
        management.program = builder.program.clone();
        management.temporary = crate::management::temporary::TemporaryStores {
            area: builder
                .temporary_directory
                .as_deref()
                .map(crate::management::temporary::TemporaryArea::new),
            providers,
        };
        builder.build_inner(management).await
    }

    /// Takes the instance settings from the stored `instance` (3.8). A call
    /// of the builder overrides its setting for this process only; the stored
    /// value stays as the definition said.
    fn apply_stored(&mut self, stored: Option<crate::definition::InstanceSettings>) -> Result<()> {
        let Some(stored) = stored else {
            return Ok(());
        };
        self.allow_external_component_ids = self
            .allow_external_component_ids
            .or(stored.allow_external_component_ids);
        if let Some(telemetry) = &stored.telemetry {
            let (settings, directives, limits) = stored_telemetry(telemetry)?;
            self.telemetry =
                std::mem::take(&mut self.telemetry).with_stored(Some(settings), directives, limits);
        }
        self.limits = stored;
        Ok(())
    }

    async fn build_inner(
        mut self,
        management: crate::management::ManagementOptions,
    ) -> Result<DrasiLib> {
        // Until the runtime owns it, a failed build closes the session it
        // opened.
        let prepared = self.runtime_settings();
        let RuntimeSettings {
            runtime_config,
            telemetry,
            logging,
        } = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return Err(close_session(&management, error).await),
        };
        crate::graph::runtime::build(
            runtime_config,
            crate::observability::RuntimeObservability {
                logging: Some(logging),
                telemetry,
            },
            management,
        )
        .await
    }

    /// The runtime configuration, telemetry and logging of the instance.
    fn runtime_settings(&mut self) -> Result<RuntimeSettings> {
        let limits = std::mem::take(&mut self.limits);
        let limit = |setting: Option<crate::definition::Setting<u64>>| {
            setting.and_then(|setting| setting.value().copied())
        };
        let runtime_config = RuntimeConfig {
            id: self
                .server_id
                .clone()
                .unwrap_or_else(crate::config::schema::default_instance_id),
            allow_external_component_ids: self.allow_external_component_ids.unwrap_or(false),
            state_stores: Arc::new(StateStores::new(std::mem::take(&mut self.state_stores))),
            activation_timeout_ms: limit(limits.activation_timeout_ms),
            startup_timeout_ms: limit(limits.startup_timeout_ms),
            shutdown_timeout_ms: limit(limits.shutdown_timeout_ms),
            construction_timeout_ms: limit(limits.construction_timeout_ms),
            resource_construction_timeout_ms: limit(limits.resource_construction_timeout_ms),
            cleanup_timeout_ms: limit(limits.cleanup_timeout_ms),
            retry_limit: self.retry_limit.or_else(|| {
                let setting = limits.retry_limit;
                setting.and_then(|setting| setting.value().copied())
            }),
            change_time_limit_ms: limit(limits.change_time_limit_ms),
            graph_clock: self.graph_clock.take(),
        };
        runtime_config.validate()?;
        let runtime_config = Arc::new(runtime_config);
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
        })
    }
}

/// The runtime configuration, telemetry and logging a build prepares.
struct RuntimeSettings {
    runtime_config: Arc<crate::config::RuntimeConfig>,
    telemetry: crate::observability::GraphTelemetry,
    logging: crate::observability::ComponentLogRuntime,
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
// Tests
// ============================================================================

#[cfg(test)]
mod tests;
