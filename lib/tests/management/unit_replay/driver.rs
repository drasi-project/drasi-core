// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The driver: a real DrasiLib that follows a run.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    sync::Arc,
    time::Duration,
};

use anyhow::{bail, ensure, Context as _};
use drasi_contracts::{
    configuration_change::ChangeMode,
    contract::{Data, Error, Loss},
};
use drasi_lib::{
    definition::{ComponentEntry, ExportOptions, GraphDefinition, GraphDefinitionExt as _},
    graph::{FailurePhase, LifecycleState},
    management::{ApplyOutcome, ChangeRequest, ChangeStop},
    status::{ChangeEnd, ChangeStatus, InstanceStatus, Persistence, Problem, PutBackReason},
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Call, Hook, Outcome, Script, Scripts, With};
use futures::StreamExt as _;
use serde_json::{json, Value};

use super::{
    between::Between,
    picture::{sorted, Picture},
    runs::{Given, Objects, Stretch, NAMES},
};
use crate::support::{
    definition::host_resources,
    query::Plugins,
    scripted_instance::{builder, yaml},
};

/// The time limit of an all-or-nothing change that ends in another way.
const HOUR: Duration = Duration::from_secs(3600);
/// The time limit of a change that ends with it. A call that waits at a gate has a longer one.
const LIMIT: Duration = Duration::from_secs(4);

/// The part of `email`, the secret store `vault`: whether the definition declares it, or none
/// when `email` is built without a part.
type Vault = Option<bool>;

/// The whole definition with these settings, 0 for a component that it does not have. The graph
/// tries nothing again by itself, because the model does not.
fn definition(
    given: &Given,
    settings: &[u64],
    has_fault: bool,
    vault: Vault,
) -> anyhow::Result<GraphDefinition> {
    let starts = [0, 1].map(|c| match given.auto_start.contains(&c) {
        true => "",
        false => ", autoStart: false",
    });
    let mut text = "version: 1\ninstance: { retryLimit: 0 }\n".to_owned();
    if vault == Some(true) {
        text += "secretStores: { vault: { kind: drasi.secret-store/application } }\n";
    }
    let source = format!(
        "sources:\n  orders: {{ kind: test.source/scripted{}",
        starts[0]
    );
    let reaction = "  email: { kind: test.reaction/scripted, bootstrap: none";
    let reaction = format!("{reaction}{}", starts[1]);
    if settings[0] != 0 {
        text += &format!("{source}, config: {{ keptSetting: {} }} }}\n", settings[0]);
    }
    if settings[1] != 0 || has_fault {
        text += "reactions:\n";
    }
    if settings[1] != 0 {
        let password = match vault {
            Some(_) => ", password: '${secret:vault/key}'",
            None => "",
        };
        let setting = settings[1];
        text += &format!("{reaction}, config: {{ keptSetting: {setting}{password} }} }}\n");
    }
    if has_fault {
        // A reaction has no IN port of this name.
        let input = "{ from: orders, toPort: nowhere }";
        text += &format!("  audit: {{ kind: test.reaction/scripted, inputs: [{input}] }}\n");
    }
    yaml(&text)
}

/// The setting of an entry, which stands for the settings of the model.
pub(super) fn setting_of(entry: &ComponentEntry) -> Value {
    let setting = entry.config.as_ref().and_then(|it| it.get("keptSetting"));
    setting.cloned().unwrap_or(Value::Null)
}

/// An error that can pass, so that a start of the instance tries a failed creation again.
pub(super) fn failure() -> Error {
    Error::retryable("the run says so")
}

/// Waits for `work`, and says for what when it does not end.
pub(super) async fn within<T>(what: &str, work: impl Future<Output = T>) -> anyhow::Result<T> {
    let waited = tokio::time::timeout(Duration::from_secs(20), work).await;
    waited.with_context(|| format!("waited 20 s for {what}"))
}

/// A request that was accepted.
pub(super) struct Sent {
    pub(super) id: String,
    pub(super) definition: GraphDefinition,
    pub(super) is_whole: bool,
    pub(super) answer: ApplyOutcome,
    limit: Duration,
}

/// A real DrasiLib that follows a run.
pub(super) struct Driver<'a> {
    pub(super) given: &'a Given,
    /// How each change of the run stops components.
    way: ChangeStop,
    pub(super) scripts: Scripts,
    pub(super) core: DrasiLib,
    /// By the number of the request in the model.
    pub(super) sent: BTreeMap<u64, Sent>,
    /// How many request IDs an answer Unchanged has used up.
    pub(super) used_up: usize,
    vault: Vault,
    /// The revisions that moved the part. The model does not count them.
    moves: Vec<u64>,
    /// The change whose end no stretch has had.
    pub(super) open: Option<u64>,
}

impl<'a> Driver<'a> {
    pub(super) async fn build(
        given: &'a Given,
        way: ChangeStop,
        first: &Stretch<'_>,
    ) -> anyhow::Result<(Self, Picture)> {
        let scripts = Scripts::new();
        let arms = arm(&scripts, first);
        let vault = (!given.uses.is_empty()).then_some(first.after().part);
        let text = definition(given, &given.first, false, vault)?.to_yaml();
        let secrets = host_resources().with_secret("vault", "key", "the key");
        let program = builder(&scripts, &text).with_plugins(&Plugins::new(Arc::new(secrets)));
        let core = within("the build", program.build()).await??;
        let driver = Self {
            given,
            way,
            scripts,
            core,
            sent: BTreeMap::new(),
            used_up: 0,
            vault,
            moves: Vec::new(),
            open: None,
        };
        let picture = driver.picture(first, 0, &arms).await?;
        Ok((driver, picture))
    }

    /// Makes the steps of the stretch, and reads what a host can read after them.
    pub(super) async fn follow(&mut self, stretch: &Stretch<'_>) -> anyhow::Result<Picture> {
        let first = stretch.first();
        if first.action == "newInstance" {
            // The process ends: nothing is told to the old instance. The new one has scripts of
            // its own, so no call of the old one is taken for one of the new one.
            let (new, mut picture) = Self::build(self.given, self.way, stretch).await?;
            *self = new;
            picture.insert("the answer", json!("Done"));
            return Ok(picture);
        }
        let mark = self.scripts.mark();
        let arms = arm(&self.scripts, stretch);
        let between = Between::of(self, stretch);
        let mut answers = Picture::new();
        let answer = match first.action.as_str() {
            "apply" => Some(self.apply(stretch).await?),
            "partLeaves" | "partArrives" => Some(self.moves_the_part(stretch).await?),
            _ => None,
        };
        let steps = Box::pin(between.take(self, stretch));
        let answer = match answer {
            Some(answer) => {
                steps.await?;
                answer
            }
            // The call can wait for what is held.
            None => {
                let call = Box::pin(self.call(stretch, &mut answers));
                let (answer, taken) = tokio::join!(call, steps);
                taken?;
                answer?
            }
        };
        if ["partLeaves", "partArrives"].contains(&&first.action[..]) {
            self.has_moved_the_part().await?;
        }
        answers.insert("the answer", json!(answer));
        if let Some(end) = self.end_of_the_change(stretch).await? {
            answers.insert("the end of the change", end);
        }
        answers.append(&mut self.picture(stretch, mark, &arms).await?);
        Ok(answers)
    }

    /// Makes the first step of the stretch, when it changes no definition.
    async fn call(&self, stretch: &Stretch<'_>, answers: &mut Picture) -> anyhow::Result<String> {
        let first = stretch.first();
        Ok(match first.action.as_str() {
            "withdraw" => {
                let open = self.open.context("no change is open")?;
                within("the withdrawal", self.core.withdraw(open)).await??;
                "PutBack".to_owned()
            }
            "timeLimit" => {
                self.the_limit_passes().await;
                "PutBack".to_owned()
            }
            "requestStart" | "requestStop" | "requestRetry" | "requestRemoveAgain" => {
                self.request(stretch).await?
            }
            "start" => {
                let mut failed = match within("the start", self.core.start()).await? {
                    Ok(()) => Vec::new(),
                    Err(DrasiError::PartialStart { failed, .. }) => failed,
                    // The model says nothing of a start that a stop or a shutdown interrupts.
                    Err(_) if stretch.is_interrupted() => Vec::new(),
                    Err(other) => return Err(other).context("the start"),
                };
                if !stretch.is_interrupted() {
                    // A `run` that failed before the answer can be in it, or not.
                    let meanwhile = stretch.failed_meanwhile();
                    failed.retain(|name| !meanwhile.iter().any(|c| NAMES[*c] == name));
                    answers.insert("did not start", json!(sorted(failed)));
                }
                "Done".to_owned()
            }
            "stop" => {
                within("the stop", self.core.stop()).await??;
                "Done".to_owned()
            }
            "shutdown" => {
                within("the shutdown", self.core.shutdown()).await?.result?;
                "Done".to_owned()
            }
            "fails" => {
                self.fails(NAMES[stretch.component()?]).await?;
                "Done".to_owned()
            }
            other => bail!("no call makes the step `{other}` of a state at rest"),
        })
    }

    /// The request says how it stops components, when that is not the default.
    fn stops<'r, T>(&self, request: ChangeRequest<'r, T>) -> ChangeRequest<'r, T> {
        match self.way {
            ChangeStop::DrainThenStop => request,
            ChangeStop::StopAtOnce => request.stop_at_once(),
        }
    }

    async fn apply(&mut self, stretch: &Stretch<'_>) -> anyhow::Result<String> {
        let picks = &stretch.first().picks;
        let number = picks.request.context("no request")?;
        let is_whole = picks.mode.as_deref() == Some("AllOrNothing");
        let loss = match picks.boundary.as_deref() {
            Some("InPlace") => Loss::None,
            Some("Recreate") => Loss::Object,
            other => bail!("no such boundary: {other:?}"),
        };
        if let Some(earlier) = self.sent.get(&number) {
            let request = self.stops(self.core.apply(earlier.definition.clone()));
            let request = request.request_id(&earlier.id);
            let request = match earlier.is_whole {
                true => request.all_or_nothing(earlier.limit),
                false => request.best_effort(),
            };
            let again = within("the same request", async { request.await }).await?;
            return Ok(match again {
                Ok(again) if again.receipt == earlier.answer.receipt => "Repeated".to_owned(),
                other => format!("another answer to the same request: {other:?}"),
            });
        }
        for name in NAMES {
            self.scripts.script(name).loses(Ok(loss));
        }
        let limit = if stretch.passes_the_limit {
            LIMIT
        } else {
            HOUR
        };
        let id = format!("request-{number}-{}", self.used_up);
        let has_fault = picks.fault == Some(true);
        let definition = definition(self.given, &picks.target, has_fault, self.vault)?;
        let request = self.stops(self.core.apply(definition.clone()));
        let request = request.request_id(&id);
        let request = match is_whole {
            true => request.all_or_nothing(limit),
            false => request.best_effort(),
        };
        let request = match picks.conflict {
            Some(true) => request.expected_revision(stretch.before.revision - 1),
            _ => request,
        };
        let answer = match within("the request", async { request.await }).await? {
            Ok(answer) => answer,
            Err(refusal) => return Ok(refused(&refusal)),
        };
        if answer.unchanged() {
            self.used_up += 1;
            return Ok("Unchanged".to_owned());
        }
        self.open = Some(answer.revision);
        let sent = Sent {
            id,
            definition,
            is_whole,
            answer,
            limit,
        };
        self.sent.insert(number, sent);
        Ok("Accepted".to_owned())
    }

    /// The end of the change that this stretch ends, if it ends one.
    async fn end_of_the_change(&mut self, stretch: &Stretch<'_>) -> anyhow::Result<Option<Value>> {
        if !stretch.ends_a_change() {
            return Ok(None);
        }
        let revision = self.open.take().context("no change is open")?;
        let ended = within("the end of the change", self.core.settled(revision)).await??;
        Ok(Some(match ended.ended {
            ChangeEnd::Applied => json!(["Applied", self.of_the_model(revision)]),
            ChangeEnd::PutBack { revision, reason } => {
                let reason = match reason {
                    PutBackReason::Failed { component, .. } => component,
                    PutBackReason::TimeLimit => "timeLimit".to_owned(),
                    PutBackReason::Withdrawn => "withdraw".to_owned(),
                    PutBackReason::NewInstance => "newInstance".to_owned(),
                    PutBackReason::StoreFailed { .. } => bail!("the model has no store"),
                };
                json!(["PutBack", self.of_the_model(revision), reason])
            }
            other => bail!("the change ended as {other:?}"),
        }))
    }

    /// The number that the model has for a revision of DrasiLib.
    pub(super) fn of_the_model(&self, revision: u64) -> u64 {
        let moves = self.moves.iter().filter(|it| **it <= revision);
        revision - moves.count() as u64
    }

    pub(super) async fn the_limit_passes(&self) {
        // The clock stands still for this moment only: a paused clock runs ahead to the limit of
        // a wait when DrasiLib is at work outside of the runtime.
        tokio::time::pause();
        tokio::time::advance(LIMIT).await;
        tokio::time::resume();
    }

    /// The part comes or goes, by a definition that changes nothing else.
    async fn moves_the_part(&mut self, stretch: &Stretch<'_>) -> anyhow::Result<String> {
        self.vault = Some(stretch.after().part);
        let definition = definition(self.given, &stretch.before.config, false, self.vault)?;
        let request = self.stops(self.core.apply(definition));
        let moved = within("the part", async { request.await }).await??;
        ensure!(!moved.unchanged(), "the definition moves no part");
        self.moves.push(moved.revision);
        Ok("Done".to_owned())
    }

    /// The definition that moved the part is applied.
    async fn has_moved_the_part(&self) -> anyhow::Result<()> {
        let revision = *self.moves.last().context("the part has not moved")?;
        let ended = within("the move", self.core.settled(revision)).await??;
        ensure!(ended.ended == ChangeEnd::Applied, "it ended as {ended:?}");
        Ok(())
    }

    /// An operation on one component. It answers with the failure of a call that it made, and
    /// the model says that in the state of the component.
    pub(super) async fn request(&self, stretch: &Stretch<'_>) -> anyhow::Result<String> {
        let c = stretch.component()?;
        let name = NAMES[c];
        let answer = match stretch.first().action.as_str() {
            "requestStart" => within("the start of one", self.core.start_component(name))
                .await?
                .map(drop),
            "requestStop" => within("the stop of one", self.core.stop_component(name)).await?,
            _ => within("the retry", self.core.retry_component(name)).await?,
        };
        let has_failure = stretch.failures().iter().any(|(of, ..)| *of == c);
        Ok(match answer {
            Ok(()) => "Done".to_owned(),
            Err(refusal @ DrasiError::RequestRefused { .. }) => refused(&refusal),
            // The model says nothing of a request that a stop or a shutdown interrupts.
            Err(_) if has_failure || stretch.is_interrupted() => "Done".to_owned(),
            Err(other) => format!("{other:?}"),
        })
    }

    /// The `run` of the component fails. `settled` does not wait for a `run`, so this waits until
    /// the component is Failed.
    pub(super) async fn fails(&self, name: &str) -> anyhow::Result<()> {
        let script = self.scripts.script(name);
        script.wait_run().await.map_err(anyhow::Error::msg)?;
        script.fail_next(Hook::Run, failure());
        let mut told = std::pin::pin!(self.core.watch());
        within(&format!("{name} to be Failed"), async {
            while self.core.component(name).await?.state != LifecycleState::Failed {
                told.next().await.context("the instance ended")?;
            }
            anyhow::Ok(())
        })
        .await?
    }

    /// Waits until DrasiLib is at rest, and reads what a host can read. `mark` is where the calls
    /// of this stretch begin.
    pub(super) async fn picture(
        &self,
        stretch: &Stretch<'_>,
        mark: usize,
        arms: &[Arm],
    ) -> anyhow::Result<Picture> {
        let core = &self.core;
        let status = core.status().await;
        let is_shut_down = matches!(status, Err(DrasiError::ShutDown));
        let rest = match is_shut_down {
            true => String::new(),
            false => self.comes_to_rest(stretch).await?,
        };
        let mut picture = Picture::from([
            ("life", json!("ShutDown")),
            (
                "the settings of the objects",
                json!(objects_after(&self.scripts.calls())),
            ),
            ("told to erase their data", self.erased(stretch, mark)),
            ("failures that no call had", untaken(arms)),
        ]);
        if !rest.is_empty() {
            picture.insert("instead of a state at rest", json!(rest));
        }
        if stretch.asks_for_nothing() {
            let calls = self.scripts.calls_since(mark).into_iter();
            let calls = calls.map(|call| format!("{:?} of {}", call.hook, call.component));
            picture.insert("the calls of the request", calls.collect());
        }
        if is_shut_down {
            return Ok(picture);
        }

        let status = core.status().await?;
        let (mut entries, mut states, mut failures) =
            (Picture::new(), Picture::new(), Picture::new());
        let mut ids = BTreeMap::new();
        for name in NAMES {
            match core.component_entry(name) {
                Ok((_, entry)) => drop(entries.insert(name, setting_of(&entry))),
                Err(DrasiError::NotFound { .. }) => {}
                Err(other) => return Err(other).context("the entry"),
            }
            let info = match core.component(name).await {
                Ok(info) => info,
                Err(DrasiError::NotFound { .. }) => continue,
                Err(other) => return Err(other).context("the component"),
            };
            states.insert(name, json!(info.state.name()));
            let failure = info.failure.map(|failure| failure.phase);
            let failure = match failure {
                None => String::new(),
                // `Update` of the model: a built object did not take its settings.
                Some(FailurePhase::Creation) if info.state != LifecycleState::CreationFailed => {
                    "Update".to_owned()
                }
                Some(phase) => format!("{phase:?}"),
            };
            failures.insert(name, json!(failure));
            ids.insert(info.id, name);
        }
        let export = core.export_definition(ExportOptions::default()).await?;
        let export = export.sources.iter().chain(&export.reactions);
        let export: BTreeMap<_, _> = export.map(|(name, it)| (name, setting_of(it))).collect();
        let journal = core.configuration_changes(0).await?;
        let journal = journal
            .iter()
            .filter(|it| !self.moves.contains(&it.revision));
        let journal = journal.map(|it| {
            let mode = match it.mode {
                ChangeMode::BestEffort => "BestEffort",
                ChangeMode::AllOrNothing => "AllOrNothing",
            };
            let sent = self.sent.iter().find(|(_, sent)| sent.id == it.request_id);
            let request = sent.map_or(0, |(number, _)| *number);
            let [revision, reverses] =
                [it.revision, it.reverses.unwrap_or(0)].map(|it| self.of_the_model(it));
            json!([revision, request, mode, reverses])
        });
        let updates = core.configuration()?.pending_updates;
        let updates = updates.iter().map(|it| match ids.get(&it.component_id) {
            Some(name) => (*name).to_owned(),
            None => it.component_id.to_string(),
        });
        // One from before an open change that names the component: the model does not keep it.
        let after = stretch.after();
        let is_changing = |name: &str| {
            let c = NAMES.iter().position(|it| *it == name);
            c.is_some_and(|c| after.is_changing(c))
        };
        let updates = updates.filter(|name| !is_changing(name));
        let problems = status.needs_fixing.iter();
        let problems = problems.map(|it| (it.component.clone(), problem(&it.problem)));
        picture.extend([
            (
                "life",
                json!(if status.running {
                    "IsRunning"
                } else {
                    "NotRunning"
                }),
            ),
            ("the entries", json!(entries)),
            ("the export", json!(export)),
            (
                "the revision",
                json!(self.of_the_model(status.accepted_revision)),
            ),
            (
                "the applied revision",
                json!(status.applied_revision.map(|it| self.of_the_model(it))),
            ),
            ("the journal", journal.collect()),
            ("the states", json!(states)),
            ("the failures", json!(failures)),
            (
                "the updates that are not complete",
                json!(sorted(updates.collect())),
            ),
            ("what needs fixing", json!(sorted(problems.collect()))),
            (
                "the change status",
                json!(match status.change {
                    ChangeStatus::Settled => "Settled",
                    ChangeStatus::Changing => "Changing",
                }),
            ),
            (
                "where the configuration is",
                json!(match status.persistence {
                    Persistence::Memory => "Memory",
                    _ => "Kept",
                }),
            ),
        ]);
        Ok(picture)
    }

    /// Waits until the graph has no step of its own to take. While a change is open the graph
    /// does not settle: then this waits for what the change prepares, and for the part that it
    /// waits for. It returns what DrasiLib says instead of an end of the last change.
    async fn comes_to_rest(&self, stretch: &Stretch<'_>) -> anyhow::Result<String> {
        if stretch.after().change.phase.is_empty() {
            let revision = self.core.configuration()?.revision;
            let settled = within("the graph to settle", self.core.settled(revision)).await?;
            return Ok(settled.map_or_else(|error| error.to_string(), |_| String::new()));
        }
        let objects = stretch.objects();
        let waits = async {
            // An object of a component that has none in the model is not what the change prepares,
            // and the comparison says so.
            let prepared = |calls: &[Call]| {
                let now = objects_after(calls);
                now == objects || now.keys().any(|name| !objects.contains_key(name))
            };
            let prepared = self.scripts.wait_for("the objects of the change", prepared);
            prepared.await.map_err(anyhow::Error::msg)?;
            self.shows("the absent part", |status| {
                let mut causes = status.needs_fixing.iter();
                causes.any(|cause| problem(&cause.problem) == "part absent")
            })
            .await
        };
        let open = self.open.context("no change is open")?;
        tokio::select! {
            waited = waits => waited?,
            // It has ended, and the comparison says so.
            ended = self.core.settled(open) => drop(ended?),
        }
        Ok(String::new())
    }

    /// Waits until the status of the instance is like this.
    pub(super) async fn shows(
        &self,
        what: &str,
        is_like: impl Fn(&InstanceStatus) -> bool,
    ) -> anyhow::Result<()> {
        let mut told = std::pin::pin!(self.core.watch());
        within(what, async {
            while !is_like(&told.next().await.context("the instance ended")?) {}
            anyhow::Ok(())
        })
        .await?
    }

    /// The components that a `dispose` of this stretch told to erase their data, without those
    /// for which the model does not say it ([`Stretch::removed`]).
    pub(super) fn erased(&self, stretch: &Stretch<'_>, mark: usize) -> Value {
        let [_, others] = stretch.removed();
        let calls = self.scripts.calls_since(mark).into_iter();
        let erased = calls.filter(|call| call.with == With::Dispose(Data::Erase));
        let erased = erased.filter(|call| !others.contains(&call.component[..]));
        json!(erased.map(|call| call.component).collect::<BTreeSet<_>>())
    }
}

/// The settings of each object that is not disposed, by the name of its component, in order.
fn objects_after(calls: &[Call]) -> Objects {
    let mut objects = BTreeMap::new();
    for call in calls.iter().filter(|call| call.succeeded) {
        match &call.with {
            With::Build { settings, .. } | With::Settings(settings) => {
                let setting = settings.kept_setting.as_ref().and_then(Value::as_u64);
                objects.insert(call.object, (call.component.clone(), setting.unwrap_or(0)));
            }
            With::Dispose(_) => drop(objects.remove(&call.object)),
            _ => {}
        }
    }
    let mut by_name = Objects::new();
    for (name, setting) in objects.into_values() {
        by_name.entry(name).or_default().push(setting);
    }
    for settings in by_name.values_mut() {
        settings.sort_unstable();
    }
    by_name
}

/// A call that is to fail: its script, its hook, and its number among all calls of the hook.
pub(super) type Arm = (Script, Hook, usize);

/// Tells the scripts which calls fail in the stretch.
pub(super) fn arm(scripts: &Scripts, stretch: &Stretch<'_>) -> Vec<Arm> {
    let failures = stretch.failures().into_iter();
    failures
        .map(|(c, hook, n)| {
            let script = scripts.script(NAMES[c]);
            script.nth(hook, n, Outcome::Fail(failure()));
            let number = script.count(hook) + usize::try_from(n).expect("a small number");
            (script, hook, number)
        })
        .collect()
}

/// The failures that no call had. They are taken back, so that no later call has them.
pub(super) fn untaken(arms: &[Arm]) -> Value {
    let left = arms.iter().filter(|(script, hook, number)| {
        let is_left = script.count(*hook) < *number;
        if is_left {
            script.clear(*hook);
        }
        is_left
    });
    left.map(|(script, hook, _)| json!(format!("{hook:?} of {}", script.component())))
        .collect()
}

/// The outcome of the model for a refusal.
pub(super) fn refused(refusal: &DrasiError) -> String {
    match refusal {
        DrasiError::Refused(_) => "RefusedFault".to_owned(),
        DrasiError::RevisionConflict { .. } => "RefusedRevision".to_owned(),
        DrasiError::ChangeInProgress { .. } => "RefusedInProgress".to_owned(),
        DrasiError::RequestRefused { .. } => "RefusedRequest".to_owned(),
        other => format!("{other:?}"),
    }
}

/// The problem of the model.
pub(super) fn problem(problem: &Problem) -> String {
    match problem {
        Problem::CreationFailed { .. } => "creation failed".to_owned(),
        Problem::Failed { .. } => "failed".to_owned(),
        Problem::UpdateRefused { .. } => "update failed".to_owned(),
        Problem::CleanUpFailed { .. } => "clean-up failed".to_owned(),
        Problem::UpdateNotBuilt { .. } => "new object cannot be built".to_owned(),
        Problem::ResourceMissing { .. } => "part absent".to_owned(),
        // A change that is open waits as a component does.
        Problem::UpdateWaits { on } => self::problem(on),
        other => format!("{other:?}"),
    }
}
