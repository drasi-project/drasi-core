// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bounded merge of ordered producer streams by timestamp and rank.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::Arc;

use drasi_core_types::{ComponentId, StreamId};

/// The logical producer whose sequence orders an event within its stream.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OrderingStream {
    Component(ComponentId),
    Stream(StreamId),
    Scheduled,
}

/// Ordering facts for both timestamped source events and native envelopes.
pub(crate) trait QueueOrder {
    fn priority_time(&self) -> Option<chrono::DateTime<chrono::Utc>>;
    fn priority_rank(&self) -> Option<(usize, u64)> {
        None
    }
    fn priority_stream(&self) -> Option<(OrderingStream, u64)> {
        None
    }
}

/// Wrapper for priority queue events with timestamp-based ordering
#[derive(Clone)]
struct PriorityQueueEvent<T>
where
    T: QueueOrder + Clone + Send + Sync + 'static,
{
    event: Arc<T>,
    enqueue_order: u64,
}

impl<T> PriorityQueueEvent<T>
where
    T: QueueOrder + Clone + Send + Sync + 'static,
{
    fn new(event: Arc<T>, enqueue_order: u64) -> Self {
        Self {
            event,
            enqueue_order,
        }
    }
}

// Implement ordering for priority queue (oldest events first - min-heap)
impl<T> PartialEq for PriorityQueueEvent<T>
where
    T: QueueOrder + Clone + Send + Sync + 'static,
{
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl<T> Eq for PriorityQueueEvent<T> where T: QueueOrder + Clone + Send + Sync + 'static {}

impl<T> PartialOrd for PriorityQueueEvent<T>
where
    T: QueueOrder + Clone + Send + Sync + 'static,
{
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for PriorityQueueEvent<T>
where
    T: QueueOrder + Clone + Send + Sync + 'static,
{
    fn cmp(&self, other: &Self) -> Ordering {
        let sequence = |entry: &Self| {
            entry
                .event
                .priority_rank()
                .map(|(_, sequence)| sequence)
                .or_else(|| entry.event.priority_stream().map(|(_, sequence)| sequence))
        };
        sequence(other)
            .cmp(&sequence(self))
            .then_with(|| other.event.priority_time().cmp(&self.event.priority_time()))
            .then_with(|| other.event.priority_rank().cmp(&self.event.priority_rank()))
            .then_with(|| other.enqueue_order.cmp(&self.enqueue_order))
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum StreamKey {
    Unordered,
    Ranked(usize),
    Producer(OrderingStream),
}

type Head = (
    Option<chrono::DateTime<chrono::Utc>>,
    Option<(usize, u64)>,
    u64,
    StreamKey,
);

/// Orders each stream by its own progress, then merges the available heads by
/// timestamp/rank. Heap size and memory remain bounded by the admitted events.
pub(crate) struct OrderedHeap<T: QueueOrder + Clone + Send + Sync + 'static> {
    streams: BTreeMap<StreamKey, BinaryHeap<PriorityQueueEvent<T>>>,
    heads: BTreeSet<Head>,
    len: usize,
}

impl<T: QueueOrder + Clone + Send + Sync + 'static> Default for OrderedHeap<T> {
    fn default() -> Self {
        Self {
            streams: BTreeMap::new(),
            heads: BTreeSet::new(),
            len: 0,
        }
    }
}

impl<T: QueueOrder + Clone + Send + Sync + 'static> OrderedHeap<T> {
    fn head(key: &StreamKey, entry: &PriorityQueueEvent<T>) -> Head {
        (
            entry.event.priority_time(),
            entry.event.priority_rank(),
            entry.enqueue_order,
            key.clone(),
        )
    }
    pub(crate) fn push(&mut self, event: Arc<T>, order: u64) {
        let key = match event.priority_rank() {
            Some((rank, _)) => StreamKey::Ranked(rank),
            None => match event.priority_stream() {
                Some((source, _)) => StreamKey::Producer(source),
                None => StreamKey::Unordered,
            },
        };
        let stream = self.streams.entry(key.clone()).or_default();
        if let Some(head) = stream.peek() {
            self.heads.remove(&Self::head(&key, head));
        }
        stream.push(PriorityQueueEvent::new(event, order));
        self.heads
            .insert(Self::head(&key, stream.peek().expect("nonempty stream")));
        self.len += 1;
    }

    fn first_head(&self) -> Option<&Head> {
        let first = self.heads.first()?;
        if first.0.is_some() {
            return Some(first);
        }
        // Untimed heads delimit the time-ordered groups, without overtaking
        // an earlier logical event from their own producer.
        let barrier = self
            .heads
            .iter()
            .take_while(|head| head.0.is_none())
            .min_by_key(|head| head.2)?;
        self.heads
            .iter()
            .find(|head| head.0.is_some() && head.2 < barrier.2)
            .or(Some(barrier))
    }

    pub(crate) fn pop(&mut self) -> Option<Arc<T>> {
        let head = self.first_head()?.clone();
        self.heads.remove(&head);
        let key = head.3;
        let stream = self.streams.get_mut(&key).expect("head owns a stream");
        let entry = stream.pop().expect("head owns an event");
        if let Some(head) = stream.peek() {
            self.heads.insert(Self::head(&key, head));
        } else {
            self.streams.remove(&key);
        }
        self.len -= 1;
        Some(entry.event)
    }
    pub(crate) fn peek(&self) -> Option<&Arc<T>> {
        let (_, _, _, key) = self.first_head()?;
        self.streams.get(key)?.peek().map(|entry| &entry.event)
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        self.streams
            .values()
            .flat_map(|stream| stream.iter().map(|entry| entry.event.as_ref()))
    }
    pub(crate) fn retain(&mut self, mut predicate: impl FnMut(&T) -> bool) {
        self.heads.clear();
        self.len = 0;
        self.streams.retain(|key, stream| {
            stream.retain(|entry| predicate(&entry.event));
            self.len += stream.len();
            if let Some(head) = stream.peek() {
                self.heads.insert(Self::head(key, head));
                true
            } else {
                false
            }
        });
    }
    pub(crate) fn drain(&mut self) -> impl Iterator<Item = Arc<T>> {
        let mut entries = Vec::with_capacity(self.len);
        while let Some(entry) = self.pop() {
            entries.push(entry);
        }
        entries.into_iter()
    }
    pub(crate) fn len(&self) -> usize {
        self.len
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }
}
