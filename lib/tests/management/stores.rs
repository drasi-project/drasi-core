// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a component of the contract needs of the graph (K4, P6, P13): stores, an
//! identity and secrets, through the public API of DrasiLib.

use crate::support::query::Plugins;
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::contract::prelude::*;
use drasi_core::{
    graph::{
        BundleCleanup, InMemoryStateStore, IndexBundle, StateStore, StorageDurability,
        StorageOwner, StoreInventory,
    },
    interface::IndexError,
};
use drasi_lib::{
    definition::{
        ExportOptions, GraphDefinition, GraphDefinitionExt, ProviderDescriptor, ProviderRegistry,
        ResourceRole,
    },
    graph::{ConfigurationSchema, ImplementationIdentity, LifecycleState},
    management::Request,
    status::{Cause, Fix, LogSelector, Problem},
    DrasiLib, ShutdownCompletion,
};
use drasi_scripted_components::{Hook, Script, Scripts, With};
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};

use super::real_query::{
    builder, definition, in_time, lines, order, push, settled, waits, BIG_ORDERS, VERSIONS,
};
use crate::support::{definition::host_resources, wait_status, HostAccess};

pub const STORE: &str = "stateStores: { disk: { kind: drasi.state-store/application } }";

pub fn on_disk(path: &Path, has_archive: bool) -> anyhow::Result<Arc<dyn StateStore>> {
    let budget = RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?;
    let options = RocksIndexOptions::new(has_archive, false, budget);
    Ok(Arc::new(RocksDbGraphStateStore::new(path, options)))
}

/// The big orders with this text, and `stateStore: disk` of the query.
pub fn stored(query: &str) -> String {
    definition(query).replace(
        "    bootstrap: none",
        "    stateStore: disk\n    bootstrap: none",
    )
}

fn yaml(text: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(text)?)
}

/// `email` alone, with this entry beside its kind.
fn email_with(entry: &str) -> String {
    let query = "MATCH (o:Order) RETURN o.id AS id";
    let kind = "email: { kind: test.reaction/scripted,";
    definition(query).replace(kind, &format!("{kind} {entry},"))
}

async fn applied(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<()> {
    let revision = core.apply(request).await?.revision;
    in_time("the change", core.settled(revision)).await?;
    Ok(())
}

/// The one thing that needs fixing, at `component`, which waits in Pending.
async fn waits_for(core: &DrasiLib, component: &str) -> anyhow::Result<Cause> {
    wait_status(core, component, LifecycleState::Pending).await;
    let mut causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, component);
    Ok(causes.remove(0))
}

/// The need that waits, as (key, reason).
fn need(cause: &Cause) -> (&str, &str) {
    assert_eq!(cause.fix, Fix::ChangeDefinition);
    let problem = match &cause.problem {
        // The object that the component has goes on without it.
        Problem::UpdateWaits { on } => on,
        problem => problem,
    };
    match problem {
        Problem::NeedNotMet { key, reason, .. } => (key, reason),
        other => panic!("not a need: {other:?}"),
    }
}

/// How many components have data in the store. DrasiLib has its own record there.
pub async fn owners(store: &dyn StateStore) -> anyhow::Result<usize> {
    match store.inventory().await? {
        StoreInventory::Listed { owners, .. } => {
            let components = owners
                .iter()
                .filter(|owner| !owner.scope.starts_with("made-with/"));
            Ok(components.count())
        }
        StoreInventory::Unlisted => anyhow::bail!("the store lists nothing"),
    }
}

/// The graph is Settled and all three run. A query that starts empty misses what a
/// source sends before that (B1).
async fn all_run(core: &DrasiLib) -> anyhow::Result<()> {
    settled(core).await?;
    for name in ["orders", "big-orders", "email"] {
        wait_status(core, name, LifecycleState::Running).await;
    }
    Ok(())
}

/// One order, after [`all_run`].
async fn gets_an_order(scripts: &Scripts) -> anyhow::Result<()> {
    let email = scripts.script("email");
    push(&scripts.script("orders"), Change::insert(order("7", 100))).await?;
    waits(&email, 1).await?;
    let expected = r#"+ {"id":"7","total":100,"versions":1}"#;
    assert_eq!(lines(&email), [expected]);
    Ok(())
}

async fn two_versions(orders: &Script, email: &Script) -> anyhow::Result<()> {
    push(orders, Change::insert(order("7", 100))).await?;
    waits(email, 1).await?;
    // Two versions of one millisecond would be one.
    tokio::time::sleep(Duration::from_millis(5)).await;
    push(orders, Change::update(order("7", 250))).await?;
    waits(email, 2).await?;
    let first = r#"{"id":"7","total":100,"versions":1}"#;
    let last = r#"{"id":"7","total":250,"versions":2}"#;
    let expected = [format!("+ {first}"), format!("{first} > {last}")];
    assert_eq!(lines(email), expected);
    Ok(())
}

// ---------------------------------------------------------------------
// The store that `stateStore` names (C7).
// ---------------------------------------------------------------------

/// The store is free after the shutdown (P6), and a graph that logs no data begins
/// again in a new process (M1): the versions of the first run are not there, and the
/// start erases them, because the query of the first run had another id.
#[tokio::test]
async fn c7_p6_the_named_store_has_the_indexes_and_the_archive() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::of("a-store-on-disk");
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let text = stored(VERSIONS) + STORE;
    for run in 1..=2 {
        let store = on_disk(folder.path(), true)?;
        let core = builder(&scripts, &text).with_state_store("disk", store.clone());
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        all_run(&core).await?;
        if run == 1 {
            two_versions(&orders, &email).await?;
        } else {
            let runs = orders.wait_count(Hook::Run, 2).await;
            runs.map_err(anyhow::Error::msg)?;
            push(&orders, Change::insert(order("7", 100))).await?;
            waits(&email, 3).await?;
            assert_eq!(lines(&email)[2], r#"+ {"id":"7","total":100,"versions":1}"#);
        }
        in_time("the clean-up", async {
            while owners(&*store).await? != 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            anyhow::Ok(())
        })
        .await?;
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// A store on disk whose indexes do not close at the first call.
struct ClosesAtTheSecondCall {
    disk: Arc<dyn StateStore>,
    refused: Arc<AtomicBool>,
}

struct Closing {
    disk: Arc<dyn BundleCleanup>,
    refused: Arc<AtomicBool>,
}

#[async_trait]
impl StateStore for ClosesAtTheSecondCall {
    async fn create_indexes(
        &self,
        scope: &str,
        owner: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        let bundle = self.disk.create_indexes(scope, owner).await?;
        if scope.starts_with("made-with/") {
            return Ok(bundle);
        }
        let disk = bundle.cleanup().cloned().ok_or(IndexError::NotSupported)?;
        let refused = self.refused.clone();
        Ok(bundle.with_cleanup(Arc::new(Closing { disk, refused })))
    }

    fn durability(&self) -> StorageDurability {
        self.disk.durability()
    }

    fn has_archive(&self) -> bool {
        self.disk.has_archive()
    }

    async fn inventory(&self) -> Result<StoreInventory, IndexError> {
        self.disk.inventory().await
    }

    async fn erase_owner(&self, owner: &StorageOwner) -> Result<(), IndexError> {
        self.disk.erase_owner(owner).await
    }
}

#[async_trait]
impl BundleCleanup for Closing {
    fn cancel(&self) {
        self.disk.cancel();
    }

    async fn shutdown(&self) -> Result<(), IndexError> {
        if !self.refused.swap(true, Ordering::SeqCst) {
            return Err(IndexError::other(std::io::Error::other("disk is busy")));
        }
        self.disk.shutdown().await
    }

    async fn quiesce(&self) -> Result<(), IndexError> {
        self.disk.quiesce().await
    }
}

/// P6, P8: the store of a query does not close, so the clean-up of the query is asked for
/// again. It goes on then: the graph has not given the object up before its store was closed.
#[tokio::test]
async fn p6_p8_a_clean_up_whose_store_did_not_close_is_done_at_the_second_call(
) -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let store = Arc::new(ClosesAtTheSecondCall {
        disk: on_disk(folder.path(), true)?,
        refused: Arc::default(),
    });
    let text = stored(VERSIONS) + STORE;
    let core = builder(&scripts, &text).with_state_store("disk", store.clone());
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    let first = in_time("the shutdown", core.shutdown()).await;
    assert!(store.refused.load(Ordering::SeqCst));
    let told = format!("{first:?}");
    assert!(!told.contains("does not have the object"), "{told}");
    assert_eq!(first.completion, ShutdownCompletion::Complete, "{told}");
    Ok(())
}

#[tokio::test]
async fn p10_a_removed_query_leaves_nothing_in_its_store() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let store = on_disk(folder.path(), true)?;
    let text = stored(VERSIONS) + STORE;
    let core = builder(&scripts, &text).with_state_store("disk", store.clone());
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    push(&scripts.script("orders"), Change::insert(order("7", 100))).await?;
    waits(&scripts.script("email"), 1).await?;
    assert_eq!(owners(&*store).await?, 1);
    let removal = Request::merge(GraphDefinition::new());
    applied(&core, removal.remove("email").remove("big-orders")).await?;
    assert_eq!(owners(&*store).await?, 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// Another store is a new object that begins again there.
#[tokio::test]
async fn p10_a_query_that_moves_to_another_store_leaves_nothing_in_the_first() -> anyhow::Result<()>
{
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let both = "stateStores:
  disk: { kind: drasi.state-store/application }
  past: { kind: drasi.state-store/application }
";
    let text = stored(VERSIONS) + both;
    let disk = on_disk(&folder.path().join("disk"), true)?;
    let past = on_disk(&folder.path().join("past"), true)?;
    let core = builder(&scripts, &text)
        .with_state_store("disk", disk.clone())
        .with_state_store("past", past.clone());
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    gets_an_order(&scripts).await?;
    assert_eq!((owners(&*disk).await?, owners(&*past).await?), (1, 0));
    let moved = text.replace("stateStore: disk", "stateStore: past");
    applied(&core, yaml(&moved)?).await?;
    all_run(&core).await?;
    assert_eq!((owners(&*disk).await?, owners(&*past).await?), (0, 1));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn t2_a_query_waits_for_its_store_and_is_built_when_it_comes() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let core = builder(&scripts, &stored(VERSIONS))
        .with_state_store("disk", on_disk(folder.path(), true)?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    let cause = waits_for(&core, "big-orders").await?;
    let line = cause.to_string();
    assert!(
        line.starts_with("big-orders: store `disk` absent"),
        "{line}"
    );

    applied(
        &core,
        Request::merge(yaml(&format!("version: 1\n{STORE}"))?),
    )
    .await?;
    all_run(&core).await?;
    gets_an_order(&scripts).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// What a step wrote before it failed would stay in such a store.
#[tokio::test]
async fn a_store_that_cannot_undo_a_step_is_refused() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = stored(BIG_ORDERS) + STORE;
    let core = builder(&scripts, &text).with_state_store("disk", Arc::new(InMemoryStateStore));
    let core = core.build().await?;
    let started = in_time("the start", core.start()).await;
    let why = started.unwrap_err().to_string();
    assert!(
        why.starts_with("the instance started without big-orders")
            && why.contains("the store cannot commit or undo a step as one transaction"),
        "{why}"
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// K4: the store is there and has no archive. Another store ends the wait.
#[tokio::test]
async fn k4_p13_a_query_over_the_past_waits_for_a_store_with_an_archive() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let both = "stateStores:
  disk: { kind: drasi.state-store/application }
  past: { kind: drasi.state-store/application }
";
    let text = stored(VERSIONS) + both;
    let core = builder(&scripts, &text)
        .with_state_store("disk", on_disk(&folder.path().join("disk"), false)?)
        .with_state_store("past", on_disk(&folder.path().join("past"), true)?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    let cause = waits_for(&core, "big-orders").await?;
    let (key, reason) = need(&cause);
    assert_eq!(key, "stateStore");
    assert!(reason.contains("store `disk` keeps no archive"), "{reason}");

    applied(
        &core,
        yaml(&text.replace("stateStore: disk", "stateStore: past"))?,
    )
    .await?;
    all_run(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    gets_an_order(&scripts).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A store in memory gives an archive to the query that needs it, unless the definition
/// says that it keeps none: then the query waits.
#[tokio::test]
async fn k4_a_store_in_memory_that_keeps_no_archive_is_no_store_for_a_query_over_the_past(
) -> anyhow::Result<()> {
    let store = |config: &str| {
        format!("stateStores:\n  disk: {{ kind: drasi.state-store/memory{config} }}\n")
    };
    let without = store(", config: { enableArchive: false }");
    let past = stored(VERSIONS);
    let scripts = Scripts::new();
    let core = builder(&scripts, &(past.clone() + &without))
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    let cause = waits_for(&core, "big-orders").await?;
    let (key, reason) = need(&cause);
    assert_eq!(key, "stateStore");
    assert!(reason.contains("needs the earlier versions"), "{reason}");
    assert!(reason.contains("store `disk` keeps no archive"), "{reason}");
    // T4: the store keeps one after this change, and the query is built.
    let with = store(", config: { enableArchive: true }");
    applied(&core, Request::merge(yaml(&format!("version: 1\n{with}"))?)).await?;
    all_run(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    gets_an_order(&scripts).await?;
    // And it waits again when the store keeps none.
    applied(
        &core,
        Request::merge(yaml(&format!("version: 1\n{without}"))?),
    )
    .await?;
    assert_eq!(waits_for(&core, "big-orders").await?, cause);
    in_time("the shutdown", core.shutdown()).await.result?;
    // A store that says nothing of it gives one, and a query over the present needs none.
    for text in [past + &store(""), stored(BIG_ORDERS) + &without] {
        let core = builder(&Scripts::new(), &text).build().await?;
        in_time("the start", core.start()).await?;
        all_run(&core).await?;
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// `email` needs no archive, so a change of what its store in memory keeps is nothing to
/// it: the change is accepted, and `email` is not called for it.
#[tokio::test]
async fn t4_a_change_of_a_store_in_memory_that_still_fits_does_not_touch_its_user(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let memory = |archive: bool| {
        let config = format!("config: {{ enableArchive: {archive} }}");
        format!("stateStores: {{ disk: {{ kind: drasi.state-store/memory, {config} }} }}")
    };
    let text = email_with("stateStore: disk, config: { needs: [indexStore] }");
    let core = builder(&scripts, &(text + &memory(true))).build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    let life = || {
        let calls = scripts.script("email").calls().into_iter();
        calls.filter(|call| call.hook.is_life()).count()
    };
    let before = life();
    let without = yaml(&format!("version: 1\n{}", memory(false)))?;
    applied(&core, Request::merge(without)).await?;
    all_run(&core).await?;
    assert_eq!(life(), before);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `disk` becomes a store of another kind while a query that keeps its indexes there runs.
/// The data of the query would be lost, so the change is refused, and a merge of the store
/// alone gets the same answer as the whole definition.
#[tokio::test]
async fn t4_a_merge_of_a_store_is_refused_like_the_whole_definition() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let text = stored(VERSIONS) + STORE;
    let core = builder(&scripts, &text)
        .with_plugins(
            &Plugins::new(Arc::new(host_resources())).providers(provider_kind(
                ResourceRole::StateStore,
                "drasi.state-store/test",
            )?),
        )
        .with_state_store("disk", on_disk(folder.path(), true)?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;

    let another = |text: &str| yaml(&text.replace("state-store/application", "state-store/test"));
    let whole = another(&text)?;
    let alone = Request::merge(another(&format!("version: 1\n{STORE}"))?);
    let before = core.configuration()?;
    let mut answers = Vec::new();
    for request in [Request::from(whole), alone] {
        match core.apply(request).await {
            Ok(outcome) => anyhow::bail!("not refused: {outcome:?}"),
            Err(error) => answers.push(format!("{:#}", anyhow::Error::from(error))),
        }
        assert_eq!(core.configuration()?.revision, before.revision);
        assert_eq!(core.configuration()?.desired, before.desired);
        all_run(&core).await?;
    }
    let way = "declare the changed resource under another name";
    assert!(answers[0].contains(way), "{answers:?}");
    assert_eq!(answers[0], answers[1]);
    gets_an_order(&scripts).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The state of a component is in memory, so a component that needs it on disk waits.
#[tokio::test]
async fn k4_p13_a_component_that_needs_a_store_on_disk_waits() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = email_with("config: { needs: [stateStore] }");
    let core = builder(&scripts, &text).build().await?;
    in_time("the start", core.start()).await?;
    let cause = waits_for(&core, "email").await?;
    let (key, reason) = need(&cause);
    assert_eq!(key, "stateStore");
    assert!(reason.contains("a store on disk"), "{reason}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The answers of `validate`, `preview` and `apply` say what an unmet need will hold
/// back, as the list of what needs fixing says it afterwards (V1).
#[tokio::test]
async fn v1_what_an_unmet_need_holds_back_is_told_before_the_change() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let plain = definition(VERSIONS) + STORE;
    let core = builder(&scripts, &plain).with_state_store("disk", on_disk(folder.path(), false)?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    let past = format!(
        "  past-orders:
    kind: drasi.continuous-model/query
    config: {{ query: '{VERSIONS}' }}
    stateStore: disk
    bootstrap: none
    inputs: [orders]
reactions:"
    );
    let no_archive = plain.replace("reactions:", &past);
    let no_store = email_with("config: { needs: [stateStore] }") + STORE;
    let no_identity = email_with("config: { needs: [identity] }") + STORE;
    let changes = [
        (no_archive, "past-orders", "stateStore", "keeps no archive"),
        (no_store, "email", "stateStore", "a store on disk"),
        (no_identity, "email", "identity", "an identity provider"),
    ];
    for (text, component, key, reason) in changes {
        let next = yaml(&text)?;
        let validated = core.validate(&next).await?;
        assert_eq!(validated.faults, []);
        let told = core.preview(next.clone()).await?.findings;
        assert_eq!(told.will_wait.len(), 1, "{told:?}");
        assert_eq!(told.will_wait[0].component, component);
        let (named, why) = need(&told.will_wait[0]);
        assert_eq!(named, key);
        assert!(why.contains(reason), "{why}");
        // `past-orders` is new. `email` has an object, which goes on (rules 43 and 59).
        let goes_on = matches!(told.will_wait[0].problem, Problem::UpdateWaits { .. });
        assert_eq!(goes_on, component == "email");
        assert_eq!(validated.will_wait, told.will_wait);
        assert_eq!(told.makes, told.will_wait);

        let outcome = core.apply(next).await?;
        assert_eq!(outcome.findings, told);
        in_time("the change", core.settled(outcome.revision)).await?;
        assert_eq!(core.needs_fixing().await?, told.will_wait);

        let back = core.apply(yaml(&plain)?).await?;
        assert_eq!(back.findings.clears, told.will_wait);
        assert_eq!(back.findings.will_wait, []);
        in_time("the change", core.settled(back.revision)).await?;
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `defaults.stateStore` is for the components that keep something. The source and the
/// reaction here keep nothing, and only a store that is written on one is refused.
#[tokio::test]
async fn the_default_store_is_for_the_components_that_keep_something() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let store = on_disk(folder.path(), true)?;
    let more = format!("{STORE}\ndefaults: {{ stateStore: disk }}\n");
    let core = builder(&scripts, &(definition(VERSIONS) + &more));
    let core = core.with_state_store("disk", store.clone()).build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    gets_an_order(&scripts).await?;
    assert_eq!(owners(&*store).await?, 1);
    let written = yaml(&(email_with("stateStore: disk") + &more))?;
    let faults = core.validate(&written).await?.faults;
    assert_eq!(faults.len(), 1, "{faults:?}");
    let fault = format!("{:?}", faults[0]);
    assert!(fault.contains("reactions.email.stateStore"), "{fault}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The identity provider that `identity` names (K4).
// ---------------------------------------------------------------------

fn identity_kind() -> anyhow::Result<ProviderRegistry> {
    provider_kind(
        ResourceRole::IdentityProvider,
        "drasi.identity-provider/test",
    )
}

/// The plugins of a host that has identity providers.
pub fn with_identities() -> anyhow::Result<Plugins> {
    Ok(Plugins::new(Arc::new(host_resources())).providers(identity_kind()?))
}

pub fn provider_kind(role: ResourceRole, kind: &str) -> anyhow::Result<ProviderRegistry> {
    ProviderRegistry::with([ProviderDescriptor {
        role,
        implementation: ImplementationIdentity::try_new(kind, "1")?,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: Default::default(),
            allow_additional: true,
        },
        json_schema: None,
        kind_capabilities: drasi_contracts::KindCapabilities::new(),
        declare: None,
        validate: None,
    }])
}

/// The settings and the identity that `email` was built with.
fn built_with(email: &Script) -> (Option<Secret>, Option<Identity>) {
    let mut calls = email.calls().into_iter();
    let built = calls.find_map(|call| match call.with {
        With::Build { settings, identity } => Some((settings.password, identity)),
        _ => None,
    });
    built.expect("email was built")
}

#[tokio::test]
async fn k4_t2_a_component_waits_for_the_identity_that_it_names() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = email_with("identity: corp, config: { needs: [identity] }");
    let core = builder(&scripts, &text)
        .with_plugins(&Plugins::new(Arc::new(host_resources())).providers(identity_kind()?));
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    let cause = waits_for(&core, "email").await?;
    let line = cause.to_string();
    assert!(
        line.starts_with("email: identity provider `corp` absent"),
        "{line}"
    );

    let corp = "version: 1\nidentityProviders: { corp: { kind: drasi.identity-provider/test } }";
    applied(&core, Request::merge(yaml(corp)?)).await?;
    all_run(&core).await?;
    let name = "corp".to_owned();
    let (_, identity) = built_with(&scripts.script("email"));
    assert_eq!(identity, Some(Identity { name }));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn k4_p13_a_component_that_names_no_identity_waits() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = email_with("config: { needs: [identity] }");
    let core = builder(&scripts, &text).build().await?;
    in_time("the start", core.start()).await?;
    let cause = waits_for(&core, "email").await?;
    assert_eq!(need(&cause).0, "identity");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn k4_an_identity_for_a_component_that_uses_none_is_refused() {
    let scripts = Scripts::new();
    let core = builder(&scripts, &email_with("identity: corp"))
        .build()
        .await;
    let error = core.err().map(|error| format!("{error:#}"));
    let error = error.expect("a refusal");
    assert!(error.contains("reactions.email.identity"), "{error}");
}

// ---------------------------------------------------------------------
// References in the settings.
// ---------------------------------------------------------------------

const VAULT: &str = "secretStores: { vault: { kind: drasi.secret-store/application } }";
/// Made up for this test.
const HIDDEN: &str = "not-to-be-seen-4711";

fn with_secret(reference: &str) -> String {
    email_with(&format!("config: {{ password: '{reference}' }}"))
}

/// Everything that a host can read of the instance.
async fn all_that_shows(core: &DrasiLib) -> anyhow::Result<String> {
    let exact = core.export_definition(ExportOptions::default()).await?;
    let mut shown = serde_json::to_string(&exact)?;
    shown += &format!("{:?}", core.status().await?);
    shown += &format!("{:?}", core.component("email").await?);
    let logs = core.logs(LogSelector::All).await?;
    let logs = logs.take_until(tokio::time::sleep(Duration::from_millis(100)));
    shown += &format!("{:?}", logs.collect::<Vec<_>>().await);
    Ok(shown)
}

#[tokio::test]
async fn a_secret_reaches_the_component_and_shows_nowhere() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = with_secret("${secret:mail-password}") + VAULT;
    let vault = host_resources().with_secret("vault", "mail-password", HIDDEN);
    let core = builder(&scripts, &text).with_plugins(&Plugins::new(Arc::new(vault)));
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    let email = scripts.script("email");
    let (password, _) = built_with(&email);
    assert_eq!(password.as_ref().map(Secret::reveal), Some(HIDDEN));

    let orders = scripts.script("orders");
    push(&orders, Change::insert(order("7", 150))).await?;
    waits(&email, 1).await?;
    let shown = all_that_shows(&core).await?;
    assert!(shown.contains("${secret:mail-password}"), "{shown}");
    assert!(!shown.contains(HIDDEN), "{shown}");

    // The error of a component is in the status and in the log.
    email.fail_next(Hook::Step, Error::permanent("the mail server refused it"));
    push(&orders, Change::insert(order("8", 150))).await?;
    wait_status(&core, "email", LifecycleState::Failed).await;
    let shown = all_that_shows(&core).await?;
    assert!(shown.contains("the mail server refused it"), "{shown}");
    assert!(!shown.contains(HIDDEN), "{shown}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn t2_a_component_waits_for_the_secret_store() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let vault = host_resources().with_secret("vault", "mail-password", HIDDEN);
    let core = builder(&scripts, &with_secret("${secret:mail-password}"))
        .with_plugins(&Plugins::new(Arc::new(vault)));
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    let cause = waits_for(&core, "email").await?;
    let line = cause.to_string();
    assert!(line.starts_with("email: a secret store absent"), "{line}");
    applied(
        &core,
        Request::merge(yaml(&format!("version: 1\n{VAULT}"))?),
    )
    .await?;
    all_run(&core).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The error names the secret and not a value.
#[tokio::test]
async fn p13_a_secret_that_the_store_does_not_have_needs_fixing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = with_secret("${secret:mail}") + VAULT;
    let vault = host_resources().with_secret("vault", "mail-password", HIDDEN);
    // `email` comes with the change: a component that has an object keeps it.
    let before = text.replace("reactions:", "x-reactions:");
    let before = before
        .split("x-reactions:")
        .next()
        .expect("the part before it");
    let core = builder(&scripts, &format!("{before}\n{VAULT}"))
        .with_plugins(&Plugins::new(Arc::new(vault.clone())));
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    applied(&core, yaml(&text)?).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(
        (causes[0].component.as_str(), causes[0].fix),
        ("email", Fix::Retry)
    );
    let line = causes[0].to_string();
    assert!(
        line.contains("secret:mail") && line.contains("vault"),
        "{line}"
    );
    assert!(!line.contains(HIDDEN), "{line}");
    // P8: the graph builds it again by itself, up to its number of retries.
    let builds = 1 + drasi_lib::internals::DEFAULT_RETRY_LIMIT as usize;
    assert_eq!(vault.secret_reads(), builds);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A value of the environment is a setting as if the author wrote it.
#[tokio::test]
async fn a_value_of_the_environment_reaches_the_component() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = email_with("config: { setting: '${env:CARGO_PKG_NAME}' }");
    let core = builder(&scripts, &text).with_plugins(&Plugins::new(Arc::new(host_resources())));
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    let mut calls = scripts.script("email").calls().into_iter();
    let setting = calls.find_map(|call| match call.with {
        With::Build { settings, .. } => settings.setting,
        _ => None,
    });
    assert_eq!(setting, Some("drasi-lib".into()));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A resource that leaves the graph while a component runs with it (P6).
// ---------------------------------------------------------------------

/// The definition loses `resource` while everything runs, and gets it back. `component` is
/// disposed and waits in Pending meanwhile, for what the answers of `validate`, `preview`
/// and `apply` said, and then it is built and started again (T2, T4, V1).
async fn leaves_and_comes_back(
    core: &DrasiLib,
    whole: &str,
    resource: &str,
    component: &str,
) -> anyhow::Result<Cause> {
    in_time("the start", core.start()).await?;
    all_run(core).await?;
    let without = yaml(&whole.replace(resource, ""))?;
    let validated = core.validate(&without).await?;
    assert_eq!(validated.faults, []);
    let told = core.preview(without.clone()).await?.findings;
    let outcome = core.apply(without).await?;
    in_time("the change", core.settled(outcome.revision)).await?;
    let state = core.component(component).await?.state;
    let causes = core.needs_fixing().await?;
    assert_eq!(state, LifecycleState::Pending, "{causes:?} {told:?}");
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, component);
    assert_eq!(causes[0].fix, Fix::ProvideResource);
    assert_eq!(validated.will_wait, causes);
    assert_eq!(told.will_wait, causes);
    assert_eq!(outcome.findings, told);
    for name in ["orders", "big-orders", "email"] {
        let state = core.component(name).await?.state;
        let waits = matches!(state, LifecycleState::Pending | LifecycleState::Blocked);
        assert!(
            waits == (name == component || state == LifecycleState::Blocked),
            "{name}: {state:?}"
        );
    }

    let back = core.apply(yaml(whole)?).await?;
    assert_eq!(back.findings.clears, causes);
    all_run(core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    Ok(causes[0].clone())
}

fn is_built_twice(script: &Script) {
    let hooks = [Hook::Build, Hook::Start, Hook::Stop, Hook::Dispose];
    let counts = hooks.map(|hook| script.count(hook));
    assert_eq!(counts, [2, 2, 1, 1], "{}", script.component());
}

#[tokio::test]
async fn p6_t2_t4_v1_a_running_component_waits_for_its_secret_store_that_leaves(
) -> anyhow::Result<()> {
    for reference in ["${secret:mail-password}", "${secret:vault/mail-password}"] {
        let scripts = Scripts::new();
        let text = with_secret(reference) + VAULT;
        let vault = host_resources().with_secret("vault", "mail-password", HIDDEN);
        let core = builder(&scripts, &text).with_plugins(&Plugins::new(Arc::new(vault)));
        let core = core.build().await?;
        leaves_and_comes_back(&core, &text, VAULT, "email").await?;
        is_built_twice(&scripts.script("email"));
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

#[tokio::test]
async fn p6_t2_t4_v1_a_running_component_waits_for_its_identity_provider_that_leaves(
) -> anyhow::Result<()> {
    let corp = "identityProviders: { corp: { kind: drasi.identity-provider/test } }";
    let scripts = Scripts::new();
    let text = email_with("identity: corp, config: { needs: [identity] }") + corp;
    let core = builder(&scripts, &text)
        .with_plugins(&Plugins::new(Arc::new(host_resources())).providers(identity_kind()?));
    let core = core.build().await?;
    leaves_and_comes_back(&core, &text, corp, "email").await?;
    is_built_twice(&scripts.script("email"));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p6_t2_t4_v1_a_running_component_waits_for_its_state_store_that_leaves(
) -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let text = stored(BIG_ORDERS) + STORE;
    let core = builder(&scripts, &text).with_state_store("disk", on_disk(folder.path(), false)?);
    let core = core.build().await?;
    leaves_and_comes_back(&core, &text, STORE, "big-orders").await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// U3, G6: the identity provider of `email` changes while an update of `email` is not
/// complete. The later plan replaces the earlier one: `email` gets a new object, with the
/// settings of the earlier change, and keeps its data.
#[tokio::test]
async fn u4_a_changed_identity_provider_replaces_a_plan_that_is_not_complete() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let with = |setting: u32, name: &str| {
        let entry = format!("identity: corp, config: {{ needs: [identity], setting: {setting} }}");
        let limits = "version: 1\ninstance: {constructionTimeoutMs: 100, cleanupTimeoutMs: 100}\n";
        let corp = "identityProviders: { corp: { kind: drasi.identity-provider/test,";
        email_with(&entry).replace("version: 1\n", limits)
            + &format!("{corp} config: {{ username: {name} }} }} }}")
    };
    let email = scripts.script("email");
    email.loses(Ok(Loss::None));
    let core = builder(&scripts, &with(1, "drasi"))
        .with_plugins(&Plugins::new(Arc::new(host_resources())).providers(identity_kind()?));
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    all_run(&core).await?;
    let gate = email.hold(Hook::SettingsChanged);
    let mut revision = 0;
    for (name, loses) in [("drasi", Loss::None), ("other", Loss::Object)] {
        let accepted = core.apply(yaml(&with(2, name))?).await?;
        let updates = accepted.receipt.updates()?;
        let plans: Vec<_> = updates.iter().map(|update| update.plan.loses).collect();
        assert_eq!(plans, [loses], "{name}");
        revision = accepted.revision;
        in_time("the hook", gate.entered())
            .await
            .map_err(anyhow::Error::msg)?;
    }
    gate.release();
    in_time("the change", async {
        while core.reconcile().await?.error.is_some() {}
        anyhow::Ok(())
    })
    .await?;
    in_time("the change", core.settled(revision)).await?;
    all_run(&core).await?;
    assert_eq!(email.objects().len(), 2);
    let calls = email.calls().into_iter();
    let built = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => settings.setting,
        _ => None,
    });
    assert_eq!(built.last(), Some(2.into()));
    assert_eq!(core.configuration()?.pending_updates, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
