// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An all-or-nothing change that is open: rules 11, 12, 22, 33, 34 and 52 to 58 of
//! `lib/spec/rules/drasilib-as-a-unit.md`. The tests drive [`Management`];
//! `tests/management/unit_change.rs` has what a host sees.
//!
//! The running example: `orders` -> `big-orders` -> `email`. The change gives `big-orders` a
//! setting that makes it begin again, adds `audit` and removes `email`.

mod applied;
mod host;
mod keeping;
pub(super) mod kept;
mod open_erase;
mod put_back;
mod refused;

use std::{future::Future, sync::atomic::AtomicUsize, time::Duration};

use super::super::*;
use crate::application::supplied::SuppliedObject;
use crate::definition::{GraphDefinition, GraphDefinitionExt};
use crate::graph::LifecycleState;
use crate::lib_core::api::graph_state;
use crate::management::apply::Words;
use crate::management::ApplyMode;
use crate::status::ChangeStatus;
use crate::test_fixtures::scripted;
use crate::DrasiLib;
use drasi_contracts::configuration_change::PutBackReason;
use drasi_contracts::contract::{Change, Error, Loss, Node, StopMode};
use drasi_scripted_components::{Hook, Script, Scripts, With, WAIT};
use kept::Kept;

const SHOP: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders:
    { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders], config: { setting: 1 } }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

/// The time limit of a change that no test waits for.
const HOUR: Duration = Duration::from_secs(3600);

/// [`SHOP`] after the change of the running example.
fn changed() -> String {
    let audit = "audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }";
    let shop = SHOP.replace("setting: 1", "setting: 2");
    let (kept, _) = shop.split_once("  email:").unwrap();
    format!("{kept}  {audit}\n")
}

/// A partial definition of one reaction whose object the program supplied, and the count of
/// the drops of the object.
fn one_object(name: &str) -> (DefinitionRequest, Arc<AtomicUsize>) {
    let (entry, dropped, _) = scripted::Supplied::entry();
    let (entry, component, object) = entry.into_parts();
    let object = SuppliedObject::new(component, object).unwrap();
    let mut definition = GraphDefinition::new();
    let entry = entry.into_component_entry().unwrap();
    definition.reactions.insert(name.to_owned(), entry);
    let request = DefinitionRequest::Apply {
        definition: Box::new(definition),
        mode: ApplyMode::Merge,
        words: Words::default(),
        removals: Vec::new(),
        object: Some((name.to_owned(), object)),
    };
    (request, dropped)
}

/// A secret of a store that nothing gives.
const SECRET: &str = "password: '${secret:vault/key}'";

/// [`changed`], where `big-orders` and `audit` wait for a secret that nothing gives: the
/// change is in preparation until the test ends it.
fn waiting() -> String {
    let audit = format!("inputs: [orders], config: {{ {SECRET} }} }}\n");
    let changed = changed().replace("inputs: [orders] }\n", &audit);
    changed.replace("setting: 2", &format!("setting: 2, {SECRET}"))
}

fn all_or_nothing(limit: Duration) -> RequestMode {
    RequestMode {
        all_or_nothing: Some(limit),
        ..RequestMode::default()
    }
}

fn request(text: &str) -> DefinitionRequest {
    DefinitionRequest::Apply {
        definition: Box::new(GraphDefinition::from_yaml(text).unwrap()),
        mode: ApplyMode::Replace,
        words: Words::default(),
        removals: Vec::new(),
        object: None,
    }
}

/// A graph that hangs fails its test, and does not hold the run.
async fn in_time<T>(what: &str, work: impl Future<Output = T>) -> T {
    let waited = tokio::time::timeout(WAIT, work).await;
    waited.unwrap_or_else(|_| panic!("{what} did not end"))
}

/// The instance of the running example in a store that stays.
struct Shop {
    scripts: Scripts,
    store: Kept,
    core: DrasiLib,
}

impl Shop {
    /// A program opens the instance; `text` is its definition when the store has none.
    async fn open(store: Kept, text: &str) -> Self {
        let scripts = Scripts::new();
        let core = scripted::builder(&scripts)
            .with_configuration_store(Arc::new(store.clone()))
            .with_definition_yaml(text);
        let core = core.build().await.unwrap();
        Self {
            scripts,
            store,
            core,
        }
    }

    async fn started() -> Self {
        Self::started_on(Kept::new()).await
    }

    async fn started_on(store: Kept) -> Self {
        let shop = Self::open(store, SHOP).await;
        in_time("the start", shop.core.start()).await.unwrap();
        shop.settle().await;
        shop
    }

    fn management(&self) -> &Management {
        self.core.management().unwrap()
    }

    fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    fn configuration(&self) -> CommittedConfiguration {
        self.core.configuration().unwrap()
    }

    fn names(&self) -> Vec<String> {
        names(&self.configuration().desired)
    }

    async fn settle(&self) {
        let revision = self.configuration().revision;
        let settled = in_time("the change", self.core.settled(revision)).await;
        settled.unwrap();
    }

    /// Waits until the graph has nothing to do but to wait for the absent parts of the open
    /// change: every component that does not come with the change runs, or is stopped.
    async fn rests(&self) {
        let control = self.core.graph_runtime.control().unwrap();
        let mut publications = control.subscribe_registry();
        let rests = publications.wait_for(|it| {
            let mut waits = it.new_objects.values().map(|object| {
                !object.waits_for.is_empty() && !object.under_way && object.switches_to.is_none()
            });
            let states = it.observed.components.iter();
            let mut states = states.filter(|(id, _)| !it.new_objects.contains_key(*id));
            let is_still =
                |state| matches!(state, LifecycleState::Running | LifecycleState::Stopped);
            waits.all(|waits| waits) && states.all(|(_, now)| is_still(now.state()))
        });
        in_time("the graph", rests).await.unwrap();
    }

    async fn state(&self, name: &str) -> LifecycleState {
        self.core.component(name).await.unwrap().state
    }

    /// Sends the definition `text` in `mode`.
    async fn send(&self, text: &str, mode: RequestMode) -> Result<AcceptanceReceipt> {
        let management = self.management();
        let sent = management.apply_definition(request(text), None, None, mode);
        let (receipt, _) = in_time("the request", sent).await?;
        Ok(receipt)
    }

    /// Opens the change of the running example, which waits, and gives its revision.
    async fn opens(&self, limit: Duration) -> u64 {
        let sent = self.send(&waiting(), all_or_nothing(limit)).await;
        sent.unwrap().revision
    }

    async fn withdraw(&self, revision: u64) -> Result<u64> {
        in_time("the withdrawal", self.management().withdraw(revision)).await
    }

    /// Waits until no change is open.
    async fn ends(&self) {
        let mut committed = self.management().committed_updates();
        let ended = committed.wait_for(|committed| committed.open_change().is_none());
        in_time("the open change", ended).await.unwrap();
    }

    async fn shut_down(&self) {
        let ended = in_time("the shutdown", self.core.shutdown()).await;
        ended.result.unwrap();
    }
}

fn names(desired: &DesiredInstance) -> Vec<String> {
    let components = desired.topology.components.iter();
    let mut names: Vec<_> = components.map(|it| it.name.to_string()).collect();
    names.sort();
    names
}

/// The setting that each object of the component was built with.
fn settings(script: &Script) -> Vec<serde_json::Value> {
    let calls = script.calls().into_iter();
    let built = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => settings.setting,
        _ => None,
    });
    built.collect()
}

fn is_open(error: &anyhow::Error, open: u64) -> bool {
    matches!(
        error.downcast_ref(),
        Some(ManagementError::ChangeInProgress { revision }) if *revision == open
    )
}

fn is_not_open(error: &anyhow::Error, asked: u64) -> bool {
    matches!(
        error.downcast_ref(),
        Some(ManagementError::ChangeNotOpen { revision }) if *revision == asked
    )
}

/// Rules 11 and 28: the receipt comes at the acceptance, and the entry and the mark of the
/// open change are one write.
#[tokio::test]
async fn u5_an_all_or_nothing_request_opens_a_change() {
    let shop = Shop::started().await;
    let before = shop.configuration();
    let unchanged = shop.send(SHOP, all_or_nothing(HOUR)).await.unwrap();
    assert_eq!((unchanged.revision, unchanged.change), (1, None));
    assert_eq!(shop.store.open(), None);

    let receipt = shop.send(&waiting(), all_or_nothing(HOUR)).await.unwrap();
    assert_eq!(receipt.revision, 2);
    assert_eq!(receipt.change.unwrap().mode, ChangeMode::AllOrNothing);
    assert_eq!(shop.store.open(), Some(2));
    let open = shop.configuration();
    let change = open.open_change().unwrap();
    assert_eq!((change.revision, &change.previous), (2, &before.desired));
    assert_eq!(shop.names(), ["audit", "big-orders", "orders"]);
    let status = shop.management().status().await.unwrap();
    assert_eq!((status.revision, status.open_change), (2, Some(2)));
    // The graph has the configuration from before the change.
    assert!(status.applied && status.topology_converged && !status.reconciling);
    shop.shut_down().await;
}

/// Rule 53.
#[tokio::test]
async fn u5_reads_and_component_requests_stay_valid_while_a_change_is_open() {
    let shop = Shop::started().await;
    let revision = shop.opens(HOUR).await;
    let (core, management) = (&shop.core, shop.management());

    core.graph().await.unwrap();
    core.status().await.unwrap();
    core.needs_fixing().await.unwrap();
    core.component_entry("big-orders").unwrap();
    core.component("email").await.unwrap();
    let journal = management.configuration_changes(0).await.unwrap();
    assert_eq!(journal.len(), 2);
    core.preview(GraphDefinition::from_yaml(SHOP).unwrap())
        .await
        .unwrap();
    core.save_snapshot("now").await.unwrap();
    let snapshot = core.snapshot("now").await.unwrap();
    assert!(snapshot.open_change().is_none());

    // `email` leaves with the change, and is still in the graph.
    for name in ["big-orders", "email"] {
        in_time("a stop", core.stop_component(name)).await.unwrap();
        assert_eq!(shop.state(name).await, LifecycleState::Stopped, "{name}");
        in_time("a start", core.start_component(name))
            .await
            .unwrap();
        assert_eq!(shop.state(name).await, LifecycleState::Running, "{name}");
    }
    let big_orders = shop.script("big-orders");
    big_orders.fail_next(Hook::Start, Error::permanent("no room"));
    in_time("a stop", core.stop_component("big-orders"))
        .await
        .unwrap();
    let _ = in_time("a start", core.start_component("big-orders")).await;
    scripted::wait_state(core, "big-orders", LifecycleState::Failed).await;
    in_time("a retry", core.retry_component("big-orders"))
        .await
        .unwrap();
    assert_eq!(shop.state("big-orders").await, LifecycleState::Running);
    assert_eq!(shop.store.open(), Some(revision));
    shop.shut_down().await;
}

/// Rule 58: after a reconcile, a stop and a start, the graph has the configuration from
/// before the change, because the change is not prepared.
#[tokio::test]
async fn u5_nothing_of_an_open_change_reaches_the_graph() {
    let shop = Shop::started().await;
    let big_orders = shop.script("big-orders");
    let revision = shop.opens(HOUR).await;
    in_time("a reconcile", shop.management().reconcile())
        .await
        .unwrap();
    in_time("the stop", shop.core.stop()).await.unwrap();
    in_time("the start", shop.core.start()).await.unwrap();
    shop.rests().await;
    for name in ["orders", "big-orders", "email"] {
        assert_eq!(shop.state(name).await, LifecycleState::Running, "{name}");
    }
    assert_eq!(settings(&big_orders), [1]);
    assert!(shop.script("audit").calls().is_empty());
    assert_eq!(shop.store.open(), Some(revision));
    let status = shop.management().status().await.unwrap();
    assert!(status.applied && status.topology_converged, "{status:?}");
    shop.shut_down().await;
}

/// Rule 58: a component that is not built yet when the change opens is built by the graph's
/// own retry, from its settings from before the change. The clock goes on only when nothing
/// else can, so the change is open before the retry.
#[tokio::test(start_paused = true)]
async fn u5_a_retry_of_the_graph_builds_from_the_settings_from_before() {
    let shop = Shop::open(Kept::new(), SHOP).await;
    let big_orders = shop.script("big-orders");
    let more = "  late: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders], \
                config: { setting: 1 } }\n";
    let late = shop.script("late");
    late.fail_next(Hook::Build, Error::retryable("the disk is busy"));
    in_time("the start", shop.core.start()).await.unwrap();
    let with_late = format!("{SHOP}{more}");
    shop.send(&with_late, RequestMode::default()).await.unwrap();
    in_time("the build", late.wait_count(Hook::Build, 1))
        .await
        .unwrap();
    let change = with_late.replace("setting: 1", &format!("setting: 2, {SECRET}"));
    let opened = shop.send(&change, all_or_nothing(HOUR)).await.unwrap();
    assert_eq!(settings(&late), [1]);
    scripted::wait_state(&shop.core, "late", LifecycleState::Running).await;
    assert_eq!(settings(&late), [1, 1]);
    assert_eq!(settings(&big_orders), [1]);
    assert_eq!(shop.store.open(), Some(opened.revision));
    shop.shut_down().await;
}

/// Rule 34 (`removalsAreLast`).
#[tokio::test]
async fn u5_no_removal_begins_while_a_change_is_open() {
    let shop = Shop::started().await;
    let email = shop.script("email");
    let hooks = email.hooks();
    shop.opens(HOUR).await;
    in_time("a reconcile", shop.management().reconcile())
        .await
        .unwrap();
    assert_eq!(email.hooks(), hooks);
    assert_eq!(shop.state("email").await, LifecycleState::Running);
    let stored = shop.store.stored().load().unwrap();
    assert_eq!(stored.pending_directives.len(), 1, "the erasure of `email`");
    assert_eq!(shop.configuration().pending_directives, []);
    shop.shut_down().await;
}

/// A start uses the new values of references, and stores them only when no change is open.
#[tokio::test]
async fn u5_a_start_during_an_open_change_writes_no_revision() {
    const NAME: &str = "DRASI_OPEN_CHANGE_SETTING";
    std::env::set_var(NAME, "one");
    let text = SHOP.replace("setting: 1", "setting: '${param:SETTING}'");
    let given = format!("version: 1\nparameters: {{ SETTING: {{ env: {NAME} }} }}\n");
    let text = text.replace("version: 1\n", &given);
    let shop = Shop::open(Kept::new(), &text).await;
    in_time("the start", shop.core.start()).await.unwrap();
    shop.settle().await;
    let big_orders = shop.script("big-orders");
    let more = "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders]";
    let with_audit = format!("{text}{more}, config: {{ {SECRET} }} }}\n");
    let sent = shop.send(&with_audit, all_or_nothing(HOUR)).await;
    let revision = sent.unwrap().revision;

    in_time("the stop", shop.core.stop()).await.unwrap();
    std::env::set_var(NAME, "two");
    in_time("the start", shop.core.start()).await.unwrap();
    shop.rests().await;
    assert_eq!(settings(&big_orders), ["one", "two"]);
    assert_eq!(shop.store.journal().len(), 2);
    assert_eq!(shop.store.open(), Some(revision));
    assert_eq!(shop.state("big-orders").await, LifecycleState::Running);

    shop.withdraw(revision).await.unwrap();
    shop.settle().await;
    assert_eq!(settings(&big_orders), ["one", "two"]);
    assert_eq!(shop.store.journal().len(), 3);
    assert_eq!(shop.names(), ["big-orders", "email", "orders"]);

    in_time("the stop", shop.core.stop()).await.unwrap();
    in_time("the start", shop.core.start()).await.unwrap();
    shop.settle().await;
    let journal = shop.store.journal();
    assert_eq!(journal.len(), 4, "{journal:?}");
    assert_eq!(settings(&big_orders), ["one", "two"]);
    let stored = shop.store.stored().load().unwrap();
    assert_eq!(stored.desired, shop.configuration().desired);
    in_time("the stop", shop.core.stop()).await.unwrap();
    in_time("the start", shop.core.start()).await.unwrap();
    assert_eq!(shop.store.journal().len(), 4, "the values are stored once");
    shop.shut_down().await;
}

/// `lib/spec/drasilib_unit.qnt`, `shutdown`.
#[tokio::test]
async fn u5_a_shutdown_leaves_the_change_open_in_the_store() {
    let shop = Shop::started().await;
    let revision = shop.opens(HOUR).await;
    shop.shut_down().await;
    assert_eq!(shop.store.open(), Some(revision));
    assert_eq!(shop.store.journal().len(), 2);
    let refused = shop.withdraw(revision).await;
    assert!(refused.is_err());
    assert_eq!(shop.store.open(), Some(revision));
    let email = shop.script("email");
    assert_eq!(scripted::erased(&email), 0);
}

/// Rule 12.
#[tokio::test]
async fn u5_a_preview_of_an_all_or_nothing_request_opens_nothing() {
    let shop = Shop::started().await;
    let management = shop.management();
    let preview = |request, limit| {
        let mode = all_or_nothing(limit);
        in_time(
            "the preview",
            management.preview_definition(request, None, None, mode),
        )
    };
    let previewed = preview(request(&changed()), HOUR).await.unwrap();
    assert_eq!(previewed.change.mode, ChangeMode::AllOrNothing);
    assert_eq!(previewed.change.revision, 2);
    let mut worded = request(&changed());
    if let DefinitionRequest::Apply { words, .. } = &mut worded {
        words.replace.push("big-orders".into());
    }
    let refused = preview(worded, HOUR).await.err().unwrap();
    assert!(format!("{refused:#}").contains("replace[0]"), "{refused:#}");
    assert_eq!((shop.store.open(), shop.store.journal().len()), (None, 1));

    let revision = shop.opens(HOUR).await;
    let previewed = preview(request(SHOP), HOUR).await.unwrap();
    assert_eq!(previewed.change.from_revision, revision);
    assert_eq!(shop.store.open(), Some(revision));
    assert_eq!(shop.store.journal().len(), 2);
    shop.shut_down().await;
}

/// The answer of the store to the acceptance is lost, and the store cannot be read for a
/// while: the change is open all the same, with its time limit.
#[tokio::test(start_paused = true)]
async fn u5_a_change_whose_acceptance_was_not_answered_has_its_limit() {
    let shop = Shop::started().await;
    shop.store.lose_an_answer(0);
    let sent = shop.send(&waiting(), all_or_nothing(HOUR)).await;
    assert!(format!("{:#}", sent.unwrap_err()).contains("the answer is lost"));
    assert_eq!(shop.configuration().open_change().unwrap().revision, 2);
    shop.withdraw(2).await.unwrap();

    shop.store.lose_an_answer(2);
    let minute = Duration::from_secs(60);
    let sent = shop.send(&waiting(), all_or_nothing(minute)).await;
    assert!(sent.is_err());
    assert_eq!(shop.store.open(), Some(4));
    let mut committed = shop.management().committed_updates();
    let ended = committed.wait_for(|committed| committed.revision == 5);
    let ended = tokio::time::timeout(2 * minute, ended).await;
    ended.expect("the limit").unwrap();
    let journal = shop.store.journal();
    assert_eq!(
        journal.last().unwrap().reason,
        Some(PutBackReason::TimeLimit)
    );
    shop.settle().await;
    shop.shut_down().await;
}

/// The store has the change that removes `email`, and its answer is lost. The host sends the
/// request again with the other word, and gets the answer to the first one, whose word counts. A
/// request that the store refuses says nothing of a later one.
#[tokio::test(start_paused = true)]
async fn u2_p5_the_word_counts_when_the_answer_of_the_store_is_lost() {
    let shop = Shop::started().await;
    let (without, _) = SHOP.split_once("reactions:").unwrap();
    let email = shop.script("email");
    let send = |id: &str, stop| {
        let mode = RequestMode {
            stop,
            ..RequestMode::default()
        };
        let id = Some(id.to_owned());
        let sent = (shop.management()).apply_definition(request(without), None, id, mode);
        in_time("the request", sent)
    };
    let drains = (ChangeStop::DrainThenStop, StopMode::Drain);
    let at_once = (ChangeStop::StopAtOnce, StopMode::Abort);
    let mut expected = Vec::new();
    let mut is_told = async |told| {
        shop.settle().await;
        expected.push(told);
        assert_eq!(stopped_with(&email), expected);
        shop.send(SHOP, RequestMode::default()).await.unwrap();
        shop.settle().await;
    };
    // Without the answer the instance reads the store, which can fail too.
    for unread in [0, 1] {
        for ((word, told), (other, _)) in [(at_once, drains), (drains, at_once)] {
            let id = format!("{word:?} {unread}");
            shop.store.lose_an_answer(unread);
            send(&id, word).await.unwrap_err();
            send(&id, other).await.unwrap();
            is_told(told).await;
        }
    }
    shop.store.refuse_commits(1);
    send("refused", ChangeStop::StopAtOnce).await.unwrap_err();
    send("accepted", ChangeStop::DrainThenStop).await.unwrap();
    is_told(StopMode::Drain).await;
    shop.shut_down().await;
}

/// The store has the change that removes `email`, its answer is lost, and the store cannot be read
/// then. The next request is for a snapshot, names no revision and is refused. It has found the
/// change, so the graph follows that (T1, P12).
#[tokio::test(start_paused = true)]
async fn p12_t1_a_refused_request_for_a_snapshot_has_found_a_change() {
    let shop = Shop::started().await;
    let (without, _) = SHOP.split_once("reactions:").unwrap();
    shop.store.lose_an_answer(1);
    let sent = shop.send(without, RequestMode::default()).await;
    sent.unwrap_err();
    let email = shop.script("email");
    assert_eq!(stopped_with(&email), []);
    let mode = all_or_nothing(HOUR);
    let management = shop.management();
    let restored = management.restore_snapshot("absent".into(), None, "s".into(), mode);
    assert!(in_time("the restore", restored).await.is_err());
    shop.settle().await;
    assert_eq!(stopped_with(&email), [StopMode::Drain]);
    shop.shut_down().await;
}

/// A pass takes `big-orders` out at once, and it fails when that and `email` have ended their
/// work: it is to erase the data of `orders` too, which stays. Both work again, and a record
/// whose step was cut comes again.
#[tokio::test(start_paused = true)]
async fn p5_a_pass_that_fails_gives_back_the_work_that_it_cut() {
    let shop = Shop::started().await;
    let [orders, model, email] = ["orders", "big-orders", "email"].map(|name| shop.script(name));
    let push = async |id: &str| {
        let order = Change::insert(Node::new("Order", id));
        orders.push("out", order).await.unwrap();
    };
    let on_one = email.hold_step();
    push("1").await;
    on_one.entered().await.unwrap();
    let on_two = model.hold_step();
    push("2").await;
    push("3").await;
    on_two.entered().await.unwrap();

    let control = shop.core.graph_runtime.control().unwrap();
    let control = control.management_control();
    let has = control.desired_snapshot().select(GraphSelection::All);
    let has = has.unwrap();
    let id = |name: &str| {
        let mut components = has.components.iter();
        let component = components.find(|it| it.name.as_str() == name).unwrap();
        BTreeSet::from([component.descriptor.id().clone()])
    };
    let mut without = has.clone();
    without.holds_back(&id("big-orders"));
    let pass = control.reconcile_cutting(
        [has.clone(), without],
        TopologyBindings::default(),
        None,
        id("orders"),
        BTreeMap::new(),
        id("big-orders"),
    );
    in_time("the pass", pass).await.unwrap_err();

    for (name, script) in [("big-orders", &model), ("email", &email)] {
        script.wait_records(3).await.unwrap();
        let received = script.received();
        let received: Vec<_> = received.iter().map(Change::id).collect();
        assert_eq!(received, ["1", "2", "3"], "{name}");
        assert_eq!(stopped_with(script), [], "{name}");
        assert_eq!(shop.state(name).await, LifecycleState::Running, "{name}");
    }
    shop.shut_down().await;
}

fn stopped_with(script: &Script) -> Vec<StopMode> {
    let calls = script.calls().into_iter();
    let told = calls.filter_map(|call| match call.with {
        With::Stop(mode) => Some(mode),
        _ => None,
    });
    told.collect()
}
