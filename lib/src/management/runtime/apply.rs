// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Preparing a definition request against the current configuration: the
//! compile (7.2), its directives and the refusals of 7.3, and the preview
//! that stops before the commit.

use super::*;
use crate::definition::{CompileContext, DefinitionError, DefinitionIssue};
use crate::management::apply::{self as requests, ApplyMode, DefinitionRequest};
use crate::management::hosted;

/// A definition request compiled against the current configuration.
pub(super) struct Prepared {
    /// The whole proposed desired state.
    pub(super) desired: DesiredInstance,
    /// The request's directives, by ID.
    pub(super) directives: Vec<ChangeDirective>,
}

impl Driver {
    /// Compiles `request` against the current configuration, taking new IDs
    /// from `ids`, and checks it: its directives name what they apply to,
    /// and it makes none of the changes 7.3 refuses. Every problem is reported at its
    /// place in the definition.
    pub(super) fn prepare_definition(
        &self,
        request: &DefinitionRequest,
        ids: &mut ComponentIds,
        control: &GraphControl,
    ) -> Result<Prepared> {
        let current = &self.current.desired;
        let providers = &self.temporary.providers;
        let mut readers = BTreeSet::new();
        let (proposed, mut directives) = match request {
            DefinitionRequest::Apply {
                definition,
                mode,
                removals,
                ..
            } => {
                // The author's definition is compiled against the author's
                // part of the configuration; the host's own components are
                // laid over the result again (4.7).
                let mut authored = hosted::authored(current);
                let mut definition = std::borrow::Cow::Borrowed(definition.as_ref());
                if !removals.is_empty() {
                    let export = CompileContext::new(&self.factories, &self.instance_id)
                        .with_provider_registry(providers);
                    let removed =
                        without_removals(&authored, &definition, *mode, removals, &export)?;
                    authored = removed.base;
                    // Each component that reads a removed one is compiled
                    // again from its export: it waits for that name (T3).
                    let merged = definition.to_mut();
                    for (section, name, entry) in removed.readers {
                        merged.section_mut(section).insert(name, entry);
                    }
                    readers = removed.ids;
                }
                let proposed = self.compile_definition(
                    &definition,
                    &authored,
                    *mode == ApplyMode::Merge,
                    control,
                    ids,
                    None,
                )?;
                let directives = requests::directive_ids(request.directives(), &proposed)?;
                (self.rehost(current, proposed, control, ids)?, directives)
            }
            DefinitionRequest::Permanent { selection, .. } => {
                let run = super::super::references::Run {
                    declarations: &current.parameters,
                    parameters: &self.parameters,
                };
                let proposed =
                    requests::make_permanent(current, &self.factories, providers, &run, selection)?;
                let directives = requests::directive_ids(request.directives(), &proposed)?;
                (proposed, directives)
            }
            DefinitionRequest::Host(change) => {
                (self.compile_host(change, control, ids)?, Vec::new())
            }
        };
        let recreated = self.host_recreations(&proposed, control);
        if !recreated.is_empty() {
            directives.push(ChangeDirective::Replace(recreated));
        }
        let resolved = self.resolved_recreations(&proposed, control, &readers);
        if !resolved.is_empty() {
            directives.push(ChangeDirective::Replace(resolved));
        }
        let replaced: BTreeSet<ComponentId> = directives
            .iter()
            .flat_map(|directive| match directive {
                ChangeDirective::Replace(ids) => ids.clone(),
                _ => Vec::new(),
            })
            .collect();
        let restarted = self.waiting_restarts(&proposed, control, &replaced);
        if !restarted.is_empty() {
            directives.push(ChangeDirective::Restart(restarted));
        }
        let mut issues = self.refused_updates(&proposed, &directives, control);
        // Check point 1: the whole proposed state, and the plugin's own
        // rules for what the change adds or updates (5.5).
        let host = self.host_facts();
        let resources = self.resource_claims()?;
        let context =
            crate::definition::CheckContext::new(&self.factories, &self.temporary.providers, &host)
                .with_current(current)
                .with_declarations(&self.declarations)
                .with_resources(&resources)
                .with_owner(match request {
                    DefinitionRequest::Host(change) => Some(change.owner.as_str()),
                    _ => None,
                });
        issues.extend(crate::definition::compatibility_refusals(
            &proposed,
            &context,
            crate::definition::CheckPoint::Configuration,
        ));
        if !issues.is_empty() {
            return Err(DefinitionError { issues }.into());
        }
        Ok(Prepared {
            desired: proposed,
            directives,
        })
    }

    /// Compiles `definition` against `base`: as the whole graph, or merged
    /// into it (7.8) and laid over it; as the components of host `owner`
    /// when one is given (4.7). Parameter values and application
    /// constructors count only for what the compiled definition declares: a
    /// constructor stays supplied after its component is removed.
    pub(super) fn compile_definition(
        &self,
        definition: &crate::definition::GraphDefinition,
        base: &DesiredInstance,
        merge: bool,
        control: &GraphControl,
        ids: &mut ComponentIds,
        owner: Option<&str>,
    ) -> Result<DesiredInstance> {
        let declared = |name: &String| {
            definition.parameters.contains_key(name) || merge && base.parameters.contains_key(name)
        };
        let parameters: BTreeMap<String, serde_json::Value> = self
            .parameters
            .iter()
            .filter(|(name, _)| declared(name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let applications: BTreeSet<String> = self
            .applications
            .names()
            .into_iter()
            .filter(|name| {
                definition.components().any(|(_, each, entry)| {
                    each == name && crate::definition::is_application_kind(&entry.kind)
                })
            })
            .collect();
        let mut host = self.host_facts();
        host.application_components = applications;
        let owners = hosted::reserved(&self.host_owners, &self.current.desired);
        let mut context = CompileContext::new(&self.factories, &self.instance_id)
            .with_provider_registry(&self.temporary.providers)
            .with_parameters(&parameters)
            .with_host_facts(&host)
            .with_current(base)
            .with_external_ids(control.allows_external_component_ids())
            .with_host_owners(&owners);
        if let Some(owner) = owner {
            context = context.with_owner(owner);
        }
        if self.current.revision == 0 {
            context = context.unseeded();
        }
        if merge {
            let compiled = crate::definition::compile_merge(definition, &context, ids)?;
            Ok(requests::overlay(base, compiled))
        } else {
            Ok(crate::definition::compile_with_ids(
                definition, &context, ids,
            )?)
        }
    }

    /// The changes of a request to `proposed` that 7.3 refuses, each at the
    /// component it changes: a version-only change; an application
    /// component changed other than by a rename, unless `replace` builds it
    /// again; a second update of a component whose earlier update is
    /// incomplete; and new inputs of a created component whose factory binds
    /// its own inputs, unless `replace` recreates it.
    fn refused_updates(
        &self,
        proposed: &DesiredInstance,
        directives: &[ChangeDirective],
        control: &GraphControl,
    ) -> Vec<DefinitionIssue> {
        let current = &self.current.desired;
        let directed = |replace: bool| -> BTreeSet<&ComponentId> {
            directives
                .iter()
                .flat_map(|directive| match (directive, replace) {
                    (ChangeDirective::Replace(ids), true)
                    | (ChangeDirective::Restart(ids), false) => ids.iter().collect(),
                    _ => Vec::new(),
                })
                .collect()
        };
        let (replace, restart) = (directed(true), directed(false));
        let publication = control.registry_snapshot();
        let mut issues = Vec::new();
        for after in &proposed.topology.components {
            let id = after.descriptor.id();
            let Some(before) = current
                .topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == id)
            else {
                continue;
            };
            let (ComponentConstruction::Factory(old), ComponentConstruction::Factory(new)) =
                (&before.construction, &after.construction)
            else {
                continue;
            };
            let location = requests::component_location(proposed, id).unwrap_or_default();
            let name = &after.name;
            if old.implementation.name == new.implementation.name
                && old.implementation.version != new.implementation.version
            {
                issues.push(DefinitionIssue::new(
                    format!("{location}.version"),
                    format!(
                        "component `{name}` is version {} of kind `{}`; a component's version cannot change in place (CW-95)",
                        old.implementation.version, old.implementation.name
                    ),
                ));
                continue;
            }
            let changed = old != new
                || before.descriptor != after.descriptor
                || before.role != after.role
                || before.streams != after.streams;
            if changed
                && !replace.contains(id)
                && crate::application::kinds::is_application(&old.implementation)
            {
                issues.push(DefinitionIssue::new(
                    location.clone(),
                    format!(
                        "application component `{name}` cannot change in place, only be renamed; the `replace` directive builds it again"
                    ),
                ));
                continue;
            }
            if changed || replace.contains(id) || restart.contains(id) {
                if let Some(pending) = self
                    .current
                    .pending_updates
                    .iter()
                    .find(|pending| &pending.component_id == id)
                {
                    issues.push(DefinitionIssue::new(
                        location.clone(),
                        format!(
                            "component `{name}` has an incomplete accepted update (operation {}); it can be updated again once that update completes",
                            pending.operation_id
                        ),
                    ));
                    continue;
                }
            }
            if !replace.contains(id) && self.rebinds_inputs(&publication, proposed, id, old) {
                issues.push(DefinitionIssue::new(
                    format!("{location}.inputs"),
                    format!(
                        "component `{name}` binds its own inputs, which cannot change while it is built (CW-94); the `replace` directive recreates it with its new inputs"
                    ),
                ));
            }
        }
        issues
    }

    /// The components of `proposed` whose wait for a part this request
    /// resolves (`lib/spec/graph_topology.qnt`, T4), and the `readers` of a
    /// component the request removes, which now wait for it (T3), while they
    /// are built and their factory binds its own inputs. The request has no
    /// fault of its own (T1), so each is recreated with its new inputs in
    /// the same request (CW-94).
    pub(super) fn resolved_recreations(
        &self,
        proposed: &DesiredInstance,
        control: &GraphControl,
        readers: &BTreeSet<ComponentId>,
    ) -> Vec<ComponentId> {
        let publication = control.registry_snapshot();
        let current = &self.current.desired;
        let none = crate::management::Awaiting::default();
        current
            .topology
            .components
            .iter()
            .filter_map(|component| {
                let id = component.descriptor.id();
                let before = current
                    .configuration
                    .components
                    .get(id)
                    .map_or(&none, |record| &record.awaiting);
                let after = proposed
                    .configuration
                    .components
                    .get(id)
                    .map(|record| &record.awaiting);
                let kept = proposed
                    .topology
                    .components
                    .iter()
                    .any(|component| component.descriptor.id() == id);
                let ComponentConstruction::Factory(specification) = &component.construction else {
                    return None;
                };
                ((!before.is_empty() && after != Some(before) || readers.contains(id))
                    && kept
                    && self.rebinds_inputs(&publication, proposed, id, specification))
                .then(|| id.clone())
            })
            .collect()
    }

    /// The components of `proposed` that the request makes wait for
    /// another part while they run: a reader of a component the request
    /// removes (`lib/spec/graph_topology.qnt`, T3) that no plan and no
    /// `replace` rebuilds. Each is stopped and started again in the same
    /// request (a `restart`): the drain of the removed connection leaves it
    /// Quiesced, and its start waits, so it is Blocked and says what it
    /// waits for. A component the request recreates (`replaced`) is left
    /// to that, and one that does not run already says what it waits for.
    pub(super) fn waiting_restarts(
        &self,
        proposed: &DesiredInstance,
        control: &GraphControl,
        replaced: &BTreeSet<ComponentId>,
    ) -> Vec<ComponentId> {
        let observed = control.observed();
        let current = &self.current.desired;
        proposed
            .configuration
            .components
            .iter()
            .filter(|(id, record)| {
                !record.awaiting.is_empty()
                    && current
                        .configuration
                        .components
                        .get(*id)
                        .map(|before| &before.awaiting)
                        != Some(&record.awaiting)
                    && !replaced.contains(*id)
                    && current
                        .topology
                        .components
                        .iter()
                        .any(|component| component.descriptor.id() == *id)
                    && observed
                        .components
                        .get(*id)
                        .is_some_and(|component| component.state().is_active())
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Whether the request to `proposed` changes the inputs of component
    /// `id`, built from `specification`, while it is built and its factory
    /// binds its own inputs, which needs it recreated (CW-94).
    pub(super) fn rebinds_inputs(
        &self,
        publication: &crate::graph::GraphRegistrySnapshot,
        proposed: &DesiredInstance,
        id: &ComponentId,
        specification: &crate::graph::ComponentSpecification,
    ) -> bool {
        let created = publication
            .observed
            .components
            .get(id)
            .is_some_and(|node| node.realization == RealizationState::Created);
        created
            && self
                .factories
                .get(&specification.implementation)
                .is_some_and(|factory| factory.binds_inputs())
            && update_planning::input_descriptions(&self.current.desired.topology, id)
                != update_planning::input_descriptions(&proposed.topology, id)
    }

    /// The change `request` would make, computed as an accepted request's
    /// is, without committing anything or allocating IDs for good, with
    /// what then waits.
    pub(super) async fn preview(
        &mut self,
        request: DefinitionRequest,
        expected: Option<u64>,
        request_id: Option<String>,
    ) -> Result<super::Previewed> {
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            ManagementError::Closed
        );
        self.settle_realization().await?;
        self.refresh_committed().await?;
        if let Some(expected) = expected {
            anyhow::ensure!(
                expected == self.current.revision,
                ManagementError::RevisionConflict {
                    expected,
                    actual: self.current.revision,
                }
            );
        }
        let request_id = request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let control = self.graph.get().await?.control();
        let mut ids = ComponentIds::for_request(control.allows_external_component_ids(), None);
        let prepared = self.prepare_definition(&request, &mut ids, &control)?;
        let desired = self.normalize_desired(prepared.desired)?;
        let (updates, _) = self
            .assess_transition(
                &desired,
                &request_id,
                &prepared.directives,
                &BTreeMap::new(),
            )
            .await?;
        let change = super::super::configuration_change(
            &self.current,
            &desired,
            &request_id,
            &updates,
            prepared.directives,
        )?;
        let mut change =
            change.unwrap_or_else(|| requests::empty_change(self.current.revision, &request_id));
        change.owner = request.owner().map(str::to_owned);
        change.erased_unread = erased_unread(&change, &control.observed());
        Ok(super::Previewed {
            change,
            findings: crate::management::Findings::between(&self.current.desired, &desired),
            authored: crate::management::findings(&hosted::authored(&desired)),
        })
    }
}

/// The connections `change` deletes whose subscriber stays and is not running:
/// what the subscriber has not read on them is erased with them (7.2).
fn erased_unread(
    change: &ConfigurationChange,
    observed: &ObservedGraph,
) -> Vec<drasi_contracts::configuration_change::ConnectionKey> {
    use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
    change
        .operations
        .iter()
        .filter_map(|operation| match operation {
            ConfigurationOperation::Deleted {
                before: ChangeRecord::Connection(connection),
            } => Some(connection),
            _ => None,
        })
        .filter(|connection| {
            let reader_deleted = change.operations.iter().any(|operation| {
                matches!(operation, ConfigurationOperation::Deleted {
                    before: ChangeRecord::Component(component),
                } if component.id == connection.subscriber)
            });
            !reader_deleted
                && observed
                    .components
                    .get(&connection.subscriber)
                    .is_some_and(|reader| reader.lifecycle != ComponentLifecycle::Running)
        })
        .map(|connection| connection.key())
        .collect()
}

/// What a merge's removals leave: the author's configuration without the
/// removed components, and the entry of each component that stays and reads
/// one of them, which the merge compiles again so that it waits for that
/// name (`lib/spec/graph_topology.qnt`, T3).
struct Removed {
    base: DesiredInstance,
    readers: Vec<(
        crate::definition::RoleSection,
        String,
        crate::definition::ComponentEntry,
    )>,
    ids: BTreeSet<ComponentId>,
}

/// `authored` without the components a merge removes, by name, with what
/// they hold and their connections, and the readers that stay. Refused at
/// `remove[i]`: a name no component of `authored` has, a name the merge
/// also puts, and a removal from a request that is not a merge. No
/// removal is refused for what a reader requires (T1, T3): each reader the
/// merge does not put is taken from its export, made with `export`, as
/// `authored` has it before the removal, and waits for the removed name. A
/// reader that has no entry (an object the program supplied) cannot wait,
/// and the removal is refused at `remove`.
fn without_removals(
    authored: &DesiredInstance,
    definition: &crate::definition::GraphDefinition,
    mode: ApplyMode,
    removals: &[String],
    export: &CompileContext<'_>,
) -> Result<Removed> {
    let mut issues = Vec::new();
    if mode != ApplyMode::Merge {
        issues.push(DefinitionIssue::new(
            "remove",
            "only a partial definition (a merge) names removals",
        ));
        return Err(DefinitionError { issues }.into());
    }
    let putting: BTreeSet<&str> = definition
        .components()
        .map(|(_, name, _)| name.as_str())
        .collect();
    let mut removed = BTreeSet::new();
    for (index, name) in removals.iter().enumerate() {
        if putting.contains(name.as_str()) {
            issues.push(DefinitionIssue::new(
                format!("remove[{index}]"),
                format!("the request both puts and removes `{name}`"),
            ));
            continue;
        }
        match authored
            .topology
            .components
            .iter()
            .find(|component| component.name.as_str() == name)
        {
            Some(component) => {
                removed.insert(component.descriptor.id().clone());
            }
            None => issues.push(DefinitionIssue::new(
                format!("remove[{index}]"),
                format!("no component of the configuration is named `{name}`"),
            )),
        }
    }
    if !issues.is_empty() {
        issues.dedup_by(|a, b| a.location == b.location && a.message == b.message);
        return Err(DefinitionError { issues }.into());
    }
    removed.extend(own_helpers(authored, &removed));
    let named = |id: &ComponentId| {
        authored
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == id)
    };
    let gone: BTreeSet<String> = removed
        .iter()
        .filter_map(&named)
        .map(|component| component.name.to_string())
        .collect();
    let names: BTreeSet<String> = authored
        .topology
        .components
        .iter()
        .map(|component| component.name.to_string())
        .collect();
    let mut readers = Vec::new();
    let mut ids = BTreeSet::new();
    for id in requests::readers_of(authored, &removed) {
        let Some(reader) = named(&id).filter(|reader| !putting.contains(reader.name.as_str()))
        else {
            continue;
        };
        let section = crate::definition::RoleSection::of(reader.role);
        match crate::definition::export_component(authored, export, &id) {
            Ok(crate::definition::ComponentExport::Entry(mut entry)) => {
                hosted::rewire(&mut entry, &gone, &BTreeMap::new(), &names);
                readers.push((section, reader.name.to_string(), entry));
                ids.insert(id);
            }
            Ok(crate::definition::ComponentExport::NoEntry(reason)) => {
                issues.push(DefinitionIssue::new(
                    "remove",
                    format!(
                        "component `{}` reads a component the request removes and cannot wait for it ({reason}); remove it too",
                        reader.name
                    ),
                ));
            }
            Err(refused) => issues.push(DefinitionIssue::new(
                format!("{}.{}", section.key(), reader.name),
                refused.to_string(),
            )),
        }
    }
    if !issues.is_empty() {
        return Err(DefinitionError { issues }.into());
    }
    Ok(Removed {
        base: requests::without(authored, &removed),
        readers,
        ids,
    })
}

/// The scheduled sources that only the components `removed` read: a query
/// built directly brings its own, and it goes with the query.
fn own_helpers(authored: &DesiredInstance, removed: &BTreeSet<ComponentId>) -> Vec<ComponentId> {
    use crate::graph::ComponentFactory as _;
    let timer = crate::graph::QueryScheduledSourceFactory::default()
        .descriptor()
        .implementation
        .clone();
    let topology = &authored.topology;
    topology
        .components
        .iter()
        .filter(|component| {
            matches!(
                &component.construction,
                crate::graph::ComponentConstruction::Factory(specification)
                    if specification.implementation == timer
            )
        })
        .map(|component| component.descriptor.id())
        .filter(|helper| !removed.contains(*helper))
        .filter(|helper| {
            let mut readers = topology
                .relationships
                .iter()
                .filter(|relationship| &relationship.definition.from.component == *helper)
                .map(|relationship| &relationship.definition.to.component)
                .peekable();
            readers.peek().is_some() && readers.all(|reader| removed.contains(reader))
        })
        .cloned()
        .collect()
}
