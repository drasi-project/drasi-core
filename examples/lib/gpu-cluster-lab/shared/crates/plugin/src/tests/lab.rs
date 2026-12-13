// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A lab scenario as the rows the simulator's inputs deliver.

use anyhow::{Context, Result};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use gpu_contracts::{fixtures, policy, Assignment, Configuration, Settings};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

use crate::rows::{table, ELIGIBILITY};

/// Namespace of the table rows.
pub(crate) const TABLES: &str = "postgres";
/// Namespace of the policy decisions.
pub(crate) const POLICY: &str = "policy";

/// A scenario: configuration, telemetry settings and the saved plan.
#[derive(Clone)]
pub(crate) struct Lab {
    pub configuration: Configuration,
    pub settings: BTreeMap<Uuid, Settings>,
    pub assignments: Vec<Assignment>,
    pub config_revision: u64,
    pub plan_version: u64,
    pub decision_id: Option<Uuid>,
}

pub(crate) fn metadata(namespace: &str, label: &str, key: &str) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new(namespace, &format!("{label}:{key}")),
        labels: Arc::from([Arc::from(label)]),
        effective_from: 1,
    }
}

pub(crate) fn node(namespace: &str, label: &str, key: &str, properties: Value) -> Element {
    Element::Node {
        metadata: metadata(namespace, label, key),
        properties: ElementPropertyMap::from(properties),
    }
}

/// `element` with its columns changed by `change`.
pub(crate) fn edit(element: &Element, change: impl FnOnce(&mut Map<String, Value>)) -> Element {
    let mut columns = element
        .properties()
        .map_iter(|name, value| (name.to_string(), Value::from(value)))
        .collect::<Map<_, _>>();
    change(&mut columns);
    Element::Node {
        metadata: element.metadata().clone(),
        properties: ElementPropertyMap::from(Value::Object(columns)),
    }
}

pub(crate) fn inserts(elements: impl IntoIterator<Item = Element>) -> Vec<SourceChange> {
    elements
        .into_iter()
        .map(|element| SourceChange::Insert { element })
        .collect()
}

pub(crate) fn replaces(elements: impl IntoIterator<Item = Element>) -> Vec<SourceChange> {
    elements
        .into_iter()
        .map(|element| SourceChange::Replace { element })
        .collect()
}

pub(crate) fn delete(namespace: &str, label: &str, key: &str) -> SourceChange {
    SourceChange::Delete {
        metadata: metadata(namespace, label, key),
    }
}

/// A table row as the relay delivers it: revisions are integers, and the row
/// has columns the simulator does not read.
fn row<T: Serialize>(value: &T) -> Result<Value> {
    let mut row = serde_json::to_value(value)?;
    let columns = row.as_object_mut().context("a row is a record")?;
    for name in ["revision", "workload_revision"] {
        let Some(revision) = columns.get(name).and_then(Value::as_str) else {
            continue;
        };
        let revision: u64 = revision.parse()?;
        columns.insert(name.into(), json!(revision));
    }
    columns.insert("updated_at".into(), json!("2026-12-13T10:00:00.000Z"));
    Ok(row)
}

impl Lab {
    /// A scenario of `gpu_contracts::fixtures` with its plan saved as
    /// version 1.
    pub(crate) fn load(name: &str) -> Result<Self> {
        let fixture = fixtures::load(name)?;
        Ok(Self {
            configuration: fixture.configuration,
            settings: fixture.settings,
            assignments: fixture.assignments,
            config_revision: 1,
            plan_version: 1,
            decision_id: Some(Uuid::new_v4()),
        })
    }

    /// One cluster, six GPUs, four workloads of two replicas.
    pub(crate) fn baseline() -> Result<Self> {
        Self::load("baseline")
    }

    /// This scenario with the second replica of `embeddings` moved from
    /// `inference-c/1` to `inference-a/1`, saved as the next plan version.
    pub(crate) fn moved(&self) -> Result<Self> {
        let mut next = self.clone();
        let embeddings = self.workload_id("embeddings")?;
        let target = self.gpu_id("inference-a/1")?;
        for assignment in &mut next.assignments {
            if assignment.workload_id == embeddings && assignment.replica_index == 1 {
                assignment.gpu_id = target;
            }
        }
        next.plan_version += 1;
        next.decision_id = Some(Uuid::new_v4());
        Ok(next)
    }

    pub(crate) fn gpu_id(&self, name: &str) -> Result<Uuid> {
        self.configuration
            .gpus
            .values()
            .find(|gpu| gpu.name == name)
            .map(|gpu| gpu.gpu_id)
            .with_context(|| format!("GPU {name}"))
    }

    pub(crate) fn workload_id(&self, name: &str) -> Result<Uuid> {
        self.configuration
            .workloads
            .values()
            .find(|workload| workload.name == name)
            .map(|workload| workload.workload_id)
            .with_context(|| format!("workload {name}"))
    }

    pub(crate) fn fleet_state(&self) -> Element {
        node(
            TABLES,
            table::FLEET,
            "demo",
            json!({
                "fleet_id": "demo",
                "scenario": "baseline",
                "config_revision": self.config_revision,
                "plan_version": self.plan_version,
                "plan_decision_id": self.decision_id.map(|id| id.to_string()),
                "plan_config_revision": self.config_revision,
                "plan_committed_at": "2026-12-13T10:00:00.000Z",
            }),
        )
    }

    pub(crate) fn gpu(&self, gpu_id: Uuid) -> Result<Element> {
        let gpu = self.configuration.gpus.get(&gpu_id).context("GPU")?;
        Ok(node(TABLES, table::GPUS, &gpu_id.to_string(), row(gpu)?))
    }

    pub(crate) fn telemetry(&self, gpu_id: Uuid) -> Result<Element> {
        let settings = self.settings.get(&gpu_id).context("telemetry")?;
        Ok(node(
            TABLES,
            table::TELEMETRY,
            &gpu_id.to_string(),
            row(settings)?,
        ))
    }

    pub(crate) fn assignment(assignment: &Assignment) -> Result<Element> {
        let mut columns = row(assignment)?;
        columns["fleet_id"] = json!("demo");
        Ok(node(
            TABLES,
            table::ASSIGNMENTS,
            &format!("{}/{}", assignment.workload_id, assignment.replica_index),
            columns,
        ))
    }

    pub(crate) fn plan_rows(&self) -> Result<Vec<Element>> {
        self.assignments.iter().map(Self::assignment).collect()
    }

    /// Every table row of the scenario, and one of a table the simulator
    /// does not read.
    pub(crate) fn tables(&self) -> Result<Vec<Element>> {
        let config = &self.configuration;
        let mut rows = vec![self.fleet_state()];
        for cluster in config.clusters.values() {
            rows.push(node(
                TABLES,
                table::CLUSTERS,
                &cluster.cluster_id,
                row(cluster)?,
            ));
        }
        for policy in config.policies.values() {
            rows.push(node(
                TABLES,
                table::POLICIES,
                &policy.policy_id,
                row(policy)?,
            ));
        }
        for profile in config.data_profiles.values() {
            rows.push(node(
                TABLES,
                table::DATA_PROFILES,
                &profile.data_profile_id,
                row(profile)?,
            ));
        }
        for workload in config.workloads.values() {
            rows.push(node(
                TABLES,
                table::WORKLOADS,
                &workload.workload_id.to_string(),
                row(workload)?,
            ));
        }
        for gpu_id in config.gpus.keys() {
            rows.push(self.gpu(*gpu_id)?);
            rows.push(self.telemetry(*gpu_id)?);
        }
        rows.extend(self.plan_rows()?);
        rows.push(node(
            TABLES,
            "fleet_events",
            "db/1",
            json!({
                "event_id": "db/1",
                "sequence": 1,
                "fleet_id": "demo",
                "time_ms": 1,
                "component": "control",
                "kind": "scenario-loaded",
                "message": "Scenario baseline loaded.",
                "decision_id": null,
                "plan_version": null,
            }),
        ));
        Ok(rows)
    }

    /// One policy decision row.
    pub(crate) fn decision(
        &self,
        workload_id: Uuid,
        cluster_id: &str,
        status: &str,
        authorization: Option<&str>,
        reasons: &[&str],
    ) -> Result<Element> {
        let config = &self.configuration;
        let workload = config.workloads.get(&workload_id).context("workload")?;
        let cluster = config.clusters.get(cluster_id).context("cluster")?;
        let key = policy::pair_key(workload_id, cluster_id);
        let context_key = policy::context_key(config, workload, cluster);
        Ok(node(
            POLICY,
            ELIGIBILITY,
            &key,
            json!({
                "id": key,
                "workload_id": workload_id.to_string(),
                "cluster_id": cluster_id,
                "context_key": context_key,
                "input_fingerprint": context_key,
                "authorization": authorization,
                "reasons": reasons,
                "status": status,
                "error": null,
                "policy_hash": policy::bundle_hash(),
            }),
        ))
    }

    /// The decision of the lab's policy for every workload and cluster.
    pub(crate) fn decisions(&self) -> Result<Vec<Element>> {
        policy::reference_decisions(&self.configuration, &policy::bundle_hash())
            .iter()
            .map(|decision| {
                let reasons = decision.reasons.clone().unwrap_or_default();
                self.decision(
                    decision.workload_id,
                    &decision.cluster_id,
                    decision.status.as_deref().unwrap_or("decided"),
                    decision.authorization.as_deref(),
                    &reasons.iter().map(String::as_str).collect::<Vec<_>>(),
                )
            })
            .collect()
    }

    /// The changes that replace this scenario's saved plan with `next`'s:
    /// the `fleet_state` row and every plan row that differs.
    pub(crate) fn plan_changes(&self, next: &Self) -> Result<Vec<SourceChange>> {
        let mut changes = vec![SourceChange::Replace {
            element: next.fleet_state(),
        }];
        for assignment in &self.assignments {
            if !next.assignments.iter().any(|a| a.key() == assignment.key()) {
                changes.push(delete(
                    TABLES,
                    table::ASSIGNMENTS,
                    &format!("{}/{}", assignment.workload_id, assignment.replica_index),
                ));
            }
        }
        for assignment in &next.assignments {
            let element = Self::assignment(assignment)?;
            match self
                .assignments
                .iter()
                .find(|a| a.key() == assignment.key())
            {
                Some(current) if current == assignment => {}
                Some(_) => changes.push(SourceChange::Replace { element }),
                None => changes.push(SourceChange::Insert { element }),
            }
        }
        Ok(changes)
    }
}
