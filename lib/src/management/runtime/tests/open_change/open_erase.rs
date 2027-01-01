// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A logged graph whose last program has left an erase open. The next program erases that, and
//! the log keeps everything else (P10, L4, LG2).

use drasi_contracts::contract::{Change, Data, Node};
use drasi_scripted_components::{Keep, ScriptedStateStore};

use super::*;

const LOGGED: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
stateStores: { disk: { kind: drasi.state-store/application } }
graph: { kind: logged, stateStore: disk, stepsBehind: 100 }
";

/// The scripts and the log outlive each program.
struct Programs {
    scripts: Scripts,
    disk: Arc<ScriptedStateStore>,
}

impl Programs {
    fn new() -> Self {
        let scripts = Scripts::new();
        // It sends how many orders it has counted in its state.
        scripts.script("big-orders").keep(Keep::Count);
        let disk = ScriptedStateStore::new(&Scripts::new().script("disk"));
        let disk = Arc::new(disk);
        Self { scripts, disk }
    }

    async fn starts(&self, store: &Kept) -> DrasiLib {
        let core = self.opens(store).await;
        in_time("the start", core.start()).await.unwrap();
        rests(&core).await;
        core
    }

    async fn opens(&self, store: &Kept) -> DrasiLib {
        let mut builder = scripted::builder(&self.scripts)
            .with_configuration_store(Arc::new(store.clone()))
            .with_state_store("disk", self.disk.clone())
            .with_definition_yaml(LOGGED);
        builder.runs_a_logged_graph = true;
        // In a box: each helper around this one has its own copy on the stack of the test.
        let built = Box::pin(builder.build());
        in_time("the build", built).await.unwrap()
    }

    /// `orders` sends an order.
    async fn sends(&self, core: &DrasiLib, name: &str) {
        let orders = self.scripts.script("orders");
        orders.wait_run().await.unwrap();
        let out = orders.outputs().await.unwrap();
        let order = Change::insert(Node::new("Order", name));
        let pushed = async { out.push("out", order).await };
        in_time("the push", pushed).await.unwrap();
        in_time("the graph", core.idle()).await.unwrap();
    }

    /// The counts that `email` got.
    fn counts(&self) -> Vec<i64> {
        let changes = self.scripts.script("email").received().into_iter();
        let counts = changes.map(|change| change.whole_number("count").unwrap());
        counts.collect()
    }

    fn disposed_with(&self, name: &str) -> Vec<Data> {
        let calls = self.scripts.script(name).calls().into_iter();
        let data = calls.filter_map(|call| match call.with {
            With::Dispose(data) => Some(data),
            _ => None,
        });
        data.collect()
    }
}

async fn rests(core: &DrasiLib) {
    let revision = core.configuration().unwrap().revision;
    let settled = in_time("the change", core.settled(revision)).await;
    settled.unwrap();
    in_time("the graph", core.idle()).await.unwrap();
}

/// What the next program finds when this one ends now.
fn left(store: &Kept) -> Kept {
    Kept::with(store.stored().clone())
}

fn open_erases(store: &Kept) -> usize {
    let stored = store.stored().load().unwrap();
    stored.pending_directives.len()
}

/// The data of `audit` is not erased when the first program ends.
#[tokio::test]
async fn p10_l4_an_open_erase_takes_nothing_else_from_the_log() {
    let programs = Programs::new();
    let store = Kept::new();
    let core = programs.starts(&store).await;
    programs.sends(&core, "first").await;
    let no = Error::permanent("no");
    programs
        .scripts
        .script("audit")
        .fail_next(Hook::Dispose, no);
    core.remove_component("audit").await.unwrap();
    rests(&core).await;
    assert_eq!(open_erases(&store), 1);
    let store = left(&store);
    let _ = in_time("the shutdown", core.shutdown()).await;
    let before = programs.disposed_with("audit").len();

    let core = programs.starts(&store).await;
    assert_eq!(programs.disposed_with("audit")[before..], [Data::Erase]);
    assert_eq!(open_erases(&store), 0);
    programs.sends(&core, "second").await;
    assert_eq!(programs.counts(), [1, 2]);
    let ended = in_time("the shutdown", core.shutdown()).await;
    ended.result.unwrap();
}

/// The first program has erased an earlier component and built another one of that name, and ends
/// before the journal has the erase as done. So the next one has the earlier one again, and the
/// later one waits for its name. The log keeps the data and the places of that one.
#[tokio::test]
async fn p10_lg2_a_component_that_waits_for_its_name_keeps_what_the_log_has() {
    for name in ["email", "big-orders"] {
        let programs = Programs::new();
        let store = Kept::new();
        let core = programs.starts(&store).await;
        let script = programs.scripts.script(name);
        script.fail_next(Hook::Dispose, Error::permanent("no"));
        core.remove_component(name).await.unwrap();
        rests(&core).await;
        let again = GraphDefinition::from_yaml(LOGGED).unwrap();
        let again = crate::management::Request::merge(again);
        core.apply(again).await.unwrap();
        rests(&core).await;
        // The journal has the later one now, and the erase of the earlier one is open.
        let store = left(&store);
        assert_eq!(open_erases(&store), 1, "{name}");
        in_time("the retry", core.retry_component(name))
            .await
            .unwrap();
        rests(&core).await;
        programs.sends(&core, "first").await;
        assert_eq!(programs.counts(), [1], "{name}");
        let _ = in_time("the shutdown", core.shutdown()).await;
        let before = programs.disposed_with(name).len();

        let core = programs.starts(&store).await;
        let gone = programs.disposed_with(name).split_off(before);
        assert_eq!(gone, [Data::Erase], "{name}");
        assert_eq!(open_erases(&store), 0, "{name}");
        // A component whose plan was not there at the start goes on with the next program.
        programs.sends(&core, "second").await;
        assert_eq!(programs.counts(), [1], "{name}");
        let store = left(&store);
        let _ = in_time("the shutdown", core.shutdown()).await;

        let core = programs.starts(&store).await;
        in_time("the graph", core.idle()).await.unwrap();
        assert_eq!(programs.counts(), [1, 2], "{name}");
        let ended = in_time("the shutdown", core.shutdown()).await;
        ended.result.unwrap();
    }
}

/// The first program has an `audit` whose erase fails, and another one that waits for the name. The
/// next one has both again, and the erase fails again. Then a change takes the second `audit` out
/// and gives its name to `name`, which runs.
async fn gives_the_name_of_audit(programs: &Programs, name: &str) -> (Kept, DrasiLib) {
    let store = Kept::new();
    let core = programs.starts(&store).await;
    programs.sends(&core, "first").await;
    let audit = programs.scripts.script("audit");
    let fails = || audit.fail_next(Hook::Dispose, Error::permanent("no"));
    fails();
    core.remove_component("audit").await.unwrap();
    rests(&core).await;
    let again = GraphDefinition::from_yaml(LOGGED).unwrap();
    let again = crate::management::Request::merge(again);
    core.apply(again).await.unwrap();
    rests(&core).await;
    let store = left(&store);
    let _ = in_time("the shutdown", core.shutdown()).await;

    fails();
    let core = programs.starts(&store).await;
    let exact = crate::definition::ExportOptions::exact();
    let mut next = core.export_definition(exact).await.unwrap();
    let entry = next.reactions.remove(name).unwrap();
    next.reactions.insert("audit".to_owned(), entry);
    core.apply(next).await.unwrap();
    rests(&core).await;
    (store, core)
}

/// `email` runs and waits for that name. It works on, and the log keeps its place.
#[tokio::test]
async fn p10_lg2_a_component_that_waits_for_a_new_name_keeps_its_place_in_the_log() {
    let programs = Programs::new();
    let (store, core) = gives_the_name_of_audit(&programs, "email").await;
    programs.sends(&core, "second").await;
    assert_eq!(programs.counts(), [1, 2]);
    assert_eq!(programs.disposed_with("email"), [Data::Keep]);
    let store = left(&store);
    let _ = in_time("the shutdown", core.shutdown()).await;

    // Both erases end here, so its plan was not there at the start, and it goes on with the
    // program after this one. There the script has its new name.
    let core = programs.starts(&store).await;
    assert_eq!(open_erases(&store), 0);
    programs.sends(&core, "third").await;
    let store = left(&store);
    let _ = in_time("the shutdown", core.shutdown()).await;
    let core = programs.starts(&store).await;
    in_time("the graph", core.idle()).await.unwrap();
    let changes = programs.scripts.script("audit").received().into_iter();
    let counts: Vec<_> = changes.flat_map(|it| it.whole_number("count")).collect();
    assert_eq!(counts, [3]);
    let ended = in_time("the shutdown", core.shutdown()).await;
    ended.result.unwrap();
}

/// `big-orders` has counted one order, and the next program cannot build it. A change gives it a
/// setting with which it begins again, and the name of `audit`, whose removal waits, or only the
/// setting. What the log has of it goes when it is built (G6).
#[tokio::test]
async fn g6_what_waits_without_an_object_begins_again_when_it_is_built() {
    for waits in [false, true] {
        let programs = Programs::new();
        let store = Kept::new();
        let core = programs.starts(&store).await;
        programs.sends(&core, "first").await;
        assert_eq!(programs.counts(), [1], "{waits}");
        let store = left(&store);
        let _ = in_time("the shutdown", core.shutdown()).await;

        let [model, audit] = ["big-orders", "audit"].map(|name| programs.scripts.script(name));
        model.fail_next(Hook::Initialize, Error::permanent("no"));
        let core = programs.opens(&store).await;
        assert!(in_time("the start", core.start()).await.is_err());
        let id = core.component("big-orders").await.unwrap().id;
        let name = if waits { "audit" } else { "big-orders" };
        let its = format!("  {name}: {{ id: {id}, config: {{ setting: 1 }}, kind");
        let next = LOGGED.replacen("  big-orders: { kind", &its, 1);
        let next = next.replacen("inputs: [big-orders]", &format!("inputs: [{name}]"), 1);
        let mut next = GraphDefinition::from_yaml(&next).unwrap();
        if waits {
            audit.fail_next(Hook::Dispose, Error::permanent("no"));
            core.remove_component("audit").await.unwrap();
            rests(&core).await;
            next.reactions.remove("audit").unwrap();
        }
        core.apply(next).await.unwrap();
        rests(&core).await;
        let open = || store.stored().load().unwrap().pending_updates.len();
        assert_eq!(open(), usize::from(waits));
        if waits {
            // The script has the new name too.
            audit.keep(Keep::Count);
            in_time("the retry", core.retry_component("audit"))
                .await
                .unwrap();
            rests(&core).await;
        }
        programs.sends(&core, "second").await;
        programs.sends(&core, "third").await;
        assert_eq!((programs.counts(), open()), (vec![1, 1, 2], 0), "{waits}");
        let ended = in_time("the shutdown", core.shutdown()).await;
        ended.result.unwrap();
    }
}
