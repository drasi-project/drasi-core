// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A program opens an instance whose store has an all-or-nothing change of an earlier
//! program: rule 56 of `lib/spec/rules/drasilib-as-a-unit.md` (`newInstance` of
//! `lib/spec/drasilib_unit.qnt`).
//!
//! The change gives `big-orders` a setting that makes it begin again, adds `audit` and
//! removes `email`. The program ended while the change was open, or after it was applied and
//! before `email` was erased. The last test takes each write of the store as the end of the
//! program, also for the same change in best effort.

use std::{
    collections::BTreeSet,
    fmt::Debug,
    future::IntoFuture as _,
    sync::{Arc, Mutex},
    time::Duration,
};

use drasi_contracts::configuration_change::{ChangeMode, ConfigurationChange, PutBackReason};
use drasi_contracts::contract::{Change, Data, Error, Node};
use drasi_lib::{
    definition::{ExportOptions, GraphDefinitionExt as _},
    graph::LifecycleState,
    management::StoredConfiguration,
    status::{ChangeEnd, ChangeStatus, ComponentFilter},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Script, ScriptedStateStore, Scripts, With};
use serde_json::Value as Json;

use super::unit_change::HOUR;
use crate::support::{
    kept_store::KeptStore,
    scripted_instance::{
        builder, disposed_with, in_time, settle, state, yaml, DEFINITION as BEFORE,
    },
    wait_status,
};

const RUNNING: LifecycleState = LifecycleState::Running;

fn after() -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    let changed = BEFORE.replace(inputs, &format!("{inputs}, config: {{ setting: 2 }}"));
    let email = "email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }";
    let audit = "audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }";
    changed.replace(email, audit)
}

/// The next program opens what `store` has, and starts it.
async fn started(scripts: &Scripts, store: &KeptStore) -> anyhow::Result<DrasiLib> {
    let program = builder(scripts, BEFORE).with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    Ok(core)
}

async fn shut_down(core: DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A store whose last entry is the all-or-nothing change, which is open.
async fn with_an_open_change() -> anyhow::Result<StoredConfiguration> {
    let scripts = Scripts::new();
    let store = KeptStore::default();
    let core = started(&scripts, &store).await?;
    let mut stored = store.stored().clone();
    // The same change in best effort gives the entry.
    let accepted = core.apply(yaml(&after())?).await?.receipt;
    let desired = core.configuration()?.desired;
    shut_down(core).await?;
    let mode = ChangeMode::AllOrNothing;
    let change = accepted
        .change
        .map(|change| ConfigurationChange { mode, ..change });
    let creation = accepted.creation.as_ref();
    stored.commit(1, &accepted.request_id, &desired, creation, change.as_ref())?;
    assert!(stored.load()?.open_change().is_some());
    Ok(stored)
}

/// The setting that each object was built with.
fn settings(script: &Script) -> Vec<Option<Json>> {
    let calls = script.calls().into_iter();
    let built = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => Some(settings.setting),
        _ => None,
    });
    built.collect()
}

#[tokio::test]
async fn u5_a_new_process_puts_an_open_change_back() -> anyhow::Result<()> {
    let store = KeptStore::of(with_an_open_change().await?);
    let before = store.stored().configuration_changes(0)?;
    for _ in 0..2 {
        let scripts = Scripts::new();
        let core = started(&scripts, &store).await?;
        let journal = store.stored().configuration_changes(0)?;
        assert_eq!(journal.len(), before.len() + 1, "it is put back once");
        let entry = &journal[before.len()];
        assert_eq!(entry.reverses, Some(2));
        assert_eq!(entry.reason, Some(PutBackReason::NewInstance));
        // No object was built for the change.
        assert_eq!(settings(&scripts.script("big-orders")), [None]);
        assert_eq!(scripts.script("audit").calls(), []);
        for name in ["orders", "big-orders", "email"] {
            assert_eq!(state(&core, name).await?, RUNNING, "{name}");
        }
        assert!(core.component("audit").await.is_err());
        let stored = store.stored().load()?;
        assert!(stored.open_change().is_none());
        assert_eq!(stored.pending_updates, []);
        assert_eq!(stored.pending_directives, []);
        shut_down(core).await?;
        assert_eq!(disposed_with(&scripts.script("email")), [Data::Keep]);
    }
    Ok(())
}

#[tokio::test]
async fn u5_a_new_process_finishes_the_removals_of_a_closed_change() -> anyhow::Result<()> {
    let mut stored = with_an_open_change().await?;
    let ended = stored.end_change(2)?;
    assert_eq!(ended.pending_directives.len(), 1);
    let store = KeptStore::of(stored);
    let scripts = Scripts::new();
    let core = started(&scripts, &store).await?;
    assert_eq!(store.stored().configuration_changes(0)?.len(), 2);
    assert_eq!(settings(&scripts.script("big-orders")), [Some(2.into())]);
    assert_eq!(state(&core, "audit").await?, RUNNING);
    let email = scripts.script("email");
    assert_eq!(disposed_with(&email), [Data::Erase]);
    assert_eq!(email.count(Hook::Start), 0);
    assert_eq!(store.stored().load()?.pending_directives, []);
    shut_down(core).await?;
    Ok(())
}

/// The configuration has the end of the change, and the store of a logged graph fails before the
/// graph hears of it. The change is over, as in a new process: each component comes back with what
/// the change gave it, and nothing is put back.
#[tokio::test(start_paused = true)]
async fn u5_a_change_that_has_ended_stays_when_the_store_of_the_graph_fails() -> anyhow::Result<()>
{
    let logged = "stateStores: { disk: { kind: drasi.state-store/application } }
graph: { kind: logged, stateStore: disk }
";
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let disk = Scripts::new().script("disk");
    let program = builder(&scripts, &format!("{BEFORE}{logged}"))
        .with_state_store("disk", Arc::new(ScriptedStateStore::new(&disk)))
        .with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;

    let says_the_end = store.hold_ends().await;
    let change = core.update_component("big-orders", |entry| entry.setting("setting", 2));
    let change = change.all_or_nothing(Duration::from_secs(600));
    let revision = in_time("the change", change.into_future()).await?.revision;
    in_time("its end", async {
        while store.stored().configuration_changes(0)?.len() < 2
            || store.stored().load()?.open_change().is_some()
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        anyhow::Ok(())
    })
    .await?;
    disk.fail_write(1);
    let order = Change::insert(Node::new("Order", "1"));
    assert!(scripts.script("orders").push("out", order).await.is_err());
    wait_status(&core, "big-orders", LifecycleState::Pending).await;
    drop(says_the_end);

    let settled = in_time("the graph", core.settled(revision)).await?;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    for name in ["orders", "big-orders", "email"] {
        wait_status(&core, name, RUNNING).await;
    }
    let (before, now) = (None, Some(2.into()));
    let built = settings(&scripts.script("big-orders"));
    assert_eq!(built, [before, now.clone(), now]);
    assert_eq!(core.needs_fixing().await?, []);
    shut_down(core).await
}

// ---------------------------------------------------------------------
// The program ends at any write of the store.
// ---------------------------------------------------------------------

/// How the change goes.
#[derive(Clone, Copy, Debug)]
enum Goes {
    BestEffort,
    /// In best effort. The new object of `big-orders` cannot be built.
    NotBuilt,
    AllOrNothing,
    /// All-or-nothing. The `start` of `audit` fails.
    PutBack,
}

/// What the store had after a write, and how many calls there were before it.
struct Write {
    stored: StoredConfiguration,
    calls: usize,
}

/// A program has ended after a write, and before the next one.
struct End {
    place: String,
    stored: StoredConfiguration,
    /// Who can have data: it has started by then, and the program did not tell it `Erase`
    /// before the write.
    has_data: BTreeSet<String>,
}

/// What a store has, in the name of a place.
fn words(stored: &StoredConfiguration) -> anyhow::Result<String> {
    let it = stored.load()?;
    let open = it.open_change().map_or("", |_| ", open");
    let (updates, erases) = (it.pending_updates.len(), it.pending_directives.len());
    let revision = it.revision;
    Ok(format!(
        "revision {revision}{open}, {updates} updates, {erases} erases"
    ))
}

/// The life of a program on a store.
struct Program {
    scripts: Scripts,
    store: KeptStore,
    writes: Arc<Mutex<Vec<Write>>>,
    /// The end that it goes on from.
    began: End,
}

impl Program {
    /// The program that goes on from this end.
    fn after(began: End) -> Self {
        let (scripts, store) = (Scripts::new(), KeptStore::of(began.stored.clone()));
        let writes = Arc::<Mutex<Vec<Write>>>::default();
        let (kept, called) = (writes.clone(), scripts.clone());
        store.after_each_write(move |stored| {
            let (stored, calls) = (stored.clone(), called.mark());
            let mut kept = kept.lock().expect("the writes");
            kept.push(Write { stored, calls });
        });
        Self {
            scripts,
            store,
            writes,
            began,
        }
    }

    /// Each end that it could have had.
    fn ends(&self) -> anyhow::Result<Vec<End>> {
        let (writes, calls) = (
            self.writes.lock().expect("the writes"),
            self.scripts.calls(),
        );
        let mut ends = Vec::new();
        for (number, write) in writes.iter().enumerate() {
            let next = writes
                .get(number + 1)
                .map_or(calls.len(), |next| next.calls);
            let mut has_data = self.began.has_data.clone();
            for (at, call) in calls[..next].iter().enumerate() {
                let is_before = at < write.calls;
                if call.hook == Hook::Start {
                    has_data.insert(call.component.clone());
                } else if is_before && call.with == With::Dispose(Data::Erase) {
                    has_data.remove(&call.component);
                }
            }
            let (place, stored) = (&self.began.place, write.stored.clone());
            let place = format!("{place}; write {}: {}", number + 1, words(&stored)?);
            ends.push(End {
                place,
                stored,
                has_data,
            });
        }
        Ok(ends)
    }

    /// It opens what the end before it left, starts, and has everything as it has to be.
    async fn goes_on(&self) -> anyhow::Result<()> {
        let core = started(&self.scripts, &self.store).await?;
        let checked = self.is_right(&core).await;
        shut_down(core).await?;
        checked
    }

    async fn is_right(&self, core: &DrasiLib) -> anyhow::Result<()> {
        let was = self.began.stored.load()?;
        let open = was.open_change().map(|open| open.revision);
        let mut journal = self.store.stored().configuration_changes(0)?;
        if open.is_some() {
            let entry = journal.pop().expect("the entry that puts it back");
            let why = (entry.reverses, entry.reason);
            is(
                "the last entry",
                why,
                (open, Some(PutBackReason::NewInstance)),
            )?;
        }
        let of_the_end = self.began.stored.configuration_changes(0)?;
        is("the journal", &journal, &of_the_end)?;
        let revision = was.revision + u64::from(open.is_some());
        is("the revision", core.configuration()?.revision, revision)?;

        let is_back = journal.last().is_some_and(|last| last.reverses.is_some());
        let (text, names, setting) = match open.is_some() || is_back || was.revision == 1 {
            true => (BEFORE.to_owned(), ["big-orders", "email", "orders"], None),
            false => (after(), ["audit", "big-orders", "orders"], Some(2.into())),
        };
        is("the export", export(core).await?, exported(&text).await?)?;
        let there = core.components(ComponentFilter::all()).await?;
        let mut there: Vec<_> = there.into_iter().map(|it| (it.name, it.state)).collect();
        there.sort_by(|(one, _), (other, _)| one.cmp(other));
        let run = names.map(|name| (name.to_owned(), RUNNING));
        is("the components", there, run.to_vec())?;
        for name in names {
            let setting = setting.clone().filter(|_| name == "big-orders");
            is(name, settings(&self.scripts.script(name)), vec![setting])?;
        }
        let status = core.status().await?;
        is("the status", status.change, ChangeStatus::Settled)?;
        is("what needs fixing", status.needs_fixing, Vec::new())?;
        let stored = self.store.stored().load()?;
        is("the open change", stored.open_change(), None)?;
        is("the updates", stored.pending_updates.len(), 0)?;
        is("the erases", stored.pending_directives.len(), 0)?;

        let names = names.map(str::to_owned);
        for name in self.began.has_data.iter().filter(|it| !names.contains(it)) {
            is(name, self.was_told_to_erase(name), true)?;
        }
        is("orders", self.was_told_to_erase("orders"), false)
    }

    fn was_told_to_erase(&self, name: &str) -> bool {
        disposed_with(&self.scripts.script(name)).contains(&Data::Erase)
    }
}

fn is<T: Debug + PartialEq>(what: &str, it: T, has_to_be: T) -> anyhow::Result<()> {
    anyhow::ensure!(it == has_to_be, "{what}: {it:?}, and not {has_to_be:?}");
    Ok(())
}

async fn export(core: &DrasiLib) -> anyhow::Result<String> {
    Ok(core
        .export_definition(ExportOptions::default())
        .await?
        .to_yaml())
}

/// What an instance with this definition exports.
async fn exported(definition: &str) -> anyhow::Result<String> {
    let core = builder(&Scripts::new(), definition).build().await?;
    export(&core).await
}

/// The first program, on a new store: it carries the change out.
async fn carries_out(change: Goes) -> anyhow::Result<Program> {
    let program = Program::after(End {
        place: format!("{change:?}"),
        stored: StoredConfiguration::new(None, true),
        has_data: BTreeSet::new(),
    });
    let core = started(&program.scripts, &program.store).await?;
    let [model, audit] = ["big-orders", "audit"].map(|name| program.scripts.script(name));
    let request = core.apply(yaml(&after())?);
    match change {
        Goes::BestEffort => request.await?,
        Goes::NotBuilt => {
            model.fail_next(Hook::Build, Error::permanent("no"));
            request.await?
        }
        Goes::AllOrNothing => request.all_or_nothing(HOUR).await?,
        Goes::PutBack => {
            audit.fail_next(Hook::Start, Error::permanent("no"));
            request.all_or_nothing(HOUR).await?
        }
    };
    settle(&core).await?;
    shut_down(core).await?;
    is("orders", program.was_told_to_erase("orders"), false)?;
    Ok(program)
}

/// The program that carries the change out ends after each of its writes in turn, and the next one
/// goes on. Then that one ends after each of its writes too.
#[tokio::test(start_paused = true)]
async fn u1_u5_the_next_process_goes_on_from_any_write() -> anyhow::Result<()> {
    let mut red = Vec::new();
    for change in [Goes::BestEffort, Goes::NotBuilt, Goes::AllOrNothing, Goes::PutBack] {
        let mut ends = carries_out(change).await?.ends()?;
        for _ in 0..2 {
            let mut later = Vec::new();
            for end in ends {
                let program = Program::after(end);
                if let Err(error) = program.goes_on().await {
                    red.push(format!("{}: {error:#}", program.began.place));
                }
                later.extend(program.ends()?);
            }
            ends = later;
        }
    }
    assert!(red.is_empty(), "{red:#?}");
    Ok(())
}
