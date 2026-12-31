// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// Its own test program: the test installs the process-wide tracing subscriber,
// which another test of a shared program has already set when libtest runs the
// program in one process.
use drasi_lib::{
    contract::prelude::*,
    observability::{
        ComponentLogRuntime, LogPolicy, MetricRegistrationContext, TelemetryOptions,
        TelemetryProfile,
    },
    status::LogSelector,
    DrasiLib, Entry,
};
use std::{
    collections::BTreeMap,
    fmt::Debug,
    sync::{Arc, Mutex},
    time::Duration,
};
use tracing::{
    field::{Field, Visit},
    span::{Attributes, Id},
    Event, Subscriber,
};
use tracing_subscriber::{layer::Context, prelude::*, registry::LookupSpan, Layer};

#[path = "support/metrics.rs"]
mod recorded;

/// The scope that the graph gave to one build.
#[derive(Clone, Debug)]
struct Observation {
    instance: String,
    component: String,
    generation: u64,
}

/// The fields of a span or of an event, as text.
#[derive(Clone, Default)]
struct Fields(BTreeMap<String, String>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let value = format!("{value:?}").trim_matches('"').to_owned();
        self.0.insert(field.name().to_owned(), value);
    }
}

/// Collects the scope of each line [`BUILT`].
#[derive(Clone, Default)]
struct Scopes(Arc<Mutex<Vec<Observation>>>);

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Scopes {
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        let mut fields = Fields::default();
        attributes.record(&mut fields);
        let span = context.span(id).expect("a new span");
        span.extensions_mut().insert(fields);
    }

    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let mut line = Fields::default();
        event.record(&mut line);
        if !line.0.get("message").is_some_and(|it| it.contains(BUILT)) {
            return;
        }
        // The fields of an inner span stand before those of an outer one.
        let mut scope = BTreeMap::new();
        for span in context.event_scope(event).into_iter().flatten() {
            if let Some(Fields(outer)) = span.extensions().get::<Fields>().cloned() {
                scope = outer.into_iter().chain(scope).collect();
            }
        }
        let field = |name: &str| scope.get(name).cloned().unwrap_or_default();
        self.0.lock().expect("the scopes").push(Observation {
            instance: field("instance_id"),
            component: field("component_id"),
            generation: field("generation").parse().expect("a generation"),
        });
    }
}

#[derive(Settings)]
struct ProbeSettings {
    /// A new one needs a new object.
    #[setting(keeps_data)]
    revision: Option<i64>,
}

/// Writes a line when it is built.
struct Probe;

const BUILT: &str = "the probe is built";

#[component("test/telemetry-probe")]
impl Source for Probe {
    type Settings = ProbeSettings;

    fn ports(_: &ProbeSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        Ok(())
    }

    fn build(settings: ProbeSettings, build: &Build) -> Result<Self> {
        let (id, revision) = (&build.component_id, settings.revision);
        tracing::info!(
            "{BUILT}: {id} of {}, {revision:?}",
            build.instance_id.as_str()
        );
        Ok(Self)
    }

    async fn run(&self, _: &Outputs) -> Result<()> {
        std::future::pending().await
    }
}

/// The first `builds` builds of a component: the scope of each, and its line in the log
/// of the component.
async fn observed(core: &DrasiLib, scopes: &Scopes, name: &str, builds: usize) -> Vec<Observation> {
    let id = core.component(name).await.expect("the component").id;
    let log = core.logs(LogSelector::Component(name.into())).await;
    let lines = log
        .expect("its log")
        .filter(|line| std::future::ready(line.message.contains(BUILT)))
        .take(builds)
        .collect::<Vec<_>>();
    let lines = tokio::time::timeout(Duration::from_secs(3), lines);
    for line in lines.await.expect("a line for each build") {
        let itself = format!("{BUILT}: {id} of actual-instance");
        assert!(line.message.contains(&itself), "{}", line.message);
        assert_eq!(line.instance_id, "actual-instance");
        assert_eq!(line.component_id, id);
    }
    let values = scopes.0.lock().expect("the scopes").clone();
    for value in &values {
        assert_eq!(value.instance, "actual-instance");
    }
    let of_it = values.into_iter();
    let of_it: Vec<_> = of_it
        .filter(|value| value.component == id.to_string())
        .collect();
    assert_eq!(of_it.len(), builds, "{of_it:?}");
    of_it
}

async fn settled(core: &DrasiLib) {
    let revision = core.configuration().expect("the configuration").revision;
    let settled = tokio::time::timeout(Duration::from_secs(30), core.settled(revision));
    let settled = settled
        .await
        .expect("in time")
        .expect("the end of the change");
    assert!(
        settled.needs_fixing.is_empty(),
        "{:?}",
        settled.needs_fixing
    );
}

#[tokio::test(flavor = "current_thread")]
async fn assembly_additions_and_replacement_use_the_owning_graph_policy() {
    let logging = ComponentLogRuntime::new(LogPolicy::new("info").unwrap()).unwrap();
    let scopes = Scopes::default();
    tracing_subscriber::registry()
        .with(logging.layer())
        .with(scopes.clone())
        .try_init()
        .unwrap();
    let recorder = recorded::RecordingMetrics::default();
    let metrics =
        MetricRegistrationContext::new(Arc::new(recorder.clone()), Default::default()).unwrap();
    let probe = || Entry::kind(<Probe as Component>::KIND);
    let core = DrasiLib::builder()
        .with_component::<Probe>()
        .with_id("actual-instance")
        .with_component_logging(logging.clone())
        .with_telemetry(
            TelemetryOptions::new(TelemetryProfile::Basic).with_metric_context(metrics.clone()),
        )
        .with_source("first", probe())
        .build()
        .await
        .unwrap();
    assert_eq!(
        drasi_lib::test_support::telemetry(&core).policy().profile(),
        TelemetryProfile::Basic
    );
    core.start().await.unwrap();
    settled(&core).await;
    observed(&core, &scopes, "first", 1).await;
    core.add_source("second", probe()).await.unwrap();
    settled(&core).await;
    observed(&core, &scopes, "second", 1).await;
    // The metrics of each component have the scope of the graph that owns it.
    let mut measured = Vec::new();
    for labels in recorder.labels("drasi.component.info") {
        assert_eq!(labels["instance_id"], "actual-instance");
        assert_eq!(labels["graph_id"], "__drasi_lib_runtime__");
        measured.push(labels["component_name"].clone());
    }
    measured.sort();
    assert_eq!(measured, ["first", "second"]);
    let registrations_before_replacement = metrics.registrations().counts().unwrap();
    core.update_component("first", |entry| entry.setting("revision", 1))
        .await
        .unwrap();
    settled(&core).await;
    let first = observed(&core, &scopes, "first", 2).await;
    assert!(first[1].generation > first[0].generation);
    // The new object of a component reuses its series.
    assert_eq!(
        metrics.registrations().counts().unwrap(),
        registrations_before_replacement
    );
    core.shutdown().await.result.unwrap();
    logging.shutdown(Duration::from_secs(2)).await.unwrap();
}
