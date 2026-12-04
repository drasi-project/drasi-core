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
    /// Collected by the `persistence` profile.
    Persistence,
    /// Collected only when explicitly enabled.
    Deferred,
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
/// A count names what it counts with an annotation (`{envelope}`, `{row}`,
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
    /// `{change}`: result-row changes.
    Changes,
    /// `{delivery}`: queued deliveries.
    Deliveries,
    /// `{enqueue}`: enqueue attempts.
    Enqueues,
    /// `{entry}`: retained entries.
    Entries,
    /// `{envelope}`: input or output envelopes.
    Envelopes,
    /// `{error}`: failed operations.
    Errors,
    /// `{event}`: events, such as the positions a checkpoint is behind.
    Events,
    /// `{gap}`: detected sequence gaps.
    Gaps,
    /// `{recovery}`: recovery-policy invocations.
    Recoveries,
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
            Self::Deliveries => "{delivery}",
            Self::Enqueues => "{enqueue}",
            Self::Entries => "{entry}",
            Self::Envelopes => "{envelope}",
            Self::Errors => "{error}",
            Self::Events => "{event}",
            Self::Gaps => "{gap}",
            Self::Recoveries => "{recovery}",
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
pub const COMPONENT_LABELS: &[&str] =
    &["instance_id", "graph_id", "component_id", "component_kind"];
/// Label names only the Host sets; plugin metrics and attributes may not use
/// them.
pub const RESERVED_LABELS: &[&str] = &[
    "instance_id",
    "graph_id",
    "component_id",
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
    span!("source.publish", Basic, "graph source publication", "One available-envelope publication attempt, excluding idle next() waiting", ["output_port", "publication_mode", "change_count"]),
    span!("component.process", Basic, "actual service work owner or unclassified processing", "One bounded service work unit or unclassified transform, excluding idle waiting and subsequent forwarding", ["input_port", "input_count", "output_count"]),
    span!("transformer.process", Basic, "graph transformer execution", "One transform or input-driven continuation, excluding idle waiting and subsequent forwarding; a continuation consumes no new input", ["input_port", "input_count", "output_count"]),
    span!("query.process", Basic, "graph query execution", "One query transform or input-driven continuation, including evaluation and commit but excluding subsequent forwarding and reaction handling; a continuation consumes no new input", ["input_port", "input_count", "output_count"]),
    span!("query.evaluate", Debug, "query evaluator", "Actual inner evaluation only, excluding result hooks and commit; never output-only replay", ["change_count", "result_change_count"]),
    span!("query.commit", Debug, "query transaction owner", "One actual commit attempt, not downstream handling", []),
    span!("query.prepare_input", Debug, "library query input owner", "Input decoding, progress/checkpoint validation, output-capacity reservation and non-atomic setup; elapsed time includes any waits and may overlap a bookkeeping commit", []),
    span!("query.prepare_output", Debug, "library query result hook", "Result projection/serialization, identity stamping and staging output/live-result/checkpoint writes before commit; one phase per result batch, not per row", []),
    span!("query.finalize", Debug, "library query post-commit owner", "Post-commit bookkeeping, live profiling metadata, result-cache publication and output-envelope preparation; excludes downstream forwarding and handling", []),
    span!("query.confirm_outputs", Debug, "graph query delivery_completed invocation", "One query confirmation hook after outgoing acceptance, not downstream handling completion; an empty emission batch is allowed", ["output_count"]),
    span!("transformer.confirm_outputs", Debug, "graph transformer delivery_completed invocation", "One transformer confirmation hook after outgoing acceptance, not downstream handling completion; an empty emission batch is allowed", ["output_count"]),
    span!("component.confirm_outputs", Debug, "unclassified graph delivery_completed invocation", "One confirmation hook after outgoing acceptance, not downstream handling completion; an empty emission batch is allowed", ["output_count"]),
    span!("pipe.send", Debug, "physical pipe provider", "One acceptance attempt including capacity wait, not one per logical edge; partial or uncertain acceptance is not rollback", ["queue_id", "output_port", "acceptance"]),
    span!("reaction.handle", Basic, "graph reaction execution", "One input handler call to its declared accepted or handled boundary", ["input_port", "input_count", "change_count", "completion"]),
    span!("reaction.handle_batch", Basic, "graph reaction execution", "One actual batch handler call, excluding batch collection", ["input_port", "input_count", "change_count", "completion", "links_truncated"]),
    span!("pipe.acknowledge", Debug, "acknowledgement provider", "One supported acknowledgement completion; dropping a delivery is not acknowledgement", ["queue_id", "input_port", "handling_outcome"]),
    span!("query.bootstrap", Basic, "query bootstrap owner", "One aggregate bootstrap run, not a span per snapshot row", ["source_count", "input_count", "change_count"]),
    span!("component.scheduled", Basic, "graph/query scheduled execution", "One actual due-work unit, not an idle wakeup; do not duplicate query.process, transformer.process or component.process", ["work_kind", "output_count"]),
    span!("bootstrap.snapshot", Basic, "bootstrap provider", "One bounded provider snapshot run, not one span per row", ["source_count", "input_count", "change_count"]),
    span!("reaction.process", Basic, "reaction worker", "Actual dequeued result handling, distinct from graph acceptance", ["input_count", "change_count", "completion"]),
    span!("reaction.process_batch", Basic, "reaction worker", "Actual batch handling, excluding collection", ["input_count", "change_count", "completion", "links_truncated"]),
    span!("component.start", Basic, "graph lifecycle execution", "Actual startup call including awaited initialization; success is not unconditional readiness", []),
    span!("component.stop", Basic, "graph lifecycle execution", "Actual stop call; interruption does not establish completed cleanup", []),
    span!("component.reconfigure", Basic, "graph lifecycle execution", "One reconfiguration call, without configuration contents", []),
    span!("control.apply", Basic, "graph/library control boundary", "One control request to its declared response boundary, not component readiness", ["target_count"]),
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
    /// `drasi.component.calls`.
    pub const COMPONENT_CALLS: &str = "drasi.component.calls";
    /// `drasi.component.inputs_processed`.
    pub const COMPONENT_INPUTS_PROCESSED: &str = "drasi.component.inputs_processed";
    /// `drasi.component.outputs_emitted`.
    pub const COMPONENT_OUTPUTS_EMITTED: &str = "drasi.component.outputs_emitted";
    /// `drasi.component.operation.duration`.
    pub const COMPONENT_OPERATION_DURATION: &str = "drasi.component.operation.duration";
    /// `drasi.source.events_dispatched`.
    pub const SOURCE_EVENTS_DISPATCHED: &str = "drasi.source.events_dispatched";
    /// `drasi.query.events_processed`.
    pub const QUERY_EVENTS_PROCESSED: &str = "drasi.query.events_processed";
    /// `drasi.query.results_emitted`.
    pub const QUERY_RESULTS_EMITTED: &str = "drasi.query.results_emitted";
    /// `drasi.reaction.results_processed`.
    pub const REACTION_RESULTS_PROCESSED: &str = "drasi.reaction.results_processed";
    /// `drasi.queue.depth`.
    pub const QUEUE_DEPTH: &str = "drasi.queue.depth";
    /// `drasi.queue.depth_max`.
    pub const QUEUE_DEPTH_MAX: &str = "drasi.queue.depth_max";
    /// `drasi.queue.blocked_enqueues`.
    pub const QUEUE_BLOCKED_ENQUEUES: &str = "drasi.queue.blocked_enqueues";
    /// `drasi.queue.drops`.
    pub const QUEUE_DROPS: &str = "drasi.queue.drops";
    /// `drasi.queue.edge_info`.
    pub const QUEUE_EDGE_INFO: &str = "drasi.queue.edge_info";
    /// `drasi.reaction.checkpoint_lag`.
    pub const REACTION_CHECKPOINT_LAG: &str = "drasi.reaction.checkpoint_lag";
    /// `drasi.errors`.
    pub const ERRORS: &str = "drasi.errors";
    /// `drasi.query.engine.duration`.
    pub const QUERY_ENGINE_DURATION: &str = "drasi.query.engine.duration";
    /// `drasi.query.commit.duration`.
    pub const QUERY_COMMIT_DURATION: &str = "drasi.query.commit.duration";
    /// `drasi.query.outbox.entries`.
    pub const QUERY_OUTBOX_ENTRIES: &str = "drasi.query.outbox.entries";
    /// `drasi.query.live_results`.
    pub const QUERY_LIVE_RESULTS: &str = "drasi.query.live_results";
    /// `drasi.reaction.dedup_skips`.
    pub const REACTION_DEDUP_SKIPS: &str = "drasi.reaction.dedup_skips";
    /// `drasi.reaction.gaps_detected`.
    pub const REACTION_GAPS_DETECTED: &str = "drasi.reaction.gaps_detected";
    /// `drasi.reaction.recovery_triggers`.
    pub const REACTION_RECOVERY_TRIGGERS: &str = "drasi.reaction.recovery_triggers";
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
/// component only through `component_id`, and `<kind>_id` labels (`query_id`,
/// `queue_id`) name another component or a queue. Generic and specialized
/// counters are different views, not additive totals or globally deduplicated
/// events. Units are metadata, never part of a name.
pub const METRICS: &[MetricDefinition] = &[
    metric!(metric_names::COMPONENT_UP, Gauge, One, Basic, true, [], "graph lifecycle/readiness owner", "One after successful start and required readiness; zero when stopped, failed, exhausted or quiesced, not while idle"),
    metric!(metric_names::COMPONENT_INFO, Gauge, One, Basic, true, ["component_name"], "graph component registry", "One for the component's current configured name; zero for a name it no longer has after a rename or removal"),
    metric!(metric_names::COMPONENT_CALLS, Counter, Calls, Basic, true, ["operation"], "graph execution or actual service adapter", "One per invocation including failure/cancellation; wrapper and adapter must not double count"),
    metric!(metric_names::COMPONENT_INPUTS_PROCESSED, Counter, Envelopes, Basic, true, ["completion"], "actual processing owner", "Successful input envelopes at the declared accepted/handled/transformed boundary; not continuation invocations"),
    metric!(metric_names::COMPONENT_OUTPUTS_EMITTED, Counter, Envelopes, Basic, true, [], "output validation owner", "Validated output envelopes per attempt before fan-out, not subscriber deliveries"),
    metric!(metric_names::COMPONENT_OPERATION_DURATION, Histogram, Seconds, Basic, true, ["operation", "outcome"], "operation owner", "Monotonic call duration, independent of trace sampling; source waiting is a distinct operation"),
    metric!(metric_names::SOURCE_EVENTS_DISPATCHED, Counter, Envelopes, Basic, true, ["phase"], "source publication owner", "Envelope attempts accepted by all bound destinations, once before fan-out"),
    metric!(metric_names::QUERY_EVENTS_PROCESSED, Counter, Envelopes, Basic, true, ["phase"], "query input owner", "Completed input envelopes; no increment for output-only replay or dedup skips"),
    metric!(metric_names::QUERY_RESULTS_EMITTED, Counter, Changes, Basic, true, ["change_kind"], "query result publication owner", "New result-row changes published locally; replay is not a new computed result"),
    metric!(metric_names::REACTION_RESULTS_PROCESSED, Counter, Changes, Basic, true, ["query_id"], "reaction processor", "Successfully handled non-Noop result-row changes, not envelopes, enqueue acceptance or checkpoint advances"),
    metric!(metric_names::QUEUE_DEPTH, Gauge, Deliveries, Basic, false, ["queue_id"], "physical queue provider", "Current pending deliveries; one series per actual queue, absent when unsupported"),
    metric!(metric_names::QUEUE_DEPTH_MAX, Gauge, Deliveries, Basic, false, ["queue_id"], "physical queue provider", "Peak pending deliveries for the binding; not duplicated for shared edges or multicast"),
    metric!(metric_names::QUEUE_BLOCKED_ENQUEUES, Counter, Enqueues, Basic, false, ["queue_id"], "physical queue provider", "Provider-observed blocking events, not reconstructed from coalescing inspection"),
    metric!(metric_names::QUEUE_DROPS, Counter, Deliveries, Basic, false, ["queue_id"], "physical queue provider", "Provider-observed discarded deliveries; lossy acceptance can still discard"),
    metric!(metric_names::QUEUE_EDGE_INFO, Gauge, One, Basic, false, ["queue_id", "from_component_id", "to_component_id"], "physical queue provider", "One for each graph edge bound to the physical queue; zero once that edge or the queue's binding is gone"),
    metric!(metric_names::REACTION_CHECKPOINT_LAG, Gauge, Envelopes, Persistence, true, ["query_id"], "reaction checkpoint owner", "Known checkpoint lag only; no fabricated zero for opaque reactions"),
    metric!(metric_names::ERRORS, Counter, Errors, Basic, true, ["error_kind"], "failed operation owner", "One failed operation, not each reporting or propagation of its cause"),
    metric!(metric_names::QUERY_ENGINE_DURATION, Histogram, Seconds, Basic, true, ["phase"], "query evaluator", "Actual inner evaluation duration, excluding result hooks/commit and output-only replay"),
    metric!(metric_names::QUERY_COMMIT_DURATION, Histogram, Seconds, Persistence, true, ["phase", "outcome"], "query transaction owner", "Actual session commit attempt duration, including failure/cancellation, excluding evaluation and result hooks"),
    metric!(metric_names::QUERY_OUTBOX_ENTRIES, Gauge, Entries, Persistence, true, [], "query output owner", "Known retained output entry count, not storage-engine or disk statistics"),
    metric!(metric_names::QUERY_LIVE_RESULTS, Gauge, Rows, Persistence, true, [], "query output owner", "Known live result cardinality at publication/recovery boundaries"),
    metric!(metric_names::REACTION_DEDUP_SKIPS, Counter, Envelopes, Persistence, true, ["query_id"], "reaction dedup owner", "Actual skipped result envelopes, once at the deciding adapter or worker"),
    metric!(metric_names::REACTION_GAPS_DETECTED, Counter, Gaps, Persistence, true, ["query_id"], "reaction recovery owner", "Actual gap detections, not coalesced inspection reports"),
    metric!(metric_names::REACTION_RECOVERY_TRIGGERS, Counter, Recoveries, Persistence, true, ["query_id", "policy"], "reaction recovery owner", "Actual recovery-policy invocations, not reset completions"),
    metric!(metric_names::PIPELINE_END_TO_END_DURATION, Histogram, Seconds, Deferred, true, ["query_id", "phase"], "host handled-branch timing owner", "Explicit opt-in; successful fully handled query-output envelope per reaction from a valid live source origin; not graph-wide completion"),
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
        "completion" => matches!(value, "accepted" | "handled" | "transformed"),
        "operation" => matches!(
            value,
            "next"
                | "publish"
                | "transform"
                | "continue_transform"
                | "handle"
                | "handle_batch"
                | "scheduled"
                | "start"
                | "stop"
                | "reconfigure"
                | "run"
                | "confirm_outputs"
                | "acknowledge"
                | "reaction"
                | "reaction_batch"
                | "service_work"
        ),
        "policy" => matches!(value, "strict" | "autoReset" | "autoSkipGap"),
        "error_kind" => matches!(
            value,
            "configuration"
                | "dependency"
                | "processing"
                | "storage"
                | "transport"
                | "timeout"
                | "cancelled"
                | "other"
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
            "drasi.queue.edge_info",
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
            metric_definition("drasi.reaction.checkpoint_lag").map(|metric| metric.unit.as_str()),
            Some("{envelope}")
        );
    }
}
