// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Runs of `lib/spec/drasilib_unit.qnt`, made on a real DrasiLib through its public API.
//!
//! `unit_runs/make_runs.py` writes the runs and describes their form. The example is the source
//! `orders` (component 0 of the model) and the reaction `email` (component 1), with no
//! connection between them, because the model has none.
//!
//! The model takes one step at a time, and DrasiLib takes its own steps by itself. So a run is
//! cut into stretches: a step of the host, and then the steps of the graph up to the next state
//! at rest. The driver reads a stretch ahead, tells the scripts which calls fail in it, makes
//! the call of the host, waits, and compares all that a host can read with the state of the
//! model (`Picture`). What comes while the graph is at work (a failure, a stop, a shutdown, a
//! withdrawal, a time limit) comes in its place of the run: gates hold the calls that the run
//! has after it (`Between`). Nothing tells that DrasiLib has begun with a stop or a shutdown, so
//! there the order is only that it was asked before the calls that are held went on.
//!
//! The model leaves out how a change stops components, because both ways lead to the same answers
//! and to the same states at rest. So each run with a change is made twice: with changes that do
//! not say it, and with changes that say `stop_at_once`.
//!
//! What no run can check here is in three tables. [`LEFT_OUT`] has each reason why a run is
//! compared only up to a step. [`DIFFERS`] has each step that DrasiLib does not take as the
//! model does: a run is compared up to it, and an ignored test shows the difference. [`ACTIONS`]
//! says what makes each action.
//!
//! Where the code tells more than the model:
//!
//! | The model | DrasiLib | The driver |
//! |---|---|---|
//! | A request has a number, and no content. | Another body under a used request ID is a `RequestConflict`. | It sends the first body again. |
//! | It keeps nothing of a definition that changes nothing. | It keeps a receipt for its request ID. | It takes a new ID for the number. |
//! | It does not say what an object is told that a change had only prepared. | A removal tells it to erase. | It leaves that call out. |
//! | A put-back has the request 0, as the first entry has. | It has an ID that DrasiLib made. | It reads an ID that is not the driver's as 0. |
//! | The part comes and goes without a change of the configuration. | Only a definition declares the part, so each move is a revision. | It leaves these revisions out of the journal and of each number. |
//! | A removal that failed leaves the state as it was. | The state is `Disposing`. | It expects `Disposing`. |
//! | The components of an open change have an update. | `pending_updates` has them only when the change has ended. | It leaves them out while the change is open. |
//! | A start or a request is done at once. | It can end with an error when a stop or a shutdown interrupts it. | It does not compare that answer. |
//! | A start names each component that is Failed at rest. | A `run` that fails before the answer can be in it, or not. | It leaves that component out of the answer. |

mod between;
mod driver;
mod left_out;
mod picture;
mod runs;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{ensure, Context as _};

use drasi_lib::management::ChangeStop;
use drasi_scripted_components::Hook;
use driver::{within, Driver};
use left_out::{
    is_a_stop, is_request, part_leaves, put_back, puts_back, stops_before, By, Left, ACTIONS,
    DIFFERS, LEFT_OUT,
};
use picture::{differences, of_the_model};
use runs::{committed, file, folder, stretches, Given, Step, Stretch, NAMES};

const INSTANCES: [&str; 5] = ["best_effort", "requests", "memory", "all_or_nothing", "wait"];

/// How a change stops components. The model says that both ways lead to the same answers and to
/// the same states at rest.
const BOTH_WAYS: [ChangeStop; 2] = [ChangeStop::DrainThenStop, ChangeStop::StopAtOnce];

/// How a run was replayed.
struct Replayed {
    stretches: usize,
    steps: usize,
    left: Option<Left>,
}

/// Follows one run up to its end, or up to the step where it is left. Each of its changes stops
/// components in this way.
async fn follow(
    given: &Given,
    run: &[Step],
    follows: Option<Left>,
    way: ChangeStop,
) -> anyhow::Result<Replayed> {
    let (stretches, left) = stretches(run, follows)?;
    let mut driver = None;
    for stretch in &stretches {
        let first = stretch.first();
        let place = || {
            let (at, action, picks) = (stretch.at, &first.action, &first.picks);
            let then: Vec<_> = stretch.steps[1..]
                .iter()
                .map(|step| match (step.picks.c, step.picks.ok) {
                    (Some(c), Some(false)) => format!("{} of {} fails", step.action, NAMES[c]),
                    (Some(c), _) => format!("{} of {}", step.action, NAMES[c]),
                    _ => step.action.clone(),
                })
                .collect();
            format!("step {at}, `{action}` with {picks:?}, and then {then:?}")
        };
        let picture = match &mut driver {
            None => {
                let built = Driver::build(given, way, stretch).await;
                let built = built.with_context(place)?;
                driver = Some(built.0);
                built.1
            }
            Some(driver) => driver.follow(stretch).await.with_context(place)?,
        };
        let differ = differences(&of_the_model(stretch), &picture);
        ensure!(
            differ.is_empty(),
            "{}:\n    {}",
            place(),
            differ.join("\n    ")
        );
    }
    if let Some(driver) = driver {
        within("the last shutdown", driver.core.shutdown())
            .await?
            .result?;
    }
    Ok(Replayed {
        stretches: stretches.len(),
        steps: stretches.iter().map(|it| it.steps.len()).sum(),
        left,
    })
}

/// Replays the file of an instance, all of it in each of these ways.
// The counts are what the test reports.
#[allow(clippy::print_stdout)]
async fn replay(instance: &str, ways: &[ChangeStop]) -> anyhow::Result<()> {
    let file = file(&folder(), instance)?;
    let all: usize = file.runs.iter().map(Vec::len).sum();
    let mut wrong = Vec::new();
    for way in ways {
        let (mut stretches, mut steps) = (0, 0);
        let mut left = BTreeMap::<_, usize>::new();
        for (number, run) in file.runs.iter().enumerate() {
            match follow(&file.given, run, None, *way).await {
                Ok(replayed) => {
                    stretches += replayed.stretches;
                    steps += replayed.steps;
                    *left.entry(replayed.left).or_default() += 1;
                }
                Err(error) => wrong.push(format!("run {number} with {way:?}, {error:#}")),
            }
        }
        println!(
            "{instance} with {way:?}: {} runs, {steps} of {all} steps in {stretches} stretches; {} runs to their end",
            file.runs.len(),
            left.remove(&None).unwrap_or(0),
        );
        for (reason, _, waits_for) in LEFT_OUT.iter().chain(DIFFERS) {
            if let Some(count) = left.get(&Some(*reason)) {
                println!("  {count} runs up to {reason:?}, which waits for {waits_for}");
            }
        }
    }
    ensure!(
        wrong.is_empty(),
        "{instance}.json, seed {}: {} runs differ\n{}",
        file.seed,
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// Follows the runs that a row of [`DIFFERS`] ends, past that row.
async fn differs(row: Left) -> anyhow::Result<()> {
    let (mut met, mut wrong) = (0, Vec::new());
    for instance in INSTANCES {
        let file = file(&folder(), instance)?;
        for (number, run) in file.runs.iter().enumerate() {
            if stretches(run, None)?.1 != Some(row) {
                continue;
            }
            met += 1;
            let way = ChangeStop::default();
            if let Err(error) = follow(&file.given, run, Some(row), way).await {
                let seed = &file.seed;
                wrong.push(format!(
                    "{instance}.json, seed {seed}, run {number}, {error:#}"
                ));
            }
        }
    }
    ensure!(met > 0, "no run meets {row:?}");
    let (count, wrong_ones) = (wrong.len(), wrong.join("\n"));
    ensure!(
        wrong.is_empty(),
        "{count} of {met} runs differ\n{wrong_ones}"
    );
    Ok(())
}

/// Follows the runs that have a stretch like this, which DrasiLib takes as the model does.
async fn agrees(is_like: fn(&Stretch<'_>) -> bool) -> anyhow::Result<()> {
    let mut met = 0;
    for instance in INSTANCES {
        let file = file(&folder(), instance)?;
        for (number, run) in file.runs.iter().enumerate() {
            if stretches(run, None)?.0.iter().any(is_like) {
                met += 1;
                let followed = follow(&file.given, run, None, ChangeStop::default()).await;
                followed.with_context(|| format!("{instance}.json, run {number}"))?;
            }
        }
    }
    ensure!(met > 0, "no run has it");
    Ok(())
}

/// `stop` of the model leaves a Failed component as it is.
#[tokio::test]
async fn u1_a_stop_of_the_instance_keeps_an_error() -> anyhow::Result<()> {
    agrees(|stretch| {
        is_a_stop(stretch, |node| {
            node.state == "Failed" && node.failure != "Update"
        })
    })
    .await
}

/// `aStopKeepsTheObjects`.
#[tokio::test]
async fn u1_a_stop_of_the_instance_keeps_the_object_of_a_component_with_old_settings(
) -> anyhow::Result<()> {
    agrees(|stretch| {
        // A start that the stop interrupts begins to run it.
        let starts = stretch.first().action == "start";
        is_a_stop(stretch, |node| {
            node.stale && (node.state == "Running" || starts)
        })
    })
    .await
}

/// `runsOnlyInARunningInstance`.
#[tokio::test]
async fn u1_a_retry_starts_nothing_in_an_instance_that_does_not_run() -> anyhow::Result<()> {
    agrees(|stretch| {
        let builds = !stretch
            .failures()
            .iter()
            .any(|(_, hook, _)| *hook == Hook::Initialize);
        stretch.before.life == "NotRunning"
            && is_request(stretch, "requestRetry", |node| {
                node.state == "CreationFailed"
            })
            && builds
    })
    .await
}

/// `aStartAfterAFailedCreationIsRefused`: the way out is a retry.
#[tokio::test]
async fn u2_a_start_after_a_failed_creation_is_refused() -> anyhow::Result<()> {
    agrees(|stretch| {
        is_request(stretch, "requestStart", |node| {
            node.state == "CreationFailed"
        })
    })
    .await
}

/// `aRequestForWhatIsAlreadySoChangesNothing`: a start of a component that runs, and a stop of one
/// that is stopped and is not to run.
#[tokio::test]
async fn u2_a_request_for_what_is_already_so_calls_nothing() -> anyhow::Result<()> {
    agrees(|stretch| is_request(stretch, "requestStart", |node| node.state == "Running")).await?;
    agrees(|stretch| {
        is_request(stretch, "requestStop", |node| {
            node.state == "Stopped" && !node.to_run
        })
    })
    .await
}

/// `requestRetry` of the model: a failed update is terminal.
#[tokio::test]
async fn u4_a_retry_after_a_failed_update_is_refused() -> anyhow::Result<()> {
    agrees(|stretch| is_request(stretch, "requestRetry", |node| node.failure == "Update")).await
}

/// `putBack` of the model.
#[tokio::test]
async fn u5_a_put_back_builds_a_component_anew_after_its_failed_update() -> anyhow::Result<()> {
    agrees(|stretch| puts_back(stretch, |node| node.failure == "Update")).await
}

/// `aPutBackBuildsAFailedCreationAgain`: DrasiLib had begun to apply the change.
#[tokio::test]
async fn u5_a_put_back_builds_a_component_again_after_its_failed_creation() -> anyhow::Result<()> {
    agrees(|stretch| {
        put_back(stretch).is_some_and(|(_, _, before)| !before.change.not_built.is_empty())
    })
    .await
}

/// `aPutBackBeforeTheApplyLeavesAFailedCreation`: nothing was done to the component.
#[tokio::test]
async fn u5_a_put_back_before_the_apply_leaves_a_failed_creation() -> anyhow::Result<()> {
    agrees(|stretch| puts_back(stretch, |node| node.state == "CreationFailed")).await
}

/// `start` of the model.
#[tokio::test]
async fn u1_a_start_tries_a_failed_creation_again_when_another_start_fails() -> anyhow::Result<()> {
    agrees(|stretch| {
        let nodes = &stretch.before.nodes;
        let mut failures = stretch.failures().into_iter();
        let mut has_failed = nodes
            .iter()
            .any(|node| ["Update", "Removal"].contains(&&node.failure[..]));
        has_failed |=
            failures.any(|(c, hook, _)| hook == Hook::Start && nodes[c].state != "CreationFailed");
        stretch.first().action == "start"
            && nodes.iter().any(|node| node.state == "CreationFailed")
            && has_failed
    })
    .await
}

/// `start` of the model tries each failed creation again. `email` is built and then not started.
#[tokio::test]
async fn u1_a_start_tries_the_failed_creation_of_a_component_that_is_not_to_run(
) -> anyhow::Result<()> {
    agrees(|stretch| {
        let started = &stretch.states[0].nodes;
        let mut nodes = stretch.before.nodes.iter().zip(started);
        stretch.first().action == "start"
            && nodes.any(|(node, started)| node.state == "CreationFailed" && !started.to_run)
    })
    .await
}

/// `failedComponents` of the model: the error of a start names each component that is Failed.
#[tokio::test]
async fn u1_a_start_names_a_failed_component_that_is_not_to_run() -> anyhow::Result<()> {
    agrees(|stretch| {
        let started = &stretch.states[0].nodes;
        let failed = &stretch.seen.failed;
        stretch.first().action == "start"
            && !failed.is_empty()
            && failed.iter().all(|c| !started[*c].to_run)
    })
    .await
}

/// `runsOnlyInARunningInstance`.
#[tokio::test]
async fn u1_nothing_starts_after_the_stop_of_an_empty_instance() -> anyhow::Result<()> {
    agrees(|stretch| {
        let first = stretch.first();
        let adds = first.picks.target.iter().any(|settings| *settings != 0);
        let mut steps = stretch.steps.iter();
        let builds = steps.any(|step| step.action == "build" && step.picks.ok == Some(true));
        stretch.stopped_empty && first.outcome == "Accepted" && adds && builds
    })
    .await
}

/// `accept` of the model: the object has the settings already, so it gets no update.
#[tokio::test]
#[ignore = "DrasiLib differs: another object is built, and a Failed component starts with it"]
async fn u4_a_change_back_leaves_a_failed_component_as_it_is() -> anyhow::Result<()> {
    differs(Left::AChangeBackToTheSettingsOfAnObject).await
}

/// `requestStart` of the model: a failed update is terminal.
#[tokio::test]
async fn u4_a_start_after_a_failed_update_is_refused() -> anyhow::Result<()> {
    agrees(|stretch| is_request(stretch, "requestStart", |node| node.failure == "Update")).await
}

/// `shutdown` of the model: each component whose removal was accepted is told to erase, also one
/// whose removal has failed.
#[tokio::test]
async fn u1_a_shutdown_erases_what_is_being_removed() -> anyhow::Result<()> {
    agrees(|stretch| {
        stretch.steps_from().any(|(step, before)| {
            let mut nodes = before.nodes.iter();
            step.action == "shutdown" && nodes.any(|node| node.leaving && node.active != 0)
        })
    })
    .await
}

/// `partLeaves` of the model changes only a component that has an object.
#[tokio::test]
#[ignore = "DrasiLib differs: the component is Pending and waits for the part, and its failure is gone"]
async fn u4_a_failed_creation_stays_when_its_part_leaves() -> anyhow::Result<()> {
    differs(Left::APartThatLeavesAFailedCreation).await
}

/// `partLeaves` of the model: only a retry ends a removal that failed.
#[tokio::test]
async fn u4_a_removal_that_failed_stays_when_its_part_leaves() -> anyhow::Result<()> {
    agrees(|stretch| part_leaves(stretch, |node| node.failure == "Removal")).await
}

/// Rules 33 and 59, `anOpenChangeWaitsOnlyForAPart`.
#[tokio::test]
#[ignore = "DrasiLib differs: the change ends as applied, and its component has no object"]
async fn u5_a_change_of_a_component_without_its_part_stays_open() -> anyhow::Result<()> {
    differs(Left::AnApplyThatWaitsForAPart).await
}

/// `live` of the model: a component that the open change removes does not start.
#[tokio::test]
#[ignore = "DrasiLib differs: the start starts a component that the open change removes"]
async fn u5_a_start_leaves_what_the_open_change_removes() -> anyhow::Result<()> {
    differs(Left::AStartWhileAnOpenChangeRemoves).await
}

/// `start` and `stop` of the model: the start has taken the failed creation back, so the graph
/// builds the component, also in an instance that does not run any more.
#[tokio::test]
async fn u1_a_stop_during_a_start_leaves_no_error() -> anyhow::Result<()> {
    agrees(|stretch| {
        // A retry of the one component is interrupted in the same way.
        let mut nodes = stretch.before.nodes.iter();
        ["start", "requestRetry"].contains(&&stretch.first().action[..])
            && is_a_stop(stretch, |_| true)
            && nodes.any(|node| node.state == "CreationFailed")
    })
    .await
}

/// The same when the start has still to start another component.
#[tokio::test]
#[ignore = "DrasiLib differs: the failed creation is asked for, and tried again only by the next start"]
async fn u1_a_stop_during_a_start_leaves_no_failed_creation() -> anyhow::Result<()> {
    differs(Left::AStopWhileAStartWaitsForAnotherComponent).await
}

/// `stop` of the model is valid while a component leaves the graph.
#[tokio::test]
async fn u1_a_stop_of_the_instance_during_a_removal_succeeds() -> anyhow::Result<()> {
    agrees(|stretch| stops_before(stretch, |before, c, _| before.is_removed(c))).await
}

/// `stop` of the model: the graph gives the settings of an accepted change to a stopped component
/// too, and builds one again that could not be built, so the change ends as applied.
#[tokio::test]
async fn u1_a_change_that_a_stop_of_the_instance_interrupts_is_applied() -> anyhow::Result<()> {
    agrees(|stretch| {
        let is_built_again = |c: usize| stretch.before.nodes[c].state == "CreationFailed";
        let is_first = stretch.first().action == "apply";
        is_first
            && stops_before(stretch, |_, c, hook| {
                hook == Hook::SettingsChanged || hook == Hook::Initialize && is_built_again(c)
            })
    })
    .await
}

/// `requestStop` of the model: the stop of a component with settings that could not be built builds
/// them again, also when the component is Failed.
#[tokio::test]
async fn u4_a_stop_of_a_failed_component_builds_its_settings_again() -> anyhow::Result<()> {
    agrees(|stretch| {
        is_request(stretch, "requestStop", |node| {
            node.state == "Failed" && node.failure != "Update" && node.stale
        })
    })
    .await
}

/// `requestStart` of the model: a start of such a component tries its settings again too.
#[tokio::test]
#[ignore = "DrasiLib differs: the component starts with its old settings, and the update stays not complete"]
async fn u4_a_start_of_a_failed_component_tries_its_settings_again() -> anyhow::Result<()> {
    differs(Left::AStartRequestForAFailedComponentWithAnUpdateNotBuilt).await
}

/// Rules 11, 17 and 50: `onlyAChangeGetsARevision`, `refusalsAndOperationsStoreNothing`.
#[tokio::test]
async fn u1_u4_runs_of_best_effort() -> anyhow::Result<()> {
    replay("best_effort", &BOTH_WAYS).await
}

/// Rule 6: `aStartAfterAFailedCreationIsRefused`, `aRetryIsTheWayOutOfAFailedCreation`,
/// `aRequestForWhatIsAlreadySoChangesNothing`.
#[tokio::test]
async fn u1_u2_runs_of_requests() -> anyhow::Result<()> {
    // No run has a change, so there is one way.
    replay("requests", &BOTH_WAYS[..1]).await
}

/// `newInstanceStartsFromItsConfiguration`, `shutDownHasNoObject`.
#[tokio::test]
async fn u1_runs_of_memory() -> anyhow::Result<()> {
    replay("memory", &BOTH_WAYS).await
}

/// Rules 20 to 22, 54 and 55: a change is applied whole or put back, `putBackErasesNoData`.
#[tokio::test]
async fn u5_u6_runs_of_all_or_nothing() -> anyhow::Result<()> {
    replay("all_or_nothing", &BOTH_WAYS).await
}

/// Rules 33, 34 and 52 to 58: a change that waits for a part stays open, and a withdrawal or its
/// time limit puts it back as a revision of its own. `onlyAllOrNothingIsPutBack`,
/// `putBackRestoresTheConfiguration`, `putBackErasesNoData`, `openChangeIsTheLastEntry`,
/// `anOpenChangeWaitsOnlyForAPart`, `everyOpenChangeHasATimeLimit`,
/// `nothingIsAppliedWhilePreparing`, `nothingIsBuiltWithoutItsPart`, `noObjectOfALostPartStays`.
#[tokio::test]
async fn u5_u6_runs_of_wait() -> anyhow::Result<()> {
    replay("wait", &BOTH_WAYS).await
}

#[test]
fn u1_u8_the_driver_knows_every_action() -> anyhow::Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("spec/drasilib_unit.qnt");
    let model = std::fs::read_to_string(path)?;
    let list = model
        .split_once("\n  action step = any {")
        .context("step")?
        .1;
    let list = list.split_once('}').context("the end of the list")?.0;
    let names = list.split(',').map(str::trim).filter(|it| !it.is_empty());
    let known = ACTIONS.map(|(name, _)| name);
    assert_eq!(names.collect::<Vec<_>>(), known);
    Ok(())
}

/// Each action is in the part of a run that is compared, or [`ACTIONS`] says that it is not.
/// Each row of [`LEFT_OUT`] and of [`DIFFERS`] has a run. Each thing that can come while the graph
/// is at work comes there in a run that is compared.
#[test]
fn u1_u6_the_runs_take_every_action_that_they_can() -> anyhow::Result<()> {
    let (mut taken, mut left) = (BTreeSet::new(), BTreeSet::new());
    let mut between = BTreeSet::new();
    for instance in INSTANCES {
        for run in &file(&committed(), instance)?.runs {
            let (stretches, reason) = stretches(run, None)?;
            for stretch in &stretches {
                let outside = stretch.steps[1..].iter();
                let outside = outside.filter(|step| step.is_from_outside());
                between.extend(outside.map(|step| step.action.clone()));
            }
            let steps = stretches.iter().flat_map(|stretch| stretch.steps);
            taken.extend(steps.map(|step| step.action.clone()));
            left.extend(reason);
        }
    }
    taken.remove("init");
    let made = ACTIONS.iter().filter(|(_, by)| *by != By::NoRunYet);
    let made: BTreeSet<_> = made.map(|(name, _)| (*name).to_owned()).collect();
    assert_eq!(taken, made);
    let outside = ["fails", "shutdown", "stop", "timeLimit", "withdraw"];
    assert!(between.iter().eq(outside.iter()), "{between:?}");
    let reasons: BTreeSet<_> = LEFT_OUT
        .iter()
        .chain(DIFFERS)
        .map(|(reason, ..)| *reason)
        .collect();
    assert_eq!(left, reasons);
    Ok(())
}
