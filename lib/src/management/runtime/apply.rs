// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Preparing a definition request against the current configuration: the
//! compile (7.2), its words and the refusals of 7.3, and the preview
//! that stops before the commit.

use super::*;
use crate::application::supplied::{is_version_of_supplied, ADD_AGAIN};
use crate::definition::{CompileContext, DefinitionError, DefinitionIssue, Location};
use crate::management::apply::{self as requests, ApplyMode, ChangeStop, DefinitionRequest};
use crate::management::hosted;

/// A definition request compiled against the current configuration.
pub(super) struct Prepared {
    /// The whole proposed desired state.
    pub(super) desired: DesiredInstance,
    /// The request's words by ID, and the restart of what it makes wait.
    pub(super) directives: Vec<ChangeDirective>,
}

impl Basis {
    /// Compiles `request` against the current configuration, taking new IDs
    /// from `ids`, and checks it: its words name components that it keeps,
    /// and it makes none of the changes 7.3 refuses. Every problem is reported at its
    /// place in the definition.
    pub(super) fn prepare_definition(
        &self,
        request: &DefinitionRequest,
        ids: &mut ComponentIds,
        control: &GraphControl,
        mode: RequestMode,
    ) -> Result<Prepared> {
        if let (
            Some(_),
            DefinitionRequest::Apply { words, .. } | DefinitionRequest::Permanent { words, .. },
        ) = (mode.all_or_nothing, request)
        {
            let issues = super::open_change::refused_words(words);
            if !issues.is_empty() {
                return Err(DefinitionError { issues }.into());
            }
        }
        let with_object = self.with_object(request)?;
        let request = with_object.as_ref().unwrap_or(request);
        let current = &self.current.desired;
        let providers = &self.temporary.providers;
        let (proposed, mut directives) = match request {
            DefinitionRequest::Apply {
                definition,
                mode,
                removals,
                words,
                ..
            } => {
                // The author's definition is compiled against the author's
                // part of the configuration; the host's own components are
                // laid over the result again (4.7).
                let mut authored = hosted::authored(current);
                let mut definition = std::borrow::Cow::Borrowed(definition.as_ref());
                if !removals.is_empty() {
                    let export = CompileContext::new(&self.component_types, &self.instance_id)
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
                }
                let proposed = self.compile_definition(
                    &definition,
                    &authored,
                    *mode == ApplyMode::Merge,
                    control,
                    ids,
                    None,
                )?;
                let directives = words.by_id(&proposed, |begins_again, id| {
                    self.cannot_build_again(&proposed, begins_again, id)
                })?;
                (self.rehost(current, proposed, control, ids)?, directives)
            }
            DefinitionRequest::Permanent { selection, words } => {
                let run = super::super::references::Run {
                    declarations: &current.parameters,
                    parameters: &self.parameters,
                };
                let proposed = requests::make_permanent(
                    current,
                    &self.component_types,
                    providers,
                    &run,
                    selection,
                )?;
                let directives = words.by_id(&proposed, |begins_again, id| {
                    self.cannot_build_again(&proposed, begins_again, id)
                })?;
                (proposed, directives)
            }
            DefinitionRequest::Host(change) => {
                (self.compile_host(change, control, ids)?, Vec::new())
            }
        };
        let replaced: BTreeSet<ComponentId> = directives
            .iter()
            .flat_map(|directive| directive.components().iter().cloned())
            .collect();
        let restarted = self.waiting_restarts(&proposed, control, &replaced);
        if !restarted.is_empty() {
            directives.push(ChangeDirective::Restart(restarted));
        }
        let mut issues = self.refused_versions(&proposed);
        if mode.all_or_nothing.is_some() {
            issues.extend(self.refused_as_all_or_nothing(&proposed, control));
        }
        // Check point 1: the whole proposed state, and the plugin's own
        // rules for what the change adds or updates (5.5).
        let host = self.host_facts();
        let context = self.check_context(&host).with_owner(match request {
            DefinitionRequest::Host(change) => Some(change.owner.as_str()),
            _ => None,
        });
        issues.extend(crate::definition::compatibility_refusals(
            &proposed, &context,
        ));
        if !issues.is_empty() {
            return Err(DefinitionError { issues }.into());
        }
        Ok(Prepared {
            desired: proposed,
            directives,
        })
    }

    /// Checks what `request` writes about components whose object the program supplied: it
    /// has no entry for one that is there. The request comes back with the version of the
    /// type in the entry of its own object, so that this object is what the graph builds.
    fn with_object(&self, request: &DefinitionRequest) -> Result<Option<DefinitionRequest>> {
        let DefinitionRequest::Apply {
            definition, object, ..
        } = request
        else {
            return Ok(None);
        };
        let current = &self.current.desired;
        let mut issues = Vec::new();
        for (section, name, entry) in definition.components() {
            let place = || Location::root().key(section.key()).key(name);
            let mut components = current.topology.components.iter();
            let held = components.find(|component| {
                component.name.as_str() == name.as_str()
                    || entry.id.as_ref() == Some(component.descriptor.id())
            });
            if let Some(held) = held.filter(|held| held.construction.is_supplied()) {
                issues.push(DefinitionIssue::new(
                    place().as_str(),
                    format!(
                        "the program supplied the object of `{}`, so no entry can change it; \
                         {ADD_AGAIN}",
                        held.name
                    ),
                ));
            } else if held.is_some() && object.is_some() {
                issues.push(DefinitionIssue::new(
                    place().as_str(),
                    format!("the instance already has a component named `{name}`"),
                ));
            }
            if entry.version.as_deref().is_some_and(is_version_of_supplied) {
                issues.push(DefinitionIssue::new(
                    place().key("version").as_str(),
                    "this is the version of an object that the program supplied, and no entry \
                     can have it",
                ));
            }
        }
        if !issues.is_empty() {
            return Err(DefinitionError { issues }.into());
        }
        let Some((name, object)) = object else {
            return Ok(None);
        };
        let mut request = request.clone();
        if let DefinitionRequest::Apply { definition, .. } = &mut request {
            for section in crate::definition::RoleSection::ALL {
                if let Some(entry) = definition.section_mut(section).get_mut(name) {
                    entry.version = Some(object.implementation().version.to_string());
                }
            }
        }
        Ok(Some(request))
    }

    /// Compiles `definition` against `base`: as the whole graph, or merged
    /// into it (7.8) and laid over it; as the components of host `owner`
    /// when one is given (4.7). Parameter values count only for what the
    /// compiled definition declares.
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
        let host = self.host_facts();
        let owners = hosted::reserved(&self.host_owners, &self.current.desired);
        let mut context = CompileContext::new(&self.component_types, &self.instance_id)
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
            let mut merged = requests::overlay(base, compiled);
            crate::definition::connect_without_plugins(
                &mut merged,
                &self.current.desired,
                &context,
            );
            Ok(merged)
        } else {
            Ok(crate::definition::compile_with_ids(
                definition, &context, ids,
            )?)
        }
    }

    /// `current` with each component matched against the graph again whose
    /// plugin was not installed when a part that it uses changed (T4).
    pub(super) fn matched_with_plugins(
        &self,
        current: &DesiredInstance,
        control: &GraphControl,
        ids: &mut ComponentIds,
    ) -> Result<DesiredInstance> {
        let host = self.host_facts();
        let owners = hosted::reserved(&self.host_owners, current);
        let context = CompileContext::new(&self.component_types, &self.instance_id)
            .with_provider_registry(&self.temporary.providers)
            .with_parameters(&self.parameters)
            .with_host_facts(&host)
            .with_current(current)
            .with_external_ids(control.allows_external_component_ids())
            .with_host_owners(&owners);
        let compiled = crate::definition::match_with_plugins(&context, ids)?;
        normalize_for_store(requests::overlay(current, compiled), self.keeps())
    }

    /// The changes of a request to `proposed` that 7.3 refuses, each at the
    /// component it changes: another version of the same kind.
    fn refused_versions(&self, proposed: &DesiredInstance) -> Vec<DefinitionIssue> {
        let current = &self.current.desired;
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
            }
        }
        issues
    }

    /// The components of `proposed` that the request makes wait for
    /// another part while they run: a reader of a component the request
    /// removes (`lib/spec/graph_topology.qnt`, T3) that no word of the
    /// request gives a new object. Each is stopped and started again in the same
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

    /// The change `request` would make, computed as an accepted request's
    /// is, without committing anything or allocating IDs for good, with
    /// what then waits.
    pub(super) async fn preview(
        &self,
        request: &DefinitionRequest,
        expected: Option<u64>,
        request_id: &str,
        mode: RequestMode,
    ) -> Result<super::Previewed> {
        let (control, prepared) = self.proposed(request, expected, mode).await?;
        self.previewed(request, request_id, mode, &control, prepared)
            .await
    }

    /// As [`Self::preview`], while a change is carried out. The updates of that change count
    /// as complete, as they are when the previewed request has its turn. None when the
    /// answer needs a part of the graph that the change still works on: the preview then
    /// takes its turn after the change.
    pub(super) async fn preview_during_a_change(
        &self,
        request: &DefinitionRequest,
        expected: Option<u64>,
        request_id: &str,
        mode: RequestMode,
    ) -> Option<Result<super::Previewed>> {
        let mut after = self.clone();
        if let Some(object) = request.object() {
            if let Err(error) = after.take_object(object) {
                return Some(Err(error));
            }
        }
        Arc::make_mut(&mut after.current).pending_updates.clear();
        let preview = async {
            let (control, prepared) = after.proposed(request, expected, mode).await?;
            let directives = prepared.directives.clone();
            let change = after.change_to(&prepared.desired, request_id, &[], directives)?;
            if change.is_some_and(|change| self.is_at_work_on(&self.touched_by(&change))) {
                return Ok(None);
            }
            let planned = after.previewed(request, request_id, mode, &control, prepared);
            // A refusal can come from a part of the graph that the change still works on.
            let Ok(previewed) = planned.await else {
                return Ok(None);
            };
            // The change that is planned can reach further.
            let reached = self.touched_by(&previewed.change);
            Ok((!self.is_at_work_on(&reached)).then_some(previewed))
        };
        preview.await.transpose()
    }

    /// The configuration that `request` proposes, in normal form.
    async fn proposed(
        &self,
        request: &DefinitionRequest,
        expected: Option<u64>,
        mode: RequestMode,
    ) -> Result<(GraphControl, Prepared)> {
        self.ends_the_keeping(request, mode)?;
        if let Some(expected) = expected {
            anyhow::ensure!(
                expected == self.current.revision,
                ManagementError::RevisionConflict {
                    expected,
                    actual: self.current.revision,
                }
            );
        }
        let control = self.graph.get().await?.control();
        let mut ids = ComponentIds::for_request(control.allows_external_component_ids(), None);
        let mut prepared = self.prepare_definition(request, &mut ids, &control, mode)?;
        prepared.desired = normalize_for_store(prepared.desired, self.keeps())?;
        Ok((control, prepared))
    }

    /// What a preview answers for `prepared`.
    async fn previewed(
        &self,
        request: &DefinitionRequest,
        request_id: &str,
        mode: RequestMode,
        control: &GraphControl,
        prepared: Prepared,
    ) -> Result<super::Previewed> {
        let desired = prepared.desired;
        let planned = self
            .plan_updates(&desired, request_id, &prepared.directives)
            .await?;
        let loses = self.losses(&desired, &planned, &control.registry_snapshot());
        let change = self.change_to(&desired, request_id, &planned.updates, prepared.directives)?;
        let mut change =
            change.unwrap_or_else(|| requests::empty_change(self.current.revision, request_id));
        change.mode = mode.change_mode();
        change.owner = request.owner().map(str::to_owned);
        change.erased_unread = erased_unread(&change, mode.change_stop(), &control.observed());
        Ok(super::Previewed {
            change,
            findings: crate::management::Findings::from_waits(
                self.waits_of(&self.current.desired),
                self.waits_of(&desired),
                self.warnings_of(&desired),
            ),
            authored: self.waits_of(&hosted::authored(&desired)),
            loses,
            ends_persistence: self.ends_the_keeping(request, mode)?,
        })
    }
}

/// The connections `change` deletes whose subscriber stays and is not running:
/// what the subscriber has not read on them is erased with them (7.2). A change that stops at
/// once leaves nobody the time to read the rest, so these are all that it deletes.
fn erased_unread(
    change: &ConfigurationChange,
    stop: ChangeStop,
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
            let rests = || {
                let reader = observed.components.get(&connection.subscriber);
                reader.is_some_and(|reader| reader.lifecycle != ComponentLifecycle::Running)
            };
            stop == ChangeStop::StopAtOnce || !reader_deleted && rests()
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
}

/// `authored` without the components a merge removes, by name, with what
/// they hold and their connections, and the readers that stay. Refused at
/// `remove[i]`: a name no component of `authored` has, a name the merge
/// also puts, and a removal from a request that is not a merge. No
/// removal is refused for what a reader requires (T1, T3): each reader the
/// merge does not put is taken from its export, made with `export`, as
/// `authored` has it before the removal, and waits for the removed name. A
/// reader that has no entry (one without a component type) cannot wait,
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
    let named = |id: &ComponentId| {
        authored
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == id)
    };
    let mut readers = Vec::new();
    let without_plugin = crate::definition::without_plugin(authored, export);
    for id in requests::readers_of(authored, &removed) {
        let Some(reader) = named(&id).filter(|reader| !putting.contains(reader.name.as_str()))
        else {
            continue;
        };
        // `connect_without_plugins` makes such a reader wait.
        if without_plugin.contains(&id) {
            continue;
        }
        let section = crate::definition::RoleSection::of(reader.role);
        match crate::definition::export_component(authored, export, &id) {
            Ok(crate::definition::ComponentExport::Entry(entry)) => {
                readers.push((section, reader.name.to_string(), entry));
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
    })
}
