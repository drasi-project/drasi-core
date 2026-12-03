// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Synthetic data generation: one tick yields the changes the source emits
//! for it, in order.

use crate::config::DataType;
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::types::schema::{
    NodeSchema, PropertySchema, PropertyType, RelationSchema, SourceSchema,
};
use ordered_float::OrderedFloat;
use rand::Rng;
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

/// Node label of the `counter` data type.
pub const COUNTER_LABEL: &str = "Counter";
/// Node label of the `sensorReading` data type.
pub const SENSOR_LABEL: &str = "SensorReading";
/// Node label of the `generic` data type.
pub const GENERIC_LABEL: &str = "Generic";
/// Relation label of the sensor mesh.
pub const CONNECTED_TO: &str = "CONNECTED_TO";
/// The `message` property of every `generic` node.
pub const GENERIC_MESSAGE: &str = "Generic mock data";

/// The wall-clock time of one tick: element `effective_from` (Unix
/// milliseconds) and the `timestamp` property (RFC 3339 string).
#[derive(Clone, Debug)]
pub(crate) struct TickTime {
    pub millis: u64,
    pub timestamp: Arc<str>,
}

impl TickTime {
    pub(crate) fn now() -> Self {
        let now = chrono::Utc::now();
        Self {
            millis: u64::try_from(now.timestamp_millis()).unwrap_or_default(),
            timestamp: Arc::from(now.to_rfc3339()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MeshEdge {
    pub from: u32,
    pub to: u32,
    pub id: String,
    pub chord: bool,
}

#[derive(Debug, Default)]
struct Mesh {
    seeded: bool,
    edges: Vec<MeshEdge>,
    next_chord: u32,
}

/// Generator state. It lives as long as the component object, so a
/// stopped and restarted source continues its element IDs and keeps the
/// sensors it has already inserted.
pub(crate) struct Generator {
    data_type: DataType,
    source: Arc<str>,
    tick: u64,
    seen: BTreeSet<u32>,
    mesh: Mesh,
}

impl Generator {
    pub(crate) fn new(data_type: DataType, source: &str) -> Self {
        Self {
            data_type,
            source: Arc::from(source),
            tick: 0,
            seen: BTreeSet::new(),
            mesh: Mesh::default(),
        }
    }

    /// Returns the changes of the next tick, in order.
    pub(crate) fn tick(&mut self, rng: &mut impl Rng, at: &TickTime) -> Vec<SourceChange> {
        self.tick = self.tick.saturating_add(1);
        let tick = self.tick;
        match self.data_type.clone() {
            DataType::Counter {} => {
                let mut properties = ElementPropertyMap::new();
                properties.insert("value", ElementValue::Integer(tick_value(tick)));
                properties.insert("timestamp", ElementValue::String(at.timestamp.clone()));
                vec![SourceChange::Insert {
                    element: self.node(&format!("counter_{tick}"), COUNTER_LABEL, properties, at),
                }]
            }
            DataType::Generic {} => {
                let mut properties = ElementPropertyMap::new();
                properties.insert("value", ElementValue::Integer(i64::from(rng.gen::<i32>())));
                properties.insert("message", ElementValue::String(Arc::from(GENERIC_MESSAGE)));
                properties.insert("timestamp", ElementValue::String(at.timestamp.clone()));
                vec![SourceChange::Insert {
                    element: self.node(&format!("generic_{tick}"), GENERIC_LABEL, properties, at),
                }]
            }
            DataType::SensorReading { sensor_count, mesh } => {
                // With a mesh, insert sensors 0..n-1 in order first so the
                // mesh can appear as soon as every node exists.
                let sensor = if mesh {
                    (0..sensor_count)
                        .find(|id| !self.seen.contains(id))
                        .unwrap_or_else(|| rng.gen_range(0..sensor_count))
                } else {
                    rng.gen_range(0..sensor_count)
                };
                let id = format!("sensor_{sensor}");
                let mut properties = ElementPropertyMap::new();
                properties.insert("sensor_id", ElementValue::String(Arc::from(id.as_str())));
                properties.insert(
                    "temperature",
                    ElementValue::Float(OrderedFloat(20.0 + rng.gen::<f64>() * 10.0)),
                );
                properties.insert(
                    "humidity",
                    ElementValue::Float(OrderedFloat(40.0 + rng.gen::<f64>() * 20.0)),
                );
                properties.insert("timestamp", ElementValue::String(at.timestamp.clone()));
                let element = self.node(&id, SENSOR_LABEL, properties, at);
                let mut changes = vec![if self.seen.insert(sensor) {
                    SourceChange::Insert { element }
                } else {
                    SourceChange::update(element)
                }];
                if mesh {
                    changes.extend(self.mesh_tick(rng, sensor_count, at));
                }
                changes
            }
        }
    }

    fn node(
        &self,
        id: &str,
        label: &str,
        properties: ElementPropertyMap,
        at: &TickTime,
    ) -> Element {
        Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(&self.source, id),
                labels: Arc::from([Arc::from(label)]),
                effective_from: at.millis,
            },
            properties,
        }
    }

    fn mesh_tick(
        &mut self,
        rng: &mut impl Rng,
        sensor_count: u32,
        at: &TickTime,
    ) -> Vec<SourceChange> {
        if sensor_count < 2 || self.seen.len() < sensor_count as usize {
            return Vec::new();
        }
        if !self.mesh.seeded {
            self.mesh.edges = initial_mesh_edges(sensor_count);
            self.mesh.next_chord = self.mesh.edges.iter().filter(|edge| edge.chord).count() as u32;
            self.mesh.seeded = true;
            return self
                .mesh
                .edges
                .iter()
                .map(|edge| SourceChange::Insert {
                    element: self.relation(edge, random_strength(rng), at),
                })
                .collect();
        }
        if self.mesh.edges.is_empty() {
            return Vec::new();
        }
        let tick = self.tick;
        if tick.is_multiple_of(7) {
            if let Some(index) = self.mesh.edges.iter().position(|edge| edge.chord) {
                let existing: HashSet<(u32, u32)> = self
                    .mesh
                    .edges
                    .iter()
                    .map(|edge| (edge.from, edge.to))
                    .collect();
                let Some(edge) =
                    replacement_chord(rng, &existing, sensor_count, self.mesh.next_chord)
                else {
                    return Vec::new();
                };
                let old = self.mesh.edges.remove(index);
                self.mesh.next_chord = self.mesh.next_chord.saturating_add(1);
                self.mesh.edges.push(edge.clone());
                return vec![
                    SourceChange::Delete {
                        metadata: ElementMetadata {
                            reference: ElementReference::new(&self.source, &old.id),
                            labels: Arc::from([Arc::from(CONNECTED_TO)]),
                            effective_from: at.millis,
                        },
                    },
                    SourceChange::Insert {
                        element: self.relation(&edge, random_strength(rng), at),
                    },
                ];
            }
        }
        if tick.is_multiple_of(3) {
            let index = (tick % self.mesh.edges.len() as u64) as usize;
            let edge = self.mesh.edges[index].clone();
            return vec![SourceChange::update(self.relation(
                &edge,
                random_strength(rng),
                at,
            ))];
        }
        Vec::new()
    }

    fn relation(&self, edge: &MeshEdge, strength: f64, at: &TickTime) -> Element {
        let mut properties = ElementPropertyMap::new();
        properties.insert("strength", ElementValue::Float(OrderedFloat(strength)));
        Element::Relation {
            metadata: ElementMetadata {
                reference: ElementReference::new(&self.source, &edge.id),
                labels: Arc::from([Arc::from(CONNECTED_TO)]),
                effective_from: at.millis,
            },
            properties,
            in_node: ElementReference::new(&self.source, &format!("sensor_{}", edge.from)),
            out_node: ElementReference::new(&self.source, &format!("sensor_{}", edge.to)),
        }
    }

    #[cfg(test)]
    pub(crate) fn mesh_edges(&self) -> &[MeshEdge] {
        &self.mesh.edges
    }
}

fn tick_value(tick: u64) -> i64 {
    i64::try_from(tick).unwrap_or(i64::MAX)
}

fn random_strength(rng: &mut impl Rng) -> f64 {
    0.3 + rng.gen::<f64>() * 0.7
}

/// Returns the sensor mesh: a ring `sensor_i -> sensor_(i+1)` plus about a
/// third as many chords.
pub(crate) fn initial_mesh_edges(sensor_count: u32) -> Vec<MeshEdge> {
    let mut edges = Vec::new();
    if sensor_count < 2 {
        return edges;
    }
    for from in 0..sensor_count {
        edges.push(MeshEdge {
            from,
            to: (from + 1) % sensor_count,
            id: format!("mesh_ring_{from}"),
            chord: false,
        });
    }
    let chords = (sensor_count / 3).max(1).min(sensor_count - 1);
    let span = (sensor_count / 2).max(2);
    for k in 0..chords {
        let from = ((u64::from(k) * 2) % u64::from(sensor_count)) as u32;
        let to = ((u64::from(from) + u64::from(span)) % u64::from(sensor_count)) as u32;
        if from == to || to == (from + 1) % sensor_count || from == (to + 1) % sensor_count {
            continue;
        }
        edges.push(MeshEdge {
            from,
            to,
            id: format!("mesh_chord_{k}"),
            chord: true,
        });
    }
    edges
}

fn replacement_chord(
    rng: &mut impl Rng,
    existing: &HashSet<(u32, u32)>,
    sensor_count: u32,
    next_chord: u32,
) -> Option<MeshEdge> {
    if sensor_count < 2 {
        return None;
    }
    let chord = |from, to| MeshEdge {
        from,
        to,
        id: format!("mesh_chord_{next_chord}"),
        chord: true,
    };
    for _ in 0..16 {
        let from = rng.gen_range(0..sensor_count);
        let to = rng.gen_range(0..sensor_count);
        if from != to && !existing.contains(&(from, to)) {
            return Some(chord(from, to));
        }
    }
    (0..sensor_count)
        .flat_map(|from| (0..sensor_count).map(move |to| (from, to)))
        .find(|&(from, to)| from != to && !existing.contains(&(from, to)))
        .map(|(from, to)| chord(from, to))
}

fn property(name: &str, data_type: PropertyType) -> PropertySchema {
    PropertySchema {
        name: name.into(),
        data_type: Some(data_type),
        description: None,
    }
}

/// Returns the data schema a source with `data_type` emits.
pub fn schema(data_type: &DataType) -> SourceSchema {
    let (label, properties) = match data_type {
        DataType::Counter {} => (
            COUNTER_LABEL,
            vec![
                property("value", PropertyType::Integer),
                property("timestamp", PropertyType::Timestamp),
            ],
        ),
        DataType::SensorReading { .. } => (
            SENSOR_LABEL,
            vec![
                property("sensor_id", PropertyType::String),
                property("temperature", PropertyType::Float),
                property("humidity", PropertyType::Float),
                property("timestamp", PropertyType::Timestamp),
            ],
        ),
        DataType::Generic {} => (
            GENERIC_LABEL,
            vec![
                property("value", PropertyType::Integer),
                property("message", PropertyType::String),
                property("timestamp", PropertyType::Timestamp),
            ],
        ),
    };
    let relations = match data_type {
        DataType::SensorReading { mesh: true, .. } => vec![RelationSchema {
            label: CONNECTED_TO.into(),
            from: Some(SENSOR_LABEL.into()),
            to: Some(SENSOR_LABEL.into()),
            properties: vec![PropertySchema {
                name: "strength".into(),
                data_type: Some(PropertyType::Float),
                description: Some("Link strength in the sensor mesh".into()),
            }],
        }],
        _ => Vec::new(),
    };
    SourceSchema {
        nodes: vec![NodeSchema {
            label: label.into(),
            properties,
        }],
        relations,
    }
}
