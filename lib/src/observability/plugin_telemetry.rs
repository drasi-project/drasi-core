// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The metrics and the spans that the code of a component makes itself, and its log lines: they get
//! the identity of the component here, and end with its object.

use super::*;
use drasi_contracts::sync::MutexExt;
use std::sync::{Arc, Weak};

pub(super) fn bind(
    owner: &Arc<ComponentObservations>,
    scope: TelemetryScope,
    kind: &str,
    logging: Option<ComponentLogRuntime>,
) -> Result<PluginTelemetry> {
    let existing = owner.lifetime.with_active(|| {
        let bindings = owner.plugins.lock_checked("telemetry plugins")?;
        match bindings.get(kind) {
            Some(binding) if binding.is_active()? => Ok(Some(binding.clone())),
            _ => Ok(None),
        }
    })?;
    if let Some(binding) = existing {
        return Ok(binding);
    }
    let lifetime = owner.lifetime.child()?;
    owner.lifetime.with_active(|| {
        let mut bindings = owner.plugins.lock_checked("telemetry plugins")?;
        if let Some(binding) = bindings.get(kind) {
            if binding.is_active()? {
                return Ok(binding.clone());
            }
        }
        let graph = &owner.config;
        let limits = graph.plugin_limits();
        if bindings.len() >= limits.bindings && !bindings.contains_key(kind) {
            return Err(TelemetryError::Capacity("component plugin bindings"));
        }
        let config = Arc::new(PluginTelemetryConfig {
            scope,
            generation: owner.generation(),
            plugin_kind: kind.into(),
            tracing: graph.policy().tracing_enabled(),
            metrics: graph.policy().metrics_enabled(),
            plugin_metrics_required: graph.policy().plugin_metrics_required(),
            plugin_query_observations_required: false,
            trace_directives: graph.trace_directives(),
            log_directives: logging.as_ref().map_or_else(
                || "off".into(),
                |logging| logging.policy().filter().to_string(),
            ),
            metric_exclusions: graph.policy().metric_exclusions().to_vec(),
            sampling: match graph.policy().sampling() {
                RootSampling::Always => PluginRootSampling::Always,
                RootSampling::Never => PluginRootSampling::Never,
                RootSampling::Ratio(ratio) => PluginRootSampling::Ratio(ratio.value()),
            },
            limits,
        });
        config.validate()?;
        let diagnostics = TelemetryDiagnostics::default();
        let metrics = LocalMetricBinding::new(
            graph.metric_context().cloned(),
            config.clone(),
            lifetime.clone(),
            diagnostics.clone(),
        )?;
        let binding = PluginTelemetry::new(Arc::new(RuntimePluginTelemetry {
            owner: Arc::downgrade(owner),
            lifetime,
            config,
            metrics,
            diagnostics,
            logging,
            spans: graph.plugin_spans(),
            graph: graph.without_the_components(),
        }));
        bindings.insert(kind.into(), binding.clone());
        Ok(binding)
    })
}

#[derive(Debug)]
struct RuntimePluginTelemetry {
    owner: Weak<ComponentObservations>,
    lifetime: TelemetryLifetime,
    config: Arc<PluginTelemetryConfig>,
    metrics: Arc<LocalMetricBinding>,
    diagnostics: TelemetryDiagnostics,
    logging: Option<ComponentLogRuntime>,
    spans: Option<PluginSpanCollector>,
    graph: GraphTelemetry,
}

impl RuntimePluginTelemetry {
    /// The configuration with the current number of the object in the graph. An object can
    /// get another one than at its build when it becomes the active one.
    ///
    /// Never call it in [`TelemetryLifetime::with_active`]: the owner can end here, and its end
    /// waits for that.
    fn current_config(&self) -> Arc<PluginTelemetryConfig> {
        let owner = self.owner.upgrade();
        let generation = owner.map_or(self.config.generation, |owner| owner.generation());
        if generation == self.config.generation {
            return self.config.clone();
        }
        Arc::new(PluginTelemetryConfig {
            generation,
            ..(*self.config).clone()
        })
    }

    fn reject(&self) -> TelemetrySubmission {
        self.diagnostics.record(TelemetryLoss::Invalid);
        TelemetrySubmission::Invalid
    }

    /// A metric that telemetry refuses is missing: telemetry never stops a component. The
    /// registry has no room for it, for example, or another component has it with other labels.
    /// The mistakes of its author do not come here: [`ScopedMetricEmitter`] finds them.
    fn or_missing<T>(
        &self,
        registration: &PluginMetricRegistration,
        registered: Result<T>,
        missing: T,
    ) -> T {
        registered.unwrap_or_else(|error| {
            // Nobody misses a metric of an object that is gone.
            if error != TelemetryError::Retired {
                let kind = &self.config.plugin_kind;
                let name = format!("drasi.plugin.{kind}.{}", registration.leaf);
                self.graph.misses(&name, &error);
            }
            missing
        })
    }
}

impl PluginTelemetryBackend for RuntimePluginTelemetry {
    fn config(&self) -> &PluginTelemetryConfig {
        &self.config
    }
    fn diagnostics(&self) -> &TelemetryDiagnostics {
        &self.diagnostics
    }
    fn for_plugin(&self, kind: &str) -> Result<PluginTelemetry> {
        let owner = self.owner.upgrade().ok_or(TelemetryError::Retired)?;
        bind(
            &owner,
            self.config.scope.clone(),
            kind,
            self.logging.clone(),
        )
    }
    fn register_metric(&self, registration: &PluginMetricRegistration) -> Result<RegisteredMetric> {
        let registered = self.metrics.register(registration);
        Ok(self.or_missing(registration, registered, RegisteredMetric::Disabled))
    }
    fn register_metric_handle(
        &self,
        registration: &PluginMetricRegistration,
    ) -> Result<Option<PluginMetricHandle>> {
        let registered = self.metrics.register_handle(registration);
        Ok(self.or_missing(registration, registered, None))
    }
    fn update_metric(&self, update: PluginMetricUpdate) -> Result<()> {
        self.metrics.update(update)
    }
    fn has_span_collector(&self) -> bool {
        self.spans.is_some()
    }
    fn is_active(&self) -> Result<bool> {
        self.lifetime.is_active()
    }
    fn retire(&self) -> Result<()> {
        self.lifetime.revoke(|| {}).map(|_| ())
    }
    fn submit_encoded_span(&self, bytes: &[u8]) -> TelemetrySubmission {
        if !self.config.tracing {
            return TelemetrySubmission::Accepted;
        }
        let config = self.current_config();
        match self.lifetime.with_active(|| {
            self.spans
                .as_ref()
                .map(|spans| spans.submit(&config, bytes))
                .ok_or(TelemetryError::Unsupported("host span collector"))
        }) {
            Ok(outcome) => outcome,
            Err(_) => self.reject(),
        }
    }
    fn submit_span(&self, span: &CompletedSpan) -> TelemetrySubmission {
        match encode_telemetry(span, self.config.limits.record_bytes) {
            Ok(bytes) => self.submit_encoded_span(&bytes),
            Err(_) => self.reject(),
        }
    }
    fn submit_log(&self, record: &TelemetryLogRecord) -> TelemetrySubmission {
        let generation = self.current_config().generation;
        match self.lifetime.with_active(|| {
            record.validate()?;
            let Some(logging) = &self.logging else {
                return Ok(TelemetrySubmission::Accepted);
            };
            let scope = &self.config.scope;
            let level = match record.level {
                TelemetryLogLevel::Trace => LogLevel::Trace,
                TelemetryLogLevel::Debug => LogLevel::Debug,
                TelemetryLogLevel::Info => LogLevel::Info,
                TelemetryLogLevel::Warn => LogLevel::Warn,
                TelemetryLogLevel::Error => LogLevel::Error,
            };
            let mut message = LogMessage::with_instance(
                level,
                record.message.clone(),
                scope.instance_id(),
                scope
                    .component_id()
                    .ok_or_else(|| TelemetryError::Invalid("log needs component identity".into()))?
                    .clone(),
                scope
                    .role()
                    .ok_or_else(|| TelemetryError::Invalid("log needs component role".into()))?,
            );
            let seconds = i64::try_from(record.time_unix_ns / 1_000_000_000)
                .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
            let nanos = u32::try_from(record.time_unix_ns % 1_000_000_000)
                .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
            message.timestamp = chrono::DateTime::from_timestamp(seconds, nanos)
                .ok_or_else(|| TelemetryError::Invalid("invalid log timestamp".into()))?;
            message.metadata = Some(LogMetadata {
                graph_id: scope.graph_id().into(),
                plugin_kind: self.config.plugin_kind.clone(),
                generation,
                target: record.target.clone(),
                attributes: record.attributes.clone(),
                context: record.context.clone(),
            });
            logging
                .try_plugin_log(&record.target, message)
                .map_err(|error| TelemetryError::Invalid(error.to_string()))
        }) {
            Ok(outcome) => outcome,
            Err(_) => self.reject(),
        }
    }
    fn sample_root(&self, request: &RootSpanRequest) -> Result<RootSpanDecision> {
        self.lifetime.with_active(|| {
            request.validate()?;
            match self.config.sampling {
                PluginRootSampling::Never => Ok(RootSpanDecision {
                    sampled: false,
                    trace_state: None,
                }),
                PluginRootSampling::Always => self
                    .spans
                    .as_ref()
                    .ok_or(TelemetryError::Unsupported("host span collector"))?
                    .sample_root(&self.config, request),
                PluginRootSampling::Ratio(ratio) => {
                    let value = u64::from_be_bytes(
                        request.trace_id[..8]
                            .try_into()
                            .map_err(|_| TelemetryError::Invalid("invalid trace ID".into()))?,
                    );
                    Ok(RootSpanDecision {
                        sampled: ratio == 1.0 || (value as f64) / (u64::MAX as f64) < ratio,
                        trace_state: None,
                    })
                }
            }
        })
    }
}

impl ComponentObservations {
    /// The telemetry of the plugin of this object. An object that is prepared can have the
    /// number of the active one, so no number stands for it.
    pub(crate) fn plugin_binding(
        self: &Arc<Self>,
        scope: TelemetryScope,
        kind: &str,
        logging: Option<ComponentLogRuntime>,
    ) -> Result<PluginTelemetry> {
        bind(self, scope, kind, logging)
    }
}

impl Drop for ComponentObservations {
    fn drop(&mut self) {
        self.revoke();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_resource_bindings_follow_resource_owner_not_component_publications() {
        let graph = GraphTelemetry::default();
        let (owner, binding) = graph
            .resource_binding("instance", "graph", "bootstrap", 42, None)
            .unwrap();
        let id = binding.config().scope.component_id().unwrap();
        assert!(id.as_str().parse::<uuid::Uuid>().is_ok());
        let (_same_owner, same) = graph
            .resource_binding("instance", "graph", "bootstrap", 43, None)
            .unwrap();
        let (_other_owner, other) = graph
            .resource_binding("instance", "graph", "other", 42, None)
            .unwrap();
        assert_eq!(same.config().scope.component_id(), Some(id));
        assert_ne!(other.config().scope.component_id(), Some(id));
        assert_eq!(binding.config().generation, 42);
        assert!(binding.is_active().unwrap());
        let retained = owner.clone();
        drop(owner);
        assert!(binding.is_active().unwrap());
        drop(retained);
        assert!(!binding.is_active().unwrap());
        assert!(matches!(
            binding.for_plugin("test"),
            Err(TelemetryError::Retired)
        ));
    }

    /// A graph with metrics, and the scope of a source in it.
    fn graph_and_source() -> (GraphTelemetry, TelemetryScope) {
        let registry =
            MetricRegistrationContext::new(Arc::new(metrics::NoopRecorder), Default::default());
        let graph = TelemetryOptions::new(TelemetryProfile::Basic)
            .with_metric_context(registry.unwrap())
            .resolve("graph", Some("instance"))
            .unwrap();
        let scope = graph.scope().unwrap().component(
            drasi_contracts::ComponentId::generate(),
            drasi_contracts::ComponentRole::Source,
        );
        (graph, scope)
    }

    fn record() -> TelemetryLogRecord {
        TelemetryLogRecord {
            time_unix_ns: 1,
            level: TelemetryLogLevel::Info,
            target: "test".into(),
            message: "it runs".into(),
            attributes: vec![],
            context: None,
        }
    }

    #[tokio::test]
    async fn a_log_record_has_the_current_number_of_its_object() {
        let (graph, scope) = graph_and_source();
        let logging = ComponentLogRuntime::new(super::super::LogPolicy::new("info").unwrap());
        let logging = logging.unwrap();
        let component = scope.scoped_component().unwrap().clone();
        graph.observations(component.clone(), 1);
        // While an open change is prepared, both objects have the number of the active one.
        let staged = graph.observations_beside(component, 1);
        let binding = staged.plugin_binding(scope.clone(), "test", Some(logging.clone()));
        let binding = binding.unwrap();
        let id = scope.component_id().unwrap();
        graph.exchanges(id, 2);
        assert_eq!(binding.submit_log(&record()), TelemetrySubmission::Accepted);
        logging.flush().await.unwrap();
        let key = ComponentLogKey::new(
            "instance",
            drasi_contracts::ComponentRole::Source,
            id.clone(),
        );
        let lines = logging.registry().get_history_by_key(&key).await;
        assert_eq!(lines[0].metadata.as_ref().unwrap().generation, 2);
        let limit = std::time::Duration::from_secs(10);
        logging.shutdown(limit).await.unwrap();
    }

    /// The last handle of a resource goes while threads of its plugin write to the log.
    #[tokio::test]
    async fn a_thread_that_logs_ends_with_its_resource() {
        let graph = GraphTelemetry::default();
        let logging = ComponentLogRuntime::new(super::super::LogPolicy::new("info").unwrap());
        let logging = logging.unwrap();
        for number in 0..300 {
            let (owner, binding) = graph
                .resource_binding("instance", "graph", "disk", number, Some(logging.clone()))
                .unwrap();
            let (ends, ended) = std::sync::mpsc::channel();
            for _ in 0..4 {
                let (binding, ends) = (binding.clone(), ends.clone());
                std::thread::spawn(move || {
                    while binding.is_active().unwrap() {
                        binding.submit_log(&record());
                    }
                    let _ = ends.send(());
                });
            }
            drop(owner);
            for _ in 0..4 {
                let ended = ended.recv_timeout(std::time::Duration::from_secs(10));
                ended.unwrap_or_else(|_| panic!("a thread of resource {number} hangs"));
            }
        }
        let limit = std::time::Duration::from_secs(10);
        logging.shutdown(limit).await.unwrap();
    }

    /// An object that is gone can still have a task that registers one.
    #[test]
    fn a_metric_of_an_object_that_is_gone_is_no_error() {
        let (graph, scope) = graph_and_source();
        let binding = graph.plugin_binding(scope, 1, "test", None).unwrap();
        binding.retire().unwrap();
        let read = binding
            .metrics()
            .counter("orders_read", MetricUnit::Events, "");
        read.unwrap().increment(1);
    }
}
