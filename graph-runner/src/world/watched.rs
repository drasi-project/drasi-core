// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the watcher is told of the flow ([`Moment`]). It is collected here under the lock, by
//! the code that moves the numbers, and told when the lock is open. Without a watcher
//! nothing here does anything.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use drasi_contracts::contract::ComponentId;
use drasi_graph_flow::{ComponentId as Place, Connection, Doing, NextRecord, Output, PortId};
use tokio::time::Instant;

use super::{Stored, World};
use crate::watch::{ChangeCounts, LoadOutcome, Moment, ReaderOf};

/// What waits for the lock to open, and what must be remembered to tell each thing once.
#[derive(Default)]
pub(super) struct Watched {
    moments: Vec<Moment>,
    /// The loads whose end was not told, with the time at which each began.
    loads: BTreeMap<Place, (ComponentId, Instant)>,
    /// S3: the places whose loss was told, until the reader has a place there again.
    lost: BTreeSet<Connection>,
}

impl World {
    /// Somebody hears the moments from now on.
    pub(crate) fn is_watched(&mut self) {
        // An error that the store has was told by the process in which it happened.
        let inputs = self.in_ports.keys().filter(|input| {
            let lost = self.flow.inputs_in_error(input.reader);
            lost.is_ok_and(|lost| lost.contains(input))
        });
        let lost = inputs.copied().collect();
        self.watched = Some(Watched {
            lost,
            ..Watched::default()
        });
    }

    /// What has happened under this lock.
    pub(crate) fn moments(&mut self) -> Vec<Moment> {
        let watched = self.watched.as_mut();
        watched.map_or_else(Vec::new, |watched| std::mem::take(&mut watched.moments))
    }

    #[inline]
    pub(super) fn tells(&mut self, moments: impl IntoIterator<Item = Moment>) {
        if let Some(watched) = &mut self.watched {
            watched.moments.extend(moments);
        }
    }

    #[inline]
    fn tells_one(&mut self, moment: impl FnOnce(&Self) -> Option<Moment>) {
        if self.watched.is_some() {
            let moment = moment(self);
            self.tells(moment);
        }
    }

    fn id(&self, at: Place) -> Option<ComponentId> {
        Some(self.node(at).ok()?.id.clone())
    }

    fn out_port(&self, port: PortId) -> Arc<str> {
        let node = self.node(port.component);
        node.map_or_else(|_| "".into(), |node| node.ports.out_name(port.port))
    }

    // ---- The records. What is told is made before the flow takes them, and told after.

    /// C6: a push of a source.
    #[inline]
    pub(super) fn pushed(&self, at: Place, outputs: &[Output<Stored>]) -> Vec<Moment> {
        match self.watched {
            Some(_) => self.told_of_a_push(at, outputs),
            None => Vec::new(),
        }
    }

    fn told_of_a_push(&self, at: Place, outputs: &[Output<Stored>]) -> Vec<Moment> {
        let mut told = self.sent_by(at, outputs);
        if let Some(component) = self.id(at) {
            let mut changes = ChangeCounts::default();
            for output in outputs {
                changes.add(ChangeCounts::of(&output.payload.changes));
            }
            let port = match outputs {
                [output] => Some(self.out_port(PortId {
                    component: at,
                    port: output.port,
                })),
                _ => None,
            };
            let records = outputs.len() as u64;
            let pushed = Moment::Pushed {
                component,
                port,
                records,
                changes,
            };
            told.insert(0, pushed);
        }
        told
    }

    /// C6: a record that the component has processed with a step that sends these. Without
    /// them there was no step (B4).
    #[inline]
    pub(super) fn processed(
        &self,
        next: &NextRecord<'_, Stored>,
        outputs: Option<&[Output<Stored>]>,
    ) -> Vec<Moment> {
        match self.watched {
            Some(_) => self.told_of_a_record(next, outputs),
            None => Vec::new(),
        }
    }

    fn told_of_a_record(
        &self,
        next: &NextRecord<'_, Stored>,
        outputs: Option<&[Output<Stored>]>,
    ) -> Vec<Moment> {
        let at = next.connection.reader;
        let Some(component) = self.id(at) else {
            return Vec::new();
        };
        let mut told = vec![Moment::Processed {
            component,
            port: self.in_port(next.connection),
            notice: self.is_for_notices(next.connection),
            late: next.late,
            step: outputs.is_some(),
            changes: next.record.payload.changes.len() as u64,
        }];
        told.extend(self.sent_by(at, outputs.unwrap_or_default()));
        told
    }

    fn sent_by(&self, at: Place, outputs: &[Output<Stored>]) -> Vec<Moment> {
        let Some(component) = self.id(at) else {
            return Vec::new();
        };
        let sent = outputs.iter().map(|output| Moment::Sent {
            component: component.clone(),
            port: self.out_port(PortId {
                component: at,
                port: output.port,
            }),
            changes: ChangeCounts::of(&output.payload.changes),
        });
        sent.collect()
    }

    /// C5.
    #[inline]
    pub(super) fn tells_taken(&mut self, connection: Connection) {
        self.tells_one(|world| {
            Some(Moment::Taken {
                component: world.id(connection.reader)?,
                port: world.in_port(connection),
                notice: world.is_for_notices(connection),
            })
        });
    }

    /// C10.
    pub(super) fn tells_notice(&mut self, at: Place, port: &str) {
        self.tells_one(|world| {
            Some(Moment::NoticeDue {
                component: world.id(at)?,
                port: port.into(),
            })
        });
    }

    // ---- The readers and the buffers

    fn reader_of(&self, connection: Connection) -> Option<ReaderOf> {
        Some(ReaderOf {
            component: self.id(connection.reader)?,
            port: self.in_port(connection),
            sender: self.id(connection.from.component)?,
            sender_port: self.out_port(connection.from),
        })
    }

    /// S4.
    pub(super) fn tells_slow(&mut self, connection: Connection) {
        self.tells_one(|world| Some(Moment::Slow(world.reader_of(connection)?)));
    }

    /// S3: a place that the starting data lost, which the flow does not know of.
    pub(super) fn tells_lost(&mut self, connection: Connection) {
        self.tells_one(|world| Some(Moment::PlaceLost(world.reader_of(connection)?)));
    }

    /// S3: the places that a push, a step or a resize of `sender` has just taken. The flow
    /// keeps the error of a reader until it begins again. A reader that has begun again has
    /// its place at the end of the buffer, so at least one record is sent before it can lose
    /// that one too, and here the first loss is forgotten.
    pub(super) fn tells_who_lost(&mut self, sender: Place) {
        let Some(watched) = &self.watched else {
            return;
        };
        let Ok(node) = self.node(sender) else {
            return;
        };
        let mut in_error = BTreeSet::new();
        for reader in &node.readers {
            let inputs = self.flow.inputs_in_error(*reader);
            let inputs = inputs.unwrap_or_default().into_iter();
            in_error.extend(inputs.filter(|input| input.from.component == sender));
        }
        let new: Vec<_> = in_error.difference(&watched.lost).copied().collect();
        if let Some(watched) = &mut self.watched {
            let lost = &mut watched.lost;
            lost.retain(|input| input.from.component != sender || in_error.contains(input));
            lost.extend(&new);
        }
        for connection in new {
            self.tells_lost(connection);
        }
    }

    /// The connections are others now. None: that one is gone.
    pub(super) fn renames_who_lost(&mut self, now: impl Fn(Connection) -> Option<Connection>) {
        if let Some(watched) = &mut self.watched {
            let lost = std::mem::take(&mut watched.lost).into_iter();
            watched.lost = lost.filter_map(now).collect();
        }
    }

    /// S8.
    pub(super) fn tells_resized(&mut self, port: PortId, size: usize) {
        self.tells_one(|world| {
            Some(Moment::Resized {
                component: world.id(port.component)?,
                port: world.out_port(port),
                size: size as u64,
            })
        });
    }

    // ---- The beginnings

    /// B6, B7. The sender of the notices of a component begins again with it, and is nothing
    /// that anyone knows.
    pub(super) fn tells_began_again(&mut self, at: Place) {
        self.tells_one(|world| {
            let component = world.id(at)?;
            let is_known = world.places.get(&component) == Some(&at);
            is_known.then_some(Moment::BeganAgain { component })
        });
    }

    /// B2, B3. A load that a sender has cut can begin again in the same moment.
    pub(super) fn tells_load_began(&mut self, at: Place) {
        self.tells_load_ended(at, LoadOutcome::GivenUp);
        let Some(component) = self.id(at) else {
            return;
        };
        if let Some(watched) = &mut self.watched {
            let began = (component.clone(), Instant::now());
            watched.loads.insert(at, began);
            watched.moments.push(Moment::LoadBegan { component });
        }
    }

    /// B2: a part of the starting data is in the state of the component.
    pub(super) fn tells_load_went_on(
        &mut self,
        at: Place,
        (port, changes): (Arc<str>, u64),
        commit: Option<Duration>,
    ) {
        self.tells_one(|world| {
            Some(Moment::LoadWentOn {
                component: world.id(at)?,
                port,
                changes,
                commit,
            })
        });
    }

    pub(super) fn tells_load_ended(&mut self, at: Place, outcome: LoadOutcome) {
        if let Some(watched) = &mut self.watched {
            if let Some((component, began)) = watched.loads.remove(&at) {
                watched.moments.push(Moment::LoadEnded {
                    component,
                    outcome,
                    took: began.elapsed(),
                });
            }
        }
    }

    /// The flow has moved, and some components may load no more (A8, S3, S5).
    pub(super) fn tells_loads_that_ended(&mut self) {
        let Some(watched) = &self.watched else {
            return;
        };
        let ended = watched.loads.keys().copied();
        let ended = ended.filter(|at| self.flow.doing(*at) != Ok(Doing::Loads));
        for at in ended.collect::<Vec<_>>() {
            let failed = self.node(at).is_ok_and(|node| node.failed);
            let outcome = match failed {
                true => LoadOutcome::Failed,
                false => LoadOutcome::GivenUp,
            };
            self.tells_load_ended(at, outcome);
        }
    }
}
