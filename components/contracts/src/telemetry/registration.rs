// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    metric_definition, valid_category, MetricKind, MetricUnit, Result, TelemetryError,
    TelemetryScope, COMPONENT_LABELS, GRAPH_LABELS, RESERVED_LABELS,
};
use crate::sync::MutexExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

/// Bounds of a metric registry.
#[derive(Debug, Clone, Copy)]
pub struct RegistrationLimits {
    /// The longest metric name, in bytes.
    pub name_bytes: usize,
    /// The longest description, in bytes.
    pub description_bytes: usize,
    /// The most labels on one metric.
    pub labels: usize,
    /// The longest label key, in bytes.
    pub label_key_bytes: usize,
    /// The longest label value, in bytes.
    pub label_value_bytes: usize,
    /// The most distinct metric definitions.
    pub definitions: usize,
    /// The most distinct series (metric and label values).
    pub series: usize,
}

impl Default for RegistrationLimits {
    fn default() -> Self {
        Self {
            name_bytes: 256,
            description_bytes: 1024,
            labels: 16,
            label_key_bytes: 64,
            label_value_bytes: 1024,
            definitions: 1024,
            series: 16_384,
        }
    }
}

impl RegistrationLimits {
    /// Checks that every limit is positive.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] otherwise.
    pub fn validate(&self) -> Result<()> {
        if [
            self.name_bytes,
            self.description_bytes,
            self.labels,
            self.label_key_bytes,
            self.label_value_bytes,
            self.definitions,
            self.series,
        ]
        .contains(&0)
        {
            return Err(TelemetryError::Invalid(
                "registration limits must be positive".into(),
            ));
        }
        Ok(())
    }
}

/// A validated metric registration: name, kind, unit, description and sorted
/// labels.
#[derive(Debug, Clone)]
pub struct MetricRegistration {
    name: String,
    kind: MetricKind,
    unit: MetricUnit,
    description: String,
    labels: Vec<(String, String)>,
    framework: bool,
}

impl MetricRegistration {
    /// Returns the registration of a catalogue metric for a scope.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for an unknown metric, a component
    /// metric without a component scope, or a missing or invalid label.
    pub fn framework(
        name: &str,
        scope: &TelemetryScope,
        additional: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self> {
        let definition = metric_definition(name)
            .ok_or_else(|| TelemetryError::Invalid(format!("unknown framework metric '{name}'")))?;
        if definition.component && scope.component_id().is_none() {
            return Err(TelemetryError::Invalid(format!(
                "'{name}' requires component identity"
            )));
        }
        let mut labels = scope.labels();
        if !definition.component {
            labels.retain(|(key, _)| GRAPH_LABELS.contains(&key.as_str()));
        }
        let additional: Vec<_> = additional.into_iter().collect();
        for (key, value) in &additional {
            if !definition.labels.contains(&key.as_str()) || !valid_category(key, value) {
                return Err(TelemetryError::Invalid(format!(
                    "invalid label '{key}' for '{name}'"
                )));
            }
        }
        labels.extend(additional);
        let registration = Self::canonical(
            name.into(),
            definition.kind,
            definition.unit,
            definition.semantics.into(),
            labels,
            true,
        )?;
        if definition.labels.len()
            + if definition.component {
                COMPONENT_LABELS.len()
            } else {
                GRAPH_LABELS.len()
            }
            != registration.labels.len()
        {
            return Err(TelemetryError::Invalid(format!(
                "missing labels for '{name}'"
            )));
        }
        Ok(registration)
    }

    /// Returns the full name of a plugin metric, `drasi.plugin.<kind>.<leaf>`.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for an invalid kind or leaf.
    pub fn plugin_name(plugin_kind: &str, leaf: &str) -> Result<String> {
        if !valid_word(plugin_kind, false) || !valid_word(leaf, true) || leaf.starts_with("drasi.")
        {
            return Err(TelemetryError::Invalid(
                "invalid plugin namespace or metric leaf".into(),
            ));
        }
        Ok(format!("drasi.plugin.{plugin_kind}.{leaf}"))
    }

    /// Returns the registration of a plugin metric for a component scope.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] without a component scope, for an
    /// invalid name, or for a reserved or duplicate label.
    pub fn plugin(
        scope: &TelemetryScope,
        plugin_kind: &str,
        leaf: &str,
        kind: MetricKind,
        unit: MetricUnit,
        description: impl Into<String>,
        additional: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self> {
        if scope.component_id().is_none() {
            return Err(TelemetryError::Invalid(
                "plugin metrics require component identity".into(),
            ));
        }
        let name = Self::plugin_name(plugin_kind, leaf)?;
        let mut labels = scope.labels();
        labels.push(("plugin_kind".into(), plugin_kind.into()));
        for (key, value) in additional {
            if RESERVED_LABELS.contains(&key.as_str()) {
                return Err(TelemetryError::Invalid(format!(
                    "reserved metric label '{key}'"
                )));
            }
            labels.push((key, value));
        }
        Self::canonical(name, kind, unit, description.into(), labels, false)
    }

    fn canonical(
        name: String,
        kind: MetricKind,
        unit: MetricUnit,
        description: String,
        mut labels: Vec<(String, String)>,
        framework: bool,
    ) -> Result<Self> {
        labels.sort_by(|left, right| left.0.cmp(&right.0));
        if labels.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(TelemetryError::Invalid("duplicate metric label".into()));
        }
        Ok(Self {
            name,
            kind,
            unit,
            description,
            labels,
            framework,
        })
    }

    /// Returns the metric name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the metric kind.
    pub fn kind(&self) -> MetricKind {
        self.kind
    }

    /// Returns the metric unit.
    pub fn unit(&self) -> MetricUnit {
        self.unit
    }

    /// Returns the description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Returns the labels, sorted by key.
    pub fn labels(&self) -> &[(String, String)] {
        &self.labels
    }

    /// Checks the registration against registry limits.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for a registration outside the limits.
    pub fn validate(&self, limits: &RegistrationLimits) -> Result<()> {
        limits.validate()?;
        if self.name.len() > limits.name_bytes
            || self.description.len() > limits.description_bytes
            || self.labels.len() > limits.labels
            || !valid_word(&self.name, true)
        {
            return Err(TelemetryError::Invalid(
                "invalid metric name, description or label count".into(),
            ));
        }
        for (key, value) in &self.labels {
            if key.len() > limits.label_key_bytes
                || value.len() > limits.label_value_bytes
                || !valid_word(key, false)
                || value.is_empty()
                || value.chars().any(char::is_control)
            {
                return Err(TelemetryError::Invalid(format!(
                    "invalid metric label '{key}'"
                )));
            }
        }
        if self.framework {
            let definition = metric_definition(&self.name)
                .ok_or_else(|| TelemetryError::Invalid("unknown framework metric".into()))?;
            if definition.kind != self.kind || definition.unit != self.unit {
                return Err(TelemetryError::Invalid(
                    "framework metric type/unit mismatch".into(),
                ));
            }
        }
        Ok(())
    }
}

fn valid_word(value: &str, dots: bool) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value.bytes().all(|ch| {
            ch.is_ascii_lowercase()
                || ch.is_ascii_digit()
                || ch == b'_'
                || ch == b'-'
                || (dots && ch == b'.')
        })
        && !value.ends_with('.')
        && !value.contains("..")
}

/// Optional host-owned acceptance policy, independent of any recorder backend.
///
/// The registry calls this synchronously while holding its registration lock,
/// after all built-in validation, schema-conflict and capacity checks, but
/// before accepting the definition or series. A successful commit is the last
/// fallible validation step; an error leaves registry definitions and series
/// unchanged and prevents the caller from invoking its recorder.
///
/// Implementations must bound their work and retained state, must not reenter
/// the registry (including inspection), and must not call a recorder. On error
/// they must leave their own committed state unchanged. Repeated registrations
/// can reach the guard, so accepting an identical registration must be
/// idempotent.
pub trait MetricRegistrationGuard: std::fmt::Debug + Send + Sync {
    /// Validates the registration and commits any guard-owned acceptance state.
    fn validate_and_commit(&self, registration: &MetricRegistration) -> Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Schema {
    kind: MetricKind,
    unit: MetricUnit,
    labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Series {
    name: String,
    labels: Vec<(String, String)>,
}

#[derive(Debug, Default)]
struct Registrations {
    definitions: BTreeMap<String, Schema>,
    series: BTreeSet<Series>,
}

/// One host-owned registry per recorder. Share its `Arc` across graphs and SDK
/// integrations; retain definitions as long as that recorder retains instruments.
/// This object neither installs nor calls a recorder. Default construction has
/// no host guard; use [`Self::new_with_guard`] to add an acceptance policy.
#[derive(Debug)]
pub struct MetricRegistrationState {
    limits: RegistrationLimits,
    registrations: Mutex<Registrations>,
    guard: Option<Arc<dyn MetricRegistrationGuard>>,
}

impl Default for MetricRegistrationState {
    fn default() -> Self {
        Self {
            limits: RegistrationLimits::default(),
            registrations: Mutex::new(Registrations::default()),
            guard: None,
        }
    }
}

impl MetricRegistrationState {
    /// Creates a registry with built-in validation only and no host guard.
    pub fn new(limits: RegistrationLimits) -> Result<Self> {
        limits.validate()?;
        Ok(Self {
            limits,
            registrations: Mutex::new(Registrations::default()),
            guard: None,
        })
    }

    /// Creates a registry with an additional host policy at its atomic
    /// acceptance boundary. The guard follows [`MetricRegistrationGuard`]'s
    /// bounded, non-reentrant and failure-atomic contract.
    pub fn new_with_guard(
        limits: RegistrationLimits,
        guard: Arc<dyn MetricRegistrationGuard>,
    ) -> Result<Self> {
        Ok(Self {
            guard: Some(guard),
            ..Self::new(limits)?
        })
    }

    /// Returns the registry's limits.
    pub fn limits(&self) -> RegistrationLimits {
        self.limits
    }

    /// Validates and atomically accepts a definition/series before a caller
    /// invokes its recorder. An optional guard commits under the registration
    /// lock only after built-in checks pass. No registry lock is held across
    /// host recorder callbacks.
    pub fn register(&self, registration: &MetricRegistration) -> Result<()> {
        registration.validate(&self.limits)?;
        let schema = Schema {
            kind: registration.kind,
            unit: registration.unit,
            labels: registration
                .labels
                .iter()
                .map(|(key, _)| key.clone())
                .collect(),
        };
        let series = Series {
            name: registration.name.clone(),
            labels: registration.labels.clone(),
        };
        let mut state = self.registrations.lock_checked("telemetry registrations")?;
        let new_definition = match state.definitions.get(&registration.name) {
            Some(existing) if existing != &schema => {
                return Err(TelemetryError::Conflict(registration.name.clone()));
            }
            Some(_) => false,
            None => true,
        };
        if new_definition && state.definitions.len() >= self.limits.definitions {
            return Err(TelemetryError::Capacity("instrument definitions"));
        }
        let new_series = !state.series.contains(&series);
        if new_series && state.series.len() >= self.limits.series {
            return Err(TelemetryError::Capacity("metric series"));
        }
        if let Some(guard) = &self.guard {
            guard.validate_and_commit(registration)?;
        }
        if new_definition {
            state.definitions.insert(registration.name.clone(), schema);
        }
        if new_series {
            state.series.insert(series);
        }
        Ok(())
    }

    /// Returns the unit of an accepted metric. The `metrics` facade carries only its
    /// own fixed units ([`MetricUnit::facade_unit`]), so an exporter that
    /// writes units (OpenTelemetry) reads the annotated unit
    /// ([`MetricUnit::as_str`]) here, or from the registration its
    /// [`MetricRegistrationGuard`] receives.
    pub fn unit(&self, name: &str) -> Result<Option<MetricUnit>> {
        let state = self.registrations.lock_checked("telemetry registrations")?;
        Ok(state.definitions.get(name).map(|schema| schema.unit))
    }

    /// Returns the numbers of accepted definitions and series.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if the registry lock was poisoned.
    pub fn counts(&self) -> Result<(usize, usize)> {
        let state = self.registrations.lock_checked("telemetry registrations")?;
        Ok((state.definitions.len(), state.series.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ComponentId, ComponentRole, ComponentSemanticKind};
    use std::sync::{Arc, Barrier};

    fn scope(instance: &str) -> TelemetryScope {
        TelemetryScope::graph(instance, "graph").unwrap().component(
            ComponentId::try_new("064e948e-04b4-40d2-8dcd-32740a66e91f").unwrap(),
            ComponentRole::Source,
            ComponentSemanticKind::Source,
        )
    }

    fn custom(instance: &str, leaf: &str) -> MetricRegistration {
        MetricRegistration::plugin(
            &scope(instance),
            "test",
            leaf,
            MetricKind::Counter,
            MetricUnit::One,
            "Test metric",
            [("region".into(), "west".into())],
        )
        .unwrap()
    }

    #[test]
    fn identities_names_and_label_schemas_are_validated() {
        let scope = scope("instance");
        assert!(MetricRegistration::framework(
            crate::telemetry::metric_names::COMPONENT_CALLS,
            &scope,
            [("operation".into(), "transform".into())],
        )
        .is_ok());
        assert!(MetricRegistration::framework(
            crate::telemetry::metric_names::COMPONENT_CALLS,
            &scope,
            [("operation".into(), "payload".into())],
        )
        .is_err());
        assert!(MetricRegistration::framework(
            crate::telemetry::metric_names::COMPONENT_CALLS,
            &scope,
            []
        )
        .is_err());
        assert!(MetricRegistration::framework(
            crate::telemetry::metric_names::COMPONENT_CALLS,
            &scope,
            [
                ("operation".into(), "transform".into()),
                ("operation".into(), "transform".into())
            ],
        )
        .is_err());
        for key in RESERVED_LABELS {
            assert!(MetricRegistration::plugin(
                &scope,
                "test",
                "count",
                MetricKind::Counter,
                MetricUnit::One,
                "Test",
                [(key.to_string(), "spoof".into())],
            )
            .is_err());
        }
        for leaf in [
            crate::telemetry::metric_names::ERRORS,
            "",
            "UPPER",
            "a..b",
            "a.",
            "a b",
        ] {
            assert!(MetricRegistration::plugin_name("test", leaf).is_err());
        }
        assert!(MetricRegistration::plugin_name("test.other", "count").is_err());
        let mut invalid = custom("instance", "count");
        invalid.labels.push(("bad key".into(), "value".into()));
        assert!(invalid.validate(&RegistrationLimits::default()).is_err());
        assert!(TelemetryScope::graph("", "graph").is_err());
    }

    #[test]
    fn registration_limits_accept_exact_boundary_and_reject_one_beyond() {
        let registration = custom("instance", "count");
        let limits = RegistrationLimits::default();
        let setters: [fn(&mut RegistrationLimits, usize); 5] = [
            |limits, size| limits.name_bytes = size,
            |limits, size| limits.description_bytes = size,
            |limits, size| limits.labels = size,
            |limits, size| limits.label_key_bytes = size,
            |limits, size| limits.label_value_bytes = size,
        ];
        let sizes = [
            registration.name.len(),
            registration.description.len(),
            registration.labels.len(),
            registration
                .labels
                .iter()
                .map(|(key, _)| key.len())
                .max()
                .unwrap(),
            registration
                .labels
                .iter()
                .map(|(_, value)| value.len())
                .max()
                .unwrap(),
        ];
        for (set, size) in setters.into_iter().zip(sizes) {
            let mut boundary = limits;
            set(&mut boundary, size);
            assert!(registration.validate(&boundary).is_ok());
            set(&mut boundary, size - 1);
            assert!(registration.validate(&boundary).is_err());
        }
        assert!(MetricRegistrationState::new(RegistrationLimits {
            definitions: 0,
            ..limits
        })
        .is_err());
    }

    #[test]
    fn shared_names_conflict_across_instances_but_identity_values_do_not() {
        let state = MetricRegistrationState::default();
        let first = custom("one", "count");
        let second = custom("two", "count");
        state.register(&first).unwrap();
        state.register(&second).unwrap();
        state.register(&second).unwrap();
        assert_eq!(state.counts().unwrap(), (1, 2));
        let mut changed = second.clone();
        changed.kind = MetricKind::Gauge;
        assert!(matches!(
            state.register(&changed),
            Err(TelemetryError::Conflict(_))
        ));
        changed = second.clone();
        changed.unit = MetricUnit::Seconds;
        assert!(matches!(
            state.register(&changed),
            Err(TelemetryError::Conflict(_))
        ));
        changed = second;
        changed.labels.retain(|(key, _)| key != "region");
        assert!(matches!(
            state.register(&changed),
            Err(TelemetryError::Conflict(_))
        ));
        assert_eq!(state.counts().unwrap(), (1, 2));
        MetricRegistrationState::default()
            .register(&changed)
            .unwrap();
    }

    #[test]
    fn reordering_labels_does_not_change_the_schema() {
        let state = MetricRegistrationState::default();
        for labels in [
            vec![("a".into(), "1".into()), ("b".into(), "2".into())],
            vec![("b".into(), "2".into()), ("a".into(), "1".into())],
        ] {
            state
                .register(
                    &MetricRegistration::plugin(
                        &scope("one"),
                        "test",
                        "count",
                        MetricKind::Counter,
                        MetricUnit::One,
                        "Test",
                        labels,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        assert_eq!(state.counts().unwrap(), (1, 1));
    }

    #[test]
    fn capacity_is_atomic_and_never_evicts_definitions() {
        let state = MetricRegistrationState::new(RegistrationLimits {
            definitions: 1,
            series: 2,
            ..RegistrationLimits::default()
        })
        .unwrap();
        state.register(&custom("one", "count")).unwrap();
        state.register(&custom("two", "count")).unwrap();
        assert!(matches!(
            state.register(&custom("three", "count")),
            Err(TelemetryError::Capacity(_))
        ));
        assert!(matches!(
            state.register(&custom("one", "other")),
            Err(TelemetryError::Capacity(_))
        ));
        state.register(&custom("one", "count")).unwrap();
        assert_eq!(state.counts().unwrap(), (1, 2));
    }

    #[test]
    fn guard_rejection_preserves_state_without_a_recorder() {
        use std::sync::atomic::{AtomicBool, Ordering};

        #[derive(Debug)]
        struct Guard(AtomicBool);

        impl MetricRegistrationGuard for Guard {
            fn validate_and_commit(&self, _: &MetricRegistration) -> Result<()> {
                if self.0.load(Ordering::SeqCst) {
                    return Err(TelemetryError::Unsupported("test rejection"));
                }
                Ok(())
            }
        }

        let guard = Arc::new(Guard(AtomicBool::new(true)));
        assert!(MetricRegistrationState::new_with_guard(
            RegistrationLimits {
                series: 0,
                ..Default::default()
            },
            guard.clone(),
        )
        .is_err());
        let state = MetricRegistrationState::new_with_guard(
            RegistrationLimits {
                definitions: 1,
                series: 1,
                ..Default::default()
            },
            guard.clone(),
        )
        .unwrap();
        let registration = custom("instance", "count");
        assert_eq!(
            state.register(&registration),
            Err(TelemetryError::Unsupported("test rejection"))
        );
        assert_eq!(state.counts().unwrap(), (0, 0));
        guard.0.store(false, Ordering::SeqCst);
        state.register(&registration).unwrap();
        assert_eq!(state.counts().unwrap(), (1, 1));
    }

    #[test]
    fn concurrent_conflicts_have_one_winner() {
        let state = Arc::new(MetricRegistrationState::default());
        let barrier = Arc::new(Barrier::new(2));
        let threads: Vec<_> = [MetricKind::Counter, MetricKind::Gauge]
            .into_iter()
            .map(|kind| {
                let state = state.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let mut registration = custom("instance", "count");
                    registration.kind = kind;
                    barrier.wait();
                    state.register(&registration)
                })
            })
            .collect();
        let results: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, Err(TelemetryError::Conflict(_))))
                .count(),
            1
        );
        assert_eq!(state.counts().unwrap(), (1, 1));
    }
}
