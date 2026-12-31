// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The index store of a query, and one that has trouble.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use drasi_contracts::{contract::IndexHandle, sync::MutexExt};
use drasi_core::{
    in_memory_index::in_memory_session::in_memory_index_set,
    interface::{ElementIndex, ElementStream, IndexError, IndexJoin, IndexSet, SessionControl},
    models::{Element, ElementReference},
};
use drasi_graph_runner::IndexStore;
use drasi_scripted_components::WAIT;
use tokio::{sync::Semaphore, time::timeout};

/// The indexes of one query in memory, with a session that can undo a step.
pub fn in_memory() -> IndexStore {
    in_memory_with(false)
}

/// The same, with the archive that the functions over the past need, or without it.
pub fn in_memory_with(has_archive: bool) -> IndexStore {
    let set: IndexSet = in_memory_index_set(has_archive);
    IndexStore {
        handle: IndexHandle {
            elements: set.element_index,
            archive: has_archive.then_some(set.archive_index),
            results: set.result_index,
            delayed: set.future_queue,
        },
        session: set.session_control,
    }
}

/// What goes wrong, once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trouble {
    /// The write of an element is done, and then it returns an error.
    AfterAWrite,
    /// The commit returns an error, and keeps nothing.
    Commit,
    /// The commit waits until the test lets it go on.
    CommitWaits,
}

/// The real indexes in memory, with a place for trouble.
pub struct TroubledStore {
    elements: Arc<dyn ElementIndex>,
    session: Arc<dyn SessionControl>,
    /// The trouble, after this many calls that go well.
    next: Mutex<Option<(Trouble, usize)>>,
    waits: Semaphore,
    released: Semaphore,
}

impl TroubledStore {
    pub fn new() -> (Arc<Self>, IndexStore) {
        let IndexStore { handle, session } = in_memory();
        let store = Arc::new(Self {
            elements: handle.elements.clone(),
            session,
            next: Mutex::new(None),
            waits: Semaphore::new(0),
            released: Semaphore::new(0),
        });
        let index = IndexStore {
            handle: IndexHandle {
                elements: store.clone(),
                ..handle
            },
            session: store.clone(),
        };
        (store, index)
    }

    /// The next call of this kind has the trouble.
    pub fn next(&self, trouble: Trouble) {
        self.after(0, trouble);
    }

    /// The call after `calls` more calls of this kind has the trouble.
    pub fn after(&self, calls: usize, trouble: Trouble) {
        *self.next.lock_recover() = Some((trouble, calls));
    }

    /// The trouble has happened.
    pub fn is_over(&self) -> bool {
        self.next.lock_recover().is_none()
    }

    /// A commit waits now.
    pub async fn waits(&self) {
        let waits = timeout(WAIT, self.waits.acquire()).await;
        waits.expect("a commit").expect("open").forget();
    }

    pub fn release(&self) {
        self.released.add_permits(1);
    }

    fn comes(&self, kinds: &[Trouble]) -> Option<Trouble> {
        let mut next = self.next.lock_recover();
        match &mut *next {
            Some((trouble, 0)) if kinds.contains(trouble) => {
                next.take().map(|(trouble, _)| trouble)
            }
            Some((trouble, calls)) if kinds.contains(trouble) => {
                *calls -= 1;
                None
            }
            _ => None,
        }
    }

    fn after_a_write(&self) -> Result<(), IndexError> {
        match self.comes(&[Trouble::AfterAWrite]) {
            Some(_) => Err(IndexError::IoError),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl SessionControl for TroubledStore {
    async fn begin(&self) -> Result<(), IndexError> {
        self.session.begin().await
    }

    async fn commit(&self) -> Result<(), IndexError> {
        match self.comes(&[Trouble::Commit, Trouble::CommitWaits]) {
            // The caller rolls the session back.
            Some(Trouble::Commit) => return Err(IndexError::IoError),
            Some(_) => {
                self.waits.add_permits(1);
                self.released.acquire().await.expect("open").forget();
            }
            None => {}
        }
        self.session.commit().await
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.session.rollback()
    }
}

#[async_trait]
impl ElementIndex for TroubledStore {
    async fn get_element(
        &self,
        element: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        self.elements.get_element(element).await
    }

    async fn set_element(&self, element: &Element, slots: &Vec<usize>) -> Result<(), IndexError> {
        self.elements.set_element(element, slots).await?;
        self.after_a_write()
    }

    async fn delete_element(&self, element: &ElementReference) -> Result<(), IndexError> {
        self.elements.delete_element(element).await?;
        self.after_a_write()
    }

    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        self.elements.get_slot_element_by_ref(slot, element).await
    }

    async fn get_slot_elements(&self, slot: usize) -> Result<ElementStream, IndexError> {
        self.elements.get_slot_elements(slot).await
    }

    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let elements = self.elements.get_slot_elements_by_inbound(slot, inbound);
        elements.await
    }

    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let elements = self.elements.get_slot_elements_by_outbound(slot, outbound);
        elements.await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.elements.clear().await
    }

    async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError> {
        self.elements.set_joins(joins).await
    }
}
