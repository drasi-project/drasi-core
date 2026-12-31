// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

use async_trait::async_trait;
use drasi_core::{
    interface::{ElementIndex, ElementStream, IndexError, IndexJoin},
    models::{Element, ElementReference},
};

/// What happens at the next write of an element, after the write is done.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Trouble {
    Fails,
    Hangs,
}

/// The elements of a query, with a place for trouble in the middle of a step.
pub(super) struct TroubledIndex {
    inner: Arc<dyn ElementIndex>,
    trouble: Mutex<Option<Trouble>>,
    reads: AtomicUsize,
    error: Mutex<Option<IndexError>>,
}

impl TroubledIndex {
    pub(super) fn new(inner: Arc<dyn ElementIndex>) -> Self {
        Self {
            inner,
            trouble: Mutex::new(None),
            reads: AtomicUsize::new(usize::MAX),
            error: Mutex::new(None),
        }
    }

    /// The next write is done, and then this happens, once.
    pub(super) fn next_write(&self, trouble: Trouble) {
        *self.trouble.lock().unwrap() = Some(trouble);
    }

    /// Takes back the trouble that has not happened.
    pub(super) fn no_trouble(&self) {
        *self.trouble.lock().unwrap() = None;
    }

    /// The read after `reads` more reads fails.
    pub(super) fn fail_after_reads(&self, reads: usize) {
        self.reads.store(reads, Ordering::SeqCst);
    }

    /// The next read fails with this error.
    pub(super) fn fail_next_read(&self, error: IndexError) {
        *self.error.lock().unwrap() = Some(error);
        self.fail_after_reads(0);
    }

    async fn after_a_write(&self) -> Result<(), IndexError> {
        let trouble = self.trouble.lock().unwrap().take();
        match trouble {
            None => Ok(()),
            Some(Trouble::Fails) => Err(IndexError::IoError),
            Some(Trouble::Hangs) => std::future::pending().await,
        }
    }
}

#[async_trait]
impl ElementIndex for TroubledIndex {
    async fn get_element(
        &self,
        element: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        if self.reads.fetch_sub(1, Ordering::SeqCst) == 0 {
            let error = self.error.lock().unwrap().take();
            return Err(error.unwrap_or(IndexError::IoError));
        }
        self.inner.get_element(element).await
    }

    async fn set_element(&self, element: &Element, slots: &Vec<usize>) -> Result<(), IndexError> {
        self.inner.set_element(element, slots).await?;
        self.after_a_write().await
    }

    async fn delete_element(&self, element: &ElementReference) -> Result<(), IndexError> {
        self.inner.delete_element(element).await?;
        self.after_a_write().await
    }

    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        self.inner.get_slot_element_by_ref(slot, element).await
    }

    async fn get_slot_elements(&self, slot: usize) -> Result<ElementStream, IndexError> {
        self.inner.get_slot_elements(slot).await
    }

    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        self.inner.get_slot_elements_by_inbound(slot, inbound).await
    }

    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let elements = self.inner.get_slot_elements_by_outbound(slot, outbound);
        elements.await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.inner.clear().await
    }

    async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError> {
        self.inner.set_joins(joins).await
    }
}
