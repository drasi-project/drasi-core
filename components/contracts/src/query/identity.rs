// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{ChangeEnvelope, ComponentId, ContextEntry, ContextValue, ContractError};

const IDENTITY: &str = "drasi.query-recovery-identity.v1";

/// The recovery identity of a query's output.
///
/// The construction/instance scope, logical graph/query identity and configuration,
/// plus the volatile publication lifetime. Persistent queries omit the incarnation
/// and keep their identity when the same scoped configuration and stores reopen.
/// The logical graph identity can outlive a hosting arrangement: ordinary queries
/// retain their original persisted scope when moving into the instance graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryRecoveryIdentity {
    construction_scope: String,
    graph_id: String,
    query_id: ComponentId,
    configuration_hash: u64,
    #[serde(deserialize_with = "deserialize_present_option")]
    incarnation: Option<u64>,
}

/// Deserializes an `Option` field that must be present: `deserialize_with`
/// turns off serde's missing-field default, so only an explicit `null` is
/// `None`.
fn deserialize_present_option<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    Option::<u64>::deserialize(deserializer)
}

/// A query output's recovery identity is missing, invalid or different.
#[derive(Debug, thiserror::Error)]
pub enum QueryIdentityError {
    /// The output carries no recovery identity.
    #[error("query output omitted its producer recovery identity")]
    Missing,
    /// The recovery identity is invalid.
    #[error("invalid query producer recovery identity: {0}")]
    Invalid(String),
    /// The recovery identity record has an unsupported version.
    #[error("unsupported query producer identity version {0}")]
    UnsupportedVersion(u32),
    /// The output belongs to a different recovery identity.
    #[error("query output belongs to a different producer recovery identity")]
    Mismatch,
    /// An envelope broke its contract.
    #[error(transparent)]
    Contract(#[from] ContractError),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityRecord {
    version: u32,
    identity: QueryRecoveryIdentity,
}

impl QueryRecoveryIdentity {
    /// Returns the recovery identity of a query's actual producer and
    /// configuration.
    ///
    /// # Errors
    ///
    /// Returns [`QueryIdentityError`] for an invalid producer identity.
    pub fn for_producer(
        producer: &crate::GraphProducerIdentity,
        configuration_hash: u64,
    ) -> Result<Self, QueryIdentityError> {
        Self::try_new(
            producer.graph_id(),
            producer.component_id().clone(),
            configuration_hash,
            (!producer.persistent()).then_some(producer.incarnation()),
        )?
        .with_construction_scope(producer.construction_scope())
    }

    /// Returns a validated identity whose construction scope is the graph.
    ///
    /// # Errors
    ///
    /// Returns [`QueryIdentityError`] for an invalid identifier or a nil
    /// incarnation.
    pub fn try_new(
        graph_id: impl Into<String>,
        query_id: ComponentId,
        configuration_hash: u64,
        incarnation: Option<u64>,
    ) -> Result<Self, QueryIdentityError> {
        let graph_id = graph_id.into();
        let identity = Self {
            construction_scope: graph_id.clone(),
            graph_id,
            query_id,
            configuration_hash,
            incarnation,
        };
        identity.validate()?;
        Ok(identity)
    }

    /// Returns the logical graph.
    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }

    /// Returns the construction scope.
    pub fn construction_scope(&self) -> &str {
        &self.construction_scope
    }

    /// Returns the identity with another construction scope.
    ///
    /// # Errors
    ///
    /// Returns [`QueryIdentityError::Invalid`] for an invalid scope.
    pub fn with_construction_scope(mut self, scope: &str) -> Result<Self, QueryIdentityError> {
        self.construction_scope = scope.to_owned();
        self.validate()?;
        Ok(self)
    }

    /// Returns the query.
    pub fn query_id(&self) -> &ComponentId {
        &self.query_id
    }

    /// Returns the hash of the query's configuration.
    pub fn configuration_hash(&self) -> u64 {
        self.configuration_hash
    }

    /// Returns the volatile incarnation; `None` for a persistent query.
    pub fn incarnation(&self) -> Option<u64> {
        self.incarnation
    }

    /// Checks the identifiers and incarnation.
    ///
    /// # Errors
    ///
    /// Returns [`QueryIdentityError`] for an invalid identifier or a nil
    /// incarnation.
    pub fn validate(&self) -> Result<(), QueryIdentityError> {
        crate::data::validate_identifier("query construction scope", &self.construction_scope)?;
        crate::data::validate_identifier("graph", &self.graph_id)?;
        crate::data::validate_identifier("query", self.query_id.as_str())?;
        if self.incarnation == Some(0) {
            return Err(QueryIdentityError::Invalid(
                "zero volatile incarnation".into(),
            ));
        }
        Ok(())
    }

    /// Adds this identity to an envelope's annotations, contributed by
    /// `component`.
    ///
    /// # Errors
    ///
    /// Returns [`QueryIdentityError`] for an invalid identity or annotation.
    pub fn annotate(
        &self,
        envelope: &mut ChangeEnvelope,
        component: &ComponentId,
    ) -> Result<(), QueryIdentityError> {
        self.validate()?;
        let bytes = serde_json::to_vec(&IdentityRecord {
            version: 1,
            identity: self.clone(),
        })
        .map_err(|error| QueryIdentityError::Invalid(error.to_string()))?;
        envelope.append_annotation(ContextEntry::try_new(
            component.clone(),
            IDENTITY,
            ContextValue::Bytes(Arc::from(bytes)),
        )?)?;
        Ok(())
    }

    /// Reads the identity an envelope carries.
    ///
    /// # Errors
    ///
    /// Returns [`QueryIdentityError::Missing`] when it carries none, or another
    /// [`QueryIdentityError`] for an invalid record.
    pub fn from_envelope(envelope: &ChangeEnvelope) -> Result<Self, QueryIdentityError> {
        Self::optional_from_envelope(envelope)?.ok_or(QueryIdentityError::Missing)
    }

    /// Reads the identity of a query's own output, which the query itself
    /// contributed.
    ///
    /// # Errors
    ///
    /// Returns [`QueryIdentityError::Missing`] when the query contributed none,
    /// [`QueryIdentityError::Mismatch`] when another component did, or another
    /// [`QueryIdentityError`] for an invalid record.
    pub fn from_query_output(envelope: &ChangeEnvelope) -> Result<Self, QueryIdentityError> {
        let identity = Self::from_envelope(envelope)?;
        let immediate = envelope
            .annotations()
            .entries()
            .take_while(|entry| entry.key() != crate::wire::query_codec::QUERY_METADATA)
            .find(|entry| entry.key() == IDENTITY)
            .ok_or(QueryIdentityError::Missing)?;
        if immediate.contributor() != identity.query_id() {
            return Err(QueryIdentityError::Mismatch);
        }
        Ok(identity)
    }

    /// Reads the identity an envelope carries, if any.
    ///
    /// # Errors
    ///
    /// Returns [`QueryIdentityError`] for an invalid or unsupported record.
    pub fn optional_from_envelope(
        envelope: &ChangeEnvelope,
    ) -> Result<Option<Self>, QueryIdentityError> {
        let Some(entry) = envelope
            .annotations()
            .entries()
            .find(|entry| entry.key() == IDENTITY)
        else {
            return Ok(None);
        };
        let ContextValue::Bytes(bytes) = entry.value() else {
            return Err(QueryIdentityError::Invalid(
                "annotation is not bytes".into(),
            ));
        };
        let record: IdentityRecord = serde_json::from_slice(&bytes)
            .map_err(|error| QueryIdentityError::Invalid(error.to_string()))?;
        if record.version != 1 {
            return Err(QueryIdentityError::UnsupportedVersion(record.version));
        }
        record.identity.validate()?;
        Ok(Some(record.identity))
    }
}
