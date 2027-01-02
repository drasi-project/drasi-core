// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A program opens a configuration that another program stored: U1 and U2 of
//! `lib/spec/drasilib_unit.qnt`, through the public API of DrasiLib only.
//!
//! The program can use the configuration in another form than the stored one: in normal
//! form, and with a component matched whose plugin is back. That is no change, so the
//! revision, the journal and the receipts stay as they are. The next accepted definition
//! stores the form that is used.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::IntoFuture as _,
    num::NonZeroUsize,
    sync::Arc,
};

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_contracts::configuration_change::{
    publication::{configuration_items, Publication, CHANGE_LABEL},
    ConfigurationChange, ConfigurationOperation,
};
use drasi_lib::internals::apply_operations;
use drasi_lib::{
    contract::prelude::*,
    definition::{ExportOptions, GraphDefinition},
    graph::LifecycleState,
    management::{
        apply_change, configuration_records, diff, DesiredInstance, InitialConfiguration, Request,
        StoredConfiguration,
    },
    DrasiLib, DrasiLibBuilder, Entry,
};
use drasi_scripted_components::{Hook, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts};
use tempfile::TempDir;
use tokio::sync::watch;

use super::{
    rules_findings::{audit_in, slots_of_audit, DISK, DISK_OF_THE_PROGRAM},
    rules_plumbing::{all_run_except, applied, entries, SHOP},
    stores::{on_disk, with_identities},
};
use crate::support::{
    kept_store::KeptStore,
    scripted_instance::{disposed_with, in_time, settle, state, yaml, DEFINITION},
};

const RETURNS: &str = "sources: { returns: { kind: test.source/scripted } }";
const PENDING: LifecycleState = LifecycleState::Pending;

/// An instance in a configuration store, for one program after another.
struct Kept {
    scripts: Scripts,
    store: KeptStore,
    disk: TempDir,
}

impl Kept {
    fn new(store: KeptStore) -> anyhow::Result<Self> {
        Ok(Self {
            scripts: Scripts::new(),
            store,
            disk: tempfile::tempdir()?,
        })
    }

    /// A program that opens the instance. It has the plugin of the reactions, or not.
    fn program(&self, has_the_reactions: bool) -> anyhow::Result<DrasiLibBuilder> {
        let program = DrasiLib::builder()
            .with_id(self.scripts.instance().as_str())
            .with_component::<ScriptedSource>()
            .with_component::<ScriptedModel>()
            .with_state_store("disk", on_disk(self.disk.path(), true)?)
            .with_configuration_store(Arc::new(self.store.clone()));
        Ok(match has_the_reactions {
            true => program.with_component::<ScriptedReaction>(),
            false => program,
        })
    }

    async fn open(&self, has_the_reactions: bool) -> anyhow::Result<DrasiLib> {
        started(self.program(has_the_reactions)?).await
    }

    /// All that the store has.
    fn stored(&self) -> StoredConfiguration {
        self.store.stored().clone()
    }
}

async fn started(program: DrasiLibBuilder) -> anyhow::Result<DrasiLib> {
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    Ok(core)
}

async fn close(core: DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The instance [`SHOP`] in a store that has its parts in another order than the normal form.
async fn not_normal() -> anyhow::Result<Kept> {
    let first = Kept::new(KeptStore::default())?;
    let core = first.open(true).await?;
    applied(&core, Request::replace(yaml(SHOP)?)).await?;
    close(core).await?;

    let mut desired = first.stored().load()?.desired;
    desired.topology.components.reverse();
    desired.topology.relationships.reverse();
    assert_ne!(desired, desired.clone().normalized()?);
    let made = InitialConfiguration::new("made", desired, None)?;
    let mut stored = StoredConfiguration::new(None, true);
    stored.commit(0, "made", &made.desired, None, made.change.as_ref())?;
    Kept::new(KeptStore::of(stored))
}

/// The instance in which `disk` changed while the plugin of its user `audit` was not
/// installed, so that `audit` is not bound to it.
async fn not_matched() -> anyhow::Result<Kept> {
    let kept = Kept::new(KeptStore::default())?;
    let core = kept.open(true).await?;
    applied(&core, Request::replace(yaml(&audit_in(DISK))?)).await?;
    let bound = slots_of_audit(&core)?;
    close(core).await?;
    let core = kept.open(false).await?;
    applied(&core, entries(DISK_OF_THE_PROGRAM)?).await?;
    all_run_except(&core, &[("audit", PENDING), ("email", PENDING)]).await?;
    assert_eq!(slots_of_audit(&core)?, bound);
    close(core).await?;
    Ok(kept)
}

/// The open changed nothing that a host can ask for, and nothing in the store.
async fn is_as_before(
    core: &DrasiLib,
    kept: &Kept,
    before: &StoredConfiguration,
) -> anyhow::Result<()> {
    let committed = before.load()?;
    let changes = before.configuration_changes(0)?;
    let last = changes.last().expect("the last change");
    assert_eq!(core.status().await?.accepted_revision, committed.revision);
    assert_eq!(core.configuration()?.revision, committed.revision);
    assert_eq!(core.configuration_changes(0).await?, changes);
    let receipt = core.receipt(&last.request_id).await?;
    assert_eq!(receipt, before.receipt(&last.request_id));
    assert_eq!(kept.stored(), *before);
    Ok(())
}

#[tokio::test]
async fn u1_an_open_moves_no_revision() -> anyhow::Result<()> {
    let kept = not_normal().await?;
    let before = kept.stored();
    for _ in 0..2 {
        let core = kept.open(true).await?;
        all_run_except(&core, &[]).await?;
        is_as_before(&core, &kept, &before).await?;
        let normal = before.load()?.desired.normalized()?;
        assert_eq!(core.configuration()?.desired, normal);
        close(core).await?;
    }
    assert_eq!(kept.stored(), before);
    Ok(())
}

#[tokio::test]
async fn u1_a_plugin_that_is_back_moves_no_revision() -> anyhow::Result<()> {
    let kept = not_matched().await?;
    let before = kept.stored();
    let audit = kept.scripts.script("audit");
    let built = audit.count(Hook::Build);
    for opens in 1..=2 {
        let core = kept.open(true).await?;
        all_run_except(&core, &[]).await?;
        assert_eq!(core.needs_fixing().await?, []);
        assert_eq!(audit.count(Hook::Build), built + opens);
        // It is used in the form that a program with the plugin gives it.
        assert_ne!(core.configuration()?.desired, before.load()?.desired);
        is_as_before(&core, &kept, &before).await?;
        close(core).await?;
    }
    assert_eq!(kept.stored(), before);
    Ok(())
}

/// After an open, `change` is one new revision, and its entry leads from the stored form to
/// the form that is used with the change. The next program has nothing to match.
async fn stores_the_form_that_is_used(kept: &Kept, change: &str) -> anyhow::Result<()> {
    let before = kept.stored().load()?;
    let core = kept.open(true).await?;
    let previewed = core.preview(entries(change)?).await?.change;
    let outcome = applied(&core, entries(change)?).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(outcome.revision, before.revision + 1);
    let changes = core.configuration_changes(before.revision).await?;
    let [entry] = &changes[..] else {
        anyhow::bail!("one change: {changes:?}");
    };
    assert_eq!(entry.from_revision, before.revision);
    // A preview gives a new component another ID. The updates are the same.
    let updated = |change: &ConfigurationChange| {
        let operations = change.operations.iter();
        let updates = operations.filter(|it| matches!(it, ConfigurationOperation::Updated { .. }));
        updates.map(|it| it.key()).collect::<Vec<_>>()
    };
    assert_eq!(updated(&previewed), updated(entry));
    assert_eq!(previewed.operations.len(), entry.operations.len());
    let used = core.configuration()?;
    let slots = slots_of_audit(&core)?;
    let folded = apply_change(&before.desired, &entry.operations)?.normalized()?;
    assert_eq!(folded, used.desired);
    close(core).await?;

    let after = kept.stored();
    assert_eq!(after.load()?.desired, used.desired);
    let core = kept.open(true).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(core.configuration()?.desired, used.desired);
    assert_eq!(slots_of_audit(&core)?, slots);
    is_as_before(&core, kept, &after).await?;
    close(core).await
}

#[tokio::test]
async fn u2_the_next_definition_stores_the_matched_form() -> anyhow::Result<()> {
    for kept in [not_normal().await?, not_matched().await?] {
        stores_the_form_that_is_used(&kept, RETURNS).await?;
    }
    Ok(())
}

/// The change is an update of the component that was matched: its object was built from the
/// form that is used, and the entry has the stored form before it.
#[tokio::test]
async fn u2_an_update_of_the_matched_component_stores_the_matched_form() -> anyhow::Result<()> {
    let kept = not_matched().await?;
    let audit = "reactions: { audit: { kind: test.reaction/scripted, stateStore: disk, bootstrap: none, inputs: [big-orders], config: { needs: [indexStore], setting: 2 } } }";
    stores_the_form_that_is_used(&kept, audit).await?;
    assert_eq!(kept.stored().load()?.pending_updates, []);
    Ok(())
}

/// `audit` is stopped, and its object takes each update at once. The second is compared with
/// the form that the first one gave, and not with the stored one before the open, which has
/// another store and would cost the data of `audit`.
#[tokio::test]
async fn u2_a_later_update_is_compared_with_the_form_that_was_used() -> anyhow::Result<()> {
    let kept = not_matched().await?;
    let core = kept.open(true).await?;
    core.stop_component("audit").await?;
    settle(&core).await?;
    let mut plans = Vec::new();
    for setting in ["first", "second"] {
        let edit = move |entry: Entry| entry.setting("liveSetting", setting);
        let outcome = core.update_component("audit", edit).await?;
        settle(&core).await?;
        for operation in &outcome.change.operations {
            if let ConfigurationOperation::Updated {
                plan: Some(plan), ..
            } = operation
            {
                plans.push(plan.loses);
            }
        }
    }
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[0], plans[1]);
    assert_eq!(plans[1], Loss::None);
    close(core).await
}

#[tokio::test]
async fn u2_the_same_definition_after_an_open_is_no_change() -> anyhow::Result<()> {
    let texts = [SHOP.to_owned(), audit_in(DISK_OF_THE_PROGRAM)];
    for (kept, text) in [not_normal().await?, not_matched().await?]
        .iter()
        .zip(texts)
    {
        let before = kept.stored();
        let revision = before.load()?.revision;
        let core = kept.open(true).await?;
        core.save_snapshot("after-the-open").await?;
        let exported = core.export_definition(ExportOptions::default()).await?;
        for request in [
            Request::replace(yaml(&text)?),
            Request::replace(exported),
            Request::snapshot("after-the-open"),
        ] {
            let previewed = core.preview(request.clone()).await?.change;
            assert_eq!(previewed.operations, []);
            let outcome = applied(&core, request).await?;
            assert_eq!(outcome.revision, revision);
        }
        assert_eq!(core.configuration()?.revision, revision);
        assert_eq!(
            core.configuration_changes(0).await?,
            before.configuration_changes(0)?
        );
        close(core).await?;
        assert_eq!(kept.stored().load()?, before.load()?);
    }
    Ok(())
}

/// A request that asks for the stored form is a change of the form that is used.
#[tokio::test]
async fn u2_a_return_to_the_stored_form_is_a_change() -> anyhow::Result<()> {
    let kept = not_matched().await?;
    let stored = kept.stored().load()?;
    let core = kept.open(true).await?;
    let used = core.configuration()?.desired;
    let back = diff(&used, &stored.desired)?;
    let receipt = apply_operations(
        &core,
        stored.revision,
        "back",
        &back,
        Vec::new(),
        BTreeSet::new(),
    )
    .await?;
    assert_eq!(receipt.revision, stored.revision + 1);
    // `audit` gets another store with it, so its data begins anew there.
    let mut expected = stored.desired.clone();
    let now = core.configuration()?.desired;
    let audit = core.component("audit").await?.id;
    let begins = |it: &DesiredInstance| it.configuration.components[&audit].beginning.clone();
    assert!(begins(&now).is_some() && begins(&now) != begins(&expected));
    let record = expected.configuration.components.get_mut(&audit);
    record.expect("the record of `audit`").beginning = begins(&now);
    assert_eq!(now, expected);
    assert_eq!(kept.stored().load()?.desired, expected);
    close(core).await
}

/// Keeps the configuration as data: what it started with, and each change after it.
struct Mirror(watch::Sender<BTreeMap<String, Item>>);

#[derive(Settings)]
struct Nothing {}

#[component("example/mirror")]
impl Reaction for Mirror {
    type Settings = Nothing;

    fn ports(_: &Nothing, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: Nothing, _: &Build) -> Result<Self> {
        Err(Error::permanent("only the program has the mirror"))
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        self.0.send_modify(|items| {
            for change in record.changes().iter() {
                match change.item() {
                    Some(item) => items.insert(item.id().to_owned(), item.clone()),
                    None => items.remove(change.id()),
                };
            }
        });
        Ok(())
    }
}

/// A reader of the configuration as data starts with the stored form, because the entries of
/// the journal lead from it: what a change removes leaves the reader too.
#[tokio::test]
async fn u2_a_reader_of_the_configuration_follows_the_stored_form() -> anyhow::Result<()> {
    let kept = not_matched().await?;
    let (sent, mut items) = watch::channel(BTreeMap::new());
    let program = |has_the_reactions| {
        let sent = sent.clone();
        let program = kept.program(has_the_reactions)?;
        anyhow::Ok(program.with_component_fn::<Mirror>(move |_, _| Ok(Mirror(sent.clone()))))
    };
    let core = started(program(false)?).await?;
    let journal = Entry::kind("drasi.source/configuration-changes");
    core.add_source("changes", journal).await?;
    let mirror = Entry::kind(<Mirror as Component>::KIND).input("changes");
    core.add_reaction("mirror", mirror).await?;
    settle(&core).await?;
    close(core).await?;

    // The next program uses another form than the stored one, and a reader starts there.
    sent.send_replace(BTreeMap::new());
    let core = started(program(true)?).await?;
    let stored = kept.stored().load()?.desired;
    assert_ne!(core.configuration()?.desired, stored);
    in_time(
        "the start of the reader",
        items.wait_for(|it| !it.is_empty()),
    )
    .await?;
    let removed = applied(&core, Request::removal("audit")).await?;
    let changed = format!("change:{}", removed.revision);
    let got = in_time("the change", items.wait_for(|it| it.contains_key(&changed))).await?;
    let got: BTreeMap<_, _> = { got.iter() }
        .filter(|(_, item)| item.label() != Some(CHANGE_LABEL))
        .map(|(id, item)| (id.clone(), item.clone()))
        .collect();

    let stored = kept.stored().load()?.desired;
    let publication = Publication {
        instance_id: core.id(),
        graph_id: &stored.topology.graph_id,
    };
    let records = configuration_records(&stored)?;
    let expected = configuration_items(records.values(), &publication)?;
    let expected: BTreeMap<_, _> = { expected.into_iter() }
        .map(|item| (item.id().to_owned(), item))
        .collect();
    assert_eq!(got, expected);
    close(core).await
}

/// What a program has accepted, and has not carried out when it ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Accepted {
    /// `orders` is removed, and the real query `big-orders` has no IN port for it any more.
    AnotherSenderOfAQuery,
    /// `orders` is removed, and another component has its name.
    AnotherOneOfThatName,
    /// The same, and that one is removed too.
    BothRemoved,
    /// `orders` is removed with the identity provider that it uses.
    WithItsProvider,
    /// `email` is removed, which reads `big-orders` and `orders`.
    AReaderOfTwo,
    /// Nothing. The next program removes `orders` before it has built anything.
    Nothing,
}

const OF_A_QUERY: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
  returns: { kind: test.source/scripted }
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (o:Order) RETURN o.id AS id' }
    bootstrap: none
    inputs: [orders]
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

impl Accepted {
    /// The configuration that runs, and each one that is accepted after it.
    fn definitions(self) -> anyhow::Result<Vec<GraphDefinition>> {
        let without = |text: &str| {
            let mut definition = yaml(text)?;
            definition.sources.remove("orders");
            anyhow::Ok(definition)
        };
        let corp = DEFINITION.replacen(
            "orders: { kind",
            "orders: { identity: corp, config: { needs: [identity] }, kind",
            1,
        );
        let corp = corp + "identityProviders: { corp: { kind: drasi.identity-provider/test } }\n";
        Ok(match self {
            Self::AnotherSenderOfAQuery => {
                let next = OF_A_QUERY.replacen("inputs: [orders]", "inputs: [returns]", 1);
                vec![yaml(OF_A_QUERY)?, without(&next)?]
            }
            Self::AnotherOneOfThatName => {
                vec![yaml(DEFINITION)?, without(DEFINITION)?, yaml(DEFINITION)?]
            }
            Self::BothRemoved => vec![
                yaml(DEFINITION)?,
                without(DEFINITION)?,
                yaml(DEFINITION)?,
                without(DEFINITION)?,
            ],
            Self::WithItsProvider => vec![yaml(&corp)?, without(DEFINITION)?],
            Self::AReaderOfTwo => {
                let inputs = "{ from: orders, toPort: more }, { from: big-orders, toPort: in }";
                let both = format!("inputs: [{inputs}], config: {{ inputs: [in, more] }}");
                let first = yaml(&DEFINITION.replacen("inputs: [big-orders]", &both, 1))?;
                let mut next = first.clone();
                next.reactions.clear();
                vec![first, next]
            }
            Self::Nothing => vec![yaml(DEFINITION)?],
        })
    }
}

/// A program ends when it has accepted the removal of `orders`, or of `email`, and has not
/// erased its data. The next one erases it, and does the rest.
#[tokio::test(start_paused = true)]
async fn p10_u1_the_next_program_erases_what_the_last_one_has_left() -> anyhow::Result<()> {
    let all = [
        Accepted::AnotherSenderOfAQuery,
        Accepted::AnotherOneOfThatName,
        Accepted::BothRemoved,
        Accepted::WithItsProvider,
        Accepted::AReaderOfTwo,
        Accepted::Nothing,
    ];
    // The journal keeps all of its entries, or the last one and those that are not complete.
    let journals = [None, NonZeroUsize::new(1)];
    for (accepted, entries) in all
        .into_iter()
        .flat_map(|it| journals.map(|entries| (it, entries)))
    {
        let program = |scripts: &Scripts, store: KeptStore| {
            let program = DrasiLib::builder()
                .with_id(scripts.instance().as_str())
                .with_component::<ScriptedSource>()
                .with_component::<ScriptedModel>()
                .with_component::<ScriptedReaction>()
                .with_component::<ContinuousQuery>()
                .with_plugins(&with_identities()?)
                .with_configuration_store(Arc::new(store));
            anyhow::Ok(program)
        };
        let what = format!("{accepted:?} {entries:?}");
        let store = KeptStore::of(StoredConfiguration::new(entries, true));
        let scripts = Scripts::new();
        let core = started(program(&scripts, store.clone())?).await?;
        let mut definitions = accepted.definitions()?.into_iter();
        let first = definitions.next().expect("the one that runs");
        applied(&core, Request::replace(first)).await?;
        settle(&core).await?;
        let name = match accepted {
            Accepted::AReaderOfTwo => "email",
            _ => "orders",
        };
        let removed = scripts.script(name);
        for _ in 0..20 {
            removed.fail_next(Hook::Stop, Error::retryable("busy"));
        }
        for (definition, revision) in definitions.zip(2..) {
            let core = core.clone();
            tokio::spawn(async move { core.apply(definition).await });
            // No timer runs here, so the graph does not use its tries up.
            while store.stored().load()?.revision < revision || removed.count(Hook::Stop) == 0 {
                tokio::task::yield_now().await;
            }
        }
        // This is what the disk has when the program ends now.
        let left = store.stored().clone();
        assert_eq!(removed.count(Hook::Dispose), 0, "{what}");
        drop(in_time("the shutdown", core.shutdown()).await);

        let (scripts, store) = (Scripts::new(), KeptStore::of(left));
        let core = program(&scripts, store.clone())?.build().await?;
        if accepted == Accepted::Nothing {
            let definition = Accepted::AnotherOneOfThatName.definitions()?.swap_remove(1);
            in_time("the change", core.apply(definition).into_future()).await?;
        }
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        let removed = scripts.script(name);
        let erases = vec![Data::Erase; 1 + usize::from(accepted == Accepted::BothRemoved)];
        assert_eq!(
            disposed_with(&removed),
            erases,
            "{what}: {:?}",
            removed.hooks()
        );
        let is_there = usize::from(accepted == Accepted::AnotherOneOfThatName);
        assert_eq!(removed.count(Hook::Start), is_there, "{what}");
        assert_eq!(store.stored().load()?.pending_directives, [], "{what}");
        assert_eq!(core.status().await?.error, None, "{what}");
        let now = match accepted {
            Accepted::BothRemoved | Accepted::WithItsProvider | Accepted::Nothing => {
                LifecycleState::Blocked
            }
            _ => LifecycleState::Running,
        };
        assert_eq!(state(&core, "big-orders").await?, now, "{what}");
        close(core).await?;
    }
    Ok(())
}

/// The last program has left `orders` to be erased, and another `orders` that it can have built.
/// In the next one the erase of the first one waits for a retry. The other one runs, and a person
/// removes it: it is erased, and waits for nobody.
#[tokio::test(start_paused = true)]
async fn p10_u1_another_component_of_that_name_is_removed_by_itself() -> anyhow::Result<()> {
    let program = |scripts: &Scripts, store: &KeptStore| {
        let program = DrasiLib::builder().with_id(scripts.instance().as_str());
        let program = program
            .with_component::<ScriptedSource>()
            .with_component::<ScriptedModel>()
            .with_component::<ScriptedReaction>();
        program.with_configuration_store(Arc::new(store.clone()))
    };
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = started(program(&scripts, &store)).await?;
    applied(&core, Request::replace(yaml(DEFINITION)?)).await?;
    settle(&core).await?;
    let first = core.component("orders").await?.id;
    let no = || Error::permanent("no");
    scripts.script("orders").fail_next(Hook::Dispose, no());
    for change in [Request::removal("orders"), Request::replace(yaml(DEFINITION)?)] {
        applied(&core, change).await?;
        settle(&core).await?;
    }
    let left = store.stored().clone();
    drop(in_time("the shutdown", core.shutdown()).await);

    let (scripts, store) = (Scripts::new(), KeptStore::of(left));
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Dispose, no());
    let core = started(program(&scripts, &store)).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&orders), [Data::Erase]);
    assert_eq!(orders.count(Hook::Start), 1);
    applied(&core, Request::removal("orders")).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&orders), [Data::Erase; 2]);
    let status = core.status().await?;
    assert_eq!(status.applied_revision, Some(status.accepted_revision));
    assert_eq!(store.stored().load()?.pending_directives.len(), 1);
    let first = format!("orders-{first}");
    in_time("the retry", core.retry_component(&first)).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&orders), [Data::Erase; 3]);
    assert_eq!(orders.objects().len(), 2);
    assert_eq!(store.stored().load()?.pending_directives, []);
    close(core).await
}
