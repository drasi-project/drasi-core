// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Whether a configuration can work in this process (5.5).
//!
//! What a component is comes from its component type alone: its ports, its needs and what
//! a change loses. The compiler asks the type when it compiles an entry, and the graph asks
//! it again at each build (`TypeDescription::unmet_needs`),
//! so nothing is matched here at a connection or at a slot. This module checks what a type
//! cannot answer: the rules that the kind of a store or a provider has for its settings
//! (R7), and what a component needs of its scope (M1.j to M1.n): the secret store that its
//! settings read, and what `isolation` and the configuration store ask of the host
//! ([`HostFacts`]). It also checks the one choice for the whole graph against the instance
//! (M1, T4).
//!
//! [`check_configuration`] is check point 1: it checks the whole proposed state before it
//! is stored. [`check_creation`] and `check_build` are check point 2: a start and each
//! build of a component.

mod host;
mod locate;

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::{Capability, ConfigurationRefusal};

pub use host::HostFacts;

use super::compile::{another_graph, for_check, is_logged, naming_references, ResolvedReference};
use super::error::Location;
use super::registry::ProviderRegistry;
use super::{is_application_kind, DefinitionError, DefinitionIssue, ResourceRole, RoleSection};
use crate::graph::{self as g, ComponentTypeRegistry};
use crate::management::DesiredInstance;

/// What a configuration is checked against.
#[derive(Clone, Copy)]
pub struct CheckContext<'a> {
    /// The registered component types.
    pub component_types: &'a ComponentTypeRegistry,
    /// The provider factories the host offers.
    pub providers: &'a ProviderRegistry,
    /// What the host contributes to the environment.
    pub host: &'a HostFacts,
    /// The state before the change: a component it already has, unchanged,
    /// is not asked again for its own rules (R7), and its `graph` stays (M1). None when the
    /// instance has no configuration yet.
    pub current: Option<&'a DesiredInstance>,
    /// For a host's change of its own components (4.7): the owner, whose
    /// entries are written under `put`.
    pub(crate) owner: Option<&'a str>,
}

impl<'a> CheckContext<'a> {
    /// A context with these component types, provider factories and host facts,
    /// and no current state.
    pub fn new(
        component_types: &'a ComponentTypeRegistry,
        providers: &'a ProviderRegistry,
        host: &'a HostFacts,
    ) -> Self {
        Self {
            component_types,
            providers,
            host,
            current: None,
            owner: None,
        }
    }

    /// The state before the change.
    pub fn with_current(mut self, current: &'a DesiredInstance) -> Self {
        self.current = Some(current);
        self
    }

    /// A host's change of its own components (4.7).
    pub(crate) fn with_owner(mut self, owner: Option<&'a str>) -> Self {
        self.owner = owner;
        self
    }
}

/// Check point 1 (configuration): checks the whole proposed state `desired`. Nothing that
/// fails is stored.
///
/// # Errors
///
/// Returns every problem, each at the field that asks for what is missing and naming its
/// rule.
pub fn check_configuration(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
) -> Result<(), DefinitionError> {
    let issues = refusals(desired, context);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DefinitionError { issues })
    }
}

/// Check point 2 (creation): the stored state `desired` checked again with
/// this run's values and this process's facts (its configuration store, its
/// temporary directory and its child instances), before it is reconciled.
///
/// Returns the problems that refuse the start, those of no component in
/// particular (`Err`), else the components that do not fit, each with its
/// problems: they are not created, and the rest start.
///
/// # Errors
///
/// Returns the instance-wide problems.
pub fn check_creation(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
) -> Result<BTreeMap<g::ComponentId, Vec<DefinitionIssue>>, DefinitionError> {
    let mut check = Check::new(desired, context);
    check.run();
    let mut failed: BTreeMap<g::ComponentId, Vec<DefinitionIssue>> = BTreeMap::new();
    let mut instance = Vec::new();
    for (owner, issue) in check.issues {
        match owner {
            Some(id) => failed.entry(id).or_default().push(issue),
            None => instance.push(issue),
        }
    }
    if instance.is_empty() {
        Ok(failed)
    } else {
        instance.sort_by(|left, right| left.location.cmp(&right.location));
        instance.dedup();
        Err(DefinitionError { issues: instance })
    }
}

/// Check point 2 at one build of `component` (5.5): what it needs of its scope against
/// what this process provides there. What its type needs, the graph asks the type.
///
/// # Errors
///
/// Returns every problem, each naming its rule.
pub(crate) fn check_build(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
    component: &g::ComponentId,
) -> anyhow::Result<()> {
    let mut components = desired.topology.components.iter();
    let Some(stored) = components.find(|candidate| candidate.descriptor.id() == component) else {
        return Ok(());
    };
    let mut check = Check::new(desired, context);
    check.providers();
    check.isolation(stored);
    check.secrets(stored);
    let problems: Vec<String> = check
        .issues
        .into_iter()
        .map(|(_, issue)| issue.to_string())
        .collect();
    anyhow::ensure!(problems.is_empty(), "{}", problems.join("; "));
    Ok(())
}

/// The problems of `desired` at check point 1, sorted by location.
pub(crate) fn refusals(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
) -> Vec<DefinitionIssue> {
    let mut check = Check::new(desired, context);
    check.run();
    let mut issues: Vec<DefinitionIssue> =
        check.issues.into_iter().map(|(_, issue)| issue).collect();
    issues.sort_by(|left, right| {
        (&left.location, &left.message).cmp(&(&right.location, &right.message))
    });
    issues.dedup();
    issues
}

/// The scope a component sees (§2.7).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Scope {
    /// The author's scope.
    Author,
    /// A host owner's scope: the author's plus the owner's own providers.
    Owner(String),
    /// An isolation group's scope: the parent's declared stores and
    /// providers, without application objects or host-owned providers.
    Group(String),
}

impl Scope {
    /// Whether the declared store or provider `provider` is in this scope.
    pub(crate) fn sees(&self, provider: &crate::management::DesiredProvider) -> bool {
        match self {
            Self::Author => provider.owner.is_none(),
            Self::Owner(owner) => {
                provider.owner.is_none() || provider.owner.as_ref() == Some(owner)
            }
            Self::Group(_) => provider.owner.is_none() && !is_application_kind(&provider.kind),
        }
    }
}

/// What the secret stores and identity providers of a configuration give the
/// scope `scope` (`graph_topology.qnt`, `environment`, T2): `secrets` when a
/// declared secret store is in the scope, `identity` when a declared identity
/// provider is, and each for a resource of that purpose that no declared
/// store or provider gives (one the program gave through the graph's own
/// interface). The `configuration` resource
/// ([`super::CONFIGURATION_RESOURCE`]), which `${env:...}` values read,
/// holds the instance's own settings: it is no secret store, and gives
/// nothing.
///
/// The one answer to "does this scope have `secrets` / `identity`": the check at a build
/// takes it, and a group's share keeps the stores and providers it counts
/// ([`crate::management::isolation::share`]).
pub(crate) fn scope_resources(
    scope: &Scope,
    providers: &[crate::management::DesiredProvider],
    resources: &[g::ResourceSpecification],
) -> BTreeSet<Capability> {
    let capability = |role: ResourceRole| match role {
        ResourceRole::SecretStore => Some(Capability::Secrets),
        ResourceRole::IdentityProvider => Some(Capability::Identity),
        ResourceRole::StateStore => None,
    };
    let mut provided: BTreeSet<Capability> = providers
        .iter()
        .filter(|provider| scope.sees(provider))
        .filter_map(|provider| capability(provider.role))
        .collect();
    let declared: BTreeSet<g::ResourceId> = providers
        .iter()
        .filter_map(|provider| crate::management::provider_resource(provider.role, &provider.name))
        .collect();
    for resource in resources {
        if declared.contains(&resource.id) || resource.id.as_str() == super::CONFIGURATION_RESOURCE
        {
            continue;
        }
        match resource.purpose {
            g::ResourcePurpose::SecretStore => {
                provided.insert(Capability::Secrets);
            }
            g::ResourcePurpose::Identity => {
                provided.insert(Capability::Identity);
            }
            _ => {}
        }
    }
    provided
}

struct Check<'d, 'c> {
    desired: &'d DesiredInstance,
    context: &'c CheckContext<'c>,
    issues: Vec<(Option<g::ComponentId>, DefinitionIssue)>,
}

impl<'d, 'c> Check<'d, 'c> {
    fn new(desired: &'d DesiredInstance, context: &'c CheckContext<'c>) -> Self {
        Self {
            desired,
            context,
            issues: Vec::new(),
        }
    }

    fn issue(
        &mut self,
        component: Option<&g::ComponentId>,
        location: &Location,
        message: impl Into<String>,
    ) {
        self.issues.push((
            component.cloned(),
            DefinitionIssue::new(location.as_str(), message),
        ));
    }

    fn run(&mut self) {
        self.graph();
        self.providers();
        self.temporary_stores();
        for component in &self.desired.topology.components {
            self.settings(component);
            self.isolation(component);
            self.reconstruction(component);
        }
    }

    /// The one choice for the whole graph: the instance keeps the one that it has, and a
    /// logged graph needs an instance that keeps its configuration, which has the IDs of the
    /// components whose data is in the log.
    fn graph(&mut self) {
        let is_logged = is_logged(self.desired.graph.as_ref());
        let host = self.context.host;
        let kind = Location::root().key("graph").key("kind");
        // So no host gets a memory graph where it asked for a logged one. This is the only
        // place that refuses it. Step 16 of stage 7 of the overhaul
        // (`lib/spec/overhaul/plan.md`), which makes the logged graph run, takes it out.
        if is_logged && !host.may_log() {
            let message = "a logged graph is not built yet: `kind: memory` is what runs";
            return self.issue(None, &kind, message);
        }
        if let Some(current) = self.context.current {
            let issues = another_graph(self.desired, current);
            self.issues.extend(issues.into_iter().map(|it| (None, it)));
        } else if is_logged && !host.keeps_the_ids() {
            self.issue(
                None,
                &kind,
                "a logged graph needs an instance that keeps its configuration: this one has it \
                 in memory, so each start gives the components new IDs, and the graph would \
                 erase the log, where their data has the old ones. Give the builder a store that \
                 keeps it (`with_configuration_store`), or write `kind: memory`",
            );
        }
    }

    /// The rules that the kind of each declared store, secret store and identity provider
    /// has for its settings (R7), and the declaration of a store.
    fn providers(&mut self) {
        let descriptors = self.context.providers.descriptors();
        let mut refused = Vec::new();
        for provider in &self.desired.providers {
            self.check_provider(provider, &descriptors, &mut refused);
        }
        for (location, message) in refused {
            self.issue(None, &location, message);
        }
    }

    /// Asks the kind of a provider that a factory builds, with the values resolved now, for
    /// its own rules ([`super::ProviderDescriptor::validate`]) and, for a store, for what it
    /// provides. Nothing is asked for a provider that no registered factory builds, or with a
    /// value unknown until it is built. A refusal of the configuration goes to `refused` at
    /// the setting it names, or at `config` (none for one named at a secret, whose value is a
    /// placeholder now); any other error is a defect of the kind, at `kind`.
    fn check_provider(
        &self,
        provider: &crate::management::DesiredProvider,
        descriptors: &[super::ProviderDescriptor],
        refused: &mut Vec<(Location, String)>,
    ) {
        let descriptor = descriptors.iter().find(|descriptor| {
            descriptor.role == provider.role
                && descriptor.implementation.name.as_ref() == provider.kind
                && provider
                    .version
                    .as_deref()
                    .is_none_or(|version| descriptor.implementation.version.as_ref() == version)
        });
        let Some(descriptor) = descriptor else {
            return;
        };
        let configuration = provider.config.clone().unwrap_or_default();
        let checked = for_check(&configuration, &descriptor.configuration);
        if checked.incomplete {
            return;
        }
        let values = serde_json::Value::Object(
            checked
                .values
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
        );
        let answer = descriptor.validate(&values).and_then(|()| {
            if provider.role == ResourceRole::StateStore {
                descriptor.claims(&values)?;
            }
            Ok(())
        });
        let Err(error) = answer else {
            return;
        };
        let location = Location::root()
            .key(provider.role.section())
            .key(&provider.name);
        match ConfigurationRefusal::of(&error) {
            Some(refusal)
                if !crate::graph::refused_at_placeholder(refusal, &checked.unresolved) =>
            {
                let config = location.key("config");
                let at = match &refusal.field {
                    Some(field) => config.key(field),
                    None => config,
                };
                refused.push((at, format!("{} [R7]", message(refusal, &checked.resolved))));
            }
            Some(_) => {}
            None => refused.push((
                location.key("kind"),
                format!(
                    "the kind's declaration is defective: {chain_error}",
                    chain_error = drasi_contracts::ErrorChain(&error)
                ),
            )),
        }
    }

    /// A temporary store needs the temporary directory of the host (M1.m).
    fn temporary_stores(&mut self) {
        if self.context.host.temporary_directory.is_some() {
            return;
        }
        let providers = self.desired.providers.iter();
        for provider in providers.filter(|provider| provider.temporary == Some(true)) {
            self.issue(
                None,
                &Location::root()
                    .key(provider.role.section())
                    .key(&provider.name)
                    .key("temporary"),
                "a temporary store requires `temporaryStorage` of the instance [M1.m]; the \
                 program gave no temporary directory: give one \
                 (`DrasiLibBuilder::with_temporary_directory`), or name a store that is not \
                 temporary",
            );
        }
    }

    // --- Components ------------------------------------------------------

    /// Asks the type of a component that the change adds or updates for its ports, with the
    /// values resolved now: what it refuses is its own rule (R7). A state that was not
    /// compiled from a definition, such as a restored snapshot, is asked only here.
    fn settings(&mut self, component: &g::DesiredComponent) {
        let id = component.descriptor.id();
        let unchanged = self.context.current.is_some_and(|current| {
            let mut before = current.topology.components.iter();
            before.any(|before| {
                before.descriptor.id() == id && before.construction == component.construction
            })
        });
        let g::ComponentConstruction::Factory(specification) = &component.construction else {
            return;
        };
        let component_type = self
            .context
            .component_types
            .get(&specification.implementation);
        let Some(component_type) = component_type.filter(|_| !unchanged) else {
            return;
        };
        let schema = &component_type.descriptor().configuration;
        let checked = for_check(&specification.configuration, schema);
        // A value unknown until the component is built is checked then.
        if checked.incomplete {
            return;
        }
        let Err(error) = component_type.ports(specification) else {
            return;
        };
        let entry = self.locate_component(component);
        // Settings that do not fit their type are named one by one, below the entry.
        if let Some(refused) = error.downcast_ref::<DefinitionError>() {
            for issue in &refused.issues {
                let message = format!("{} [R7]", issue.message);
                self.issue(Some(id), &entry.key(&issue.location), message);
            }
            return;
        }
        let refusal = ConfigurationRefusal::from_error(&error);
        if crate::graph::refused_at_placeholder(&refusal, &checked.unresolved) {
            return;
        }
        let config = entry.key("config");
        let at = match &refusal.field {
            Some(field) => config.key(field),
            None => config,
        };
        let message = format!("{} [R7]", message(&refusal, &checked.resolved));
        self.issue(Some(id), &at, message);
    }

    /// A component with `isolation` needs a host that runs child instances (M1.n) and that
    /// gives them a temporary directory (M1.m).
    fn isolation(&mut self, component: &g::DesiredComponent) {
        let id = component.descriptor.id();
        let configuration = &self.desired.configuration;
        if configuration.isolation(id).is_none() || configuration.origin(id).is_some() {
            return;
        }
        let host = self.context.host;
        let missing = [
            (
                !host.child_instances,
                "`childInstanceIsolation` [M1.n]; this host does not run child instances",
            ),
            (
                host.temporary_directory.is_none(),
                "`temporaryStorage` [M1.m]; the program gave no temporary directory \
                 (`DrasiLibBuilder::with_temporary_directory`)",
            ),
        ];
        let at = self.locate_component(component).key("isolation");
        for (_, needs) in missing.iter().filter(|(missing, _)| *missing) {
            let name = &component.name;
            let message = format!("`{name}` runs in a child instance and requires {needs}");
            self.issue(Some(id), &at, message);
        }
    }

    /// A persistent configuration store holds only components that the configuration can
    /// build again (M1.j).
    fn reconstruction(&mut self, component: &g::DesiredComponent) {
        let external = matches!(
            component.construction,
            g::ComponentConstruction::External { .. }
        );
        if !external || !self.context.host.persistent_configuration {
            return;
        }
        let at = self.locate_component(component);
        let message = format!(
            "persistent configuration requires reconstructible components [M1.j]; `{}` is an \
             object the program built, which the configuration cannot build again",
            component.name
        );
        self.issue(Some(component.descriptor.id()), &at, message);
    }

    /// The settings of a component that read a secret, in a scope without a secret store
    /// (M1.k). A request can declare one, so the component waits for it (T2): only a build
    /// that no such wait holds is refused.
    fn secrets(&mut self, component: &g::DesiredComponent) {
        let id = component.descriptor.id();
        let scope = self.scope_of(id);
        let topology = &self.desired.topology;
        let given = scope_resources(&scope, &self.desired.providers, &topology.resources);
        if given.contains(&Capability::Secrets) {
            return;
        }
        let missing = match &scope {
            Scope::Group(group) => format!(
                "isolation group `{group}` sees no secret store: declare one in the definition"
            ),
            _ => "this definition declares no secret store: declare one under `secretStores`"
                .to_owned(),
        };
        let entry = self.locate_component(component);
        for (at, _) in locate::secret_references(component, &entry) {
            let message = format!("`{}` requires `secrets` [M1.k]; {missing}", component.name);
            self.issue(Some(id), &at, message);
        }
    }

    fn scope_of(&self, id: &g::ComponentId) -> Scope {
        let configuration = &self.desired.configuration;
        if let Some(group) = configuration.isolation(id) {
            Scope::Group(group.to_owned())
        } else if let Some(owner) = configuration.owner(id) {
            Scope::Owner(owner.to_owned())
        } else {
            Scope::Author
        }
    }

    /// Where a component's entry is written: `<section>.<name>` (under
    /// `put` for a host's change of its own); a generated component at the
    /// field of the entry that asked for it.
    fn locate_component(&self, component: &g::DesiredComponent) -> Location {
        let id = component.descriptor.id();
        if let Some(origin) = self.desired.configuration.origin(id) {
            let mut components = self.desired.topology.components.iter();
            if let Some(owner) =
                components.find(|component| component.descriptor.id() == &origin.component)
            {
                return self.locate_component(owner).key(&origin.field);
            }
        }
        let mut location = Location::root();
        if let Some(owner) = self.context.owner {
            if self.desired.configuration.owner(id) == Some(owner) {
                location = location.key("put");
            }
        }
        location
            .key(RoleSection::of(component.role).key())
            .key(component.name.as_str())
    }
}

/// The refusal's message, naming the environment references resolved now
/// in the refused setting (every one, when it names none).
fn message(refusal: &ConfigurationRefusal, resolved: &[ResolvedReference]) -> String {
    naming_references(refusal.message.clone(), refusal.field.as_deref(), resolved)
}

#[cfg(test)]
mod tests;
