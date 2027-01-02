// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The lines that send a whole configuration: a snapshot is saved, a snapshot is applied, and a
//! full definition. What they change is worked out from what is there and what is to be there.

use std::collections::{BTreeMap, BTreeSet};

use drasi_lib::{
    definition::{ExportOptions, GraphDefinition, GraphDefinitionExt},
    management::Request,
    status::{ComponentInfo, Flow, Problem},
    DrasiError,
};
use drasi_test_graph::{
    prelude::{ComponentId, Data},
    Call, Hook, With,
};

use super::{finding, read, Arm, Asked, Checked, Ended, Run, Seen};
use crate::{
    graphs::Settings,
    objects::{has_worked, is_the_end, object_of, objects},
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
    /// The number of calls when its removal was sent.
    mark: usize,
    /// The number of calls at the rest that has shown whether the removal was carried out, or at the
    /// end of its process.
    settled: Option<usize>,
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
    /// The switch that the user set, by the ID of the component (G3).
    pub(super) switches: BTreeMap<ComponentId, Flow>,
    /// Whether the user wants a component to run, as if none had left since the last rest.
    pub(super) wanted: BTreeMap<usize, Option<bool>>,
    /// The readers that have run since one of their senders last came. Another one begins again with
    /// all its inputs, and has no place at any (B6, P5).
    pub have_run: BTreeSet<usize>,
}

impl Snapshots {
    /// The next process carries each removal out that had not ended at this number of calls. Returns
    /// who leaves with it. One that is back with its ID has never left: that process knows the last
    /// configuration only.
    pub(super) fn have_left(&mut self, at: usize) -> BTreeSet<ComponentId> {
        let ids = &self.ids;
        let left = self.left.iter_mut().filter(|left| left.settled.is_none());
        let left = left.filter_map(|left| {
            left.settled = Some(at);
            (ids[left.component].as_ref() != Some(&left.id)).then(|| left.id.clone())
        });
        left.collect()
    }
}

impl Run<'_> {
    /// Reads the ID of each component from its entry, which has the kind that was sent.
    pub(super) fn ids_of_the_entries(&self) -> Checked<Vec<Option<ComponentId>>> {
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
        self.graph.all().map(id_of).collect()
    }

    /// Unit 10: the configuration has the IDs that the journal of its last change has.
    pub(super) fn has_the_ids(&self) -> Checked {
        let (ids, known) = (self.ids_of_the_entries()?, &self.snapshots.ids);
        match ids == *known {
            true => Ok(()),
            false => finding(
                "unit 10",
                format!("the IDs are {ids:?}, and were {known:?}"),
            ),
        }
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

    pub(super) fn leaves(&mut self, component: usize, mark: usize) {
        self.left_with(component, self.snapshots.ids[component].clone(), mark);
    }

    pub(super) fn left_with(&mut self, component: usize, id: Option<ComponentId>, mark: usize) {
        let left = id.map(|id| Left {
            component,
            id,
            mark,
            settled: None,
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

    /// An accepted start or stop. `is_for_it`: no other component has its name still.
    pub(super) fn wants(&mut self, component: usize, to_run: bool, is_for_it: bool) {
        self.to_run[component] = is_for_it.then_some(to_run);
        self.snapshots.wanted.insert(component, Some(to_run));
    }

    /// G3: a command is for the component that is in the graph, also while another one waits for
    /// its name. `had` is the ID that was there before the command.
    pub async fn sets_the_switch(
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
            self.flow[component] = flow;
            // One that came between the look and the command has its switch too, and so has the one
            // that an open change brings.
            let comes = { self.open.as_ref() }.and_then(|open| open.ids[component].clone());
            self.snapshots
                .switches
                .extend(id.or(comes).map(|id| (id, flow)));
        } else if let Some(info) = has.filter(|info| Some(&info.id) == id.as_ref()) {
            // It came meanwhile, so the graph says whose switch it was.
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
            self.flow[*component] = set.copied().unwrap_or(Flow::On);
        }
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
            let to_run = match self.has_left(component, &calls) {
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
    /// nothing shows it: some were and some not, or it is a query, which shows no call, and its
    /// change can have waited for a clean-up that failed and can pass. One that failed for good
    /// holds nothing back (T3).
    fn has_left(&self, component: usize, calls: &[Call]) -> Option<bool> {
        let left: Vec<&Left> = self.left_since(component).collect();
        let Some(first) = left.first() else {
            return Some(false);
        };
        if !self.graph.is_scripted(component) {
            let can_wait = |arm: &Arm| {
                let is_clean_up = matches!(arm.hook, Hook::Stop | Hook::Dispose);
                is_clean_up && arm.how == Fails::CanPass
            };
            let mut arms = self.arms.iter().filter(|arm| can_wait(arm));
            let has_waited = arms.any(|arm| arm.fired(self.graph, calls).is_some());
            return (!has_waited).then_some(true);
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
        left.filter(move |it| it.component == component && it.settled.is_none())
    }

    /// Whether a removal of the component was sent before this call, and no rest before this one
    /// has settled it.
    pub fn was_to_leave(&self, component: usize, at: usize) -> bool {
        self.left_since(component).any(|left| left.mark <= at)
    }

    /// P10: whether this object was never started, and was built when a removed component had none
    /// that could erase what it has left: it could not be built, or its process had ended.
    pub fn is_built_to_erase(&self, calls: &[Call], component: usize, at: usize) -> bool {
        let name = self.graph.name_of(component);
        let its = |it: &usize| calls[*it].object == calls[at].object;
        let built = (0..at)
            .filter(its)
            .find(|it| calls[*it].hook == Hook::Build);
        let is_started = (0..at).filter(its).any(|it| calls[it].hook == Hook::Start);
        let Some(built) = built.filter(|_| !is_started) else {
            return false;
        };
        let mut left = { self.snapshots.left.iter() }
            .filter(|left| left.component == component && left.mark <= built);
        let has_one = |at: usize| {
            let before = &calls[..at];
            let mut objects = objects(before, name, |_| true).into_iter();
            objects.any(|it| has_worked(before, it))
        };
        left.any(|left| {
            // When no other one came after this removal, an object that is there is its own.
            let mut later = { self.since.changes.iter() }.filter(|it| it.mark >= left.mark);
            let another_came = later.any(|it| {
                let comes = |edit: &Edit| matches!(edit, Edit::Add | Edit::Another);
                it.edits
                    .iter()
                    .any(|(it, edit)| *it == component && comes(edit))
            });
            let had_one = has_one(left.mark) || !another_came && has_one(built);
            // The one that leaves can have got its object after that, and this has erased then.
            let is_erased = calls[left.mark..built].iter().any(|call| {
                call.component == name && call.succeeded && call.with == With::Dispose(Data::Erase)
            });
            let is_open_at = |at: usize| left.settled.is_none_or(|settled| at <= settled);
            let has_ended = |it: &Ended| left.mark <= it.at && it.at <= built && is_open_at(it.at);
            !had_one && !is_erased && is_open_at(built)
                || self.processes.ended.iter().any(has_ended)
        })
    }

    /// Whether the component that was to leave is in the configuration again, with its ID.
    pub fn is_back_with_its_id(&self, component: usize) -> bool {
        let id = self.snapshots.ids[component].as_ref();
        let mut left = self.snapshots.left.iter();
        self.there[component]
            && left.any(|left| left.component == component && Some(&left.id) == id)
    }

    /// What the next lines find, after the checks of a rest.
    pub(super) fn remembers_the_rest(&mut self, seen: &Seen) {
        for left in &mut self.snapshots.left {
            // A removal that is kept can still be undone.
            let is_kept = !self.there[left.component] && seen.infos[left.component].is_some();
            if !is_kept {
                left.settled.get_or_insert(seen.calls.len());
            }
        }
        for reader in self.graph.all().filter(|it| self.there[*it]) {
            let senders = self.graph.reads(reader).iter();
            let mut places = senders
                .filter(|it| self.there[**it])
                .map(|it| seen.place(self.graph, reader, *it).is_some())
                .peekable();
            if places.peek().is_some() && places.all(|has_one| has_one) {
                self.snapshots.have_run.insert(reader);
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
            again.extend(self.graph.readers(*component));
            again.insert(*component);
        }
        self.snapshots.have_run.retain(|it| !again.contains(it));
    }

    pub async fn export(&self) -> Checked<GraphDefinition> {
        let core = self.test.core();
        read(core.export_definition(ExportOptions::exact()).await)
    }

    pub(super) async fn save(&mut self, number: usize) -> Checked {
        let name = format!("s{number}");
        let what = format!("the save of `{name}`");
        let save = self.test.core().save_snapshot(&name);
        let answer = Self::at_once(&mut self.waits, "unit 24", what, save).await?;
        let summary = match answer {
            Ok(summary) => summary,
            Err(error) => {
                return finding("unit 24", format!("`{name}` is not saved: {error}"));
            }
        };
        let saved = match &self.open {
            // It has the accepted configuration, also while its change is open.
            Some(open) if open.revision == summary.revision => {
                let core = self.test.core();
                let export = core.export_snapshot(&name, ExportOptions::exact());
                Saved {
                    there: open.ids.iter().map(Option::is_some).collect(),
                    settings: open.settings.clone(),
                    ids: open.ids.clone(),
                    export: read(export.await)?,
                }
            }
            _ => {
                self.looks_at_the_open_change().await?;
                Saved {
                    there: self.there.clone(),
                    settings: self.settings.clone(),
                    ids: self.snapshots.ids.clone(),
                    export: self.export().await?,
                }
            }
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
        let asked = Asked {
            edits: self.edits_to(&there, &settings, Some(&ids)),
            settings,
            there: there.into_iter().map(Some).collect(),
            snapshot: Some((ids, export)),
        };
        let request = Request::snapshot(format!("s{number}"));
        if self.carry_out(request, asked).await? {
            self.reached.saw("an applied snapshot");
        }
        Ok(())
    }

    /// A snapshot that was sent at this number of calls brings a component back.
    pub(super) fn comes_back_with(&mut self, id: ComponentId, mark: usize) {
        self.processes.may_have_kept(&id);
        self.snapshots.returns.push(Return { id, mark });
        self.reached.saw("a component that came back with its ID");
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
        let text = self.graph.whole_yaml(entries);
        let definition = read(GraphDefinition::from_yaml(&text))?;
        let asked = Asked {
            edits: self.edits_to(&there, &settings, None),
            settings,
            there: there.into_iter().map(Some).collect(),
            snapshot: None,
        };
        if self.carry_out(Request::replace(definition), asked).await? {
            self.reached.saw("a full definition");
        }
        Ok(())
    }

    /// The edits that lead from what is there to this. A definition without IDs keeps the ID of
    /// each component whose kind stays.
    pub(super) fn edits_to(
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

    /// Sends a whole configuration that has no fault (T1). False when it is refused: for a change
    /// that is open, or because it is all or nothing and puts another component under a name.
    async fn carry_out(&mut self, request: Request, asked: Asked) -> Checked<bool> {
        let is_whole = self.how.all_or_nothing.is_some();
        let has_another = asked.edits.iter().any(|(_, edit)| *edit == Edit::Another);
        let sent = self.is_to_send(&asked).await?;
        let answer = self.applied(request).await?;
        let outcome = match answer {
            Err(DrasiError::ChangeInProgress { .. }) if sent.was_open => return Ok(false),
            Err(DrasiError::Refused(refused)) if is_whole && (has_another || sent.was_open) => {
                self.names_another(&refused)?;
                return Ok(false);
            }
            Ok(outcome) if !is_whole || !has_another || sent.was_open => outcome,
            answer => return finding("T1", format!("a whole configuration: {answer:?}")),
        };
        Box::pin(self.takes(&outcome.change, asked, sent)).await?;
        Ok(true)
    }
}

/// The entries that are not the same.
pub(super) fn differ(was: &GraphDefinition, is: &GraphDefinition) -> String {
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
