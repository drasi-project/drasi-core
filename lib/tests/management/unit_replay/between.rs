// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What comes while DrasiLib is at work: the order of the run is made with the gates of the
//! scripts. A gate holds a call until what comes before it in the run has come. It decides an
//! order and no length of time.

use std::collections::BTreeMap;

use anyhow::{bail, Context as _};
use drasi_scripted_components::{Call, Gate, Hook, Outcome, Script, Scripts};

use drasi_lib::status::InstanceStatus;

use super::{
    driver::{within, Driver},
    runs::{calls_of, Stretch, NAMES},
};

/// A step that comes while the graph has steps to take: one from outside, or a failure that puts
/// the change back.
struct Point {
    at: usize,
    /// The calls that come after it, each held at its gate.
    gates: Vec<Gate>,
    /// The gates that open after it. The others hold their call for a later point too.
    opens: Vec<Gate>,
    /// All that is left of the work is to start components.
    only_starts: bool,
    /// The call of the same component before the one that fails, held until the other components
    /// are as far as the run says.
    before: Option<Gate>,
}

/// The points of a stretch, with their gates closed.
pub(super) struct Between {
    points: Vec<Point>,
    /// Where the calls of the stretch begin.
    mark: usize,
}

/// Holds a call: the number `n` of its hook from now.
fn hold(script: &Script, hook: Hook, n: u64) -> Gate {
    // `Script::hold` holds the next call only, so the gate comes from a script of no component.
    let gate = Scripts::new().script(script.component()).hold(hook);
    script.nth(hook, n, Outcome::Hold(gate.clone()));
    gate
}

impl Between {
    pub(super) fn of(driver: &Driver<'_>, stretch: &Stretch<'_>) -> Self {
        let scripts = NAMES.map(|name| driver.scripts.script(name));
        let failures = stretch.failures();
        let mut points = Vec::new();
        // A call waits at one gate, also when it comes after more than one point.
        let mut all_gates = BTreeMap::new();
        let mut last_points = BTreeMap::new();
        for (at, before) in stretch.points() {
            for call in stretch.held(at, before) {
                last_points.insert(call, at);
            }
        }
        for (at, before) in stretch.points() {
            let step = &stretch.steps[at];
            let calls = stretch.calls_before(at);
            let fails = (!step.is_from_outside()).then_some(step.picks.c).flatten();
            let held = stretch.held(at, before);
            let only_starts = held.iter().all(|(_, hook, _)| *hook == Hook::Start);
            let (mut gates, mut opens) = (Vec::new(), Vec::new());
            for call in held {
                let (c, hook, number) = call;
                let gate = all_gates.entry(call);
                let gate = gate.or_insert_with(|| hold(&scripts[c], hook, number));
                gates.push(gate.clone());
                if last_points[&call] == at {
                    opens.push(gate.clone());
                }
            }
            let applied_from = stretch.steps[..at].iter();
            let applied_from = applied_from.collect::<Vec<_>>();
            let applied_from = applied_from
                .iter()
                .rposition(|step| step.action == "beginApply");
            let earlier = fails.zip(applied_from).and_then(|(c, from)| {
                let steps = stretch.steps_from().take(at).skip(from);
                let calls = steps.flat_map(|(step, before)| calls_of(step, before));
                let last = calls.filter(|(of, ..)| *of == c).last();
                last.map(|(c, hook, _)| (c, hook))
            });
            let before = earlier.and_then(|(c, hook)| {
                let number = calls.get(&(c, hook)).copied()?;
                (!failures.contains(&(c, hook, number))).then(|| hold(&scripts[c], hook, number))
            });
            points.push(Point {
                at,
                gates,
                opens,
                only_starts,
                before,
            });
        }
        Self {
            points,
            mark: driver.scripts.mark(),
        }
    }

    /// Makes each step in its place.
    pub(super) async fn take(
        self,
        driver: &Driver<'_>,
        stretch: &Stretch<'_>,
    ) -> anyhow::Result<()> {
        for point in &self.points {
            let step = &stretch.steps[point.at];
            let done = self.are_done(driver, stretch, point);
            done.await
                .with_context(|| format!("before `{}`", step.action))?;
            if let Some(gate) = &point.before {
                gate.release();
            }
            if step.is_from_outside() && !point.gates.is_empty() {
                // DrasiLib gives a change to one component after the other in some cases, so it
                // does not come to every gate.
                let entered = point.gates.iter().map(|gate| Box::pin(gate.entered()));
                let entered = futures::future::select_all(entered).await.0;
                entered.map_err(anyhow::Error::msg)?;
            }
            let is_put_back = step.outcome == "PutBack";
            let release = async {
                if is_put_back {
                    let revision = stretch.states[point.at].revision;
                    let shows = driver.shows("the put-back", |status| {
                        driver.of_the_model(status.accepted_revision) >= revision
                    });
                    shows.await?;
                }
                point.opens.iter().for_each(Gate::release);
                anyhow::Ok(())
            };
            match step.action.as_str() {
                "fails" => {
                    let c = step.picks.c.context("no component")?;
                    driver.fails(NAMES[c]).await?;
                    release.await?;
                }
                "timeLimit" => {
                    driver.the_limit_passes().await;
                    release.await?;
                }
                "withdraw" => {
                    let open = driver.open.context("no change is open")?;
                    let withdrawal = within("the withdrawal", driver.core.withdraw(open));
                    let (withdrawn, released) = tokio::join!(withdrawal, release);
                    withdrawn??;
                    released?;
                }
                // Nothing tells that DrasiLib has begun with it. It is asked before the calls
                // that are held go on.
                "stop" => {
                    // A start that it interrupts has begun.
                    driver.shows("the start", |status| status.running).await?;
                    if point.only_starts && stretch.first().action == "apply" {
                        // A stop that meets the pass of the change that waits for these starts
                        // ends the change with an error, or not (`AStopDuringAnUpdateInPlace`).
                        let is_applied = |status: &InstanceStatus| {
                            status.applied_revision == Some(status.accepted_revision)
                        };
                        driver.shows("the pass", is_applied).await?;
                    }
                    let (stopped, released) =
                        tokio::join!(within("the stop", driver.core.stop()), release);
                    released?;
                    stopped??;
                }
                "shutdown" => {
                    let shutdown = within("the shutdown", driver.core.shutdown());
                    let (ended, released) = tokio::join!(shutdown, release);
                    released?;
                    ended?.result?;
                }
                _ if is_put_back => release.await?,
                other => bail!("nothing makes `{other}` here"),
            }
        }
        Ok(())
    }

    /// Waits until the calls have ended that the run has before the point.
    async fn are_done(
        &self,
        driver: &Driver<'_>,
        stretch: &Stretch<'_>,
        point: &Point,
    ) -> anyhow::Result<()> {
        let failures = stretch.failures();
        let expected = stretch.calls_before(point.at);
        let is_held =
            |c: usize| point.before.is_some() && stretch.steps[point.at].picks.c == Some(c);
        let done = |calls: &[Call]| {
            expected.iter().all(|((c, hook), count)| {
                let calls = calls[self.mark..].iter();
                let calls = calls.filter(|it| it.component == NAMES[*c] && it.hook == *hook);
                let ended = (1..).zip(calls).filter(|(number, call)| {
                    call.succeeded || failures.contains(&(*c, *hook, *number))
                });
                let ended = ended.map(|(number, _)| number).max().unwrap_or(0);
                is_held(*c) || ended >= *count
            })
        };
        let done = driver.scripts.wait_for("the calls before it", done);
        done.await.map_err(anyhow::Error::msg)
    }
}
