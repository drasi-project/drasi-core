// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host gives an instance to observe it ([`TelemetryOptions`]), and what the parts of one
//! graph share of it ([`GraphTelemetry`]): the registration of each series, whether a trace begins
//! here, and the way into the trace of a parent. None of it installs a logger, a recorder, an
//! exporter or an adapter for the program, and none is in a snapshot of the graph.

pub use drasi_contracts::telemetry::facade::*;
pub use drasi_contracts::telemetry::*;

use drasi_contracts::sync::MutexExt;
use std::{
    collections::BTreeMap,
    hash::{BuildHasher, RandomState},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tracing_subscriber::{filter::Targets, EnvFilter};

pub const TELEMETRY_TARGET: &str = "drasi::telemetry";

#[derive(Debug, Clone, Default)]
pub(crate) struct RuntimeObservability {
    pub logging: Option<super::ComponentLogRuntime>,
    pub telemetry: GraphTelemetry,
}

#[derive(Debug, Clone, Default)]
pub struct TelemetryOptions {
    settings: TelemetrySettings,
    instance_id: Option<Arc<str>>,
    metrics: Option<MetricRegistrationContext>,
    trace_directives: Option<String>,
    context_adapter: Option<Arc<dyn TraceContextAdapter>>,
    link_limits: TraceLinkLimits,
    plugin_spans: Option<super::PluginSpanCollector>,
    plugin_limits: TelemetryLimits,
    /// Whether the host gave the settings, which then override an instance's
    /// stored `telemetry`.
    settings_given: bool,
}

impl From<TelemetrySettings> for TelemetryOptions {
    fn from(settings: TelemetrySettings) -> Self {
        Self {
            settings,
            settings_given: true,
            ..Self::default()
        }
    }
}

impl From<TelemetryProfile> for TelemetryOptions {
    fn from(profile: TelemetryProfile) -> Self {
        TelemetrySettings::new(profile).into()
    }
}

impl TelemetryOptions {
    pub fn with_plugin_span_collector(mut self, collector: super::PluginSpanCollector) -> Self {
        self.plugin_limits = collector.limits();
        self.plugin_spans = Some(collector);
        self
    }

    pub fn new(settings: impl Into<Self>) -> Self {
        settings.into()
    }

    pub fn with_instance_id(mut self, id: impl Into<Arc<str>>) -> Self {
        self.instance_id = Some(id.into());
        self
    }

    pub fn with_metric_context(mut self, context: MetricRegistrationContext) -> Self {
        self.metrics = Some(context);
        self
    }

    pub fn with_trace_directives(mut self, directives: impl Into<String>) -> Self {
        self.trace_directives = Some(directives.into());
        self
    }

    pub fn with_context_adapter(mut self, adapter: Arc<dyn TraceContextAdapter>) -> Self {
        self.context_adapter = Some(adapter);
        self
    }

    /// Takes each setting the host did not give from an instance's stored
    /// `telemetry`; what the host gave wins, for this process only.
    pub(crate) fn with_stored(
        mut self,
        settings: Option<TelemetrySettings>,
        trace_directives: Option<String>,
        link_limits: Option<TraceLinkLimits>,
    ) -> Self {
        if let (false, Some(settings)) = (self.settings_given, settings) {
            self.settings = settings;
        }
        if self.trace_directives.is_none() {
            self.trace_directives = trace_directives;
        }
        if let Some(limits) = link_limits {
            self.link_limits = limits;
        }
        self
    }

    pub(crate) fn resolve(
        &self,
        graph_id: &str,
        instance_id: Option<&str>,
    ) -> Result<GraphTelemetry> {
        let policy = Arc::new(self.settings.resolve()?);
        let link_limits = self.link_limits.validate()?;
        let plugin_limits = self.plugin_limits.validate()?;
        if policy.distributed_tracing_required() && self.context_adapter.is_none() {
            return Err(TelemetryError::Unsupported(
                "distributed trace context adapter",
            ));
        }
        if policy.metrics_enabled() && self.metrics.is_none() {
            return Err(TelemetryError::Invalid(
                "enabled metrics require a host-owned MetricRegistrationContext".into(),
            ));
        }
        if let (Some(actual), Some(requested)) = (instance_id, self.instance_id.as_deref()) {
            if actual != requested {
                return Err(TelemetryError::Invalid(
                    "telemetry cannot override the library instance identity".into(),
                ));
            }
        }
        let scope = if policy.enabled() {
            let instance_id = instance_id.or(self.instance_id.as_deref()).ok_or_else(|| {
                TelemetryError::Invalid(
                    "enabled direct-graph telemetry requires an explicit stable instance ID".into(),
                )
            })?;
            Some(TelemetryScope::graph(instance_id, graph_id)?)
        } else {
            None
        };
        let filter = EnvFilter::try_new(self.trace_directives.as_deref().unwrap_or("trace"))
            .map_err(|error| {
                TelemetryError::Invalid(format!("invalid trace directives: {error}"))
            })?;
        let directives = filter.to_string();
        can_go_to_a_component("`traceDirectives`", &directives, MAX_TELEMETRY_TEXT_BYTES)?;
        for excluded in policy.metric_exclusions() {
            can_go_to_a_component("a text of `excludeMetrics`", excluded, MAX_EXCLUSION_BYTES)?;
        }
        Ok(GraphTelemetry {
            policy,
            scope,
            metrics: self.metrics.clone(),
            filter: Arc::new(filter),
            context_adapter: self.context_adapter.clone(),
            link_limits,
            plugin_spans: self.plugin_spans.clone(),
            plugin_limits,
            owners: Arc::new(Mutex::new(BTreeMap::new())),
            component_names: Arc::default(),
            misses_a_series: Arc::default(),
            misses_a_span: Arc::default(),
            host_cannot_sample: Arc::default(),
            draws: Arc::default(),
        })
    }
}

/// The most bytes of one text of `excludeMetrics`.
const MAX_EXCLUSION_BYTES: usize = 256;

/// Each component gets the settings of its telemetry when it is built, and a text that does not fit
/// there would stop each of them. So it is refused before, with the name of its setting.
pub(super) fn can_go_to_a_component(setting: &str, text: &str, limit: usize) -> Result<()> {
    validate_telemetry_text(text, limit).map_err(|_| {
        let size = text.len();
        TelemetryError::Invalid(format!(
            "{setting} has {size} bytes, and can have at most {limit} and no zero byte"
        ))
    })
}

#[derive(Debug, Clone)]
pub struct GraphTelemetry {
    policy: Arc<ResolvedTelemetry>,
    scope: Option<TelemetryScope>,
    metrics: Option<MetricRegistrationContext>,
    filter: Arc<EnvFilter>,
    context_adapter: Option<Arc<dyn TraceContextAdapter>>,
    link_limits: TraceLinkLimits,
    plugin_spans: Option<super::PluginSpanCollector>,
    plugin_limits: TelemetryLimits,
    owners: Arc<Mutex<BTreeMap<drasi_contracts::ComponentId, Owners>>>,
    component_names: Arc<Mutex<ComponentNames>>,
    /// The log said that the graph has not all of its series.
    misses_a_series: Arc<AtomicBool>,
    /// The adapter of the host has refused a span, and the log said so.
    misses_a_span: Arc<AtomicBool>,
    /// The adapter of the host cannot do a ratio, and the log said so.
    host_cannot_sample: Arc<AtomicBool>,
    draws: Arc<Draws>,
}

/// Draws the traces that a ratio samples. Each push can begin one, so this asks the system for
/// randomness once, and not for each.
#[derive(Debug, Default)]
struct Draws {
    keys: RandomState,
    last: AtomicU64,
}

impl Draws {
    /// For 0.3 it is true for about three of ten traces.
    fn is_below(&self, ratio: f64) -> bool {
        let number = self.last.fetch_add(1, Ordering::Relaxed);
        let drawn = self.keys.hash_one(number) as f64 / u64::MAX as f64;
        ratio >= 1.0 || drawn < ratio
    }
}

/// The objects of one component that have metrics.
#[derive(Debug, Default)]
struct Owners {
    active: Option<Arc<super::ComponentObservations>>,
    /// The staged object: it is prepared, or another one has replaced it and it is kept.
    beside: Option<Arc<super::ComponentObservations>>,
}

/// The object of `owner`, if there is one, is gone: a late task of it counts nothing.
fn ends(owner: Option<Arc<super::ComponentObservations>>) {
    if let Some(owner) = owner {
        owner.revoke();
    }
}

/// `drasi.component.info` series: the current name gauge per component, plus
/// the components already warned about a failed registration.
#[derive(Debug, Default)]
struct ComponentNames {
    current: BTreeMap<drasi_contracts::ComponentId, (String, Option<metrics::Gauge>)>,
    warned: std::collections::BTreeSet<drasi_contracts::ComponentId>,
}

// Teardown paths that never dispose the graph still retire its names once the
// last telemetry handle sharing this registry is gone.
impl Drop for ComponentNames {
    fn drop(&mut self) {
        for (_, gauge) in self.current.values() {
            if let Some(gauge) = gauge {
                gauge.set(0.0);
            }
        }
    }
}

impl Default for GraphTelemetry {
    fn default() -> Self {
        Self {
            policy: Arc::new(ResolvedTelemetry::default()),
            scope: None,
            metrics: None,
            filter: Arc::new(EnvFilter::new("trace")),
            context_adapter: None,
            link_limits: TraceLinkLimits::default(),
            plugin_spans: None,
            plugin_limits: TelemetryLimits::default(),
            owners: Arc::new(Mutex::new(BTreeMap::new())),
            component_names: Arc::default(),
            misses_a_series: Arc::default(),
            misses_a_span: Arc::default(),
            host_cannot_sample: Arc::default(),
            draws: Arc::default(),
        }
    }
}

impl GraphTelemetry {
    /// Publishes each component's configured name as `drasi.component.info`:
    /// one for the current name, zero for a name retired by rename or removal.
    /// Names are metadata, so a registration failure is logged once per
    /// component and never fails the graph operation that changed the name.
    pub(crate) fn sync_component_names(
        &self,
        components: impl IntoIterator<Item = (ScopedComponent, String)>,
    ) {
        let (Some(context), Some(scope)) = (&self.metrics, &self.scope) else {
            return;
        };
        // The recorder is code of the host, so the names are taken out while it is called. Each
        // caller has the graph for itself, so no two of them meet.
        let mut names = std::mem::take(&mut *self.component_names.lock_recover());
        let mut present = std::collections::BTreeSet::new();
        for (component, name) in components {
            let id = component.id.clone();
            present.insert(id.clone());
            if names
                .current
                .get(&id)
                .is_some_and(|(current, _)| *current == name)
            {
                continue;
            }
            if let Some((_, Some(retired))) = names.current.remove(&id) {
                retired.set(0.0);
            }
            let registered = context
                .framework(
                    &self.policy,
                    &scope.scoped(component),
                    metric_names::COMPONENT_INFO,
                    [("component_name".to_string(), name.clone())],
                )
                .and_then(RegisteredMetric::gauge);
            let gauge = match registered {
                Ok(gauge) => {
                    gauge.set(1.0);
                    Some(gauge)
                }
                // The name is refused, such as one that is too long.
                Err(error @ TelemetryError::Invalid(_)) => {
                    if names.warned.insert(id.clone()) {
                        log::warn!("Omitting drasi.component.info for component {id}: {error}");
                    }
                    None
                }
                Err(error) => {
                    self.misses(metric_names::COMPONENT_INFO, &error);
                    None
                }
            };
            names.current.insert(id, (name, gauge));
        }
        names.current.retain(|id, (_, gauge)| {
            let keep = present.contains(id);
            if let (false, Some(gauge)) = (keep, gauge) {
                gauge.set(0.0);
            }
            keep
        });
        *self.component_names.lock_recover() = names;
    }

    pub(crate) fn resource_binding(
        &self,
        instance: &str,
        graph: &str,
        resource: &str,
        generation: u64,
        logging: Option<super::ComponentLogRuntime>,
    ) -> Result<(Arc<super::ComponentObservations>, PluginTelemetry)> {
        use drasi_contracts::ComponentId;
        // A separate stable namespace identifies resource telemetry, not graph nodes.
        let namespace = ComponentId::from_uuid(uuid::Uuid::from_u128(
            0x4995fdd4_34d3_4adb_b9c9_14484e4d6e20,
        ));
        let scope = TelemetryScope::graph(instance, graph)?.component(
            ComponentId::derive_owned(&namespace, resource)
                .map_err(|error| TelemetryError::Invalid(error.to_string()))?,
            drasi_contracts::ComponentRole::Service,
        );
        // Resource lifetimes use the shared fence, without registering synthetic
        // component calls/up measurements or publishing another graph node.
        let mut owner = super::ComponentObservations::new(GraphTelemetry::default(), generation);
        Arc::get_mut(&mut owner)
            .ok_or_else(|| {
                TelemetryError::Invalid("resource telemetry owner is unexpectedly shared".into())
            })?
            .config = self.without_the_components();
        let binding = super::plugin_telemetry::bind(&owner, scope, "resource", logging)?;
        Ok((owner, binding))
    }

    pub fn plugin_binding(
        &self,
        scope: TelemetryScope,
        generation: u64,
        kind: &str,
        logging: Option<super::ComponentLogRuntime>,
    ) -> Result<PluginTelemetry> {
        let component = scope
            .scoped_component()
            .cloned()
            .ok_or_else(|| TelemetryError::Invalid("plugin binding needs a component".into()))?;
        let owner = self.observations_of(component, generation);
        super::plugin_telemetry::bind(&owner, scope, kind, logging)
    }

    pub(super) fn plugin_spans(&self) -> Option<super::PluginSpanCollector> {
        self.plugin_spans.clone()
    }
    pub(super) fn plugin_limits(&self) -> TelemetryLimits {
        self.plugin_limits
    }
    pub(super) fn trace_directives(&self) -> String {
        self.filter.to_string()
    }
    /// Whether the trace directives take the spans of DrasiLib. Directives that name a span or a
    /// field say that of one span and not of all, so they take them here, and the subscriber of the
    /// host has the last word.
    pub(super) fn directives_take_spans(&self) -> bool {
        let directives = self.trace_directives();
        let of_targets = Some(&directives).filter(|directives| !directives.contains('['));
        let targets = of_targets.and_then(|directives| directives.parse::<Targets>().ok());
        targets.is_none_or(|targets| targets.would_enable(TELEMETRY_TARGET, &tracing::Level::INFO))
    }
    pub(crate) fn link_limits(&self) -> TraceLinkLimits {
        self.link_limits
    }

    /// The metric with these labels. One that the registry refuses, because it is full or because
    /// the host has another definition of it, is missing: telemetry never stops a graph.
    pub(crate) fn register(&self, name: &str, labels: Vec<(String, String)>) -> RegisteredMetric {
        let registered = match (&self.metrics, &self.scope) {
            (Some(context), Some(scope)) => context.framework(&self.policy, scope, name, labels),
            _ => Ok(RegisteredMetric::Disabled),
        };
        registered.unwrap_or_else(|error| {
            self.misses(name, &error);
            RegisteredMetric::Disabled
        })
    }

    /// The log says it once for a graph.
    pub(super) fn misses(&self, name: &str, error: &TelemetryError) {
        if !self.misses_a_series.swap(true, Ordering::Relaxed) {
            let graph = self.scope.as_ref().map_or("", TelemetryScope::graph_id);
            log::warn!(
                "The metrics of the graph {graph} are not complete: {name} is missing, and so is \
                 each later one that is refused: {error}"
            );
        }
    }

    /// Whether a trace that begins here is sampled. A ratio is up to the host when it has an adapter,
    /// which is asked with the span ([`Self::puts_into_trace`]).
    pub(super) fn samples_a_root(&self) -> bool {
        match self.policy.sampling() {
            RootSampling::Always => true,
            RootSampling::Never => false,
            RootSampling::Ratio(_) if self.host_samples() => true,
            RootSampling::Ratio(ratio) => self.draws.is_below(ratio.value()),
        }
    }

    fn host_samples(&self) -> bool {
        self.context_adapter.is_some() && !self.host_cannot_sample.load(Ordering::Relaxed)
    }

    /// Puts a span that nobody has entered yet into the trace of `parent`, and returns the context
    /// of it. None: the adapter of the host refuses it, so nothing that belongs to it is sampled.
    /// Telemetry stops no work, so the log says that once for a graph.
    pub(super) fn puts_into_trace(
        &self,
        span: &tracing::Span,
        parent: &ExecutionContext,
        links: &[TraceContext],
    ) -> Option<ExecutionContext> {
        let adapter = self.context_adapter().filter(|_| !span.is_disabled());
        let Some(adapter) = adapter else {
            return Some(parent.clone());
        };
        // Only a ratio is up to the host. What has a parent takes its decision, and about every
        // other root it is decided already.
        let sampling = match (parent.trace(), self.policy.sampling()) {
            (None, ratio @ RootSampling::Ratio(_)) if self.host_samples() => ratio,
            _ => RootSampling::Always,
        };
        match adapter.prepare_operation(span, parent, links, sampling) {
            Ok(()) => {}
            // From here on DrasiLib draws. This span is there already, and a root needs no more.
            Err(error @ TelemetryError::Unsupported(_)) if sampling != RootSampling::Always => {
                self.draws_for_the_host(&error);
            }
            Err(error) => {
                self.misses_spans(&error);
                return None;
            }
        }
        let own = adapter.span_context(span);
        // Another layer can take a span that the one of the traces does not.
        Some(match own.trace() {
            Some(_) => parent.clone().with_trace_from(&own),
            None => parent.clone(),
        })
    }

    #[cold]
    fn draws_for_the_host(&self, error: &TelemetryError) {
        if !self.host_cannot_sample.swap(true, Ordering::Relaxed) {
            let graph = self.scope.as_ref().map_or("", TelemetryScope::graph_id);
            log::warn!(
                "DrasiLib itself draws the traces of the graph {graph}, because the adapter of the \
                 host cannot do the ratio of the setting `sampling`: {error}"
            );
        }
    }

    #[cold]
    fn misses_spans(&self, error: &TelemetryError) {
        if !self.misses_a_span.swap(true, Ordering::Relaxed) {
            let graph = self.scope.as_ref().map_or("", TelemetryScope::graph_id);
            log::warn!(
                "The traces of the graph {graph} are not complete: the adapter of the host refuses \
                 a span, and so nothing that belongs to it is sampled: {error}"
            );
        }
    }

    /// The same for who can outlive the graph: without what ends with the last handle of it.
    pub(super) fn without_the_components(&self) -> Self {
        Self {
            owners: Arc::default(),
            component_names: Arc::default(),
            ..self.clone()
        }
    }

    // The recorder is code of the host: nothing below calls it, and nothing of it is dropped,
    // while the lock of the owners is held.

    /// The observations of the active object of a component, which has the number
    /// `generation`. An object with an earlier number is gone: an exchange tells the new
    /// number with [`Self::exchanges`].
    pub(crate) fn observations(
        &self,
        component: ScopedComponent,
        generation: u64,
    ) -> Arc<super::ComponentObservations> {
        let mut all = self.owners.lock_recover();
        let owners = all.entry(component.id.clone()).or_default();
        if let Some(owner) = &owners.active {
            if owner.generation() == generation {
                return owner.clone();
            }
        }
        // A component that an open change adds has no active object before the prepared one.
        let is_it =
            |owner: &mut Arc<super::ComponentObservations>| owner.generation() == generation;
        let prepared = owners.beside.take_if(is_it);
        let old = std::mem::replace(&mut owners.active, prepared.clone());
        drop(all);
        ends(old);
        match prepared {
            Some(prepared) => {
                prepared.comes_forward();
                prepared
            }
            None => self.builds(component, generation),
        }
    }

    /// The observations of the object with the number `generation`, wherever it stands. One
    /// that nobody has told of is the active one if there is none, and else beside it.
    pub(crate) fn observations_of(
        &self,
        component: ScopedComponent,
        generation: u64,
    ) -> Arc<super::ComponentObservations> {
        let mut all = self.owners.lock_recover();
        let owners = all.entry(component.id.clone()).or_default();
        let known = [&owners.active, &owners.beside].into_iter().flatten();
        let known = known.into_iter().find(|it| it.generation() == generation);
        let (known, has_an_active_one) = (known.cloned(), owners.active.is_some());
        drop(all);
        known.unwrap_or_else(|| match has_an_active_one {
            true => self.observations_beside(component, generation),
            false => self.builds(component, generation),
        })
    }

    /// The observations of an object that is built beside the active one of its component. Its
    /// gauges are written when it is the active one.
    pub(crate) fn observations_beside(
        &self,
        component: ScopedComponent,
        generation: u64,
    ) -> Arc<super::ComponentObservations> {
        let id = component.id.clone();
        let config = self.component(component).without_the_components();
        let owner = super::ComponentObservations::beside(config, generation);
        self.is_an_owner(id, &owner, |owners| &mut owners.beside);
        owner
    }

    /// The active object of a component that has none.
    fn builds(
        &self,
        component: ScopedComponent,
        generation: u64,
    ) -> Arc<super::ComponentObservations> {
        let id = component.id.clone();
        let config = self.component(component).without_the_components();
        let owner = super::ComponentObservations::new(config, generation);
        self.is_an_owner(id, &owner, |owners| &mut owners.active);
        owner
    }

    fn is_an_owner(
        &self,
        id: drasi_contracts::ComponentId,
        owner: &Arc<super::ComponentObservations>,
        place: impl FnOnce(&mut Owners) -> &mut Option<Arc<super::ComponentObservations>>,
    ) {
        let mut all = self.owners.lock_recover();
        let old = place(all.entry(id).or_default()).replace(owner.clone());
        drop(all);
        ends(old);
    }

    /// The two objects of a component have changed places. The active one has the number
    /// `generation` from here on, also one that was the active one before.
    pub(crate) fn exchanges(&self, id: &drasi_contracts::ComponentId, generation: u64) {
        let mut all = self.owners.lock_recover();
        let Some(owners) = all.get_mut(id) else {
            return;
        };
        std::mem::swap(&mut owners.active, &mut owners.beside);
        if let Some(new) = &owners.active {
            new.gets_the_number(generation);
        }
        let (new, old) = (owners.active.clone(), owners.beside.clone());
        drop(all);
        if let Some(old) = old {
            old.steps_back();
        }
        if let Some(new) = new {
            new.comes_forward();
        }
    }

    /// The object beside the active one of a component is gone, or it was never built.
    pub(crate) fn ends_beside(&self, id: &drasi_contracts::ComponentId) {
        let mut all = self.owners.lock_recover();
        let gone = all.get_mut(id).and_then(|owners| owners.beside.take());
        drop(all);
        ends(gone);
    }

    pub(crate) fn publish_components(&self, observed: &crate::graph::ObservedGraph) {
        use crate::graph::RealizationState::{CreationFailed, Pending};
        let (mut gone, mut active) = (Vec::new(), Vec::new());
        let mut all = self.owners.lock_recover();
        all.retain(|id, owners| {
            let Some(component) = observed.components.get(id) else {
                gone.extend(owners.active.take());
                gone.extend(owners.beside.take());
                return false;
            };
            // Another object is built in the place of this one, or none yet.
            gone.extend(owners.active.take_if(|active| {
                component.generation.0 > active.generation()
                    || matches!(component.realization, Pending | CreationFailed)
            }));
            if let Some(owner) = &owners.active {
                let is_up = component.lifecycle == crate::graph::ComponentLifecycle::Running
                    && component.started
                    && !component.exhausted
                    && component.failure.is_none();
                active.push((owner.clone(), is_up));
            }
            owners.active.is_some() || owners.beside.is_some()
        });
        drop(all);
        gone.into_iter().map(Some).for_each(ends);
        for (owner, is_up) in active {
            owner.update_up(is_up);
        }
    }

    pub fn context_adapter(&self) -> Option<&Arc<dyn TraceContextAdapter>> {
        self.context_adapter.as_ref()
    }

    pub fn policy(&self) -> &ResolvedTelemetry {
        &self.policy
    }

    pub fn scope(&self) -> Option<&TelemetryScope> {
        self.scope.as_ref()
    }

    pub fn metric_context(&self) -> Option<&MetricRegistrationContext> {
        self.metrics.as_ref()
    }

    pub(crate) fn component(&self, component: ScopedComponent) -> Self {
        Self {
            scope: self.scope.as_ref().map(|scope| scope.scoped(component)),
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_signal_specific_requirements() {
        assert!(matches!(
            TelemetryOptions::new(TelemetrySettings::default().require_distributed_tracing())
                .resolve("graph", None),
            Err(TelemetryError::Unsupported(_))
        ));
        assert!(!TelemetryOptions::default()
            .resolve("graph", None)
            .unwrap()
            .policy()
            .enabled());
        let tracing = TelemetryOptions::new(
            TelemetrySettings::new(TelemetryProfile::Basic).with_metrics(false),
        );
        assert!(tracing.resolve("graph", None).is_err());
        let resolved = tracing
            .clone()
            .with_instance_id("host")
            .resolve("graph", None)
            .unwrap();
        assert_eq!(resolved.scope().unwrap().instance_id(), "host");
        assert!(resolved.metric_context().is_none());
        assert!(tracing.with_instance_id("").resolve("graph", None).is_err());
        assert!(TelemetryOptions::new(TelemetryProfile::Basic)
            .with_instance_id("host")
            .resolve("graph", None)
            .is_err());
    }

    #[test]
    fn library_identity_and_trace_directives_are_validated() {
        let options = TelemetryOptions::new(
            TelemetrySettings::new(TelemetryProfile::Basic).with_metrics(false),
        );
        let resolved = options
            .resolve("actual-graph", Some("actual-instance"))
            .unwrap();
        assert_eq!(resolved.scope().unwrap().graph_id(), "actual-graph");
        assert!(options
            .with_instance_id("other")
            .resolve("actual-graph", Some("actual-instance"))
            .is_err());
        assert!(TelemetryOptions::default()
            .with_trace_directives("target=not-a-level")
            .resolve("graph", None)
            .is_err());
    }

    /// Each component gets these texts when it is built, and one that does not fit would stop it.
    #[tokio::test]
    async fn an_instance_with_a_text_that_fits_no_component_is_not_built() {
        use crate::test_fixtures::scripted;
        use drasi_scripted_components::Scripts;

        let long = format!("{}=info", "orders".repeat(700));
        let excluded = TelemetrySettings::default().exclude_metrics("orders\0");
        for (options, said) in [
            (
                TelemetryOptions::default().with_trace_directives(long),
                "`traceDirectives` has 4205 bytes, and can have at most 4096 and no zero byte",
            ),
            (
                TelemetryOptions::new(excluded),
                "a text of `excludeMetrics` has 7 bytes, and can have at most 256 and no zero byte",
            ),
        ] {
            let core = scripted::builder(&Scripts::new()).with_telemetry(options);
            let refused = core.build().await.map(drop).unwrap_err();
            assert!(format!("{refused:#}").contains(said), "{refused:#}");
        }
    }

    /// Nothing piles up: a component has one owner after a hundred updates, and two while an
    /// open change keeps its earlier object.
    #[tokio::test]
    async fn a_component_has_an_owner_for_each_object_that_it_has() {
        use crate::{
            definition::{GraphDefinition, GraphDefinitionExt},
            management::Request,
            test_fixtures::scripted,
        };
        use drasi_scripted_components::{Hook, Scripts};

        let scripts = Scripts::new();
        let orders = |number: usize| scripted::source(true).setting("keptSetting", number);
        let core = scripted::builder(&scripts).with_source("orders", orders(0));
        let core = core.build().await.unwrap();
        core.start().await.unwrap();
        let owners = || {
            let telemetry = &core.graph_runtime.observability.telemetry;
            let all = telemetry.owners.lock_recover();
            let all = all.values();
            let mut all: Vec<_> = all
                .map(|its| (its.active.is_some(), its.beside.is_some()))
                .collect();
            all.sort_unstable();
            all
        };
        for number in 1..=100 {
            let change = core.update_component("orders", move |_| orders(number));
            let revision = change.await.unwrap().revision;
            core.settled(revision).await.unwrap();
            assert_eq!(owners(), [(true, false)], "after the update {number}");
        }
        assert_eq!(scripts.script("orders").objects().len(), 101);

        let start = scripts.script("returns").hold(Hook::Start);
        let change = "
version: 1
sources:
  orders: { kind: test.source/scripted, config: { keptSetting: 101 } }
  returns: { kind: test.source/scripted }
";
        let change = Request::merge(GraphDefinition::from_yaml(change).unwrap());
        let change = core
            .apply(change)
            .all_or_nothing(std::time::Duration::from_secs(3600));
        let revision = change.await.unwrap().revision;
        start.entered().await.unwrap();
        assert_eq!(owners(), [(true, false), (true, true)]);
        start.release();
        core.settled(revision).await.unwrap();
        assert_eq!(owners(), [(true, false), (true, false)]);
        core.shutdown().await.result.unwrap();
    }

    /// The recorder is code of the host. All tasks of the graph are on one thread here, so a lock
    /// that it meets is held by who calls it.
    #[tokio::test]
    async fn the_recorder_is_called_while_the_owners_are_free() {
        use crate::{
            definition::{GraphDefinition, GraphDefinitionExt as _},
            management::Request,
            test_fixtures::metrics::{Counting, Telling},
        };
        use drasi_scripted_components::Scripts;
        use std::sync::{atomic::AtomicUsize, OnceLock};

        let graph = Arc::new(OnceLock::<GraphTelemetry>::new());
        let calls = Arc::new([const { AtomicUsize::new(0) }; 2]);
        let (looks_at, counts) = (graph.clone(), calls.clone());
        let recorder = Telling {
            metrics: Default::default(),
            hears: Arc::new(move |_: Counting<'_>| {
                if let Some(graph) = looks_at.get() {
                    let is_locked = graph.owners.try_lock().is_err();
                    counts[usize::from(is_locked)].fetch_add(1, Ordering::Relaxed);
                }
            }),
        };
        let limits = RegistrationLimits::default();
        let context = MetricRegistrationContext::new(Arc::new(recorder), limits).unwrap();
        let settings = TelemetrySettings::new(TelemetryProfile::Basic).with_tracing(false);
        let telemetry = TelemetryOptions::new(settings).with_metric_context(context);
        let orders = crate::test_fixtures::scripted::source(true);
        let core = crate::test_fixtures::scripted::builder(&Scripts::new())
            .with_telemetry(telemetry)
            .with_source("orders", orders);
        let core = core.build().await.unwrap();
        let telemetry = core.graph_runtime.observability.telemetry.clone();
        assert!(graph.set(telemetry).is_ok());
        core.start().await.unwrap();
        for (setting, is_open) in
            [("keptSetting: 1", false), ("setting: 1", false), ("setting: 2", true)]
        {
            let change = format!(
                "version: 1\nsources:\n  orders: {{ kind: test.source/scripted, config: {{ {setting} }} }}"
            );
            let change = GraphDefinition::from_yaml(&change).unwrap();
            let mut change = core.apply(Request::merge(change));
            if is_open {
                change = change.all_or_nothing(std::time::Duration::from_secs(3600));
            }
            let revision = change.await.unwrap().revision;
            core.settled(revision).await.unwrap();
        }
        let revision = core.remove_component("orders").await.unwrap().revision;
        core.settled(revision).await.unwrap();
        core.shutdown().await.result.unwrap();

        // Two objects that have gauges of their own change places, and then others replace them.
        let telemetry = graph.get().unwrap();
        let id = crate::test_fixtures::named_component_id("returns");
        let returns = ScopedComponent::new(id.clone(), drasi_contracts::ComponentRole::Source);
        for owner in [
            telemetry.observations(returns.clone(), 1),
            telemetry.observations_beside(returns.clone(), 2),
        ] {
            let scope = telemetry.scope().unwrap().scoped(returns.clone());
            let metrics = owner.plugin_binding(scope, "test", None).unwrap().metrics();
            let level = metrics.gauge("level", MetricUnit::Rows, "The rows that are left");
            level.unwrap().set(1.0);
        }
        telemetry.exchanges(&id, 3);
        telemetry.observations_beside(returns.clone(), 4);
        telemetry.observations(returns, 5);
        telemetry.ends_beside(&id);
        let [free, locked] = [0, 1].map(|at| calls[at].load(Ordering::Relaxed));
        assert!(free > 100 && locked == 0, "{free} and {locked}");
    }
}
