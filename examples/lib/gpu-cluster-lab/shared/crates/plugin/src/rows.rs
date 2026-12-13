// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The current rows of the simulator's inputs.
//!
//! Every input arrives on the one input port as graph nodes; the node label
//! says which row it is. Nodes with other labels are not retained. A batch of
//! changes is staged against the retained rows and committed as a whole, so a
//! change that cannot be applied leaves the rows as they were.

use anyhow::{bail, ensure, Context, Result};
use drasi_plugin_sdk::contracts::{ElementImage, ElementPatch};
use drasi_plugin_sdk::types::models::{Element, ElementReference, SourceChange};
use std::collections::HashMap;

/// A row's columns, by name.
pub(crate) type Properties = serde_json::Map<String, serde_json::Value>;

/// Labels of the database tables the simulator reads.
pub(crate) mod table {
    pub(crate) const CLUSTERS: &str = "regional_clusters";
    pub(crate) const POLICIES: &str = "placement_policies";
    pub(crate) const DATA_PROFILES: &str = "data_profiles";
    pub(crate) const GPUS: &str = "gpu_inventory";
    pub(crate) const TELEMETRY: &str = "gpu_telemetry";
    pub(crate) const WORKLOADS: &str = "workload_requirements";
    pub(crate) const FLEET: &str = "fleet_state";
    pub(crate) const ASSIGNMENTS: &str = "gpu_plan_assignments";

    pub(crate) const ALL: [&str; 8] = [
        CLUSTERS,
        POLICIES,
        DATA_PROFILES,
        GPUS,
        TELEMETRY,
        WORKLOADS,
        FLEET,
        ASSIGNMENTS,
    ];
}

/// Label of the policy decisions, one per workload and cluster.
pub(crate) const ELIGIBILITY: &str = "PlacementEligibility";

/// The most rows retained. The database bounds every table the simulator
/// reads far below this; a larger input is refused instead of retained.
const MAX_ROWS: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Table,
    Policy,
}

fn kind(element: &Element) -> Option<Kind> {
    let Element::Node { metadata, .. } = element else {
        return None;
    };
    metadata.labels.iter().find_map(|label| {
        if table::ALL.contains(&&**label) {
            Some(Kind::Table)
        } else if &**label == ELIGIBILITY {
            Some(Kind::Policy)
        } else {
            None
        }
    })
}

/// Which inputs a batch of changes touched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Touched {
    /// A row of one of the database tables.
    pub tables: bool,
    /// A policy decision.
    pub policy: bool,
}

impl Touched {
    fn mark(&mut self, kind: Kind) {
        match kind {
            Kind::Table => self.tables = true,
            Kind::Policy => self.policy = true,
        }
    }
}

/// A batch of changes checked against the retained rows and not yet applied.
pub(crate) struct Staged {
    rows: HashMap<ElementReference, Option<Element>>,
    touched: Touched,
}

/// The retained rows, by element identity.
#[derive(Default)]
pub(crate) struct Rows {
    elements: HashMap<ElementReference, Element>,
}

impl Rows {
    /// Checks `changes` against the retained rows without applying them.
    ///
    /// # Errors
    ///
    /// Returns an error for a malformed change, a patch of a row that is not
    /// retained, a scheduled notification, and a batch that would retain more
    /// than the row limit.
    pub(crate) fn stage(&self, changes: Vec<SourceChange>) -> Result<Staged> {
        let mut rows: HashMap<ElementReference, Option<Element>> = HashMap::new();
        let mut touched = Touched::default();
        let retained = |rows: &HashMap<ElementReference, Option<Element>>,
                        reference: &ElementReference| match rows
            .get(reference)
        {
            Some(staged) => staged.clone(),
            None => self.elements.get(reference).cloned(),
        };
        for change in changes {
            change.validate()?;
            match change {
                SourceChange::Insert { element } | SourceChange::Replace { element } => {
                    let reference = element.metadata().reference.clone();
                    let before = retained(&rows, &reference);
                    if let Some(kind) = before.as_ref().and_then(kind) {
                        touched.mark(kind);
                    }
                    match kind(&element) {
                        Some(kind) => {
                            touched.mark(kind);
                            rows.insert(reference, Some(element));
                        }
                        // No longer a row this model reads.
                        None if before.is_some() => {
                            rows.insert(reference, None);
                        }
                        None => {}
                    }
                }
                SourceChange::Update {
                    element,
                    removed_properties,
                } => {
                    let reference = element.metadata().reference.clone();
                    let Some(base) = retained(&rows, &reference) else {
                        ensure!(
                            kind(&element).is_none(),
                            "the change to {reference} sets some properties of a row the \
                             telemetry simulator does not hold"
                        );
                        continue;
                    };
                    let patch = ElementPatch::try_new(
                        ElementImage::try_from(element)?,
                        removed_properties,
                    )?;
                    let patched = patch.apply_to(Some(&base))?;
                    if let Some(kind) = kind(&base) {
                        touched.mark(kind);
                    }
                    match kind(&patched) {
                        Some(kind) => {
                            touched.mark(kind);
                            rows.insert(reference, Some(patched));
                        }
                        None => {
                            rows.insert(reference, None);
                        }
                    }
                }
                SourceChange::Delete { metadata } => {
                    if let Some(before) = retained(&rows, &metadata.reference) {
                        if let Some(kind) = kind(&before) {
                            touched.mark(kind);
                        }
                        rows.insert(metadata.reference, None);
                    }
                }
                SourceChange::Future { .. } => {
                    bail!("the telemetry simulator does not accept scheduled notifications")
                }
            }
        }
        let mut count = self.elements.len();
        for (reference, element) in &rows {
            match (self.elements.contains_key(reference), element.is_some()) {
                (false, true) => count += 1,
                (true, false) => count = count.saturating_sub(1),
                _ => {}
            }
        }
        ensure!(
            count <= MAX_ROWS,
            "the telemetry simulator's inputs would hold {count} rows, more than {MAX_ROWS}"
        );
        Ok(Staged { rows, touched })
    }

    /// Applies a staged batch and says which inputs it touched.
    pub(crate) fn commit(&mut self, staged: Staged) -> Touched {
        for (reference, element) in staged.rows {
            match element {
                Some(element) => {
                    self.elements.insert(reference, element);
                }
                None => {
                    self.elements.remove(&reference);
                }
            }
        }
        staged.touched
    }

    /// Stages and applies `changes`.
    ///
    /// # Errors
    ///
    /// As [`Self::stage`]; the rows are then unchanged.
    pub(crate) fn apply(&mut self, changes: Vec<SourceChange>) -> Result<Touched> {
        let staged = self.stage(changes)?;
        Ok(self.commit(staged))
    }

    /// Forgets every row.
    pub(crate) fn clear(&mut self) {
        self.elements.clear();
    }

    /// The rows carrying `label`, each with its element identity, in identity
    /// order.
    pub(crate) fn of(&self, label: &str) -> Vec<(String, Properties)> {
        let mut rows = self
            .elements
            .iter()
            .filter(|(_, element)| {
                element
                    .metadata()
                    .labels
                    .iter()
                    .any(|candidate| &**candidate == label)
            })
            .map(|(reference, element)| {
                (
                    reference.to_string(),
                    element
                        .properties()
                        .map_iter(|name, value| (name.to_string(), serde_json::Value::from(value)))
                        .collect::<Properties>(),
                )
            })
            .collect::<Vec<_>>();
        rows.sort_by(|left, right| left.0.cmp(&right.0));
        rows
    }
}

/// The one row carrying `label`, if there is one.
///
/// # Errors
///
/// Returns an error when several rows carry it.
pub(crate) fn single(rows: &Rows, label: &str) -> Result<Option<(String, Properties)>> {
    let mut found = rows.of(label);
    ensure!(
        found.len() <= 1,
        "expected one {label} row, found {}",
        found.len()
    );
    Ok(found.pop())
}

/// Describes a row in an error.
pub(crate) fn described(label: &str, identity: &str) -> String {
    format!("{label} row {identity}")
}

/// Adds the row to an error.
pub(crate) fn in_row<T>(result: Result<T>, label: &str, identity: &str) -> Result<T> {
    result.with_context(|| described(label, identity))
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::types::models::{ElementMetadata, ElementPropertyMap};
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::sync::Arc;

    fn node(label: &str, id: &str, value: serde_json::Value) -> Element {
        Element::Node {
            metadata: metadata(label, id),
            properties: ElementPropertyMap::from(value),
        }
    }

    fn metadata(label: &str, id: &str) -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference::new("tables", id),
            labels: Arc::from([Arc::from(label)]),
            effective_from: 1,
        }
    }

    #[test]
    fn rows_are_kept_by_label_and_other_labels_are_ignored() -> Result<()> {
        let mut rows = Rows::default();
        let touched = rows.apply(vec![
            SourceChange::Insert {
                element: node(table::CLUSTERS, "c/2", json!({"cluster_id": "b"})),
            },
            SourceChange::Insert {
                element: node(table::CLUSTERS, "c/1", json!({"cluster_id": "a"})),
            },
            SourceChange::Insert {
                element: node("fleet_events", "e/1", json!({"event_id": "db/1"})),
            },
        ])?;
        assert_eq!(
            touched,
            Touched {
                tables: true,
                policy: false
            }
        );
        let clusters = rows.of(table::CLUSTERS);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].1["cluster_id"], json!("a"));
        assert!(rows.of("fleet_events").is_empty());

        // A change to a row that is not read touches nothing.
        let touched = rows.apply(vec![SourceChange::Delete {
            metadata: metadata("fleet_events", "e/1"),
        }])?;
        assert_eq!(touched, Touched::default());

        let touched = rows.apply(vec![SourceChange::Insert {
            element: node(ELIGIBILITY, "p/1", json!({"id": "w/c"})),
        }])?;
        assert_eq!(
            touched,
            Touched {
                tables: false,
                policy: true
            }
        );
        Ok(())
    }

    #[test]
    fn a_patch_merges_into_the_held_row_and_a_delete_removes_it() -> Result<()> {
        let mut rows = Rows::default();
        rows.apply(vec![SourceChange::Insert {
            element: node(
                table::TELEMETRY,
                "t/1",
                json!({"gpu_id": "g", "powered_on": true, "note": "x"}),
            ),
        }])?;
        rows.apply(vec![SourceChange::Update {
            element: node(table::TELEMETRY, "t/1", json!({"powered_on": false})),
            removed_properties: BTreeSet::from(["note".to_owned()]),
        }])?;
        let held = rows.of(table::TELEMETRY);
        assert_eq!(
            serde_json::Value::Object(held[0].1.clone()),
            json!({"gpu_id": "g", "powered_on": false})
        );
        rows.apply(vec![SourceChange::Delete {
            metadata: metadata(table::TELEMETRY, "t/1"),
        }])?;
        assert!(rows.of(table::TELEMETRY).is_empty());
        Ok(())
    }

    #[test]
    fn a_batch_that_cannot_be_applied_changes_nothing() -> Result<()> {
        let mut rows = Rows::default();
        rows.apply(vec![SourceChange::Insert {
            element: node(table::FLEET, "f/1", json!({"fleet_id": "demo"})),
        }])?;
        let refused = rows.apply(vec![
            SourceChange::Delete {
                metadata: metadata(table::FLEET, "f/1"),
            },
            // A patch of a row that was never held.
            SourceChange::update(node(table::GPUS, "g/1", json!({"name": "n"}))),
        ]);
        assert!(refused.is_err());
        assert_eq!(rows.of(table::FLEET).len(), 1);
        assert!(single(&rows, table::FLEET)?.is_some());

        // A patch of a row with another label is not this model's concern.
        rows.apply(vec![SourceChange::update(node(
            "placement_decisions",
            "d/1",
            json!({"summary": "s"}),
        ))])?;
        Ok(())
    }

    #[test]
    fn more_than_one_row_is_not_a_single_row() -> Result<()> {
        let mut rows = Rows::default();
        rows.apply(vec![
            SourceChange::Insert {
                element: node(table::FLEET, "f/1", json!({"fleet_id": "demo"})),
            },
            SourceChange::Insert {
                element: node(table::FLEET, "f/2", json!({"fleet_id": "demo"})),
            },
        ])?;
        assert!(single(&rows, table::FLEET).is_err());
        rows.clear();
        assert!(single(&rows, table::FLEET)?.is_none());
        Ok(())
    }
}
