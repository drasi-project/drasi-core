// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One object of a scripted component: it records each call and does what the
//! script says.

use std::sync::Arc;

use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use futures_util::{future::ready, stream::once};
use tokio::time::{sleep_until, Instant};

use crate::{
    kept, world::Handles, Call, Gate, Hook, Keep, Outcome, Script, ScriptedSettings, Scripts, With,
};

/// What the four components share. A clone is the same object.
#[derive(Clone)]
pub(crate) struct Object {
    script: Script,
    number: u64,
    handles: Arc<Handles>,
}

/// A call that has begun.
pub(crate) struct Begun {
    hook: Hook,
    /// Its place in the list of all calls.
    at: usize,
    /// Its number among the calls of this hook.
    number: u64,
}

impl Begun {
    /// Records the call.
    fn new(script: &Script, hook: Hook, object: u64, with: With) -> Self {
        let component = script.component();
        script.scripts().change(|world| {
            let at = world.calls.len();
            world.calls.push(Call {
                component: component.to_owned(),
                hook,
                object,
                with,
                succeeded: false,
            });
            let lines = world.lines(component);
            let made = lines.made.entry(hook).or_default();
            *made += 1;
            let number = *made;
            match hook {
                Hook::Run => (lines.running, lines.run_begun) = (Some(number), true),
                Hook::Start | Hook::Resume | Hook::Pause | Hook::Stop => lines.run_begun = false,
                _ => {}
            }
            Self { hook, at, number }
        })
    }

    /// Fails or panics when the script says so, or gives the gate to wait at.
    fn outcome(&self, script: &Script) -> Result<Option<Gate>> {
        let place = (self.hook, self.number);
        match script.change(|lines| lines.outcomes.remove(&place)) {
            None | Some(Outcome::Succeed) => Ok(None),
            Some(Outcome::Fail(error)) => Err(error),
            Some(Outcome::Panic) => scripted_panic(self.hook, script),
            Some(Outcome::Hold(gate)) => Ok(Some(gate)),
        }
    }

    fn succeeded(&self, script: &Script) {
        let scripts = script.scripts();
        scripts.change(|world| world.calls[self.at].succeeded = true);
    }

    /// Ends a call that is not async, so that it cannot wait. `answer` is its
    /// result when the script has no outcome for this call.
    fn end_now<T>(&self, script: &Script, answer: Result<T>) -> Result<T> {
        if self.outcome(script)?.is_some() {
            let hook = self.hook;
            return Err(Error::permanent(format!("{hook:?} cannot wait at a gate")));
        }
        if answer.is_ok() {
            self.succeeded(script);
        }
        answer
    }
}

// The test asked for this panic, to see what the graph does with it.
#[allow(clippy::panic)]
fn scripted_panic(hook: Hook, script: &Script) -> ! {
    panic!("scripted panic of {hook:?} on `{}`", script.component())
}

/// Answers what a planned change loses: as the script says, or as the marks of
/// the settings say.
pub(crate) fn loses(change: &Planned<'_, ScriptedSettings>) -> Result<Loss> {
    let script = Scripts::of(change.instance_id.as_str()).script(change.name);
    let with = With::Change {
        old: Box::new(change.old.clone()),
        new: Box::new(change.new.clone()),
        inputs_changed: change.inputs_changed,
        transforms_changed: change.transforms_changed.clone(),
    };
    let call = Begun::new(&script, Hook::Loses, 0, with);
    let answer = script.change_quietly(|lines| lines.loses.clone());
    let answer = answer.unwrap_or_else(|| Ok(change.from_marks()));
    call.end_now(&script, answer)
}

/// Says that `run` has ended when it is dropped.
struct Running<'a>(&'a Script, u64);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.change(|lines| {
            if lines.running == Some(self.1) {
                lines.running = None;
            }
        });
    }
}

/// The name of the component in the definition, also of an object that is built only to erase
/// what an earlier one has left.
fn name_of(build: &Build) -> &str {
    let its_id = format!("-{}", build.component_id);
    build.name.trim_end_matches(its_id.as_str())
}

impl Object {
    /// Makes the object, unless the script says that the build fails.
    pub fn build(settings: ScriptedSettings, build: &Build) -> Result<Self> {
        let scripts = Scripts::of(build.instance_id.as_str());
        let number = scripts.change(|world| {
            world.objects += 1;
            world.objects
        });
        let object = Self {
            script: scripts.script(name_of(build)),
            number,
            handles: Arc::default(),
        };
        let call = object.begin(
            Hook::Build,
            With::Build {
                settings: Box::new(settings),
                identity: build.identity.clone(),
            },
        );
        call.end_now(&object.script, Ok(()))?;
        Ok(object)
    }

    /// Records a call that needs nothing done, and ends it as the script says.
    pub async fn play(&self, hook: Hook, with: With) -> Result<()> {
        let call = self.begin(hook, with);
        self.end(&call).await
    }

    fn begin(&self, hook: Hook, with: With) -> Begun {
        Begun::new(&self.script, hook, self.number, with)
    }

    async fn end(&self, call: &Begun) -> Result<()> {
        if let Some(gate) = call.outcome(&self.script)? {
            gate.pass().await;
        }
        call.succeeded(&self.script);
        Ok(())
    }

    /// Keeps the outputs of a source for the test.
    pub fn set_outputs(&self, out: &Outputs) {
        *self.handles.outputs.lock_recover() = Some(out.clone());
        self.script.set_handles(&self.handles);
    }

    /// Runs until the script ends it. A source gives its outputs, to push the
    /// records of `push_in_run`.
    pub async fn run(&self, out: Option<&Outputs>) -> Result<()> {
        let call = self.begin(Hook::Run, With::Nothing);
        let running = Running(&self.script, call.number);
        loop {
            let changed = self.script.scripts().changed();
            let push = self
                .script
                .change_quietly(|lines| lines.run_pushes.front().cloned());
            if let (Some(out), Some((port, changes))) = (out, push) {
                self.script.push_with(out, &port, changes, None).await?;
                self.script.change(|lines| lines.run_pushes.pop_front());
                continue;
            }
            let place = (Hook::Run, call.number);
            if self
                .script
                .change_quietly(|lines| lines.outcomes.contains_key(&place))
            {
                // From here on, a line for `run` is for the next one.
                drop(running);
                return self.end(&call).await;
            }
            changed.await;
        }
    }

    /// One step. The outcome comes after the work, so that a failure has something
    /// to undo. A reaction has no `outs`.
    pub async fn step(&self, record: Record, step: &mut Step<'_>, outs: &[String]) -> Result<()> {
        let call = self.begin(Hook::Step, With::Record(record.clone()));
        self.wait_for_rate().await;
        let asked = self.ask_notices(step).await?;
        if !outs.is_empty() {
            self.send(&record, step, outs).await?;
        }
        self.end(&call).await?;
        self.script
            .change(|lines| drop(lines.notices.drain(..asked)));
        Ok(())
    }

    async fn wait_for_rate(&self) {
        let begun = Instant::now();
        loop {
            let changed = self.script.scripts().changed();
            let Some(rate) = self.script.change_quietly(|lines| lines.records_per_second) else {
                return;
            };
            let time = Duration::try_from_secs_f64(rate.recip()).ok();
            let end = time.and_then(|time| begun.checked_add(time));
            tokio::select! {
                () = async {
                    match end {
                        Some(end) => sleep_until(end).await,
                        None => std::future::pending().await,
                    }
                } => return,
                () = changed => {}
            }
        }
    }

    /// Asks for the notices of the script, and returns how many there are.
    async fn ask_notices(&self, step: &mut Step<'_>) -> Result<usize> {
        let notices = self.script.change_quietly(|lines| lines.notices.clone());
        for (port, key, after) in &notices {
            match after {
                Some(after) => {
                    let at = step.graph_time() + *after;
                    step.notify_at(port, key, at).await?;
                }
                None => step.withdraw_notice(port, key).await?,
            }
        }
        Ok(notices.len())
    }

    /// Keeps what the script says, and sends to each OUT port.
    async fn send(&self, record: &Record, step: &mut Step<'_>, outs: &[String]) -> Result<()> {
        let ports: Vec<_> = outs
            .iter()
            .map(|port| Ok((port.clone(), Arc::new(step.port(port)?))))
            .collect::<Result<_>>()?;
        self.handles.ports.lock_recover().extend(ports.clone());
        self.script.set_handles(&self.handles);

        let (keep, when, sends) = self
            .script
            .change_quietly(|lines| (lines.keep, lines.push_when.clone(), lines.sends.clone()));
        let changes = kept::keep(keep, record.changes().to_vec(), step.state()).await?;
        if when.is_some_and(|when| !when(record)) {
            return Ok(());
        }
        for (name, port) in ports {
            self.script.make_room(&port).await?;
            let changes = match sends.get(&name) {
                Some(make) => make(record),
                None => changes.clone(),
            };
            step.push(&name, changes)?;
        }
        Ok(())
    }

    /// The scripted present state, or what the component keeps.
    pub async fn present_state(&self, port: &str, state: &StateView) -> Result<Present> {
        self.play(Hook::PresentState, With::Port(port.to_owned()))
            .await?;
        let (present, keep) = self
            .script
            .change_quietly(|lines| (lines.present.clone(), lines.keep));
        let (position, changes) = match (present, keep) {
            (Some((position, changes)), _) => (position, ChangeStream::of(changes)),
            (None, Keep::Nothing) => (None, ChangeStream::empty()),
            (None, Keep::Count) => (None, ChangeStream::of(kept::count(state).await?)),
            (None, Keep::Last) => {
                let last = state.map(kept::LAST).entries::<Item>();
                let last = last.map_ok(|(_, item)| Change::insert(item));
                (None, ChangeStream::from(last))
            }
        };
        let changes = self.data(changes);
        let present = Present::from(changes);
        Ok(match position {
            Some(position) => present.as_of(position),
            None => present,
        })
    }

    /// The scripted data of a provider.
    pub async fn provide(&self, request: &StartRequest) -> Result<ChangeStream> {
        self.play(Hook::Provide, With::Request(request.clone()))
            .await?;
        let changes = self.script.change_quietly(|lines| {
            let own = lines.provided.get(&Some(request.port.clone()));
            own.or_else(|| lines.provided.get(&None)).cloned()
        });
        let request = request.clone();
        let wanted = move |change: &Change| match change.item() {
            Some(Item::Node(node)) => node.labels().any(|label| request.wants(label)),
            Some(Item::Relation(relation)) => request.wants(relation.label()),
            Some(Item::Row(_)) | None => true,
        };
        let changes = changes.unwrap_or_default().into_iter().filter(wanted);
        Ok(self.data(ChangeStream::of(changes.collect::<Changes>())))
    }

    /// The changes, and then the outcome of [`Hook::DataEnd`].
    fn data(&self, changes: ChangeStream) -> ChangeStream {
        let object = self.clone();
        let end = once(async move { object.play(Hook::DataEnd, With::Nothing).await });
        let failed = end.filter_map(|ended| ready(ended.err().map(Err)));
        ChangeStream::from(changes.chain(failed))
    }
}
