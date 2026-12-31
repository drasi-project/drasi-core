// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The keys of the rows of the flow.
//!
//! | The first byte | The parts after it | The row |
//! |---|---|---|
//! | 0 | | the graph |
//! | 1 | component | the state of a component |
//! | 2 | component | the epoch of a component that left, or the count after which the epochs of one begin |
//! | 3 | component, OUT port | a buffer |
//! | 4 | component, OUT port, epoch, number | a record of a buffer |
//! | 5 | reader, IN port, sender, OUT port | the position of a reader at an input |
//! | 6 | component | the caller's part of a component |
//!
//! A component is the 16 bytes of its id, and one byte that says whether it is the sender of
//! its notices. A port is the length of its name in 4 bytes, and the name. An epoch and a
//! number have 8 bytes. All numbers are big-endian, so the order of the keys of the records
//! is the order of the buffer. Every part has its length, so two rows never have one key,
//! and no component and no port begins with the bytes of another.

use drasi_contracts::contract::ComponentId;
use uuid::Uuid;

use super::{BufferOf, InputOf, Member};

pub(super) const GRAPH: u8 = 0;
pub(super) const COMPONENT: u8 = 1;
pub(super) const EPOCH: u8 = 2;
pub(super) const BUFFER: u8 = 3;
pub(super) const RECORD: u8 = 4;
pub(super) const READING: u8 = 5;
pub(super) const PART: u8 = 6;

/// A key, as its parts.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Key {
    Graph,
    Component(Member),
    Epoch(Member),
    Buffer(BufferOf),
    /// With the epoch and the number.
    Record(BufferOf, u64, u64),
    Reading(InputOf),
    Part(Member),
}

fn put_member(key: &mut Vec<u8>, member: &Member) {
    key.extend_from_slice(member.component.as_uuid().as_bytes());
    key.push(member.is_for_notices.into());
}

fn put_buffer(key: &mut Vec<u8>, buffer: &BufferOf) {
    put_member(key, &buffer.member);
    put_port(key, &buffer.port);
}

pub(super) fn put_port(key: &mut Vec<u8>, port: &str) {
    let length = u32::try_from(port.len()).unwrap_or(u32::MAX);
    key.extend_from_slice(&length.to_be_bytes());
    key.extend_from_slice(port.as_bytes());
}

/// The key of a row that a component has one of, and the first bytes of the others.
pub(super) fn of_member(row: u8, member: &Member) -> Vec<u8> {
    let mut key = vec![row];
    put_member(&mut key, member);
    key
}

/// The key of a buffer, and the first bytes of the keys of its records.
pub(super) fn of_buffer(row: u8, buffer: &BufferOf) -> Vec<u8> {
    let mut key = vec![row];
    put_buffer(&mut key, buffer);
    key
}

pub(super) fn of_record(buffer: &BufferOf, epoch: u64, number: u64) -> Vec<u8> {
    let mut key = of_buffer(RECORD, buffer);
    key.extend_from_slice(&epoch.to_be_bytes());
    key.extend_from_slice(&number.to_be_bytes());
    key
}

pub(super) fn of_input(input: &InputOf) -> Vec<u8> {
    let mut key = vec![READING];
    put_member(&mut key, &input.reader);
    put_port(&mut key, &input.port);
    put_buffer(&mut key, &input.from);
    key
}

/// Reads the parts of a key from its beginning.
pub(super) struct Parts<'a>(pub(super) &'a [u8]);

impl<'a> Parts<'a> {
    pub(super) fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (first, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*first)
    }

    fn number(&mut self) -> Option<u64> {
        self.take().map(u64::from_be_bytes)
    }

    fn member(&mut self) -> Option<Member> {
        let component = ComponentId::from_uuid(Uuid::from_bytes(self.take()?));
        let is_for_notices = match self.take()? {
            [0] => false,
            [1] => true,
            _ => return None,
        };
        Some(Member {
            component,
            is_for_notices,
        })
    }

    pub(super) fn port(&mut self) -> Option<String> {
        let length = usize::try_from(u32::from_be_bytes(self.take()?)).ok()?;
        let (name, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        std::str::from_utf8(name).ok().map(str::to_owned)
    }

    fn buffer(&mut self) -> Option<BufferOf> {
        Some(BufferOf {
            member: self.member()?,
            port: self.port()?,
        })
    }
}

/// The parts of a key. None: this code made no such key.
pub(super) fn read(key: &[u8]) -> Option<Key> {
    let mut parts = Parts(key);
    let key = match parts.take()? {
        [GRAPH] => Key::Graph,
        [COMPONENT] => Key::Component(parts.member()?),
        [EPOCH] => Key::Epoch(parts.member()?),
        [BUFFER] => Key::Buffer(parts.buffer()?),
        [RECORD] => Key::Record(parts.buffer()?, parts.number()?, parts.number()?),
        [READING] => Key::Reading(InputOf {
            reader: parts.member()?,
            port: parts.port()?,
            from: parts.buffer()?,
        }),
        [PART] => Key::Part(parts.member()?),
        _ => return None,
    };
    parts.0.is_empty().then_some(key)
}
