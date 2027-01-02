// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Carries out the lines of a script through the public API of DrasiLib, as a host does, and
//! remembers what the host asked for. `checks.rs` compares that with what the graph says.

mod all_or_nothing;
mod process;
mod snapshots;

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    future::Future,
    time::{Duration, Instant},
};

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::{ApplyOutcome, ChangeStop, Request},
    status::{
        Cause, ComponentFilter, ComponentInfo, ComponentMetrics, Fix, Flow, Problem, Started,
    },
    DrasiError,
};
use drasi_scripted_components::Scripts;
use drasi_test_graph::{
    prelude::{Change, ComponentId, Error, Node, PushError, SourceTime},
    Call, Gate, Hook, Keep, Outcome, Script, TestGraph, BEGINNING,
};

use crate::{
    checks::Reached,
    graphs::{Graph, Models, Role, Settings, DISK},
    objects::{begins_again, is_left_at_a_dispose, object_of},
    other_kind::with_the_other_kinds,
    script::{Edit, Fails, How, Line, Write, ROWS},
};

pub use all_or_nothing::{Asked, End, OpenChange};
use process::Unanswered;
pub use process::{Ended, Processes, Waits};
pub use snapshots::{Return, Snapshots};

/// For an answer that the graph owes at once.
const LIMIT: Duration = Duration::from_secs(10);
/// A slower answer is no finding, and the output tells it.
const SLOW: Duration = Duration::from_secs(2);

/// A rule that does not hold, and what was read.
#[derive(Debug)]
pub struct Finding {
    pub rule: &'static str,
    pub read: String,
}

impl Finding {
    /// The name of the fault that the graph has already, when the script ends here because of it.
    pub fn known(&self) -> Option<&'static str> {
        self.rule.strip_prefix("finding ")
    }
}

pub type Checked<T = ()> = Result<T, Finding>;

pub fn finding<T>(rule: &'static str, read: impl Into<String>) -> Checked<T> {
    let read = read.into();
    Err(Finding { rule, read })
}

/// A read that every host can make at any time.
pub fn read<T>(answer: Result<T, impl Display>) -> Checked<T> {
    answer.or_else(|error| finding("a read is always answered", error.to_string()))
}

/// A failure that a line asked for: the call `number` of the hook.
pub struct Arm {
    pub component: usize,
    pub hook: Hook,
    pub number: usize,
    pub how: Fails,
}

impl Arm {
    /// The place of the call that failed, among all calls.
    pub fn fired(&self, graph: &Graph, calls: &[Call]) -> Option<usize> {
        let name = graph.name_of(self.component);
        let mine = |(_, call): &(usize, &Call)| call.component == name && call.hook == self.hook;
        let mut calls = calls.iter().enumerate().filter(mine);
        calls.nth(self.number - 1).map(|(at, _)| at)
    }
}

/// The rows of the system behind a source. They outlive every object of the source, so a new
/// object can give them again.
#[derive(Default)]
struct Outside {
    /// The end of its log.
    position: u64,
    /// The value and the time of each row.
    rows: BTreeMap<String, (u64, SourceTime)>,
    /// What the log has and the source has not told: it stopped in the same moment.
    not_told: Vec<(u64, Change)>,
}

/// What the lines since the last rest did.
#[derive(Default)]
pub struct Since {
    /// The number of calls at the last rest.
    pub mark: usize,
    /// The components that the user named in a request or in a change.
    pub asked: BTreeSet<usize>,
    /// Those of a request.
    pub requested: BTreeSet<usize>,
    /// Those that can be on their way to another state without another request.
    pub moving: BTreeSet<usize>,
    /// The readers of a component that was added or removed.
    pub near: BTreeSet<usize>,
    /// The edits of the accepted changes.
    pub edits: Vec<(usize, Edit)>,
    /// Those of a change that found the graph at rest.
    pub planned: Vec<(usize, Edit)>,
    /// The components that got back, with an edit, the settings that their object has.
    pub brought_back: Vec<usize>,
    /// The components that an all-or-nothing change adds or removes, whatever became of it.
    pub unsure: BTreeSet<usize>,
    /// The all-or-nothing changes that ended, and how.
    pub ended: Vec<(u64, End)>,
    /// Those of them that were put back.
    pub put_back: Vec<OpenChange>,
    /// How many changes the graph took from each source.
    pub pushed: BTreeMap<usize, u64>,
    /// The accepted changes of the graph.
    pub changes: Vec<Accepted>,
    /// The components whose switch the user set.
    pub switched: BTreeSet<usize>,
    /// The number of calls when the present process began, until its first rest.
    pub begins_at: Option<usize>,
}

/// An accepted change, and what was there when it was sent.
pub struct Accepted {
    pub edits: Vec<(usize, Edit)>,
    pub stop: ChangeStop,
    /// The number of calls.
    pub mark: usize,
    /// How many records each component had sent.
    pub sent: Vec<Option<u64>>,
}

pub struct Run<'a> {
    pub graph: &'a Graph,
    pub test: TestGraph,
    scripts: Scripts,
    outside: BTreeMap<usize, Outside>,
    /// Each change has a value of its own.
    next_value: u64,
    /// The values of the pushes that the graph refused.
    pub refused: BTreeSet<u64>,
    /// The components that are in the graph, with the settings of each.
    pub there: Vec<bool>,
    pub settings: Vec<Settings>,
    pub snapshots: Snapshots,
    /// What the present line says beside its entries.
    pub how: How,
    /// The all-or-nothing change whose end the run has not seen yet.
    pub open: Option<OpenChange>,
    /// The revision of the last one.
    last_whole: Option<u64>,
    pub lens: Lens,
    /// Whether the user wants the component to run. None when an answer left it open.
    pub to_run: Vec<Option<bool>>,
    pub flow: Vec<Flow>,
    gate: Option<Gate>,
    /// The state at the last request, when the graph was at rest.
    state_before: Option<LifecycleState>,
    pub arms: Vec<Arm>,
    /// The calls that panicked before the last rest.
    pub panics: BTreeSet<usize>,
    /// The number of calls at each command that can cut a step, and its component.
    pub commands: Vec<(usize, usize)>,
    pub since: Since,
    /// The number of calls at each rest.
    pub rests: Vec<usize>,
    /// The graph as the last rest left it.
    pub before: Option<Seen>,
    /// The components that were too slow and that nobody has started since.
    pub slow: BTreeSet<usize>,
    /// The components that could not get the object for a setting with which they begin again.
    /// The next object has it too.
    pub owe_a_setting: BTreeSet<usize>,
    /// The components that were too slow and have another object since, which has not run, with
    /// the number of calls then. The next start ends in that error (UF5, G9).
    pub owe_an_error: BTreeMap<usize, usize>,
    /// What the last accepted change said would wait, and the number of calls then.
    pub will_wait: Option<(Vec<Cause>, usize)>,
    /// The same of the change before it, which counts again after a put-back.
    would_wait: Option<(Vec<Cause>, usize)>,
    /// Nothing happened since the last rest.
    pub is_at_rest: bool,
    /// How many lines have begun, with the end of the script as one.
    lines: usize,
    pub processes: Processes,
    pub waits: Waits,
    pub reached: Reached,
    /// The longest wait for a rest.
    pub longest: Duration,
}

/// What a test of the checks makes wrong in what the run sees. A real rest then looks at it.
#[derive(Clone, Copy, Default)]
pub struct Lens {
    pub calls: Option<fn(&mut Vec<Call>)>,
    pub seen: Option<fn(&mut Seen)>,
}

/// What a host sees of the graph at one moment.
#[derive(Clone)]
pub struct Seen {
    pub calls: Vec<Call>,
    /// By the place in the table. None when the graph does not have the component.
    pub infos: Vec<Option<ComponentInfo>>,
    pub metrics: Vec<Option<ComponentMetrics>>,
    pub causes: Vec<Cause>,
}

impl Seen {
    pub fn state(&self, component: usize) -> Option<LifecycleState> {
        self.infos[component].as_ref().map(|info| info.state)
    }

    /// The place of the reader at this sender.
    pub fn place(&self, graph: &Graph, reader: usize, sender: usize) -> Option<u64> {
        let inputs = self.metrics[reader].iter().flat_map(|it| &it.inputs);
        let mut inputs = inputs.filter(|input| input.from == graph.name_of(sender));
        inputs.find_map(|input| input.position)
    }

    /// Data flows through it (G1).
    pub fn processes(&self, component: usize) -> bool {
        let info = self.infos[component].as_ref();
        info.is_some_and(is_on)
    }

    /// The clean-up of this component failed for good, and waits for a request (P8, P13).
    pub fn is_kept(&self, name: &str) -> bool {
        self.causes.iter().any(|cause| {
            matches!(cause.problem, Problem::CleanUpFailed { .. })
                && is_left_of(&cause.component, name)
        })
    }

    pub fn sent(&self, component: usize) -> Option<u64> {
        let metrics = self.metrics[component].as_ref()?;
        metrics.outputs.first().map(|port| port.sent)
    }
}

/// Whether the graph says something of a component that had this name. When a new process erases
/// what a component has left, that has its ID behind its name (P10).
pub fn is_left_of(left: &str, name: &str) -> bool {
    let id = left.strip_prefix(name);
    let id = id.and_then(|rest| rest.strip_prefix('-'));
    left == name || id.is_some_and(|id| id.len() == 36)
}

fn is_on(info: &ComponentInfo) -> bool {
    info.state == LifecycleState::Running && info.flow == Flow::On
}

impl<'a> Run<'a> {
    /// Builds the graph and starts it, each source with its marker row.
    pub async fn begin(graph: &'a Graph) -> Checked<Run<'a>> {
        let settings = vec![Settings::default(); graph.components.len()];
        let entries = graph.all().map(|it| (it, graph.entry(it, settings[it])));
        let setup = TestGraph::from_yaml(graph.whole_yaml(entries)).not_started();
        let mut setup = with_the_other_kinds(setup);
        if graph.models == Models::Queries {
            setup = setup.with_component::<ContinuousQuery>();
        }
        let test = read(setup.await)?;
        let scripts = Scripts::of(test.core().id());
        let disk = graph.is_logged.then(|| test.script(DISK));
        let mut run = Self {
            graph,
            test,
            scripts,
            outside: BTreeMap::new(),
            next_value: 1,
            refused: BTreeSet::new(),
            there: vec![true; settings.len()],
            to_run: vec![Some(true); settings.len()],
            flow: vec![Flow::On; settings.len()],
            settings,
            snapshots: Snapshots::default(),
            how: How::default(),
            open: None,
            last_whole: None,
            lens: Lens::default(),
            gate: None,
            state_before: None,
            arms: Vec::new(),
            panics: BTreeSet::new(),
            commands: Vec::new(),
            since: Since::default(),
            rests: Vec::new(),
            before: None,
            slow: BTreeSet::new(),
            owe_a_setting: BTreeSet::new(),
            owe_an_error: BTreeMap::new(),
            will_wait: None,
            would_wait: None,
            is_at_rest: false,
            lines: 0,
            processes: Processes::default(),
            waits: Waits {
                slow: Vec::new(),
                disk,
            },
            reached: Reached::default(),
            longest: Duration::ZERO,
        };
        for source in graph.of_role(Role::Source) {
            let marker = run.new_row(&run.id_of(source, 0));
            let mut outside = Outside::default();
            outside.rows.insert(marker.0, (marker.1, marker.2));
            run.outside.insert(source, outside);
            run.shows(source);
        }
        for model in graph.of_role(Role::Model) {
            run.script(model).keep(Keep::Last);
        }
        run.snapshots.ids = run.ids_of_the_entries()?;
        run.remembers_the_configuration().await?;
        let started = run.test.start().await;
        started.or_else(|error| finding("P13", format!("the first start: {error}")))?;
        run.rest().await?;
        Ok(run)
    }

    pub fn script(&self, component: usize) -> Script {
        self.test.script(self.graph.name_of(component))
    }

    /// The rows that the system behind the source has now.
    pub fn rows(&self, source: usize) -> impl Iterator<Item = (String, u64)> + '_ {
        let rows = self.outside[&source].rows.iter();
        rows.map(|(id, (value, _))| (id.clone(), *value))
    }

    pub fn calls(&self) -> Vec<Call> {
        let mut calls = self.scripts.calls();
        self.processes.without_the_gone(&mut calls);
        if let Some(wrong) = self.lens.calls {
            wrong(&mut calls);
        }
        calls
    }

    pub async fn info(&self, component: usize) -> Checked<Option<ComponentInfo>> {
        let name = self.graph.name_of(component);
        match self.test.core().component(name).await {
            Err(DrasiError::NotFound { .. }) => Ok(None),
            answer => read(answer).map(Some),
        }
    }

    pub async fn look(&self) -> Checked<Seen> {
        let core = self.test.core();
        let mut infos = read(core.components(ComponentFilter::all()).await)?;
        let mut metrics = read(core.progress_metrics())?;
        let names = || self.graph.components.iter().map(|it| it.name);
        let infos = names().map(|name| {
            let place = infos.iter().position(|it| it.name == name);
            place.map(|place| infos.swap_remove(place))
        });
        let metrics = names().map(|name| {
            let place = metrics.iter().position(|it| it.name == name);
            place.map(|place| metrics.swap_remove(place))
        });
        let mut seen = Seen {
            calls: self.calls(),
            infos: infos.collect(),
            metrics: metrics.collect(),
            causes: read(core.needs_fixing().await)?,
        };
        if let Some(wrong) = self.lens.seen {
            wrong(&mut seen);
        }
        Ok(seen)
    }

    /// The finding that counts where a script ends. What holds after each line holds also where it
    /// comes to a known finding.
    pub fn counts(&mut self, finding: Finding) -> Finding {
        let other = finding.known().and_then(|_| self.after_each_line().err());
        other.unwrap_or(finding)
    }

    /// Waits for an answer that the graph owes at once.
    async fn at_once<T>(
        waits: &mut Waits,
        rule: &'static str,
        what: String,
        answer: impl Future<Output = T>,
    ) -> Checked<T> {
        let began = Instant::now();
        let answer = waits.unless_it_crashes(answer);
        let Ok(answer) = tokio::time::timeout(LIMIT, answer).await else {
            return finding(rule, format!("no answer within {LIMIT:?}: {what}"));
        };
        let took = began.elapsed();
        if took > SLOW {
            waits.slow.push(format!("{what} took {took:?}"));
        }
        answer
    }

    /// Carries out one line, and checks what holds after each line. What the line said counts for
    /// nothing when the process ended meanwhile.
    pub async fn line(&mut self, line: &Line) -> Checked {
        self.lines += 1;
        self.processes.unanswered = Unanswered::default();
        // The future of a line is large, and a test thread has a small stack.
        let done = Box::pin(self.does(line)).await;
        self.how = How::default();
        self.is_at_rest = *line == Line::Rest;
        match self.has_crashed() {
            true => Box::pin(self.next_process()).await?,
            false => done?,
        }
        self.after_each_line()
    }

    async fn does(&mut self, line: &Line) -> Checked {
        self.looks_at_the_open_change().await?;
        let (how, line) = match line {
            Line::With(how, line) => (*how, &**line),
            line => (How::default(), line),
        };
        self.how = how;
        match line {
            Line::Push {
                source,
                writes,
                apart,
            } => {
                for write in writes {
                    self.push(*source, *write).await?;
                    if *apart {
                        for _ in 0..50 {
                            tokio::task::yield_now().await;
                        }
                    }
                }
            }
            Line::Fail(component, hook, how) => self.fail(*component, *hook, *how).await?,
            Line::Hold(component) => {
                self.gate = Some(self.script(*component).hold_step());
            }
            Line::Release => self.release(),
            Line::Start(component) => self.start(*component).await?,
            Line::Stop(component) => self.stop(*component).await?,
            Line::Retry(component) => self.retry(*component).await?,
            Line::Switch(component, flow) => self.switch(*component, *flow).await?,
            Line::Change(edits) => self.change(edits).await?,
            Line::Define(edits) => self.define(edits).await?,
            Line::Save(number) => self.save(*number).await?,
            Line::Apply(number) => self.apply_snapshot(*number).await?,
            Line::WrongSetting(component) => {
                let mut entry = self.graph.entry(*component, self.settings[*component]);
                entry["config"]["nobodyKnowsThis"] = 1.into();
                self.wrong_change(*component, entry).await?;
            }
            Line::WrongPort(component) => {
                let mut entry = self.graph.entry(*component, self.settings[*component]);
                entry["inputs"][0]["toPort"] = "nobody-has-this".into();
                self.wrong_change(*component, entry).await?;
            }
            Line::Advance(ms) => read(self.test.advance(Duration::from_millis(*ms)).await)?,
            Line::Rest => self.rest().await?,
            Line::Fix => {
                self.rest().await?;
                self.fix().await?;
            }
            Line::Withdraw => self.withdraw().await?,
            Line::NextProcess => Box::pin(self.next_process()).await?,
            Line::Crash { write, is_stored } => self.arms_a_crash(*write, *is_stored),
            Line::With(..) => unreachable!("a line has its words once"),
        }
        Ok(())
    }

    pub fn release(&mut self) {
        if let Some(gate) = self.gate.take() {
            gate.release();
        }
    }

    // -----------------------------------------------------------------
    // The data.
    // -----------------------------------------------------------------

    /// `slo-3`: a row belongs to one source.
    fn id_of(&self, source: usize, row: usize) -> String {
        format!("{}-{row}", self.graph.name_of(source))
    }

    fn new_row(&mut self, id: &str) -> (String, u64, SourceTime) {
        let value = self.next_value;
        self.next_value += 1;
        let time = SourceTime::from_millis(BEGINNING.as_millis() - 1_000_000 + value);
        (id.to_owned(), value, time)
    }

    /// The present state of the source is the rows, as they are at the end of the log.
    fn shows(&self, source: usize) {
        let outside = &self.outside[&source];
        let row = |(id, (value, time)): (&String, &(u64, SourceTime))| {
            Change::insert(node(id, *value)).at(*time)
        };
        let rows: Vec<_> = outside.rows.iter().map(row).collect();
        self.script(source)
            .present_state_as_of(outside.position, rows);
    }

    /// Writes one row outside, and the source tells it. A push that the graph refuses for a
    /// source that is off or does not run (F3) is taken back outside.
    async fn push(&mut self, source: usize, write: Write) -> Checked {
        let Some(before) = self.info(source).await? else {
            return Ok(());
        };
        let accepted = is_on(&before) && self.begins_to_run(source).await?;
        if !self.has_outputs(source) {
            // No object to push through: it was not started yet, or it is disposed.
            return Ok(());
        }
        while let Some((position, change)) = self.outside[&source].not_told.first().cloned() {
            if self.tells(source, position, change).await?.is_err() {
                return Ok(());
            }
            self.outside(source).not_told.remove(0);
        }

        let row = match write {
            Write::Put(row) | Write::Delete(row) => self.id_of(source, row),
        };
        let was = self.outside[&source].rows.get(&row).copied();
        let (id, value, time) = self.new_row(&row);
        let change = match (write, was) {
            (Write::Delete(_), Some(_)) => Change::delete(&id),
            (_, Some(_)) => Change::update(node(&id, value)),
            (_, None) => Change::insert(node(&id, value)),
        }
        .at(time);
        let outside = self.outside(source);
        outside.position += 1;
        let position = outside.position;
        match change.item() {
            Some(_) => drop(outside.rows.insert(id.clone(), (value, time))),
            None => drop(outside.rows.remove(&id)),
        }
        // The rows come first: what the source gives to a new reader is never older than
        // what it has sent.
        self.shows(source);

        let answer = self.tells(source, position, change.clone()).await?;
        let after = self.info(source).await?;
        let accepts = after.as_ref().is_some_and(is_on);
        // Nothing but the lines moves this source.
        let is_quiet = !self.since.moving.contains(&source)
            && !self.arms.iter().any(|it| it.component == source);
        let source_is = || {
            let after = after.as_ref().map(|it| (it.state, it.flow));
            format!(
                "`{}` was {:?} and {:?}, and is {after:?}",
                self.graph.name_of(source),
                before.state,
                before.flow
            )
        };
        match answer {
            Ok(()) if is_quiet && !is_on(&before) && !accepts => {
                finding("F3", format!("the graph took a push: {}", source_is()))
            }
            Err(error) if is_quiet && accepted && accepts => finding(
                "S3",
                format!("the graph refused a push ({error}): {}", source_is()),
            ),
            Ok(()) => Ok(()),
            Err(_) if is_quiet && !is_on(&before) && !accepts => {
                self.reached.saw("a refused push");
                self.refused.insert(value);
                let outside = self.outside(source);
                outside.position -= 1;
                match was {
                    Some(was) => drop(outside.rows.insert(id, was)),
                    None => drop(outside.rows.remove(&id)),
                }
                self.shows(source);
                Ok(())
            }
            Err(_) => {
                self.outside(source).not_told.push((position, change));
                Ok(())
            }
        }
    }

    fn outside(&mut self, source: usize) -> &mut Outside {
        self.outside.get_mut(&source).expect("a source")
    }

    pub async fn told(
        &mut self,
        source: usize,
        position: u64,
        change: Change,
    ) -> Checked<Result<(), PushError>> {
        let script = self.script(source);
        let name = self.graph.name_of(source);
        // The object can be gone meanwhile, and the kit waits for the `run` of the next one.
        let outputs = tokio::time::timeout(SLOW, script.outputs()).await;
        let Ok(Ok(outputs)) = outputs else {
            if self.has_outputs(source) {
                return finding("P2", format!("`{name}` runs and has no outputs"));
            }
            self.reached.saw("a push whose source is gone");
            return Ok(Err(PushError::NotRunning));
        };
        let push = outputs.push("out", change).as_of(position);
        let what = format!("a push at `{name}`");
        Self::at_once(&mut self.waits, "S3", what, async { push.await }).await
    }

    /// A component is Running a moment before its `run` is called. False when it does not
    /// run any more.
    async fn begins_to_run(&mut self, source: usize) -> Checked<bool> {
        let script = self.script(source);
        let core = self.test.core();
        let name = self.graph.name_of(source);
        let begins = async {
            while !script.has_begun_to_run() {
                match core.component(name).await {
                    Ok(info) if info.state == LifecycleState::Running => {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    _ => return false,
                }
            }
            true
        };
        let what = format!("`run` of `{name}`");
        Self::at_once(&mut self.waits, "P2", what, begins).await
    }

    /// Whether the present object of the source has got its outputs and is not disposed.
    fn has_outputs(&self, source: usize) -> bool {
        let calls = self.script(source).calls();
        let object = object_of(&calls, self.graph.name_of(source));
        let mut calls = calls.iter();
        calls.any(|call| call.hook == Hook::Run && Some(call.object) == object)
    }

    // -----------------------------------------------------------------
    // The failures.
    // -----------------------------------------------------------------

    async fn fail(&mut self, component: usize, hook: Hook, how: Fails) -> Checked {
        let script = self.script(component);
        if hook == Hook::Run && !self.is_at_rest {
            // Something else could end the `run` that this line is for.
            self.release();
            self.settles().await?;
        }
        // The script says which call it is: another call can come at any moment.
        let outcome = match how {
            Fails::ForGood => Outcome::Fail(Error::permanent("the script says so")),
            Fails::CanPass => Outcome::Fail(Error::retryable("the script says not yet")),
            Fails::Panics => Outcome::Panic,
        };
        let number = script.next_numbered(hook, outcome);
        self.arms.push(Arm {
            component,
            hook,
            number,
            how,
        });
        if hook == Hook::Run && script.count(hook) >= number {
            // This `run` has begun, and ends now. The graph cannot know it before it does.
            self.release();
            self.since.moving.insert(component);
            let name = self.graph.name_of(component);
            let ends = async {
                while script.has_begun_to_run() && script.count(hook) == number {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            let what = format!("the end of `{name}` after its `run`");
            Self::at_once(&mut self.waits, "P3", what, ends).await?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // The requests of the user.
    // -----------------------------------------------------------------

    fn asks(&mut self, component: usize) {
        self.since.asked.insert(component);
        self.since.requested.insert(component);
        let had = self.owe_an_error.remove(&component).is_some();
        if self.slow.remove(&component) || had {
            // It begins again, and so does each reader after it (B7).
            self.owe_an_error
                .retain(|reader, _| !self.graph.above(*reader).contains(&component));
        }
    }

    /// Whether the next start of the component, which does not run, must end in the error that it
    /// lost its place. A component above it can have begun again, and a query does not say it, so
    /// the error can be over then (B7). A new object that goes on with the data ends no error.
    fn owes_an_error(&self, component: usize) -> bool {
        let Some(mark) = self.owe_an_error.get(&component) else {
            return false;
        };
        let above = self.graph.above(component);
        let names: Vec<_> = above.iter().map(|it| self.graph.name_of(*it)).collect();
        let calls = self.calls();
        let is_above = |at: &usize| names.contains(&&*calls[*at].component);
        above.iter().all(|it| self.graph.is_scripted(*it))
            && self.has_every_sender(component)
            && !{ *mark..calls.len() }
                .filter(is_above)
                .any(|at| begins_again(&calls, at))
    }

    /// Whether a start or a retry of the component must end in the error that it lost its place. The
    /// component is as the last rest left it, and so is everything above it.
    pub async fn must_tell_its_error(&self, component: usize) -> Checked<bool> {
        let state = self.info(component).await?.map(|info| info.state);
        let rests = matches!(
            state,
            Some(LifecycleState::Stopped | LifecycleState::Failed)
        );
        let mut line = self.graph.above(component);
        line.push(component);
        let is_quiet = |it: &usize| {
            let since = &self.since;
            !since.asked.contains(it) && !since.moving.contains(it) && !self.is_armed(*it)
        };
        Ok(rests && line.iter().all(is_quiet) && self.owes_an_error(component))
    }

    /// UF5, G9: the answer to such a request.
    fn tells_its_error(&mut self, component: usize, error: Option<&DrasiError>) -> Checked {
        self.reached.saw("an earlier error that is told");
        let error = error.map(ToString::to_string);
        if error
            .as_ref()
            .is_some_and(|error| error.contains("too slow"))
        {
            return Ok(());
        }
        let name = self.graph.name_of(component);
        let calls = self.calls();
        let its = calls
            .iter()
            .filter(|it| it.component == name && it.hook.is_life());
        let its: Vec<_> = its.map(ToString::to_string).collect();
        let read = format!(
            "the first start of `{name}` after its error: {error:?}. It was {:?}, and its calls {its:?}",
            self.before.as_ref().and_then(|seen| seen.state(component)),
        );
        finding("UF5, G9", read)
    }

    /// Whether the graph must refuse this request (P9), and the state that says so. None when
    /// the graph is not at rest, or when the rules leave it open.
    async fn must_refuse(&mut self, component: usize, request: &str) -> Checked<Option<bool>> {
        self.state_before = None;
        if !self.is_at_rest {
            return Ok(None);
        }
        let Some(info) = self.info(component).await? else {
            return Ok(None);
        };
        self.state_before = Some(info.state);
        let mut own = info.needs_fixing.iter();
        let name = self.graph.name_of(component);
        // A `stop` or a `dispose` that failed, or a new object that was not built.
        let has_other_problem = own.any(|cause| {
            use drasi_lib::status::Problem::{CleanUpFailed, UpdateNotBuilt};
            let problem = &cause.problem;
            cause.component == name
                && matches!(problem, CleanUpFailed { .. } | UpdateNotBuilt { .. })
        });
        Ok(match (request, info.state) {
            _ if has_other_problem => (request == "retry").then_some(false),
            ("start" | "stop", LifecycleState::CreationFailed) => Some(true),
            ("start", LifecycleState::Failed) => self.has_every_sender(component).then_some(false),
            // A request for what is already so succeeds too.
            (
                "start",
                LifecycleState::Running | LifecycleState::Stopped | LifecycleState::Blocked,
            )
            | (
                "stop",
                LifecycleState::Running
                | LifecycleState::Failed
                | LifecycleState::Stopped
                | LifecycleState::Blocked,
            ) => Some(false),
            ("retry", LifecycleState::CreationFailed) => Some(false),
            ("retry", LifecycleState::Failed) => self.has_every_sender(component).then_some(false),
            ("retry", _) => Some(true),
            _ => None,
        })
    }

    /// P9: whether what the request asks for is so already at this rest, and the calls so far.
    fn is_already_so(&mut self, component: usize, request: &str) -> Option<usize> {
        let is_so = match (request, self.state_before) {
            ("start", Some(LifecycleState::Running)) => true,
            ("stop", Some(LifecycleState::Stopped | LifecycleState::Blocked)) => {
                self.to_run[component] == Some(false)
            }
            _ => false,
        };
        is_so.then(|| {
            self.reached.saw("a request for what is already so");
            self.scripts.mark()
        })
    }

    /// Nobody had a call since the request for what was so already.
    fn calls_nothing(&self, since: Option<usize>, what: &str) -> Checked {
        let calls = since.map(|mark| self.scripts.calls_since(mark));
        let calls: Vec<_> = { calls.iter().flatten() }
            .map(ToString::to_string)
            .collect();
        if calls.is_empty() {
            return Ok(());
        }
        finding(
            "P9",
            format!("{what} asks for what is so already: {calls:?}"),
        )
    }

    pub fn has_every_sender(&self, component: usize) -> bool {
        self.graph.reads(component).iter().all(|it| self.there[*it])
    }

    /// Whether the graph must have this component now, or must not have it. A change is
    /// carried out after its answer, so None after a change that adds or removes it. None too
    /// for a removal that the last rest left in the graph: a request calls its clean-up again.
    fn is_there(&self, component: usize) -> Option<bool> {
        let mut edits = self.since.edits.iter();
        let is_changed = edits.any(|(it, _)| *it == component);
        let there = self.there[component];
        let name = self.graph.name_of(component);
        let was_kept = self.before.as_ref().is_some_and(|seen| seen.is_kept(name));
        let is_sure = !is_changed && !self.since.unsure.contains(&component);
        (is_sure && (there || !was_kept)).then_some(there)
    }

    /// Compares the answer with the state. True when the request was refused.
    async fn answered(
        &mut self,
        component: usize,
        request: &str,
        must_refuse: Option<bool>,
        error: Option<&DrasiError>,
    ) -> Checked<bool> {
        let name = self.graph.name_of(component);
        let refused = match error {
            Some(DrasiError::NotFound { .. }) if self.is_there(component) == Some(true) => {
                return finding("P9", format!("{request} of `{name}`: it is not found"));
            }
            Some(DrasiError::NotFound { .. }) => true,
            Some(DrasiError::RequestRefused { state, fix, .. }) => {
                // A refusal after a failed creation names the way on.
                let is_right = *state != LifecycleState::CreationFailed || *fix == Fix::Retry;
                if !is_right {
                    let read = format!("{request} of `{name}` in {state}: the fix is {fix:?}");
                    return finding("P9", read);
                }
                // An answer that names another state tells what the request came to.
                self.state_before.is_none_or(|before| before == *state)
            }
            _ if self.is_there(component) == Some(false) => {
                let read = format!("{request} of `{name}`, which is not in the graph: {error:?}");
                return finding("P9", read);
            }
            _ => false,
        };
        if refused {
            self.reached.saw("a refused request");
        }
        if must_refuse.is_some_and(|must| must != refused) {
            let state = self.info(component).await?.map(|info| info.state);
            let read = format!(
                "{request} of `{name}` after a rest: refused is {refused}, the answer is \
                 {error:?}, and it is {state:?} now"
            );
            return finding("P9", read);
        }
        Ok(refused)
    }

    async fn start(&mut self, component: usize) -> Checked {
        let must_refuse = self.must_refuse(component, "start").await?;
        let waits = self.waits_for_its_name(component).await?;
        let owes = self.must_tell_its_error(component).await?;
        let so = self.is_already_so(component, "start");
        let name = self.graph.name_of(component);
        let what = format!("the start of `{name}`");
        self.processes.unanswered.start = Some(component);
        let start = self.test.core().start_component(name);
        let answer = Self::at_once(&mut self.waits, "P12", what.clone(), start).await?;
        self.calls_nothing(so, &what)?;
        let error = answer.as_ref().err();
        if self
            .answered(component, "start", must_refuse, error)
            .await?
        {
            return Ok(());
        }
        self.asks(component);
        if owes {
            self.tells_its_error(component, error)?;
        }
        // The request can be for the component before it, whose name it has still.
        self.wants(component, true, !waits);
        if !matches!(answer, Ok(Started::Running)) {
            self.since.moving.insert(component);
        }
        if must_refuse == Some(false) && matches!(answer, Ok(Started::Waiting(_))) {
            let info = self.info(component).await?;
            let waits = info.is_some_and(|info| info.state == LifecycleState::Blocked);
            if !waits {
                return finding("P13", format!("the start of `{name}`: {answer:?}"));
            }
        }
        Ok(())
    }

    async fn stop(&mut self, component: usize) -> Checked {
        let must_refuse = self.must_refuse(component, "stop").await?;
        let waits = self.waits_for_its_name(component).await?;
        let so = self.is_already_so(component, "stop");
        let name = self.graph.name_of(component);
        let what = format!("the stop of `{name}`");
        let stop = self.test.core().stop_component(name);
        let answer = Self::at_once(&mut self.waits, "P12", what.clone(), stop).await?;
        self.calls_nothing(so, &what)?;
        let error = answer.as_ref().err();
        if !self.answered(component, "stop", must_refuse, error).await? {
            self.asks(component);
            self.wants(component, false, !waits);
            if answer.is_err() {
                self.since.moving.insert(component);
            } else if must_refuse == Some(false) {
                let state = self.info(component).await?.map(|info| info.state);
                let is_carried_out = matches!(
                    state,
                    Some(LifecycleState::Stopped | LifecycleState::Blocked)
                );
                if !is_carried_out {
                    let read = format!("`{name}` is {state:?} after an accepted stop");
                    return finding("P9", read);
                }
            }
        }
        Ok(())
    }

    /// A retry leaves the wish of the user as it is.
    async fn retry(&mut self, component: usize) -> Checked {
        let must_refuse = self.must_refuse(component, "retry").await?;
        let owes = self.must_tell_its_error(component).await?;
        let name = self.graph.name_of(component);
        let what = format!("the retry of `{name}`");
        self.processes.unanswered.start = Some(component);
        let retry = self.test.core().retry_component(name);
        let answer = Self::at_once(&mut self.waits, "P12", what, retry).await?;
        let error = answer.as_ref().err();
        if !self
            .answered(component, "retry", must_refuse, error)
            .await?
        {
            self.asks(component);
            self.since.moving.insert(component);
            if owes {
                self.tells_its_error(component, error)?;
            }
        }
        Ok(())
    }

    async fn switch(&mut self, component: usize, flow: Flow) -> Checked {
        let name = self.graph.name_of(component);
        let what = format!("the switch of `{name}`");
        let mark = self.scripts.mark();
        let had = self.info(component).await?.map(|info| info.id);
        self.processes.unanswered.switch = Some((component, flow));
        self.since.switched.insert(component);
        let switch = self.test.core().set_flow(name, flow);
        let answer = Self::at_once(&mut self.waits, "F2", what, switch).await?;
        match answer {
            // It leaves the graph, or it has left.
            Err(_) if self.is_there(component) != Some(true) => Ok(()),
            // G3: a command is valid in any state.
            Err(error) => finding("G3", format!("{flow:?} for `{name}`: {error}")),
            Ok(()) => {
                self.commands.push((mark, component));
                self.sets_the_switch(component, had, flow).await?;
                self.processes.unanswered.switch = None;
                Ok(())
            }
        }
    }

    // -----------------------------------------------------------------
    // The changes of the graph.
    // -----------------------------------------------------------------

    /// Sends a change, and compares the configuration before and after it (U2).
    async fn applied(&mut self, request: Request) -> Checked<Result<ApplyOutcome, DrasiError>> {
        let before = read(self.test.core().configuration())?;
        let limit = self.how.all_or_nothing.map(Duration::from_millis);
        let stop = self.how.stop;
        let apply = async {
            let mut request = self.test.core().apply(request);
            if let Some(limit) = limit {
                request = request.all_or_nothing(limit);
            }
            match stop {
                None => request.await,
                Some(ChangeStop::DrainThenStop) => request.drain_then_stop().await,
                Some(ChangeStop::StopAtOnce) => request.stop_at_once().await,
            }
        };
        let what = "a change".to_owned();
        let answer = Self::at_once(&mut self.waits, "P12", what, apply).await?;
        let after = read(self.test.core().configuration())?;
        let (was, is) = (before.revision, after.revision);
        let was_open = self.open.is_some();
        if was_open {
            self.answered_while_open(&answer, was, is).await?;
        }
        match &answer {
            Ok(outcome) => {
                let right = match outcome.unchanged() {
                    _ if was_open => true,
                    true => is == was && after.desired == before.desired,
                    false => is > was,
                };
                // An all-or-nothing change can have been put back already, also since this read.
                let is_back = limit.is_some()
                    && self
                        .end_of(outcome.revision)
                        .await?
                        .is_some_and(|end| end.0 == is);
                if !right || outcome.revision != is && !is_back {
                    let read = format!(
                        "an accepted change says revision {} (unchanged: {}); the revision was \
                         {was} and is {is}",
                        outcome.revision,
                        outcome.unchanged()
                    );
                    return finding("U2", read);
                }
                let waits = (outcome.findings.will_wait.clone(), self.scripts.mark());
                self.would_wait = self.will_wait.replace(waits);
            }
            Err(_) if was_open => {}
            Err(error) => {
                if was != is || before.desired != after.desired {
                    let read = format!("a refused change ({error}): revision {was}, now {is}");
                    return finding("U2", read);
                }
            }
        }
        Ok(answer)
    }

    async fn wrong_change(&mut self, component: usize, entry: serde_json::Value) -> Checked {
        let request = self.merge([(component, entry)])?;
        match self.applied(request).await? {
            Err(DrasiError::Refused(_)) => {
                self.reached.saw("a refused change");
                Ok(())
            }
            answer => finding("T1", format!("a change with a fault: {answer:?}")),
        }
    }

    fn merge(
        &self,
        entries: impl IntoIterator<Item = (usize, serde_json::Value)>,
    ) -> Checked<Request> {
        let definition = GraphDefinition::from_yaml(&self.graph.yaml(entries));
        Ok(Request::merge(read(definition)?))
    }

    /// The settings of each component after these edits.
    fn settings_after(&self, edits: &[(usize, Edit)]) -> Vec<Settings> {
        let mut settings = self.settings.clone();
        for (component, edit) in edits {
            let of = &mut settings[*component];
            match edit {
                Edit::Remove | Edit::Add => {}
                Edit::Setting => of.setting += 1,
                Edit::Kept => of.kept += 1,
                Edit::Live => of.live += 1,
                Edit::Another => of.is_other = !of.is_other,
            }
        }
        settings
    }

    pub async fn change(&mut self, edits: &[(usize, Edit)]) -> Checked {
        let settings = self.settings_after(edits);
        let puts = edits.iter().filter(|(_, edit)| *edit != Edit::Remove);
        let entries = puts.map(|(it, _)| (*it, self.graph.entry(*it, settings[*it])));
        let mut request = self.merge(entries.collect::<Vec<_>>())?;
        let gone = edits.iter().filter(|(_, edit)| *edit == Edit::Remove);
        let mut is_wrong = false;
        for (component, _) in gone {
            request = request.remove(self.graph.name_of(*component));
            is_wrong |= !self.there[*component];
        }
        let mut there = vec![None; self.there.len()];
        for (component, edit) in edits {
            there[*component] = Some(*edit != Edit::Remove);
        }
        let asked = Asked {
            edits: edits.to_vec(),
            settings,
            there,
            snapshot: None,
        };
        let sent = self.is_to_send(&asked).await?;
        let of_another_kind = self.differ_in_kind(&asked);
        // Whether a component is there can depend on the open change, whose end is not known yet.
        let can_be_wrong = is_wrong || sent.was_open && asked.there.contains(&Some(false));
        let answer = self.applied(request).await?;
        let outcome = match answer {
            Err(DrasiError::ChangeInProgress { .. }) if sent.was_open => return Ok(()),
            Err(DrasiError::NotFound { .. }) if can_be_wrong => {
                self.reached.saw("a refused change");
                return Ok(());
            }
            Err(DrasiError::Refused(why)) if can_be_wrong && Self::has_gone_since(&why) => {
                self.reached.saw("a refused change");
                return Ok(());
            }
            Err(DrasiError::Refused(why)) if Self::names_these(&of_another_kind, &why) => {
                return self.met_an_open_change().await;
            }
            Ok(outcome) if !is_wrong || sent.was_open => outcome,
            // T1, T3: nothing in these entries is a fault.
            answer => return finding("T1", format!("a change: {answer:?}")),
        };
        Box::pin(self.takes(&outcome.change, asked, sent)).await
    }

    /// What the run remembers after an accepted change, which was sent at this number of calls and
    /// gave these IDs. It reads nothing from the graph, whose process can have ended.
    fn accepted(
        &mut self,
        edits: &[(usize, Edit)],
        settings: Vec<Settings>,
        mark: usize,
        is_snapshot: bool,
        ids: Vec<Option<ComponentId>>,
    ) -> Checked {
        let before = self.snapshots.ids.clone();
        for (component, edit) in edits {
            let is_other = self.settings[*component].is_other != settings[*component].is_other;
            if *edit == Edit::Another {
                self.reached.saw(match is_other {
                    true => "another kind under a name",
                    false => "another component of the same kind under a name",
                });
            }
        }
        let comes = |(it, edit): &&(usize, Edit)| {
            *edit == Edit::Another || *edit != Edit::Remove && !self.there[*it]
        };
        let came: Vec<_> = edits.iter().filter(comes).copied().collect();
        self.settings = settings;
        for (component, edit) in edits {
            match edit {
                // The one leaves, and the other comes.
                Edit::Another => {
                    self.edited(*component, Edit::Remove, mark);
                    self.edited(*component, Edit::Add, mark);
                }
                edit => self.edited(*component, *edit, mark),
            }
        }
        self.snapshots.ids = ids;
        self.has_the_switch_of_the_user(&came);
        self.begin_again(&came, mark);
        self.each_id_is_right(&before, edits, is_snapshot)
    }

    fn edited(&mut self, component: usize, edit: Edit, mark: usize) {
        let comes = edit != Edit::Remove && !self.there[component];
        if comes || edit == Edit::Remove {
            if !comes {
                self.leaves(component, mark);
            }
            self.since.near.extend(self.graph.readers(component));
            self.there[component] = comes;
            self.to_run[component] = Some(true);
        }
        // An object that keeps the data keeps the error (UF5), and so does one that has the
        // setting already. A query gets a new object for every setting.
        let has = self.settings_of_its_object(component, &self.calls()[..mark]);
        let accepted = self.settings[component];
        let is_new = has.is_none_or(|has| has.setting != accepted.setting);
        let begins_again = comes || edit == Edit::Remove || edit == Edit::Setting && is_new;
        let is_back = has.is_some_and(|has| has.numbers() == accepted.numbers());
        if is_back && matches!(edit, Edit::Setting | Edit::Kept | Edit::Live) {
            self.since.brought_back.push(component);
        }
        if begins_again || !self.graph.is_scripted(component) {
            self.slow.remove(&component);
        }
        if begins_again {
            self.owe_an_error.remove(&component);
            self.snapshots.have_run.remove(&component);
        }
        self.since.asked.insert(component);
        self.since.moving.insert(component);
        self.since.edits.push((component, edit));
        if self.is_at_rest {
            self.since.planned.push((component, edit));
        }
    }

    // -----------------------------------------------------------------
    // A rest, and what the user does then.
    // -----------------------------------------------------------------

    pub async fn rest(&mut self) -> Checked {
        self.release();
        self.settles().await?;
        self.sees_a_dispose_that_failed();
        self.frees_the_names().await?;
        if let Some((_, window)) = self.graph.window {
            for _ in 0..2 {
                let over = Duration::from_millis(window + 1);
                read(self.test.advance(over).await)?;
                self.settles().await?;
            }
        }
        self.remembers_who_is_to_run().await?;
        let seen = self.look().await?;
        self.after_each_rest(&seen)?;
        self.remembers_the_rest(&seen);
        self.arms
            .retain(|arm| arm.fired(self.graph, &seen.calls).is_none());
        self.since = Since {
            mark: seen.calls.len(),
            ..Since::default()
        };
        self.rests.push(seen.calls.len());
        self.before = Some(seen);
        self.is_at_rest = true;
        self.processes.has_come_to_rest();
        Ok(())
    }

    /// A component that is added again waits while the removal of the one before is kept,
    /// because its clean-up failed for good (T3). Nothing else waits for that name, so each one
    /// that waits has such a cause of its own. The user does what its `fix` says, and asks for
    /// nothing else, until no component waits for its name.
    async fn frees_the_names(&mut self) -> Checked {
        loop {
            let mut waits = Vec::new();
            for component in self.graph.all() {
                if self.waits_for_its_name(component).await? {
                    waits.push(component);
                }
            }
            if waits.is_empty() {
                return Ok(());
            }
            let causes = read(self.test.core().needs_fixing().await)?;
            let kept = |component: &usize| {
                let mut causes = causes.iter().filter(|cause| {
                    matches!(cause.problem, Problem::CleanUpFailed { .. })
                        && cause.fix == Fix::Retry
                });
                let name = self.graph.name_of(*component);
                let kept = causes.find(|cause| is_left_of(&cause.component, name));
                kept.map(|cause| cause.component.clone())
            };
            let kept = waits.iter().map(|component| (*component, kept(component)));
            let kept: Vec<_> = kept.collect();
            let others = kept.iter().filter(|(_, left)| left.is_none());
            let others: Vec<_> = others.map(|(it, _)| self.graph.name_of(*it)).collect();
            if !others.is_empty() {
                let read = format!("{others:?} wait without a cause of their own: {causes:?}");
                return finding("P13", read);
            }
            for (component, left) in kept {
                self.retries_the_kept(component, &left.unwrap_or_default())
                    .await?;
            }
            self.settles().await?;
        }
    }

    /// `name`: the one that the failed clean-up has.
    async fn retries_the_kept(&mut self, component: usize, name: &str) -> Checked {
        self.reached.saw("a component that waits for its name");
        let script = self.script(component);
        let calls = script.calls().len();
        let what = format!("the retry of the kept `{name}`");
        let retry = self.test.core().retry_component(name);
        let answer = Self::at_once(&mut self.waits, "P12", what, retry).await?;
        // The clean-up can fail again, and then it was called.
        if script.calls().len() == calls {
            let read = format!("a retry of the kept `{name}` calls nothing: {answer:?}");
            return finding("P8", read);
        }
        Ok(())
    }

    /// Whether another component still has the name of this one of the configuration.
    pub async fn waits_for_its_name(&self, component: usize) -> Checked<bool> {
        let info = self.info(component).await?;
        let mut open = self.open.iter();
        if !self.there[component] || open.any(|open| open.edit_of(component) == Some(Edit::Remove))
        {
            return Ok(false);
        }
        let Some(info) = info else {
            let causes = read(self.test.core().needs_fixing().await)?;
            let name = self.graph.name_of(component);
            return Ok(causes.iter().any(|it| is_left_of(&it.component, name)));
        };
        let name = self.graph.name_of(component);
        let (_, entry) = read(self.test.core().component_entry(name))?;
        Ok(entry.id.as_ref() != Some(&info.id) || self.waits_for_its_own_removal(component, &info))
    }

    pub async fn settles(&mut self) -> Checked {
        let began = Instant::now();
        self.comes_to_rest().await?;
        if self.arms.iter().any(|arm| arm.hook == Hook::Run) {
            self.the_runs_have_ended().await?;
            self.comes_to_rest().await?;
        }
        self.longest = self.longest.max(began.elapsed());
        self.each_change_has_ended().await
    }

    async fn comes_to_rest(&self) -> Checked {
        let Err(error) = self.test.settled().await else {
            return Ok(());
        };
        // It leaves, and it had another object beside the one whose `dispose` failed. That
        // failure can pass, and nobody calls the `dispose` again.
        let calls = self.calls();
        for component in self.graph.all() {
            let info = self.info(component).await?;
            let leaves = info.is_some_and(|it| it.state == LifecycleState::Disposing);
            if leaves && is_left_at_a_dispose(&calls, self.graph.name_of(component)) {
                return finding("finding 52", "");
            }
        }
        finding("P12", error.to_string())
    }

    /// A component that leaves has its ID behind its name when another one has the name already
    /// (P10). Only its clean-up can need a person (P8, P13).
    async fn fix_what_leaves(&mut self, cause: &Cause) -> Checked {
        let name = &cause.component;
        let mut all = self.graph.all();
        let leaves = all.find(|it| is_left_of(name, self.graph.name_of(*it)));
        let Some(component) = leaves.filter(|_| cause.fix == Fix::Retry) else {
            return finding("P13", format!("a cause of nobody: {cause:?}"));
        };
        self.is_at_rest = false;
        self.since.asked.insert(component);
        let retry = self.test.core().retry_component(name);
        let what = format!("the retry of `{name}`");
        let answer = Self::at_once(&mut self.waits, "P12", what, retry).await?;
        use DrasiError::{NotFound, RequestRefused};
        if let Err(error @ (NotFound { .. } | RequestRefused { .. })) = answer {
            // An earlier fix can have been the fix of this one too.
            let causes = read(self.test.core().needs_fixing().await)?;
            if causes.iter().any(|it| it.component == *name) {
                let read = format!("the graph asks for {cause:?} and refuses it: {error}");
                return finding("P13", read);
            }
        }
        Ok(())
    }

    /// Does once what `fix` of each cause says. Each of these requests is valid (P13).
    pub async fn fix(&mut self) -> Checked<usize> {
        let causes = read(self.test.core().needs_fixing().await)?;
        let mut done = BTreeSet::new();
        for cause in &causes {
            let Some(component) = self.graph.place(&cause.component) else {
                self.fix_what_leaves(cause).await?;
                continue;
            };
            if done.contains(&component) {
                continue;
            }
            // The state is read first: when the graph names the cause after it and refuses the
            // request in that state, the graph contradicts itself.
            let before = self.info(component).await?.map(|info| info.state);
            let named = read(self.test.core().needs_fixing().await)?;
            let mut named = named.iter();
            if !named.any(|it| it.component == cause.component && it.fix == cause.fix) {
                // The fix of an earlier cause was the fix of this one too.
                continue;
            }
            done.insert(component);
            self.processes.unanswered.start = Some(component);
            let owes = self.must_tell_its_error(component).await?;
            let name = self.graph.name_of(component);
            self.is_at_rest = false;
            let answer = match cause.fix {
                Fix::Start => {
                    let what = format!("the start of `{name}`");
                    let start = self.test.core().start_component(name);
                    let answer = Self::at_once(&mut self.waits, "P12", what, start).await?;
                    self.wants(component, true, true);
                    answer.map(drop)
                }
                Fix::Retry => {
                    let what = format!("the retry of `{name}`");
                    let retry = self.test.core().retry_component(name);
                    let answer = Self::at_once(&mut self.waits, "P12", what, retry).await?;
                    answer
                }
                Fix::AddComponent if !self.there[component] => {
                    self.change(&[(component, Edit::Add)]).await?;
                    continue;
                }
                _ => return finding("P13", format!("nothing here needs this fix: {cause:?}")),
            };
            // The `stop` for its lost place failed. After this retry it is Failed for the place.
            let is_stopping = before == Some(LifecycleState::Stopping);
            let owes_it_then = is_stopping && self.owe_an_error.contains_key(&component);
            self.asks(component);
            self.since.moving.insert(component);
            if owes_it_then {
                self.slow.insert(component);
            }
            if owes {
                self.tells_its_error(component, answer.as_ref().err())?;
            }
            use DrasiError::{NotFound, RequestRefused};
            // An answer that names another state tells what the request came to.
            let is_refused = match &answer {
                Err(RequestRefused { state, .. }) => Some(*state) == before,
                Err(NotFound { .. }) => true,
                _ => false,
            };
            if let (true, Err(error)) = (is_refused, answer) {
                let read = format!("the graph asks for {cause:?} and refuses it: {error}");
                return finding("P13", read);
            }
        }
        Ok(causes.len())
    }

    async fn start_what_is_stopped(&mut self) -> Checked<usize> {
        let mut started = 0;
        for component in self.graph.all() {
            let info = self.info(component).await?;
            if info.is_some_and(|info| info.state == LifecycleState::Stopped) {
                // Another component can still lose its place, but this one stays Stopped.
                self.is_at_rest = true;
                self.start(component).await?;
                started += 1;
            }
        }
        Ok(started)
    }

    /// The end of a script: everything is repaired, one more row goes through the whole
    /// graph, and the graph is shut down. All of it comes again after a crash in it.
    pub async fn end(&mut self) -> Checked {
        loop {
            self.lines += 1;
            self.processes.unanswered = Unanswered::default();
            let done = Box::pin(self.ends()).await;
            if !self.has_crashed() {
                return done;
            }
            Box::pin(self.next_process()).await?;
        }
    }

    async fn ends(&mut self) -> Checked {
        // A change that goes on has its failures too.
        self.rest().await?;
        for component in self.graph.all() {
            for hook in [
                Hook::Step,
                Hook::Build,
                Hook::Initialize,
                Hook::Start,
                Hook::Stop,
                Hook::Dispose,
                Hook::Run,
            ] {
                self.script(component).clear(hook);
            }
        }
        // What has not failed yet never will.
        self.arms.clear();
        let missing = self.graph.all().filter(|it| !self.there[*it]);
        let missing: Vec<_> = missing.map(|it| (it, Edit::Add)).collect();
        if !missing.is_empty() {
            self.change(&missing).await?;
        }
        self.rest().await?;
        for component in self.graph.all() {
            self.switch(component, Flow::On).await?;
        }
        self.rest().await?;
        self.start_what_is_stopped().await?;
        // A place that was lost while a component was stopped needs a second start (G9), and
        // each round can show what the one before it hid.
        let mut rounds = 0;
        loop {
            self.rest().await?;
            if self.start_what_is_stopped().await? + self.fix().await? == 0 {
                break;
            }
            rounds += 1;
            if rounds > 2 * self.graph.components.len() {
                let causes = read(self.test.core().needs_fixing().await)?;
                return finding("P13", format!("after {rounds} repairs: {causes:?}"));
            }
        }
        // One row at a time: a sender never waits for a reader (S3).
        let mut closing = BTreeMap::new();
        for source in self.graph.of_role(Role::Source) {
            self.push(source, Write::Put(ROWS + 1)).await?;
            let rows: BTreeMap<_, _> = self.rows(source).collect();
            let row = rows.get(&self.id_of(source, ROWS + 1)).copied();
            let Some(row) = row else {
                let name = self.graph.name_of(source);
                return finding("S3", format!("`{name}` cannot push at the end"));
            };
            closing.insert(source, row);
            self.rest().await?;
        }
        let seen = self.before.clone().expect("a rest");
        self.at_the_end(&seen, &closing)?;
        self.after_each_line()?;

        let mark = self.calls().len();
        let what = "the shutdown".to_owned();
        let shutdown = self.test.core().shutdown();
        let ended = Self::at_once(&mut self.waits, "P14", what, shutdown).await?;
        let ended = ended.result;
        ended.or_else(|error| finding("P14", error.to_string()))?;
        self.after_the_shutdown(mark)
    }
}

fn node(id: &str, value: u64) -> Node {
    let value = i64::try_from(value).expect("a small number");
    Node::new("Item", id).set("id", id).set("value", value)
}
