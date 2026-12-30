// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Compatibility: whether a configuration can work, decided from what kinds
//! and instances declare (5.5, design note "Compatibility of
//! configurations").
//!
//! Every requirement is asked of one provider, in one of three dimensions:
//! the connected producer's output and the connection (M1.a to M1.g, R4), the
//! resource bound to a slot (M1.h), or the environment of the component's
//! scope (M1.i to M1.n). The environment is derived from what the providers
//! in the proposed state publish and what the host contributes
//! ([`HostFacts`]); nothing is listed by hand. The relational rules R1 (no
//! activation cycle) and R7 (the plugin's own rules, through `declare`) are
//! checked here too; R2 to R6 where their facts are compiled.
//!
//! [`check_configuration`] is check point 1: it matches the **whole**
//! proposed state, so a one-entry merge that removes a provider refuses
//! every requirement that used it, at its place. The same pure functions of
//! `drasi-contracts` decide at creation (check point 2,
//! [`check_creation`]) and at binding (check point 3, in the graph).

mod host;
mod locate;

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::sync::MutexExt;
use drasi_contracts::{
    Capability, Claim, ConfigurationRefusal, Incompatibility, InstanceClaims, Rule, Site, Wait,
    WaitEdge,
};

pub use host::HostFacts;

use super::compile::{for_check, CheckedValues};
use super::error::Location;
use super::registry::ProviderRegistry;
use super::{is_application_kind, DefinitionError, DefinitionIssue, ResourceRole, RoleSection};
use crate::graph::{self as g, DeclareContext, FactoryRegistry};
use crate::management::DesiredInstance;

/// What a configuration is matched against.
#[derive(Clone, Copy)]
pub struct CheckContext<'a> {
    /// The registered component factories.
    pub factories: &'a FactoryRegistry,
    /// The provider factories the host offers.
    pub providers: &'a ProviderRegistry,
    /// What the host contributes to the environment.
    pub host: &'a HostFacts,
    /// The state before the change: a component it already has, unchanged,
    /// is not asked again for its own rules (R7).
    pub current: Option<&'a DesiredInstance>,
    /// For a host's change of its own components (4.7): the owner, whose
    /// entries are written under `put`.
    pub(crate) owner: Option<&'a str>,
    /// The declarations factories already gave, reused when a factory would
    /// be asked again with the same values.
    pub(crate) declarations: Option<&'a Declarations>,
    /// Actual claims when a resource's stored recipe cannot describe them.
    pub(crate) resources: Option<&'a BTreeMap<g::ResourceId, Vec<Claim>>>,
}

/// The declarations factories gave, by everything each was asked with: a
/// factory's declaration is a function of those, so a check that asks again
/// with the same values (an unchanged component, a preview followed by its
/// apply) reuses it.
#[derive(Default)]
pub(crate) struct Declarations(
    std::sync::Mutex<BTreeMap<String, drasi_contracts::InstanceDeclaration>>,
);

impl Declarations {
    /// How many declarations are kept; at the limit every kept declaration
    /// is forgotten.
    const LIMIT: usize = 4096;

    fn get(&self, key: &str) -> Option<drasi_contracts::InstanceDeclaration> {
        self.0.lock_recover().get(key).cloned()
    }

    fn insert(&self, key: String, declaration: drasi_contracts::InstanceDeclaration) {
        let mut kept = self.0.lock_recover();
        if kept.len() >= Self::LIMIT {
            kept.clear();
        }
        kept.insert(key, declaration);
    }
}

impl<'a> CheckContext<'a> {
    /// A context with these factories, provider factories and host facts,
    /// and no current state.
    pub fn new(
        factories: &'a FactoryRegistry,
        providers: &'a ProviderRegistry,
        host: &'a HostFacts,
    ) -> Self {
        Self {
            factories,
            providers,
            host,
            current: None,
            owner: None,
            declarations: None,
            resources: None,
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

    /// Reuses and keeps the declarations in `declarations`.
    pub(crate) fn with_declarations(mut self, declarations: &'a Declarations) -> Self {
        self.declarations = Some(declarations);
        self
    }

    pub(crate) fn with_resources(
        mut self,
        resources: &'a BTreeMap<g::ResourceId, Vec<Claim>>,
    ) -> Self {
        self.resources = Some(resources);
        self
    }
}

/// Check point 1 (configuration): matches every requirement of the whole
/// proposed state `desired`, in all three dimensions, and asks the factory of
/// each component the change adds or updates for its declaration with the
/// values resolved now (R7). Nothing that fails is stored.
///
/// # Errors
///
/// Returns every unmet requirement, each at the field that asks for it and
/// naming its rule.
pub fn check_configuration(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
) -> Result<(), DefinitionError> {
    let issues = refusals(desired, context, CheckPoint::Configuration);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DefinitionError { issues })
    }
}

/// The refusal of a durable journal whose store does not provide
/// `indexedState` (M1.h).
const JOURNAL_REQUIRES_INDEXED_STATE: &str =
    "a durable journal is kept in its store's indexes and requires `indexedState` of its store \
     [M1.h]; the store provides none: name a store that provides `indexedState`";

/// Check point 2 (creation): the stored state `desired` matched again with
/// this run's values and this process's facts (its configuration store, its
/// temporary directory, its child instances and the application objects the
/// program supplies), before it is reconciled.
///
/// Returns the problems that refuse the start, those of no component in
/// particular (`Err`), else the components that do not match, each with its
/// problems: they are not created, and the rest start.
///
/// # Errors
///
/// Returns the instance-wide problems.
pub fn check_creation(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
) -> Result<BTreeMap<g::ComponentId, Vec<DefinitionIssue>>, DefinitionError> {
    let mut matcher = Matcher::new(desired, context, CheckPoint::Creation);
    matcher.run();
    let mut failed: BTreeMap<g::ComponentId, Vec<DefinitionIssue>> = BTreeMap::new();
    let mut instance = Vec::new();
    for (owner, issue) in matcher.issues {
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

/// Check point 2 at one build of `component` (5.5): its declaration for
/// this build, `declared`, matched against what this process provides in its
/// scope. Its slots are matched by the graph against the resources it binds,
/// and its connections when they are bound.
///
/// # Errors
///
/// Returns every unmet requirement, each naming its rule.
pub(crate) fn check_build(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
    component: &g::ComponentId,
    declared: &drasi_contracts::InstanceDeclaration,
) -> anyhow::Result<()> {
    let Some(stored) = desired
        .topology
        .components
        .iter()
        .find(|candidate| candidate.descriptor.id() == component)
    else {
        return Ok(());
    };
    let mut matcher = Matcher::new(desired, context, CheckPoint::Creation);
    matcher.providers();
    matcher.environments();
    let by_id: BTreeMap<&g::ComponentId, &g::DesiredComponent> = desired
        .topology
        .components
        .iter()
        .map(|candidate| (candidate.descriptor.id(), candidate))
        .collect();
    let (location, generated) = matcher.locate_component(stored, &by_id);
    let known = Known {
        component: stored,
        location,
        generated,
        declared: Some(declared.clone()),
        lists_starting_state: false,
        changed: false,
        scope: matcher.scope_of(component),
        authored_id: desired
            .configuration
            .components
            .get(component)
            .is_some_and(|record| record.authored_ids.contains(component)),
        checked: None,
    };
    matcher.known.insert(component.clone(), known);
    matcher.build_only = true;
    matcher.scope(component);
    let problems: Vec<String> = matcher
        .issues
        .into_iter()
        .map(|(_, issue)| issue.to_string())
        .collect();
    anyhow::ensure!(problems.is_empty(), "{}", problems.join("; "));
    Ok(())
}

/// The declaration of the stored component `id`, with the values resolved
/// now and what its bound resources provide; `None` when it cannot be known
/// now.
pub(crate) fn stored_declaration(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
    id: &g::ComponentId,
) -> Option<drasi_contracts::InstanceDeclaration> {
    let component = desired
        .topology
        .components
        .iter()
        .find(|candidate| candidate.descriptor.id() == id)?;
    let g::ComponentConstruction::Factory(specification) = &component.construction else {
        return None;
    };
    let factory = context.factories.get(&specification.implementation)?;
    let mut matcher = Matcher::new(desired, context, CheckPoint::Configuration);
    matcher.providers();
    let mut known = Known {
        component,
        location: Location::root(),
        generated: None,
        declared: None,
        lists_starting_state: false,
        changed: false,
        scope: Scope::Author,
        authored_id: false,
        checked: None,
    };
    matcher.declare_one(&mut known, specification, factory.as_ref());
    known.declared
}

/// The problems of `desired` at a check point, sorted by location.
pub(crate) fn refusals(
    desired: &DesiredInstance,
    context: &CheckContext<'_>,
    point: CheckPoint,
) -> Vec<DefinitionIssue> {
    let mut matcher = Matcher::new(desired, context, point);
    matcher.run();
    let mut issues: Vec<DefinitionIssue> =
        matcher.issues.into_iter().map(|(_, issue)| issue).collect();
    issues.sort_by(|left, right| {
        (&left.location, &left.message).cmp(&(&right.location, &right.message))
    });
    issues.dedup();
    issues
}

/// Which check point is matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckPoint {
    /// Before anything is stored.
    Configuration,
    /// At a start, before the stored state is reconciled.
    Creation,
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
    /// The scope of a component that runs in isolation group `group`, else
    /// of one that host `owner` owns, else the author's.
    pub(crate) fn of(group: Option<&str>, owner: Option<&str>) -> Self {
        match (group, owner) {
            (Some(group), _) => Self::Group(group.to_owned()),
            (None, Some(owner)) => Self::Owner(owner.to_owned()),
            (None, None) => Self::Author,
        }
    }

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
/// The one answer to "does this scope have `secrets` / `identity`": the
/// check's environment of each scope and the compiler's waits
/// (`Compiler::scope_waits`) both take it, and a group's share keeps the
/// stores and providers it counts ([`crate::management::isolation::share`]).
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

/// What is known of one component at this check point.
struct Known<'d> {
    component: &'d g::DesiredComponent,
    /// Where its entry is written, or where the entry it was generated for
    /// asked for it.
    location: Location,
    /// The field of its entry under which a generated component was asked
    /// for; `None` for a declared component.
    generated: Option<String>,
    /// Its claims, with what the laws imply, and its relational facts; `None`
    /// when they cannot be known at this check point (a reference resolved
    /// only when it is built, an unregistered kind, an opaque object).
    declared: Option<drasi_contracts::InstanceDeclaration>,
    /// Whether its kind's lists mention `startingState`: a kind that does
    /// not say whether its outputs give starting state gives it on each
    /// output with a state lane.
    lists_starting_state: bool,
    /// Whether the change adds or updates it.
    changed: bool,
    scope: Scope,
    /// Whether an author wrote its `id`.
    authored_id: bool,
    /// The configuration values resolved now, when known.
    checked: Option<CheckedValues>,
}

struct Matcher<'d, 'c> {
    desired: &'d DesiredInstance,
    context: &'c CheckContext<'c>,
    /// Which check point is matching: at creation every component is
    /// declared again with this run's values.
    point: CheckPoint,
    known: BTreeMap<g::ComponentId, Known<'d>>,
    /// What each declared store, secret store and identity provider provides
    /// and requires, by name; `None` when it is not known yet.
    providers: BTreeMap<String, Option<InstanceClaims>>,
    resources: std::cell::RefCell<BTreeMap<g::ResourceId, Option<Vec<Claim>>>>,
    environments: BTreeMap<Scope, BTreeSet<Capability>>,
    issues: Vec<(Option<g::ComponentId>, DefinitionIssue)>,
    /// At a build, stable IDs and reconstruction are not matched again:
    /// they depend on the configuration store, which matched them when the
    /// state was configured and when this process started, and a component
    /// the program builds through the low-level API has the ID the program
    /// gave it.
    build_only: bool,
}

impl<'d, 'c> Matcher<'d, 'c> {
    fn new(desired: &'d DesiredInstance, context: &'c CheckContext<'c>, point: CheckPoint) -> Self {
        Self {
            desired,
            context,
            point,
            known: BTreeMap::new(),
            providers: BTreeMap::new(),
            resources: Default::default(),
            environments: BTreeMap::new(),
            issues: Vec::new(),
            build_only: false,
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
        self.providers();
        self.environments();
        self.stores();
        self.declare();
        self.kinds();
        for id in self.known.keys().cloned().collect::<Vec<_>>() {
            self.inputs(&id);
            self.channels(&id);
            self.bootstraps(&id);
            self.slots(&id);
            self.scope(&id);
        }
        self.subscribers();
        self.recovery();
        self.activation();
    }

    // --- Providers and the environment -----------------------------------

    /// What each declared store, secret store and identity provider
    /// provides: a secret store `secrets`, an identity provider `identity`, a
    /// store what its kind declares for its configuration (a temporary store
    /// the same without `persistence`, the `memory` store its two storage
    /// services), an application store what its supplied object declares.
    fn providers(&mut self) {
        let descriptors = self.context.providers.descriptors();
        let mut refused = Vec::new();
        for provider in &self.desired.providers {
            let claims = match provider.role {
                ResourceRole::SecretStore | ResourceRole::IdentityProvider => {
                    // The kind's own rules, at the setting they name.
                    self.checked_provider(provider, &descriptors, &mut refused, |_, _| Ok(()));
                    let capability = if provider.role == ResourceRole::SecretStore {
                        Capability::Secrets
                    } else {
                        Capability::Identity
                    };
                    Some(InstanceClaims::new().providing(Claim::component(capability)))
                }
                ResourceRole::StateStore if provider.temporary == Some(true) => {
                    // A temporary store is removed at shutdown: whatever its
                    // kind provides, it does not provide `persistence`.
                    let mut provides = self
                        .store_claims(provider, &descriptors, &mut refused)
                        .map(|claims| claims.provides)
                        .unwrap_or_default();
                    provides.retain(|claim| claim.capability != Capability::Persistence);
                    Some(
                        InstanceClaims {
                            provides,
                            requires: Vec::new(),
                        }
                        .requiring(Claim::component(Capability::TemporaryStorage)),
                    )
                }
                ResourceRole::StateStore if provider.kind == super::MEMORY_STATE_STORE_KIND => {
                    Some(InstanceClaims {
                        provides: drasi_contracts::state_services().to_vec(),
                        requires: Vec::new(),
                    })
                }
                ResourceRole::StateStore if is_application_kind(&provider.kind) => self
                    .context
                    .host
                    .application_stores
                    .get(&provider.name)
                    .map(|claims| InstanceClaims {
                        provides: claims.clone(),
                        requires: Vec::new(),
                    }),
                ResourceRole::StateStore => self.store_claims(provider, &descriptors, &mut refused),
            };
            self.providers.insert(provider.name.clone(), claims);
        }
        for (location, message) in refused {
            self.issue(None, &location, message);
        }
    }

    /// What a store built by a provider factory provides for its
    /// configuration, resolved now: the factory's pure declaration, else what
    /// its kind always provides. A refusal of the configuration (see
    /// [`Self::checked_provider`]) leaves the store providing nothing.
    fn store_claims(
        &self,
        provider: &crate::management::DesiredProvider,
        descriptors: &[super::ProviderDescriptor],
        refused: &mut Vec<(Location, String)>,
    ) -> Option<InstanceClaims> {
        self.checked_provider(provider, descriptors, refused, |descriptor, values| {
            descriptor.claims(values)
        })
        .map(|provides| InstanceClaims {
            provides,
            requires: Vec::new(),
        })
    }

    /// The answer of `ask` for a provider a factory builds, from its kind's
    /// own rules ([`super::ProviderDescriptor::validate`]) and then `ask`,
    /// with values resolved now; none for a provider no registered factory
    /// builds, or with a value unknown until it is built. A refusal of the
    /// configuration goes to `refused` at the setting it names, or at
    /// `config` (none for one named at a secret, whose value is a
    /// placeholder now); any other error is a defect of the kind, at `kind`.
    fn checked_provider<T>(
        &self,
        provider: &crate::management::DesiredProvider,
        descriptors: &[super::ProviderDescriptor],
        refused: &mut Vec<(Location, String)>,
        ask: impl FnOnce(&super::ProviderDescriptor, &serde_json::Value) -> anyhow::Result<T>,
    ) -> Option<T> {
        let descriptor = descriptors.iter().find(|descriptor| {
            descriptor.role == provider.role
                && descriptor.implementation.name.as_ref() == provider.kind
                && provider
                    .version
                    .as_deref()
                    .is_none_or(|version| descriptor.implementation.version.as_ref() == version)
        })?;
        let configuration = provider.config.clone().unwrap_or_default();
        let checked = for_check(&configuration, &descriptor.configuration);
        if checked.incomplete {
            return None;
        }
        let values = serde_json::Value::Object(
            checked
                .values
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
        );
        let answer = descriptor
            .validate(&values)
            .and_then(|()| ask(descriptor, &values));
        match answer {
            Ok(answer) => Some(answer),
            Err(error) => {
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
                None
            }
        }
    }

    /// The environment of each scope: what the configuration store, DrasiLib's
    /// settings, the host facts and every provider in the scope provide.
    fn environments(&mut self) {
        let host = self.context.host;
        let base = [host.configuration_store.clone(), host.provided()];
        let mut scopes: BTreeSet<Scope> = BTreeSet::from([Scope::Author]);
        for component in &self.desired.topology.components {
            scopes.insert(self.scope_of(component.descriptor.id()));
        }
        for scope in scopes {
            // `secrets` and `identity` come from the one rule of
            // `scope_resources`; the stores in the scope give the rest.
            let stores = scope_resources(
                &scope,
                &self.desired.providers,
                &self.desired.topology.resources,
            )
            .into_iter()
            .fold(InstanceClaims::new(), |claims, capability| {
                claims.providing(Claim::component(capability))
            });
            let claims: Vec<InstanceClaims> = base
                .iter()
                .cloned()
                .chain([stores])
                .chain(self.desired.providers.iter().filter_map(|provider| {
                    (provider.role == ResourceRole::StateStore && scope.sees(provider))
                        .then(|| self.providers.get(&provider.name).cloned().flatten())
                        .flatten()
                }))
                .collect();
            self.environments
                .insert(scope, drasi_contracts::environment(&claims));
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

    fn environment(&self, scope: &Scope) -> BTreeSet<Capability> {
        self.environments.get(scope).cloned().unwrap_or_default()
    }

    /// What a resource provides, at itself: a store what its provider
    /// provides; a channel, journal, history, progress or delivery tracking
    /// what the store it is kept in provides; a secret store `secrets`, an
    /// identity provider `identity`. `None` when it is not known yet.
    fn resource_claims(&self, id: &g::ResourceId) -> Option<Vec<Claim>> {
        if let Some(known) = self.resources.borrow().get(id) {
            return known.clone();
        }
        // A cycle of dependencies provides nothing.
        self.resources
            .borrow_mut()
            .insert(id.clone(), Some(Vec::new()));
        let topology = &self.desired.topology;
        let stored = || -> Option<Vec<Claim>> {
            let dependencies = topology.resource_dependencies.get(id);
            let mut claims: Option<Vec<Claim>> = None;
            for dependency in dependencies.into_iter().flat_map(|map| map.keys()) {
                let provided = self.resource_claims(dependency)?;
                claims = Some(match claims {
                    None => provided,
                    Some(mut previous) => {
                        previous.retain(|claim| provided.contains(claim));
                        previous
                    }
                });
            }
            Some(claims.unwrap_or_default())
        };
        let application = |name: &str| self.context.host.application_stores.get(name).cloned();
        let process_local = || {
            self.context
                .resources
                .and_then(|resources| resources.get(id))
                .cloned()
        };
        let claims = match topology.resource_configurations.get(id) {
            None => process_local(),
            Some(entry) => match entry {
                g::ResourceEntry::Custom { .. }
                    if self.context.current.is_some_and(|current| {
                        current.topology.resource_configurations.get(id) != Some(entry)
                    }) =>
                {
                    None
                }
                g::ResourceEntry::Custom { .. } => process_local(),
                g::ResourceEntry::MemoryStateStore { .. } => {
                    Some(drasi_contracts::state_services().to_vec())
                }
                // A temporary store provides what its declaration does: its
                // kind's storage services, without `persistence`.
                g::ResourceEntry::StateStore {
                    temporary: true, ..
                } => match self.desired.configuration.resource_origins.get(id) {
                    Some(crate::management::ResourceOrigin::Provider { name, .. }) => Some(
                        self.providers
                            .get(name)
                            .cloned()
                            .flatten()
                            .map(|claims| claims.provides)
                            .unwrap_or_default(),
                    ),
                    _ => Some(Vec::new()),
                },
                g::ResourceEntry::StateStore { provider, .. } => {
                    match self.desired.configuration.resource_origins.get(id) {
                        Some(crate::management::ResourceOrigin::Provider { name, .. }) => self
                            .providers
                            .get(name)
                            .cloned()
                            .flatten()
                            .map(|claims| claims.provides),
                        _ => match provider {
                            drasi_contracts::resources::ProviderReference::Instance(name) => {
                                application(name)
                            }
                            drasi_contracts::resources::ProviderReference::Factory(_) => {
                                Some(Vec::new())
                            }
                        },
                    }
                }
                g::ResourceEntry::SecretStore { .. } => {
                    Some(vec![Claim::component(Capability::Secrets)])
                }
                g::ResourceEntry::IdentityProvider { .. } => {
                    Some(vec![Claim::component(Capability::Identity)])
                }
                g::ResourceEntry::Qos {
                    channel, provider, ..
                } => match (channel.durable, provider) {
                    (false, _) => Some(Vec::new()),
                    (true, Some(name)) => application(name),
                    (true, None) => stored(),
                },
                g::ResourceEntry::RetainedHistory { durable: false, .. } => Some(Vec::new()),
                g::ResourceEntry::SharedStorage { provider, .. } => application(provider),
                g::ResourceEntry::RetainedHistory { .. }
                | g::ResourceEntry::Processing { .. }
                | g::ResourceEntry::SourceProgress { .. }
                | g::ResourceEntry::DeliveryReaction(_)
                | g::ResourceEntry::SourceTimeMergeStorage(_)
                | g::ResourceEntry::SharedQos(_) => stored(),
                _ => Some(Vec::new()),
            },
        };
        self.resources
            .borrow_mut()
            .insert(id.clone(), claims.clone());
        claims
    }

    /// A temporary store requires `temporaryStorage` of the author's scope
    /// (M1.m).
    fn stores(&mut self) {
        let environment = self.environment(&Scope::Author);
        let mut refused = Vec::new();
        for provider in &self.desired.providers {
            if provider.temporary == Some(true)
                && !environment.contains(&Capability::TemporaryStorage)
            {
                refused.push(
                    Location::root()
                        .key(provider.role.section())
                        .key(&provider.name)
                        .key("temporary"),
                );
            }
        }
        for location in refused {
            self.issue(
                None,
                &location,
                "a temporary store requires `temporaryStorage` of the instance [M1.m]; the \
                 program gave no temporary directory: give one \
                 (`DrasiLibBuilder::with_temporary_directory`), or name a store that is not \
                 temporary",
            );
        }
        let shared: Vec<_> = self
            .desired
            .topology
            .resource_configurations
            .iter()
            .filter_map(|(id, entry)| {
                (matches!(entry, g::ResourceEntry::SharedStorage { .. })
                    && self.resource_claims(id).is_some_and(|claims| {
                        !claims.contains(&Claim::component(Capability::IndexedState))
                    }))
                .then_some(id.clone())
            })
            .collect();
        for id in shared {
            self.issue(
                None,
                &Location::root().key("resources").key(id.as_str()),
                "shared storage requires `indexedState` of its store [M1.h]; \
                 name a store that provides `indexedState`",
            );
        }
    }

    // --- Declarations ----------------------------------------------------

    /// Asks each component's factory for its declaration, with the values
    /// resolved now, secrets as placeholders and what its bound resources
    /// provide. A refusal of a component the change adds or updates is the
    /// plugin's own rule (R7); a declaration outside the kind's lists is a
    /// defect of the kind, reported at its `kind`.
    fn declare(&mut self) {
        let desired = self.desired;
        let topology = &desired.topology;
        let by_id: BTreeMap<&g::ComponentId, &g::DesiredComponent> = topology
            .components
            .iter()
            .map(|component| (component.descriptor.id(), component))
            .collect();
        for component in &topology.components {
            let id = component.descriptor.id();
            let (location, generated) = self.locate_component(component, &by_id);
            // A component a program put in the topology directly has no
            // record and no resource generated for it: its ID is the one the
            // program wrote. A compiled one may have no record (everything
            // it says is a default, its store too), and then its ID is
            // DrasiLib's.
            let authored_id = match desired.configuration.components.get(id) {
                Some(record) => record.authored_ids.contains(id),
                None => !desired
                    .configuration
                    .resource_origins
                    .values()
                    .any(|origin| {
                        matches!(
                            origin,
                            crate::management::ResourceOrigin::Slot { component, .. }
                                if component == id
                        )
                    }),
            };
            let mut known = Known {
                component,
                location,
                generated,
                declared: None,
                lists_starting_state: false,
                changed: self.point == CheckPoint::Creation || self.changed(component),
                scope: self.scope_of(id),
                authored_id,
                checked: None,
            };
            if let g::ComponentConstruction::Factory(specification) = &component.construction {
                // DrasiLib declares an application component itself, whether
                // or not the program has supplied its constructor yet.
                let factory = self
                    .context
                    .factories
                    .get(&specification.implementation)
                    .cloned()
                    .or_else(|| {
                        crate::application::kinds::declaring_factory(&specification.implementation)
                    });
                if let Some(factory) = factory {
                    self.declare_one(&mut known, specification, factory.as_ref());
                }
            }
            self.known.insert(id.clone(), known);
        }
    }

    fn declare_one(
        &mut self,
        known: &mut Known<'d>,
        specification: &g::ComponentSpecification,
        factory: &dyn crate::graph::ComponentFactory,
    ) {
        let id = known.component.descriptor.id().clone();
        let lists = factory.kind_capabilities();
        known.lists_starting_state = lists
            .provides
            .iter()
            .chain(&lists.may_provide)
            .any(|claim| claim.capability == Capability::StartingState);
        let checked = for_check(
            &specification.configuration,
            &factory.descriptor().configuration,
        );
        // A value unknown until the component is built is checked then.
        if checked.incomplete {
            return;
        }
        let mut bound = drasi_contracts::BoundClaims::new();
        for (slot, resources) in &specification.dependencies {
            let mut claims: Option<Vec<Claim>> = None;
            for resource in resources {
                let provided = self.resource_claims(resource).unwrap_or_default();
                claims = Some(match claims {
                    None => provided,
                    Some(mut previous) => {
                        previous.retain(|claim| provided.contains(claim));
                        previous
                    }
                });
            }
            bound.insert(slot.to_string(), claims.unwrap_or_default());
        }
        let inputs = self
            .desired
            .topology
            .input_bindings(&id)
            .unwrap_or_default();
        let kept = self.context.declarations.map(|declarations| {
            let key = format!(
                "{:?}",
                (
                    specification,
                    &known.component.name,
                    &checked.values,
                    &checked.unresolved,
                    &inputs,
                    &bound,
                )
            );
            (declarations, key)
        });
        if let Some(declaration) = kept
            .as_ref()
            .and_then(|(declarations, key)| declarations.get(key))
        {
            known.declared = Some(declaration);
            known.checked = Some(checked);
            return;
        }
        let declared = factory.declare(&DeclareContext {
            specification,
            component_name: Some(&known.component.name),
            configuration: &checked.values,
            unresolved: &checked.unresolved,
            inputs: &inputs,
            bound: &bound,
        });
        let location = known.location.clone();
        match declared {
            Ok(declaration) => {
                let defect = declaration
                    .validate(&known.component.descriptor)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| crate::graph::kind_admits(factory, specification, &declaration));
                match defect {
                    Err(defect) => {
                        if known.changed {
                            self.issue(
                                Some(&id),
                                &location.key("kind"),
                                format!(
                                    "the kind's declaration is defective: {chain_defect}",
                                    chain_defect = drasi_contracts::ErrorChain(&defect)
                                ),
                            );
                        }
                    }
                    Ok(()) => {
                        if let Some((declarations, key)) = kept {
                            declarations.insert(key, declaration.clone());
                        }
                        known.declared = Some(declaration);
                    }
                }
            }
            Err(error) => {
                let refusal = ConfigurationRefusal::from_error(&error);
                if known.changed
                    && known.generated.is_none()
                    && !crate::graph::refused_at_placeholder(&refusal, &checked.unresolved)
                {
                    let config = location.key("config");
                    let at = match &refusal.field {
                        Some(field) => config.key(field),
                        None => config,
                    };
                    self.issue(
                        Some(&id),
                        &at,
                        format!("{} [R7]", message(&refusal, &checked.resolved)),
                    );
                }
            }
        }
        known.checked = Some(checked);
    }

    /// Whether the change adds `component` or updates it: its construction,
    /// or the inputs a factory that binds them sees, differ from the current
    /// state's.
    fn changed(&self, component: &g::DesiredComponent) -> bool {
        let Some(current) = self.context.current else {
            return true;
        };
        let id = component.descriptor.id();
        let binds_inputs = match &component.construction {
            g::ComponentConstruction::Factory(specification) => self
                .context
                .factories
                .get(&specification.implementation)
                .is_some_and(|factory| factory.binds_inputs()),
            g::ComponentConstruction::External { .. } => false,
        };
        !current.topology.components.iter().any(|before| {
            before.descriptor.id() == id
                && before.construction == component.construction
                && (!binds_inputs
                    || current.topology.input_bindings(id).unwrap_or_default()
                        == self.desired.topology.input_bindings(id).unwrap_or_default())
        })
    }

    /// A kind that always requires a scope capability its scope cannot
    /// provide is refused at its `kind`, before its configuration is
    /// matched.
    fn kinds(&mut self) {
        let mut refused = Vec::new();
        for (id, known) in &self.known {
            let g::ComponentConstruction::Factory(specification) = &known.component.construction
            else {
                continue;
            };
            let Some(factory) = self.context.factories.get(&specification.implementation) else {
                continue;
            };
            let environment = self.environment(&known.scope);
            for claim in factory.kind_capabilities().with_laws().requires {
                if claim.site != Site::Component
                    || claim.capability.dimension() != drasi_contracts::Dimension::Scope
                {
                    continue;
                }
                let met = match claim.capability {
                    Capability::StableComponentIds => {
                        known.authored_id || environment.contains(&claim.capability)
                    }
                    Capability::Reconstructible => true,
                    // A secret store or an identity provider a request can
                    // declare: the component waits for one (T2).
                    Capability::Secrets | Capability::Identity => true,
                    capability => environment.contains(&capability),
                };
                if !met {
                    refused.push((
                        id.clone(),
                        known.location.key("kind"),
                        format!(
                            "kind `{}` always requires `{}` of its scope [{}]; {}",
                            specification.implementation.name,
                            claim.capability,
                            Rule::of_scope(claim.capability),
                            self.missing(claim.capability, &known.scope)
                        ),
                    ));
                }
            }
        }
        for (id, location, message) in refused {
            if let Some(known) = self.known.get_mut(&id) {
                known.declared = None;
            }
            self.issue(Some(&id), &location, message);
        }
    }

    // --- (a) Connection --------------------------------------------------

    /// The data inputs of `id`: each relationship into it that is not a
    /// bootstrap provider's starting state, with where it is written.
    fn data_inputs(&self, id: &g::ComponentId) -> Vec<(&'d g::DesiredRelationship, Location)> {
        let Some(known) = self.known.get(id) else {
            return Vec::new();
        };
        locate::inputs(
            self.desired,
            self.context.factories,
            known.component,
            &known.location,
        )
        .into_iter()
        .filter(|(relationship, _)| !self.is_bootstrap(relationship))
        .collect()
    }

    fn is_bootstrap(&self, relationship: &g::DesiredRelationship) -> bool {
        let from = &relationship.definition.from;
        self.known.get(&from.component).is_some_and(|producer| {
            producer.component.role == g::ComponentRole::BootstrapProvider
                || producer
                    .component
                    .descriptor
                    .ports()
                    .iter()
                    .any(|port| port.id() == &from.port && port.kind() == g::PortKind::Bootstrap)
        })
    }

    /// What the producer of `from` provides on that output: its declared
    /// claims, and `startingState` on an output with a state lane when its
    /// kind's lists do not say whether it gives it. An output that relays
    /// its input's starting state gives none when a producer along the
    /// relay gives none.
    fn producer_claims(&self, from: &g::Endpoint) -> Option<InstanceClaims> {
        self.relayed_claims(from, &mut BTreeSet::new())
    }

    fn relayed_claims(
        &self,
        from: &g::Endpoint,
        seen: &mut BTreeSet<(g::ComponentId, g::PortId)>,
    ) -> Option<InstanceClaims> {
        let producer = self.known.get(&from.component)?;
        let mut claims = producer.declared.as_ref()?.claims();
        if !producer.lists_starting_state
            && producer
                .component
                .descriptor
                .state_port_for(&from.port)
                .is_some()
        {
            claims = claims.providing(Claim::output(Capability::StartingState, from.port.clone()));
        }
        let site = Site::Output(from.port.clone());
        if claims.provides(Capability::StartingState, &site)
            && self.broken_relay(from, seen).is_some()
        {
            claims.provides.retain(|claim| {
                claim.capability != Capability::StartingState
                    || !(claim.site == site || claim.site == Site::AnyOutput)
            });
        }
        Some(claims)
    }

    /// Why the output `from`, which relays its input's starting state,
    /// gives none: its input reads nothing, or a producer it reads gives
    /// none. `None` when it relays nothing, gives starting state, or that
    /// cannot be known now.
    fn broken_relay(
        &self,
        from: &g::Endpoint,
        seen: &mut BTreeSet<(g::ComponentId, g::PortId)>,
    ) -> Option<String> {
        let producer = self.known.get(&from.component)?;
        let input = producer
            .declared
            .as_ref()?
            .relations
            .starting_state_relay(&from.port)?
            .clone();
        if !seen.insert((from.component.clone(), from.port.clone())) {
            return Some(format!("its input `{input}` reads its own output"));
        }
        let read: Vec<g::Endpoint> = self
            .data_inputs(&from.component)
            .into_iter()
            .filter(|(relationship, _)| relationship.definition.to.port == input)
            .map(|(relationship, _)| relationship.definition.from.clone())
            .collect();
        if read.is_empty() {
            return Some(format!("its input `{input}` reads nothing"));
        }
        for upstream in read {
            let claims = self.relayed_claims(&upstream, seen)?;
            if !claims.provides(
                Capability::StartingState,
                &Site::Output(upstream.port.clone()),
            ) {
                let name = self
                    .producer_name(&upstream.component)
                    .unwrap_or_else(|| upstream.component.to_string());
                return Some(format!(
                    "its input `{input}` reads `{name}`, which gives none"
                ));
            }
        }
        None
    }

    /// What the connection of `relationship` provides by the connection law,
    /// with what the store its channel or history is kept in provides.
    fn connection(
        &self,
        relationship: &g::DesiredRelationship,
        producer: &InstanceClaims,
    ) -> BTreeSet<Capability> {
        let Ok(pipe) = relationship.pipe.capabilities() else {
            return BTreeSet::new();
        };
        let mut provided = drasi_contracts::connection_provides(
            producer,
            &relationship.definition.from.port,
            &pipe,
        );
        let store: Option<Vec<Claim>> = match &relationship.pipe {
            g::DesiredPipe::Qos(config) => self.resource_claims(&config.resource),
            g::DesiredPipe::Retained(config) => {
                let mut claims = None;
                for dependency in crate::graph::PipeProvider::resource_dependencies(config).keys() {
                    claims = self.resource_claims(dependency);
                }
                claims
            }
            _ => None,
        };
        if let Some(store) = store {
            if !store.contains(&Claim::component(Capability::Persistence)) {
                provided.remove(&Capability::Persistence);
                provided.remove(&Capability::Replay);
                if !producer.provides(
                    Capability::Replay,
                    &Site::Output(relationship.definition.from.port.clone()),
                ) {
                    provided.remove(&Capability::ExactlyOnceDelivery);
                }
            }
        }
        provided
    }

    /// Each data input of `id` against its producer's output and the
    /// connection between them (M1.a to M1.e, R4), with `startingState`
    /// required of an input with `initialState: true` (M1.d).
    fn inputs(&mut self, id: &g::ComponentId) {
        let Some(subscriber) = self.known.get(id) else {
            return;
        };
        let Some(declared) = &subscriber.declared else {
            return;
        };
        let claims = declared.claims().with_laws();
        let name = subscriber.component.name.to_string();
        let mut refused = Vec::new();
        for (relationship, location) in self.data_inputs(id) {
            let edge = &relationship.definition;
            let Some(producer) = self.producer_claims(&edge.from) else {
                continue;
            };
            let mut claims = claims.clone();
            if relationship.policy.initial_state == Some(true)
                || self.authored_initial_state(id, edge)
            {
                claims = claims.requiring(Claim::input(
                    Capability::StartingState,
                    edge.to.port.clone(),
                ));
            }
            let connection = self.connection(relationship, &producer);
            // A producer that keeps its output until each subscriber acknowledges
            // it, in persistent state, is read through a persistent
            // connection (R4 and the connection law).
            if self.keeps_output(&edge.from, &producer)
                && !connection.contains(&Capability::Persistence)
            {
                let producer_name = self
                    .producer_name(&edge.from.component)
                    .unwrap_or_else(|| edge.from.component.to_string());
                refused.push((
                    location.key("pipe"),
                    format!(
                        "`{producer_name}` keeps its output in persistent state until each subscriber \
                         acknowledges it, and requires `persistence` of this connection [R4]; \
                         the connection provides none: read it through a `qos` pipe on a store \
                         that provides `persistence`, with `retention: backpressure`"
                    ),
                ));
                continue;
            }
            let Err(incompatibility) = drasi_contracts::match_input(
                &producer,
                &edge.from.port,
                &connection,
                &claims,
                &edge.to.port,
            ) else {
                continue;
            };
            let mut rule = incompatibility.rule().unwrap_or(Rule::M1A);
            // An exactly-once input asks the connection, which needs the
            // producer's durable identity (M1.c).
            if rule == Rule::M1B
                && claims.requires(
                    Capability::ExactlyOnceDelivery,
                    &Site::Input(edge.to.port.clone()),
                )
            {
                rule = Rule::M1C;
            }
            // A producer whose replay would serve the input, behind a pipe
            // that can drop what it accepted: the pipe is what fails.
            let lossy = matches!(incompatibility, Incompatibility::ConnectionReplay)
                && connection_lossy(&relationship.pipe);
            let at = match rule {
                Rule::M1D => location.key("initialState"),
                Rule::R4 => location.key("pipe"),
                _ if lossy => location.key("pipe"),
                _ => location.key("from"),
            };
            let producer_name = self
                .producer_name(&edge.from.component)
                .unwrap_or_else(|| edge.from.component.to_string());
            let message = match self.broken_relay(&edge.from, &mut BTreeSet::new()) {
                Some(why) if rule == Rule::M1D => format!(
                    "`{name}` requires `startingState` of `{producer_name}` [M1.d]; \
                     `{producer_name}` relays its input's starting state, but {why}: remove \
                     `initialState: true`, or connect `{producer_name}` to a producer that \
                     gives starting state"
                ),
                _ if lossy => format!(
                    "`{name}` requires `exactlyOnceDelivery` of its connection to \
                     `{producer_name}` [M1.c]; the connection's pipe can drop entries it \
                     accepted, which no replay restores: read `{producer_name}` through a \
                     lossless pipe (`bounded`, or `qos` with `retention: backpressure`)"
                ),
                _ => input_message(&name, &producer_name, &incompatibility, rule, &claims),
            };
            refused.push((at, message));
        }
        for (at, message) in refused {
            self.issue(Some(id), &at, message);
        }
    }

    /// Whether the author wrote `initialState: true` on the input of `id`
    /// that `edge` connects, as its configuration record keeps it: the
    /// connection's policy records the request only with a state lane.
    fn authored_initial_state(&self, id: &g::ComponentId, edge: &g::EdgeDefinition) -> bool {
        self.desired
            .configuration
            .components
            .get(id)
            .is_some_and(|record| record.authored_initial_state.contains(edge))
    }

    /// Whether the producer of `from` keeps that output in persistent state
    /// until each subscriber acknowledges it: it provides `persistence` and the
    /// port requires `explicitAcknowledgement` of its connections.
    fn keeps_output(&self, from: &g::Endpoint, producer: &InstanceClaims) -> bool {
        let Some(known) = self.known.get(&from.component) else {
            return false;
        };
        producer
            .with_laws()
            .provides(Capability::Persistence, &Site::Component)
            && known.component.descriptor.ports().iter().any(|port| {
                port.id() == &from.port
                    && port.direction() == g::PortDirection::Output
                    && port
                        .requirements()
                        .required()
                        .contains(&g::PipeCapability::ExplicitAcknowledgement)
            })
    }

    /// A durable journal (a `qos` channel or a retained history) is kept in
    /// its store's indexes, which requires `indexedState` of that store
    /// (M1.h). A `qos` pipe with replay `recovery` keeps its receipts in its
    /// channel, which requires `persistence` of the store it is kept in
    /// (M1.h), and identifies the outputs it receives again by their
    /// producer's durable identity, which requires `outputIdentity(durable)`
    /// of the producer's output (M1.o).
    fn channels(&mut self, id: &g::ComponentId) {
        let mut refused = Vec::new();
        for (relationship, location) in self.data_inputs(id) {
            let edge = &relationship.definition;
            let journal = match &relationship.pipe {
                g::DesiredPipe::Qos(config) => Some(&config.resource),
                g::DesiredPipe::Retained(config) => Some(&config.resource),
                _ => None,
            };
            // A source's admission journal is refused at the source.
            if journal.is_some_and(|resource| {
                !self.is_admission_journal(resource) && self.journal_lacks_indexed_state(resource)
            }) {
                refused.push((
                    location.key("pipe").key("stateStore"),
                    JOURNAL_REQUIRES_INDEXED_STATE.to_owned(),
                ));
            }
            let g::DesiredPipe::Qos(config) = &relationship.pipe else {
                continue;
            };
            let Some(g::ResourceEntry::Qos {
                recovery: Some(drasi_contracts::resources::QosRecovery::Replay { .. }),
                ..
            }) = self
                .desired
                .topology
                .resource_configurations
                .get(&config.resource)
            else {
                continue;
            };
            let Some(claims) = self.resource_claims(&config.resource) else {
                continue;
            };
            if !claims.contains(&Claim::component(Capability::Persistence)) {
                refused.push((
                    location.key("pipe").key("stateStore"),
                    "`recovery` keeps the channel's replay receipts and requires `persistence` of \
                     its store [M1.h]; the store provides none: name a store that provides \
                     `persistence`"
                        .to_owned(),
                ));
            }
            let durable = Capability::OutputIdentity(drasi_contracts::IdentityGrade::Durable);
            if let Some(producer) = self.producer_claims(&edge.from) {
                if !producer.provides(durable, &Site::Output(edge.from.port.clone())) {
                    let producer_name = self
                        .producer_name(&edge.from.component)
                        .unwrap_or_else(|| edge.from.component.to_string());
                    let provided = producer.output_identity(&edge.from.port).map_or_else(
                        || "no output identity".to_owned(),
                        |grade| format!("only `{}`", Capability::OutputIdentity(grade)),
                    );
                    refused.push((
                        location.key("pipe").key("recovery"),
                        format!(
                            "`recovery` receives `{producer_name}`'s outputs again after a restart \
                             by their identity and requires `{durable}` of `{producer_name}` \
                             [M1.o]; `{producer_name}` provides {provided}: remove `recovery`, or \
                             read a producer whose output identity is durable"
                        ),
                    ));
                }
            }
        }
        for (at, message) in refused {
            self.issue(Some(id), &at, message);
        }
    }

    /// Each `subscriber` of a `qos` channel has one owner (R6): two inputs
    /// that read one channel under one subscriber name would share its
    /// position.
    fn subscribers(&mut self) {
        let mut owners: BTreeMap<(g::ResourceId, String), Location> = BTreeMap::new();
        let mut refused = Vec::new();
        for id in self.known.keys().cloned().collect::<Vec<_>>() {
            for (relationship, location) in self.data_inputs(&id) {
                let g::DesiredPipe::Qos(config) = &relationship.pipe else {
                    continue;
                };
                let key = (config.resource.clone(), config.subscriber.clone());
                match owners.get(&key) {
                    Some(first) => refused.push((
                        id.clone(),
                        location.key("pipe").key("subscriber"),
                        format!(
                            "subscriber `{}` of this channel is already read at `{first}` [R6]: \
                             give each input its own `subscriber`",
                            config.subscriber
                        ),
                    )),
                    None => {
                        owners.insert(key, location);
                    }
                }
            }
        }
        for (id, at, message) in refused {
            self.issue(Some(&id), &at, message);
        }
    }

    /// Each bootstrap provider against the bootstrap input it is connected
    /// to and the source's coordination offer (R2).
    fn bootstraps(&mut self, id: &g::ComponentId) {
        let Some(subscriber) = self.known.get(id) else {
            return;
        };
        let Some(subscriber_declared) = &subscriber.declared else {
            return;
        };
        let location = subscriber.location.clone();
        let mut refused = Vec::new();
        for relationship in &self.desired.topology.relationships {
            let edge = &relationship.definition;
            if &edge.to.component != id {
                continue;
            }
            let Some(provider) = self.known.get(&edge.from.component) else {
                continue;
            };
            if provider.component.role != g::ComponentRole::BootstrapProvider {
                continue;
            }
            let Some(provider_declared) = &provider.declared else {
                continue;
            };
            let input = subscriber_declared.relations.bootstrap_input(&edge.to.port);
            let served = if input.is_some_and(|input| input.source_relay) {
                drasi_contracts::ServedNamespace::Source(&subscriber_declared.relations)
            } else {
                let producers: BTreeSet<&g::ComponentId> = self
                    .data_inputs(id)
                    .into_iter()
                    .map(|(relationship, _)| &relationship.definition.from.component)
                    .collect();
                match producers.into_iter().collect::<Vec<_>>().as_slice() {
                    [single] => match self
                        .known
                        .get(*single)
                        .and_then(|known| known.declared.as_ref())
                    {
                        Some(declared) => {
                            drasi_contracts::ServedNamespace::Source(&declared.relations)
                        }
                        None => drasi_contracts::ServedNamespace::Pending,
                    },
                    _ => drasi_contracts::ServedNamespace::Unavailable,
                }
            };
            let output = provider_declared
                .relations
                .bootstrap_output(&edge.from.port);
            if output.completion == drasi_contracts::BootstrapCompletionKind::Relayed {
                continue;
            }
            if let Err(incompatibility) = drasi_contracts::check_bootstrap_edge(
                &output,
                &subscriber_declared.relations,
                input,
                served,
            ) {
                let rule = incompatibility.rule().unwrap_or(Rule::R2);
                let detail = incompatibility.to_string();
                let detail = detail.trim_end_matches(&format!(" [{rule}]"));
                let (subscriber, provider) = (&subscriber.component.name, &provider.component.name);
                refused.push((
                    location.key("bootstrap").key("provider"),
                    format!(
                        "`{subscriber}` requires its starting state of `{provider}` [{rule}]; \
                         `{provider}` does not match it: {detail}: name a bootstrap provider \
                         that pairs with `{subscriber}`, or remove its `bootstrap`"
                    ),
                ));
            }
        }
        for (at, message) in refused {
            self.issue(Some(id), &at, message);
        }
    }

    /// The name a refusal gives a producer: a bridge source names the
    /// producer it carries.
    fn producer_name(&self, id: &g::ComponentId) -> Option<String> {
        let known = self.known.get(id)?;
        if let Some(origin) = self.desired.configuration.origin(id) {
            if known.component.role == g::ComponentRole::Source {
                if let Some(carried) = self.known.get(&origin.component) {
                    return Some(format!("the bridge of `{}`", carried.component.name));
                }
            }
        }
        Some(known.component.name.to_string())
    }

    // --- (b) Binding -----------------------------------------------------

    /// Each slot requirement against the resources bound to it (M1.h):
    /// what the declaration requires, and `persistence` of the `delivery`
    /// tracking and of an `admission` journal, which DrasiLib derives from
    /// those fields.
    fn slots(&mut self, id: &g::ComponentId) {
        let Some(known) = self.known.get(id) else {
            return;
        };
        let g::ComponentConstruction::Factory(specification) = &known.component.construction else {
            return;
        };
        let mut claims = known
            .declared
            .as_ref()
            .map(|declared| declared.claims().with_laws())
            .unwrap_or_default();
        for (slot, resources) in &specification.dependencies {
            let derived = resources.iter().any(|resource| {
                matches!(
                    self.desired.topology.resource_configurations.get(resource),
                    Some(g::ResourceEntry::DeliveryReaction(_))
                        | Some(g::ResourceEntry::Qos {
                            recovery: Some(
                                drasi_contracts::resources::QosRecovery::Admission { .. }
                            ),
                            ..
                        })
                )
            });
            if derived {
                claims = claims.requiring(Claim::slot(Capability::Persistence, slot.to_string()));
            }
            // Delivery tracking keeps its ledger by key in its store.
            let tracking = resources.iter().any(|resource| {
                matches!(
                    self.desired.topology.resource_configurations.get(resource),
                    Some(g::ResourceEntry::DeliveryReaction(_))
                )
            });
            if tracking {
                claims = claims.requiring(Claim::slot(Capability::KeyValueState, slot.to_string()));
            }
        }
        let name = known.component.name.to_string();
        let location = known.location.clone();
        let store = self.store_name(known);
        // The journal is kept in the store `admission` names.
        let admission_store = self
            .desired
            .configuration
            .components
            .get(known.component.descriptor.id())
            .and_then(|record| record.bindings.admission.as_ref())
            .map(|admission| admission.state_store.clone());
        let mut refused = Vec::new();
        // A durable admission journal is kept in its store's indexes. The
        // journal uses the store, not the component, so the slot carries no
        // storage-service requirement.
        let journal = specification
            .dependencies
            .values()
            .flatten()
            .any(|resource| self.journal_lacks_indexed_state(resource));
        if journal {
            refused.push((
                location.key("admission").key("stateStore"),
                JOURNAL_REQUIRES_INDEXED_STATE.to_owned(),
            ));
        }
        let mut required: Vec<(String, Capability)> = claims
            .requires
            .iter()
            .filter_map(|claim| match &claim.site {
                Site::Slot(slot) => Some((slot.clone(), claim.capability)),
                _ => None,
            })
            .collect();
        required.sort();
        required.dedup();
        for (slot, capability) in required {
            let resources = specification.dependencies.get(slot.as_str());
            let mut provided: Option<Vec<Claim>> = None;
            let mut unknown = false;
            for resource in resources.into_iter().flatten() {
                match self.resource_claims(resource) {
                    None => unknown = true,
                    Some(claims) => {
                        provided = Some(match provided {
                            None => claims,
                            Some(mut previous) => {
                                previous.retain(|claim| claims.contains(claim));
                                previous
                            }
                        })
                    }
                }
            }
            if unknown {
                continue;
            }
            let provided = provided.unwrap_or_default();
            // One capability at a time: a slot may require several, and each
            // refusal names the one the store does not provide.
            let one = drasi_contracts::InstanceClaims::new()
                .requiring(Claim::slot(capability, slot.clone()));
            if drasi_contracts::check_dependency(&one, &slot, &provided).is_ok()
                && resources.is_some_and(|resources| !resources.is_empty())
            {
                continue;
            }
            let (at, what, store) = match slot.as_str() {
                "delivery" => (
                    location.key("delivery"),
                    "its delivery tracking".to_owned(),
                    &store,
                ),
                "admission" => (
                    location.key("admission").key("stateStore"),
                    "its admission journal".to_owned(),
                    admission_store.as_ref().unwrap_or(&store),
                ),
                _ => (location.key("stateStore"), format!("its `{slot}`"), &store),
            };
            refused.push((
                at,
                format!(
                    "`{name}` requires `{capability}` of {what} [M1.h]; store `{store}` provides none: \
                     name a store that provides `{capability}`"
                ),
            ));
        }
        for (at, message) in refused {
            self.issue(Some(id), &at, message);
        }
    }

    /// Whether `resource` is a source's admission journal.
    fn is_admission_journal(&self, resource: &g::ResourceId) -> bool {
        matches!(
            self.desired.topology.resource_configurations.get(resource),
            Some(g::ResourceEntry::Qos {
                recovery: Some(drasi_contracts::resources::QosRecovery::Admission { .. }),
                ..
            })
        )
    }

    /// Whether `resource` is a durable journal whose store is known not to
    /// provide `indexedState`.
    fn journal_lacks_indexed_state(&self, resource: &g::ResourceId) -> bool {
        let durable = match self.desired.topology.resource_configurations.get(resource) {
            Some(g::ResourceEntry::Qos { channel, .. }) => channel.durable,
            Some(g::ResourceEntry::RetainedHistory { durable, .. }) => *durable,
            Some(g::ResourceEntry::SharedQos(_)) => true,
            _ => false,
        };
        durable
            && self
                .resource_claims(resource)
                .is_some_and(|claims| !claims.contains(&Claim::component(Capability::IndexedState)))
    }

    /// The store a component names, else its section's default, else
    /// `memory`.
    fn store_name(&self, known: &Known<'_>) -> String {
        let section = RoleSection::of(known.component.role);
        self.desired
            .configuration
            .components
            .get(known.component.descriptor.id())
            .and_then(|record| record.bindings.state_store.clone())
            .or_else(|| {
                match self
                    .desired
                    .defaults
                    .as_ref()
                    .and_then(|defaults| defaults.state_store.as_ref())
                {
                    Some(super::StateStoreDefault::All(store)) => Some(store.clone()),
                    Some(super::StateStoreDefault::ByRole(roles)) => match section {
                        RoleSection::Sources => roles.sources.clone(),
                        RoleSection::BootstrapProviders => roles.bootstrap_providers.clone(),
                        RoleSection::ContinuousModels => roles.continuous_models.clone(),
                        RoleSection::Reactions => roles.reactions.clone(),
                        RoleSection::Services => roles.services.clone(),
                    },
                    None => None,
                }
            })
            .unwrap_or_else(|| super::MEMORY_STORE.to_owned())
    }

    // --- (c) Scope -------------------------------------------------------

    /// Each scope requirement against the environment of the component's
    /// scope (M1.i to M1.n): what the declaration requires (with the laws:
    /// persistent data needs stable IDs), `secrets` for each secret
    /// reference, `childInstanceIsolation` and `temporaryStorage` for
    /// `isolation`, and `reconstructible` of every component when the
    /// configuration store requires it.
    fn scope(&mut self, id: &g::ComponentId) {
        let Some(known) = self.known.get(id) else {
            return;
        };
        let environment = self.environment(&known.scope);
        let mut claims = known
            .declared
            .as_ref()
            .map(|declared| declared.claims())
            .unwrap_or_default();
        let secrets = locate::secret_references(known.component, &known.location);
        if !secrets.is_empty() {
            claims = claims.requiring(Claim::component(Capability::Secrets));
        }
        let isolated = matches!(known.scope, Scope::Group(_)) && known.generated.is_none();
        if isolated {
            claims = claims
                .requiring(Claim::component(Capability::ChildInstanceIsolation))
                .requiring(Claim::component(Capability::TemporaryStorage));
        }
        if self.context.host.persistent_configuration() {
            claims = claims.requiring(Claim::component(Capability::Reconstructible));
        }
        let reconstructible = matches!(
            known.component.construction,
            g::ComponentConstruction::Factory(_)
        );
        let unmet = drasi_contracts::match_scope(
            &claims,
            &environment,
            known.authored_id || self.build_only,
            reconstructible || self.build_only,
        );
        let name = known.component.name.to_string();
        let location = known.location.clone();
        let persistent = claims
            .with_laws()
            .provides(Capability::Persistence, &Site::Component);
        let store = self.store_name(known);
        let scope = known.scope.clone();
        let mut refused = Vec::new();
        for capability in unmet {
            let rule = Rule::of_scope(capability);
            match capability {
                // The scope gets `secrets` and `identity` from a secret store
                // and an identity provider, which a request can declare: the
                // component waits for one and is not built (`graph_topology.qnt`,
                // T2). Only a build that no such wait holds is refused.
                Capability::Secrets | Capability::Identity if !self.build_only => {}
                Capability::Secrets => {
                    // At each secret reference, else at the component, whose
                    // kind requires `secrets` of its scope.
                    let places: Vec<Location> = if secrets.is_empty() {
                        vec![location.clone()]
                    } else {
                        secrets.iter().map(|(at, _)| at.clone()).collect()
                    };
                    for at in places {
                        refused.push((
                            at,
                            format!(
                                "`{name}` requires `secrets` [M1.k]; {}",
                                self.missing(capability, &scope)
                            ),
                        ));
                    }
                }
                Capability::StableComponentIds => {
                    let (at, what) = if persistent {
                        let (at, store) = self.persistent_place(known, &store);
                        (
                            at,
                            format!("keeps data in `{store}`, which provides `persistence`, and"),
                        )
                    } else {
                        (
                            location.clone(),
                            "keeps external state keyed by its ID and".to_owned(),
                        )
                    };
                    refused.push((
                        at,
                        format!(
                            "`{name}` {what} requires `stableComponentIds` [M1.i]; {}: configure \
                             a persistent configuration store, turn on predictable component \
                             IDs, give `{name}` an `id`{}",
                            self.missing(capability, &scope),
                            if persistent {
                                format!(", or keep `{name}` on a store without persistence")
                            } else {
                                String::new()
                            }
                        ),
                    ));
                }
                Capability::ChildInstanceIsolation | Capability::TemporaryStorage if isolated => {
                    refused.push((
                        location.key("isolation"),
                        format!(
                            "`{name}` runs in a child instance and requires `{capability}` \
                             [{rule}]; {}",
                            self.missing(capability, &scope)
                        ),
                    ));
                }
                Capability::Identity => refused.push((
                    location.key("identity"),
                    format!(
                        "`{name}` requires `identity` [M1.l]; {}",
                        self.missing(capability, &scope)
                    ),
                )),
                Capability::Reconstructible => refused.push((
                    location.clone(),
                    format!(
                        "persistent configuration requires reconstructible components [M1.j]; \
                         `{name}` is an object the program built, which the configuration \
                         cannot build again"
                    ),
                )),
                capability => refused.push((
                    location.clone(),
                    format!(
                        "`{name}` requires `{capability}` [{rule}]; {}",
                        self.missing(capability, &scope)
                    ),
                )),
            }
        }
        for (at, message) in refused {
            self.issue(Some(id), &at, message);
        }
    }

    /// Where a persistent component's data is kept, for a refusal: its
    /// admission journal when that is what persists (at `admission.stateStore`),
    /// else its store (at `stateStore`).
    fn persistent_place(&self, known: &Known<'_>, store: &str) -> (Location, String) {
        let g::ComponentConstruction::Factory(specification) = &known.component.construction else {
            return (known.location.key("stateStore"), store.to_owned());
        };
        let persistence = Claim::component(Capability::Persistence);
        let journal = specification
            .dependencies
            .get("admission")
            .into_iter()
            .flatten()
            .find(|resource| {
                self.resource_claims(resource)
                    .is_some_and(|claims| claims.contains(&persistence))
            });
        let own = specification.dependencies.iter().any(|(slot, resources)| {
            slot.as_ref() != "admission"
                && resources.iter().any(|resource| {
                    self.resource_claims(resource)
                        .is_some_and(|claims| claims.contains(&persistence))
                })
        });
        match journal {
            Some(resource) if !own => {
                let storage = match self.desired.configuration.resource_origins.get(resource) {
                    Some(crate::management::ResourceOrigin::Channel {
                        state_store: storage,
                        ..
                    }) => storage.clone(),
                    _ => store.to_owned(),
                };
                (known.location.key("admission").key("stateStore"), storage)
            }
            _ => (self.store_location(known), store.to_owned()),
        }
    }

    /// Where a component's store is named: its `stateStore`, else the default
    /// it takes (`defaults.stateStore`, or its role's there).
    fn store_location(&self, known: &Known<'_>) -> Location {
        let named = self
            .desired
            .configuration
            .components
            .get(known.component.descriptor.id())
            .is_some_and(|record| record.bindings.state_store.is_some());
        match self
            .desired
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.state_store.as_ref())
        {
            Some(super::StateStoreDefault::All(_)) if !named => {
                Location::root().key("defaults").key("stateStore")
            }
            Some(super::StateStoreDefault::ByRole(_)) if !named => {
                let section = RoleSection::of(known.component.role);
                Location::root()
                    .key("defaults")
                    .key("stateStore")
                    .key(section.key())
            }
            _ => known.location.key("stateStore"),
        }
    }

    /// Why `capability` is missing from a scope, for a refusal.
    fn missing(&self, capability: Capability, scope: &Scope) -> String {
        let host = self.context.host;
        match capability {
            Capability::StableComponentIds => {
                if matches!(scope, Scope::Group(_)) {
                    "the configuration store is in memory".to_owned()
                } else {
                    "the configuration store is in memory and predictable component IDs are off"
                        .to_owned()
                }
            }
            Capability::ConfigurationPersistence => {
                "the configuration store is in memory: configure a persistent configuration store"
                    .to_owned()
            }
            Capability::Secrets => match scope {
                Scope::Group(group) => format!(
                    "isolation group `{group}` sees no secret store: declare one in the definition"
                ),
                _ => "this definition declares no secret store: declare one under `secretStores`"
                    .to_owned(),
            },
            Capability::Identity => {
                "this definition declares no identity provider: declare one under \
                 `identityProviders`"
                    .to_owned()
            }
            Capability::TemporaryStorage => {
                debug_assert!(host.temporary_directory.is_none());
                "the program gave no temporary directory \
                 (`DrasiLibBuilder::with_temporary_directory`)"
                    .to_owned()
            }
            Capability::ChildInstanceIsolation => {
                "this host does not run child instances".to_owned()
            }
            capability => format!("no provider in scope provides `{capability}`"),
        }
    }

    // --- Recovery: atomicity along the path (M1.e) -------------------------

    /// Under `recovery: committedProcessing`, each stateful producer on the
    /// recovery path publishes its output in its commit (M1.e): a
    /// continuous model that keeps persistent state provides `atomicCommit`.
    fn recovery(&mut self) {
        let mut refused = Vec::new();
        for requirement in &self.desired.topology.recovery_requirements {
            if !requirement
                .guarantees
                .contains(&crate::graph::RecoveryGuarantee::CommittedProcessing)
            {
                continue;
            }
            let Some(subscriber) = self.known.get(&requirement.subscriber) else {
                continue;
            };
            let subscriber_name = subscriber.component.name.to_string();
            let mut pending = vec![requirement.subscriber.clone()];
            let mut seen = BTreeSet::new();
            while let Some(id) = pending.pop() {
                if !seen.insert(id.clone()) {
                    continue;
                }
                for (relationship, location) in self.data_inputs(&id) {
                    let from = &relationship.definition.from;
                    pending.push(from.component.clone());
                    let Some(producer) = self.known.get(&from.component) else {
                        continue;
                    };
                    if producer.component.role != g::ComponentRole::ContinuousModel {
                        continue;
                    }
                    let Some(claims) = producer.declared.as_ref().map(|d| d.claims()) else {
                        continue;
                    };
                    let site = Site::Output(from.port.clone());
                    if claims
                        .with_laws()
                        .provides(Capability::Persistence, &Site::Component)
                        && !claims.provides(Capability::AtomicCommit, &site)
                    {
                        refused.push((
                            id.clone(),
                            location.key("from"),
                            format!(
                                "`{subscriber_name}` requires `atomicCommit` along its recovery \
                                 path [M1.e]; `{}`, which it reads through this input, \
                                 publishes outside its commit: remove `publication: nonAtomic`, \
                                 or ask for a weaker guarantee",
                                producer.component.name
                            ),
                        ));
                    }
                }
            }
        }
        for (id, at, message) in refused {
            self.issue(Some(&id), &at, message);
        }
    }

    // --- R1: activation ----------------------------------------------------

    /// The activation wait graph has no cycle (R1). A subscriber with
    /// `requiresRunning` waits for its producer; a producer with
    /// `waitForSubscribers` or one that starts after its subscribers waits
    /// for each subscriber.
    fn activation(&mut self) {
        let mut edges: Vec<WaitEdge<g::ComponentId>> = Vec::new();
        let mut places: Vec<Location> = Vec::new();
        let topology = &self.desired.topology;
        for id in self.known.keys() {
            for (relationship, location) in self.data_inputs(id) {
                let edge = &relationship.definition;
                let producer = &edge.from.component;
                let after = starts_after_subscribers(
                    self.desired,
                    self.context.factories,
                    self.known
                        .get(producer)
                        .and_then(|known| known.declared.as_ref()),
                    producer,
                );
                if relationship.policy.activation == g::ActivationCoupling::RequiresRunning {
                    let supplies = relationship.policy.initial_state == Some(true);
                    edges.push(WaitEdge {
                        waiter: id.clone(),
                        awaited: producer.clone(),
                        wait: Wait::RequiresRunning,
                        explicit: !supplies || after,
                    });
                    places.push(location.key("policy").key("activation"));
                }
                if topology.readiness_required.contains(producer) {
                    edges.push(WaitEdge {
                        waiter: producer.clone(),
                        awaited: id.clone(),
                        wait: Wait::WaitForSubscribers,
                        explicit: false,
                    });
                    places.push(match self.known.get(producer) {
                        Some(known) => known.location.key("waitForSubscribers"),
                        None => location.key("from"),
                    });
                }
                if after {
                    edges.push(WaitEdge {
                        waiter: producer.clone(),
                        awaited: id.clone(),
                        wait: Wait::StartsAfterSubscribers,
                        explicit: false,
                    });
                    places.push(location.key("from"));
                }
            }
        }
        let Some(cycle) = drasi_contracts::wait_cycle(&edges) else {
            return;
        };
        let Some(culprit) = drasi_contracts::cycle_culprit(&edges, &cycle) else {
            return;
        };
        let name = |id: &g::ComponentId| {
            self.known
                .get(id)
                .map(|known| format!("`{}`", known.component.name))
                .unwrap_or_else(|| id.to_string())
        };
        let walk: Vec<String> = cycle
            .iter()
            .map(|index| {
                let edge = &edges[*index];
                format!(
                    "{} {} ({})",
                    name(&edge.waiter),
                    edge.wait,
                    name(&edge.awaited)
                )
            })
            .collect();
        let message = format!(
            "the activation wait graph has a cycle [R1]: {}; none of them would start: remove \
             the explicit `activation: requiresRunning`, or `waitForSubscribers`",
            walk.join(", then ")
        );
        let owner = edges[culprit].waiter.clone();
        let at = places[culprit].clone();
        self.issue(Some(&owner), &at, message);
    }

    // --- Locations -------------------------------------------------------

    /// Where a component's entry is written: `<section>.<name>` (under
    /// `put` for a host's change of its own); a generated component at the
    /// field of the entry that asked for it.
    fn locate_component(
        &self,
        component: &g::DesiredComponent,
        by_id: &BTreeMap<&g::ComponentId, &g::DesiredComponent>,
    ) -> (Location, Option<String>) {
        let id = component.descriptor.id();
        if let Some(origin) = self.desired.configuration.origin(id) {
            if let Some(owner) = by_id.get(&origin.component) {
                let (location, _) = self.locate_component(owner, by_id);
                return (location.key(&origin.field), Some(origin.field.clone()));
            }
        }
        let mut location = Location::root();
        if let Some(owner) = self.context.owner {
            if self.desired.configuration.owner(id) == Some(owner) {
                location = location.key("put");
            }
        }
        (
            location
                .key(RoleSection::of(component.role).key())
                .key(component.name.as_str()),
            None,
        )
    }
}

/// Whether `producer` starts only after its subscribers have started: its
/// declaration says so (a source with a required paired provider, or one
/// whose progress is on no store), or a bootstrap provider paired with it is
/// attached (a graph fact DrasiLib derives).
pub(crate) fn starts_after_subscribers(
    desired: &DesiredInstance,
    factories: &FactoryRegistry,
    declared: Option<&drasi_contracts::InstanceDeclaration>,
    producer: &g::ComponentId,
) -> bool {
    if declared.is_some_and(|declared| declared.relations.starts_after_subscribers) {
        return true;
    }
    let topology = &desired.topology;
    let is_source = topology.components.iter().any(|component| {
        component.descriptor.id() == producer && component.role == g::ComponentRole::Source
    });
    is_source
        && topology.relationships.iter().any(|relationship| {
            relationship.definition.to.component == *producer
                && topology.components.iter().any(|provider| {
                    provider.descriptor.id() == &relationship.definition.from.component
                        && provider.role == g::ComponentRole::BootstrapProvider
                        && match &provider.construction {
                            g::ComponentConstruction::Factory(specification) => factories
                                .get(&specification.implementation)
                                .is_some_and(|factory| factory.pairs_with_source()),
                            g::ComponentConstruction::External { .. } => false,
                        }
                })
        })
}

/// Whether a connection's pipe can drop an entry it accepted: it applies no
/// backpressure.
fn connection_lossy(pipe: &g::DesiredPipe) -> bool {
    pipe.capabilities().is_ok_and(|capabilities| {
        !capabilities
            .supported()
            .contains(&drasi_contracts::PipeCapability::Backpressure)
    })
}

/// A refusal of a subscriber's input, in the design's shape.
fn input_message(
    subscriber: &str,
    producer: &str,
    incompatibility: &Incompatibility,
    rule: Rule,
    claims: &InstanceClaims,
) -> String {
    let (required, provided) = match incompatibility {
        Incompatibility::ProducerOutput { required, provided } => {
            (format!("`{required}`"), provided.clone())
        }
        Incompatibility::ConnectionReplay => (
            "`exactlyOnceDelivery`".to_owned(),
            "neither it nor the connection's pipe provides `replay`".to_owned(),
        ),
        Incompatibility::Connection { required } => {
            return format!(
                "`{subscriber}` requires `{required}` of its connection to `{producer}` [{rule}]; \
                 the connection's pipe does not provide it: choose a pipe that provides \
                 `{required}`"
            );
        }
        other => (other.to_string(), String::new()),
    };
    let remedy = match rule {
        Rule::M1A => format!(
            ": give `{producer}` `admission` or a persistent output, read it through a \
             persistent lossless `qos` pipe, or keep `{subscriber}` on a volatile store"
        ),
        Rule::M1B | Rule::M1C => {
            if claims.requires(Capability::ExactlyOnceDelivery, &Site::AnyInput)
                || claims
                    .requires
                    .iter()
                    .any(|claim| claim.capability == Capability::ExactlyOnceDelivery)
            {
                format!(
                    ": put `{producer}` on a persistent store, or set `deliveryGuarantee: \
                     atLeastOnce`"
                )
            } else {
                ": read a producer whose output carries an identity".to_owned()
            }
        }
        Rule::M1D => {
            ": remove `initialState: true`, or read a producer that gives starting state".to_owned()
        }
        Rule::M1E => format!(
            ": remove `publication: nonAtomic` from `{producer}`, or ask for a weaker guarantee"
        ),
        _ => String::new(),
    };
    if provided.is_empty() {
        format!("`{subscriber}` cannot read `{producer}` [{rule}]: {required}")
    } else {
        format!(
            "`{subscriber}` requires {required} of `{producer}` [{rule}]; `{producer}` provides \
             {provided}{remedy}"
        )
    }
}

/// The refusal's message, naming the environment references resolved now
/// in the refused setting (every one, when it names none).
fn message(
    refusal: &ConfigurationRefusal,
    resolved: &[super::compile::ResolvedReference],
) -> String {
    let top = refusal
        .field
        .as_deref()
        .map(|field| field.split(['.', '[']).next().unwrap_or(field));
    let named: Vec<&str> = resolved
        .iter()
        .filter(|reference| top.is_none_or(|top| reference.field == top))
        .map(|reference| reference.expression.as_str())
        .collect();
    if named.is_empty() {
        refusal.message.clone()
    } else {
        format!(
            "with {} as resolved now: {}",
            named.join(", "),
            refusal.message
        )
    }
}

#[cfg(test)]
mod tests;
