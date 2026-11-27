// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Component state kept in a persistent journal's storage, so that a source's
//! state change commits with the input it admits.

use super::*;
use crate::computation::v1::component_state::{self, ComponentStateError, StateMutation};

impl QosChannel {
    fn state_storage(&self) -> Result<Arc<Persistent>, PipeError> {
        let store = self
            .storage()?
            .ok_or_else(|| PipeError::Backend(ComponentStateError::Volatile.into()))?;
        if store.shared {
            return Err(backend("a shared QoS journal holds no component state"));
        }
        Ok(store)
    }

    /// The committed value of one state key.
    pub async fn state_value(&self, key: &str) -> Result<Option<Vec<u8>>, PipeError> {
        let _state = self.state.lock().await;
        self.check()?;
        let store = self.state_storage()?;
        let index = store
            .transaction
            .resources()
            .indexes()
            .element_index
            .clone();
        store
            .transaction
            .run(async { Ok(component_state::read_state(index.as_ref(), key).await?) })
            .await
            .map_err(|error| PipeError::Backend(error.into()))?
            .map_err(|error| PipeError::Backend(error.into()))
    }

    /// The committed state keys.
    pub async fn state_keys(&self) -> Result<Vec<String>, PipeError> {
        let _state = self.state.lock().await;
        self.check()?;
        let store = self.state_storage()?;
        let index = store
            .transaction
            .resources()
            .indexes()
            .element_index
            .clone();
        store
            .transaction
            .run(async { Ok(component_state::state_keys(index.as_ref()).await?) })
            .await
            .map_err(|error| PipeError::Backend(error.into()))
    }

    /// Commits state mutations without input, all or none. An uncertain
    /// commit fences the channel like any other journal write.
    pub async fn commit_state(&self, mutations: &[StateMutation]) -> Result<(), PipeError> {
        drasi_computation_contracts::component_state::validate_mutations(mutations)
            .map_err(|error| PipeError::Backend(error.into()))?;
        let state = self.state.lock().await;
        self.check()?;
        self.state_storage()?;
        let metadata = state.metadata.clone();
        self.persist_with_state(&metadata, None, mutations).await
    }

    /// Removes every state key, keeping the journal. Idempotent.
    pub async fn erase_state(&self) -> Result<(), PipeError> {
        let _state = self.state.lock().await;
        self.check()?;
        let store = self.state_storage()?;
        let index = store
            .transaction
            .resources()
            .indexes()
            .element_index
            .clone();
        store
            .transaction
            .run(async { Ok(index.clear().await?) })
            .await
            .map_err(|error| PipeError::Backend(error.into()))
    }
}
