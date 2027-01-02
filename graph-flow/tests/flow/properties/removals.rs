// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The properties and the witnesses of a removal, and of a change that stops a component at once
//! (P5, G4, G5), with what the models keep for them. They ask more of the states than a report
//! has ([`Says`]). A recorded run says that, and so does the graph of the random scripts.

use super::*;

/// What the states say of a component beside its report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Says {
    /// P5: its removal has begun. The model's `isRemoved`.
    pub(crate) removed: bool,
    /// It runs, is starting or is paused. The model's `isActive`.
    pub(crate) active: bool,
    pub(crate) blocked: bool,
    /// G4: the model's `isAtPause`.
    pub(crate) paused: bool,
    /// A change that says stop has stopped it.
    pub(crate) aborts: bool,
    /// Its `stop` has failed for good.
    pub(crate) stalled: bool,
    /// It, or one before it, was stopped for an update and works again soon.
    pub(crate) on_its_way: bool,
    /// A failure, a change that says stop, a person or a shutdown has ended its work.
    pub(crate) excused: bool,
    /// P5: it does not restart completely while one after it works for a removal.
    pub(crate) restart_waits: bool,
    /// Before the last step of a state it was starting. Only the random scripts say it.
    pub(crate) was_starting: bool,
    /// The same, and it was paused.
    pub(crate) was_paused: bool,
}

/// How far a reader was on a connection when a change stopped it at once: the epoch of the
/// sender, and how many of its records the reader had processed. The model's `cut`.
pub(crate) type Cut = Option<(u64, u64)>;

impl JointSeen<'_> {
    fn says(&self, c: usize) -> Says {
        self.around.says[c]
    }

    /// The sender and the reader of a connection.
    fn of(&self, k: usize) -> (usize, usize) {
        let link = &self.v().s.links[k];
        (link.sender, link.reader)
    }

    fn every(&self, test: impl Fn(usize) -> bool) -> bool {
        self.v().connections().all(test)
    }

    fn exists(&self, test: impl Fn(usize) -> bool) -> bool {
        self.v().connections().any(test)
    }

    fn senders(&self, c: usize) -> impl Iterator<Item = usize> + '_ {
        self.v().s.senders[c].iter().copied()
    }

    fn is_out(&self, c: usize) -> bool {
        self.lifecycle(c) == Lifecycle::NotInGraph
    }

    /// The Graph Time of a record that the reader of a connection has in its buffer.
    fn logged_at(&self, k: usize, number: u64) -> Option<u64> {
        let record = self.v().record_of(k, number)?;
        Some(record.graph_time)
    }

    /// The reader has its place, and has still a record to process there.
    fn has_more(&self, k: usize) -> bool {
        self.v().placed(k) && self.v().r(k).done < self.v().end_of(k)
    }

    /// The reader has had its place on this beginning of the sender since it was stopped at once.
    fn was_cut(&self, k: usize) -> bool {
        let (sender, _) = self.of(k);
        self.around.cut[k].is_some_and(|(epoch, _)| epoch == self.epoch(sender))
    }

    fn is_given_up(&self, c: usize) -> bool {
        self.says(c).removed && self.says(c).stalled && self.stops(c)
    }

    /// A reader that has not begun when its sender leaves still holds its own readers (G5).
    fn is_leaving_or_gone(&self, c: usize) -> bool {
        let goes = |d: usize| self.says(d).removed || self.is_out(d);
        goes(c) || (self.v().c(c).phase == Phase::Ready && self.senders(c).any(goes))
    }

    fn has_left(&self, c: usize) -> bool {
        let without = !self.has_object(c) || self.joints[c].object.is_none();
        self.says(c).removed || (self.v().c(c).leaves && without)
    }

    pub(crate) fn leaves_for_good(&self, c: usize) -> bool {
        let state = self.v().c(c);
        let a_sender_leaves = || self.senders(c).any(|d| self.has_left(d));
        !self.says(c).paused
            && (self.has_left(c)
                || (state.phase == Phase::Ready && a_sender_leaves())
                || (state.leaves && self.v().has_lost(c)))
    }

    /// The model's `cutAfter`: before the flow follows a component, with what it has to do.
    /// `begins_again`: the component gets or loses its object, or its error ends.
    pub(crate) fn cut_after(
        &self,
        c: usize,
        flow: Option<Command>,
        begins_again: bool,
    ) -> Vec<Cut> {
        let at_once = self.lifecycle(c) == (Lifecycle::Stopping { abort: true });
        let cuts = flow.is_some() && at_once && self.says(c).aborts;
        let after = |k: usize| {
            let (sender, reader) = self.of(k);
            if reader != c {
                self.around.cut[k]
            } else if flow == Some(Command::Start) || begins_again {
                None
            } else if cuts && self.v().placed(k) && self.v().c(c).phase == Phase::Ready {
                Some((self.epoch(sender), self.v().r(k).done))
            } else {
                self.around.cut[k]
            }
        };
        self.v().connections().map(after).collect()
    }

    // ---- What a component still owes for a removal

    fn is_excused(&self, c: usize) -> bool {
        let says = self.says(c);
        says.excused
            || self.is_given_up(c)
            || (says.stalled && self.v().has_lost(c))
            || !self.around.on[c]
            || self.v().in_error(c)
    }

    fn works_for_a_removal(&self, k: usize) -> bool {
        let (sender, reader) = self.of(k);
        let works = self.switch(reader) == Switch::On || self.around.at_pause.contains(&reader);
        (self.says(sender).removed || self.says(reader).removed)
            && works
            && (self.says(reader).active || self.stops(reader))
            && self.v().c(reader).phase == Phase::Ready
            && !self.v().has_lost(reader)
            && !self.is_excused(reader)
    }

    fn has_ended(&self, c: usize) -> bool {
        self.switch(c) == Switch::Off && !self.says(c).paused
    }

    fn ceased_by_itself(&self, d: usize) -> Option<u64> {
        let for_a_removal = self.is_leaving_or_gone(d) && self.has_ended(d);
        let since = self.v().c(d).since;
        since.filter(|_| !for_a_removal && !self.says(d).on_its_way)
    }

    /// A reader that waits already for one sender stays where it is while another one has ceased
    /// by itself (S2).
    fn is_processed(&self, k: usize) -> bool {
        let (sender, reader) = self.of(k);
        let (done, all) = (self.v().r(k).done, self.around.owed_all.contains(&k));
        let told = self.v().c(reader).drain_at;
        let told = (!all && told != 0).then_some(told);
        let ceased = self.senders(reader);
        let ceased: Vec<u64> = ceased.filter_map(|d| self.ceased_by_itself(d)).collect();
        let stays_held =
            self.v().c(reader).held && !ceased.is_empty() && self.senders(reader).count() > 1;
        let next = self.logged_at(k, done + 1);
        let held = |limit: u64| next.is_some_and(|at| at >= limit);
        self.v().placed(k)
            && (!all || self.switch(sender) == Switch::Off)
            && (stays_held
                || done == self.v().end_of(k)
                || ceased.into_iter().chain(told).any(held))
    }

    pub(crate) fn owed_now(&self) -> BTreeSet<usize> {
        let owes = |k: &usize| {
            let (_, reader) = self.of(*k);
            (self.around.owed.contains(k) || self.works_for_a_removal(*k))
                && !self.is_excused(reader)
                && !(self.has_ended(reader) && self.is_processed(*k))
        };
        self.v().connections().filter(owes).collect()
    }

    pub(crate) fn owed_all_now(&self) -> BTreeSet<usize> {
        let mut all = self.owed_now();
        all.retain(|k| {
            let (sender, _) = self.of(*k);
            self.around.owed_all.contains(k)
                || (self.says(sender).removed && self.works_for_a_removal(*k))
        });
        all
    }
}

// ---- The properties

/// The model says it where nothing else stops a reader.
pub(super) fn a_reader_gets_all_that_a_removed_sender_sent(j: &JointSeen) -> bool {
    let logged = j.seen.log.is_some();
    let holds = |k: usize| {
        let (sender, reader) = j.of(k);
        let gone = j.is_out(sender) || (!logged && j.is_given_up(sender));
        let cut = !logged && j.around.cut[k].is_some();
        let nobody_else = |s: usize| j.is_leaving_or_gone(s) || j.v().c(s).since.is_none();
        let waits = gone && j.says(reader).blocked && j.v().placed(k) && !cut;
        !(waits && j.senders(reader).all(nobody_else)) || j.v().r(k).done == j.v().end_of(k)
    };
    !j.around.in_step || (logged && j.around.crashes > 0) || j.every(holds)
}

/// The same.
pub(super) fn a_reader_is_not_too_slow_for_a_removed_sender(j: &JointSeen) -> bool {
    !j.around.in_step || j.all(|c| !j.says(c).blocked || !j.v().in_error(c))
}

pub(super) fn a_component_that_stops_at_once_processes_nothing_more(j: &JointSeen) -> bool {
    let done = |k: usize| j.around.cut[k].map(|(_, done)| done);
    j.every(|k| !j.was_cut(k) || done(k) == Some(j.v().r(k).done))
}

pub(super) fn a_component_that_stops_at_once_keeps_its_place(j: &JointSeen) -> bool {
    j.every(|k| !j.was_cut(k) || j.v().placed(k) || j.v().r(k).in_error)
}

pub(super) fn nothing_is_taken_from_a_sender_that_is_given_up(j: &JointSeen) -> bool {
    !j.around.in_step || j.all(|c| !j.is_given_up(c) || j.switch(c) == Switch::Off)
}

pub(super) fn a_reader_finishes_the_output_of_each_removed_sender(j: &JointSeen) -> bool {
    let all = |k: &usize| j.around.owed_all.contains(k);
    let mut owed = j.owed_now().into_iter().filter(all);
    !j.around.in_step || !owed.any(|k| j.has_ended(j.of(k).1))
}

pub(super) fn a_removed_component_finishes_what_waits_for_it(j: &JointSeen) -> bool {
    let not_all = |k: &usize| !j.around.owed_all.contains(k);
    let mut owed = j.owed_now().into_iter().filter(not_all);
    !j.around.in_step || !owed.any(|k| j.has_ended(j.of(k).1))
}

pub(super) fn a_paused_component_holds_its_readers(j: &JointSeen) -> bool {
    let holds = |k: usize| {
        let (sender, reader) = j.of(k);
        let since = j.v().c(sender).since;
        !j.says(sender).paused || since.is_some_and(|since| j.v().noticed(reader) <= since)
    };
    !j.around.in_step || j.every(holds)
}

// ---- The witnesses

pub(super) fn no_reader_takes_what_is_sent_during_a_removal(j: &JointSeen) -> bool {
    let takes = |k: usize| {
        let (sender, reader) = j.of(k);
        let (reading, told) = (j.v().r(k), j.v().c(sender).drain_at);
        j.says(sender).removed
            && j.stops(sender)
            && j.switch(sender) == Switch::Draining
            && j.runs(reader)
            && j.v().placed(k)
            && reading.done < reading.read
            && j.logged_at(k, reading.read).is_some_and(|at| at >= told)
    };
    !(j.around.in_step && j.exists(takes))
}

/// The sender of `k` leaves and has ceased, and its reader has taken a record that the sender of
/// `i` logged after that.
fn goes_on_after(j: &JointSeen, k: usize, i: usize) -> bool {
    let ((sender, reader), (_, other)) = (j.of(k), j.of(i));
    let (reading, since) = (j.v().r(i), j.v().c(sender).since);
    reader == other
        && j.is_leaving_or_gone(sender)
        && j.switch(sender) == Switch::Off
        && j.v().placed(i)
        && reading.done < reading.read
        && j.logged_at(i, reading.read) >= since
}

pub(super) fn no_reader_goes_on_after_one_of_its_senders(j: &JointSeen) -> bool {
    let leaves = |i: usize| j.is_leaving_or_gone(j.of(i).0);
    !(j.around.in_step && j.exists(|k| j.exists(|i| leaves(i) && goes_on_after(j, k, i))))
}

pub(super) fn no_reader_goes_on_with_a_sender_that_stays(j: &JointSeen) -> bool {
    let stays = |i: usize| !j.is_leaving_or_gone(j.of(i).0);
    !(j.around.in_step && j.exists(|k| j.exists(|i| stays(i) && goes_on_after(j, k, i))))
}

pub(super) fn no_reader_goes_on_beside_one_that_lost_its_sender(j: &JointSeen) -> bool {
    let stays = |k: usize| {
        let (sender, _) = j.of(k);
        !j.says(sender).removed && !j.is_out(sender) && j.is_leaving_or_gone(sender)
    };
    !(j.around.in_step && j.exists(|k| stays(k) && j.exists(|i| goes_on_after(j, k, i))))
}

/// The sender is in the graph again and has no object yet. The model asks for its state Creating.
pub(super) fn no_stop_is_tried_again_before_the_new_object(j: &JointSeen) -> bool {
    let tried_again = |k: usize| {
        let (sender, reader) = j.of(k);
        let is_back = !j.is_out(sender) && !j.says(sender).removed && !j.has_object(sender);
        is_back
            && j.stops(reader)
            && !j.says(reader).stalled
            && j.switch(reader) == Switch::Draining
            && j.has_more(k)
    };
    !(j.around.in_step && j.around.requests == Some(2) && j.exists(tried_again))
}

pub(super) fn no_component_leaves_from_its_pause(j: &JointSeen) -> bool {
    let leaves = |k: usize| {
        let (sender, reader) = j.of(k);
        let says = j.says(sender);
        let finishes = says.active || (j.stops(sender) && !says.stalled && !says.aborts);
        says.removed && finishes && j.says(reader).removed && j.says(reader).paused
    };
    !(j.around.in_step && j.exists(|k| leaves(k) && j.has_more(k)))
}

pub(super) fn no_record_is_lost_with_a_sender_that_stops_at_once(j: &JointSeen) -> bool {
    let lost = |k: usize| {
        let (sender, reader) = j.of(k);
        j.is_out(sender) && j.says(reader).blocked && j.was_cut(k) && j.has_more(k)
    };
    !(j.around.in_step && j.exists(lost))
}

pub(super) fn no_component_leaves_with_a_record_to_process(j: &JointSeen) -> bool {
    let leaves = |k: usize| {
        let says = j.says(j.of(k).1);
        says.removed && says.aborts && j.has_more(k)
    };
    !(j.around.in_step && j.exists(leaves))
}

pub(super) fn no_paused_component_finishes(j: &JointSeen) -> bool {
    let finishes = |k: usize| {
        let (_, reader) = j.of(k);
        let says = j.says(reader);
        says.removed && says.was_paused && j.switch(reader) == Switch::Draining && j.has_more(k)
    };
    !(j.around.in_step && j.exists(finishes))
}

pub(super) fn no_component_leaves_switched_off(j: &JointSeen) -> bool {
    let leaves = |k: usize| {
        let (_, reader) = j.of(k);
        let off = !j.around.on[reader] && j.switch(reader) == Switch::Off;
        j.says(reader).removed && j.stops(reader) && off && j.has_more(k)
    };
    !(j.around.in_step && j.exists(leaves))
}

pub(super) fn no_record_waits_at_the_other_sender(j: &JointSeen) -> bool {
    let gone = |k: usize| j.is_out(j.of(k).0) && j.says(j.of(k).1).blocked;
    let waits = |k: usize, i: usize| {
        let ((_, reader), (sender, other)) = (j.of(k), j.of(i));
        reader == other && j.runs(sender) && j.was_cut(i) && j.has_more(i)
    };
    !(j.around.in_step && j.exists(|k| gone(k) && j.exists(|i| waits(k, i))))
}

pub(super) fn no_sender_is_given_up_with_a_record_to_process(j: &JointSeen) -> bool {
    !(j.around.in_step && j.exists(|k| j.is_given_up(j.of(k).1) && j.has_more(k)))
}

pub(super) fn no_restart_goes_on_where_it_stopped(j: &JointSeen) -> bool {
    let goes_on = |k: usize| {
        let (_, reader) = j.of(k);
        j.runs(reader) && j.says(reader).was_starting && j.was_cut(k) && j.has_more(k)
    };
    j.around.in_step || !j.exists(goes_on)
}

pub(super) fn no_restart_ends_with_the_switch_off(j: &JointSeen) -> bool {
    let waits = |k: usize| {
        let (_, reader) = j.of(k);
        j.runs(reader) && !j.around.on[reader] && j.was_cut(k) && j.has_more(k)
    };
    !(j.around.in_step && j.exists(waits))
}

pub(super) fn no_crash_ends_the_work_of_a_removed_component(j: &JointSeen) -> bool {
    let ends = |k: usize| {
        let (_, reader) = j.of(k);
        let pending = !j.is_out(reader) && !j.has_object(reader);
        j.says(reader).removed && pending && j.has_more(k)
    };
    !(j.around.in_step && j.around.crashes > 0 && j.exists(ends))
}
