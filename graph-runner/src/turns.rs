// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! L2: who waits for a place on the line of a logged graph gets it in the order in which it came.
//! A component has one number, also a source that pushes a hundred records side by side.
//!
//! A number lives only as long as its wait: [`AtTheLine`] and [`InTheQueue`] give it back wherever
//! that ends, so nobody waits for a step that was cut or for a push that was dropped. But who is
//! first may not come. The author of a source can leave one push and wait for a later one, and a
//! driver that blocks its thread in `run` blocks the steps of its component too. So the line passes
//! over who does not come, and he gets a new number when he looks again.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

use drasi_graph_flow::ComponentId as Place;
use tokio::sync::Notify;

use crate::shared::Shared;

/// What somebody waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Waits {
    /// It looks for its next work, and can do so only while nothing is half done. That takes no
    /// place, so it goes before those who want one: with `stepsBehind` 0 there is no other moment in
    /// which a component can take a record.
    ToLook,
    ForAPlace,
    /// S3: a push that gives a reader one turn goes after everybody else, until it looks again or the
    /// store has answered.
    AfterTheOthers,
}

/// The lower one goes first.
pub(crate) type Number = (Waits, u64);

pub(crate) enum Who {
    /// A step, a notice or the end of a drain.
    Component(Place),
    /// The push that asks for the source with this number.
    Push(u64, Arc<Notify>),
    /// A call of the controller, or the end of the work of a component.
    Call(Arc<Notify>),
}

/// The numbers at the line, and the pushes that have none yet.
#[derive(Default)]
pub(crate) struct Order {
    last: u64,
    waiting: BTreeMap<Number, Who>,
    /// It was told that it is the first, and has not looked since.
    told: Option<Number>,
    /// The pushes of each source that wait, in the order in which they came. One of them asks.
    queues: BTreeMap<u64, VecDeque<Push>>,
}

struct Push {
    turn: Arc<Notify>,
    /// None: it does nothing yet, or the next answer of the store gives it one.
    number: Option<Number>,
    was_told: bool,
    asks: bool,
}

impl Order {
    #[inline]
    pub(crate) fn first(&self) -> Option<(Number, &Who)> {
        let (number, who) = self.waiting.first_key_value()?;
        Some((*number, who))
    }

    /// Nobody waits who goes before this component, which wants a place.
    #[inline]
    pub(crate) fn is_next(&self, at: Place) -> bool {
        let is_it = |who: &Who| matches!(who, Who::Component(it) if *it == at);
        let mut waiting = self.waiting.iter();
        let first = waiting.find(|((waits, _), who)| match waits {
            // That it waited to look is no number for a place.
            Waits::ToLook => !is_it(who),
            Waits::ForAPlace => true,
            Waits::AfterTheOthers => false,
        });
        first.is_none_or(|(_, who)| is_it(who))
    }

    /// The first one, when it does not know that yet.
    #[inline]
    pub(crate) fn one_to_tell(&mut self) -> Option<&Who> {
        let (number, who) = self.waiting.first_key_value()?;
        (self.told.replace(*number) != Some(*number)).then_some(who)
    }

    fn joins(&mut self, waits: Waits, who: Who) -> Number {
        self.last += 1;
        let number = (waits, self.last);
        self.waiting.insert(number, who);
        number
    }

    /// Who waits on for the same after a look keeps its number. One that was passed over gets a new
    /// one.
    pub(crate) fn stays(
        &mut self,
        number: &mut Option<Number>,
        waits: Waits,
        who: impl FnOnce() -> Who,
    ) {
        self.told.take_if(|told| Some(*told) == *number);
        let keeps = |it: Number| it.0 == waits && self.waiting.contains_key(&it);
        if !number.is_some_and(keeps) {
            self.leaves(number);
            *number = Some(self.joins(waits, who()));
        }
    }

    pub(crate) fn leaves(&mut self, number: &mut Option<Number>) {
        if let Some(number) = number.take() {
            self.waiting.remove(&number);
            self.told.take_if(|told| *told == number);
        }
    }

    // ---- The pushes of a source

    #[inline]
    pub(crate) fn has_a_queue(&self, source: u64) -> bool {
        self.queues.contains_key(&source)
    }

    pub(crate) fn queues(&mut self, source: u64, has_room: bool) -> Arc<Notify> {
        let turn = Arc::<Notify>::default();
        self.queues.entry(source).or_default().push_back(Push {
            turn: turn.clone(),
            number: None,
            was_told: false,
            asks: false,
        });
        self.one_asks(source, has_room);
        turn
    }

    /// When nobody asks for the source, the next push that does not know of its turn does. While there
    /// is no room its number can wait for the next answer: a source that pushes side by side has no
    /// more turns than one that waits for each answer.
    fn one_asks(&mut self, source: u64, has_room: bool) {
        let Some(queue) = self.queues.get_mut(&source) else {
            return;
        };
        if !queue.iter().any(|push| push.asks) {
            if let Some(push) = queue.iter_mut().find(|push| !push.was_told) {
                (push.was_told, push.asks) = (true, true);
                push.turn.notify_one();
            }
        }
        if has_room {
            self.each_asker_has_a_number();
        }
    }

    /// The store has answered. A push that went after the others and has not looked since waits like
    /// them from here on: each of them goes before it, so it would never be the first for long enough
    /// to be passed over.
    pub(crate) fn the_store_has_answered(&mut self) {
        while let Some(last) = self.waiting.last_entry() {
            if last.key().0 != Waits::AfterTheOthers {
                break;
            }
            let (number, who) = last.remove_entry();
            self.told.take_if(|told| *told == number);
            if let Who::Push(source, turn) = who {
                if let Some(push) = self.push(source, &turn) {
                    push.number = None;
                }
            }
        }
        self.each_asker_has_a_number();
    }

    /// There is room, or the store has answered.
    fn each_asker_has_a_number(&mut self) {
        let (last, waiting) = (&mut self.last, &mut self.waiting);
        for (source, queue) in &mut self.queues {
            let pushes = queue.iter_mut();
            for push in pushes.filter(|push| push.asks && push.number.is_none()) {
                *last += 1;
                let number = (Waits::ForAPlace, *last);
                push.number = Some(number);
                waiting.insert(number, Who::Push(*source, push.turn.clone()));
            }
        }
    }

    fn push(&mut self, source: u64, turn: &Arc<Notify>) -> Option<&mut Push> {
        let mut queue = self.queues.get_mut(&source)?.iter_mut();
        queue.find(|push| Arc::ptr_eq(&push.turn, turn))
    }

    pub(crate) fn number_of_the_push(&self, source: u64, turn: &Arc<Notify>) -> Option<Number> {
        let mut queue = self.queues.get(&source)?.iter();
        queue.find(|push| Arc::ptr_eq(&push.turn, turn))?.number
    }

    /// It has looked. When it waits for a place it keeps its number. Without room, and when it waits
    /// for the store alone, one that has none gets it with the next answer.
    pub(crate) fn push_waits(
        &mut self,
        source: u64,
        turn: &Arc<Notify>,
        (for_a_place, has_room): (bool, bool),
    ) {
        let Some(push) = self.push(source, turn) else {
            return;
        };
        push.asks = true;
        let number = push.number;
        let went_last = number.is_some_and(|(waits, _)| waits == Waits::AfterTheOthers);
        if !for_a_place || went_last {
            self.gives_up_its_number(source, turn);
        }
        if !for_a_place {
            return;
        }
        self.told.take_if(|told| Some(*told) == number);
        if has_room {
            self.each_asker_has_a_number();
        }
    }

    pub(crate) fn goes_last(&mut self, source: u64, turn: &Arc<Notify>) {
        self.gives_up_its_number(source, turn);
        let number = self.joins(Waits::AfterTheOthers, Who::Push(source, turn.clone()));
        match self.push(source, turn) {
            Some(push) => push.number = Some(number),
            None => self.leaves(&mut Some(number)),
        }
    }

    fn gives_up_its_number(&mut self, source: u64, turn: &Arc<Notify>) {
        let number = self.push(source, turn).and_then(|push| push.number.take());
        self.leaves(&mut { number });
    }

    pub(crate) fn leaves_the_queue(&mut self, source: u64, turn: &Arc<Notify>, has_room: bool) {
        let Some(queue) = self.queues.get_mut(&source) else {
            return;
        };
        let at = queue.iter().position(|push| Arc::ptr_eq(&push.turn, turn));
        let gone = at.and_then(|at| queue.remove(at));
        if queue.is_empty() {
            self.queues.remove(&source);
        }
        self.leaves(&mut gone.and_then(|push| push.number));
        self.one_asks(source, has_room);
    }

    /// Who has this number is the first one still, and does not come.
    pub(crate) fn passes_over(&mut self, number: Number) {
        let of_a_push = match self.first().filter(|(first, _)| *first == number) {
            Some((_, Who::Push(source, turn))) => Some((*source, turn.clone())),
            Some((_, Who::Component(_) | Who::Call(_))) => None,
            None => return,
        };
        self.leaves(&mut Some(number));
        if let Some((source, turn)) = of_a_push {
            if let Some(push) = self.push(source, &turn) {
                (push.number, push.asks) = (None, false);
            }
            self.one_asks(source, true);
        }
    }

    /// The graph refuses each of them now.
    pub(crate) fn has_ended(&mut self) {
        for push in self.queues.values_mut().flatten() {
            push.was_told = true;
            push.turn.notify_one();
        }
    }
}

/// The number of a component or a call that waits. It is not dropped under the lock.
pub(crate) struct AtTheLine<'a> {
    shared: &'a Shared,
    pub(crate) number: Option<Number>,
}

impl<'a> AtTheLine<'a> {
    pub(crate) fn new(shared: &'a Shared) -> Self {
        Self {
            shared,
            number: None,
        }
    }
}

impl Drop for AtTheLine<'_> {
    fn drop(&mut self) {
        if self.number.is_some() {
            self.shared
                .world_at_the_end()
                .leaves_the_line(&mut self.number);
        }
    }
}

/// The place of a push behind the others of its source. It is not dropped under the lock.
pub(crate) struct InTheQueue<'a> {
    pub(crate) shared: &'a Shared,
    pub(crate) source: u64,
    pub(crate) turn: Arc<Notify>,
}

impl Drop for InTheQueue<'_> {
    fn drop(&mut self) {
        self.shared.world_at_the_end().leaves_the_queue(self);
    }
}
