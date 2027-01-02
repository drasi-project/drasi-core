// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The end of the keeping of the configuration on disk (rules 45 to 49 of
//! `lib/spec/rules/drasilib-as-a-unit.md`; `accept` and `newInstance` of
//! `lib/spec/drasilib_unit.qnt`), through the public API of DrasiLib only.
//!
//! The running example is that of [`super::supplied`]: an instance keeps `orders` and
//! `big-orders` on disk, and the program hands over the object of the reaction `email`.

use std::{
    collections::BTreeSet,
    path::Path,
    pin::pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::contract::prelude::*;
use drasi_core::{
    graph::{IndexBundle, StateStore, StorageDurability, StorageOwner, StoreInventory},
    interface::IndexError,
};
use drasi_lib::{
    definition::{Entry, ExportOptions, GraphDefinition},
    graph::LifecycleState,
    management::{PermanentValues, Request, StoredConfiguration},
    status::{ChangeEnd, ChangeStatus, Flow, Persistence},
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Hook, Scripts};
use futures::StreamExt;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::new_data_path::{builder, in_time, push, settle};
use super::stores::{on_disk, STORE};
use super::supplied::{ended, refused, state, yaml, Email, NoSettings, Report, AUDIT, SHOP};
use crate::support::{kept_store::KeptStore, scripted_instance::entered, wait_status};

/// The time limit of a change that no test waits for.
const HOUR: Duration = Duration::from_secs(3600);

/// The next program opens what `store` has, and starts it.
async fn opened(scripts: &Scripts, store: &KeptStore) -> anyhow::Result<DrasiLib> {
    let program = builder(scripts, SHOP).with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    Ok(core)
}

/// Hands over `email`, which ends the keeping, and gives the revision.
async fn takes_email(core: &DrasiLib) -> anyhow::Result<u64> {
    let request = core.add_reaction("email", Email::entry(&Report::default()));
    let revision = request.ending_persistence().await?.revision;
    settle(core).await?;
    assert_eq!(state(core, "email").await?, LifecycleState::Running);
    Ok(revision)
}

async fn persistence(core: &DrasiLib) -> anyhow::Result<Persistence> {
    Ok(core.status().await?.persistence)
}

async fn applied(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<u64> {
    let revision = core.apply(request).await?.revision;
    settle(core).await?;
    Ok(revision)
}

async fn names(core: &DrasiLib) -> anyhow::Result<Vec<String>> {
    let components = core.components(Default::default()).await?;
    let mut names: Vec<_> = components.into_iter().map(|it| it.name).collect();
    names.sort();
    Ok(names)
}

async fn snapshots(core: &DrasiLib) -> anyhow::Result<Vec<String>> {
    let snapshots = core.snapshots().await?;
    Ok(snapshots.into_iter().map(|it| it.name).collect())
}

fn stored(store: &KeptStore) -> StoredConfiguration {
    store.stored().clone()
}

fn audit() -> anyhow::Result<Request> {
    Ok(Request::merge(yaml(AUDIT)?))
}

/// [`SHOP`] with this setting of `big-orders`.
fn shop_with(setting: u64) -> anyhow::Result<GraphDefinition> {
    let inputs = "bootstrap: none, inputs: [orders]";
    let changed = format!("{inputs}, config: {{ setting: {setting} }}");
    yaml(&SHOP.replace(inputs, &changed))
}

#[tokio::test]
async fn u7_keeping_ends_at_the_object() -> anyhow::Result<()> {
    let core = opened(&Scripts::new(), &KeptStore::default()).await?;
    assert_eq!(persistence(&core).await?, Persistence::Kept);
    let last_on_disk = core.configuration()?.revision;
    assert_eq!(takes_email(&core).await?, last_on_disk + 1);
    let kept_no_longer = Persistence::Ended { last_on_disk };
    assert_eq!(persistence(&core).await?, kept_no_longer);

    // The second object needs no word, and ends nothing again.
    let second = Report::default();
    let added = core.add_reaction("invoice", Email::entry(&second)).await?;
    assert_eq!(added.revision, last_on_disk + 2);
    assert!(!added.receipt.durable);
    settle(&core).await?;
    assert_eq!(second.calls(), ["initialize", "start"]);
    assert_eq!(persistence(&core).await?, kept_no_longer);
    ended(core).await
}

#[tokio::test]
async fn u7_the_store_keeps_the_point_before() -> anyhow::Result<()> {
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = opened(&scripts, &store).await?;
    core.save_snapshot("before").await?;
    let before = stored(&store);
    let last_on_disk = before.load()?.revision;
    takes_email(&core).await?;
    assert_eq!(stored(&store), before);

    applied(&core, audit()?).await?;
    applied(&core, Request::merge(shop_with(2)?)).await?;
    applied(&core, Request::removal("audit")).await?;
    applied(&core, Request::make_permanent(PermanentValues::All)).await?;
    applied(&core, shop_with(3)?).await?;
    assert_eq!(names(&core).await?, ["big-orders", "orders"]);
    core.save_snapshot("after").await?;
    core.delete_snapshot("before").await?;
    assert_eq!(snapshots(&core).await?, ["after"]);
    let whole = core.apply(shop_with(4)?).all_or_nothing(HOUR).await?;
    let settled = in_time("the change", core.settled(whole.revision)).await?;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    assert_eq!(stored(&store), before);
    let kept_no_longer = Persistence::Ended { last_on_disk };
    assert_eq!(persistence(&core).await?, kept_no_longer);
    ended(core).await?;
    assert_eq!(stored(&store), before);

    // The snapshot that was deleted after the point is still on disk.
    let next = opened(&scripts, &store).await?;
    assert_eq!(snapshots(&next).await?, ["before"]);
    ended(next).await
}

#[tokio::test]
async fn u7_a_store_that_refuses_does_not_matter_after_the_point() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let core = opened(&Scripts::new(), &store).await?;
    // The acceptance of the object is no write of the store either.
    store.refuse_commits(usize::MAX);
    let revision = takes_email(&core).await?;
    assert_eq!(applied(&core, audit()?).await?, revision + 1);
    assert_eq!(
        applied(&core, Request::removal("email")).await?,
        revision + 2
    );
    assert_eq!(names(&core).await?, ["audit", "big-orders", "orders"]);
    ended(core).await
}

#[tokio::test]
async fn u7_a_new_instance_starts_from_the_revision_before() -> anyhow::Result<()> {
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = opened(&scripts, &store).await?;
    let before = core.configuration()?;
    takes_email(&core).await?;
    applied(&core, audit()?).await?;
    ended(core).await?;

    let next = opened(&scripts, &store).await?;
    assert_eq!(next.configuration()?, before);
    assert_eq!(names(&next).await?, ["big-orders", "orders"]);
    assert_eq!(persistence(&next).await?, Persistence::Kept);
    let journal = next.configuration_changes(0).await?;
    assert_eq!(journal.last().map(|it| it.revision), Some(before.revision));
    // It keeps again, and it takes no object without the word again.
    let request = next.add_reaction("email", Email::entry(&Report::default()));
    let answer = request.await;
    assert!(
        matches!(answer, Err(DrasiError::WouldEndPersistence { .. })),
        "{answer:?}"
    );
    let kept = applied(&next, audit()?).await?;
    assert_eq!(kept, before.revision + 1);
    assert_eq!(stored(&store).load()?.revision, kept);
    ended(next).await
}

/// Rules 47 and 48: the switches of that moment go along into memory, and a later command writes
/// nothing to the disk.
#[tokio::test]
async fn u47_a_switch_is_in_memory_when_the_keeping_has_ended() -> anyhow::Result<()> {
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = opened(&scripts, &store).await?;
    core.set_flow("orders", Flow::Off).await?;
    takes_email(&core).await?;
    let before = stored(&store);
    let flow = async |core: &DrasiLib, name: &str| core.component(name).await.map(|it| it.flow);
    assert_eq!(flow(&core, "orders").await?, Flow::Off);
    core.set_flow("orders", Flow::On).await?;
    core.set_flow("big-orders", Flow::Off).await?;
    assert_eq!(flow(&core, "orders").await?, Flow::On);
    assert_eq!(flow(&core, "big-orders").await?, Flow::Off);
    assert_eq!(stored(&store), before);
    ended(core).await?;

    let next = opened(&scripts, &store).await?;
    assert_eq!(flow(&next, "orders").await?, Flow::Off);
    assert_eq!(flow(&next, "big-orders").await?, Flow::On);
    ended(next).await
}

#[tokio::test]
async fn u7_a_crash_at_the_object_leaves_the_point_before() -> anyhow::Result<()> {
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = opened(&scripts, &store).await?;
    let before = core.configuration()?;
    let request = core.add_reaction("email", Email::entry(&Report::default()));
    let accepted = request.ending_persistence().await?;
    let crashed = KeptStore::of(stored(&store));
    assert_eq!(accepted.revision, before.revision + 1);
    assert!(!accepted.receipt.durable);

    let next = opened(&Scripts::new(), &crashed).await?;
    assert_eq!(next.configuration()?.revision, before.revision);
    assert_eq!(next.configuration()?.desired, before.desired);
    assert_eq!(next.receipt(accepted.request_id()).await?, None);
    assert_eq!(persistence(&next).await?, Persistence::Kept);
    ended(next).await?;
    ended(core).await
}

#[tokio::test]
async fn u7_keeping_does_not_begin_again() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let core = opened(&Scripts::new(), &store).await?;
    let before = stored(&store);
    let last_on_disk = takes_email(&core).await? - 1;
    applied(&core, Request::removal("email")).await?;
    // Nothing of the program is left, and the configuration is still in memory only.
    core.export_definition(ExportOptions::default()).await?;
    let audit = applied(&core, audit()?).await?;
    let kept_no_longer = Persistence::Ended { last_on_disk };
    assert_eq!(persistence(&core).await?, kept_no_longer);
    let journal = core.configuration_changes(audit - 1).await?;
    let receipt = core.receipt(&journal[0].request_id).await?;
    assert!(!receipt.expect("the receipt").durable);
    core.stop().await?;
    core.start().await?;
    assert_eq!(persistence(&core).await?, kept_no_longer);
    assert_eq!(stored(&store), before);
    ended(core).await
}

/// No request of the public API previews an object: the unit test
/// `u7_a_preview_ends_no_keeping` does.
#[tokio::test]
async fn u7_a_refused_object_does_not_end_the_keeping() -> anyhow::Result<()> {
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = opened(&scripts, &store).await?;
    let revision = core.configuration()?.revision;
    let report = Report::default();

    let fault = core.add_source("email", Email::entry(&report));
    let (places, _) = refused(fault.ending_persistence().await);
    assert_eq!(places, ["sources.email.kind"]);
    let wrong = core.add_reaction("email", Email::entry(&report));
    let wrong = wrong.expected_revision(77).ending_persistence().await;
    assert!(matches!(wrong, Err(DrasiError::RevisionConflict { .. })));
    assert_eq!(persistence(&core).await?, Persistence::Kept);

    let build = scripts.script("big-orders").hold(Hook::Initialize);
    let open = core.apply(shop_with(2)?).all_or_nothing(HOUR).await?;
    entered(&build).await?;
    let during = core.add_reaction("email", Email::entry(&report));
    let during = during.ending_persistence().await;
    assert!(
        matches!(&during, Err(DrasiError::ChangeInProgress { open: during })
            if *during == open.revision),
        "{during:?}"
    );
    assert_eq!(persistence(&core).await?, Persistence::Kept);
    build.release();
    in_time("the change", core.settled(open.revision)).await?;
    assert_eq!(report.calls(), ["drop"; 3]);

    // The store has the change that was open, and every later one.
    let kept = applied(&core, audit()?).await?;
    assert_eq!(kept, revision + 2);
    assert_eq!(stored(&store).load()?.revision, kept);
    assert_eq!(persistence(&core).await?, Persistence::Kept);
    ended(core).await
}

#[tokio::test]
async fn u7_a_put_back_does_not_bring_the_keeping_back() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let core = opened(&Scripts::new(), &store).await?;
    let before = stored(&store);
    let last_on_disk = core.configuration()?.revision;
    let kept_no_longer = Persistence::Ended { last_on_disk };
    let mut statuses = pin!(core.watch());
    let first = in_time("the status", statuses.next()).await;
    assert_eq!(first.expect("a status").persistence, Persistence::Kept);

    let email = Report::holding("initialize");
    let request = core.add_reaction("email", Email::entry(&email));
    let request = request.all_or_nothing(HOUR).ending_persistence();
    let revision = request.await?.revision;
    email.has("initialize").await;
    assert_eq!(persistence(&core).await?, kept_no_longer);
    // Each status has the end of the keeping with the revision that ended it.
    loop {
        let status = in_time("the status", statuses.next()).await;
        let status = status.expect("a status");
        if status.accepted_revision == revision {
            assert_eq!(status.persistence, kept_no_longer);
            assert!(matches!(status.change, ChangeStatus::Changing));
            break;
        }
        assert_eq!(status.persistence, Persistence::Kept);
    }
    let withdrawal = core.withdraw(revision);
    let (put_back, ()) = tokio::join!(withdrawal, async { email.release() });
    assert_eq!(put_back?, revision + 1);
    settle(&core).await?;
    let end = in_time("the change", core.settled(revision)).await?.ended;
    assert!(matches!(end, ChangeEnd::PutBack { .. }), "{end:?}");
    assert_eq!(names(&core).await?, ["big-orders", "orders"]);
    assert_eq!(persistence(&core).await?, kept_no_longer);
    applied(&core, audit()?).await?;
    assert_eq!(persistence(&core).await?, kept_no_longer);
    ended(core).await?;
    assert_eq!(stored(&store), before);
    Ok(())
}

#[tokio::test]
async fn u7_what_was_before_the_point_is_still_read() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let core = opened(&Scripts::new(), &store).await?;
    core.save_snapshot("small").await?;
    let small = core.snapshot("small").await?;
    let second = || anyhow::Ok(core.apply(shop_with(2)?).request_id("second"));
    let with_two = second()?.await?;
    settle(&core).await?;
    let restore = || core.apply(Request::snapshot("small")).request_id("restore");
    let restored = restore().await?;
    settle(&core).await?;
    let before = core.configuration_changes(0).await?;
    takes_email(&core).await?;
    let revision = applied(&core, audit()?).await?;

    let journal = core.configuration_changes(0).await?;
    assert_eq!(journal[..before.len()], before);
    let revisions: Vec<_> = journal.iter().map(|it| it.revision).collect();
    assert_eq!(revisions, (1..=revision).collect::<Vec<_>>());
    assert_eq!(core.snapshot("small").await?, small);
    for (first, again) in [(with_two, second()?.await?), (restored, restore().await?)] {
        assert_eq!(again.receipt, first.receipt);
        assert!(again.receipt.durable);
        let read = core.receipt(first.request_id()).await?;
        assert_eq!(read, Some(first.receipt));
    }
    // The ID of an earlier request is no other request's.
    let other = core.apply(shop_with(5)?).request_id("second").await;
    assert!(
        matches!(other, Err(DrasiError::RequestConflict { .. })),
        "{other:?}"
    );
    assert_eq!(core.configuration()?.revision, revision);
    ended(core).await
}

#[tokio::test]
async fn u7_a_later_snapshot_is_in_memory_only() -> anyhow::Result<()> {
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = opened(&scripts, &store).await?;
    core.save_snapshot("before").await?;
    takes_email(&core).await?;
    applied(&core, Request::removal("email")).await?;
    applied(&core, audit()?).await?;
    core.save_snapshot("later").await?;
    // A name on disk is taken here too.
    core.save_snapshot("before").await.unwrap_err();
    assert_eq!(snapshots(&core).await?, ["before", "later"]);
    applied(&core, Request::removal("audit")).await?;
    applied(&core, Request::snapshot("later")).await?;
    assert_eq!(names(&core).await?, ["audit", "big-orders", "orders"]);
    applied(&core, Request::snapshot("before")).await?;
    assert_eq!(names(&core).await?, ["big-orders", "orders"]);
    ended(core).await?;

    let next = opened(&scripts, &store).await?;
    assert_eq!(snapshots(&next).await?, ["before"]);
    ended(next).await
}

/// The revision of each record of the source of configuration changes, and none for its
/// starting data.
struct Revisions(UnboundedSender<Option<i64>>);

#[component("example/revisions")]
impl Reaction for Revisions {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("only the program has the revisions"))
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        let is_change = |change: &&Change| {
            let label = change.item().and_then(|item| item.label());
            change.is_insert() && label == Some("ConfigurationChange")
        };
        let change = record.changes().iter().find(is_change);
        let revision = change.and_then(|change| change.whole_number("revision"));
        if record.is_starting_data() || revision.is_some() {
            let _ = self.0.send(revision);
        }
        Ok(())
    }
}

async fn next(revisions: &mut UnboundedReceiver<Option<i64>>) -> anyhow::Result<Option<u64>> {
    let revision = in_time("the revision", revisions.recv()).await;
    let revision = revision.expect("the reaction is there");
    Ok(revision.map(u64::try_from).transpose()?)
}

/// A reader that works over the point, and one whose source is stopped over it.
#[tokio::test]
async fn u7_a_reader_of_the_configuration_gets_every_change() -> anyhow::Result<()> {
    for is_stopped in [false, true] {
        let (sent, mut revisions) = unbounded_channel();
        let core = builder(&Scripts::new(), SHOP)
            .with_component_fn::<Revisions>(move |_, _| Ok(Revisions(sent.clone())))
            .with_configuration_store(Arc::new(KeptStore::default()))
            .with_source("changes", Entry::kind("drasi.source/configuration-changes"))
            .with_reaction(
                "journal",
                Entry::kind(<Revisions as Component>::KIND).input("changes"),
            );
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        assert_eq!(next(&mut revisions).await?, None);
        let first = core.configuration()?.revision;
        if is_stopped {
            core.stop_component("changes").await?;
        }
        applied(&core, audit()?).await?;
        takes_email(&core).await?;
        applied(&core, Request::removal("audit")).await?;
        let last = applied(&core, Request::removal("email")).await?;
        assert_eq!(last, first + 4);
        if is_stopped {
            assert!(revisions.try_recv().is_err());
            core.start_component("changes").await?;
        }
        for revision in first + 1..=last {
            assert_eq!(next(&mut revisions).await?, Some(revision));
        }
        ended(core).await?;
        assert!(revisions.try_recv().is_err());
    }
    Ok(())
}

/// A store on disk that knows whose data it was told to erase, when it had data of them.
struct Told {
    disk: Arc<dyn StateStore>,
    erased: Mutex<BTreeSet<String>>,
}

#[async_trait]
impl StateStore for Told {
    async fn create_indexes(
        &self,
        scope: &str,
        owner: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        self.disk.create_indexes(scope, owner).await
    }

    fn durability(&self) -> StorageDurability {
        self.disk.durability()
    }

    async fn inventory(&self) -> Result<StoreInventory, IndexError> {
        self.disk.inventory().await
    }

    async fn erase_owner(&self, owner: &StorageOwner) -> Result<(), IndexError> {
        if owners(&*self.disk)
            .await
            .is_ok_and(|it| it.contains(owner.owner.as_str()))
        {
            let mut erased = self.erased.lock().expect("whose data was erased");
            erased.insert(owner.owner.to_string());
        }
        self.disk.erase_owner(owner).await
    }
}

fn told(path: &Path) -> anyhow::Result<Arc<Told>> {
    Ok(Arc::new(Told {
        disk: on_disk(path, false)?,
        erased: Mutex::default(),
    }))
}

/// The components that have data in the store. DrasiLib has its own record there.
async fn owners(store: &dyn StateStore) -> anyhow::Result<BTreeSet<String>> {
    let StoreInventory::Listed { owners, .. } = store.inventory().await? else {
        anyhow::bail!("the store lists nothing");
    };
    let components = owners.into_iter();
    let components = components.filter(|owner| !owner.scope.starts_with("made-with/"));
    Ok(components.map(|owner| owner.owner.to_string()).collect())
}

/// An instance adds the continuous model `audit` after the point. It and `big-orders` have
/// data in `disk`. Then the next instance starts, and has cleaned up: whose data was there
/// before, whose is there now, and whose the store was told to erase.
struct Erased {
    big_orders: String,
    audit: String,
    before: BTreeSet<String>,
    after: BTreeSet<String>,
    erased: BTreeSet<String>,
}

/// Waits for the end of the orphan clean-up of the last start. Nothing tells it, so it asks.
async fn is_cleaned_up(core: &DrasiLib) -> anyhow::Result<()> {
    let done = async {
        while !core.status().await?.orphan_cleanup.is_done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::Ok(())
    };
    in_time("the clean-up", done).await
}

async fn next_instance_with_data() -> anyhow::Result<Erased> {
    let folder = tempfile::tempdir()?;
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let keeps = "stateStore: disk, config: { needs: [indexStore] }";
    let inputs = "bootstrap: none, inputs: [orders]";
    let text = SHOP.replace(inputs, &format!("{inputs}, {keeps}")) + STORE;
    let audit = format!(
        "version: 1\ncontinuousModels: {{ audit: {{ kind: test.continuous-model/scripted, {inputs}, {keeps} }} }}"
    );
    let program = |disk: Arc<Told>| {
        builder(&scripts, &text)
            .with_state_store("disk", disk)
            .with_configuration_store(Arc::new(store.clone()))
    };
    let disk = told(folder.path())?;
    let core = program(disk.clone()).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    takes_email(&core).await?;
    applied(&core, Request::merge(yaml(&audit)?)).await?;
    push(&scripts.script("orders"), 1).await?;
    for model in ["audit", "big-orders"] {
        let got = scripts.script(model).wait_records(1).await;
        got.map_err(anyhow::Error::msg)?;
    }
    in_time("the work", core.idle()).await?;
    let big_orders = core.component("big-orders").await?.id.to_string();
    let audit = core.component("audit").await?.id.to_string();
    let before = owners(&*disk).await?;
    assert_eq!(disk.erased.lock().expect("whose data").len(), 0);
    ended(core).await?;
    drop(disk);

    let disk = told(folder.path())?;
    let core = program(disk.clone()).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    is_cleaned_up(&core).await?;
    let after = owners(&*disk).await?;
    ended(core).await?;
    let erased = disk.erased.lock().expect("whose data").clone();
    Ok(Erased {
        big_orders,
        audit,
        before,
        after,
        erased,
    })
}

#[tokio::test]
async fn u7_data_of_a_component_that_was_not_kept_is_erased() -> anyhow::Result<()> {
    let data = next_instance_with_data().await?;
    assert!(data.before.contains(&data.audit));
    assert!(!data.after.contains(&data.audit));
    assert!(data.erased.contains(&data.audit));
    Ok(())
}

#[tokio::test]
async fn u7_a_component_of_the_store_keeps_its_data() -> anyhow::Result<()> {
    let data = next_instance_with_data().await?;
    assert!(data.before.contains(&data.big_orders));
    assert!(data.after.contains(&data.big_orders));
    assert!(!data.erased.contains(&data.big_orders));
    Ok(())
}

/// `newInstance`, rule 49: nothing comes between the first write of `audit` and the end of
/// the instance. Until `audit` comes nothing uses the store.
#[tokio::test]
async fn u7_data_of_a_component_added_just_before_the_end_is_erased() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let text = format!("{SHOP}{STORE}");
    let program = |disk: Arc<Told>| {
        builder(&scripts, &text)
            .with_state_store("disk", disk)
            .with_configuration_store(Arc::new(store.clone()))
    };
    let disk = told(folder.path())?;
    let core = program(disk.clone()).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    takes_email(&core).await?;
    let audit = "version: 1\ncontinuousModels: { audit: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders], stateStore: disk, config: { needs: [indexStore] } } }";
    core.apply(Request::merge(yaml(audit)?)).await?;
    let script = scripts.script("audit");
    wait_status(&core, "audit", LifecycleState::Running).await;
    push(&scripts.script("orders"), 1).await?;
    script.wait_records(1).await.map_err(anyhow::Error::msg)?;
    let audit = core.component("audit").await?.id.to_string();
    ended(core).await?;
    assert!(owners(&*disk).await?.contains(&audit));
    drop(disk);

    let disk = told(folder.path())?;
    let core = program(disk.clone()).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    is_cleaned_up(&core).await?;
    assert!(!owners(&*disk).await?.contains(&audit));
    let erased = disk.erased.lock().expect("whose data").clone();
    assert_eq!(erased, BTreeSet::from([audit]));
    ended(core).await
}

/// The process ends between the acceptance of `email` and its build.
#[tokio::test]
async fn u7_a_crash_before_the_build_leaves_nothing_behind() -> anyhow::Result<()> {
    let (folder, next_folder) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let store = KeptStore::default();
    let text = format!("{SHOP}{STORE}");
    let program = |scripts: &Scripts, disk: Arc<Told>, store: &KeptStore| {
        builder(scripts, &text)
            .with_state_store("disk", disk)
            .with_configuration_store(Arc::new(store.clone()))
    };
    let core = program(&Scripts::new(), told(folder.path())?, &store);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let email = "version: 1\nreactions: { email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders], stateStore: disk, config: { needs: [indexStore] } } }";
    core.apply(Request::merge(yaml(email)?)).await?;
    // Nothing of it was written.
    let crashed = KeptStore::of(stored(&store));
    settle(&core).await?;
    ended(core).await?;

    let disk = told(next_folder.path())?;
    let core = program(&Scripts::new(), disk.clone(), &crashed);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    let email = core.component("email").await?.id.to_string();
    applied(&core, Request::removal("email")).await?;
    assert!(!owners(&*disk).await?.contains(&email));
    in_time("the stop", core.stop()).await?;
    in_time("the start", core.start()).await?;
    is_cleaned_up(&core).await?;
    let cleanup = core.status().await?.orphan_cleanup;
    assert_eq!(cleanup.orphans, []);
    ended(core).await
}
