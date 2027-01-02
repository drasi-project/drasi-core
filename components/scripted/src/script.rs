// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{sync::Arc, time::Duration};

use drasi_contracts::{
    contract::{Change, Changes, Error, Loss, OutPort, Outputs, PushError, Record, Result},
    sync::MutexExt,
};
use tokio::time::timeout;

use crate::{
    kept,
    state_store::Disk,
    world::{Handles, Lines},
    Call, Gate, Hook, Outcome, Scripts, WAIT,
};

/// What a source or a continuous model keeps in its state, and gives as its present state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Keep {
    /// Nothing. A reader starts empty.
    #[default]
    Nothing,
    /// The number of changes so far. The component sends it, as the property
    /// `count` of the row `count`, in place of the record.
    Count,
    /// The last item for each id. The component sends the record as it is.
    Last,
}

/// The script of one component, and the record of the calls on it. A state store has
/// one too, with words of its own.
///
/// Without a line, a component succeeds at every call. A source sends nothing,
/// a continuous model passes each record on to every OUT port, and a reaction
/// takes each record.
///
/// A line can come before the component is built, and stays for its later
/// objects.
#[derive(Clone)]
pub struct Script {
    scripts: Scripts,
    component: Arc<str>,
}

/// How calls end.
impl Script {
    /// The next call of `hook` ends like this. Another line for the same hook is
    /// for the call after it. A `run` that has begun and not ended is the next
    /// call of [`Hook::Run`].
    pub fn next(&self, hook: Hook, outcome: Outcome) {
        self.next_numbered(hook, outcome);
    }

    /// As [`Script::next`], and returns the number of the call that ends like this. The first
    /// call of a hook is number 1, as [`Script::count`] counts.
    pub fn next_numbered(&self, hook: Hook, outcome: Outcome) -> usize {
        self.change(|lines| {
            let mut number = lines.next_call(hook);
            while lines.outcomes.contains_key(&(hook, number)) {
                number += 1;
            }
            lines.outcomes.insert((hook, number), outcome);
            usize::try_from(number).unwrap_or(usize::MAX)
        })
    }

    /// The call of `hook` that is number `n` from now ends like this. The next
    /// one is number 1.
    pub fn nth(&self, hook: Hook, n: u64, outcome: Outcome) {
        self.change(|lines| {
            let number = lines.next_call(hook) + n.saturating_sub(1);
            lines.outcomes.insert((hook, number), outcome);
        });
    }

    /// The next call of `hook` fails. The error says if the graph tries again.
    ///
    /// ```no_run
    /// # use drasi_scripted_components::{Hook, Script};
    /// # use drasi_contracts::contract::Error;
    /// # fn a(audit: Script) {
    /// audit.fail_next(Hook::Start, Error::retryable("not yet"));
    /// # }
    /// ```
    pub fn fail_next(&self, hook: Hook, error: Error) {
        self.next(hook, Outcome::Fail(error));
    }

    /// The next call of `hook` panics.
    pub fn panic_next(&self, hook: Hook) {
        self.next(hook, Outcome::Panic);
    }

    /// The next call of `hook` waits at the gate that this returns. A build
    /// and [`Hook::Loses`] cannot wait: they fail instead.
    pub fn hold(&self, hook: Hook) -> Gate {
        let gate = Gate::new(format!("{hook:?} of `{}`", self.component));
        self.next(hook, Outcome::Hold(gate.clone()));
        gate
    }

    /// The step that is number `n` from now fails, after the component has
    /// written its state and its records. The next step is number 1.
    pub fn fail_step(&self, n: u64, error: Error) {
        self.nth(Hook::Step, n, Outcome::Fail(error));
    }

    /// The next step waits at the gate that this returns, before it ends.
    pub fn hold_step(&self) -> Gate {
        self.hold(Hook::Step)
    }

    /// Ends `run` without an error.
    pub fn end_run(&self) {
        self.next(Hook::Run, Outcome::Succeed);
    }

    /// Takes back every outcome for `hook` that no call has had yet, and for
    /// [`Hook::Loses`] the answer of [`Script::loses`].
    pub fn clear(&self, hook: Hook) {
        self.change(|lines| {
            lines.outcomes.retain(|(of, _), _| *of != hook);
            if hook == Hook::Loses {
                lines.loses = None;
            }
        });
    }

    /// From now on, the component says that a planned change loses this. An error
    /// refuses the change. Without this line the marks of the settings answer.
    ///
    /// ```
    /// # use drasi_scripted_components::Scripts;
    /// # use drasi_contracts::contract::{Error, Loss};
    /// # let big_orders = Scripts::new().script("big-orders");
    /// big_orders.loses(Ok(Loss::Object));
    /// big_orders.loses(Err(Error::permanent("not this change")));
    /// ```
    pub fn loses(&self, answer: Result<Loss>) {
        self.change(|lines| lines.loses = Some(answer));
    }
}

/// What a source does.
impl Script {
    /// Sends a record from the source, and returns what the graph answered. It
    /// waits for the first `run` of the object.
    ///
    /// ```no_run
    /// # use drasi_contracts::contract::prelude::*;
    /// # async fn a(orders: drasi_scripted_components::Script) -> Result<()> {
    /// orders.push("out", Change::insert(Node::new("Order", "1"))).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the refusal, or [`PushError::NotRunning`] when `run` does not
    /// begin within [`crate::WAIT`].
    pub async fn push(&self, port: &str, changes: impl Into<Changes>) -> Result<(), PushError> {
        let outputs = self.outputs().await.map_err(|_| PushError::NotRunning)?;
        self.push_with(&outputs, port, changes.into(), None).await
    }

    /// As [`Script::push`], for a record that stands at `position` in the log of
    /// an outside system.
    ///
    /// # Errors
    ///
    /// As [`Script::push`].
    pub async fn push_as_of(
        &self,
        port: &str,
        position: u64,
        changes: impl Into<Changes>,
    ) -> Result<(), PushError> {
        let outputs = self.outputs().await.map_err(|_| PushError::NotRunning)?;
        self.push_with(&outputs, port, changes.into(), Some(position))
            .await
    }

    /// The outputs that the source got at its last `run`, for a push to two
    /// ports, or a push with state.
    ///
    /// ```no_run
    /// # use drasi_contracts::contract::prelude::*;
    /// # async fn a(orders: drasi_scripted_components::Script, one: Change) -> Result<()> {
    /// let out = orders.outputs().await?;
    /// out.push("out", one).with_state("last", 1).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when `run` does not begin within [`crate::WAIT`].
    pub async fn outputs(&self) -> Result<Outputs> {
        self.wait("`run` of the source", |lines| {
            lines.handles.upgrade()?.outputs.lock_recover().clone()
        })
        .await
    }

    /// Whether the graph has called `run` since the last `start` or `resume`, and neither
    /// `stop` nor `pause` since. A component is Running a moment before its `run` is called,
    /// and until then the script has the [`Outputs`] of the start before it.
    pub fn has_begun_to_run(&self) -> bool {
        self.change_quietly(|lines| lines.run_begun)
    }

    /// Waits until [`Script::has_begun_to_run`].
    ///
    /// # Errors
    ///
    /// Returns an error that says what it waited for, after [`crate::WAIT`].
    pub async fn wait_run(&self) -> Result<()> {
        self.wait("`run`", |lines| lines.run_begun.then_some(()))
            .await
    }

    /// The source sends this record inside `run`. A refusal then ends `run`,
    /// and the record is sent again at the next `run`.
    pub fn push_in_run(&self, port: &str, changes: impl Into<Changes>) {
        let push = (port.to_owned(), changes.into());
        self.change(|lines| lines.run_pushes.push_back(push));
    }
}

/// What a step does.
impl Script {
    /// The continuous model sends only for the records that `when` accepts.
    pub fn push_when(&self, when: impl Fn(&Record) -> bool + Send + Sync + 'static) {
        self.change(|lines| lines.push_when = Some(Arc::new(when)));
    }

    /// The continuous model sends what `make` gives to this OUT port, in place of
    /// the record.
    pub fn sends(&self, port: &str, make: impl Fn(&Record) -> Changes + Send + Sync + 'static) {
        self.change(|lines| lines.sends.insert(port.to_owned(), Arc::new(make)));
    }

    /// The source or the continuous model keeps this in its state, together with
    /// what it sends. For a source that is each [`Script::push`] and
    /// [`Script::push_in_run`], and not a push with [`Script::outputs`].
    pub fn keep(&self, keep: Keep) {
        self.change(|lines| lines.keep = keep);
    }

    /// Each step takes at least as long as this rate says, from now on. A step
    /// that already waits follows the new rate. At 0 no step ends.
    pub fn records_per_second(&self, rate: impl Into<f64>) {
        let rate = rate.into();
        self.change(|lines| lines.records_per_second = Some(rate));
    }

    /// Steps take no time again.
    pub fn full_speed(&self) {
        self.change(|lines| lines.records_per_second = None);
    }

    /// The next step asks for a notice through the notice port `port`, `after`
    /// the Graph Time of the step. The settings declare the port in `notices`.
    pub fn notify(&self, port: &str, key: &str, after: Duration) {
        let notice = (port.to_owned(), key.to_owned(), Some(after));
        self.change(|lines| lines.notices.push_back(notice));
    }

    /// The next step withdraws a notice.
    pub fn withdraw_notice(&self, port: &str, key: &str) {
        let notice = (port.to_owned(), key.to_owned(), None);
        self.change(|lines| lines.notices.push_back(notice));
    }
}

/// The tools of a sender.
impl Script {
    /// An OUT port of a source or of a continuous model, to look at its readers,
    /// to check before a push, and to change the size of its buffer.
    ///
    /// ```no_run
    /// # async fn a(orders: drasi_scripted_components::Script) -> drasi_contracts::contract::Result<()> {
    /// let out = orders.port("out").await?;
    /// if out.would_lose_a_reader() { out.resize(out.size() * 2).await?; }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error when a source does not begin `run`, or a continuous model
    /// does not get its first record, within [`crate::WAIT`], and for a port that
    /// the source does not have.
    pub async fn port(&self, port: &str) -> Result<Arc<OutPort>> {
        let what = format!("the OUT port `{port}`");
        let port = self.wait(&what, |lines| {
            let handles = lines.handles.upgrade()?;
            if let Some(outputs) = &*handles.outputs.lock_recover() {
                return Some(outputs.port(port).map(Arc::new));
            }
            let port = handles.ports.lock_recover().get(port).cloned();
            port.map(Ok)
        });
        Ok(port.await??)
    }

    /// Before each push, the component looks if a reader would lose its place,
    /// and then doubles the buffer, up to `most` records.
    pub fn grow_buffer_to(&self, most: usize) {
        self.change(|lines| lines.most = Some(most));
    }

    /// Sends from a source, with the state that it keeps.
    pub(crate) async fn push_with(
        &self,
        out: &Outputs,
        port: &str,
        changes: Changes,
        as_of: Option<u64>,
    ) -> Result<(), PushError> {
        self.make_room(&out.port(port)?)
            .await
            .map_err(PushError::Store)?;
        let keep = self.change_quietly(|lines| lines.keep);
        let mut state = out.state_to_write();
        let changes = kept::keep(keep, changes, &mut state).await;
        let changes = changes.map_err(PushError::Store)?;
        let push = out.push(port, changes).and_state(state);
        match as_of {
            Some(position) => push.as_of(position).await,
            None => push.await,
        }
    }

    pub(crate) async fn make_room(&self, port: &OutPort) -> Result<()> {
        match self.change_quietly(|lines| lines.most) {
            Some(most) if port.would_lose_a_reader() && port.size() < most => {
                port.resize(port.size().saturating_mul(2).clamp(1, most))
                    .await
            }
            _ => Ok(()),
        }
    }
}

/// Starting data.
impl Script {
    /// A source or a continuous model gives these changes as the present state of
    /// each OUT port.
    pub fn present_state(&self, changes: impl IntoIterator<Item = Change>) {
        let changes = changes.into_iter().collect();
        self.change(|lines| lines.present = Some((None, changes)));
    }

    /// As [`Script::present_state`], as it is at `position` in the log of an
    /// outside system. The source says the same on its pushes, with
    /// [`Script::push_as_of`].
    pub fn present_state_as_of(&self, position: u64, changes: impl IntoIterator<Item = Change>) {
        let changes = changes.into_iter().collect();
        self.change(|lines| lines.present = Some((Some(position), changes)));
    }

    /// The bootstrap provider gives these changes to every port that has no data
    /// of its own. A port gets only the labels that it asked for.
    pub fn provide(&self, changes: impl IntoIterator<Item = Change>) {
        let changes = changes.into_iter().collect();
        self.change(|lines| lines.provided.insert(None, changes));
    }

    /// The bootstrap provider gives these changes to this port.
    pub fn provide_to(&self, port: &str, changes: impl IntoIterator<Item = Change>) {
        let changes = changes.into_iter().collect();
        self.change(|lines| lines.provided.insert(Some(port.to_owned()), changes));
    }
}

/// How the writes of a state store end ([`ScriptedStateStore`](crate::ScriptedStateStore)).
///
/// Every number counts from now, and the next write is number 1. A write is counted
/// when it is applied, when it fails and when the process ends at it. A write that the
/// log refuses is not counted, and neither is one whose caller is gone. A later line
/// for the end of the same write takes the place of the one before it.
///
/// ```no_run
/// # use drasi_scripted_components::Script;
/// # async fn a(disk: Script) -> drasi_contracts::contract::Result<()> {
/// disk.fail_write(2);
/// let gate = disk.hold_write();
/// gate.entered().await?;
/// gate.release();
/// assert_eq!(disk.writes(), 5);
/// # Ok(()) }
/// ```
impl Script {
    /// The write that is number `n` from now fails, and the store says so. Nothing of
    /// it is applied, and its log takes no more writes until it is opened again.
    pub fn fail_write(&self, n: u64) {
        self.disk().fail_write(n);
    }

    /// The change of an index that is number `n` from now fails, and does nothing. The
    /// changes of all indexes of the store are counted together, in and outside a step, and
    /// so is each `pop` of a queue. The joins of an index are a setting, and are not counted.
    ///
    /// The log goes on. A store may keep a half of such a change in the session, so nobody
    /// may give that session to a write.
    pub fn fail_index_change(&self, n: u64) {
        self.disk().fail_index_change(n);
    }

    /// The process ends at the write that is number `n` from now, and the store does
    /// not have it.
    ///
    /// The store keeps every write that it has called stored, and loses every later
    /// one, with what its session changed in the indexes. Without
    /// [`Script::hold_stored`] it calls each write stored at once, so it loses none.
    ///
    /// Every log that was open is dead from then on: its calls change nothing, and
    /// answer "the process has ended". No log can be opened before
    /// [`Script::restart`].
    pub fn crash_at_write(&self, n: u64) {
        self.disk().crash_at_write(n);
    }

    /// As [`Script::crash_at_write`], but the store has the write stored, and nobody
    /// heard it.
    ///
    /// A store never has a hole in its line. So it has every write of the same log
    /// before this one too, also those whose answer [`Script::hold_stored`] holds.
    pub fn crash_after_write(&self, n: u64) {
        self.disk().crash_after_write(n);
    }

    /// The next write waits at the gate that this returns, before it is applied, and
    /// every write after it waits for it. It can still fail then, or be the end of the
    /// process.
    pub fn hold_write(&self) -> Gate {
        let gate = Gate::new(format!("a write of `{}`", self.component));
        self.disk().hold_write(gate.clone());
        gate
    }

    /// The next answer that a write is stored waits at the gate that this returns: the
    /// store is behind, and writes go on. A graph makes no more of them meanwhile: it
    /// waits for the answer before its next write.
    ///
    /// A log that waits for a write reaches the gate. The answer is for the writes
    /// that were applied when the wait began. What the store has said before stays
    /// said.
    ///
    /// The end of the process loses every write that is not called stored
    /// ([`Script::crash_at_write`]). A log that is dropped and opened again in the
    /// same process loses none: an opening says that the store has all of the log.
    pub fn hold_stored(&self) -> Gate {
        let gate = Gate::new(format!("an answer `stored` of `{}`", self.component));
        self.disk().hold_stored(gate.clone());
        gate
    }

    /// How many writes the store has applied since it was made, in all of its logs and
    /// over every restart. A write that a crash took away stays counted.
    pub fn writes(&self) -> u64 {
        self.disk().writes()
    }

    /// Whether the process has ended at a write, and [`Script::restart`] has not begun
    /// a new one.
    pub fn crashed(&self) -> bool {
        self.disk().crashed()
    }

    /// Waits until the process has ended at a write.
    ///
    /// # Errors
    ///
    /// Returns an error that says what it waited for, after [`crate::WAIT`].
    pub async fn wait_crash(&self) -> Result<()> {
        let waited = timeout(WAIT, self.disk().wait_crash()).await;
        waited.map_err(|_| {
            let disk = &self.component;
            Error::permanent(format!("waited {WAIT:?} for a crash of `{disk}`"))
        })
    }

    /// Begins a new process. The one before it ends here, when no crash has ended it.
    ///
    /// Nothing of the old process has effect any more: its open sessions are rolled
    /// back, its logs have no owner, and a write or an answer that waits at a gate is
    /// over, with its line. The other lines of the script stay. A log that is opened
    /// now has exactly the writes that a crash leaves ([`Script::crash_at_write`]).
    pub fn restart(&self) {
        self.disk().restart();
    }

    pub(crate) fn disk(&self) -> Arc<Disk> {
        self.change_quietly(|lines| lines.disk.get_or_insert_default().clone())
    }
}

/// The record of the calls.
impl Script {
    /// The name of the component.
    pub fn component(&self) -> &str {
        &self.component
    }

    /// Every call on the component, in order.
    pub fn calls(&self) -> Vec<Call> {
        let world = self.scripts.world();
        let calls = world.calls.iter();
        calls.filter(|call| self.is_mine(call)).cloned().collect()
    }

    /// The build, the hooks and the changes of settings, each with its object.
    /// The work is not here: `run`, steps and starting data.
    pub fn hooks(&self) -> Vec<(Hook, u64)> {
        let calls = self.calls().into_iter();
        calls
            .filter(|call| call.hook.is_life())
            .map(|call| (call.hook, call.object))
            .collect()
    }

    /// How many times `hook` was called.
    pub fn count(&self, hook: Hook) -> usize {
        let mut world = self.scripts.world();
        let made = world.lines(&self.component).made.get(&hook).copied();
        usize::try_from(made.unwrap_or_default()).unwrap_or(usize::MAX)
    }

    /// The numbers of the objects that were built, in order. A build that failed
    /// has a number too.
    pub fn objects(&self) -> Vec<u64> {
        let calls = self.calls().into_iter();
        calls
            .filter(|call| call.hook == Hook::Build)
            .map(|call| call.object)
            .collect()
    }

    /// The records of the steps that succeeded, in order.
    pub fn records(&self) -> Vec<Record> {
        let world = self.scripts.world();
        let calls = world.calls.iter();
        calls
            .filter(|call| self.is_mine(call) && call.succeeded)
            .filter_map(|call| call.record().cloned())
            .collect()
    }

    /// The changes of [`Script::records`], in one list.
    pub fn received(&self) -> Changes {
        let records = self.records();
        records
            .iter()
            .flat_map(|record| record.changes().iter().cloned())
            .collect()
    }

    /// Waits until `hook` has been called this many times.
    ///
    /// # Errors
    ///
    /// Returns an error that says what it waited for, after [`crate::WAIT`].
    pub async fn wait_count(&self, hook: Hook, times: usize) -> Result<()> {
        self.wait(&format!("{times} calls of {hook:?}"), |lines| {
            let made = lines.made.get(&hook).copied().unwrap_or_default();
            (made >= times as u64).then_some(())
        })
        .await
    }

    /// Waits until this many steps have succeeded.
    ///
    /// # Errors
    ///
    /// Returns an error that says what it waited for, after [`crate::WAIT`].
    pub async fn wait_records(&self, records: usize) -> Result<()> {
        let what = format!("{records} finished steps of `{}`", self.component);
        self.scripts
            .wait_for(&what, |calls| {
                let done = calls
                    .iter()
                    .filter(|call| self.is_mine(call) && call.hook == Hook::Step && call.succeeded);
                done.count() >= records
            })
            .await
    }
}

impl Script {
    pub(crate) fn new(scripts: Scripts, component: &str) -> Self {
        Self {
            scripts,
            component: component.into(),
        }
    }

    pub(crate) fn scripts(&self) -> &Scripts {
        &self.scripts
    }

    pub(crate) fn change<T>(&self, change: impl FnOnce(&mut Lines) -> T) -> T {
        self.scripts
            .change(|world| change(world.lines(&self.component)))
    }

    /// Reads or changes the lines without waking anything that waits.
    pub(crate) fn change_quietly<T>(&self, change: impl FnOnce(&mut Lines) -> T) -> T {
        change(self.scripts.world().lines(&self.component))
    }

    pub(crate) fn set_handles(&self, handles: &Arc<Handles>) {
        self.change(|lines| lines.handles = Arc::downgrade(handles));
    }

    async fn wait<T>(&self, what: &str, found: impl Fn(&mut Lines) -> Option<T>) -> Result<T> {
        let what = format!("{what} of `{}`", self.component);
        self.scripts
            .wait(&what, |world| found(world.lines(&self.component)))
            .await
    }

    fn is_mine(&self, call: &Call) -> bool {
        *call.component == *self.component
    }
}
