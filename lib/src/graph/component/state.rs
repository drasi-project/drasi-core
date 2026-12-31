// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Key-value state in a scope of a state store. DrasiLib keeps the record of its owners in
//! it. Every [`ComponentState::commit`] applies all of its mutations or none, within fixed
//! bounds.

use std::{collections::BTreeMap, sync::Arc};

use drasi_core::{
    graph::{StateStore, Transaction},
    interface::{ElementIndex, IndexError},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue},
};
use serde::{Deserialize, Serialize};

use crate::graph::ComponentId;

use drasi_contracts::component::state::{validate_key, validate_mutations};
pub(crate) use drasi_contracts::component::state::{
    ComponentStateError, StateMutation, MAX_STATE_BYTES, MAX_STATE_ENTRIES,
};

const SOURCE: &str = "drasi.component-state";
const DIRECTORY: &str = "\0directory";

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Directory {
    version: u32,
    /// Value length per key.
    entries: BTreeMap<String, usize>,
}

fn reference(key: &str) -> ElementReference {
    ElementReference::new(SOURCE, key)
}

fn encode(value: &[u8]) -> String {
    value.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode(value: &str) -> Option<Vec<u8>> {
    if !value.len().is_multiple_of(2) {
        return None;
    }
    (0..value.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(value.get(index..index + 2)?, 16).ok())
        .collect()
}

async fn read_raw(index: &dyn ElementIndex, key: &str) -> Result<Option<String>, IndexError> {
    let Some(element) = index.get_element(&reference(key)).await? else {
        return Ok(None);
    };
    match element.as_ref() {
        Element::Node { properties, .. } => match properties.get("value") {
            Some(ElementValue::String(value)) => Ok(Some(value.to_string())),
            _ => Err(IndexError::CorruptedData),
        },
        _ => Err(IndexError::CorruptedData),
    }
}

async fn write_raw(index: &dyn ElementIndex, key: &str, value: String) -> Result<(), IndexError> {
    let mut properties = ElementPropertyMap::new();
    properties.insert("value", ElementValue::String(value.into()));
    index
        .set_element(
            &Element::Node {
                metadata: ElementMetadata {
                    reference: reference(key),
                    labels: Arc::from([]),
                    effective_from: 0,
                },
                properties,
            },
            &Vec::new(),
        )
        .await
}

async fn directory(index: &dyn ElementIndex) -> Result<Directory, IndexError> {
    match read_raw(index, DIRECTORY).await? {
        None => Ok(Directory {
            version: 1,
            entries: BTreeMap::new(),
        }),
        Some(raw) => {
            let directory: Directory =
                serde_json::from_str(&raw).map_err(|_| IndexError::CorruptedData)?;
            if directory.version != 1 {
                return Err(IndexError::CorruptedData);
            }
            Ok(directory)
        }
    }
}

/// Reads one value inside an active session.
pub(in crate::graph) async fn read_state(
    index: &dyn ElementIndex,
    key: &str,
) -> Result<Result<Option<Vec<u8>>, ComponentStateError>, IndexError> {
    if let Err(error) = validate_key(key) {
        return Ok(Err(error));
    }
    Ok(match read_raw(index, key).await? {
        None => Ok(None),
        Some(value) => decode(&value).map(Some).ok_or(ComponentStateError::Corrupt),
    })
}

/// Lists the keys inside an active session.
pub(in crate::graph) async fn state_keys(
    index: &dyn ElementIndex,
) -> Result<Vec<String>, IndexError> {
    Ok(directory(index).await?.entries.into_keys().collect())
}

/// Stages `mutations` inside an active session. Bounds are checked against
/// the resulting state before the first write, so a refused commit stages
/// nothing.
pub(in crate::graph) async fn stage_state(
    index: &dyn ElementIndex,
    mutations: &[StateMutation],
) -> Result<Result<(), ComponentStateError>, IndexError> {
    if mutations.is_empty() {
        return Ok(Ok(()));
    }
    if let Err(error) = validate_mutations(mutations) {
        return Ok(Err(error));
    }
    let mut directory = directory(index).await?;
    for mutation in mutations {
        match mutation {
            StateMutation::Put { key, value } => {
                directory.entries.insert(key.clone(), value.len());
            }
            StateMutation::Remove { key } => {
                directory.entries.remove(key);
            }
        }
    }
    if directory.entries.len() > MAX_STATE_ENTRIES {
        return Ok(Err(ComponentStateError::TooManyEntries));
    }
    if directory.entries.values().sum::<usize>() > MAX_STATE_BYTES {
        return Ok(Err(ComponentStateError::TooManyBytes));
    }
    for mutation in mutations {
        match mutation {
            StateMutation::Put { key, value } => write_raw(index, key, encode(value)).await?,
            StateMutation::Remove { key } => index.delete_element(&reference(key)).await?,
        }
    }
    write_raw(
        index,
        DIRECTORY,
        serde_json::to_string(&directory).map_err(IndexError::other)?,
    )
    .await?;
    Ok(Ok(()))
}

/// Key-value state of one owner. See the module documentation.
pub(crate) struct ComponentState {
    transaction: Transaction,
}

impl ComponentState {
    /// State in the `<scope>.<graph>` scope of `provider`.
    pub(crate) async fn open_scope(
        provider: &dyn StateStore,
        scope: &str,
        graph: &str,
        component: &ComponentId,
    ) -> anyhow::Result<Self> {
        crate::graph::validate_identifier("graph", graph)?;
        let indexes = provider
            .create_indexes(&format!("{scope}.{graph}"), component)
            .await?;
        Ok(Self {
            transaction: Transaction::for_processing(indexes),
        })
    }

    fn index(&self) -> Arc<dyn ElementIndex> {
        self.transaction.resources().indexes().element_index.clone()
    }

    pub(crate) async fn get(&self, key: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let index = self.index();
        let read = async { Ok(read_state(index.as_ref(), key).await?) };
        Ok(self.transaction.run(read).await??)
    }

    pub(crate) async fn keys(&self) -> anyhow::Result<Vec<String>> {
        let index = self.index();
        let read = async { Ok(state_keys(index.as_ref()).await?) };
        Ok(self.transaction.run(read).await?)
    }

    /// Applies every mutation or none. An uncertain commit fences this state
    /// until it is reopened.
    pub(crate) async fn commit(&self, mutations: Vec<StateMutation>) -> anyhow::Result<()> {
        validate_mutations(&mutations)?;
        let index = self.index();
        let write = async { Ok(stage_state(index.as_ref(), &mutations).await?) };
        Ok(self.transaction.run(write).await??)
    }

    /// Joins the provider's I/O before the storage is opened again.
    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        self.transaction.shutdown().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::component::state::{
        MAX_STATE_KEY_BYTES, MAX_STATE_MUTATIONS, MAX_STATE_VALUE_BYTES,
    };
    use drasi_core::graph::InMemoryStateStore;

    async fn state() -> ComponentState {
        ComponentState::open_scope(
            &InMemoryStateStore,
            "test",
            "graph",
            &crate::test_fixtures::component_id(1),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn commits_are_atomic_and_bounded() {
        let state = state().await;
        state
            .commit(vec![
                StateMutation::put("a", b"one".to_vec()),
                StateMutation::put("b", Vec::new()),
            ])
            .await
            .unwrap();
        assert_eq!(state.get("a").await.unwrap(), Some(b"one".to_vec()));
        assert_eq!(state.get("b").await.unwrap(), Some(Vec::new()));
        assert_eq!(state.keys().await.unwrap(), ["a", "b"]);
        for (mutations, expected) in [
            (
                vec![StateMutation::put("", b"x".to_vec())],
                ComponentStateError::InvalidKey,
            ),
            (
                vec![StateMutation::put("k".repeat(MAX_STATE_KEY_BYTES + 1), Vec::new())],
                ComponentStateError::InvalidKey,
            ),
            (
                vec![StateMutation::put("big", vec![0; MAX_STATE_VALUE_BYTES + 1])],
                ComponentStateError::ValueTooLarge,
            ),
            (
                vec![StateMutation::remove("a"); MAX_STATE_MUTATIONS + 1],
                ComponentStateError::TooManyMutations,
            ),
            (
                (0..MAX_STATE_ENTRIES)
                    .map(|index| StateMutation::put(format!("key-{index}"), Vec::new()))
                    .collect(),
                ComponentStateError::TooManyEntries,
            ),
            (
                (0..17)
                    .map(|index| {
                        StateMutation::put(format!("large-{index}"), vec![1; MAX_STATE_VALUE_BYTES])
                    })
                    .collect(),
                ComponentStateError::TooManyBytes,
            ),
        ] {
            let error = state.commit(mutations).await.unwrap_err();
            assert_eq!(error.downcast_ref::<ComponentStateError>(), Some(&expected));
            assert_eq!(state.keys().await.unwrap(), ["a", "b"], "nothing applied");
        }
        state
            .commit(vec![
                StateMutation::remove("a"),
                StateMutation::put("b", b"two".to_vec()),
                StateMutation::remove("missing"),
            ])
            .await
            .unwrap();
        assert_eq!(state.get("a").await.unwrap(), None);
        assert_eq!(state.get("b").await.unwrap(), Some(b"two".to_vec()));
        assert_eq!(state.keys().await.unwrap(), ["b"]);
    }

    #[test]
    fn mutations_have_a_stable_wire_shape() {
        let mutation = StateMutation::put("k", vec![1, 2]);
        let json = serde_json::to_value(&mutation).unwrap();
        assert_eq!(json["op"], "put");
        assert_eq!(
            serde_json::from_value::<StateMutation>(json).unwrap(),
            mutation
        );
        assert_eq!(decode(&encode(&[0, 15, 255])), Some(vec![0, 15, 255]));
        assert_eq!(decode("0"), None);
        assert_eq!(decode("zz"), None);
    }
}
