// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The catalogue of Drasi spans and metrics: names, units, detail levels and
//! labels.
//!
//! Catalogue eligibility does not imply that production instrumentation exists.

/// The telemetry profile detail level an observation belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationDetail {
    /// Collected by every profile but `off`.
    Basic,
    /// Collected by the `debug` profile.
    Debug,
}

/// The kind of a metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MetricKind {
    /// A monotonic counter.
    Counter,
    /// A value that goes up and down.
    Gauge,
    /// A distribution of samples.
    Histogram,
}

/// A metric's unit, in the UCUM form OpenTelemetry uses ([`Self::as_str`]).
///
/// A count names what it counts with an annotation (`{record}`, `{row}`,
/// ...), so the metadata says what a value of 3 means. `1` is only for
/// dimensionless values: ratios, booleans and info gauges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MetricUnit {
    /// `1`: a dimensionless value (ratio, boolean or info gauge), never a count.
    One,
    /// `s`.
    Seconds,
    /// `{call}`: operation invocations.
    Calls,
    /// `{change}`: changes in records.
    Changes,
    /// `{error}`: failed operations.
    Errors,
    /// `{event}`: events, such as the loss of a place in a buffer.
    Events,
    /// `{notice}`: notices that a component asked for.
    Notices,
    /// `{push}`: calls that push to an output port.
    Pushes,
    /// `{record}`: records that pass between components.
    Records,
    /// `{restart}`: times that a component began again.
    Restarts,
    /// `{row}`: result rows.
    Rows,
}

impl MetricUnit {
    /// Returns the unit as exporters write it: UCUM, with OpenTelemetry's annotated
    /// count units.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::One => "1",
            Self::Seconds => "s",
            Self::Calls => "{call}",
            Self::Changes => "{change}",
            Self::Errors => "{error}",
            Self::Events => "{event}",
            Self::Notices => "{notice}",
            Self::Pushes => "{push}",
            Self::Records => "{record}",
            Self::Restarts => "{restart}",
            Self::Rows => "{row}",
        }
    }

    /// Returns whether the unit counts something (an annotated unit).
    #[cfg(test)]
    pub(crate) const fn is_count(self) -> bool {
        !matches!(self, Self::One | Self::Seconds)
    }

    /// Returns the nearest `metrics` facade unit. The facade has no annotated units,
    /// so every count and `1` become [`metrics::Unit::Count`]; exporters that
    /// write units read [`Self::as_str`] from the registration instead.
    pub const fn facade_unit(self) -> metrics::Unit {
        match self {
            Self::Seconds => metrics::Unit::Seconds,
            _ => metrics::Unit::Count,
        }
    }
}

impl std::fmt::Display for MetricUnit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The labels every graph metric carries.
pub const GRAPH_LABELS: &[&str] = &["instance_id", "graph_id"];
/// The labels every component metric carries.
pub const COMPONENT_LABELS: &[&str] = &[
    "instance_id",
    "graph_id",
    "component_id",
    "component_role",
    "component_kind",
];
/// Label names only the Host sets; plugin metrics and attributes may not use
/// them.
pub const RESERVED_LABELS: &[&str] = &[
    "instance_id",
    "graph_id",
    "component_id",
    "component_role",
    "component_kind",
    "plugin_kind",
    "generation",
    "role",
    "trace_id",
    "span_id",
    "sequence",
    "event_sequence",
    "error",
    "error_message",
];

/// A catalogue span: its name, detail level, owner and boundary.
#[derive(Debug)]
pub struct SpanDefinition {
    /// The span name.
    pub name: &'static str,
    /// The detail level that collects it.
    pub detail: ObservationDetail,
    /// The code that owns the span.
    pub owner: &'static str,
    /// What the span measures.
    pub boundary: &'static str,
    /// The span's fields beyond the shared identity and outcome fields.
    pub fields: &'static [&'static str],
}

macro_rules! span {
    ($name:literal, $detail:ident, $owner:literal, $boundary:literal, [$($field:literal),*]) => {
        SpanDefinition {
            name: $name,
            detail: ObservationDetail::$detail,
            owner: $owner,
            boundary: $boundary,
            fields: &[$($field),*],
        }
    };
}

/// Every span Drasi defines.
///
/// `fields` lists only the fields beyond the shared component identity and
/// outcome fields. Durations use local monotonic clocks.
pub const SPANS: &[SpanDefinition] = &[
    span!("source.publish", Basic, "data flow of the graph", "One push of a source, from the call to the answer", ["port", "change_count", "reason"]),
    span!("query.process", Basic, "data flow of the graph", "One step of a Continuous Query with its commit, started by a record or by a notice", ["port", "change_count", "output_count", "late", "started_by"]),
    span!("continuous_model.process", Basic, "data flow of the graph", "One step of another continuous model with its commit, started by a record or by a notice", ["port", "change_count", "output_count", "late", "started_by"]),
    span!("reaction.handle", Basic, "data flow of the graph", "One step of a reaction with its commit, started by a record or by a notice", ["port", "change_count", "output_count", "late", "started_by"]),
    span!("component.load", Basic, "data flow of the graph", "One load of starting data, until it ends, fails or is given up", ["change_count"]),
    span!("component.commit", Debug, "data flow of the graph", "The commit of one step", []),
    span!("query.evaluate", Debug, "Continuous Query", "The evaluation in one step, without the commit", ["row_count"]),
    span!("component.process", Basic, "actual service work owner", "One bounded service work unit, excluding idle waiting", []),
    span!("reaction.process", Basic, "reaction worker", "Actual dequeued result handling, distinct from graph acceptance", ["input_count", "change_count", "completion"]),
    span!("reaction.process_batch", Basic, "reaction worker", "Actual batch handling, excluding collection", ["input_count", "change_count", "completion", "links_truncated"]),
    span!("component.start", Basic, "graph lifecycle execution", "Actual startup call including awaited initialization; success is not unconditional readiness", []),
    span!("component.stop", Basic, "graph lifecycle execution", "Actual stop call; interruption does not establish completed cleanup", []),
    span!("component.reconfigure", Basic, "graph lifecycle execution", "One reconfiguration call, without configuration contents", []),
    span!("control.apply", Basic, "graph/library control boundary", "One control request to its declared response boundary, not component readiness", []),
];

/// A catalogue metric: its name, kind, unit, detail level, labels and meaning.
#[derive(Debug)]
pub struct MetricDefinition {
    /// The metric name.
    pub name: &'static str,
    /// The metric kind.
    pub kind: MetricKind,
    /// The metric unit.
    pub unit: MetricUnit,
    /// The detail level that collects it.
    pub detail: ObservationDetail,
    /// Whether it is a component metric (with component labels).
    pub component: bool,
    /// The metric's labels beyond the identity labels.
    pub labels: &'static [&'static str],
    /// The code that records the metric.
    pub owner: &'static str,
    /// What the metric measures.
    pub semantics: &'static str,
}

/// The name of every catalogue metric, so code refers to a metric by
/// constant rather than by a string a typo would only break at registration.
pub mod metric_names {
    /// `drasi.component.up`.
    pub const COMPONENT_UP: &str = "drasi.component.up";
    /// `drasi.component.info`.
    pub const COMPONENT_INFO: &str = "drasi.component.info";
    /// `drasi.component.inputs_processed`.
    pub const COMPONENT_INPUTS_PROCESSED: &str = "drasi.component.inputs_processed";
    /// `drasi.component.outputs_emitted`.
    pub const COMPONENT_OUTPUTS_EMITTED: &str = "drasi.component.outputs_emitted";
    /// `drasi.component.changes_processed`.
    pub const COMPONENT_CHANGES_PROCESSED: &str = "drasi.component.changes_processed";
    /// `drasi.component.changes_emitted`.
    pub const COMPONENT_CHANGES_EMITTED: &str = "drasi.component.changes_emitted";
    /// `drasi.component.calls`.
    pub const COMPONENT_CALLS: &str = "drasi.component.calls";
    /// `drasi.component.operation.duration`.
    pub const COMPONENT_OPERATION_DURATION: &str = "drasi.component.operation.duration";
    /// `drasi.errors`.
    pub const ERRORS: &str = "drasi.errors";
    /// `drasi.component.pushes_refused`.
    pub const COMPONENT_PUSHES_REFUSED: &str = "drasi.component.pushes_refused";
    /// `drasi.component.late_records`.
    pub const COMPONENT_LATE_RECORDS: &str = "drasi.component.late_records";
    /// `drasi.component.restarts`.
    pub const COMPONENT_RESTARTS: &str = "drasi.component.restarts";
    /// `drasi.component.notices`.
    pub const COMPONENT_NOTICES: &str = "drasi.component.notices";
    /// `drasi.component.activity`.
    pub const COMPONENT_ACTIVITY: &str = "drasi.component.activity";
    /// `drasi.buffer.records`.
    pub const BUFFER_RECORDS: &str = "drasi.buffer.records";
    /// `drasi.buffer.size`.
    pub const BUFFER_SIZE: &str = "drasi.buffer.size";
    /// `drasi.reader.behind`.
    pub const READER_BEHIND: &str = "drasi.reader.behind";
    /// `drasi.reader.slow`.
    pub const READER_SLOW: &str = "drasi.reader.slow";
    /// `drasi.reader.places_lost`.
    pub const READER_PLACES_LOST: &str = "drasi.reader.places_lost";
    /// `drasi.pipeline.end_to_end.duration`.
    pub const PIPELINE_END_TO_END_DURATION: &str = "drasi.pipeline.end_to_end.duration";
}

macro_rules! metric {
    ($name:expr, $kind:ident, $unit:ident, $detail:ident, $component:literal, [$($label:literal),*], $owner:literal, $semantics:literal) => {
        MetricDefinition {
            name: $name,
            kind: MetricKind::$kind,
            unit: MetricUnit::$unit,
            detail: ObservationDetail::$detail,
            component: $component,
            labels: &[$($label),*],
            owner: $owner,
            semantics: $semantics,
        }
    };
}

/// Every metric Drasi defines.
///
/// Identity labels are appended by the host: a component metric names its own
/// component only through `component_id`, and `from_component_id` names the
/// component that it reads. Units are metadata, never part of a name.
pub const METRICS: &[MetricDefinition] = &[
    metric!(metric_names::COMPONENT_UP, Gauge, One, Basic, true, [], "graph lifecycle/readiness owner", "One after successful start and required readiness; zero when stopped, failed, exhausted or quiesced, not while idle"),
    metric!(metric_names::COMPONENT_INFO, Gauge, One, Basic, true, ["component_name"], "graph component registry", "One for the component's current configured name; zero for a name it no longer has after a rename or removal"),
    metric!(metric_names::COMPONENT_INPUTS_PROCESSED, Counter, Records, Basic, true, ["port"], "data flow of the graph", "Records processed at the input port, each once however often its step was tried; a notice is none"),
    metric!(metric_names::COMPONENT_OUTPUTS_EMITTED, Counter, Records, Basic, true, ["port"], "data flow of the graph", "Records sent from the output port, each once for all of its readers"),
    metric!(metric_names::COMPONENT_CHANGES_PROCESSED, Counter, Changes, Basic, true, ["port", "phase"], "data flow of the graph", "Changes that the component processed at the input port: in its steps (steady) and in its starting data (bootstrap)"),
    metric!(metric_names::COMPONENT_CHANGES_EMITTED, Counter, Changes, Basic, true, ["port", "change_kind"], "data flow of the graph", "Changes in the records sent from the output port"),
    metric!(metric_names::COMPONENT_CALLS, Counter, Calls, Basic, true, ["operation"], "operation owner", "One for each call of the operation, also when it fails or is cancelled; a step that is tried again is another call"),
    metric!(metric_names::COMPONENT_OPERATION_DURATION, Histogram, Seconds, Basic, true, ["operation", "outcome"], "operation owner", "Monotonic duration of a call of the operation, independent of trace sampling"),
    metric!(metric_names::ERRORS, Counter, Errors, Basic, true, ["operation", "error_kind"], "failed operation owner", "One for each failed operation, not each reporting or propagation of its cause"),
    metric!(metric_names::COMPONENT_PUSHES_REFUSED, Counter, Pushes, Basic, true, ["port", "reason"], "data flow of the graph", "Pushes that the graph refused, by the reason; the port is none when the refusal names no port of the component"),
    metric!(metric_names::COMPONENT_LATE_RECORDS, Counter, Records, Basic, true, [], "data flow of the graph", "Records processed after a record with a later time"),
    metric!(metric_names::COMPONENT_RESTARTS, Counter, Restarts, Basic, true, [], "data flow of the graph", "Times that the component threw its data away and began again"),
    metric!(metric_names::COMPONENT_NOTICES, Counter, Notices, Basic, true, [], "data flow of the graph", "Notices that the component asked for and that became due"),
    metric!(metric_names::COMPONENT_ACTIVITY, Gauge, One, Basic, true, ["activity"], "data flow of the graph", "One for what the component does now, zero for every other activity"),
    metric!(metric_names::BUFFER_RECORDS, Gauge, Records, Basic, true, ["port"], "data flow of the graph", "Records in the buffer of the output port"),
    metric!(metric_names::BUFFER_SIZE, Gauge, Records, Basic, true, ["port"], "data flow of the graph", "The most records that the buffer of the output port can hold"),
    metric!(metric_names::READER_BEHIND, Gauge, Records, Basic, true, ["port", "from_component_id", "from_port"], "data flow of the graph", "Records in the buffer of the sender that the component has not processed"),
    metric!(metric_names::READER_SLOW, Counter, Events, Basic, true, ["port", "from_component_id", "from_port"], "data flow of the graph", "Times that the component was found slow: it had not processed the oldest record of the full buffer of the sender"),
    metric!(metric_names::READER_PLACES_LOST, Counter, Events, Basic, true, ["port", "from_component_id", "from_port"], "data flow of the graph", "Times that the component lost its place: a record left the buffer of the sender before the component had processed it"),
    metric!(metric_names::PIPELINE_END_TO_END_DURATION, Histogram, Seconds, Basic, true, [], "data flow of the graph", "From the moment that the graph accepted a push of a source to the end of the step of the reaction; one sample for each record, none for a failed step, a notice or starting data"),
];

/// Returns the catalogue definition of a metric name.
pub fn metric_definition(name: &str) -> Option<&'static MetricDefinition> {
    METRICS.iter().find(|definition| definition.name == name)
}

/// Returns whether `value` is an allowed value of the categorical label `key`.
pub fn valid_category(key: &str, value: &str) -> bool {
    match key {
        "phase" => matches!(value, "bootstrap" | "steady"),
        "change_kind" => matches!(value, "add" | "update" | "delete"),
        "outcome" => matches!(value, "success" | "error" | "cancelled"),
        "operation" => matches!(
            value,
            "step"
                | "load"
                | "commit"
                | "run"
                | "start"
                | "stop"
                | "reconfigure"
                | "reaction"
                | "reaction_batch"
                | "service_work"
        ),
        "error_kind" => matches!(
            value,
            "configuration"
                | "dependency"
                | "processing"
                | "storage"
                | "transport"
                | "timeout"
                | "cancelled"
                | "too_slow"
                | "other"
        ),
        "reason" => matches!(
            value,
            "switched_off"
                | "not_running"
                | "does_not_fit"
                | "no_such_port"
                | "wrong_position"
                | "not_storable"
                | "second_push"
                | "store"
        ),
        "activity" => matches!(
            value,
            "processing" | "loading" | "waiting_for_sender" | "stopped" | "failed"
        ),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn catalogues_have_unique_safe_definitions() {
        let mut names = BTreeSet::new();
        for span in SPANS {
            assert!(names.insert(span.name));
            assert!(!span.name.starts_with("drasi."));
            assert!(span.name.contains('.'));
            assert!(span
                .name
                .bytes()
                .all(|ch| ch.is_ascii_lowercase() || ch == b'.' || ch == b'_'));
            assert!(!span.owner.is_empty() && !span.boundary.is_empty());
        }
        names.clear();
        for metric in METRICS {
            assert!(names.insert(metric.name));
            assert!(metric.name.starts_with("drasi."));
            assert!(!metric.owner.is_empty() && !metric.semantics.is_empty());
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                metric.unit == MetricUnit::Seconds
            );
            if metric.kind == MetricKind::Counter {
                assert!(metric.unit.is_count(), "{} counts", metric.name);
            }
            let mut labels = BTreeSet::new();
            for key in metric.labels {
                assert!(labels.insert(key));
                assert!(!RESERVED_LABELS.contains(key));
            }
        }
    }

    /// Every unit is UCUM: `1`, `s`, or one lowercase `{annotation}`; `1` only
    /// on gauges whose value is a boolean or info marker.
    #[test]
    fn every_metric_has_a_valid_unit() {
        let dimensionless = [
            "drasi.component.up",
            "drasi.component.info",
            "drasi.component.activity",
        ];
        for metric in METRICS {
            let unit = metric.unit.as_str();
            let annotation = unit
                .strip_prefix('{')
                .and_then(|rest| rest.strip_suffix('}'));
            assert!(
                unit == "1"
                    || unit == "s"
                    || annotation.is_some_and(|word| {
                        !word.is_empty() && word.bytes().all(|ch| ch.is_ascii_lowercase())
                    }),
                "{} has unit {unit}",
                metric.name
            );
            assert_eq!(metric.unit.is_count(), annotation.is_some());
            assert_eq!(
                metric.unit == MetricUnit::One,
                dimensionless.contains(&metric.name),
                "{} is a count, not dimensionless",
                metric.name
            );
        }
        assert_eq!(
            metric_definition(metric_names::COMPONENT_INPUTS_PROCESSED)
                .map(|metric| metric.unit.as_str()),
            Some("{record}")
        );
    }
}
