// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The settings outside `config` that may take an environment or parameter
//! reference (3.10): resolving them for a run, and the field each was
//! written in.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;

use super::error::Location;
use super::{
    Admission, BootstrapEntry, ComponentEntry, Defaults, DefinitionIssue, Delivery,
    GraphDefinition, InputEntry, InstanceSettings, PipeEntry, PolicyEntry, ResultsEntry,
    RoleSection, Setting, SnapshotsEntry, TelemetryEntry,
};
use crate::management::references::{self, Piece, Run};
use crate::management::{ComponentBindings, DesiredInstance};

/// Resolves the settings of a definition, or of the authored parts of a
/// stored desired state, for one run.
pub(crate) struct Settings<'r> {
    run: Run<'r>,
    /// Whether each reference is replaced with its value.
    replace: bool,
    /// Each reference as written, by the field it was written in.
    pub(crate) expressions: BTreeMap<String, String>,
    pub(crate) issues: Vec<DefinitionIssue>,
}

impl<'r> Settings<'r> {
    pub(crate) fn new(run: Run<'r>, replace: bool) -> Self {
        Self {
            run,
            replace,
            expressions: BTreeMap::new(),
            issues: Vec::new(),
        }
    }

    /// A setting that is not text: a reference is its whole value.
    fn value<T: DeserializeOwned>(&mut self, setting: &mut Option<Setting<T>>, at: &Location) {
        if let Some(setting) = setting {
            self.one(setting, at);
        }
    }

    fn one<T: DeserializeOwned>(&mut self, setting: &mut Setting<T>, at: &Location) {
        let Setting::Reference(expression) = setting else {
            return;
        };
        let expression = expression.clone();
        self.expressions
            .insert(at.as_str().to_owned(), expression.clone());
        let resolved = whole(&expression)
            .and_then(|()| references::evaluate(&expression, &self.run))
            .and_then(|value| references::convert::<T>(&value));
        match resolved {
            Ok(value) if self.replace => *setting = Setting::Value(value),
            Ok(_) => {}
            Err(message) => self.problem(at, &expression, message),
        }
    }

    /// A string setting: parameter references may be part of a longer
    /// string, and `$${` writes a literal `${`.
    fn text(&mut self, setting: &mut Option<Setting<String>>, at: &Location) {
        let Some(setting) = setting else {
            return;
        };
        match setting {
            Setting::Value(text) => {
                if let Ok(Some(unescaped)) = unescaped(text) {
                    if self.replace {
                        *text = unescaped;
                    }
                }
            }
            Setting::Reference(expression) => {
                let expression = expression.clone();
                self.expressions
                    .insert(at.as_str().to_owned(), expression.clone());
                match references::evaluate(&expression, &self.run).and_then(references::text) {
                    Ok(text) if self.replace => *setting = Setting::Value(text),
                    Ok(_) => {}
                    Err(message) => self.problem(at, &expression, message),
                }
            }
        }
    }

    fn problem(&mut self, at: &Location, expression: &str, message: String) {
        self.issues.push(DefinitionIssue::new(
            at.as_str(),
            format!("`{expression}`: {message}"),
        ));
    }

    /// Every setting of a definition.
    pub(crate) fn definition(&mut self, definition: &mut GraphDefinition) {
        let root = Location::root();
        if let Some(instance) = &mut definition.instance {
            self.instance(instance, &root.key("instance"));
        }
        if let Some(defaults) = &mut definition.defaults {
            self.defaults(defaults, &root.key("defaults"));
        }
        for section in RoleSection::ALL {
            for (name, entry) in definition.section_mut(section) {
                self.component(entry, &root.key(section.key()).key(name));
            }
        }
    }

    fn instance(&mut self, instance: &mut InstanceSettings, at: &Location) {
        for (key, setting) in [
            ("activationTimeoutMs", &mut instance.activation_timeout_ms),
            ("startupTimeoutMs", &mut instance.startup_timeout_ms),
            ("shutdownTimeoutMs", &mut instance.shutdown_timeout_ms),
            (
                "constructionTimeoutMs",
                &mut instance.construction_timeout_ms,
            ),
            (
                "resourceConstructionTimeoutMs",
                &mut instance.resource_construction_timeout_ms,
            ),
            ("cleanupTimeoutMs", &mut instance.cleanup_timeout_ms),
        ] {
            self.value(setting, &at.key(key));
        }
        self.value(&mut instance.feedback_shutdown, &at.key("feedbackShutdown"));
        if let Some(telemetry) = &mut instance.telemetry {
            self.telemetry(telemetry, &at.key("telemetry"));
        }
    }

    fn telemetry(&mut self, telemetry: &mut TelemetryEntry, at: &Location) {
        self.value(&mut telemetry.profile, &at.key("profile"));
        for (key, setting) in [
            ("tracing", &mut telemetry.tracing),
            ("metrics", &mut telemetry.metrics),
            (
                "requireDistributedTracing",
                &mut telemetry.require_distributed_tracing,
            ),
            (
                "requirePluginMetrics",
                &mut telemetry.require_plugin_metrics,
            ),
            (
                "requirePluginQueryObservations",
                &mut telemetry.require_plugin_query_observations,
            ),
        ] {
            self.value(setting, &at.key(key));
        }
        for (index, metric) in telemetry.exclude_metrics.iter_mut().enumerate() {
            let mut setting = Some(metric.clone());
            self.text(&mut setting, &at.key("excludeMetrics").index(index));
            if let Some(setting) = setting {
                *metric = setting;
            }
        }
        self.value(&mut telemetry.sampling, &at.key("sampling"));
        if let Some(latency) = &mut telemetry.handled_branch_latency {
            let at = at.key("handledBranchLatency");
            self.value(&mut latency.max_records, &at.key("maxRecords"));
            self.value(&mut latency.max_bytes, &at.key("maxBytes"));
        }
        self.text(&mut telemetry.trace_directives, &at.key("traceDirectives"));
        if let Some(limits) = &mut telemetry.link_limits {
            let at = at.key("linkLimits");
            self.value(&mut limits.max_links, &at.key("maxLinks"));
            self.value(&mut limits.max_bytes, &at.key("maxBytes"));
        }
    }

    fn defaults(&mut self, defaults: &mut Defaults, at: &Location) {
        self.value(&mut defaults.pipe_capacity, &at.key("pipeCapacity"));
        self.value(
            &mut defaults.bootstrap_pipe_capacity,
            &at.key("bootstrapPipeCapacity"),
        );
        if let Some(snapshots) = &mut defaults.snapshots {
            let at = at.key("snapshots");
            self.value(&mut snapshots.max_readers, &at.key("maxReaders"));
            self.value(&mut snapshots.timeout_ms, &at.key("timeoutMs"));
        }
    }

    fn component(&mut self, entry: &mut ComponentEntry, at: &Location) {
        if let Some(admission) = &mut entry.admission {
            self.admission(admission, &at.key("admission"));
        }
        if let Some(ResultsEntry::Settings(results)) = &mut entry.results {
            let at = at.key("results");
            self.value(&mut results.timeout_ms, &at.key("timeoutMs"));
            self.value(&mut results.mode, &at.key("mode"));
            self.value(&mut results.capacity, &at.key("capacity"));
        }
        if let Some(delivery) = &mut entry.delivery {
            self.delivery(delivery, &at.key("delivery"));
        }
        if let Some(snapshots) = &mut entry.snapshots {
            self.snapshots(snapshots, &at.key("snapshots"));
        }
        for (index, input) in entry.inputs.iter_mut().enumerate() {
            let InputEntry::Map(input) = input else {
                continue;
            };
            let at = at.key("inputs").index(index);
            if let Some(pipe) = &mut input.pipe {
                self.pipe(pipe, &at.key("pipe"));
            }
            if let Some(policy) = &mut input.policy {
                self.policy(policy, &at.key("policy"));
            }
        }
        if let Some(BootstrapEntry::Provider(provider)) = &mut entry.bootstrap {
            if let Some(pipe) = &mut provider.pipe {
                self.value(
                    &mut pipe.capacity,
                    &at.key("bootstrap").key("pipe").key("capacity"),
                );
            }
        }
    }

    fn admission(&mut self, admission: &mut Admission, at: &Location) {
        self.value(&mut admission.capacity, &at.key("capacity"));
        self.value(&mut admission.retention, &at.key("retention"));
        self.value(&mut admission.failure_scope, &at.key("failureScope"));
        self.value(&mut admission.max_producers, &at.key("maxProducers"));
        self.value(
            &mut admission.receipts_per_producer,
            &at.key("receiptsPerProducer"),
        );
        self.value(&mut admission.max_entry_bytes, &at.key("maxEntryBytes"));
    }

    fn delivery(&mut self, delivery: &mut Delivery, at: &Location) {
        self.one(&mut delivery.failure_scope, &at.key("failureScope"));
        self.one(&mut delivery.max_streams, &at.key("maxStreams"));
        self.one(
            &mut delivery.receipts_per_stream,
            &at.key("receiptsPerStream"),
        );
    }

    fn snapshots(&mut self, snapshots: &mut SnapshotsEntry, at: &Location) {
        self.value(&mut snapshots.max_readers, &at.key("maxReaders"));
        self.value(&mut snapshots.timeout_ms, &at.key("timeoutMs"));
    }

    fn pipe(&mut self, pipe: &mut PipeEntry, at: &Location) {
        self.value(&mut pipe.capacity, &at.key("capacity"));
        self.value(&mut pipe.max_bytes, &at.key("maxBytes"));
        self.value(&mut pipe.lag_policy, &at.key("lagPolicy"));
        self.value(&mut pipe.retention, &at.key("retention"));
        self.value(&mut pipe.gap_policy, &at.key("gapPolicy"));
        self.value(&mut pipe.max_entry_bytes, &at.key("maxEntryBytes"));
        self.text(&mut pipe.subscriber, &at.key("subscriber"));
        self.value(&mut pipe.start, &at.key("start"));
        if let Some(recovery) = &mut pipe.recovery {
            let at = at.key("recovery");
            self.value(&mut recovery.failure_scope, &at.key("failureScope"));
            self.value(&mut recovery.receipt_capacity, &at.key("receiptCapacity"));
        }
    }

    fn policy(&mut self, policy: &mut PolicyEntry, at: &Location) {
        if let Some(super::StateTransfer::TemporaryFile(file)) = &mut policy.state_transfer {
            self.one(
                &mut file.temporary_file.max_file_bytes,
                &at.key("stateTransfer")
                    .key("temporaryFile")
                    .key("maxFileBytes"),
            );
        }
        if let Some(window) = &mut policy.bootstrap_window {
            let at = at.key("bootstrapWindow");
            self.value(&mut window.max_envelopes, &at.key("maxEnvelopes"));
            self.value(&mut window.max_bytes, &at.key("maxBytes"));
        }
        for (key, setting) in [
            ("requiredForCreation", &mut policy.required_for_creation),
            ("requiredForBinding", &mut policy.required_for_binding),
            (
                "dynamicallyReplaceable",
                &mut policy.dynamically_replaceable,
            ),
            (
                "rebindOnConsumerReplace",
                &mut policy.rebind_on_consumer_replace,
            ),
            ("propagateFailure", &mut policy.propagate_failure),
            (
                "fenceProducerOnFailure",
                &mut policy.fence_producer_on_failure,
            ),
            ("orphanPermitted", &mut policy.orphan_permitted),
        ] {
            self.value(setting, &at.key(key));
        }
        self.value(&mut policy.activation, &at.key("activation"));
    }

    fn bindings(&mut self, bindings: &mut ComponentBindings, at: &Location) {
        if let Some(admission) = &mut bindings.admission {
            self.admission(admission, &at.key("admission"));
        }
        if let Some(delivery) = &mut bindings.delivery {
            self.delivery(delivery, &at.key("delivery"));
        }
        if let Some(snapshots) = &mut bindings.snapshots {
            let at = at.key("snapshots");
            self.value(&mut snapshots.max_readers, &at.key("maxReaders"));
            self.value(&mut snapshots.timeout_ms, &at.key("timeoutMs"));
        }
    }
}

/// Refuses a reference that is not the whole value of a setting that is
/// not text.
fn whole(expression: &str) -> Result<(), String> {
    match references::scan(expression)?.as_slice() {
        [Piece::Reference { .. }] => Ok(()),
        _ => Err(
            "a reference is the whole value here; only a string setting takes a reference inside a longer string"
                .into(),
        ),
    }
}

/// Text with each `$${` escape written as `${`; `None` when it has none.
pub(crate) fn unescaped(text: &str) -> Result<Option<String>, String> {
    let pieces = references::scan(text)?;
    if !pieces.iter().any(|piece| matches!(piece, Piece::Escape)) {
        return Ok(None);
    }
    let mut output = String::new();
    for piece in pieces {
        match piece {
            Piece::Text(text) => output.push_str(text),
            Piece::Escape => output.push_str("${"),
            Piece::Reference { .. } => return Ok(None),
        }
    }
    Ok(Some(output))
}

/// Checks that the references the authored `instance`, `defaults` and
/// component settings of a stored desired state keep as written still
/// resolve in this run.
pub(crate) fn check_stored_settings(
    stored: &DesiredInstance,
    run: &Run<'_>,
    issues: &mut Vec<DefinitionIssue>,
) {
    let mut settings = Settings::new(*run, false);
    let root = Location::root();
    if let Some(instance) = &stored.instance {
        settings.instance(&mut instance.clone(), &root.key("instance"));
    }
    if let Some(defaults) = &stored.defaults {
        settings.defaults(&mut defaults.clone(), &root.key("defaults"));
    }
    for (id, record) in &stored.configuration.components {
        let at = match stored
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == id)
        {
            Some(component) => root
                .key(RoleSection::of(component.role).key())
                .key(component.name.as_str()),
            None => root.key(id.as_str()),
        };
        settings.bindings(&mut record.bindings.clone(), &at);
    }
    issues.extend(settings.issues);
}

/// The `instance` settings of a stored desired state, each reference
/// resolved with the values of this run; `None` when it has none.
pub(crate) fn resolved_instance(
    stored: &DesiredInstance,
    parameters: &BTreeMap<String, serde_json::Value>,
) -> Result<Option<InstanceSettings>, super::DefinitionError> {
    let Some(instance) = &stored.instance else {
        return Ok(None);
    };
    let run = Run {
        declarations: &stored.parameters,
        parameters,
    };
    let mut settings = Settings::new(run, true);
    let mut resolved = instance.clone();
    settings.instance(&mut resolved, &Location::root().key("instance"));
    if settings.issues.is_empty() {
        Ok(Some(resolved))
    } else {
        Err(super::DefinitionError {
            issues: settings.issues,
        })
    }
}
