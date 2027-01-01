// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The lines that send a whole configuration: a snapshot is saved, a snapshot is applied, and a
//! full definition. What they change is worked out from what is there and what is to be there.

use std::collections::{BTreeMap, BTreeSet};

use drasi_lib::{
    definition::{ExportOptions, GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::Request,
    status::{ComponentInfo, Flow, Problem},
};
use drasi_test_graph::{prelude::ComponentId, Call, Hook};

use super::{finding, read, Checked, Run, Seen};
use crate::{
    graphs::Settings,
    objects::{is_the_end, object_of},
    script::{Edit, Fails},
};

/// A configuration that was saved.
pub struct Saved {
    there: Vec<bool>,
    settings: Vec<Settings>,
    ids: Vec<Option<ComponentId>>,
    /// With every ID.
    pub export: GraphDefinition,
}

/// A component that left.
struct Left {
    component: usize,
    id: ComponentId,
    /// The number of calls when the change was sent that brought it.
    came: usize,
    /// The number of calls when its removal was sent.
    mark: usize,
    /// A rest has shown whether the removal was carried out.
    is_settled: bool,
}

/// A component that a snapshot brought back.
pub struct Return {
    pub id: ComponentId,
    /// The number of calls when the snapshot was sent.
    pub mark: usize,
}

/// The snapshots, and what they can bring back.
#[derive(Default)]
pub struct Snapshots {
    /// The ID of each component of the accepted configuration.
    pub ids: Vec<Option<ComponentId>>,
    pub saved: BTreeMap<usize, Saved>,
    pub returns: Vec<Return>,
    /// The number of calls when the change was sent that brought an ID for the first time.
    pub came_first: BTreeMap<ComponentId, usize>,
    /// Each component that left.
    left: Vec<Left>,
    /// The number of calls when the change was sent that brought a component.
    came: BTreeMap<usize, usize>,
    /// The switch that the user set, by the ID of the component (G3).
    switches: BTreeMap<ComponentId, Flow>,
    /// Whether the user wants a component to run, as if none had left since the last rest.
    wanted: BTreeMap<usize, Option<bool>>,
    /// The components that are back with the ID whose switch the user had set, and whose place no
    /// reader has kept (finding 31).
    lose_their_switch: BTreeSet<usize>,
    /// The readers that have run since one of their senders last came. Another one begins again with
    /// all its inputs, and has no place at any (B6, P5).
    pub have_run: BTreeSet<usize>,
    /// Each reader and sender that came when the reader had not run since another one came, until
    /// it reads that one, and the number of calls then (finding 16).
    came_too_early: BTreeMap<(usize, usize), usize>,
    /// The senders that were away when a reader came, and that it has not read since.
    never_read: BTreeMap<usize, BTreeSet<usize>>,
}

impl Run<'_> {
    /// Reads the ID of each component from its entry, which has the kind that was sent.
    pub(super) fn remembers_the_ids(&mut self) -> Checked {
        let core = self.test.core();
        let id_of = |component: usize| {
            if !self.there[component] {
                return Ok(None);
            }
            let name = self.graph.name_of(component);
            let (_, entry) = read(core.component_entry(name))?;
            let sent = self.graph.entry(component, self.settings[component]);
            if sent["kind"] != entry.kind.as_str() {
                let read = format!(
                    "`{name}` was sent as {}, and is {}",
                    sent["kind"], entry.kind
                );
                return finding("unit 10", read);
            }
            Ok(entry.id)
        };
        let ids = self.graph.all().map(id_of);
        self.snapshots.ids = ids.collect::<Checked<_>>()?;
        Ok(())
    }

    /// Unit 10: a component is known by its ID. An edit that neither removes nor adds it leaves the
    /// ID as it was, and one that comes with a definition has an ID of its own.
    pub fn each_id_is_right(
        &self,
        before: &[Option<ComponentId>],
        edits: &[(usize, Edit)],
        is_snapshot: bool,
    ) -> Checked {
        for component in self.graph.all().filter(|it| self.there[*it]) {
            let (was, is) = (&before[component], &self.snapshots.ids[component]);
            let is_another = edits.contains(&(component, Edit::Another));
            let is_right = match was {
                Some(_) if !is_another => was == is,
                // What it has to be stands in the snapshot.
                _ if is_snapshot => true,
                _ => {
                    was != is
                        && !self
                            .snapshots
                            .left
                            .iter()
                            .any(|it| Some(&it.id) == is.as_ref())
                }
            };
            if !is_right {
                let name = self.graph.name_of(component);
                let read = format!("`{name}` had {was:?}, and has {is:?} after {edits:?}");
                return finding("unit 10", read);
            }
        }
        Ok(())
    }

    pub(super) fn comes_or_leaves(&mut self, component: usize, comes: bool, mark: usize) {
        if comes {
            self.snapshots.came.insert(component, mark);
            return;
        }
        let id = self.snapshots.ids[component].clone();
        let came = self.snapshots.came.get(&component);
        let left = id.map(|id| Left {
            component,
            id,
            came: came.copied().unwrap_or_default(),
            mark,
            is_settled: false,
        });
        self.snapshots.left.extend(left);
    }

    /// Whether a component has come under this name since: an object was built where there was
    /// none. The new object of a change comes beside the old one.
    fn has_come(&self, component: usize, since: usize, calls: &[Call]) -> bool {
        let name = self.graph.name_of(component);
        (since..calls.len()).any(|at| {
            let is_built = calls[at].component == name && calls[at].hook == Hook::Build;
            is_built && object_of(&calls[..at], name).is_none()
        })
    }

    /// Whether the component is back with its ID, and none has come since it left: it has the
    /// object that it had.
    fn is_back_as_it_was(&self, component: usize, calls: &[Call]) -> bool {
        let id = self.snapshots.ids[component].as_ref();
        let mut left = self.snapshots.left.iter();
        let left = left.rfind(|it| Some(&it.id) == id);
        left.is_some_and(|left| !self.has_come(component, left.mark, calls))
    }

    /// Whether the component came back with its ID while the clean-up of its removal has failed.
    /// It leaves first, as another one does under its name (P3).
    pub(super) fn waits_for_its_own_removal(&self, component: usize, info: &ComponentInfo) -> bool {
        let name = self.graph.name_of(component);
        let mut own = info.needs_fixing.iter();
        let has_failed = own.any(|cause| {
            cause.component == name && matches!(cause.problem, Problem::CleanUpFailed { .. })
        });
        let has_its_id = self.snapshots.ids[component].as_ref() == Some(&info.id);
        has_failed && has_its_id && self.is_back_as_it_was(component, &self.calls())
    }

    /// Whether the component that has the name is another one, by its ID.
    pub(super) async fn another_has_its_name(&self, component: usize) -> Checked<bool> {
        let info = self.info(component).await?;
        let id = self.snapshots.ids[component].as_ref();
        Ok(info.is_some_and(|info| id.is_some_and(|id| *id != info.id)))
    }

    /// Finding 24: when a component left that never came into the graph, no change is carried out
    /// any more, and `settled` says this. A rest lets every component come, so it is one that came
    /// and left since then. A query shows no call when it is built.
    pub fn ends_at_one_that_never_came(&self, error: &str) -> Checked {
        let calls = self.calls();
        let never_came = |left: &Left| {
            let at_the_rest = self.before.as_ref().map(|seen| &seen.infos[left.component]);
            let was_there = at_the_rest
                .is_some_and(|info| info.as_ref().is_some_and(|info| info.id == left.id));
            let is_seen = self.graph.is_scripted(left.component)
                && self.has_come(left.component, left.came, &calls);
            left.mark >= self.since.mark && !was_there && !is_seen
        };
        let says_so = error.contains("state removal requires an explicitly removed member");
        match says_so && self.snapshots.left.iter().any(never_came) {
            true => finding("finding 24", ""),
            false => Ok(()),
        }
    }

    /// Finding 33: a component fails between the plan of a change and its execution. The graph does
    /// not plan the change again, so it is never carried out. In an all-or-nothing change it does.
    pub fn ends_at_a_plan_that_is_old(&self, error: &str) -> Checked {
        let says_so = [
            "could not be applied: observation or command targets an obsolete component generation",
            "could not be applied: reconciliation impact changed at revision",
        ];
        match says_so.iter().any(|it| error.contains(it)) {
            true => finding("finding 33", ""),
            false => Ok(()),
        }
    }

    /// Finding 27: while a change waits for the name of another component, the retry of this one
    /// is not carried out.
    pub(super) async fn ends_at_a_change_that_waits(&self, component: usize) -> Checked {
        for other in self.graph.all().filter(|it| *it != component) {
            if self.another_has_its_name(other).await? {
                return finding("finding 27", "");
            }
        }
        Ok(())
    }

    /// A `dispose` of its removal failed before the component came back. The graph takes it for
    /// one that it has not built yet, and it can neither start nor leave.
    pub(super) fn ends_at_a_known_return(&self) -> Checked {
        let calls = self.calls();
        let is_stuck = |component: usize| {
            let name = self.graph.name_of(component);
            let is_back = self.is_back_as_it_was(component, &calls);
            let mut of_it = { calls.iter().rev() }
                .filter(|call| call.component == name)
                .take_while(|call| call.hook != Hook::Build);
            is_back && of_it.any(|call| call.hook == Hook::Dispose && !call.succeeded)
        };
        match self.graph.all().any(is_stuck) {
            true => finding("finding 8.2-name task 6", ""),
            false => Ok(()),
        }
    }

    /// A component whose removal was kept at the last rest is still in the graph, and a request
    /// reaches it.
    pub(super) fn ends_at_a_kept_removal(&self, component: usize) -> Checked {
        let name = self.graph.name_of(component);
        let mut causes = self.before.iter().flat_map(|seen| &seen.causes);
        let is_kept = causes.any(|cause| {
            cause.component == name && matches!(cause.problem, Problem::CleanUpFailed { .. })
        });
        match is_kept {
            true => finding("finding 8.2-name task 5", ""),
            false => Ok(()),
        }
    }

    /// Finding 27: when a change waits for a name, because a removal of this change failed for good,
    /// each other component that leaves in it stays on its way out, and one whose failure can pass
    /// is not started again. The graph never settles.
    pub(super) async fn ends_at_a_known_wait(&self) -> Checked {
        let mut waits = false;
        for component in self.graph.all() {
            waits |= self.waits_for_its_name(component).await?;
        }
        let seen = self.look().await?;
        let stays = |component: usize| {
            let Some(info) = &seen.infos[component] else {
                return false;
            };
            let leaves =
                !self.there[component] || self.snapshots.ids[component].as_ref() != Some(&info.id);
            let is_on_its_way = matches!(
                info.state,
                LifecycleState::Stopping | LifecycleState::Disposing
            );
            let mut own = seen
                .causes
                .iter()
                .filter(|cause| cause.component == info.name);
            leaves && is_on_its_way && own.next().is_none()
        };
        let is_to_start = |component: usize| {
            let mut arms = self.arms.iter().filter(|arm| arm.component == component);
            seen.state(component) == Some(LifecycleState::Failed)
                && arms.any(|arm| {
                    arm.how == Fails::CanPass && arm.fired(self.graph, &seen.calls).is_some()
                })
        };
        match waits && self.graph.all().any(|it| stays(it) || is_to_start(it)) {
            true => finding("finding 27", ""),
            false => Ok(()),
        }
    }

    /// An accepted start or stop. `is_for_it`: no other component has its name still.
    pub(super) fn wants(&mut self, component: usize, to_run: bool, is_for_it: bool) {
        self.to_run[component] = is_for_it.then_some(to_run);
        self.snapshots.wanted.insert(component, Some(to_run));
    }

    /// G3: a command is for the component that is in the graph, also while another one waits for
    /// its name. `had` is the ID that was there before the command.
    pub(super) async fn sets_the_switch(
        &mut self,
        component: usize,
        had: Option<ComponentId>,
        flow: Flow,
    ) -> Checked {
        let id = self.snapshots.ids[component].clone();
        let has = self.info(component).await?;
        self.snapshots
            .switches
            .extend(had.clone().map(|had| (had, flow)));
        if had.is_none() || had == id {
            self.snapshots.lose_their_switch.remove(&component);
            self.flow[component] = flow;
        } else if let Some(info) = has.filter(|info| Some(&info.id) == id.as_ref()) {
            // It came meanwhile, so the graph says whose switch it was.
            self.snapshots.lose_their_switch.remove(&component);
            self.flow[component] = info.flow;
            self.snapshots.switches.insert(info.id, info.flow);
        }
        Ok(())
    }

    /// The switch of each component that came with these edits. Nothing but a command of the user
    /// changes it, and it is on for an ID that is new.
    pub(super) fn has_the_switch_of_the_user(&mut self, came: &[(usize, Edit)]) {
        for (component, _) in came {
            let id = self.snapshots.ids[*component].as_ref();
            let set = id.and_then(|id| self.snapshots.switches.get(id));
            let set = set.copied().unwrap_or(Flow::On);
            self.flow[*component] = set;
            let mut readers = self.graph.readers(*component).into_iter();
            let mut left = self.snapshots.left.iter().rev();
            let last = left.find(|it| it.component == *component);
            // A reader that got a setting of its own meanwhile can have another object.
            let has_its_own = |reader: usize| self.edits_since(reader).next().is_some();
            let keeps_its_place = last.is_some_and(|it| Some(&it.id) == id)
                && readers.any(|it| {
                    self.there[it] && self.snapshots.have_run.contains(&it) && !has_its_own(it)
                });
            if set == Flow::On || keeps_its_place {
                self.snapshots.lose_their_switch.remove(component);
            } else {
                self.snapshots.lose_their_switch.insert(*component);
            }
        }
    }

    /// Finding 31.
    pub fn loses_its_switch(&self, component: usize) -> bool {
        self.snapshots.lose_their_switch.contains(&component)
    }

    /// Whether a component that left and came is to run. One that has really left is added again,
    /// and its entry says it (`requestAdd` in `component_state.qnt`). One that is back before it
    /// had left is as the user wants it.
    pub(super) async fn remembers_who_is_to_run(&mut self) -> Checked {
        let calls = self.calls();
        for component in self.graph.all() {
            let info = self.info(component).await?;
            let is_there = self.there[component];
            // Its removal is kept, and can still be undone.
            if !is_there && info.is_some() {
                continue;
            }
            let wanted = self.snapshots.wanted.get(&component).copied();
            let wanted = wanted.unwrap_or(Some(true));
            let to_run = self.to_run[component];
            let has_left = self.has_left(component, &calls);
            let is_back_at_once = self.left_since(component).next().is_some();
            if is_back_at_once && has_left == Some(false) {
                self.snapshots.lose_their_switch.remove(&component);
            }
            let to_run = match has_left {
                _ if !is_there => Some(true),
                Some(true) => to_run,
                Some(false) => wanted,
                // Both are possible.
                None => to_run.filter(|it| wanted == Some(*it)),
            };
            self.to_run[component] = to_run;
            self.snapshots.wanted.insert(component, to_run);
        }
        Ok(())
    }

    /// Whether the removals of the component since the last rest were carried out. None when
    /// nothing shows it: some were and some not, or it is a query, which shows no call, and the
    /// changes did not go on in turn because a clean-up failed.
    fn has_left(&self, component: usize, calls: &[Call]) -> Option<bool> {
        let left: Vec<&Left> = self.left_since(component).collect();
        let Some(first) = left.first() else {
            return Some(false);
        };
        if !self.graph.is_scripted(component) {
            let mut before = self.before.iter().flat_map(|seen| &seen.causes);
            let is_held = before.any(|it| matches!(it.problem, Problem::CleanUpFailed { .. }));
            let clean_ups = [Hook::Stop, Hook::Dispose];
            let mut arms = self.arms.iter().filter(|arm| clean_ups.contains(&arm.hook));
            let has_failed = arms.any(|arm| arm.fired(self.graph, calls).is_some());
            return (!is_held && !has_failed).then_some(true);
        }
        let name = self.graph.name_of(component);
        let ends = (first.mark..calls.len()).filter(|at| {
            let call = &calls[*at];
            call.component == name && is_the_end(calls, *at)
        });
        // One without an object leaves without a call.
        let had_no_object = left.iter().filter(|it| {
            let object = object_of(&calls[..it.mark], name);
            object.is_none() && self.has_come(component, it.mark, calls)
        });
        match ends.count() + had_no_object.count() {
            0 => Some(false),
            many if many >= left.len() => Some(true),
            _ => None,
        }
    }

    /// Each removal of the component that no rest before this one has settled.
    fn left_since(&self, component: usize) -> impl Iterator<Item = &Left> {
        let left = self.snapshots.left.iter();
        left.filter(move |it| it.component == component && !it.is_settled)
    }

    /// Whether a removal of the component was sent before this call, and no rest before this one
    /// has settled it.
    pub fn was_to_leave(&self, component: usize, at: usize) -> bool {
        self.left_since(component).any(|left| left.mark <= at)
    }

    /// What the next lines find, after the checks of a rest.
    pub(super) fn remembers_the_rest(&mut self, seen: &Seen) {
        // Each switch was right.
        self.snapshots.lose_their_switch.clear();
        for left in &mut self.snapshots.left {
            // A removal that is kept can still be undone.
            let is_kept = !self.there[left.component] && seen.infos[left.component].is_some();
            left.is_settled |= !is_kept;
        }
        // Finding 25 gave these another object, and no rest has seen it run.
        for (reader, _) in &self.since.live_with_a_sender {
            self.snapshots.have_run.remove(reader);
        }
        for reader in self.graph.all().filter(|it| self.there[*it]) {
            let senders = self.graph.reads(reader).iter().copied();
            let senders = senders.filter(|it| self.there[*it]);
            let (reads, not): (Vec<_>, Vec<_>) =
                senders.partition(|it| seen.has_a_place(self.graph, reader, *it));
            if !reads.is_empty() && not.is_empty() {
                self.snapshots.have_run.insert(reader);
            }
            for sender in reads {
                self.snapshots.came_too_early.remove(&(reader, sender));
                if let Some(never) = self.snapshots.never_read.get_mut(&reader) {
                    never.remove(&sender);
                }
            }
        }
    }

    /// What the components that come with a change, which was sent at this number of calls, mean for
    /// their readers and for themselves.
    pub(super) fn begin_again(&mut self, came: &[(usize, Edit)], mark: usize) {
        let mut again = BTreeSet::new();
        for (component, _) in came {
            if let Some(id) = self.snapshots.ids[*component].clone() {
                self.snapshots.came_first.entry(id).or_insert(mark);
            }
            for reader in self.graph.readers(*component) {
                if !self.snapshots.have_run.contains(&reader) {
                    let early = (reader, *component);
                    self.snapshots.came_too_early.insert(early, mark);
                }
                again.insert(reader);
            }
            again.insert(*component);
            let senders = self.graph.reads(*component).iter().copied();
            let away = senders.filter(|it| !self.there[*it]).collect();
            self.snapshots.never_read.insert(*component, away);
        }
        self.snapshots.have_run.retain(|it| !again.contains(it));
    }

    /// Whether a sender came since the last rest when the reader had not run since another one
    /// came. Finding 16 gives it a new object then.
    pub fn had_not_run(&self, reader: usize) -> bool {
        let mut early = self.snapshots.came_too_early.iter();
        early.any(|((it, _), mark)| *it == reader && *mark >= self.since.mark)
    }

    /// Whether such a sender came, and the reader has not read it since.
    pub fn has_not_read(&self, reader: usize, sender: usize) -> bool {
        let early = &self.snapshots.came_too_early;
        early.contains_key(&(reader, sender)) && !self.has_never_read(reader, sender)
    }

    /// Whether the reader came while this sender was away, and has never read it.
    pub fn has_never_read(&self, reader: usize, sender: usize) -> bool {
        let never = self.snapshots.never_read.get(&reader);
        never.is_some_and(|never| never.contains(&sender))
    }

    /// Whether the component is back with its ID, and its creation failed since.
    pub(super) async fn is_back_and_not_built(&self, component: usize) -> Checked<bool> {
        let id = self.snapshots.ids[component].as_ref();
        let has_left = self.snapshots.left.iter().any(|it| Some(&it.id) == id);
        let info = self.info(component).await?;
        let not_built = [LifecycleState::CreationFailed, LifecycleState::Creating];
        Ok(has_left && info.is_some_and(|it| not_built.contains(&it.state)))
    }

    pub async fn export(&self) -> Checked<GraphDefinition> {
        let core = self.test.core();
        read(core.export_definition(ExportOptions::exact()).await)
    }

    pub(super) async fn save(&mut self, number: usize) -> Checked {
        let name = format!("s{number}");
        let what = format!("the save of `{name}`");
        let save = self.test.core().save_snapshot(&name);
        let answer = Self::at_once(&mut self.notes, "unit 24", what, save).await?;
        if let Err(error) = answer {
            return finding("unit 24", format!("`{name}` is not saved: {error}"));
        }
        let saved = Saved {
            there: self.there.clone(),
            settings: self.settings.clone(),
            ids: self.snapshots.ids.clone(),
            export: self.export().await?,
        };
        self.snapshots.saved.insert(number, saved);
        self.reached.saw("a saved snapshot");
        Ok(())
    }

    pub(super) async fn apply_snapshot(&mut self, number: usize) -> Checked {
        // The search for a shorter script can take the save away.
        let Some(saved) = self.snapshots.saved.get(&number) else {
            return Ok(());
        };
        let (there, ids, export) = (saved.there.clone(), saved.ids.clone(), saved.export.clone());
        let mut settings = self.settings.clone();
        for component in self.graph.all().filter(|it| there[*it]) {
            settings[component] = saved.settings[component];
        }
        let edits = self.edits_to(&there, &settings, Some(&ids));
        let mark = self.scripts.mark();
        let request = Request::snapshot(format!("s{number}"));
        self.carry_out(request, &edits, settings, mark, true)
            .await?;
        self.reached.saw("an applied snapshot");
        for (component, edit) in edits {
            let (Edit::Add | Edit::Another, Some(id)) = (edit, &ids[component]) else {
                continue;
            };
            let id = id.clone();
            self.snapshots.returns.push(Return { id, mark });
            self.reached.saw("a component that came back with its ID");
        }
        let now = self.export().await?;
        match now == export {
            true => Ok(()),
            false => {
                let read = format!("after the snapshot s{number}: {}", differ(&export, &now));
                finding("unit 10, 24, 25", read)
            }
        }
    }

    /// A full definition with everything that is to be there after these edits. It gives no ID.
    pub(super) async fn define(&mut self, edits: &[(usize, Edit)]) -> Checked {
        let settings = self.settings_after(edits);
        let mut there = self.there.clone();
        for (component, edit) in edits {
            there[*component] = *edit != Edit::Remove;
        }
        let here = self.graph.all().filter(|it| there[*it]);
        let entries = here.map(|it| (it, self.graph.entry(it, settings[it])));
        let definition = read(GraphDefinition::from_yaml(&self.graph.yaml(entries)))?;
        let edits = self.edits_to(&there, &settings, None);
        let mark = self.scripts.mark();
        let request = Request::replace(definition);
        self.carry_out(request, &edits, settings, mark, false)
            .await?;
        self.reached.saw("a full definition");
        Ok(())
    }

    /// The edits that lead from what is there to this. A definition without IDs keeps the ID of
    /// each component whose kind stays.
    fn edits_to(
        &self,
        there: &[bool],
        settings: &[Settings],
        ids: Option<&[Option<ComponentId>]>,
    ) -> Vec<(usize, Edit)> {
        let edit = |component: usize| {
            let (was, is) = (self.settings[component], settings[component]);
            let has_its_id = ids.is_none_or(|ids| ids[component] == self.snapshots.ids[component]);
            let entry = |settings| self.graph.entry(component, settings);
            Some(match (self.there[component], there[component]) {
                (false, false) => return None,
                (true, false) => Edit::Remove,
                (false, true) => Edit::Add,
                _ if was.is_other != is.is_other || !has_its_id => Edit::Another,
                _ if entry(was) == entry(is) => return None,
                _ if was.setting != is.setting => Edit::Setting,
                _ if was.kept != is.kept => Edit::Kept,
                _ => Edit::Live,
            })
        };
        let all = self.graph.all();
        all.filter_map(|it| Some((it, edit(it)?))).collect()
    }

    /// Sends a whole configuration that has no fault (T1).
    async fn carry_out(
        &mut self,
        request: Request,
        edits: &[(usize, Edit)],
        settings: Vec<Settings>,
        mark: usize,
        is_snapshot: bool,
    ) -> Checked {
        let kinds: Vec<_> = self.settings.iter().map(|it| it.is_other).collect();
        let answer = self.applied(request).await?;
        if answer.is_err() {
            return finding("T1", format!("a whole configuration: {answer:?}"));
        }
        self.accepted(edits, settings, mark, is_snapshot)?;
        for (component, edit) in edits {
            if *edit == Edit::Another {
                let what = match kinds[*component] == self.settings[*component].is_other {
                    true => "another component of the same kind under a name",
                    false => "another kind under a name",
                };
                self.reached.saw(what);
            }
        }
        Ok(())
    }
}

/// The entries that are not the same.
fn differ(was: &GraphDefinition, is: &GraphDefinition) -> String {
    let json = |it: &GraphDefinition| serde_json::to_value(it).unwrap_or_default();
    let (was, is) = (json(was), json(is));
    let mut read = Vec::new();
    for section in ["sources", "continuousModels", "reactions"] {
        let entries = [&was, &is].map(|it| it[section].as_object());
        let names = entries.into_iter().flatten().flat_map(|it| it.keys());
        for name in names.collect::<BTreeSet<_>>() {
            let (was, is) = (&was[section][name], &is[section][name]);
            if was != is {
                read.push(format!("`{name}` was {was} and is {is}"));
            }
        }
    }
    match read.is_empty() {
        true => format!("{was} is now {is}"),
        false => read.join("; "),
    }
}
