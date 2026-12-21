// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_contracts::sync::MutexExt;
use drasi_lib::graph::LiveAnswer;
use drasi_plugin_sdk::{wire::ApplyUpdateRequest, wire::CreateRequest, wire::UpdateRequest};

pub(super) struct UpdateState {
    request: ApplyUpdateRequest,
    preparing: bool,
    prepared: bool,
    operation: Option<OperationFuture>,
    result: Option<std::result::Result<(), Failure>>,
    completed: bool,
}

impl UpdateState {
    fn succeeded(&self) -> bool {
        self.completed && self.result.as_ref().is_some_and(|result| result.is_ok())
    }

    /// A finished update that left the object usable: it succeeded, or the
    /// plugin reported a refusal or failure that did not change the object.
    pub(super) fn permits_activation(&self) -> bool {
        self.completed
            && self
                .result
                .as_ref()
                .is_some_and(|result| result.as_ref().map_or_else(apply_unchanged, |()| true))
    }
}

/// The SDK's encoding of an apply outcome in the failure data.
fn apply_outcome(failure: &Failure) -> Option<&str> {
    if failure.code != abi::status::FAILED {
        return None;
    }
    failure.data.as_ref()?.get("apply")?.as_str()
}

fn apply_unchanged(failure: &Failure) -> bool {
    matches!(apply_outcome(failure), Some("refused" | "failed"))
}

/// Map a finished native APPLY failure. An interrupted, cancelled or
/// unclassified apply cannot be proven harmless, so it damages the object.
fn apply_error(failure: Failure) -> ApplyError {
    match apply_outcome(&failure) {
        Some("refused") => ApplyError::Refused {
            now_requires: failure
                .data
                .as_ref()
                .and_then(|data| data.get("nowRequires"))
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .flatten(),
            reason: failure.message,
        },
        Some("failed") => ApplyError::Failed(operation_failure(failure)),
        _ => ApplyError::Damaged(operation_failure(failure)),
    }
}

/// Unwrap a host-side step whose failure leaves the object unchanged.
macro_rules! unchanged {
    ($value:expr) => {
        $value.map_err(ApplyError::Failed)?
    };
}

impl PluginComponentProxy {
    /// The settings a declared query's update configuration takes from its
    /// construction: whether its store is volatile, and whether its edges
    /// bootstrap.
    fn query_update(&self) -> Option<(bool, bool)> {
        self.query_construction.as_ref().map(|binding| {
            (
                binding.construction.provider.durability().is_volatile(),
                binding.construction.edge_bootstrap,
            )
        })
    }

    fn update_facts(&self) -> UpdateFacts<'_> {
        UpdateFacts {
            descriptor: &self.descriptor,
            metadata: &self.metadata,
            query: self.query_update(),
        }
    }

    /// The handle that assesses changes while the object runs (7.3).
    pub(super) fn managed_assessor(&self) -> Option<Arc<dyn drasi_lib::graph::LiveAssessor>> {
        let management = self.management?;
        let base = match self.update.try_lock() {
            Ok(update) => match update.as_ref() {
                Some(update) if !update.succeeded() => return None,
                _ => self.creation_request.clone(),
            },
            Err(_) => return None,
        };
        Some(Arc::new(ProxyAssessor {
            inner: Arc::downgrade(&self.inner),
            management,
            descriptor: self.descriptor.clone(),
            metadata: self.metadata.clone(),
            query: self.query_update(),
            base,
        }))
    }

    /// The structural checks and native description shared by assessment and
    /// apply. `proposed_configuration` is the resolved literal configuration.
    fn update_request(
        &self,
        base: &CreateRequest,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
        proposed_configuration: serde_json::Value,
        inputs: Option<&[InputBinding]>,
    ) -> anyhow::Result<UpdateRequest> {
        self.update_facts()
            .update_request(base, current, proposed, proposed_configuration, inputs)
    }

    /// Ask the live object to assess a change. Unsupported, busy and
    /// unresolved-reference changes leave the plan the fingerprints give
    /// (7.3).
    pub(super) fn assess_managed_update(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        let Some(management) = &self.management else {
            return Ok(None);
        };
        if self.inner.retiring.load(Ordering::Acquire)
            || self.inner.stopping.load(Ordering::Acquire)
        {
            return Ok(None);
        }
        let configuration = if self.query_construction.is_some() {
            serde_json::Value::Null
        } else {
            match super::super::factory::literal_configuration(proposed) {
                Ok(configuration) => configuration,
                Err(_) => return Ok(None),
            }
        };
        let base = match self.update.try_lock() {
            Ok(update) => match update.as_ref() {
                Some(update) if !update.succeeded() => return Ok(None),
                _ => self.creation_request.clone(),
            },
            Err(_) => return Ok(None),
        };
        // An object whose configuration the graph changed without it (an
        // input rebound in the graph alone) has no view of the change.
        if !self.update_facts().current_matches(&base, current)? {
            return Ok(None);
        }
        let request = self.update_request(&base, current, proposed, configuration, None)?;
        let Some(assessment) = self.assess_request(management, &request)? else {
            return Ok(None);
        };
        *self.assessment.lock_checked("assessment cache")? = Some((request, assessment.clone()));
        Ok(Some(assessment))
    }

    fn assess_request(
        &self,
        management: &abi::management::PluginManagement,
        request: &UpdateRequest,
    ) -> anyhow::Result<Option<Assessment>> {
        assess_request(&self.inner, &self.metadata, management, request)
    }

    /// The fingerprint of the live assessment this exact update was accepted
    /// from. Without a matching assessment the native recheck decides.
    fn accepted_fingerprint(
        &self,
        request: &UpdateRequest,
        plan: ComponentUpdatePlan,
    ) -> anyhow::Result<Option<String>> {
        let cached = self.assessment.lock_checked("assessment cache")?.take();
        let assessment = match cached {
            Some((assessed, assessment)) if assessed == *request => Some(assessment),
            _ => match &self.management {
                Some(management) => self.assess_request(management, request)?,
                None => None,
            },
        };
        Ok(assessment
            .filter(|assessment| assessment.plan() == Some(plan))
            .and_then(|assessment| assessment.live_facts().map(str::to_owned)))
    }

    pub(super) async fn apply_managed_update(
        &mut self,
        apply: &ApplyContext,
        context: ComponentUpdateContext,
    ) -> std::result::Result<(), ApplyError> {
        unchanged!(self.prepare_managed_update(apply, &context));
        let operation_id = context.operation_id.to_string();
        let existing = self
            .update
            .get_mut()
            .as_ref()
            .filter(|update| update.request.operation_id == operation_id)
            .map(|update| update.request.request.current.clone());
        let base = existing
            .clone()
            .unwrap_or_else(|| self.creation_request.clone());
        let request = unchanged!(self.update_request(
            &base,
            &context.current,
            &context.proposed.specification,
            serde_json::Value::Object(
                context
                    .proposed
                    .configuration()
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.clone()))
                    .collect(),
            ),
            Some(context.proposed.input_bindings()),
        ));
        if let Some(update) = self.update.get_mut().as_ref() {
            if existing.is_some() {
                if update.request.request != request || update.request.plan != context.plan {
                    return Err(ApplyError::Failed(anyhow::anyhow!(
                        "update operation ID was reused for a different request"
                    )));
                }
            } else {
                if !update.permits_activation() {
                    return Err(ApplyError::Failed(anyhow::anyhow!(
                        "component still owns an unfinished or damaging update"
                    )));
                }
                *self.update.get_mut() = None;
            }
        }
        if self.update.get_mut().is_none() {
            let fingerprint = unchanged!(self.accepted_fingerprint(&request, context.plan));
            *self.update.get_mut() = Some(UpdateState {
                request: ApplyUpdateRequest {
                    operation_id,
                    request,
                    plan: context.plan,
                    live_facts: fingerprint,
                },
                preparing: false,
                prepared: false,
                operation: None,
                result: None,
                completed: false,
            });
        }
        let lifecycle = self.lifecycle_request(apply.scope());
        let update = self.update.get_mut().as_mut().context("owned update")?;
        if update.completed {
            return match update.result.as_ref().context("completed update")? {
                Ok(()) => Ok(()),
                Err(failure) => Err(apply_error(failure.clone())),
            };
        }
        let reopen_processing = update.request.plan.mode == ComponentUpdateMode::Restart;
        if !update.prepared {
            if reopen_processing {
                if !update.preparing {
                    // An object that was never started has no stop to
                    // complete: it is at the stop boundary already.
                    let stopped = self.stop.get_mut().completed || !self.activated;
                    if !(stopped && self.stop.get_mut().cleanup_complete) {
                        return Err(ApplyError::Failed(anyhow::anyhow!(
                            "restart update requires completed stop and cleanup"
                        )));
                    }
                    update.preparing = true;
                }
                if let Some(processing) = &mut self.processing {
                    self.stop.get_mut().cleanup_complete = false;
                    processing.open().await.map_err(ApplyError::Failed)?;
                }
            }
            if let Some(reads) = &self.output_reads {
                reads.begin_update();
            }
            update.prepared = true;
        }
        if update.result.is_none() {
            if update.operation.is_none() {
                let payload = wire::encode(&lifecycle.with_update(update.request.clone()))
                    .map_err(ApplyError::Damaged)?;
                let apply_fn = self
                    .management
                    .as_ref()
                    .and_then(|management| management.apply)
                    .context("plugin management table lacks an entry it was validated to have")?;
                match self.inner.begin_with(
                    abi::operation::APPLY,
                    &payload,
                    // SAFETY: the arguments are the ones the ABI passed to this callback, so
                    // the callee's `# Safety` contract is this callback's own.
                    |state, input, out| unsafe { apply_fn(state, input, out) },
                ) {
                    Ok(operation) => update.operation = Some(operation),
                    Err(error) => {
                        // The native side never accepted this apply.
                        update.result = Some(Err(Failure::failed(
                            drasi_contracts::ErrorChain(&error).to_string(),
                        )
                        .with_data(serde_json::json!({ "apply": "failed" }))));
                    }
                }
            }
            if let Some(operation) = update.operation.as_mut() {
                let result = operation.await;
                update.operation.take();
                update.result = Some(result.and_then(|bytes| {
                    if bytes.is_empty() {
                        Ok(())
                    } else {
                        Err(Failure::protocol("update returned unexpected data"))
                    }
                }));
            }
        }
        if reopen_processing {
            if let Some(processing) = &mut self.processing {
                processing.close().await.map_err(ApplyError::Damaged)?;
            }
            self.stop.get_mut().cleanup_complete = true;
        }
        if let Err(failure) = update.result.as_ref().context("finished update")? {
            update.completed = true;
            if apply_unchanged(failure) {
                if let Some(reads) = &self.output_reads {
                    reads.finish_update();
                }
            }
            return Err(apply_error(failure.clone()));
        }
        self.finish_managed_update().map_err(ApplyError::Damaged)
    }

    fn prepare_managed_update(
        &self,
        apply: &ApplyContext,
        context: &ComponentUpdateContext,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !context.operation_id.trim().is_empty()
                && context.plan.mode != ComponentUpdateMode::Recreate
                && UpdateBoundary::from(context.plan.mode) == apply.boundary()
                && self
                    .metadata
                    .capabilities
                    .update_modes
                    .contains(&context.plan.mode),
            "instance cannot apply the requested update mode"
        );
        anyhow::ensure!(
            self.management.is_some(),
            "component does not export management"
        );
        anyhow::ensure!(
            !self.inner.retiring.load(Ordering::Acquire)
                && !self.inner.stopping.load(Ordering::Acquire),
            "update requires completed lifecycle work"
        );
        anyhow::ensure!(
            context.proposed.component_id == *self.descriptor.id(),
            "retained-object update cannot change identity, ports or resource bindings"
        );
        let scope = self
            .construction_scope
            .as_ref()
            .context("managed update requires its actual construction scope")?;
        anyhow::ensure!(
            scope.instance_id == context.proposed.instance_id.as_ref()
                && scope.graph_id == context.proposed.graph_id.as_ref()
                && scope.generation == context.proposed.generation.0,
            "update belongs to a different object lifetime"
        );
        Ok(())
    }

    fn finish_managed_update(&mut self) -> anyhow::Result<()> {
        let update = self.update.get_mut().as_mut().context("owned update")?;
        let actual = self.inner.inspect()?;
        anyhow::ensure!(
            actual.descriptor == self.descriptor
                && actual.capabilities == self.metadata.capabilities
                && actual.state_reads == self.state_reads
                && actual.queries.keys().eq(self.query_descriptions.keys()),
            "update changed an immutable descriptor or capability"
        );
        self.metadata
            .configuration
            .validate(&self.inner.configuration()?)?;
        if let Some(reads) = &self.output_reads {
            reads.refresh_queries(&actual.queries, update.request.plan.data)?;
            reads.finish_update();
            if update.request.plan.mode == ComponentUpdateMode::InPlace {
                reads.recovery_ready();
            }
        }
        self.creation_request = update.request.request.proposed.clone();
        if let Some(binding) = &mut self.query_construction {
            let description = actual
                .queries
                .get(&PortId::try_new("out")?)
                .context("updated configured query omitted its output description")?;
            binding.construction.definition.outbox_capacity = description.outbox_capacity;
        }
        self.query_descriptions = actual.queries;
        update.completed = true;
        Ok(())
    }
}

#[async_trait]
impl ComponentManagement for PluginComponentProxy {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        self.assess_managed_update(current, proposed)
    }
    fn live_assessor(&self) -> Option<Arc<dyn drasi_lib::graph::LiveAssessor>> {
        self.managed_assessor()
    }

    async fn apply(
        &mut self,
        context: &ApplyContext,
        update: ComponentUpdateContext,
    ) -> std::result::Result<(), ApplyError> {
        self.apply_managed_update(context, update).await
    }
}

/// What an update request is checked against and built from.
struct UpdateFacts<'a> {
    descriptor: &'a ComponentDescriptor,
    metadata: &'a FactoryMetadata,
    /// A declared query's construction settings ([`PluginComponentProxy::query_update`]).
    query: Option<(bool, bool)>,
}

impl UpdateFacts<'_> {
    /// Whether `base`, the request the object was built or last updated
    /// from, is `current`'s; it holds resolved values where the stored
    /// recipe holds references.
    fn current_matches(
        &self,
        base: &CreateRequest,
        current: &ComponentSpecification,
    ) -> anyhow::Result<bool> {
        Ok(match self.update_configuration(current)? {
            Some(configuration) => configuration == base.configuration,
            None => super::super::factory::assessment::matches_resolved(
                &current.configuration,
                &base.configuration,
            ),
        })
    }

    fn update_configuration(
        &self,
        specification: &ComponentSpecification,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        self.query
            .map(|(volatile, edge_bootstrap)| {
                super::super::factory::query::configuration_for_update(
                    specification,
                    Some(volatile),
                    Some(edge_bootstrap),
                )
            })
            .transpose()
    }

    fn update_request(
        &self,
        base: &CreateRequest,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
        proposed_configuration: serde_json::Value,
        inputs: Option<&[InputBinding]>,
    ) -> anyhow::Result<UpdateRequest> {
        anyhow::ensure!(
            current.descriptor == *self.descriptor
                && proposed.descriptor == *self.descriptor
                && current.dependencies == proposed.dependencies,
            "retained-object update cannot change identity, ports or resource bindings"
        );
        let implementation = &self.metadata.implementation;
        anyhow::ensure!(
            &current.implementation == implementation
                && &proposed.implementation == implementation
                && current.configuration_version == proposed.configuration_version
                && (self.query.is_some()
                    || current.configuration_version == self.metadata.configuration_version),
            "retained-object update cannot change its factory or configuration version"
        );
        anyhow::ensure!(
            self.current_matches(base, current)?,
            "update's previous configuration is stale"
        );
        let mut next = base.clone();
        next.configuration = match self.update_configuration(proposed)? {
            Some(configuration) => configuration,
            None => proposed_configuration,
        };
        next.update_directive = None;
        if let Some(inputs) = inputs.filter(|_| self.metadata.capabilities.binds_inputs) {
            next.inputs = inputs.to_vec();
        }
        self.metadata.configuration.validate(&next.configuration)?;
        Ok(UpdateRequest {
            current: base.clone(),
            proposed: next,
        })
    }
}

/// Asks the plugin instance to assess `request`; unsupported and busy
/// answers are `None`.
fn assess_request(
    inner: &RemoteComponent,
    metadata: &FactoryMetadata,
    management: &abi::management::PluginManagement,
    request: &UpdateRequest,
) -> anyhow::Result<Option<Assessment>> {
    Ok(assess_busy(inner, metadata, management, request)?.flatten())
}

/// Asks the plugin instance to assess `request`: `None` when it is busy,
/// `Some(None)` when it does not assess the change.
fn assess_busy(
    inner: &RemoteComponent,
    metadata: &FactoryMetadata,
    management: &abi::management::PluginManagement,
    request: &UpdateRequest,
) -> anyhow::Result<Option<Option<Assessment>>> {
    let payload = serde_json::to_vec(request)?;
    anyhow::ensure!(
        payload.len() <= abi::MAX_METADATA_BYTES,
        "update request exceeds size limit"
    );
    // SAFETY: the callback table was validated when it was bound and its context stays
    // retained until release; the call follows the callback's ABI contract.
    let response = unsafe {
        take_reply(management.assess.context(
            "plugin management table lacks an entry it was validated to have",
        )?(
            inner.raw.state, abi::BorrowedBytes::new(&payload)
        ))
    };
    let response = match response {
        Ok(response) => response,
        Err(failure) if failure.code == abi::status::BUSY => return Ok(None),
        Err(failure) if failure.code == abi::status::UNSUPPORTED => return Ok(Some(None)),
        Err(failure) => return Err(operation_failure(failure)),
    };
    anyhow::ensure!(
        response.len() <= abi::MAX_METADATA_BYTES,
        "assessment exceeds size limit"
    );
    let assessment: Assessment = serde_json::from_slice(&response)?;
    if let Some(plan) = assessment.plan() {
        anyhow::ensure!(
            plan.mode == ComponentUpdateMode::Recreate
                || metadata.capabilities.update_modes.contains(&plan.mode),
            "instance returned an undeclared update boundary"
        );
    }
    Ok(Some(Some(assessment)))
}

/// A running plugin object's assessor: the plugin instance, asked with the
/// request the object was last configured from (7.3). A busy instance is
/// asked again for a short while; one that stays busy (a source waiting in
/// its data call) cannot be asked, and the plan takes its kind's declared
/// boundary, which the instance checks again when the update is applied.
struct ProxyAssessor {
    inner: std::sync::Weak<RemoteComponent>,
    management: abi::management::PluginManagement,
    descriptor: ComponentDescriptor,
    metadata: FactoryMetadata,
    query: Option<(bool, bool)>,
    base: CreateRequest,
}

// SAFETY: the management table holds only callbacks, which the ABI requires
// to be thread-safe.
unsafe impl Send for ProxyAssessor {}
// SAFETY: as for `Send` above.
unsafe impl Sync for ProxyAssessor {}

impl drasi_lib::graph::LiveAssessor for ProxyAssessor {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<LiveAnswer> {
        let Some(inner) = self.inner.upgrade() else {
            return Ok(LiveAnswer::Unavailable);
        };
        let configuration = if self.query.is_some() {
            serde_json::Value::Null
        } else {
            match super::super::factory::literal_configuration(proposed) {
                Ok(configuration) => configuration,
                Err(_) => return Ok(LiveAnswer::Assessed(None)),
            }
        };
        let facts = UpdateFacts {
            descriptor: &self.descriptor,
            metadata: &self.metadata,
            query: self.query,
        };
        // The assessor describes the object as the graph last had it; an
        // object since rebuilt or updated, or whose configuration the graph
        // changed without it, cannot be asked through it.
        if !facts.current_matches(&self.base, current)? {
            return Ok(LiveAnswer::Unavailable);
        }
        let request = facts.update_request(&self.base, current, proposed, configuration, None)?;
        for _ in 0..ASSESS_ATTEMPTS {
            if inner.retiring.load(Ordering::Acquire) || inner.stopping.load(Ordering::Acquire) {
                return Ok(LiveAnswer::Unavailable);
            }
            match assess_busy(&inner, &self.metadata, &self.management, &request)? {
                Some(answer) => return Ok(LiveAnswer::Assessed(answer)),
                None => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        }
        Ok(LiveAnswer::Unavailable)
    }
}

/// How often a running object's assessor asks a busy instance.
const ASSESS_ATTEMPTS: usize = 50;
