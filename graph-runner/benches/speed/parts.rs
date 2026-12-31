// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Components that do almost nothing, so that a case measures the runner.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Instant,
};

use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use tokio::sync::{watch, Notify};

/// A source lets no reader fall further behind than this, so a buffer of the default
/// size never drops a record. The outside does this for a real source.
const BEHIND: u64 = 500;
/// How often a source looks, and a reader tells.
const OFTEN: u64 = 64;

/// What the components of one case share with the case.
#[derive(Default)]
pub struct Case {
    /// Up to which record each source sends.
    goal: watch::Sender<u64>,
    /// The records that each reader has done, by the name of its IN port, which is
    /// the name of the sender.
    done: Mutex<Vec<(String, Arc<AtomicU64>)>>,
    readers: AtomicUsize,
    /// How many records each reader does in this round.
    each: AtomicU64,
    /// The readers that have not done their part of this round.
    left: AtomicUsize,
    finished: Notify,
    moved: Notify,
    /// The number of different orders.
    pub orders: AtomicU64,
    /// The readers saw contents that are not the ones that the source made.
    pub copies: AtomicU64,
    /// Where the contents of the last order are, in a round of one record that looks
    /// for copies.
    made: Mutex<Option<usize>>,
    pub looks_for_copies: AtomicBool,
    /// The longest push of a source that measures its pushes, in nanoseconds.
    pub longest_push: AtomicU64,
    /// The longest time between two pushes of it, which waits a millisecond between them:
    /// on one thread another component holds it up without the lock too.
    pub longest_turn: AtomicU64,
    /// The first record that a reader did after its starting data.
    pub first: AtomicU64,
    /// Rows that the source gives to a reader that starts, and records that it sends
    /// while the reader waits for them.
    pub rows: AtomicU64,
    pub covers: AtomicU64,
    pub sent: AtomicU64,
}

/// The case that is running. A component has no other way to the program.
static CASE: Mutex<Option<Arc<Case>>> = Mutex::new(None);

impl Case {
    pub fn new() -> Arc<Self> {
        let case = Arc::new(Self::default());
        case.orders.store(u64::MAX, SeqCst);
        *CASE.lock_recover() = Some(case.clone());
        case
    }

    fn now() -> Result<Arc<Self>> {
        let case = CASE.lock_recover().clone();
        case.ok_or_else(|| Error::permanent("no case is running"))
    }

    /// Every source sends `records` more, and every reader does `each`.
    pub fn go(&self, records: u64, each: u64) {
        for (_, done) in &*self.done.lock_recover() {
            done.store(0, SeqCst);
        }
        self.left.store(self.readers.load(SeqCst), SeqCst);
        self.each.store(each, SeqCst);
        self.goal.send_modify(|goal| *goal += records);
    }

    pub async fn finished(&self) {
        self.finished.notified().await;
    }

    /// Some reader has done a record that is no starting data.
    pub async fn first_record(&self) {
        let is_first = |(_, done): &(String, Arc<AtomicU64>)| done.load(SeqCst) > 0;
        while !self.done.lock_recover().iter().any(is_first) {
            sleep(Duration::from_millis(1)).await;
        }
    }

    /// Everything that is after `source` in the graph counts.
    async fn waits_for_readers(&self, source: &str, sent: u64) {
        let is_after = |port: &str| port == source || !port.starts_with("orders");
        loop {
            let moved = self.moved.notified();
            let least = {
                let readers = self.done.lock_recover();
                let after = readers.iter().filter(|(port, _)| is_after(port));
                after.map(|(_, done)| done.load(SeqCst)).min()
            };
            if least.is_none_or(|least| sent.saturating_sub(least) <= BEHIND) {
                return;
            }
            moved.await;
        }
    }
}

/// Where the contents of a change are in memory.
fn place(change: &Change) -> Option<usize> {
    Some(std::ptr::from_ref(change.item()?) as usize)
}

fn nanos(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

pub fn order(id: u64) -> Change {
    Change::insert(Node::new("Order", id.to_string()).set("total", 100_i64))
}

#[derive(Settings, Clone, Debug)]
pub struct SourceSettings {
    /// Says how long its longest push took, and waits between two of them.
    #[setting(default = false)]
    pub measures: bool,
    /// Each push says its position in the log of the outside system.
    #[setting(default = false)]
    pub positions: bool,
    /// It sends nothing.
    #[setting(default = false)]
    pub idle: bool,
    /// Its rate does not follow the readers.
    #[setting(default = false)]
    pub free: bool,
}

pub struct Orders {
    name: String,
    settings: SourceSettings,
    case: Arc<Case>,
}

#[component("bench/orders")]
impl Source for Orders {
    type Settings = SourceSettings;

    fn ports(_settings: &SourceSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        Ok(())
    }

    fn build(settings: SourceSettings, build: &Build) -> Result<Self> {
        let (name, case) = (build.name.clone(), Case::now()?);
        Ok(Self {
            name,
            settings,
            case,
        })
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let case = &self.case;
        if self.settings.idle {
            return Ok(());
        }
        if self.settings.measures {
            loop {
                let begin = Instant::now();
                out.push("out", order(0)).await?;
                case.longest_push.fetch_max(nanos(begin), SeqCst);
                sleep(Duration::from_millis(1)).await;
                case.longest_turn.fetch_max(nanos(begin), SeqCst);
            }
        }
        let mut goal = case.goal.subscribe();
        let mut sent = 0;
        loop {
            let until = *goal.borrow_and_update();
            let begin = sent;
            while sent < until {
                if !self.settings.free && (sent - begin) % OFTEN == 0 {
                    case.waits_for_readers(&self.name, sent - begin).await;
                }
                let change = order(sent % case.orders.load(SeqCst));
                if case.looks_for_copies.load(SeqCst) {
                    *case.made.lock_recover() = place(&change);
                }
                sent += 1;
                let push = out.push("out", change);
                match self.settings.positions {
                    true => push.as_of(sent).await?,
                    false => push.await?,
                }
                case.sent.store(sent, SeqCst);
            }
            if goal.changed().await.is_err() {
                return Ok(());
            }
        }
    }

    async fn present_state(&self, _port: &str, _state: &StateView) -> Result<Present> {
        let case = &self.case;
        let until = case.sent.load(SeqCst) + case.covers.load(SeqCst);
        while case.sent.load(SeqCst) < until {
            tokio::task::yield_now().await;
        }
        let rows = (0..case.rows.load(SeqCst)).map(order);
        Ok(match self.settings.positions {
            true => Present::of(rows).as_of(case.sent.load(SeqCst)),
            false => Present::of(rows),
        })
    }
}

/// The part of a reader that counts.
struct Reader {
    case: Arc<Case>,
    /// By the IN port.
    done: Vec<(String, Arc<AtomicU64>)>,
    all: AtomicU64,
}

impl Reader {
    fn new(settings: &ReaderSettings) -> Result<Self> {
        let case = Case::now()?;
        let ports = settings.inputs.iter();
        let done: Vec<_> = ports.map(|port| (port.clone(), Arc::default())).collect();
        case.done.lock_recover().extend(done.iter().cloned());
        case.readers.fetch_add(1, SeqCst);
        let all = AtomicU64::new(0);
        Ok(Self { case, done, all })
    }

    fn read(&self, record: &Record) {
        if record.is_starting_data() {
            return;
        }
        let case = &self.case;
        if case.looks_for_copies.load(SeqCst) {
            let got = record.changes().first().and_then(place);
            if *case.made.lock_recover() != got {
                case.copies.fetch_add(1, SeqCst);
            }
        }
        for (port, done) in &self.done {
            if port == record.port() && (done.fetch_add(1, SeqCst) + 1) % OFTEN == 0 {
                case.moved.notify_waiters();
            }
        }
        let all = self.all.fetch_add(1, SeqCst) + 1;
        if all == 1 {
            case.first.store(record.id().position().number(), SeqCst);
        }
        if all == case.each.load(SeqCst) {
            self.all.store(0, SeqCst);
        }
        if all == case.each.load(SeqCst) && case.left.fetch_sub(1, SeqCst) == 1 {
            case.finished.notify_one();
        }
    }
}

#[derive(Settings, Clone, Debug)]
pub struct ReaderSettings {
    /// The IN ports.
    pub inputs: Vec<String>,
    /// It writes one key of its state in each step.
    #[setting(default = false)]
    pub writes: bool,
    /// It takes no part in the end of a round.
    #[setting(default = false)]
    pub apart: bool,
}

fn inputs(settings: &ReaderSettings, ports: &mut Ports) {
    for name in &settings.inputs {
        ports.input(name);
    }
}

/// Sends on what it gets.
pub struct Pass {
    writes: bool,
    reader: Reader,
}

#[component("bench/pass")]
impl ContinuousModel for Pass {
    type Settings = ReaderSettings;

    fn ports(settings: &ReaderSettings, ports: &mut Ports) -> Result<()> {
        inputs(settings, ports);
        ports.output("out");
        Ok(())
    }

    fn build(settings: ReaderSettings, _build: &Build) -> Result<Self> {
        let writes = settings.writes;
        let reader = Reader::new(&settings)?;
        Ok(Self { writes, reader })
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if self.writes {
            for change in record.changes() {
                let total = change.whole_number("total");
                step.state().put(change.id(), total).await?;
            }
        }
        // A clone of a change shares its contents.
        step.push("out", record.changes().to_vec())?;
        self.reader.read(&record);
        Ok(())
    }
}

/// Counts what it gets.
pub struct Email {
    reader: Option<Reader>,
}

#[component("bench/email")]
impl Reaction for Email {
    type Settings = ReaderSettings;

    fn ports(settings: &ReaderSettings, ports: &mut Ports) -> Result<()> {
        inputs(settings, ports);
        Ok(())
    }

    fn build(settings: ReaderSettings, _build: &Build) -> Result<Self> {
        let reader = (!settings.apart).then(|| Reader::new(&settings));
        let reader = reader.transpose()?;
        Ok(Self { reader })
    }

    async fn step(&self, record: Record, _step: &mut Step<'_>) -> Result<()> {
        if let Some(reader) = &self.reader {
            reader.read(&record);
        }
        Ok(())
    }
}
