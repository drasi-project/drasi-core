// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{load, FileStore, OwnedFile, Provider};
use crate::support::HostAccess as _;
use drasi_contracts::contract::{
    self, component, Build, Data, Error, Live, Loss, Settings, StopMode,
};
use drasi_lib::internals::ComponentHandle;
use drasi_lib::{management::*, DrasiLib};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc, Notify};

struct DataFile {
    path: PathBuf,
    writes: Mutex<()>,
    /// The setting that the total was counted with.
    factor: Mutex<Option<i64>>,
}

impl DataFile {
    fn new(path: PathBuf) -> anyhow::Result<Arc<Self>> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        std::fs::write(&path, "0")?;
        Ok(Arc::new(Self {
            path,
            writes: Mutex::new(()),
            factor: Mutex::default(),
        }))
    }

    fn value(&self) -> anyhow::Result<i64> {
        Ok(serde_json::from_slice(&std::fs::read(&self.path)?)?)
    }

    /// The object that starts counts with this factor. A total that was counted with another
    /// one means nothing to it, so it begins again (7.3): the graph empties only what it
    /// keeps itself.
    fn begins_with(&self, factor: i64) -> anyhow::Result<()> {
        let before = self
            .factor
            .lock()
            .expect("managed update fixture")
            .replace(factor);
        if before.is_some_and(|before| before != factor) {
            self.erase()?;
        }
        Ok(())
    }

    /// Erases the counter's state: it starts from none.
    fn erase(&self) -> anyhow::Result<()> {
        let _lock = self.writes.lock().expect("managed update fixture");
        std::fs::write(&self.path, "0")?;
        Ok(())
    }

    fn add(&self, value: i64) -> anyhow::Result<i64> {
        use std::io::Write;
        let _lock = self.writes.lock().expect("managed update fixture");
        let next = self.value()? + value;
        let staging = self.path.with_extension("processing-next");
        let mut file = std::fs::File::create(&staging)?;
        write!(file, "{next}")?;
        file.sync_all()?;
        std::fs::rename(staging, &self.path)?;
        Ok(next)
    }
}

impl Drop for DataFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.path.with_extension("processing-next"));
    }
}

async fn received(output: &mut mpsc::UnboundedReceiver<i64>) -> anyhow::Result<i64> {
    Ok(tokio::time::timeout(Duration::from_secs(5), output.recv())
        .await?
        .expect("managed update fixture"))
}

async fn completed(core: &DrasiLib) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            core.reconcile().await?;
            if core.configuration()?.pending_updates.is_empty() {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await?
}

/// The counter as a component of the contract: a service whose total is state of its
/// own in a file outside the graph.
struct Tally {
    factor: i64,
    /// The setting whose change makes the total begin again.
    counted_with: i64,
    live: Live<i64>,
    /// Its number, from 1.
    object: usize,
    ledger: Arc<Ledger>,
}

/// What a value is multiplied with is the product of the three.
#[derive(Settings)]
struct TallySettings {
    /// A new one makes the total begin again.
    #[setting(default = 1)]
    factor: i64,
    /// A new one needs a new object, which keeps the total.
    #[setting(default = 1, keeps_data)]
    kept_factor: i64,
    /// The running object gets a new one.
    #[setting(default = 1, live)]
    live_factor: i64,
}

/// What the objects of one instance have in common, and what the graph did with them.
struct Ledger {
    data: Arc<DataFile>,
    input: tokio::sync::Mutex<mpsc::UnboundedReceiver<i64>>,
    output: mpsc::UnboundedSender<i64>,
    /// The hook, the object and its factor.
    calls: Mutex<Vec<(&'static str, usize, i64)>>,
    disposed: Mutex<Vec<Data>>,
    /// While it is set, the hook that brings an update waits for `release`.
    gate: AtomicBool,
    entered: Notify,
    release: Notify,
}

impl Ledger {
    fn new(
        data: Arc<DataFile>,
    ) -> (
        Arc<Self>,
        mpsc::UnboundedSender<i64>,
        mpsc::UnboundedReceiver<i64>,
    ) {
        let (input, receiver) = mpsc::unbounded_channel();
        let (output, results) = mpsc::unbounded_channel();
        let ledger = Self {
            data,
            input: tokio::sync::Mutex::new(receiver),
            output,
            calls: Mutex::default(),
            disposed: Mutex::default(),
            gate: AtomicBool::new(false),
            entered: Notify::new(),
            release: Notify::new(),
        };
        (Arc::new(ledger), input, results)
    }

    fn build(self: &Arc<Self>, settings: &TallySettings) -> Tally {
        let tally = Tally {
            factor: settings.factor * settings.kept_factor,
            counted_with: settings.factor,
            live: Live::new(settings.live_factor),
            object: self.count("build") + 1,
            ledger: self.clone(),
        };
        tally.called("build");
        tally
    }

    async fn pause_update(&self) {
        if self.gate.load(Ordering::Acquire) {
            self.entered.notify_one();
            self.release.notified().await;
        }
    }

    fn calls(&self) -> Vec<(&'static str, usize, i64)> {
        self.calls.lock().expect("managed update fixture").clone()
    }

    fn hooks(&self) -> Vec<&'static str> {
        self.calls().into_iter().map(|(hook, ..)| hook).collect()
    }

    fn count(&self, hook: &str) -> usize {
        self.hooks().into_iter().filter(|it| *it == hook).count()
    }

    fn disposed(&self) -> Vec<Data> {
        self.disposed
            .lock()
            .expect("managed update fixture")
            .clone()
    }
}

impl Tally {
    fn factor(&self) -> i64 {
        self.factor * self.live.get()
    }

    fn called(&self, hook: &'static str) {
        self.ledger
            .calls
            .lock()
            .expect("managed update fixture")
            .push((hook, self.object, self.factor()));
    }
}

#[component("fixture/tally")]
impl contract::Service for Tally {
    type Settings = TallySettings;

    fn build(_: TallySettings, _: &Build) -> contract::Result<Self> {
        Err(Error::permanent("only the program has the ledger"))
    }

    async fn initialize(&mut self) -> contract::Result<()> {
        self.called("initialize");
        self.ledger.pause_update().await;
        Ok(())
    }

    async fn start(&mut self) -> contract::Result<()> {
        self.called("start");
        let begun = self.ledger.data.begins_with(self.counted_with);
        begun.map_err(|error| Error::permanent(error.to_string()))
    }

    async fn stop(&mut self, _: StopMode) -> contract::Result<()> {
        self.called("stop");
        Ok(())
    }

    async fn dispose(&mut self, data: Data) -> contract::Result<()> {
        self.called("dispose");
        self.ledger
            .disposed
            .lock()
            .expect("managed update fixture")
            .push(data);
        if data == Data::Erase {
            let erased = self.ledger.data.erase();
            erased.map_err(|error| Error::permanent(error.to_string()))?;
        }
        Ok(())
    }

    async fn settings_changed(&self, new: TallySettings) -> contract::Result<()> {
        self.ledger.pause_update().await;
        self.live.set(new.live_factor);
        self.called("settings_changed");
        Ok(())
    }

    async fn run(&self) -> contract::Result<()> {
        let mut input = self.ledger.input.lock().await;
        while let Some(value) = input.recv().await {
            let total = self.ledger.data.add(value * self.factor());
            let total = total.map_err(|error| Error::permanent(error.to_string()))?;
            self.ledger.output.send(total)?;
        }
        std::future::pending().await
    }
}

/// The instance with the [`Tally`], over `store` when it is given.
async fn tallies(ledger: &Arc<Ledger>, store: Option<Arc<FileStore>>) -> anyhow::Result<DrasiLib> {
    let ledger = ledger.clone();
    let mut builder = DrasiLib::builder()
        .with_id("managed-update-fixture")
        .with_component_fn::<Tally>(move |settings, _| Ok(ledger.build(&settings)));
    if let Some(store) = store {
        builder = builder.with_configuration_store(Arc::new(Provider(store)));
    }
    Ok(builder.build().await?)
}

/// Adds the counter to an empty instance and starts it.
async fn add_tally(core: &DrasiLib) -> anyhow::Result<ComponentHandle> {
    let kind = <Tally as contract::Component>::KIND;
    let entry = drasi_lib::definition::ComponentEntry {
        kind: kind.into(),
        ..Default::default()
    };
    let services = drasi_lib::definition::RoleSection::Services;
    let definition = crate::support::one_entry(services, "counter", entry);
    core.apply(Request::merge(definition))
        .expected_revision(0)
        .request_id("counter")
        .await?;
    core.start().await?;
    crate::support::settled_handle(core, 1, "counter").await
}

/// Gives the counter other settings.
async fn change_tally(
    core: &DrasiLib,
    request: &str,
    settings: &'static [(&'static str, i64)],
) -> anyhow::Result<AcceptanceReceipt> {
    let changed = core
        .update_component("counter", move |mut entry| {
            for (name, value) in settings {
                entry = entry.setting(*name, *value);
            }
            entry
        })
        .request_id(request);
    Ok(changed.await?.receipt)
}

#[test]
fn planned_updates_preserve_state_and_queue_ownership_on_both_runtimes() -> anyhow::Result<()> {
    for multithreaded in [false, true] {
        let runtime = if multithreaded {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?
        } else {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
        };
        // Both keep the total (7.3): the running object takes the setting, or a new object
        // goes on with the data.
        for (loses, change) in
            [(Loss::None, &[("liveFactor", 2)]), (Loss::Object, &[("keptFactor", 2)])]
        {
            runtime.block_on(async {
                let file = OwnedFile::new()?;
                let data = DataFile::new(file.0.with_extension("counter"))?;
                let (ledger, input, mut output) = Ledger::new(data.clone());
                let core = Arc::new(tallies(&ledger, None).await?);
                assert!(!core.settings().allow_external_component_ids);
                let original = add_tally(&core).await?;
                input.send(1)?;
                assert_eq!(received(&mut output).await?, 1);
                ledger.gate.store(true, Ordering::Release);
                let receipt = change_tally(&core, "update", change).await?;
                assert_eq!(receipt.updates()?.len(), 1);
                assert_eq!(receipt.updates()?[0].component_id, *original.id());
                assert_eq!(receipt.updates()?[0].plan, UpdatePlan::new(loses, false));
                tokio::time::timeout(Duration::from_secs(5), ledger.entered.notified()).await?;
                let waiter = {
                    let core = core.clone();
                    tokio::spawn(async move { core.reconcile().await })
                };
                tokio::task::yield_now().await;
                waiter.abort();
                let _ = waiter.await;
                // The object that runs works on meanwhile with its settings.
                input.send(2)?;
                assert_eq!(received(&mut output).await?, 3);
                ledger.gate.store(false, Ordering::Release);
                ledger.release.notify_one();
                completed(&core).await?;
                let settled = core.settled(receipt.revision);
                tokio::time::timeout(Duration::from_secs(5), settled).await??;
                input.send(2)?;
                let control = core.graph_control()?;
                let current = control.component_handle_by_id(original.id())?;
                current.wait_started().await?;
                assert_eq!(received(&mut output).await?, 7);
                assert_eq!(data.value()?, 7);
                assert_eq!(
                    core.configuration()?.revision,
                    receipt.revision,
                    "execution acknowledgement must not change the desired revision"
                );
                let hooks = ledger.hooks();
                if loses == Loss::None {
                    assert_eq!(original.generation(), current.generation());
                    let expected = ["build", "initialize", "start", "settings_changed"];
                    assert_eq!(hooks, expected);
                } else {
                    assert_ne!(original.generation(), current.generation());
                    // A request names the component, which runs already (P9).
                    original.start().await?;
                    let built = ["build", "initialize", "start"];
                    let switched = ["build", "initialize", "stop", "start", "dispose"];
                    assert_eq!(hooks, [&built[..], &switched].concat());
                    // A recreation that preserves keeps the state.
                    assert_eq!(ledger.disposed(), [Data::Keep]);
                }
                core.shutdown().await.result?;
                Ok::<_, anyhow::Error>(())
            })?;
        }
    }
    Ok(())
}

/// A change of a setting that the total depends on makes the counter begin again, whatever
/// changes beside it: the component starts from none of its state (7.3). The replaced object
/// is not told to erase it: only a component that leaves the graph is (P10).
#[tokio::test]
async fn a_state_change_resets_the_component_whatever_its_live_object_says() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let data = DataFile::new(file.0.with_extension("counter"))?;
    let (ledger, input, mut output) = Ledger::new(data.clone());
    let core = tallies(&ledger, None).await?;
    let original = add_tally(&core).await?;
    input.send(4)?;
    assert_eq!(received(&mut output).await?, 4);
    // The running object could take the second of the two.
    let receipt = change_tally(&core, "state", &[("factor", 2), ("liveFactor", 5)]).await?;
    assert_eq!(
        receipt.updates()?[0].plan,
        UpdatePlan::new(Loss::Data, false)
    );
    completed(&core).await?;
    let current = crate::support::settled_handle(&core, receipt.revision, "counter").await?;
    assert_eq!(original.id(), current.id());
    assert_ne!(original.generation(), current.generation());
    assert_eq!(
        ledger.hooks(),
        [
            "build",
            "initialize",
            "start",
            "build",
            "initialize",
            "stop",
            "start",
            "dispose"
        ]
    );
    assert_eq!(ledger.disposed(), [Data::Keep]);
    input.send(3)?;
    assert_eq!(
        received(&mut output).await?,
        30,
        "the total before the reset is gone"
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn uncertain_update_completion_is_confirmed_before_processing_resumes() -> anyhow::Result<()>
{
    let file = OwnedFile::new()?;
    let store = Arc::new(FileStore::new(file.0.clone()));
    let data = DataFile::new(file.0.with_extension("counter"))?;
    let (ledger, input, mut output) = Ledger::new(data);
    let core = tallies(&ledger, Some(store.clone())).await?;
    add_tally(&core).await?;
    store.lose_complete_reply.store(true, Ordering::Release);
    let receipt = change_tally(&core, "uncertain", &[("liveFactor", 2)]).await?;
    completed(&core).await?;
    input.send(5)?;
    assert_eq!(received(&mut output).await?, 10);
    assert!(load(&file.0)?.current().pending_updates.is_empty());
    assert_eq!(load(&file.0)?.current().revision, receipt.revision);
    assert_eq!(ledger.count("settings_changed"), 1);
    core.shutdown().await.result?;
    Ok(())
}

/// The two updates that keep the data: the running object takes the setting, or a new
/// object goes on with the data.
#[tokio::test]
async fn restart_recovery_retains_original_update_identity_and_compatible_state(
) -> anyhow::Result<()> {
    for (loses, change, applied) in [
        (Loss::Object, &[("keptFactor", 2)], "build"),
        (Loss::None, &[("liveFactor", 2)], "settings_changed"),
    ] {
        let file = OwnedFile::new()?;
        let store = Arc::new(FileStore::new(file.0.clone()));
        let data = DataFile::new(file.0.with_extension("counter"))?;
        let (ledger, input, mut output) = Ledger::new(data.clone());
        let core = tallies(&ledger, Some(store.clone())).await?;
        let original = add_tally(&core).await?;
        input.send(4)?;
        assert_eq!(received(&mut output).await?, 4);
        store.reject_complete.store(true, Ordering::Release);
        let receipt = change_tally(&core, "recover", change).await?;
        assert_eq!(receipt.updates()?[0].plan, UpdatePlan::new(loses, false));
        tokio::time::timeout(Duration::from_secs(5), async {
            while !ledger
                .calls()
                .iter()
                .any(|(hook, _, factor)| *hook == applied && *factor == 2)
            {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(load(&file.0)?.current().pending_updates, receipt.updates()?);
        core.shutdown().await.result?;
        drop(core);
        assert_eq!(
            load(&file.0)?.current().pending_updates,
            receipt.updates()?,
            "{loses:?}: shutdown must not forget an unconfirmed accepted operation"
        );
        assert_eq!(
            data.value()?,
            4,
            "disposal must not delete compatible processing state"
        );

        store.reject_complete.store(false, Ordering::Release);
        let (restored_ledger, restored_input, mut restored_output) = Ledger::new(data.clone());
        let restored = tallies(&restored_ledger, Some(store)).await?;
        restored.start().await?;
        completed(&restored).await?;
        let id = crate::support::declared_id(&restored, "counter")?;
        assert_eq!(&id, original.id());
        assert!(original.start().await.is_err());
        restored_input.send(3)?;
        assert_eq!(received(&mut restored_output).await?, 10);
        let calls = restored_ledger.calls();
        // The new object is built once, from the accepted configuration. There is nothing
        // left to change on it, and the update is complete with the identity it had.
        let builds: Vec<_> = calls.iter().filter(|call| call.0 == "build").collect();
        assert_eq!(builds, [&("build", 1, 2)], "{loses:?}: {calls:?}");
        assert!(
            !calls.iter().any(|call| call.0 == "settings_changed"),
            "{loses:?}: {calls:?}"
        );
        assert!(load(&file.0)?.current().pending_updates.is_empty());
        assert_eq!(load(&file.0)?.current().revision, receipt.revision);
        restored.shutdown().await.result?;
    }
    Ok(())
}

/// A reset applied by a process that has not started the component yet
/// (a reopened instance, before its start) erases the component's own state
/// too: after the start it counts from none of it.
#[tokio::test]
async fn a_reset_in_a_reopened_instance_before_its_start_erases_the_state() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let store = Arc::new(FileStore::new(file.0.clone()));
    let data = DataFile::new(file.0.with_extension("counter"))?;
    let (ledger, input, mut output) = Ledger::new(data.clone());
    let core = tallies(&ledger, Some(store.clone())).await?;
    add_tally(&core).await?;
    input.send(4)?;
    assert_eq!(received(&mut output).await?, 4);
    core.shutdown().await.result?;
    drop(core);

    let (reopened, reopened_input, mut reopened_output) = Ledger::new(data.clone());
    let core = tallies(&reopened, Some(store)).await?;
    let receipt = change_tally(&core, "reset", &[("factor", 2)]).await?;
    assert_eq!(
        receipt.updates()?[0].plan,
        UpdatePlan::new(Loss::Data, false)
    );
    core.start().await?;
    completed(&core).await?;
    crate::support::settled_handle(&core, receipt.revision, "counter").await?;
    reopened_input.send(3)?;
    assert_eq!(
        received(&mut reopened_output).await?,
        6,
        "the total before the reset is gone: {:?}",
        reopened.calls()
    );
    core.shutdown().await.result?;
    Ok(())
}
