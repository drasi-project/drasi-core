// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The lab's scenarios: a configuration, telemetry settings and a saved plan.
//!
//! Scenario data exists only here. Every [`load`] gives each GPU and workload
//! a new identity, so nothing of an earlier load survives a scenario change.

use super::*;

pub const NAMES: [&str; 3] = ["baseline", "fragmentation", "regional-boundary"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fixture {
    pub name: String,
    pub configuration: Configuration,
    pub settings: BTreeMap<Uuid, Settings>,
    pub assignments: Vec<Assignment>,
}

pub fn data_catalog() -> Configuration {
    let mut config = Configuration::default();
    for (customer, data, policy, purpose, class, regions, authority) in [
        (
            "customer-eu",
            "customer-eu-documents",
            "customer-eu-processing",
            "customer-support",
            "restricted",
            vec!["westeurope", "northeurope"],
            "customer-eu-contract-v1",
        ),
        (
            "demo",
            "demo-open",
            "demo-permissive",
            "demo",
            "synthetic",
            vec!["*"],
            "demo-fixture",
        ),
    ] {
        config.policies.insert(
            policy.into(),
            Policy {
                policy_id: policy.into(),
                name: policy.into(),
                customer_id: customer.into(),
                allowed_regions: regions.into_iter().map(str::to_owned).collect(),
                allowed_purposes: BTreeSet::from([purpose.into()]),
                allowed_classifications: BTreeSet::from([class.into()]),
                authority_ref: authority.into(),
                revision: 1,
            },
        );
        config.data_profiles.insert(
            data.into(),
            DataProfile {
                data_profile_id: data.into(),
                customer_id: customer.into(),
                classification: class.into(),
                policy_id: policy.into(),
                authority_ref: authority.into(),
                revision: 1,
            },
        );
    }
    config
}

pub fn load(name: &str) -> Result<Fixture> {
    ensure!(NAMES.contains(&name), "unknown fixture {name}");
    let regional = name == "regional-boundary";
    let mut config = data_catalog();
    let (data, purpose) = if regional {
        ("customer-eu-documents", "customer-support")
    } else {
        ("demo-open", "demo")
    };
    let mut topology = vec![(
        "eu-primary",
        "westeurope",
        vec!["inference-a", "inference-b", "inference-c"],
    )];
    if regional {
        topology.extend([
            (
                "eu-recovery",
                "northeurope",
                vec!["recovery-a", "recovery-b"],
            ),
            ("us-spare", "eastus", vec!["us-a", "us-b"]),
        ]);
    }
    let mut settings = BTreeMap::new();
    let mut slots = BTreeMap::new();
    for (cluster, region, hosts) in topology {
        config.clusters.insert(
            cluster.into(),
            Cluster {
                cluster_id: cluster.into(),
                name: cluster.into(),
                region: region.into(),
                revision: 1,
            },
        );
        for host in hosts {
            for slot in 0..2 {
                let gpu = Gpu::new(host, cluster, slot);
                slots.insert((host, slot), gpu.gpu_id);
                settings.insert(gpu.gpu_id, Settings::baseline(gpu.gpu_id));
                config.gpus.insert(gpu.gpu_id, gpu);
            }
        }
    }
    let specs = if name == "fragmentation" {
        vec![
            ("chat-alpha", "chat-v1"),
            ("chat-bravo", "chat-v1"),
            ("chat-charlie", "chat-v1"),
        ]
    } else {
        vec![
            ("assistant", "assistant-v1"),
            ("chat", "chat-v1"),
            ("embeddings", "embeddings-v1"),
            ("reranker", "reranker-v1"),
        ]
    };
    let mut ids = BTreeMap::new();
    for (name, profile) in specs {
        let w = Workload::from_profile(name, profile, 2, data, purpose)?;
        ids.insert(name, w.workload_id);
        config.workloads.insert(w.workload_id, w);
    }
    let layout = if name == "fragmentation" {
        vec![
            ("chat-alpha", 0, "inference-a", 0),
            ("chat-bravo", 0, "inference-a", 1),
            ("chat-alpha", 1, "inference-b", 0),
            ("chat-charlie", 0, "inference-b", 1),
            ("chat-bravo", 1, "inference-c", 0),
            ("chat-charlie", 1, "inference-c", 1),
        ]
    } else {
        vec![
            ("assistant", 0, "inference-a", 0),
            ("chat", 0, "inference-a", 1),
            ("assistant", 1, "inference-b", 0),
            ("embeddings", 0, "inference-b", 1),
            ("reranker", 0, "inference-b", 1),
            ("chat", 1, "inference-c", 0),
            ("reranker", 1, "inference-c", 0),
            ("embeddings", 1, "inference-c", 1),
        ]
    };
    let mut assignments: Vec<_> = layout
        .into_iter()
        .map(|(name, index, host, slot)| {
            Assignment::new(&config.workloads[&ids[name]], index, slots[&(host, slot)])
        })
        .collect();
    assignments.sort();
    config.validate()?;
    validate_settings(&config, &settings)?;
    validate_assignments(&config, &baseline_capacities(&config), &assignments)?;
    Ok(Fixture {
        name: name.into(),
        configuration: config,
        settings,
        assignments,
    })
}

/// One row of a published table as the graph receives it from the
/// PostgreSQL source.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub table: &'static str,
    /// The row's key columns, joined with `/`.
    pub key: String,
    /// Every column the database does not fill itself (`updated_at`,
    /// `plan_committed_at`), with `bigint` columns as integers.
    pub columns: serde_json::Value,
}

/// The `bigint` columns the row types write as decimal text.
const INTEGER_COLUMNS: [&str; 5] = [
    "revision",
    "workload_revision",
    "config_revision",
    "plan_version",
    "plan_config_revision",
];

fn row<T: Serialize>(table: &'static str, key: String, value: &T) -> Result<Row> {
    let mut columns = serde_json::to_value(value)?;
    let record = columns
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("a {table} row is not a record"))?;
    for name in INTEGER_COLUMNS {
        if let Some(text) = record.get(name).and_then(serde_json::Value::as_str) {
            let number: u64 = text.parse()?;
            record.insert(name.into(), number.into());
        }
    }
    Ok(Row {
        table,
        key,
        columns,
    })
}

impl Fixture {
    /// The scenario as the rows of the published tables, with `fleet` as its
    /// `fleet_state` row: the configuration, the telemetry settings and the
    /// saved plan. It has no decision history and no timeline.
    pub fn rows(&self, fleet: &FleetState) -> Result<Vec<Row>> {
        let config = &self.configuration;
        let mut rows = vec![row("fleet_state", fleet.fleet_id.clone(), fleet)?];
        for cluster in config.clusters.values() {
            rows.push(row(
                "regional_clusters",
                cluster.cluster_id.clone(),
                cluster,
            )?);
        }
        for policy in config.policies.values() {
            rows.push(row("placement_policies", policy.policy_id.clone(), policy)?);
        }
        for profile in config.data_profiles.values() {
            rows.push(row(
                "data_profiles",
                profile.data_profile_id.clone(),
                profile,
            )?);
        }
        for gpu in config.gpus.values() {
            rows.push(row("gpu_inventory", gpu.gpu_id.to_string(), gpu)?);
        }
        for settings in self.settings.values() {
            rows.push(row("gpu_telemetry", settings.gpu_id.to_string(), settings)?);
        }
        for workload in config.workloads.values() {
            rows.push(row(
                "workload_requirements",
                workload.workload_id.to_string(),
                workload,
            )?);
        }
        for assignment in &self.assignments {
            let mut plan = row(
                "gpu_plan_assignments",
                format!("{}/{}", assignment.workload_id, assignment.replica_index),
                assignment,
            )?;
            plan.columns["fleet_id"] = FLEET_ID.into();
            rows.push(plan);
        }
        Ok(rows)
    }
}

pub fn baseline_capacities(config: &Configuration) -> BTreeMap<Uuid, Capacity> {
    config
        .gpus
        .values()
        .map(|g| (g.gpu_id, Capacity::from_observation(g, true, 0, 10)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_preset_offers_both_data_choices_without_changing_workload_defaults() -> Result<()> {
        for name in NAMES {
            let config = load(name)?.configuration;
            assert_eq!(config.policies, data_catalog().policies);
            assert_eq!(config.data_profiles, data_catalog().data_profiles);
            let (data, purpose) = if name == "regional-boundary" {
                ("customer-eu-documents", "customer-support")
            } else {
                ("demo-open", "demo")
            };
            assert!(config
                .workloads
                .values()
                .all(|w| w.data_profile_id == data && w.purpose == purpose));
        }
        Ok(())
    }

    /// The columns of each table of the schema, without the ones the
    /// database fills itself.
    fn schema() -> BTreeMap<String, BTreeSet<String>> {
        let sql = include_str!("../../../migrations/0001_fleet.sql");
        let mut tables = BTreeMap::new();
        let mut table: Option<(String, BTreeSet<String>)> = None;
        for line in sql.lines() {
            let line = line.trim();
            if let Some(name) = line
                .strip_prefix("CREATE TABLE ")
                .and_then(|rest| rest.strip_suffix(" ("))
            {
                table = Some((name.to_owned(), BTreeSet::new()));
            } else if line == ");" {
                tables.extend(table.take());
            } else if let Some((_, columns)) = &mut table {
                let mut words = line.split_whitespace();
                let (Some(name), Some(kind)) = (words.next(), words.next()) else {
                    continue;
                };
                let column = name.chars().all(|c| c.is_ascii_lowercase() || c == '_');
                if column && !kind.starts_with("timestamptz") {
                    columns.insert(name.to_owned());
                }
            }
        }
        tables
    }

    #[test]
    fn a_scenario_s_rows_have_the_columns_of_the_schema() -> Result<()> {
        let schema = schema();
        assert!(schema.len() >= 11, "{:?}", schema.keys());
        for name in NAMES {
            let fixture = load(name)?;
            let fleet = FleetState {
                fleet_id: FLEET_ID.into(),
                scenario: name.into(),
                config_revision: 7,
                plan_version: 3,
                plan_decision_id: Some(Uuid::new_v4()),
                plan_config_revision: 7,
            };
            let rows = fixture.rows(&fleet)?;
            let count = |table: &str| rows.iter().filter(|row| row.table == table).count();
            assert_eq!(count("fleet_state"), 1);
            assert_eq!(count("gpu_inventory"), fixture.configuration.gpus.len());
            assert_eq!(count("gpu_telemetry"), fixture.settings.len());
            assert_eq!(count("gpu_plan_assignments"), fixture.assignments.len());
            let mut keys = BTreeSet::new();
            for row in &rows {
                assert!(keys.insert((row.table, row.key.clone())), "{row:?}");
                let columns: BTreeSet<String> = row
                    .columns
                    .as_object()
                    .map(|record| record.keys().cloned().collect())
                    .unwrap_or_default();
                assert_eq!(Some(&columns), schema.get(row.table), "{}", row.table);
                for integer in INTEGER_COLUMNS {
                    assert!(
                        row.columns.get(integer).is_none_or(|value| value.is_u64()),
                        "{}.{integer}",
                        row.table
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn every_load_has_new_gpu_and_workload_identities() -> Result<()> {
        for name in NAMES {
            let a = load(name)?;
            let b = load(name)?;
            assert_eq!(a.name, name);
            assert!(a
                .configuration
                .gpus
                .keys()
                .all(|id| !b.configuration.gpus.contains_key(id)));
            assert!(a
                .configuration
                .workloads
                .keys()
                .all(|id| !b.configuration.workloads.contains_key(id)));
            assert!(a.settings.keys().eq(a.configuration.gpus.keys()));
            // Apart from identities the two loads are the same scenario.
            let names = |f: &Fixture| -> Vec<(String, String)> {
                let mut names: Vec<_> = f
                    .assignments
                    .iter()
                    .map(|a| {
                        (
                            format!(
                                "{}/{}",
                                f.configuration.workloads[&a.workload_id].name, a.replica_index
                            ),
                            f.configuration.gpus[&a.gpu_id].name.clone(),
                        )
                    })
                    .collect();
                names.sort();
                names
            };
            assert_eq!(names(&a), names(&b));
        }
        Ok(())
    }

    #[test]
    fn every_scenario_plan_is_complete_and_permitted() -> Result<()> {
        for (name, gpus, workloads, replicas) in [
            ("baseline", 6, 4, 8),
            ("fragmentation", 6, 3, 6),
            ("regional-boundary", 14, 4, 8),
        ] {
            let f = load(name)?;
            assert_eq!(f.configuration.gpus.len(), gpus);
            assert_eq!(f.configuration.workloads.len(), workloads);
            assert_eq!(f.assignments.len(), replicas);
            let mut sorted = f.assignments.clone();
            sorted.sort();
            assert_eq!(sorted, f.assignments, "assignments are stored sorted");
            for a in &f.assignments {
                let workload = &f.configuration.workloads[&a.workload_id];
                assert_eq!(a, &Assignment::new(workload, a.replica_index, a.gpu_id));
                let gpu = &f.configuration.gpus[&a.gpu_id];
                assert_eq!(gpu.cluster_id, "eu-primary");
            }
            policy::reference_assessment(&f.configuration)?
                .validate_plan(&f.configuration, &f.assignments)?;
        }
        assert!(load("unknown").is_err());
        Ok(())
    }

    #[test]
    fn fixtures_have_expected_resources() -> Result<()> {
        // Each load makes rows with identifiers of their own.
        let a = load("baseline")?;
        let b = load("baseline")?;
        assert!(a
            .configuration
            .gpus
            .keys()
            .all(|gpu| !b.configuration.gpus.contains_key(gpu)));
        assert_eq!(
            a.assignments.iter().map(|a| a.memory_mib).sum::<u32>(),
            216 * 1024
        );
        assert_eq!(
            a.assignments.iter().map(|a| a.compute_units).sum::<u32>(),
            260
        );
        assert_eq!(load("regional-boundary")?.configuration.gpus.len(), 14);
        let f = load("fragmentation")?;
        assert_eq!(
            6 * MEMORY_MIB - f.assignments.iter().map(|a| a.memory_mib).sum::<u32>(),
            336 * 1024
        );
        Ok(())
    }
    #[test]
    fn a_hash_covers_the_format_name_and_the_json() -> Result<()> {
        assert_eq!(
            hash("test", &serde_json::json!({"a":1}))?,
            format!("{:x}", Sha256::digest(b"test\0{\"a\":1}"))
        );
        Ok(())
    }
    #[test]
    fn plans_cannot_be_partial_or_change_reservations() -> Result<()> {
        let f = load("baseline")?;
        let cap = baseline_capacities(&f.configuration);
        assert!(validate_assignments(&f.configuration, &cap, &f.assignments[..7]).is_err());
        validate_execution_subset(&f.configuration, &cap, &f.assignments[..7])?;
        let mut unrequested = f.assignments[0].clone();
        unrequested.replica_index = 100;
        assert!(validate_execution_subset(&f.configuration, &cap, &[unrequested]).is_err());
        let mut changed = f.assignments.clone();
        changed[0].compute_units = 1;
        assert!(validate_assignments(&f.configuration, &cap, &changed).is_err());
        Ok(())
    }
}
