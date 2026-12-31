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

use drasi_scripted_components::Hook;
use driver::{within, Driver};
use left_out::{is_request, By, Left, ACTIONS, DIFFERS, LEFT_OUT};
use picture::{differences, of_the_model};
use runs::{committed, file, folder, stretches, Given, Step, Stretch, NAMES};

const INSTANCES: [&str; 4] = ["best_effort", "memory", "all_or_nothing", "wait"];

/// How a run was replayed.
struct Replayed {
    stretches: usize,
    steps: usize,
    left: Option<Left>,
}

/// Follows one run up to its end, or up to the step where it is left.
async fn follow(given: &Given, run: &[Step], follows: Option<Left>) -> anyhow::Result<Replayed> {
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
                let built = Driver::build(given, stretch).await.with_context(place)?;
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

/// Replays the file of an instance.
// The counts are what the test reports.
#[allow(clippy::print_stdout)]
async fn replay(instance: &str) -> anyhow::Result<()> {
    let file = file(&folder(), instance)?;
    let (mut stretches, mut steps, mut wrong) = (0, 0, Vec::new());
    let mut left = BTreeMap::<_, usize>::new();
    for (number, run) in file.runs.iter().enumerate() {
        match follow(&file.given, run, None).await {
            Ok(replayed) => {
                stretches += replayed.stretches;
                steps += replayed.steps;
                *left.entry(replayed.left).or_default() += 1;
            }
            Err(error) => wrong.push(format!("run {number}, {error:#}")),
        }
    }
    let all: usize = file.runs.iter().map(Vec::len).sum();
    println!(
        "{instance}: {} runs, {steps} of {all} steps in {stretches} stretches; {} runs to their end",
        file.runs.len(),
        left.remove(&None).unwrap_or(0),
    );
    for (reason, _, waits_for) in LEFT_OUT.iter().chain(DIFFERS) {
        if let Some(count) = left.get(&Some(*reason)) {
            println!("  {count} runs up to {reason:?}, which waits for {waits_for}");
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
            if let Err(error) = follow(&file.given, run, Some(row)).await {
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
                let followed = follow(&file.given, run, None).await;
                followed.with_context(|| format!("{instance}.json, run {number}"))?;
            }
        }
    }
    ensure!(met > 0, "no run has it");
    Ok(())
}

/// `stop` of the model leaves a Failed component as it is.
#[tokio::test]
#[ignore = "DrasiLib differs: a stop of the instance makes a Failed component Stopped, and its error is gone"]
async fn u1_a_stop_of_the_instance_keeps_an_error() -> anyhow::Result<()> {
    differs(Left::AStopOfTheInstanceWithAFailedComponent).await
}

/// `aStopKeepsTheObjects`.
#[tokio::test]
#[ignore = "DrasiLib differs: a stop of the instance builds the new object that could not be built, and disposes the old one"]
async fn u1_a_stop_of_the_instance_keeps_the_object_of_a_component_with_old_settings(
) -> anyhow::Result<()> {
    differs(Left::AStopOfTheInstanceWithAnUpdateNotBuilt).await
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

/// `requestRetry` of the model: a failed update is terminal.
#[tokio::test]
#[ignore = "DrasiLib differs: the answer is the failure of the update, or none when the instance does not run, and not `RequestRefused`"]
async fn u4_a_retry_after_a_failed_update_is_refused() -> anyhow::Result<()> {
    differs(Left::ARetryAfterAFailedUpdate).await
}

/// `putBack` of the model.
#[tokio::test]
#[ignore = "DrasiLib differs: the component stays Failed with its old object"]
async fn u5_a_put_back_builds_a_component_anew_after_its_failed_update() -> anyhow::Result<()> {
    differs(Left::APutBackAfterAFailedUpdate).await
}

/// `putBack` of the model. `unit_change.qnt` says the other: its put-back leaves a failed creation
/// as it is, so this one is a question about the two models first.
#[tokio::test]
#[ignore = "DrasiLib differs from this model, and agrees with `unit_change.qnt`: the component stays CreationFailed"]
async fn u5_a_put_back_builds_a_component_again_after_its_failed_creation() -> anyhow::Result<()> {
    differs(Left::APutBackAfterAFailedCreation).await
}

/// `start` of the model.
#[tokio::test]
#[ignore = "DrasiLib differs: when the start of another component fails, the failed creation is not tried again"]
async fn u1_a_start_tries_a_failed_creation_again_when_another_start_fails() -> anyhow::Result<()> {
    differs(Left::AStartWithAFailedCreationWhereAnotherFails).await
}

/// `runsOnlyInARunningInstance`.
#[tokio::test]
#[ignore = "DrasiLib differs: a component that is added after the stop of an empty instance is started"]
async fn u1_nothing_starts_after_the_stop_of_an_empty_instance() -> anyhow::Result<()> {
    differs(Left::AnAdditionAfterTheStopOfAnEmptyInstance).await
}

/// `accept` of the model: the object has the settings already, so it gets no update.
#[tokio::test]
#[ignore = "DrasiLib differs: the Failed component gets a new object, which starts"]
async fn u4_a_change_back_leaves_a_failed_component_as_it_is() -> anyhow::Result<()> {
    differs(Left::AChangeBackToTheSettingsOfAFailedObject).await
}

/// `requestStart` of the model: a failed update is terminal.
#[tokio::test]
#[ignore = "DrasiLib differs: the answer is the failure of the update, or none when the instance does not run, and not `RequestRefused`"]
async fn u4_a_start_after_a_failed_update_is_refused() -> anyhow::Result<()> {
    differs(Left::AStartAfterAFailedUpdate).await
}

/// `shutdown` of the model leaves the data (`disk`) as it is.
#[tokio::test]
#[ignore = "DrasiLib differs: a component whose removal has not ended, or has failed, is told to erase at the shutdown"]
async fn u1_a_shutdown_erases_nothing() -> anyhow::Result<()> {
    differs(Left::AShutdownWithARemovalThatHasNotEnded).await
}

/// `partLeaves` of the model changes only a component that has an object.
#[tokio::test]
#[ignore = "DrasiLib differs: the component is Pending and waits for the part, and its failure is gone"]
async fn u4_a_failed_creation_stays_when_its_part_leaves() -> anyhow::Result<()> {
    differs(Left::APartThatLeavesAFailedCreation).await
}

/// `noObjectOfALostPartStays`.
#[tokio::test]
#[ignore = "DrasiLib differs: the component whose removal failed keeps its object until a retry"]
async fn u4_a_removal_that_failed_ends_when_its_part_leaves() -> anyhow::Result<()> {
    differs(Left::APartThatLeavesAFailedRemoval).await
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
#[ignore = "DrasiLib differs: the interrupted start or retry stays the error of the configuration, and `settled` gives it"]
async fn u1_a_stop_during_a_start_leaves_no_error() -> anyhow::Result<()> {
    differs(Left::AStopDuringAStartWithAFailedCreation).await
}

/// `stop` of the model is valid while a component leaves the graph.
#[tokio::test]
#[ignore = "DrasiLib differs: the stop of the instance fails with an obsolete generation of the component that leaves"]
async fn u1_a_stop_of_the_instance_during_a_removal_succeeds() -> anyhow::Result<()> {
    differs(Left::AStopDuringARemoval).await
}

/// `stop` of the model: the graph gives the settings of an accepted change to a stopped component
/// too, so the change ends as applied.
#[tokio::test]
#[ignore = "DrasiLib differs: the change ends with an error of the configuration, that a stop has superseded it"]
async fn u1_a_change_that_a_stop_of_the_instance_interrupts_is_applied() -> anyhow::Result<()> {
    differs(Left::AStopDuringAnUpdateInPlace).await
}

/// `requestStop` of the model: the stop of a component with settings that could not be built builds
/// them again, also when the component is Failed.
#[tokio::test]
#[ignore = "DrasiLib differs: the new object is not built again, and the update stays not complete"]
async fn u4_a_stop_of_a_failed_component_builds_its_settings_again() -> anyhow::Result<()> {
    differs(Left::AStopRequestForAFailedComponentWithAnUpdateNotBuilt).await
}

/// Rules 11, 17 and 50: `onlyAChangeGetsARevision`, `refusalsAndOperationsStoreNothing`.
#[tokio::test]
async fn u1_u4_runs_of_best_effort() -> anyhow::Result<()> {
    replay("best_effort").await
}

/// `newInstanceStartsFromItsConfiguration`, `shutDownHasNoObject`.
#[tokio::test]
async fn u1_runs_of_memory() -> anyhow::Result<()> {
    replay("memory").await
}

/// Rules 20 to 22, 54 and 55: a change is applied whole or put back, `putBackErasesNoData`.
#[tokio::test]
async fn u5_u6_runs_of_all_or_nothing() -> anyhow::Result<()> {
    replay("all_or_nothing").await
}

/// Rules 33, 34 and 52 to 58: a change that waits for a part stays open, and a withdrawal or its
/// time limit puts it back as a revision of its own. `onlyAllOrNothingIsPutBack`,
/// `putBackRestoresTheConfiguration`, `putBackErasesNoData`, `openChangeIsTheLastEntry`,
/// `anOpenChangeWaitsOnlyForAPart`, `everyOpenChangeHasATimeLimit`,
/// `nothingIsAppliedWhilePreparing`, `nothingIsBuiltWithoutItsPart`, `noObjectOfALostPartStays`.
#[tokio::test]
async fn u5_u6_runs_of_wait() -> anyhow::Result<()> {
    replay("wait").await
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
