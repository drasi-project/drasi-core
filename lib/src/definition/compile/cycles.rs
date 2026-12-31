// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The connections of a graph have no cycle (`spec/graph_topology.qnt`, rule "cycle").

use std::collections::{BTreeMap, BTreeSet};

use super::super::{error::Location, RoleSection};
use super::Compiler;

/// One component reads another one, both by their place in the list of members.
struct Read {
    reader: usize,
    producer: usize,
    /// The input that says so; none for a component that a merge keeps as it is.
    at: Option<Location>,
}

impl Compiler<'_, '_> {
    /// Refuses each input that closes a cycle, at the input. The inputs that the current
    /// graph has already come first, so the one that is refused is one that the
    /// definition adds; a name that a component waits for is such an input.
    pub(super) fn cycles(&mut self) {
        let (old, new): (Vec<_>, Vec<_>) = {
            let current = self.current_reads();
            let is_old = |read: &Read| {
                let name = |index: usize| self.members[index].name.to_owned();
                current.contains(&(name(read.reader), name(read.producer)))
            };
            self.reads().into_iter().partition(is_old)
        };
        let mut reads: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for Read {
            reader,
            producer,
            at,
        } in old.into_iter().chain(new)
        {
            match way(&reads, producer, reader) {
                None => {
                    reads.entry(reader).or_default().insert(producer);
                }
                Some(way) => {
                    let message = self.cycle(reader, &way);
                    let at = at.unwrap_or_else(|| self.members[reader].location.key("inputs"));
                    self.issue(&at, message);
                }
            }
        }
    }

    /// The text for the cycle in which `reader` reads the first component of `way`, each
    /// reads the next, and the last is `reader`.
    fn cycle(&self, reader: usize, way: &[usize]) -> String {
        let name = |index: usize| self.members[index].name;
        if way.len() == 1 {
            return format!(
                "`{}` reads itself. The connections of a graph make no cycle: it would wait \
                 for its own starting data. Remove this input",
                name(reader)
            );
        }
        let way: Vec<_> = way
            .iter()
            .map(|index| format!("`{}`", name(*index)))
            .collect();
        format!(
            "`{}` reads {}. The connections of a graph make no cycle: each of these components \
             would wait for the starting data of the next. Remove one of these inputs",
            name(reader),
            way.join(", which reads ")
        )
    }

    /// Who reads whom, in the order of the document. An input that names nothing that
    /// can be read is refused, or waits, on its own.
    fn reads(&self) -> Vec<Read> {
        let mut reads = Vec::new();
        for (reader, member) in self.members.iter().enumerate() {
            if matches!(
                member.section,
                RoleSection::Sources | RoleSection::BootstrapProviders
            ) {
                continue;
            }
            let mut add = |name: &str, at: Option<Location>| {
                let producer = self.by_name.get(name).copied();
                let producer = producer.filter(|index| {
                    let section = self.members[*index].section;
                    matches!(
                        section,
                        RoleSection::Sources | RoleSection::ContinuousModels
                    )
                });
                reads.extend(producer.map(|producer| Read {
                    reader,
                    producer,
                    at,
                }));
            };
            if member.kept {
                let kept = self.kept.iter().find(|kept| kept.name == member.name);
                for (producer, _) in kept.into_iter().flat_map(|kept| &kept.reads) {
                    add(producer, None);
                }
                continue;
            }
            for (position, input) in member.entry.inputs.iter().enumerate() {
                let at = member.location.key("inputs").index(position);
                add(input.from(), Some(at));
            }
        }
        reads
    }

    /// The reader and the producer of each connection of the current graph, and of each
    /// input that waits for its producer, by name.
    fn current_reads(&self) -> BTreeSet<(String, String)> {
        let Some(current) = self.context.current else {
            return BTreeSet::new();
        };
        let components = current.topology.components.iter();
        let names: BTreeMap<_, _> = components
            .map(|component| (component.descriptor.id(), component.name.as_str()))
            .collect();
        let connected = current.topology.relationships.iter().filter_map(|edge| {
            let name = |id| names.get(id).map(|name| (*name).to_owned());
            let edge = &edge.definition;
            Some((name(&edge.to.component)?, name(&edge.from.component)?))
        });
        let waits = current.configuration.components.iter();
        let names = &names;
        let waits = waits.flat_map(|(id, record)| {
            let reader = names.get(id).copied();
            record.awaiting.inputs.iter().filter_map(move |input| {
                // A producer that is present is kept by its ID.
                let present = input.producer.as_ref().and_then(|id| names.get(id));
                let producer = present.map_or(input.entry.from(), |name| *name);
                Some((reader?.to_owned(), producer.to_owned()))
            })
        });
        connected.chain(waits).collect()
    }
}

/// How `from` comes to read `to`, directly or through others: each component reads the
/// next. The way from a component to itself is that component.
fn way(reads: &BTreeMap<usize, BTreeSet<usize>>, from: usize, to: usize) -> Option<Vec<usize>> {
    let mut read_by = BTreeMap::from([(from, from)]);
    let mut next = std::collections::VecDeque::from([from]);
    while let Some(index) = next.pop_front() {
        if index == to {
            let mut way = vec![to];
            let mut at = to;
            while at != from {
                at = read_by[&at];
                way.push(at);
            }
            way.reverse();
            return Some(way);
        }
        for producer in reads.get(&index).into_iter().flatten() {
            if !read_by.contains_key(producer) {
                read_by.insert(*producer, index);
                next.push_back(*producer);
            }
        }
    }
    None
}
