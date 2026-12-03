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

//! Producer-neutral `ChangeService` items for the gRPC reaction.
//!
//! A change states its real operation, its canonical element identity and only
//! the images the record carries. Nothing here names a query or invents an
//! evaluator row signature.

use std::collections::HashMap;

use anyhow::Result;
use drasi_plugin_sdk::contracts::{ChangeNotification, GraphChangeKind, GraphElementKind};
use prost::Message;
use serde_json::Value;

use crate::config::OutputFormat;
use drasi_grpc_common::convert_json_to_proto_struct;
use drasi_grpc_common::reaction::{
    element_shape::Kind, Change as ProtoChange, ChangeBatch, ChangeOperation as ProtoOperation,
    ElementIdentity, ElementShape, OutputIdentity, ProcessChangesRequest,
};

fn identity(value: &Value) -> Option<ElementIdentity> {
    Some(ElementIdentity {
        namespace: value.get("namespace")?.as_str()?.to_owned(),
        id: value.get("id")?.as_str()?.to_owned(),
    })
}

fn shape(notification: &ChangeNotification) -> Option<ElementShape> {
    let element = notification.change().element_json()?;
    let kind = match notification.change().element() {
        Some(GraphElementKind::Node) => Kind::Node,
        Some(GraphElementKind::Relation { .. }) => Kind::Relation,
        None => Kind::Unspecified,
    };
    Some(ElementShape {
        kind: kind as i32,
        labels: notification
            .change()
            .labels()
            .iter()
            .map(ToString::to_string)
            .collect(),
        in_node: element.get("inNode").and_then(identity),
        out_node: element.get("outNode").and_then(identity),
    })
}

/// Builds one `ChangeService` item. The canonical payload, carried only with
/// [`OutputFormat::CanonicalJson`], is the change notification object.
pub(crate) fn build_proto_change(
    format: OutputFormat,
    notification: &ChangeNotification,
) -> Result<ProtoChange> {
    let change = notification.change();
    let payload = match format {
        OutputFormat::CanonicalJson => Some(convert_json_to_proto_struct(&notification.to_json()?)),
        OutputFormat::Proto => None,
    };
    let operation = match change.kind() {
        GraphChangeKind::Add => ProtoOperation::Add,
        GraphChangeKind::Replace => ProtoOperation::Replace,
        GraphChangeKind::Patch => ProtoOperation::Patch,
        GraphChangeKind::Delete => ProtoOperation::Delete,
    };
    let to_struct = |value: Option<Value>| value.map(|value| convert_json_to_proto_struct(&value));
    Ok(ProtoChange {
        operation: operation as i32,
        identity: identity(&change.identity_json()),
        element: shape(notification),
        before: to_struct(change.before_json()?),
        after: to_struct(change.after_json()?),
        removed_properties: change.removed_properties().iter().cloned().collect(),
        sequence: notification.sequence(),
        timestamp: notification
            .timestamp()
            .map(|timestamp| prost_types::Timestamp {
                seconds: timestamp.timestamp(),
                nanos: timestamp.timestamp_subsec_nanos() as i32,
            }),
        payload,
    })
}

/// Output (alias, component and port) and rendered request metadata: changes
/// with the same key share one RPC and are never reordered.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ChangeBatchKey {
    pub(crate) alias: String,
    pub(crate) component: drasi_plugin_sdk::contracts::ComponentId,
    pub(crate) port: drasi_plugin_sdk::contracts::PortId,
    metadata: Vec<(String, String)>,
}

impl ChangeBatchKey {
    pub(crate) fn new(output: &ChangeNotification, metadata: HashMap<String, String>) -> Self {
        let mut metadata: Vec<(String, String)> = metadata.into_iter().collect();
        metadata.sort();
        Self {
            alias: output.alias().to_owned(),
            component: output.output().component.clone(),
            port: output.output().port.clone(),
            metadata,
        }
    }

    /// Returns `component/port`, the label used in logs.
    pub(crate) fn endpoint(&self) -> String {
        format!("{}/{}", self.component, self.port)
    }

    pub(crate) fn output_identity(&self) -> OutputIdentity {
        OutputIdentity {
            alias: self.alias.clone(),
            component: self.component.to_string(),
            port: self.port.to_string(),
        }
    }

    pub(crate) fn metadata_map(&self) -> HashMap<String, String> {
        self.metadata.iter().cloned().collect()
    }
}

/// Returns the encoded size of an RPC around its changes, at the widest
/// timestamp.
pub(crate) fn request_overhead(key: &ChangeBatchKey) -> usize {
    ProcessChangesRequest {
        changes: Some(ChangeBatch {
            output: Some(key.output_identity()),
            changes: Vec::new(),
            timestamp: Some(prost_types::Timestamp {
                seconds: i64::MIN,
                nanos: i32::MIN,
            }),
        }),
        metadata: key.metadata_map(),
    }
    .encoded_len()
        + 10
}

pub(crate) fn change_wire_size(change: &ProtoChange) -> usize {
    change.encoded_len() + 6
}

pub(crate) fn latest_change_timestamp(changes: &[ProtoChange]) -> Option<prost_types::Timestamp> {
    changes
        .iter()
        .filter_map(|change| change.timestamp)
        .max_by(|a, b| a.seconds.cmp(&b.seconds).then(a.nanos.cmp(&b.nanos)))
}

/// An ordered run of changes for one [`ChangeBatchKey`].
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct PendingChanges {
    pub(crate) key: ChangeBatchKey,
    pub(crate) changes: Vec<ProtoChange>,
    pub(crate) seen_sequence: u64,
}

#[cfg(test)]
impl PendingChanges {
    pub(crate) fn new(key: ChangeBatchKey, change: ProtoChange) -> Self {
        Self {
            key,
            seen_sequence: change.sequence,
            changes: vec![change],
        }
    }

    pub(crate) fn push(&mut self, change: ProtoChange) {
        self.seen_sequence = self.seen_sequence.max(change.sequence);
        self.changes.push(change);
    }

    pub(crate) fn can_accept(&self, key: &ChangeBatchKey) -> bool {
        &self.key == key
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use drasi_plugin_sdk::contracts::{
        ComponentId, GraphChangeBatch, GraphChangeCodec, PortId, ReactionOutput, ReactionOutputs,
        StreamId,
    };
    use drasi_plugin_sdk::types::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
    };
    use std::collections::BTreeMap;
    use std::sync::Arc;

    const COMPONENT_ID: &str = "b50ecd46-da38-5c2e-b0c9-c84623afc625";

    fn metadata() -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference::new(COMPONENT_ID, "r1"),
            labels: Arc::from([Arc::<str>::from("Room")]),
            effective_from: 1_000,
        }
    }

    fn room(name: &str) -> Element {
        let mut properties = ElementPropertyMap::new();
        properties.insert("name", ElementValue::String(name.into()));
        properties.insert("nickname", ElementValue::Null);
        Element::Node {
            metadata: metadata(),
            properties,
        }
    }

    fn notifications() -> Vec<ChangeNotification> {
        let envelope = GraphChangeCodec::encode_changes(
            &[
                SourceChange::Insert {
                    element: room("one"),
                },
                SourceChange::Update {
                    element: room("two"),
                    removed_properties: ["colour".to_owned()].into(),
                },
                SourceChange::Delete {
                    metadata: metadata(),
                },
            ],
            StreamId::try_new("db/out").unwrap(),
            9,
            DateTime::from_timestamp(10, 0),
        )
        .unwrap();
        let outputs = ReactionOutputs::new(BTreeMap::from([(
            "db".to_owned(),
            ReactionOutput {
                component: ComponentId::try_new(COMPONENT_ID).unwrap(),
                port: PortId::try_new("out").unwrap(),
                stream: StreamId::try_new("db/out").unwrap(),
            },
        )]))
        .unwrap();
        let output = outputs
            .output_for(&StreamId::try_new("db/out").unwrap())
            .unwrap();
        GraphChangeBatch::from_envelope(&envelope)
            .unwrap()
            .notifications(output)
    }

    #[test]
    fn changes_state_operation_identity_and_only_known_images() {
        let built: Vec<_> = notifications()
            .iter()
            .map(|notification| {
                build_proto_change(OutputFormat::CanonicalJson, notification).unwrap()
            })
            .collect();
        let operations: Vec<_> = built.iter().map(|built| built.operation).collect();
        assert_eq!(
            operations,
            [
                ProtoOperation::Add as i32,
                ProtoOperation::Patch as i32,
                ProtoOperation::Delete as i32
            ]
        );
        for built in &built {
            let change = built;
            assert_eq!(
                change.identity,
                Some(ElementIdentity {
                    namespace: COMPONENT_ID.into(),
                    id: "r1".into()
                })
            );
            assert_eq!(change.sequence, 9);
            assert!(change.before.is_none(), "unknown before stays absent");
            assert!(change.payload.is_some());
        }
        let patch = &built[1];
        assert_eq!(patch.removed_properties, ["colour"]);
        let after = patch.after.as_ref().unwrap();
        assert!(
            matches!(
                after.fields["nickname"].kind,
                Some(prost_types::value::Kind::NullValue(_))
            ),
            "an explicit null is not a removal"
        );
        assert!(built[2].after.is_none());
        assert_eq!(
            built[2].element.as_ref().unwrap().kind,
            Kind::Unspecified as i32,
            "an identity-only delete states no node/relation kind"
        );
    }

    #[test]
    fn batches_split_on_output_or_metadata_without_reordering() {
        let notifications = notifications();
        let key = ChangeBatchKey::new(&notifications[0], [("x".into(), "1".into())].into());
        let built: Vec<_> = notifications
            .iter()
            .map(|notification| {
                build_proto_change(OutputFormat::CanonicalJson, notification).unwrap()
            })
            .collect();
        let mut pending = PendingChanges::new(key.clone(), built[0].clone());
        pending.push(built[1].clone());
        assert!(pending.can_accept(&key));
        let mut other_port = key.clone();
        other_port.port =
            drasi_plugin_sdk::contracts::PortId::try_new("errors").expect("fixture PortId");
        assert!(
            !pending.can_accept(&other_port),
            "a second port of one component is another output"
        );
        assert_eq!(key.endpoint(), format!("{COMPONENT_ID}/out"));
        assert_eq!(
            key.output_identity(),
            OutputIdentity {
                alias: "db".into(),
                component: COMPONENT_ID.into(),
                port: "out".into()
            }
        );
        assert_eq!(pending.seen_sequence, 9);
        assert!(request_overhead(&key) > 0);
        assert!(change_wire_size(&built[0]) > 6);
        assert!(latest_change_timestamp(&pending.changes).is_some());
    }
}
