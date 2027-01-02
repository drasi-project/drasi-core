// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What no run can check here, and what makes each action.

use drasi_scripted_components::Hook;

use super::runs::{next_call, Node, State, Step, Stretch};

/// Why a run is compared only up to a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Left {
    AnEndOfAChangeThatNoGateHolds,
    AFailureThatNoGateHolds,
    APutBackBeforeTheSwitchOfAFailedComponent,
    APutBackBeforeTheApplyOfAFailedCreation,
    ABuildBeforeAStartOfTheInstanceIsDone,
    AShutdownBeforeTheInstanceIsBuilt,
    AFailureOfACallThatAPutBackMeets,
    AStepBetweenTwoBuildsOrUpdates,
    AStepWhileAStopWaitsForARemoval,
    ANoToTheQuestion,
    ARemovalWithoutAnObjectThatFails,
    AMoveOfThePartWhileAChangeIsOpen,
    AStartWithAFailedCreationThatIsNotToRun,
    AStartThatOnlyLeavesFailedWhatIsNotToRun,
    AChangeBackToTheSettingsOfAnObject,
    APartThatLeavesAFailedCreation,
    AnApplyThatWaitsForAPart,
    AStartWhileAnOpenChangeRemoves,
    AStartRequestForAFailedComponentWithAnUpdateNotBuilt,
    AStopDuringAStartWithAFailedCreation,
    AStopDuringARemoval,
    AStopDuringAChange,
}

/// Each reason, how a stretch meets it, and the step that it waits for. The first one that is
/// met counts.
pub(super) type LeftOut = (Left, fn(&Stretch<'_>) -> bool, &'static str);
pub(super) const LEFT_OUT: &[LeftOut] = &[
    (
        Left::AnEndOfAChangeThatNoGateHolds,
        |stretch| {
            stretch.points().any(|(at, before)| {
                let step = &stretch.steps[at];
                let mut held = stretch.held(at, before).into_iter();
                let ends = step.is_from_outside() && step.outcome == "PutBack";
                ends && !held.any(|(c, ..)| before.is_changing(c))
            })
        },
        "nothing: no hook of a component of the change is left to call, so DrasiLib ends the change before anything can come",
    ),
    (
        Left::AFailureThatNoGateHolds,
        |stretch| {
            stretch.points().any(|(at, before)| {
                let step = &stretch.steps[at];
                let mut held = stretch.held(at, before).into_iter();
                let is_next = |(c, hook, _)| {
                    Some(c) == step.picks.c && [Hook::Stop, Hook::SettingsChanged].contains(&hook)
                };
                step.action == "fails" && held.any(is_next)
            })
        },
        "nothing: the next thing that DrasiLib does is a call on this component, which tells no failure during a call",
    ),
    (
        Left::APutBackBeforeTheSwitchOfAFailedComponent,
        |stretch| {
            put_back(stretch).is_some_and(|(_, step, before)| {
                let mut others = before.nodes.iter().enumerate();
                let others = others.any(|(c, node)| {
                    node.state == "Failed"
                        && Some(c) != step.picks.c
                        && before.is_changing(c)
                        && before.config[c] != 0
                });
                let is_applied = before.change.phase == "Applying"
                    || step.is_from_outside() && has_prepared_all(before);
                others && is_applied
            })
        },
        "nothing: DrasiLib switches a component at rest with the begin of the apply and calls no hook, so nothing comes before it",
    ),
    (
        Left::APutBackBeforeTheApplyOfAFailedCreation,
        |stretch| {
            put_back(stretch).is_some_and(|(_, step, before)| {
                let mut nodes = before.nodes.iter().enumerate();
                let could_not_be_built = nodes.any(|(c, node)| {
                    let has_other_settings = before.is_changing(c) && before.config[c] != 0;
                    node.state == "CreationFailed" && has_other_settings
                });
                could_not_be_built
                    && step.is_from_outside()
                    && before.change.phase == "Preparing"
                    && has_prepared_all(before)
            })
        },
        "nothing: DrasiLib begins the apply when nothing is left to prepare, and no call tells it, so the put-back comes after that",
    ),
    (
        Left::ABuildBeforeAStartOfTheInstanceIsDone,
        |stretch| {
            let nodes = &stretch.before.nodes;
            let mut points = stretch.points().filter(|(at, _)| {
                let built = stretch.calls_before(*at).into_keys();
                let mut built = built.filter(|(_, hook)| *hook == Hook::Initialize);
                built.any(|(c, _)| nodes[c].state == "CreationFailed")
            });
            stretch.first().action == "start"
                && points.any(|(at, before)| {
                    let mut held = stretch.held(at, before).into_iter();
                    held.any(|(_, hook, _)| hook == Hook::Start)
                })
        },
        "nothing: a start of the instance tries a failed creation again when the other starts have ended, so a start that waits holds the build",
    ),
    (
        Left::AShutdownBeforeTheInstanceIsBuilt,
        |stretch| {
            let is_new = ["init", "newInstance"].contains(&&stretch.first().action[..]);
            is_new && stretch.is_interrupted()
        },
        "nothing: a host has the instance only when the builder has built its first objects",
    ),
    (
        Left::AFailureOfACallThatAPutBackMeets,
        |stretch| {
            put_back(stretch).is_some_and(|(at, _, before)| {
                let mut later = stretch.failures_from(at).into_iter();
                later.any(|(c, hook)| next_call(before, c) == Some(hook))
            })
        },
        "nothing: DrasiLib can be at the same call when the change is put back, and nothing tells the one that is to fail from it",
    ),
    (
        Left::AStepBetweenTwoBuildsOrUpdates,
        |stretch| {
            let mut points = stretch.points();
            points.any(|(at, before)| {
                stretch.steps[at].is_from_outside() && stretch.is_in_its_own_order(at, before)
            })
        },
        "nothing: DrasiLib removes, builds first objects and gives settings one after the other in an order of its own, so the one that waits can hold the one that comes first in the run",
    ),
    (
        Left::AStepWhileAStopWaitsForARemoval,
        |stretch| {
            let mut points = stretch.points();
            let is_stopped = points.any(|(at, _)| stretch.steps[at].action == "stop");
            is_stopped
                && points.any(|(at, before)| {
                    let mut held = stretch.held(at, before).into_iter();
                    held.any(|(c, ..)| before.nodes[c].leaving)
                })
        },
        "nothing: a stop of the instance ends when the component has left, so the call that the next step would hold holds the stop",
    ),
    (
        Left::ANoToTheQuestion,
        |stretch| fails(stretch, "ask"),
        "nothing: a running object is asked before the request is accepted, so the code never takes this step",
    ),
    (
        Left::ARemovalWithoutAnObjectThatFails,
        |stretch| {
            stretch.steps_from().any(|(step, before)| {
                step.action == "remove"
                    && step.picks.ok == Some(false)
                    && step.picks.c.is_some_and(|c| !before.nodes[c].has_object())
            })
        },
        "nothing: the component has no object, so the graph calls no hook that could fail",
    ),
    (
        Left::AMoveOfThePartWhileAChangeIsOpen,
        |stretch| {
            let moves = ["partLeaves", "partArrives"].contains(&&stretch.first().action[..]);
            moves && !stretch.before.change.phase.is_empty()
        },
        "the owner: only a definition moves a part, and while a change is open it is refused with `ChangeInProgress`",
    ),
];

/// The steps that DrasiLib does not take as the model does. Each has an ignored test, and goes with
/// it when DrasiLib is repaired.
pub(super) const DIFFERS: &[LeftOut] = &[
    (
        Left::AStartWithAFailedCreationThatIsNotToRun,
        |stretch| {
            let started = &stretch.states[0].nodes;
            let mut nodes = stretch.before.nodes.iter().zip(started);
            stretch.first().action == "start"
                && nodes.any(|(node, started)| node.state == "CreationFailed" && !started.to_run)
        },
        "a repair: a start of the instance does not try the failed creation again of a component that is not to run",
    ),
    (
        Left::AStartThatOnlyLeavesFailedWhatIsNotToRun,
        |stretch| {
            let started = &stretch.states[0].nodes;
            let failed = &stretch.seen.failed;
            stretch.first().action == "start"
                && !failed.is_empty()
                && failed.iter().all(|c| !started[*c].to_run)
        },
        "a repair: a start of the instance names a Failed component that is not to run only beside one that is",
    ),
    (
        Left::AChangeBackToTheSettingsOfAnObject,
        |stretch| {
            let first = stretch.first();
            let mut nodes = stretch.before.nodes.iter().enumerate();
            // A component that works has the same settings when its new object is there.
            let waits = !stretch.after().change.phase.is_empty();
            first.outcome == "Accepted"
                && nodes.any(|(c, node)| {
                    (node.state == "Failed" && node.failure != "Update" || waits && node.stale)
                        && node.active == first.picks.target[c]
                        && node.active != stretch.before.config[c]
                })
        },
        "a repair: the object has the settings already, and DrasiLib builds another one, which starts for a Failed component and waits beside the old one in an open change",
    ),
    (
        Left::APartThatLeavesAFailedCreation,
        |stretch| part_leaves(stretch, |node| node.state == "CreationFailed"),
        "a repair: the component is Pending and waits for the part, and its failure is gone",
    ),
    (
        Left::AnApplyThatWaitsForAPart,
        |stretch| stretch.after().change.phase == "Applying",
        "a repair: the change ends as applied while a component of it cannot be built without its part",
    ),
    (
        Left::AStartWhileAnOpenChangeRemoves,
        |stretch| {
            let change = &stretch.before.change;
            let mut leaves = change.previous.iter().zip(&stretch.before.config);
            stretch.first().action == "start"
                && !change.phase.is_empty()
                && leaves.any(|(before, now)| *before != 0 && *now == 0)
        },
        "a repair: a start of the instance starts a component that the open change removes",
    ),
    (
        Left::AStartRequestForAFailedComponentWithAnUpdateNotBuilt,
        |stretch| {
            is_request(stretch, "requestStart", |node| {
                node.state == "Failed" && node.failure != "Update" && node.stale
            })
        },
        "a repair: the component starts with the settings that it has, and the new ones are not tried again",
    ),
    (
        Left::AStopDuringAStartWithAFailedCreation,
        |stretch| {
            let mut nodes = stretch.before.nodes.iter();
            let mut later = stretch.steps.iter();
            // A retry of the one component is interrupted in the same way.
            ["start", "requestRetry"].contains(&&stretch.first().action[..])
                && later.any(|step| step.action == "stop")
                && nodes.any(|node| node.state == "CreationFailed")
        },
        "a repair: the interrupted start or retry stays the error of the configuration, and a failed creation is not tried again",
    ),
    (
        Left::AStopDuringARemoval,
        |stretch| {
            stretch.points().any(|(at, before)| {
                let mut held = stretch.held(at, before).into_iter();
                stretch.steps[at].action == "stop" && held.any(|(c, ..)| before.is_removed(c))
            })
        },
        "a repair: a change whose removal the stop meets ends with an error, and the component leaves",
    ),
    (
        Left::AStopDuringAChange,
        |stretch| {
            stretch.points().any(|(at, before)| {
                let mut held = stretch.held(at, before).into_iter();
                let is_built_again = |c: usize| stretch.before.nodes[c].state == "CreationFailed";
                stretch.steps[at].action == "stop"
                    && stretch.first().action == "apply"
                    && held.any(|(c, hook, _)| {
                        hook == Hook::SettingsChanged
                            || hook == Hook::Initialize && is_built_again(c)
                    })
            })
        },
        "a repair: a change that gives an object other settings, or builds one again, ends with an error when the stop comes before that, and is carried out",
    ),
];

/// Nothing keeps DrasiLib from the apply of the open change. It asks the objects before it accepts
/// the change.
fn has_prepared_all(state: &State) -> bool {
    !(0..state.nodes.len()).any(|c| state.is_to_prepare(c))
}

/// The step of the stretch that puts the change back, and the state before it.
pub(super) fn put_back<'a>(stretch: &'a Stretch<'_>) -> Option<(usize, &'a Step, &'a State)> {
    let mut steps = stretch.steps_from().enumerate();
    let found = steps.find(|(_, (step, _))| step.outcome == "PutBack");
    found.map(|(at, (step, before))| (at, step, before))
}

/// The change that is put back gave other settings to a component that is like this.
pub(super) fn puts_back(stretch: &Stretch<'_>, with: impl Fn(&Node) -> bool) -> bool {
    put_back(stretch).is_some_and(|(_, _, before)| {
        let mut nodes = before.nodes.iter().enumerate();
        nodes.any(|(c, node)| {
            let (now, was) = (before.config[c], before.change.previous[c]);
            with(node) && now != was && now != 0 && was != 0
        })
    })
}

/// The part leaves, and the component that is built with it is like this.
pub(super) fn part_leaves(stretch: &Stretch<'_>, with: impl Fn(&Node) -> bool) -> bool {
    // `email` is the one that is built with a part.
    stretch.first().action == "partLeaves" && with(&stretch.before.nodes[1])
}

pub(super) fn is_a_stop(stretch: &Stretch<'_>, with: impl Fn(&Node) -> bool) -> bool {
    let mut stops = stretch
        .steps_from()
        .filter(|(step, _)| step.action == "stop");
    stops.any(|(_, before)| before.nodes.iter().any(&with))
}

pub(super) fn fails(stretch: &Stretch<'_>, action: &str) -> bool {
    let mut steps = stretch.steps.iter();
    steps.any(|step| step.action == action && step.picks.ok == Some(false))
}

pub(super) fn is_request(stretch: &Stretch<'_>, action: &str, of: impl Fn(&Node) -> bool) -> bool {
    let first = stretch.first();
    first.action == action && first.picks.c.is_some_and(|c| of(&stretch.before.nodes[c]))
}

/// What makes an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    /// A call of the driver, or the script of a component.
    TheDriver,
    /// DrasiLib, by itself.
    DrasiLib,
    /// No run of these instances has it: part 3 of the replay.
    NoRunYet,
}

/// The actions of the model, in their order in `step`.
pub(super) const ACTIONS: [(&str, By); 27] = [
    ("apply", By::TheDriver),
    ("withdraw", By::TheDriver),
    ("takeSnapshot", By::NoRunYet),
    ("deleteSnapshot", By::NoRunYet),
    ("applySnapshot", By::NoRunYet),
    ("requestStart", By::TheDriver),
    ("requestStop", By::TheDriver),
    ("requestRetry", By::TheDriver),
    ("requestRemoveAgain", By::TheDriver),
    ("start", By::TheDriver),
    ("stop", By::TheDriver),
    ("shutdown", By::TheDriver),
    ("newInstance", By::TheDriver),
    ("build", By::DrasiLib),
    ("stage", By::DrasiLib),
    ("ask", By::DrasiLib),
    ("beginApply", By::DrasiLib),
    ("update", By::DrasiLib),
    ("switch", By::DrasiLib),
    ("startComponent", By::DrasiLib),
    ("fails", By::TheDriver),
    ("discard", By::DrasiLib),
    ("remove", By::DrasiLib),
    ("endChange", By::DrasiLib),
    ("timeLimit", By::TheDriver),
    ("partLeaves", By::TheDriver),
    ("partArrives", By::TheDriver),
];
