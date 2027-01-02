// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host declares about a logged graph, at each door (M1, L5 and T4 of
//! `lib/spec/rules/computation-graph.md`). The rules that the whole configuration decides are
//! in `definition/compatibility/tests.rs`.
//!
//! The running example is `orders` -> `big-orders` -> `email`, with the store `disk`.

use std::{
    future::{Future, IntoFuture},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use drasi_contracts::contract::{
    component, Build, Change, ContinuousModel, Node, Outputs, Ports, Record, Source, Step,
};
use drasi_contracts::contract::{Error, Result as ComponentResult};
use drasi_scripted_components::{Hook, ScriptedStateStore, Scripts, WAIT};

use super::open_change::kept::Kept;
use crate::application::{on_change, supplied::SuppliedObject, RowChange};
use crate::builder::Beside;
use crate::definition::{
    DefinitionIssue, GraphDefinition, GraphDefinitionExt, GraphEntry, ObjectEntry, RoleSection,
};
use crate::management::request::Action;
use crate::management::{ChangeRequest, Preview, SeedOutcome};
use crate::status::ChangeEnd;
use crate::test_fixtures::scripted::{self, NoSettings, Supplied};
use crate::{Bootstrap, DrasiError, DrasiLib, DrasiLibBuilder, Entry, Graph};

const LOGGED: &str = "{ kind: logged, stateStore: disk, stepsBehind: 5 }";
const MEMORY: &str = "{ kind: memory }";
const DISK: &str = "disk: { kind: drasi.state-store/application }";
const HOUR: Duration = Duration::from_secs(3600);

/// The running example with this `graph` and these state stores.
fn text(graph: Option<&str>, stores: &str) -> String {
    let graph = graph.map(|graph| format!("graph: {graph}\n"));
    format!(
        "version: 1
{}stateStores: {{ {stores} }}
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  big-orders: {{ kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }}
reactions:
  email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }}
",
        graph.unwrap_or_default()
    )
}

fn yaml(text: &str) -> GraphDefinition {
    GraphDefinition::from_yaml(text).unwrap()
}

async fn in_time<T>(what: &str, work: impl Future<Output = T>) -> T {
    // The calls of a whole instance are large.
    let done = tokio::time::timeout(WAIT, Box::pin(work)).await;
    done.unwrap_or_else(|_| panic!("{what} did not end"))
}

/// What outlives a program: its configuration, its log and its scripts.
struct Stores {
    scripts: Scripts,
    configuration: Kept,
    disk: Arc<ScriptedStateStore>,
}

impl Stores {
    fn new() -> Self {
        let scripts = Scripts::new();
        let disk = ScriptedStateStore::new(&scripts.script("disk"));
        Self {
            scripts,
            configuration: Kept::new(),
            disk: Arc::new(disk),
        }
    }

    /// A builder on these stores that may build a logged graph.
    fn builder(&self) -> DrasiLibBuilder {
        let mut builder = scripted::builder(&self.scripts)
            .with_configuration_store(Arc::new(self.configuration.clone()))
            .with_state_store("disk", self.disk.clone());
        builder.runs_a_logged_graph = true;
        builder
    }

    async fn built(&self, text: &str) -> DrasiLib {
        built(self.builder().with_definition_yaml(text)).await
    }

    async fn started(&self, text: &str) -> DrasiLib {
        let core = self.built(text).await;
        in_time("the start", core.start()).await.unwrap();
        core
    }

    /// The faults for which the builder is refused. The store keeps what it had.
    async fn refused(&self, builder: DrasiLibBuilder) -> Vec<DefinitionIssue> {
        let before = self.configuration.stored().load().unwrap();
        let refused = in_time("the build", builder.build()).await;
        let error = refused.err().expect("the build is refused");
        assert_eq!(self.configuration.stored().load().unwrap(), before);
        faults(&error)
    }
}

async fn built(builder: DrasiLibBuilder) -> DrasiLib {
    in_time("the build", builder.build()).await.unwrap()
}

async fn shut_down(core: DrasiLib) {
    let ended = in_time("the shutdown", core.shutdown()).await;
    ended.result.unwrap();
}

/// The faults of a refused request or build.
fn faults(error: &DrasiError) -> Vec<DefinitionIssue> {
    let cause = match error {
        DrasiError::Refused(cause) => Some(cause),
        other => std::error::Error::source(other).and_then(|source| source.downcast_ref()),
    };
    let cause = cause.unwrap_or_else(|| panic!("not a refused definition: {error:#}"));
    cause.issues.clone()
}

fn places(faults: &[DefinitionIssue]) -> Vec<&str> {
    faults.iter().map(|it| it.location.as_str()).collect()
}

/// The one fault, at `place`, for which each door refuses the whole definition `text`: as a
/// request, as an all-or-nothing change, as a preview and when it is validated.
async fn one_fault(core: &DrasiLib, text: &str, place: &str) -> String {
    let definition = yaml(text);
    let before = core.configuration().unwrap();
    let apply = || core.apply(definition.clone());
    let best_effort = in_time("the request", apply().into_future()).await;
    let all_or_nothing = in_time("the request", apply().all_or_nothing(HOUR).into_future()).await;
    let preview = in_time(
        "the preview",
        core.preview(definition.clone()).into_future(),
    )
    .await;
    let validation = in_time("the validation", core.validate(&definition)).await;
    let mut answers = [
        faults(&best_effort.expect_err(text)),
        faults(&all_or_nothing.expect_err(text)),
        faults(&preview.expect_err(text)),
        validation.unwrap().faults,
    ];
    for answer in &answers {
        assert_eq!(places(answer), [place], "{text}{answer:?}");
        assert_eq!(answer, &answers[0]);
    }
    assert_eq!(core.configuration().unwrap(), before);
    answers[0].remove(0).message
}

// ---------------------------------------------------------------------
// L5: an object and a function of the program.
// ---------------------------------------------------------------------

/// A source whose object the program builds.
struct Feed;

#[component("test/feed")]
impl Source for Feed {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> ComponentResult<()> {
        ports.output("out");
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> ComponentResult<Self> {
        Err(Error::permanent("only the program builds it"))
    }

    async fn run(&self, _: &Outputs) -> ComponentResult<()> {
        std::future::pending().await
    }
}

/// A continuous model that only the program builds, and that passes on what it gets.
struct Passes;

#[component("test/passes")]
impl ContinuousModel for Passes {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> ComponentResult<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> ComponentResult<Self> {
        Err(Error::permanent("only the program builds it"))
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> ComponentResult<()> {
        Ok(step.push("out", record.changes().to_vec())?)
    }
}

#[track_caller]
fn no_object(faults: &[DefinitionIssue], expected: &[&str]) {
    assert_eq!(places(faults), expected, "{faults:?}");
    for DefinitionIssue { message, .. } in faults {
        for why_and_what in ["after a crash", "`on_change`", "`with_component_fn`", "kind"] {
            assert!(message.contains(why_and_what), "{message}");
        }
    }
}

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

#[tokio::test]
async fn l5_a_logged_graph_refuses_an_object() {
    let stores = Stores::new();
    let of_the_program = || {
        let only_disk = format!("version: 1\ngraph: {LOGGED}\nstateStores: {{ {DISK} }}\n");
        let builder = stores.builder().with_definition_yaml(only_disk);
        builder
            .with_source("orders", Entry::object(Feed))
            .with_continuous_model("big-orders", Entry::object(Passes).input("orders"))
            .with_reaction("email", Supplied::entry().0.input("big-orders"))
    };
    let each = ["sources.orders", "continuousModels.big-orders", "reactions.email"];
    no_object(&stores.refused(of_the_program()).await, &each);

    let core = stores.started(&text(Some(LOGGED), DISK)).await;
    let before = core.configuration().unwrap();
    let adds = |entry: ObjectEntry| core.add_reaction("mail", entry);
    for way in ["best effort", "ending the persistence", "all-or-nothing"] {
        let (mail, dropped, hooks) = Supplied::entry();
        let request = match way {
            "best effort" => adds(mail),
            "ending the persistence" => adds(mail).ending_persistence(),
            _ => adds(mail).all_or_nothing(HOUR),
        };
        let refused = in_time(way, request.into_future()).await.expect_err(way);
        no_object(&faults(&refused), &["reactions.mail"]);
        assert_eq!((count(&dropped), count(&hooks)), (1, 0), "{way}");
    }
    let (entry, component, object) = Supplied::entry().0.into_parts();
    let action = Action::Add {
        section: RoleSection::Reactions,
        name: "mail".into(),
        entry: entry.into_component_entry(),
        beside: Some(Beside::Object(
            SuppliedObject::new(component, object).unwrap(),
        )),
    };
    let preview = ChangeRequest::<Preview>::new(&core, action).into_future();
    let refused = in_time("the preview", preview).await.unwrap_err();
    no_object(&faults(&refused), &["reactions.mail"]);
    assert_eq!(core.configuration().unwrap(), before);
    shut_down(core).await;

    // The builder's definition is not used then.
    no_object(&stores.refused(of_the_program()).await, &each);
    // One that names no `graph` gets advice that holds for the kept graph too.
    let email = Supplied::entry().0.input("big-orders");
    let faults = stores.refused(stores.builder().with_reaction("email", email));
    let faults = faults.await;
    assert_eq!(places(&faults), ["reactions.email"], "{faults:?}");
    let message = &faults[0].message;
    assert!(message.contains("a logged graph takes none"), "{message}");
}

#[derive(serde::Deserialize)]
struct Order {
    id: String,
}

/// DrasiLib calls them again in the next program, and the graph goes on with its data.
#[tokio::test]
async fn m1_a_function_works_in_a_logged_graph() {
    let stores = Stores::new();
    let builds = Arc::new(AtomicUsize::default());
    let mails = Arc::new(Mutex::new(Vec::new()));
    let text = format!(
        "version: 1
graph: {LOGGED}
stateStores: {{ {DISK} }}
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  big-orders: {{ kind: test.continuous-model/passes, bootstrap: none, inputs: [orders] }}
"
    );
    for (program, id) in [(1, "7"), (2, "8")] {
        let (counted, sent) = (builds.clone(), mails.clone());
        let email = on_change(move |change: RowChange<Order>| {
            let sent = sent.clone();
            async move {
                if let RowChange::Added(order) = change {
                    sent.lock().unwrap().push(order.id);
                }
                Ok(())
            }
        });
        let builder = stores
            .builder()
            .with_component_fn::<Passes>(move |_, _| {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(Passes)
            })
            .with_definition_yaml(&text)
            .with_reaction(
                "email",
                email.input("big-orders").bootstrap(Bootstrap::None),
            );
        let core = built(builder).await;
        in_time("the start", core.start()).await.unwrap();
        let orders = stores.scripts.script("orders");
        in_time("`run`", orders.wait_run()).await.unwrap();
        let order = Node::new("Order", id).set("id", id);
        let pushed = orders.push("out", Change::insert(order));
        in_time("the push", pushed).await.unwrap();
        in_time("the graph", core.idle()).await.unwrap();
        assert_eq!(count(&builds), program);
        assert_eq!(mails.lock().unwrap().len(), program);
        shut_down(core).await;
    }
    assert_eq!(*mails.lock().unwrap(), ["7", "8"]);
}

// ---------------------------------------------------------------------
// M1: one choice, which the instance keeps.
// ---------------------------------------------------------------------

#[tokio::test]
async fn m1_another_kind_for_a_running_graph_is_refused() {
    let both = format!("{DISK}, other: {{ kind: drasi.state-store/memory }}");
    for (kept, others) in [
        (
            Some(LOGGED),
            &[
                None,
                Some(MEMORY),
                Some("{ kind: logged, stateStore: other, stepsBehind: 5 }"),
                Some("{ kind: logged, stateStore: disk, stepsBehind: 6 }"),
                Some("{ kind: logged, stateStore: disk }"),
            ][..],
        ),
        (None, &[Some(LOGGED)]),
    ] {
        let stores = Stores::new();
        let core = stores.started(&text(kept, &both)).await;
        for other in others {
            let message = one_fault(&core, &text(*other, &both), "graph").await;
            let as_it_is = format!("`graph: {}`", kept.unwrap_or(MEMORY));
            assert!(message.contains(&as_it_is), "{other:?}: {message}");
        }
        // The same choice again is no change.
        let before = core.configuration().unwrap();
        let again = core.apply(yaml(&text(kept, &both))).into_future();
        in_time("the request", again).await.unwrap();
        assert_eq!(core.configuration().unwrap(), before);

        // No program of today makes a snapshot with another choice.
        in_time("the snapshot", core.save_snapshot("first"))
            .await
            .unwrap();
        let other = others[0].map(|other| yaml_serde::from_str::<GraphEntry>(other).unwrap());
        stores
            .configuration
            .edits_the_snapshot("first", |desired| desired.graph = other);
        let refused = in_time("the request", core.apply_snapshot("first").into_future()).await;
        assert_eq!(places(&faults(&refused.unwrap_err())), ["graph"]);
        assert_eq!(core.configuration().unwrap(), before);
        shut_down(core).await;
    }
}

#[tokio::test]
async fn m1_a_builder_with_another_kind_than_the_kept_one_is_refused() {
    let logged = Graph::logged("disk").steps_behind(5);
    for (kept, asked, in_code) in [(LOGGED, MEMORY, Graph::memory()), (MEMORY, LOGGED, logged)] {
        let stores = Stores::new();
        shut_down(stores.built(&text(Some(kept), DISK)).await).await;
        let in_yaml = stores
            .builder()
            .with_definition_yaml(text(Some(asked), DISK));
        let alone = stores.builder().with_graph(in_code);
        for builder in [in_yaml, alone] {
            let faults = stores.refused(builder).await;
            assert_eq!(places(&faults), ["graph.kind"], "{faults:?}");
            for kind in ["`kind: memory`", "`kind: logged`"] {
                assert!(faults[0].message.contains(kind), "{faults:?}");
            }
        }
        // The same kind, and a builder that names none.
        for graph in [Some(kept), None] {
            let core = stores.built(&text(graph, DISK)).await;
            assert_eq!(core.seed_outcome(), SeedOutcome::Stored { revision: 1 });
            shut_down(core).await;
        }
    }
}

/// An instance that was built without a definition has no choice yet: its first definition
/// makes it.
#[tokio::test]
async fn m1_the_first_definition_of_an_instance_chooses_the_graph() {
    let stores = Stores::new();
    let core = built(stores.builder()).await;
    in_time("the start", core.start()).await.unwrap();
    let first = core.apply(yaml(&text(Some(LOGGED), DISK))).into_future();
    let revision = in_time("the request", first).await.unwrap().revision;
    in_time("the change", core.settled(revision)).await.unwrap();
    assert!(core.configuration().unwrap().desired.topology.log.is_some());
    // A memory graph writes nothing there.
    assert!(stores.scripts.script("disk").writes() > 0);
    one_fault(&core, &text(None, DISK), "graph").await;
    shut_down(core).await;
}

/// A put-back of it would leave a memory graph, which the instance keeps. Each way that the
/// refusal names goes on after a component that cannot be built.
#[tokio::test]
async fn m1_the_first_definition_brings_no_logged_graph_all_or_nothing() {
    let logged = text(Some(LOGGED), DISK);
    let corrected = logged.replace("[orders]", "[orders], config: { setting: 2 }");
    let stores = Stores::new();
    let core = built(stores.builder()).await;
    in_time("the start", core.start()).await.unwrap();
    let first = core.apply(yaml(&logged)).all_or_nothing(HOUR).into_future();
    let refused = faults(&in_time("the request", first).await.unwrap_err());
    assert_eq!(places(&refused), ["graph.kind"], "{refused:?}");
    for way in ["`with_graph`", "best-effort"] {
        assert!(refused[0].message.contains(way), "{refused:?}");
    }
    assert_eq!(core.configuration().unwrap().revision, 0);
    shut_down(core).await;

    for at_the_build in [true, false] {
        let stores = Stores::new();
        let builder = match at_the_build {
            true => {
                let graph = Graph::logged("disk").steps_behind(5);
                stores.builder().with_graph(graph)
            }
            false => stores.builder(),
        };
        let core = built(builder).await;
        in_time("the start", core.start()).await.unwrap();
        let big_orders = stores.scripts.script("big-orders");
        big_orders.fail_next(Hook::Build, Error::permanent("no"));
        let first = core.apply(yaml(&logged));
        let first = match at_the_build {
            true => first.all_or_nothing(HOUR),
            false => first,
        };
        let accepted = in_time("the request", first.into_future()).await.unwrap();
        let settled = in_time("the change", core.settled(accepted.revision)).await;
        let ended = settled.unwrap().ended;
        let is_put_back = matches!(ended, ChangeEnd::PutBack { .. });
        assert_eq!(is_put_back, at_the_build, "{ended:?}");

        let next = core.apply(yaml(&corrected)).all_or_nothing(HOUR);
        let accepted = in_time("the request", next.into_future()).await.unwrap();
        let settled = in_time("the change", core.settled(accepted.revision)).await;
        assert_eq!(settled.unwrap().ended, ChangeEnd::Applied);
        assert_eq!(big_orders.count(Hook::Build), 2);
        shut_down(core).await;
    }
}

// ---------------------------------------------------------------------
// T4: the store of the log.
// ---------------------------------------------------------------------

#[tokio::test]
async fn t4_the_store_of_the_log_stays() {
    let stores = Stores::new();
    let core = stores.started(&text(Some(LOGGED), DISK)).await;
    let message = one_fault(&core, &text(Some(LOGGED), ""), "stateStores.disk").await;
    assert!(message.contains("the log of the graph"), "{message}");

    in_time("the snapshot", core.save_snapshot("first"))
        .await
        .unwrap();
    stores
        .configuration
        .edits_the_snapshot("first", |desired| desired.providers.clear());
    let refused = in_time("the request", core.apply_snapshot("first").into_future()).await;
    assert_eq!(places(&faults(&refused.unwrap_err())), ["stateStores.disk"]);

    // Another store may come and go.
    let other = format!("{DISK}, other: {{ kind: drasi.state-store/memory }}");
    for stores in [&*other, DISK] {
        let definition = yaml(&text(Some(LOGGED), stores));
        in_time("the request", core.apply(definition).into_future())
            .await
            .unwrap();
    }
    shut_down(core).await;
}
