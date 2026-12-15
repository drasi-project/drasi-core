// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Plans built from an optimizer solution.
//!
//! The `drasi.continuous-model/optimization` instance solves the placement model; this
//! module re-validates its assignments against the current inputs and
//! describes how they change the saved plan.

use crate::{policy::Assessment, *};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Reason of a move that relocates an existing replica.
pub const MOVED: &str = "moved-for-complete-feasible-plan";
/// Reason of a move that places a replica the saved plan does not have.
pub const NEW_REPLICA: &str = "new-replica";

/// One replica whose GPU differs between the saved plan and a new one: a
/// `placement_decision_moves` row.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplicaMove {
    /// `"{workload_id}/{replica_index}"`.
    pub replica_id: String,
    /// The saved plan's GPU; `None` for a new replica.
    pub from_gpu_id: Option<Uuid>,
    pub to_gpu_id: Uuid,
    pub reason: String,
}

/// How a new plan changes the saved one, and how much memory the fleet had
/// free before it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Facts {
    /// Replicas of the saved plan that change GPU.
    pub moved_replicas: u32,
    /// Replicas the saved plan does not have.
    pub new_replicas: u32,
    /// Replicas that keep their GPU.
    pub retained_replicas: u32,
    /// See [`pre_plan_memory`].
    pub pre_plan_free_memory_mib: u64,
    /// See [`pre_plan_memory`].
    pub pre_plan_largest_gap_mib: u64,
    pub moves: Vec<ReplicaMove>,
}

/// The replica moves from the saved plan `previous` to `assignments`, in the
/// order of `assignments`. Replicas that only `previous` has are not listed.
pub fn moves(previous: &[Assignment], assignments: &[Assignment]) -> Vec<ReplicaMove> {
    let previous: BTreeMap<_, _> = previous.iter().map(|old| (old.key(), old.gpu_id)).collect();
    assignments
        .iter()
        .filter_map(|assignment| {
            let from = previous.get(&assignment.key()).copied();
            if from == Some(assignment.gpu_id) {
                return None;
            }
            Some(ReplicaMove {
                replica_id: format!("{}/{}", assignment.workload_id, assignment.replica_index),
                from_gpu_id: from,
                to_gpu_id: assignment.gpu_id,
                reason: if from.is_some() { MOVED } else { NEW_REPLICA }.into(),
            })
        })
        .collect()
}

/// The memory the fleet has free under the saved plan `previous`: for each
/// eligible GPU, its capacity less what `previous` reserves on it. Returns the
/// sum over those GPUs and the largest single GPU's share (0 without any).
pub fn pre_plan_memory(
    capacities: &BTreeMap<Uuid, Capacity>,
    previous: &[Assignment],
) -> (u64, u64) {
    let free = capacities.values().filter(|c| c.eligible).map(|c| {
        let used: u64 = previous
            .iter()
            .filter(|a| a.gpu_id == c.gpu_id)
            .map(|a| u64::from(a.memory_mib))
            .sum();
        u64::from(c.memory_mib).saturating_sub(used)
    });
    free.fold((0, 0), |(total, largest), gap| {
        (total + gap, largest.max(gap))
    })
}

/// The movement and memory facts of replacing `previous` with `assignments`.
pub fn facts(
    capacities: &BTreeMap<Uuid, Capacity>,
    previous: &[Assignment],
    assignments: &[Assignment],
) -> Result<Facts> {
    let moves = moves(previous, assignments);
    let moved = moves.iter().filter(|m| m.from_gpu_id.is_some()).count();
    let added = moves.len() - moved;
    let (pre_plan_free_memory_mib, pre_plan_largest_gap_mib) =
        pre_plan_memory(capacities, previous);
    Ok(Facts {
        moved_replicas: u32::try_from(moved)?,
        new_replicas: u32::try_from(added)?,
        retained_replicas: u32::try_from(assignments.len() - moves.len())?,
        pre_plan_free_memory_mib,
        pre_plan_largest_gap_mib,
        moves,
    })
}

/// Validates a complete solution against the current configuration, policy
/// decisions and observed capacities, and describes how it changes the saved
/// plan `previous`.
pub fn plan(
    config: &Configuration,
    policy: &Assessment,
    capacities: &BTreeMap<Uuid, Capacity>,
    previous: &[Assignment],
    assignments: &[Assignment],
) -> Result<Facts> {
    validate_assignments(config, capacities, assignments)?;
    policy.validate_plan(config, assignments)?;
    facts(capacities, previous, assignments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{self, baseline_capacities};
    use crate::policy::reference_assessment;

    fn replica(workload: &Workload, index: u32, gpu: &Gpu) -> Assignment {
        Assignment::new(workload, index, gpu.gpu_id)
    }

    fn gpu<'a>(config: &'a Configuration, host: &str, slot: u8) -> Result<&'a Gpu> {
        config
            .gpus
            .values()
            .find(|g| g.host_id == host && g.gpu_index == slot)
            .ok_or_else(|| anyhow::anyhow!("fixture has no GPU {host}/{slot}"))
    }

    #[test]
    fn an_unchanged_plan_has_no_moves_and_retains_every_replica() -> Result<()> {
        let f = fixtures::load("baseline")?;
        let capacities = baseline_capacities(&f.configuration);
        assert!(moves(&f.assignments, &f.assignments).is_empty());
        let facts = plan(
            &f.configuration,
            &reference_assessment(&f.configuration)?,
            &capacities,
            &f.assignments,
            &f.assignments,
        )?;
        assert_eq!(
            (
                facts.moved_replicas,
                facts.new_replicas,
                facts.retained_replicas
            ),
            (0, 0, 8)
        );
        assert!(facts.moves.is_empty());
        // Six GPUs of 80 GiB hold the baseline's 216 GiB; the emptiest GPU
        // holds one 4 GiB embeddings replica.
        assert_eq!(facts.pre_plan_free_memory_mib, (6 * 80 - 216) * 1024);
        assert_eq!(facts.pre_plan_largest_gap_mib, (80 - 4) * 1024);
        Ok(())
    }

    #[test]
    fn a_first_plan_places_every_replica_as_new() -> Result<()> {
        let f = fixtures::load("fragmentation")?;
        let moves = moves(&[], &f.assignments);
        assert_eq!(moves.len(), 6);
        assert!(moves
            .iter()
            .all(|m| m.from_gpu_id.is_none() && m.reason == NEW_REPLICA));
        let facts = facts(&baseline_capacities(&f.configuration), &[], &f.assignments)?;
        assert_eq!(
            (
                facts.moved_replicas,
                facts.new_replicas,
                facts.retained_replicas
            ),
            (0, 6, 0)
        );
        assert_eq!(facts.pre_plan_free_memory_mib, 6 * u64::from(MEMORY_MIB));
        assert_eq!(facts.pre_plan_largest_gap_mib, u64::from(MEMORY_MIB));
        Ok(())
    }

    #[test]
    fn making_room_for_a_large_workload_moves_one_replica_and_adds_one() -> Result<()> {
        let mut f = fixtures::load("fragmentation")?;
        let assistant =
            Workload::from_profile("document-assistant", "assistant-v1", 1, "demo-open", "demo")?;
        f.configuration
            .workloads
            .insert(assistant.workload_id, assistant.clone());
        let config = &f.configuration;
        let freed = gpu(config, "inference-a", 0)?;
        let shared = gpu(config, "inference-c", 0)?;
        let mut next = f.assignments.clone();
        let moved = next
            .iter_mut()
            .find(|a| a.gpu_id == freed.gpu_id)
            .ok_or_else(|| anyhow::anyhow!("fixture leaves inference-a/0 empty"))?;
        moved.gpu_id = shared.gpu_id;
        let moved = moved.clone();
        next.push(replica(&assistant, 0, freed));
        next.sort();

        let facts = plan(
            config,
            &reference_assessment(config)?,
            &baseline_capacities(config),
            &f.assignments,
            &next,
        )?;
        assert_eq!(
            (
                facts.moved_replicas,
                facts.new_replicas,
                facts.retained_replicas
            ),
            (1, 1, 5)
        );
        assert_eq!(facts.pre_plan_free_memory_mib, 336 * 1024);
        assert_eq!(facts.pre_plan_largest_gap_mib, 56 * 1024);
        assert_eq!(facts.moves.len(), 2);
        assert!(facts.moves.contains(&ReplicaMove {
            replica_id: format!("{}/{}", moved.workload_id, moved.replica_index),
            from_gpu_id: Some(freed.gpu_id),
            to_gpu_id: shared.gpu_id,
            reason: MOVED.into(),
        }));
        assert!(facts.moves.contains(&ReplicaMove {
            replica_id: format!("{}/0", assistant.workload_id),
            from_gpu_id: None,
            to_gpu_id: freed.gpu_id,
            reason: NEW_REPLICA.into(),
        }));
        Ok(())
    }

    #[test]
    fn replicas_only_the_saved_plan_has_are_not_moves() -> Result<()> {
        let f = fixtures::load("baseline")?;
        let kept = &f.assignments[..6];
        assert!(moves(&f.assignments, kept).is_empty());
        Ok(())
    }

    #[test]
    fn free_memory_counts_only_eligible_gpus_and_never_goes_negative() -> Result<()> {
        let f = fixtures::load("baseline")?;
        let mut capacities = baseline_capacities(&f.configuration);
        let assistant_gpu = gpu(&f.configuration, "inference-a", 0)?.gpu_id;
        let excluded = gpu(&f.configuration, "inference-c", 1)?.gpu_id;
        for capacity in capacities.values_mut() {
            if capacity.gpu_id == assistant_gpu {
                // Background memory took more than the saved plan leaves.
                capacity.memory_mib = 1024;
            }
            if capacity.gpu_id == excluded {
                capacity.eligible = false;
            }
        }
        let (free, largest) = pre_plan_memory(&capacities, &f.assignments);
        // inference-a/1 holds chat (24 GiB); inference-b/0 the second
        // assistant (76 GiB); inference-b/1 and inference-c/0 hold 8 and 28 GiB.
        assert_eq!(free, ((80 - 24) + (80 - 76) + (80 - 8) + (80 - 28)) * 1024);
        assert_eq!(largest, (80 - 8) * 1024);
        assert_eq!(pre_plan_memory(&BTreeMap::new(), &f.assignments), (0, 0));
        Ok(())
    }

    #[test]
    fn a_solution_must_satisfy_resources_and_policy() -> Result<()> {
        let f = fixtures::load("regional-boundary")?;
        let config = &f.configuration;
        let policy = reference_assessment(config)?;
        let capacities = baseline_capacities(config);
        plan(config, &policy, &capacities, &[], &f.assignments)?;

        let mut abroad = f.assignments.clone();
        abroad[0].gpu_id = gpu(config, "us-a", 0)?.gpu_id;
        let error = plan(config, &policy, &capacities, &[], &abroad).unwrap_err();
        assert_eq!(error.to_string(), "target prohibited by policy");

        let mut tight = capacities.clone();
        for capacity in tight.values_mut() {
            capacity.memory_mib = 4096;
        }
        let error = plan(config, &policy, &tight, &[], &f.assignments).unwrap_err();
        assert_eq!(error.to_string(), "capacity exceeded");
        Ok(())
    }
}
