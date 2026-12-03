// Copyright 2024 The Drasi Authors.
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

use std::fmt::{Display, Formatter};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

mod change_ordering;
mod element;
mod element_value;
mod source_change;
mod timestamp_range;

pub use change_ordering::ChangeOrdering;
pub use element::{
    validate_effective_from, Element, ElementMetadata, ElementReference, ElementTimestamp,
    MAX_REASONABLE_MILLIS_TIMESTAMP,
};
pub use element_value::ElementPropertyMap;
pub use element_value::{ElementValue, TypedElementValue};
pub use source_change::{SourceChange, SourceChangeError};
pub use timestamp_range::{TimestampBound, TimestampRange};

/// A value that cannot be converted to the requested type.
#[derive(Debug, Error)]
pub struct ConversionError {}

impl Display for ConversionError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cannot convert")
    }
}

/// A source label a query subscription reads.
#[derive(Debug, Clone)]
pub struct QuerySourceElement {
    /// The label, as the source names it.
    pub source_label: String,
}

/// A query's subscription to one source: the labels it reads and its
/// middleware pipeline.
#[derive(Debug, Clone)]
pub struct QuerySubscription {
    /// The source's identifier.
    pub id: Arc<str>,
    /// The node labels the query reads from the source.
    pub nodes: Vec<QuerySourceElement>,
    /// The relation labels the query reads from the source.
    pub relations: Vec<QuerySourceElement>,
    /// The names of the middleware the source's changes pass through, in order.
    pub pipeline: Vec<Arc<str>>,
}

/// One side of a synthetic join: a label and the property whose value matches.
#[derive(Debug, Hash, PartialEq, Eq, Clone, Serialize, Deserialize)]
pub struct QueryJoinKey {
    /// The label of the joined elements.
    pub label: String,
    /// The property whose value the join compares.
    pub property: String,
}

/// A synthetic relation the query derives between elements whose key
/// properties have equal values.
#[derive(Debug, Hash, PartialEq, Eq, Clone, Serialize, Deserialize)]
pub struct QueryJoin {
    /// The join's name, which is the derived relation's label.
    pub id: String,
    /// The joined labels and their key properties.
    pub keys: Vec<QueryJoinKey>,
}

impl QueryJoin {
    /// Returns the stable identity for a directed synthetic relationship. Endpoint source
    /// IDs and the join name are necessary even when element IDs happen to match.
    pub fn relationship_id(
        &self,
        from_source: &str,
        from_element: &str,
        to_source: &str,
        to_element: &str,
    ) -> String {
        let mut id = String::from("v2:");
        for value in [
            self.id.as_str(),
            from_source,
            from_element,
            to_source,
            to_element,
        ] {
            id.push_str(&value.len().to_string());
            id.push(':');
            id.push_str(value);
        }
        id
    }
}

#[cfg(test)]
#[test]
fn synthetic_join_identity_distinguishes_direction_sources_labels_and_separators() {
    let join = QueryJoin {
        id: "PRICE".into(),
        keys: Vec::new(),
    };
    let forward = join.relationship_id("stocks", "AAPL", "prices", "AAPL");
    assert_ne!(
        forward,
        join.relationship_id("prices", "AAPL", "stocks", "AAPL")
    );
    assert_ne!(
        forward,
        join.relationship_id("other", "AAPL", "prices", "AAPL")
    );
    assert_ne!(
        forward,
        QueryJoin {
            id: "OWNS".into(),
            keys: Vec::new()
        }
        .relationship_id("stocks", "AAPL", "prices", "AAPL")
    );
    assert_ne!(
        join.relationship_id("a:b", "c", "d", "e"),
        join.relationship_id("a", "b:c", "d", "e")
    );
}

/// A continuous query's definition: its text, language mode and sources.
#[derive(Debug, Clone)]
pub struct QueryConfig {
    /// The query's mode, as written in its definition; nothing here interprets
    /// it.
    pub mode: String,
    /// The query text.
    pub query: String,
    /// The sources the query subscribes to, its joins and middleware.
    pub sources: QuerySources,
    /// The storage profile for the query's indexes, or the default.
    pub storage_profile: Option<String>,
}

/// The source side of a query definition.
#[derive(Debug, Clone)]
pub struct QuerySources {
    /// The query's source subscriptions.
    pub subscriptions: Vec<QuerySubscription>,
    /// The synthetic joins between source labels.
    pub joins: Vec<QueryJoin>,
    /// The middleware the subscriptions' pipelines name.
    pub middleware: Vec<SourceMiddlewareConfig>,
}

/// The configuration of one named source middleware instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceMiddlewareConfig {
    /// The middleware kind.
    #[serde(
        serialize_with = "serialize_arc_str",
        deserialize_with = "deserialize_arc_str"
    )]
    pub kind: Arc<str>,
    /// The instance name pipelines refer to.
    #[serde(
        serialize_with = "serialize_arc_str",
        deserialize_with = "deserialize_arc_str"
    )]
    pub name: Arc<str>,
    /// The kind-specific settings.
    pub config: Map<String, Value>,
}

fn serialize_arc_str<S>(arc: &Arc<str>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(arc)
}

fn deserialize_arc_str<'de, D>(deserializer: D) -> Result<Arc<str>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(deserializer)?;
    Ok(Arc::from(s.as_str()))
}

impl SourceMiddlewareConfig {
    /// Returns a middleware configuration.
    pub fn new(kind: &str, name: &str, config: Map<String, Value>) -> Self {
        SourceMiddlewareConfig {
            kind: Arc::from(kind),
            name: Arc::from(name),
            config,
        }
    }
}
