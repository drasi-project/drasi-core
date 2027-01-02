// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph carries an earlier change out while an all-or-nothing change is open. That one
//! leaves its connections, its resources and its components as they come (C1, P6, P10, U5).
//!
//! The earlier change removes a component, and the first `stop` of that fails. So nothing of
//! it is carried out before the graph tries the `stop` again.

use std::{
    future::IntoFuture as _,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{GraphDefinition, ResourceRole},
    graph::LifecycleState,
    management::Request,
    status::{ChangeEnd, ChangeStatus},
    DrasiLib,
};
use drasi_scripted_components::{Gate, Hook, Script, Scripts};

use super::{
    answers::{a_moment, ends, is_a_clean_up_of, waits_for_orders},
    removal_that_waits::{
        comes_to_its_end, is_put_back_for, tries_again, with_email, with_model, without_orders,
        Corp, Host, AUDIT, HOUR,
    },
    stores,
};
use crate::support::{
    kept_store::KeptStore,
    query::Plugins,
    scripted_instance::{
        builder, called, disposed_with, entered, hooks, in_time, push, settle, started, state,
        yaml, DEFINITION, STARTED,
    },
    HostAccess as _,
};

/// The earlier change is accepted, and the `stop` of `removed` has failed.
async fn begins_the_earlier_one(
    core: &DrasiLib,
    removed: &Script,
    definition: GraphDefinition,
) -> anyhow::Result<()> {
    removed.fail_next(Hook::Stop, Error::retryable("busy"));
    in_time("the change", core.apply(definition).into_future()).await?;
    called(removed, Hook::Stop, 1).await?;
    a_moment().await;
    Ok(())
}

/// The all-or-nothing change is accepted, and builds the object that `builds` holds.
async fn opens(core: &DrasiLib, definition: GraphDefinition, builds: &Gate) -> anyhow::Result<u64> {
    let change = core.apply(definition).all_or_nothing(HOUR).into_future();
    let revision = in_time("the change", change).await?.revision;
    entered(builds).await?;
    Ok(revision)
}

/// The senders that the graph has for a component.
fn reads(core: &DrasiLib, name: &str) -> anyhow::Result<Vec<String>> {
    let graph = core.graph_control()?.desired_snapshot();
    let name_of = |id| {
        let mut nodes = graph.nodes.iter();
        let node = nodes.find(|node| node.descriptor.id() == id);
        node.map_or_else(|| format!("{id}"), |node| node.name.to_string())
    };
    let edges = graph.edges.iter().map(|edge| &edge.definition);
    let its = edges.filter(|edge| name_of(&edge.to.component) == name);
    Ok(its.map(|edge| name_of(&edge.from.component)).collect())
}

/// What reads `big-orders` or `rush-orders`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reader {
    /// The scripted reaction `email`, with one IN port.
    Email,
    /// The real query `totals`, whose IN ports have the names of its inputs.
    Totals,
}

impl Reader {
    fn name(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Totals => "totals",
        }
    }
}

/// A definition. Each pair is what a component reads, and its setting.
#[derive(Clone, Copy)]
struct Shop {
    sources: &'static [&'static str],
    big_orders: (&'static str, usize),
    rush_orders: &'static str,
    reader: (&'static str, usize),
    /// The setting of `audit`, which reads `rush-orders`.
    audit: usize,
}

impl Shop {
    fn text(self, reader: Reader) -> String {
        let kind = |role: &str| format!("kind: test.{role}/scripted, bootstrap: none");
        let (model, reaction) = (kind("continuous-model"), kind("reaction"));
        let setting = |setting| format!("config: {{ keptSetting: {setting} }}");
        let source = |name| format!("  {name}: {{ kind: test.source/scripted }}\n");
        let sources: String = self.sources.iter().map(source).collect();
        let (its, big) = (self.big_orders.0, setting(self.big_orders.1));
        let rush = self.rush_orders;
        let (from, number) = self.reader;
        let (query, email) = match reader {
            Reader::Email => {
                let setting = setting(number);
                let email = format!("  email: {{ {reaction}, inputs: [{from}], {setting} }}\n");
                (String::new(), email)
            }
            Reader::Totals => {
                let query = format!("MATCH (o:Order) WHERE o.total > {number} RETURN o.id AS id");
                let kind = "kind: drasi.continuous-model/query, bootstrap: none";
                let config = format!("config: {{ query: '{query}' }}");
                let totals = format!("  totals: {{ {kind}, inputs: [{from}], {config} }}\n");
                (totals, String::new())
            }
        };
        let audit = setting(self.audit);
        format!(
            "version: 1
sources:
{sources}continuousModels:
  big-orders: {{ {model}, inputs: [{its}], {big} }}
  rush-orders: {{ {model}, inputs: [{rush}] }}
{query}reactions:
  audit: {{ {reaction}, inputs: [rush-orders], {audit} }}
{email}"
        )
    }
}

/// An earlier change gives a component another sender, and the open change is about another
/// component, or about a setting of that one.
#[tokio::test(start_paused = true)]
async fn c1_u5_an_earlier_connection_stays_when_the_open_change_ends() -> anyhow::Result<()> {
    let runs = Shop {
        sources: &["orders", "returns"],
        big_orders: ("orders", 1),
        rush_orders: "orders",
        reader: ("big-orders", 1),
        audit: 1,
    };
    // `big-orders` reads `returns` in the place of `orders`, which leaves.
    let of_returns = Shop {
        rush_orders: "returns",
        ..runs
    };
    let another_source = Shop {
        sources: &["returns"],
        big_orders: ("returns", 1),
        ..of_returns
    };
    let with_a_setting = |shop: Shop| Shop {
        reader: (shop.reader.0, 2),
        ..shop
    };
    // `returns` leaves, and the reader gets `rush-orders` in the place of `big-orders`.
    let another_model = Shop {
        sources: &["orders"],
        reader: ("rush-orders", 1),
        ..runs
    };
    let of_big_orders = Shop {
        big_orders: ("orders", 2),
        ..another_model
    };
    let of_audit = Shop {
        audit: 2,
        ..another_model
    };
    let (email, totals) = (Reader::Email, Reader::Totals);
    let setting_of_email = with_a_setting(another_model);
    let rows = [
        (
            email,
            [of_returns, another_source, with_a_setting(another_source)],
            "email",
        ),
        (email, [runs, another_model, of_big_orders], "big-orders"),
        (email, [runs, another_model, setting_of_email], "email"),
        (totals, [runs, another_model, of_big_orders], "big-orders"),
        (totals, [runs, another_model, of_audit], "audit"),
    ];
    for (row, (reader, [runs, first, second], changed)) in rows.into_iter().enumerate() {
        for is_withdrawn in [false, true] {
            let what = format!("row {row}, {is_withdrawn}");
            let scripts = Scripts::new();
            let core = started(&scripts, &runs.text(reader)).await?;
            let gets_returns = row == 0;
            let removed = scripts.script(if gets_returns { "orders" } else { "returns" });
            let earlier = yaml(&first.text(reader))?;
            begins_the_earlier_one(&core, &removed, earlier).await?;
            let builds = scripts.script(changed).hold(Hook::Initialize);
            let revision = opens(&core, yaml(&second.text(reader))?, &builds).await?;
            tries_again(&removed, false).await?;
            let model = scripts.script("big-orders");
            let starts = model.count(Hook::Start);
            if gets_returns {
                assert_eq!(reads(&core, "big-orders")?, ["returns"], "{what}");
                push(&scripts.script("returns"), 1).await?;
                a_moment().await;
            }
            comes_to_its_end(&core, revision, is_withdrawn, &builds).await?;
            let last = if is_withdrawn { first } else { second };
            assert_eq!(reads(&core, reader.name())?, [last.reader.0], "{what}");
            assert_eq!(reads(&core, "big-orders")?, [last.big_orders.0], "{what}");
            for name in ["big-orders", "rush-orders", reader.name(), "audit"] {
                let now = state(&core, name).await?;
                assert_eq!(now, LifecycleState::Running, "{what}: {name}");
            }
            if gets_returns {
                // It works on with what it has.
                assert_eq!(model.count(Hook::Start), starts, "{what}");
                push(&scripts.script("returns"), 2).await?;
                a_moment().await;
                assert_eq!(model.received().len(), 2, "{what}");
            }
            assert_eq!(core.status().await?.error, None, "{what}");
            // The next change is carried out too.
            let later = Shop {
                reader: (last.reader.0, 3),
                ..last
            };
            let later = core.apply(yaml(&later.text(reader))?).into_future();
            in_time("the change", later).await?;
            settle(&core).await?;
            assert_eq!(core.needs_fixing().await?, [], "{what}");
            assert_eq!(reads(&core, reader.name())?, [last.reader.0], "{what}");
            assert_eq!(core.status().await?.error, None, "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

pub(super) const CORP_KIND: &str = "test.identity-provider/corp";

/// A host that makes each identity provider with `corp`.
pub(super) fn corp_of(corp: &Arc<Corp>) -> anyhow::Result<Plugins> {
    let kinds = stores::provider_kind(ResourceRole::IdentityProvider, CORP_KIND)?;
    Ok(Plugins::new(Arc::new(Host(corp.clone()))).providers(kinds))
}

/// An instance whose identity provider `corp` counts how often it is made and closed.
pub(super) async fn with_corp(
    scripts: &Scripts,
    definition: &str,
) -> anyhow::Result<(DrasiLib, Arc<Corp>)> {
    let corp = Arc::new(Corp::default());
    let core = builder(scripts, definition).with_plugins(&corp_of(&corp)?);
    let core = core.build().await?;
    core.start().await?;
    settle(&core).await?;
    Ok((core, corp))
}

/// `definition` with the identity provider `corp`, which the component `name` uses.
pub(super) fn uses_corp(definition: &str, name: &str) -> String {
    let with = format!("{name}: {{ identity: corp, config: {{ needs: [identity] }}, kind");
    let definition = definition.replacen(&format!("{name}: {{ kind"), &with, 1);
    format!("{definition}identityProviders: {{ corp: {{ kind: {CORP_KIND} }} }}\n")
}

/// An earlier change takes `corp` from `email` and out of the definition, and the open change
/// gives `email` a setting, and `big-orders`, whose object holds it. `corp` goes with the last
/// object that uses it, and can come again.
#[tokio::test(start_paused = true)]
async fn p6_u5_a_resource_goes_when_an_earlier_change_has_removed_it() -> anyhow::Result<()> {
    for is_withdrawn in [false, true] {
        for fails in [false, true] {
            let what = format!("{is_withdrawn} {fails}");
            let scripts = Scripts::new();
            let first = uses_corp(DEFINITION, "email");
            let (core, corp) = with_corp(&scripts, &first).await?;
            let count = || [&corp.made, &corp.closed].map(|it| it.load(Ordering::SeqCst));
            let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
            begins_the_earlier_one(&core, &orders, without_orders(DEFINITION)?).await?;
            let builds = model.hold(Hook::Initialize);
            let second = without_orders(&with_model(2, &with_email(2)))?;
            let revision = opens(&core, second, &builds).await?;
            tries_again(&orders, fails).await?;
            assert_eq!(count(), [1, 0], "{what}");
            comes_to_its_end(&core, revision, is_withdrawn, &builds).await?;
            let there = core.graph_control()?.desired_snapshot().resources.len();
            assert_eq!((count(), there), ([1, 1], 0), "{what}");
            let again = core.apply(without_orders(&first)?).into_future();
            in_time("the change", again).await?;
            settle(&core).await?;
            assert_eq!(count(), [2, 1], "{what}");
            assert_eq!(state(&core, "email").await?, LifecycleState::Running);
            waits_for_orders(&core, &what).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// An earlier change adds `audit` with its identity provider `corp`, and the open change gives
/// `email` a setting. `audit` works with `corp` whatever that one comes to.
#[tokio::test(start_paused = true)]
async fn p6_u5_a_resource_of_an_earlier_change_stays_when_the_open_one_goes_back(
) -> anyhow::Result<()> {
    for is_withdrawn in [false, true] {
        for fails in [false, true] {
            let what = format!("{is_withdrawn} {fails}");
            let scripts = Scripts::new();
            let (core, corp) = with_corp(&scripts, DEFINITION).await?;
            let [orders, email, audit] =
                ["orders", "email", "audit"].map(|name| scripts.script(name));
            let first = uses_corp(&(DEFINITION.to_owned() + AUDIT), "audit");
            begins_the_earlier_one(&core, &orders, without_orders(&first)?).await?;
            let builds = email.hold(Hook::Initialize);
            let second = uses_corp(&(with_email(2) + AUDIT), "audit");
            let revision = opens(&core, without_orders(&second)?, &builds).await?;
            tries_again(&orders, fails).await?;
            comes_to_its_end(&core, revision, is_withdrawn, &builds).await?;
            let count = [&corp.made, &corp.closed].map(|it| it.load(Ordering::SeqCst));
            let there = core.graph_control()?.desired_snapshot().resources.len();
            assert_eq!((count, there), ([1, 0], 1), "{what}");
            assert_eq!(hooks(&audit), STARTED, "{what}");
            waits_for_orders(&core, &what).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// An earlier change adds `audit`. The open change gives `email` a setting, and `audit` too or
/// not. `email` does not start with it, and the put-back erases nothing of `audit`.
#[tokio::test(start_paused = true)]
async fn p10_u5_what_an_earlier_change_adds_does_not_go_with_the_open_one() -> anyhow::Result<()> {
    for changes_audit in [false, true] {
        for fails in [false, true] {
            let what = format!("{changes_audit} {fails}");
            let scripts = Scripts::new();
            let core = started(&scripts, DEFINITION).await?;
            let [orders, email, audit] =
                ["orders", "email", "audit"].map(|name| scripts.script(name));
            let first = without_orders(&(DEFINITION.to_owned() + AUDIT))?;
            begins_the_earlier_one(&core, &orders, first).await?;
            let builds = email.hold(Hook::Initialize);
            let second = match changes_audit {
                true => AUDIT.replacen("none,", "none, config: { keptSetting: 2 },", 1),
                false => AUDIT.to_owned(),
            };
            let second = without_orders(&(with_email(2) + &second))?;
            let revision = opens(&core, second, &builds).await?;
            tries_again(&orders, fails).await?;
            email.fail_next(Hook::Start, Error::permanent("no"));
            builds.release();
            let ended = in_time("the change", core.settled(revision)).await?.ended;
            assert!(is_put_back_for(&ended, "email"), "{what}: {ended:?}");
            settle(&core).await?;
            // The object of the open change goes, and then that of the earlier one comes.
            let objects = hooks(&audit);
            let objects = objects.iter().filter(|hook| **hook == Hook::Build).count();
            assert_eq!(objects, 1 + usize::from(changes_audit), "{what}");
            let keeps = vec![Data::Keep; usize::from(changes_audit)];
            assert_eq!(disposed_with(&audit), keeps, "{what}: {:?}", hooks(&audit));
            assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
            assert_eq!(disposed_with(&orders), [Data::Erase], "{what}");
            assert_eq!(state(&core, "email").await?, LifecycleState::Running);
            waits_for_orders(&core, &what).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// As above, and `audit` is removed before the earlier change is carried out: after the put-back,
/// or while the graph still goes back. It has left the graph with its data. So it comes once
/// more, and is not started, to erase that.
#[tokio::test(start_paused = true)]
async fn p10_what_left_at_a_put_back_is_erased_when_it_is_removed() -> anyhow::Result<()> {
    for goes_back_still in [false, true] {
        let what = format!("{goes_back_still}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let [orders, email, audit] = ["orders", "email", "audit"].map(|name| scripts.script(name));
        let first = without_orders(&(DEFINITION.to_owned() + AUDIT))?;
        begins_the_earlier_one(&core, &orders, first).await?;
        for _ in 0..3 {
            orders.fail_next(Hook::Stop, Error::retryable("busy still"));
        }
        let other = AUDIT.replacen("none,", "none, config: { keptSetting: 2 },", 1);
        let second = without_orders(&(with_email(2) + &other))?;
        let builds = email.hold(Hook::Initialize);
        let revision = opens(&core, second, &builds).await?;
        email.fail_next(Hook::Start, Error::permanent("no"));
        let goes = audit.hold(Hook::Dispose);
        builds.release();
        entered(&goes).await?;
        let removal = || core.apply(Request::removal("audit")).into_future();
        if goes_back_still {
            in_time("the removal", removal()).await?;
        }
        goes.release();
        if !goes_back_still {
            // No timer runs here, so the `stop` of `orders` is not tried again.
            for _ in 0..1_000 {
                tokio::task::yield_now().await;
            }
            assert!(core.component("audit").await.is_err(), "{what}");
            in_time("the removal", removal()).await?;
        }
        // Two passes of the graph follow, and it can rest between them.
        while core.status().await?.change == ChangeStatus::Changing {
            tokio::time::advance(Duration::from_millis(1)).await;
        }
        assert_eq!(core.configuration()?.pending_directives, [], "{what}");
        let ended = in_time("the change", core.settled(revision)).await?.ended;
        assert!(is_put_back_for(&ended, "email"), "{what}: {ended:?}");
        let gone = [Data::Keep, Data::Erase];
        assert_eq!(disposed_with(&audit), gone, "{what}: {:?}", hooks(&audit));
        assert_eq!(audit.count(Hook::Start), 1, "{what}");
        assert!(core.component("audit").await.is_err(), "{what}");
        assert_eq!(disposed_with(&orders), [Data::Erase], "{what}");
        assert_eq!(core.status().await?.error, None, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// The change adds `audit`, which starts, and it goes back. The `dispose` of `audit` fails for
/// good then, so its data is there still. The store has that erase as open, until a person has
/// `audit` disposed again or the next program erases it.
#[tokio::test(start_paused = true)]
async fn p10_an_erase_that_fails_at_a_put_back_stays_open() -> anyhow::Result<()> {
    for ends_there in [false, true] {
        let what = format!("{ends_there}");
        let store = KeptStore::default();
        let open_erases =
            |store: &KeptStore| anyhow::Ok(store.stored().load()?.pending_directives.len());
        let program = |scripts: &Scripts, store: &KeptStore| {
            builder(scripts, DEFINITION).with_configuration_store(Arc::new(store.clone()))
        };
        let scripts = Scripts::new();
        let core = program(&scripts, &store).build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        let [email, audit] = ["email", "audit"].map(|name| scripts.script(name));
        audit.fail_next(Hook::Dispose, Error::permanent("no"));
        let builds = email.hold(Hook::Initialize);
        let revision = opens(&core, yaml(&(with_email(2) + AUDIT))?, &builds).await?;
        email.fail_next(Hook::Start, Error::permanent("no"));
        builds.release();
        let ended = in_time("the change", core.settled(revision)).await?.ended;
        assert!(is_put_back_for(&ended, "email"), "{what}: {ended:?}");
        settle(&core).await?;
        assert!(
            is_a_clean_up_of("audit", &core.needs_fixing().await?),
            "{what}"
        );
        assert_eq!(audit.count(Hook::Start), 1, "{what}");
        assert_eq!(open_erases(&store)?, 1, "{what}");
        if ends_there {
            let left = store.stored().clone();
            drop(in_time("the shutdown", core.shutdown()).await);
            let (scripts, store) = (Scripts::new(), KeptStore::of(left));
            let core = program(&scripts, &store).build().await?;
            in_time("the start", core.start()).await?;
            settle(&core).await?;
            let audit = scripts.script("audit");
            assert_eq!(
                disposed_with(&audit),
                [Data::Erase],
                "{what}: {:?}",
                hooks(&audit)
            );
            assert_eq!(audit.count(Hook::Start), 0, "{what}");
            assert_eq!(open_erases(&store)?, 0, "{what}");
            assert_eq!(state(&core, "email").await?, LifecycleState::Running);
            ends(&core).await?;
            continue;
        }
        // Another one of that name is accepted, and comes when this one has left.
        let another = yaml(&(DEFINITION.to_owned() + AUDIT))?;
        in_time("the change", core.apply(another).into_future()).await?;
        settle(&core).await?;
        assert_eq!(audit.objects().len(), 1, "{what}");
        in_time("the retry", core.retry_component("audit")).await?;
        settle(&core).await?;
        assert_eq!(disposed_with(&audit), [Data::Erase; 2], "{what}");
        assert_eq!(audit.objects().len(), 2, "{what}");
        assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
        assert_eq!(open_erases(&store)?, 0, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// Who has `orders` started again while the change is applied.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Retries {
    TheGraph,
    APerson,
}

/// The open change adds `rush-orders` and `audit`, which read what was there, and lets `email` read
/// `rush-orders` too. `orders` fails while `email` starts with that, and is tried again. Nothing
/// of what the change has brought is built once more or loses a sender.
#[tokio::test(start_paused = true)]
async fn u20_u5_a_retry_during_an_apply_takes_nothing_from_the_change() -> anyhow::Result<()> {
    for who in [Retries::TheGraph, Retries::APerson] {
        let what = format!("{who:?}");
        let both =
            "inputs: [{ from: big-orders, toPort: in }, { from: rush-orders, toPort: more }], \
                    config: { inputs: [in, more] }";
        let rush = "  rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, \
                    inputs: [orders] }\nreactions:";
        let second = DEFINITION.replacen("inputs: [big-orders]", both, 1);
        let second = second.replacen("reactions:", rush, 1) + AUDIT;
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let names = ["orders", "rush-orders", "email", "audit"];
        let [orders, rush, email, audit] = names.map(|name| scripts.script(name));
        let begins = email.hold(Hook::Start);
        let change = core
            .apply(yaml(&second)?)
            .all_or_nothing(HOUR)
            .into_future();
        let revision = in_time("the change", change).await?.revision;
        entered(&begins).await?;
        orders.fail_next(
            Hook::Run,
            match who {
                Retries::TheGraph => Error::retryable("not now"),
                Retries::APerson => Error::permanent("no"),
            },
        );
        if who == Retries::APerson {
            while state(&core, "orders").await? != LifecycleState::Failed {
                a_moment().await;
            }
            in_time("the retry", core.retry_component("orders")).await?;
        } else {
            called(&orders, Hook::Start, 2).await?;
        }
        a_moment().await;
        assert_eq!(reads(&core, "audit")?, ["big-orders"], "{what}");
        begins.release();
        let ended = in_time("the change", core.settled(revision)).await?.ended;
        assert_eq!(ended, ChangeEnd::Applied, "{what}");
        settle(&core).await?;
        for (script, objects) in [(&rush, 1), (&audit, 1), (&email, 2), (&orders, 1)] {
            assert_eq!(
                script.objects().len(),
                objects,
                "{what}: {:?}",
                script.hooks()
            );
        }
        let mut senders = reads(&core, "email")?;
        senders.sort();
        assert_eq!(senders, ["big-orders", "rush-orders"], "{what}");
        assert_eq!(core.needs_fixing().await?, [], "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// `email` waits for `rush-orders`. An earlier change adds that one, and gives `email` another
/// sender; the open change lets `email` read it again. So `email` begins with the apply, and
/// when it fails the change goes back.
#[tokio::test(start_paused = true)]
async fn u5_a_component_that_an_earlier_change_lets_begin_is_one_of_the_open_change(
) -> anyhow::Result<()> {
    let with = |reads: &str, audit: usize, more: &str| {
        let sources = "sources:\n  returns: { kind: test.source/scripted }\n";
        let models = format!("continuousModels:\n{more}");
        let setting = format!("none, config: {{ keptSetting: {audit} }},");
        DEFINITION
            .replacen("sources:\n", sources, 1)
            .replacen("continuousModels:\n", &models, 1)
            .replacen("inputs: [big-orders]", &format!("inputs: [{reads}]"), 1)
            + &AUDIT.replacen("none,", &setting, 1)
    };
    let without_returns = |definition: &str| {
        let mut definition = yaml(definition)?;
        definition.sources.remove("returns");
        anyhow::Ok(definition)
    };
    let rush = "  rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, \
                inputs: [orders] }\n";
    let scripts = Scripts::new();
    let core = started(&scripts, &with("rush-orders", 1, "")).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Blocked);
    let [returns, email, audit] = ["returns", "email", "audit"].map(|name| scripts.script(name));
    let first = without_returns(&with("big-orders", 1, rush))?;
    begins_the_earlier_one(&core, &returns, first).await?;
    let builds = audit.hold(Hook::Initialize);
    let second = without_returns(&with("rush-orders", 2, rush))?;
    let revision = opens(&core, second, &builds).await?;
    tries_again(&returns, false).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Blocked);
    email.fail_next(Hook::Start, Error::permanent("no"));
    builds.release();
    let ended = in_time("the change", core.settled(revision)).await?.ended;
    assert!(is_put_back_for(&ended, "email"), "{ended:?}");
    settle(&core).await?;
    assert_eq!(reads(&core, "email")?, ["big-orders"]);
    assert_eq!(core.status().await?.error, None);
    ends(&core).await
}

/// An earlier change gives `big-orders` another sender, and its new object is not built when
/// the open change gives it a setting and adds `audit`. When that is withdrawn, it gets the
/// object of the earlier one, and not one more.
#[tokio::test(start_paused = true)]
async fn p5_u5_an_exchange_of_an_earlier_change_goes_on_after_a_put_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let others = "sources:\n  others: { kind: test.source/scripted }\n";
    let first = DEFINITION.replacen("sources:\n", others, 1);
    let core = started(&scripts, &first).await?;
    let [others, model] = ["others", "big-orders"].map(|name| scripts.script(name));
    let builds = model.hold(Hook::Initialize);
    let first = first.replacen("inputs: [orders]", "inputs: [others]", 1);
    in_time("the change", core.apply(yaml(&first)?).into_future()).await?;
    entered(&builds).await?;
    let inputs = "inputs: [others]";
    let setting = format!("{inputs}, config: {{ keptSetting: 2 }}");
    let second = yaml(&(first.replacen(inputs, &setting, 1) + AUDIT))?;
    let change = core.apply(second).all_or_nothing(HOUR).into_future();
    let revision = in_time("the change", change).await?.revision;
    a_moment().await;
    let built = model.count(Hook::Build);
    comes_to_its_end(&core, revision, true, &builds).await?;
    assert_eq!(reads(&core, "big-orders")?, ["others"]);
    assert_eq!(model.count(Hook::Build), built, "{:?}", model.hooks());
    assert_eq!(model.count(Hook::Start), 2, "{:?}", model.hooks());
    push(&others, 1).await?;
    a_moment().await;
    assert_eq!(model.received().len(), 1);
    assert_eq!(core.status().await?.error, None);
    ends(&core).await
}
