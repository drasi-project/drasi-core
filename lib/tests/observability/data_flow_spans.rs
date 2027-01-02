// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The traces of the data of a graph: one trace leads from a push to each reaction, and a push that
//! is not sampled opens no span, wherever its records go.
//!
//! The source `orders` feeds the query `big-orders`, which feeds the reaction `email`. The reaction
//! `audit` reads `orders` too.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    fmt::{Debug, Write},
    mem::take,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    observability::{
        ExecutionContext, ExecutionScope, MetricRegistrationContext, RegistrationLimits,
        RootSampling, SamplingRatio, TelemetryError, TelemetryOptions, TelemetryProfile,
        TelemetrySettings, TraceContext, TraceContextAdapter, TraceContextGuard, TELEMETRY_TARGET,
    },
    status::Flow,
    DrasiLib,
};
use drasi_scripted_components::{Hook, Script, Scripts};
use tracing::{
    field::{Field, Visit},
    span::{Attributes, Id, Record as Values},
    subscriber::{set_default, DefaultGuard},
    Event, Span, Subscriber,
};
use tracing_subscriber::{layer::Context, prelude::*, Layer};

use crate::support::{
    declared_id,
    metrics::RecordingMetrics,
    scripted_instance::{builder, in_time, settle},
};

const SHOP: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id, o.total AS total' }
    bootstrap: none
    inputs: [orders]
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";

/// The spans of an order of 150.
pub const A_BIG_ORDER: &str = "\
source.publish orders change_count=1 outcome=success port=out
  query.process big-orders change_count=1 late=false outcome=success output_count=1 port=orders started_by=record
    reaction.handle email change_count=1 late=false outcome=success output_count=0 port=in started_by=record
  reaction.handle audit change_count=1 late=false outcome=success output_count=0 port=in started_by=record
";

/// The spans of an order of 50.
pub const A_SMALL_ORDER: &str = "\
source.publish orders change_count=1 outcome=success port=out
  query.process big-orders change_count=1 late=false outcome=success output_count=0 port=orders started_by=record
  reaction.handle audit change_count=1 late=false outcome=success output_count=0 port=in started_by=record
";

/// The spans of the data, and what the author of [`Letter`] writes.
const SHOWN: [&str; 9] = [
    "source.publish",
    "query.process",
    "continuous_model.process",
    "reaction.handle",
    "component.load",
    "component.commit",
    "query.evaluate",
    "letter",
    "line",
];
pub const IDENTITY: [&str; 5] =
    ["instance_id", "graph_id", "component_id", "component_kind", "role"];

/// What an author writes down in the code of this test.
const OF_AN_AUTHOR: &str = "shop";

/// A span as a viewer of traces shows it. An event is one that has ended at once.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub name: String,
    pub trace: u128,
    pub id: u64,
    pub parent: Option<u64>,
    pub values: BTreeMap<String, String>,
    pub has_ended: bool,
}

/// The spans of the data and those of an author, each under its parent. The children of one parent
/// are in the order of their names, because the readers of `orders` work at the same time.
pub fn tree(spans: &[Shown], core: &DrasiLib) -> String {
    let named = |name| {
        (
            declared_id(core, name).expect("a component").to_string(),
            name,
        )
    };
    let tree = Tree {
        spans,
        components: ["orders", "big-orders", "email", "audit"].map(named).into(),
    };
    let is_a_root = |it: &&Shown| {
        it.parent
            .is_none_or(|parent| spans.iter().all(|it| it.id != parent))
    };
    let roots = spans.iter().filter(is_a_root);
    roots.map(|root| tree.with_its_children(root, 0)).collect()
}

struct Tree<'a> {
    spans: &'a [Shown],
    components: HashMap<String, &'a str>,
}

impl Tree<'_> {
    fn with_its_children(&self, span: &Shown, depth: usize) -> String {
        let children = self.spans.iter().filter(|it| it.parent == Some(span.id));
        let children = children.inspect(|it| assert_eq!(it.trace, span.trace, "{it:?}"));
        let mut children: Vec<_> = children
            .map(|it| self.with_its_children(it, depth + 1))
            .collect();
        children.sort();
        format!(
            "{:1$}{2}\n{3}",
            "",
            depth * 2,
            self.line(span),
            children.concat()
        )
    }

    fn line(&self, span: &Shown) -> String {
        let mut line = span.name.clone();
        if let Some(component) = span.values.get("component_id") {
            line += &format!(" {}", self.components[component]);
        }
        for (name, value) in &span.values {
            if !IDENTITY.contains(&name.as_str()) {
                write!(line, " {name}={value}").expect("it is text");
            }
        }
        if !span.has_ended {
            line += " (open)";
        }
        line
    }
}

/// Writes down each span. It is the adapter of the host too: each span has the next number as its
/// id, and the parent that the graph says.
#[derive(Clone, Debug, Default)]
struct Traces {
    written: Arc<Mutex<Written>>,
    /// The sampler of the host takes no span.
    takes_none: bool,
}

#[derive(Debug, Default)]
struct Written {
    /// The id of a span is its place here and one more.
    spans: Vec<Shown>,
    /// By the id that `tracing` has for it until it ends.
    open: HashMap<Id, u64>,
    /// What the log said.
    lines: Vec<String>,
}

impl Written {
    fn open(&mut self, id: &Id) -> Option<&mut Shown> {
        let number = *self.open.get(id)?;
        self.spans.get_mut(number as usize - 1)
    }
}

impl Traces {
    fn written(&self) -> MutexGuard<'_, Written> {
        self.written.lock().expect("no panic")
    }

    /// All but those of the hooks and of the requests of the program.
    fn of_the_data(&self) -> Vec<Shown> {
        let written = self.written();
        let is_shown = |it: &&Shown| SHOWN.contains(&it.name.as_str());
        written.spans.iter().filter(is_shown).cloned().collect()
    }

    fn count(&self, name: &str) -> usize {
        let spans = self.of_the_data();
        spans.iter().filter(|span| span.name == name).count()
    }

    /// In the trace of this parent, or as the root of a new one.
    fn writes(&self, name: &str, values: BTreeMap<String, String>, parent: Option<Id>) -> u64 {
        let mut written = self.written();
        let parent = parent.and_then(|id| written.open(&id).cloned());
        let id = written.spans.len() as u64 + 1;
        written.spans.push(Shown {
            name: name.to_owned(),
            trace: parent.as_ref().map_or(id.into(), |parent| parent.trace),
            id,
            parent: parent.map(|parent| parent.id),
            values,
            has_ended: false,
        });
        id
    }
}

fn is_written(target: &str) -> bool {
    [TELEMETRY_TARGET, OF_AN_AUTHOR].contains(&target)
}

impl<S: Subscriber> Layer<S> for Traces {
    fn on_new_span(&self, span: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        if is_written(span.metadata().target()) {
            let mut values = Texts::default();
            span.record(&mut values);
            let around = span.is_contextual().then(|| context.current_span());
            let around = around.and_then(|span| span.id().cloned());
            let parent = span.parent().cloned().or(around);
            let number = self.writes(span.metadata().name(), values.0, parent);
            self.written().open.insert(id.clone(), number);
        }
    }

    fn on_record(&self, id: &Id, span: &Values<'_>, _: Context<'_, S>) {
        let mut values = Texts::default();
        span.record(&mut values);
        if let Some(span) = self.written().open(id) {
            span.values.extend(values.0);
        }
    }

    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let mut values = Texts::default();
        event.record(&mut values);
        if event.metadata().target() == OF_AN_AUTHOR {
            let number = self.writes("line", values.0, context.current_span().id().cloned());
            self.written().spans[number as usize - 1].has_ended = true;
        } else if let Some(line) = values.0.remove("message") {
            self.written().lines.push(line);
        }
    }

    fn on_close(&self, id: Id, _: Context<'_, S>) {
        let mut written = self.written();
        if let Some(span) = written.open(&id) {
            span.has_ended = true;
        }
        written.open.remove(&id);
    }
}

#[derive(Default)]
struct Texts(BTreeMap<String, String>);

impl Visit for Texts {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.record_str(field, &format!("{value:?}"));
    }

    /// OpenTelemetry makes a text of a number without a sign, so the span of an order has none.
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.record_str(field, &format!("{value} without a sign"));
    }
}

thread_local! {
    static ENTERED: RefCell<ExecutionContext> = RefCell::default();
}

struct Before(ExecutionContext);

impl TraceContextGuard for Before {}

impl Drop for Before {
    fn drop(&mut self) {
        ENTERED.set(take(&mut self.0));
    }
}

impl TraceContextAdapter for Traces {
    fn enter(&self, context: &ExecutionContext) -> Box<dyn TraceContextGuard> {
        Box::new(Before(ENTERED.replace(context.clone())))
    }

    fn current_context(&self) -> ExecutionContext {
        ENTERED.with_borrow(Clone::clone)
    }

    fn span_context(&self, span: &Span) -> ExecutionContext {
        let id = span.id();
        let mut written = self.written();
        let Some(span) = id.and_then(|id| written.open(&id)) else {
            return ExecutionContext::default();
        };
        let (trace, id) = (span.trace.to_be_bytes(), span.id.to_be_bytes());
        let trace = TraceContext::new(trace, id, u8::from(!self.takes_none), None);
        ExecutionContext::new(trace.expect("numbers from 1 on"))
    }

    fn set_parent(&self, span: &Span, parent: &ExecutionContext) -> Result<(), TelemetryError> {
        let id = span.id();
        let mut written = self.written();
        let span = id.and_then(|id| written.open(&id));
        if let (Some(span), Some(parent)) = (span, parent.trace()) {
            span.trace = u128::from_be_bytes(parent.trace_id());
            span.parent = Some(u64::from_be_bytes(parent.span_id()));
        }
        Ok(())
    }

    fn add_link(&self, _: &Span, _: &TraceContext) -> Result<(), TelemetryError> {
        panic!("a span of the data has one parent, and no link");
    }

    fn prepare_operation(
        &self,
        span: &Span,
        parent: &ExecutionContext,
        _: &[TraceContext],
        _: RootSampling,
    ) -> Result<(), TelemetryError> {
        self.set_parent(span, parent)
    }
}

/// The adapter of a host that has only what an adapter must have, and so cannot sample.
#[derive(Debug)]
struct WithoutSampling(Traces);

impl TraceContextAdapter for WithoutSampling {
    fn enter(&self, context: &ExecutionContext) -> Box<dyn TraceContextGuard> {
        self.0.enter(context)
    }

    fn current_context(&self) -> ExecutionContext {
        self.0.current_context()
    }

    fn span_context(&self, span: &Span) -> ExecutionContext {
        self.0.span_context(span)
    }

    fn set_parent(&self, span: &Span, parent: &ExecutionContext) -> Result<(), TelemetryError> {
        self.0.set_parent(span, parent)
    }

    fn add_link(&self, span: &Span, context: &TraceContext) -> Result<(), TelemetryError> {
        self.0.add_link(span, context)
    }
}

/// What a source does in the trace of a request from the web. `sampled` is the end of its header.
fn of_a_request(run: &ExecutionScope, sampled: &str) -> ExecutionScope {
    let parent = format!("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-{sampled}");
    run.with_w3c_headers(Some(parent.as_bytes()), None)
}

fn order(id: &str, total: i64) -> Change {
    Change::insert(Node::new("Order", id).set("id", id).set("total", total))
}

fn traces_at(profile: TelemetryProfile) -> TelemetrySettings {
    TelemetrySettings::new(profile).with_metrics(false)
}

/// A graph that runs, with the scripts of its components and all its spans. Its tasks run on the
/// thread of the test, which writes the spans down.
struct Shop {
    core: DrasiLib,
    scripts: Scripts,
    traces: Traces,
    _written: DefaultGuard,
}

impl Shop {
    async fn of(definition: &str, settings: TelemetrySettings) -> anyhow::Result<Self> {
        Self::starts(Scripts::new(), definition, settings).await
    }

    async fn starts(
        scripts: Scripts,
        definition: &str,
        settings: TelemetrySettings,
    ) -> anyhow::Result<Self> {
        let traces = Traces::default();
        let telemetry = TelemetryOptions::new(settings);
        let telemetry = telemetry.with_context_adapter(Arc::new(traces.clone()));
        Self::with(scripts, definition, traces, telemetry).await
    }

    async fn with(
        scripts: Scripts,
        definition: &str,
        traces: Traces,
        telemetry: TelemetryOptions,
    ) -> anyhow::Result<Self> {
        let written = set_default(tracing_subscriber::registry().with(traces.clone()));
        let sent = traces.clone();
        let core = builder(&scripts, definition)
            .with_component_fn::<Letter>(move |_, _| Ok(Letter(sent.clone())))
            .with_telemetry(telemetry);
        let core = core.build().await?;
        core.start().await?;
        settle(&core).await?;
        Ok(Self {
            core,
            scripts,
            traces,
            _written: written,
        })
    }

    fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    /// `orders` sends this order, and the graph does all that follows.
    async fn sends(&self, order: Change) -> anyhow::Result<()> {
        let pushed = self.script("orders").push("out", order).await;
        pushed.map_err(anyhow::Error::msg)?;
        self.idle().await
    }

    async fn idle(&self) -> anyhow::Result<()> {
        in_time("the work", self.core.idle()).await?;
        Ok(())
    }

    fn tree(&self) -> String {
        tree(&self.traces.of_the_data(), &self.core)
    }

    async fn ends(self) -> anyhow::Result<()> {
        in_time("the shutdown", self.core.shutdown()).await.result?;
        Ok(())
    }
}

/// `orders` sends an order of 150 in its `run`, and then one of 50. Returns the graph after that.
pub async fn sends_a_big_and_a_small_order(
    telemetry: TelemetryOptions,
) -> anyhow::Result<DrasiLib> {
    let scripts = Scripts::new();
    let core = builder(&scripts, SHOP).with_telemetry(telemetry);
    let core = core.build().await?;
    core.start().await?;
    settle(&core).await?;
    let orders = scripts.script("orders");
    let audit = scripts.script("audit");
    for (number, total) in [(1, 150), (2, 50)] {
        orders.push_in_run("out", order(&number.to_string(), total));
        let waited = audit.wait_records(number).await;
        waited.map_err(anyhow::Error::msg)?;
        in_time("the work", core.idle()).await?;
    }
    Ok(core)
}

// ---- The tree

#[tokio::test]
async fn one_trace_leads_from_a_push_to_each_reaction() -> anyhow::Result<()> {
    for metrics in [None, Some(RecordingMetrics::default())] {
        let traces = Traces::default();
        let _written = set_default(tracing_subscriber::registry().with(traces.clone()));
        let settings =
            TelemetrySettings::new(TelemetryProfile::Basic).with_metrics(metrics.is_some());
        let mut telemetry =
            TelemetryOptions::new(settings).with_context_adapter(Arc::new(traces.clone()));
        if let Some(metrics) = &metrics {
            let limits = RegistrationLimits::default();
            let recorder = Arc::new(metrics.clone());
            let context = MetricRegistrationContext::new(recorder, limits)?;
            telemetry = telemetry.with_metric_context(context);
        }
        let core = sends_a_big_and_a_small_order(telemetry).await?;
        let spans = traces.of_the_data();
        let expected = format!("{A_BIG_ORDER}{A_SMALL_ORDER}");
        assert_eq!(tree(&spans, &core), expected);
        let step = spans.iter().find(|span| span.name == "query.process");
        let step = &step.expect("a step of the query").values;
        let big_orders = declared_id(&core, "big-orders")?;
        assert_eq!(step["component_id"], big_orders.to_string());
        assert_eq!(step["component_kind"], "drasi.continuous-model/query");
        assert_eq!(step["role"], "continuousModel");
        assert!(step.contains_key("instance_id") && step.contains_key("graph_id"));
        if let Some(metrics) = &metrics {
            let inputs = "drasi.component.inputs_processed";
            let of_it = [("component_id", big_orders.as_str())];
            assert_eq!(metrics.count(inputs, &of_it), 2);
        }
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// The source of a shop on the web pushes each order in the trace of the request that brought it.
#[tokio::test]
async fn a_push_takes_the_context_of_its_request() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP, traces_at(TelemetryProfile::Basic)).await?;
    let adapter: Arc<dyn TraceContextAdapter> = Arc::new(shop.traces.clone());
    for (number, adapter) in [(1, None), (2, Some(adapter))] {
        let run = ExecutionScope::capture().with_adapter(adapter);
        for sampled in ["01", "00"] {
            let orders = shop.script("orders");
            let push = orders.push("out", order("1", 50));
            let pushed = of_a_request(&run, sampled).scope(push).await;
            pushed.map_err(anyhow::Error::msg)?;
            shop.idle().await?;
            // The second one is not sampled, so nothing that comes from it is.
            let spans = shop.traces.of_the_data();
            assert_eq!(spans.len(), 3 * number, "{spans:?}");
            let push = &spans[3 * number - 3];
            assert_eq!(push.name, "source.publish");
            assert_eq!(push.parent, Some(0x00f067aa0ba902b7));
            let trace = 0x4bf92f3577b34da6a3ce929d0e0e4736;
            assert!(spans.iter().all(|span| span.trace == trace), "{spans:?}");
        }
    }
    shop.ends().await
}

/// `audit` begins with the orders that `orders` had before, and its first step asks for a notice.
#[tokio::test(start_paused = true)]
async fn a_notice_and_a_load_begin_a_new_trace() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let three = ["1", "2", "3"].map(|id| order(id, 50));
    scripts.script("orders").present_state(three);
    let audit = "audit: { kind: test.reaction/scripted,";
    let definition = SHOP.replace(
        &format!("{audit} bootstrap: none,"),
        &format!("{audit} config: {{ notices: [soon] }},"),
    );
    let shop = Shop::starts(scripts, &definition, traces_at(TelemetryProfile::Basic)).await?;
    shop.idle().await?;
    let audit = shop.script("audit");
    audit.notify("soon", "1", Duration::from_secs(20));
    shop.sends(order("4", 50)).await?;
    sleep(Duration::from_secs(30)).await;
    audit.wait_records(2).await.map_err(anyhow::Error::msg)?;
    shop.idle().await?;
    let load = "component.load audit change_count=3 outcome=success\n";
    let notice = "reaction.handle audit change_count=1 late=false outcome=success output_count=0 port=soon started_by=notice\n";
    assert_eq!(shop.tree(), format!("{load}{A_SMALL_ORDER}{notice}"));
    shop.ends().await
}

#[tokio::test]
async fn a_refused_push_ends_its_span_with_the_reason() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP, traces_at(TelemetryProfile::Basic)).await?;
    shop.core.set_flow("orders", Flow::Off).await?;
    settle(&shop.core).await?;
    let push = shop.script("orders").push("out", order("1", 150)).await;
    push.expect_err("the switch is off");
    let refused =
        "source.publish orders change_count=1 outcome=error port=out reason=switched_off\n";
    assert_eq!(shop.tree(), refused);
    shop.ends().await
}

/// Each order of the query is stored once, with its row.
#[tokio::test]
async fn the_debug_profile_adds_the_commit_and_the_evaluation() -> anyhow::Result<()> {
    for (profile, added) in [
        (TelemetryProfile::Basic, ""),
        (
            TelemetryProfile::Debug,
            "    component.commit big-orders outcome=success
    query.evaluate big-orders outcome=success row_count=1
",
        ),
    ] {
        let shop = Shop::of(SHOP, traces_at(profile)).await?;
        shop.sends(order("1", 150)).await?;
        let email = "    reaction.handle email";
        let expected = A_BIG_ORDER.replace(email, &format!("{added}{email}"));
        assert_eq!(shop.tree(), expected);
        shop.ends().await?;
    }
    Ok(())
}

/// The first letter cannot be sent. `big-orders` is a continuous model of another kind here.
#[tokio::test]
async fn a_failed_step_and_its_retry_are_two_spans_of_one_trace() -> anyhow::Result<()> {
    let definition = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders], autoStart: false }
";
    let shop = Shop::of(definition, traces_at(TelemetryProfile::Basic)).await?;
    let email = shop.script("email");
    email.fail_next(Hook::Step, Error::retryable("no mail server"));
    shop.sends(order("1", 150)).await?;
    email.wait_records(1).await.map_err(anyhow::Error::msg)?;
    shop.idle().await?;
    let expected = "\
source.publish orders change_count=1 outcome=success port=out
  continuous_model.process big-orders change_count=1 late=false outcome=success output_count=1 port=in started_by=record
    reaction.handle email change_count=1 late=false outcome=error output_count=0 port=in started_by=record
    reaction.handle email change_count=1 late=false outcome=success output_count=0 port=in started_by=record
";
    assert_eq!(shop.tree(), expected);
    shop.ends().await
}

// ---- The code of an author

/// Sends each order to an outside system. It has the traces of the host to open a span with it.
struct Letter(Traces);

#[derive(Settings)]
struct NoSettings {}

#[component("example/letter")]
impl Reaction for Letter {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("only the test has the traces"))
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        let span = tracing::info_span!(target: OF_AN_AUTHOR, "letter");
        let sends = async {
            let context = ExecutionScope::capture();
            let trace = context.context().trace();
            let trace = trace.ok_or_else(|| Error::permanent("no trace to send"))?;
            let sender = u64::from_be_bytes(trace.span_id());
            let sender = self.0.written().spans[sender as usize - 1].name.clone();
            tracing::info!(target: OF_AN_AUTHOR, %sender);
            Ok(())
        };
        tracing::Instrument::instrument(sends, span).await
    }
}

/// So the log of `email`, its own spans and what it sends to the outside are in the trace of the
/// order.
#[tokio::test]
async fn what_an_author_opens_in_a_step_belongs_to_it() -> anyhow::Result<()> {
    let email = "email: { kind: test.reaction/scripted,";
    let definition = SHOP.replace(email, "email: { kind: example.reaction/letter,");
    let shop = Shop::of(&definition, traces_at(TelemetryProfile::Basic)).await?;
    shop.sends(order("1", 150)).await?;
    let email = "reaction.handle email change_count=1 late=false outcome=success output_count=0 port=in started_by=record\n";
    let letter = format!("{email}      letter\n        line sender=reaction.handle\n");
    let expected = A_BIG_ORDER.replace(email, &letter);
    assert_eq!(shop.tree(), expected);
    shop.ends().await
}

// ---- What is sampled

#[tokio::test]
async fn a_push_that_is_not_sampled_opens_no_span() -> anyhow::Result<()> {
    let settings = traces_at(TelemetryProfile::Debug).with_sampling(RootSampling::Never);
    let shop = Shop::of(SHOP, settings).await?;
    for number in 0..100 {
        shop.sends(order(&number.to_string(), 150)).await?;
    }
    for reaction in ["email", "audit"] {
        assert_eq!(shop.script(reaction).records().len(), 100);
    }
    assert_eq!(shop.tree(), "");
    shop.ends().await
}

/// Without an adapter of the host, and with one that cannot do a ratio, DrasiLib draws: each push
/// has all its spans or none.
#[tokio::test]
async fn a_ratio_samples_whole_traces() -> anyhow::Result<()> {
    for has_adapter in [false, true] {
        let traces = Traces::default();
        let ratio = RootSampling::Ratio(SamplingRatio::new(0.5)?);
        let settings = traces_at(TelemetryProfile::Basic).with_sampling(ratio);
        let mut telemetry = TelemetryOptions::new(settings);
        if has_adapter {
            telemetry = telemetry.with_context_adapter(Arc::new(WithoutSampling(traces.clone())));
        }
        let shop = Shop::with(Scripts::new(), SHOP, traces, telemetry).await?;
        let mut sampled = 0;
        for number in 0..200 {
            let before = shop.traces.count("source.publish");
            shop.sends(order(&number.to_string(), 150)).await?;
            sampled += shop.traces.count("source.publish") - before;
            assert_eq!(shop.traces.count("query.process"), sampled);
            assert_eq!(shop.traces.count("reaction.handle"), 2 * sampled);
        }
        assert!((50..=150).contains(&sampled), "{sampled}");
        if has_adapter {
            assert_eq!(shop.tree(), A_BIG_ORDER.repeat(sampled));
        }
        shop.ends().await?;
    }
    Ok(())
}

/// The adapter shows each push to the sampler of the host, which has the last word.
#[tokio::test]
async fn a_push_that_the_host_does_not_sample_ends_the_trace() -> anyhow::Result<()> {
    let traces = Traces {
        takes_none: true,
        ..Traces::default()
    };
    let telemetry = TelemetryOptions::new(traces_at(TelemetryProfile::Debug));
    let telemetry = telemetry.with_context_adapter(Arc::new(traces.clone()));
    let shop = Shop::with(Scripts::new(), SHOP, traces, telemetry).await?;
    shop.sends(order("1", 150)).await?;
    assert_eq!(shop.script("email").records().len(), 1);
    assert_eq!(
        shop.tree(),
        "source.publish orders change_count=1 port=out\n"
    );
    shop.ends().await
}

/// Directives that name one span say nothing of the others, so the subscriber of the host decides.
#[tokio::test]
async fn the_trace_directives_can_leave_the_spans_out() -> anyhow::Result<()> {
    for (directives, pushes) in
        [("off", 0), ("drasi=warn", 0), ("info", 1), ("[source.publish]=info", 1)]
    {
        let telemetry = TelemetryOptions::new(traces_at(TelemetryProfile::Basic));
        let telemetry = telemetry.with_trace_directives(directives);
        let shop = Shop::with(Scripts::new(), SHOP, Traces::default(), telemetry).await?;
        shop.sends(order("1", 50)).await?;
        let count = shop.traces.count("source.publish");
        assert_eq!(count, pushes, "{directives}");
        shop.ends().await?;
    }
    Ok(())
}

/// The adapter has no sampling of its own, and the settings ask for no trace. So none begins here,
/// and a request from outside that is sampled is followed: its push and each step are one tree.
#[tokio::test]
async fn an_adapter_that_cannot_sample_follows_a_request() -> anyhow::Result<()> {
    let traces = Traces::default();
    let settings = traces_at(TelemetryProfile::Basic).with_sampling(RootSampling::Never);
    let telemetry = TelemetryOptions::new(settings);
    let telemetry = telemetry.with_context_adapter(Arc::new(WithoutSampling(traces.clone())));
    let shop = Shop::with(Scripts::new(), SHOP, traces, telemetry).await?;
    shop.sends(order("1", 150)).await?;
    assert_eq!(shop.script("email").records().len(), 1);
    assert_eq!(shop.traces.written().spans.len(), 0);
    let request = of_a_request(&ExecutionScope::capture(), "01");
    let orders = shop.script("orders");
    let push = request.scope(orders.push("out", order("2", 50)));
    push.await.map_err(anyhow::Error::msg)?;
    shop.idle().await?;
    assert_eq!(shop.tree(), A_SMALL_ORDER);
    assert_eq!(
        shop.traces.of_the_data()[0].parent,
        Some(0x00f067aa0ba902b7)
    );
    shop.ends().await
}

/// The same adapter, and the settings ask for one trace in a hundred. The first span shows that the
/// adapter cannot do it, and the log says it once.
#[tokio::test]
async fn a_ratio_that_the_adapter_cannot_do_is_drawn_here() -> anyhow::Result<()> {
    let traces = Traces::default();
    let ratio = RootSampling::Ratio(SamplingRatio::new(0.01)?);
    let settings = traces_at(TelemetryProfile::Basic).with_sampling(ratio);
    let telemetry = TelemetryOptions::new(settings);
    let telemetry = telemetry.with_context_adapter(Arc::new(WithoutSampling(traces.clone())));
    let shop = Shop::with(Scripts::new(), SHOP, traces, telemetry).await?;
    for number in 0..300 {
        shop.sends(order(&number.to_string(), 50)).await?;
    }
    assert_eq!(shop.script("audit").records().len(), 300);
    let pushes = shop.traces.count("source.publish");
    assert!(pushes < 30, "{pushes}");
    let lines = shop.traces.written().lines.clone();
    let said = lines
        .iter()
        .filter(|line| line.contains("DrasiLib itself draws"));
    assert_eq!(said.count(), 1, "{lines:?}");
    shop.ends().await
}
