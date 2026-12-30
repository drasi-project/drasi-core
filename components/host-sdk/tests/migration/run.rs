// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Running a [`Spec`] beside its [`Model`]: every step and change is made on
//! both, and [`Run::check`] compares what each recorder received with what
//! the model expects.

use std::{collections::BTreeMap, time::Duration};

use anyhow::Context;
use drasi_contracts::configuration_change::{ConfigurationChange, Directive};
use drasi_lib::management::ApplyMode;

use crate::lab::{Configuration, Lab, WAIT};
use crate::oracle::{fold, Change, Image, Model};
use crate::spec::Spec;
use drasi_test_components::control::Results;

/// How long a recorder is watched for changes beyond those expected.
const QUIET: Duration = Duration::from_millis(150);

pub struct Run {
    pub lab: Lab,
    pub model: Model,
    /// Each recorder's received count at its mark.
    marks: BTreeMap<String, usize>,
    /// How many checks passed.
    pub checks: usize,
}

impl Run {
    pub async fn seed(spec: &Spec, configuration: Configuration) -> anyhow::Result<Self> {
        let lab = Lab::seed(spec, configuration).await?;
        let mut run = Self {
            lab,
            model: Model::new(spec),
            marks: BTreeMap::new(),
            checks: 0,
        };
        for name in spec.recorders.keys() {
            run.marks.insert(name.clone(), 0);
        }
        Ok(run)
    }

    /// A run of an instance already built from `spec`, with nothing emitted.
    pub fn adopt(lab: Lab, spec: &Spec) -> Self {
        Self {
            lab,
            model: Model::new(spec),
            marks: spec
                .recorders
                .keys()
                .map(|name| (name.clone(), 0))
                .collect(),
            checks: 0,
        }
    }

    pub fn spec(&self) -> &Spec {
        &self.model.spec
    }

    pub async fn emit(&mut self, source: &str, steps: u64) -> anyhow::Result<()> {
        let published = self.lab.emit(source, steps).await?;
        self.model.emit(source, steps);
        anyhow::ensure!(
            published.position == self.model.position(source),
            "source `{source}` is at step {} but the model is at {}",
            published.position,
            self.model.position(source)
        );
        Ok(())
    }

    /// Requests `steps` steps of `source` without waiting, for steps during
    /// a change; [`Self::emit_requested`] waits for them.
    pub fn during(&self, source: &str, steps: u64) -> anyhow::Result<(u64, u64)> {
        Ok((self.lab.request(source, steps)?, steps))
    }

    /// Waits for steps requested with [`Self::during`] and adds them to the
    /// model.
    pub async fn emit_requested(
        &mut self,
        source: &str,
        (target, steps): (u64, u64),
    ) -> anyhow::Result<()> {
        let published = self.lab.reached(source, target).await?;
        self.model.emit(source, steps);
        anyhow::ensure!(
            published.position == self.model.position(source),
            "source `{source}` is at step {} but the model is at {}",
            published.position,
            self.model.position(source)
        );
        Ok(())
    }

    /// What recorder `name` received.
    pub fn received(&self, name: &str) -> anyhow::Result<Vec<Change>> {
        Ok(self
            .lab
            .recording(name)?
            .received()?
            .iter()
            .map(Change::from)
            .collect())
    }

    /// Checks every recorder: after its mark it received exactly the changes
    /// the model expects, in order, and nothing more; and it holds exactly
    /// the elements the model expects.
    pub async fn check(&mut self) -> anyhow::Result<()> {
        let names: Vec<String> = self.spec().recorders.keys().cloned().collect();
        for name in &names {
            let mark = self.marks.get(name).copied().unwrap_or(0);
            let expected = self.model.expected(name).to_vec();
            let recording = self.lab.recording(name)?;
            let waited = recording.wait_for(mark + expected.len(), WAIT).await;
            tokio::time::sleep(QUIET).await;
            let received = self.received(name)?;
            let after = received.get(mark..).unwrap_or_default();
            if waited.is_err() || after != expected.as_slice() {
                anyhow::bail!(
                    "recorder `{name}` received after its mark:\n{}\nexpected:\n{}\n{}",
                    lines(after),
                    lines(&expected),
                    self.lab.states()
                );
            }
            let mut deliveries = std::collections::BTreeSet::new();
            for entry in recording.received()? {
                if let Some(delivery) = &entry.delivery {
                    anyhow::ensure!(
                        deliveries.insert(delivery.clone()),
                        "recorder `{name}` received delivery {delivery} twice"
                    );
                }
            }
            let held = fold(&received);
            anyhow::ensure!(
                &held == self.model.held(name),
                "recorder `{name}` holds\n{}\nexpected\n{}",
                images(&held),
                images(self.model.held(name))
            );
        }
        self.check_views().await?;
        self.checks += 1;
        Ok(())
    }

    /// Checks every results view that starts from its producer's current
    /// contents and whose producer keeps them (a source or a total): it
    /// holds exactly those contents, and nothing of any other input.
    pub async fn check_views(&self) -> anyhow::Result<()> {
        for (name, view) in &self.spec().views {
            let spec = self.spec();
            if view.no_bootstrap
                || !(spec.sources.contains_key(&view.input)
                    || spec.totals.contains_key(&view.input))
            {
                continue;
            }
            let expected = self.model.contents(&view.input);
            let producer = self.lab.id(&view.input)?;
            let results = self.lab.view(name)?;
            let matches = |held: &Results| {
                held.keys()
                    .all(|input| input.starts_with(&format!("{producer}/")))
                    && view_held(held, &producer) == expected
            };
            let reached = results.wait_until(matches, WAIT).await;
            tokio::time::sleep(QUIET).await;
            let held = results.results()?;
            if reached.is_err() || !matches(&held) {
                anyhow::bail!(
                    "results view `{name}` holds\n{}\ninputs {:?} after events {:#?}\nexpected\n{}\n{}",
                    images(&view_held(&held, &producer)),
                    held.keys().collect::<Vec<_>>(),
                    results.events()?,
                    images(&expected),
                    self.lab.states()
                );
            }
        }
        Ok(())
    }

    /// Waits until recorder `name` holds `held` and keeps it, then marks it
    /// there: what it received on the way (which may pass through `held`) is
    /// what the specification leaves open.
    pub async fn converge(
        &mut self,
        name: &str,
        held: BTreeMap<String, Image>,
    ) -> anyhow::Result<()> {
        let deadline = tokio::time::Instant::now() + WAIT;
        self.rebuild_reached(name, deadline).await?;
        loop {
            let received = self.received(name)?;
            let current = fold(&received);
            if current == held {
                tokio::time::sleep(QUIET).await;
                let after = self.received(name)?;
                if after.len() == received.len() {
                    self.marks.insert(name.to_owned(), received.len());
                    self.model.mark(name, held);
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                anyhow::bail!(
                    "recorder `{name}` holds\n{}\nexpected\n{}\nreceived:\n{}\n{}",
                    images(&current),
                    images(&held),
                    lines(&received),
                    self.lab.states()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The model of a rebuild of `producer` from its inputs, cascading to
    /// every subscriber (7.3): a total starts again from its input's starting
    /// state (empty with `bootstrap: none`), and a recorder, which takes no
    /// starting state, follows the rebuilt producer from the rebuild, holding
    /// what it received before. Waits for the recorders to settle first: what
    /// they received on the way is what the specification leaves open.
    pub async fn rebuilt(&mut self, producer: &str) -> anyhow::Result<()> {
        let mut pending = vec![producer.to_owned()];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(total) = self.spec().totals.get(&name) {
                let empty = total.no_bootstrap;
                self.model.start_total(&name, empty);
            }
            if self.spec().recorders.contains_key(&name) {
                self.follow_anew(&name).await?;
            }
            pending.extend(self.spec().subscribers_of(&name));
        }
        Ok(())
    }

    /// Whether a `replace` of `name` rebuilds it: a total on a memory store
    /// (7.2).
    pub fn replace_rebuilds(&self, name: &str) -> bool {
        self.spec().store == crate::spec::Store::Memory && self.spec().totals.contains_key(name)
    }

    /// Waits until recorder `name` receives nothing more for a while, then
    /// marks it there, holding what it received.
    async fn follow_anew(&mut self, name: &str) -> anyhow::Result<()> {
        let deadline = tokio::time::Instant::now() + WAIT;
        self.rebuild_reached(name, deadline).await?;
        let mut received = self.received(name)?;
        loop {
            tokio::time::sleep(QUIET).await;
            let now = self.received(name)?;
            if now.len() == received.len() {
                break;
            }
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                "recorder `{name}` did not settle"
            );
            received = now;
        }
        self.marks.insert(name.to_owned(), received.len());
        self.model.mark(name, fold(&received));
        Ok(())
    }

    /// Waits until recorder `name`, reading a total rebuilt (or created anew)
    /// on a durable store, has received the rebuild's outcome: after what it received
    /// before the rebuild, the last change of each of the total's groups is
    /// the group the model rebuilt. Silence alone cannot tell a replay of the
    /// source's journal that has not reached the recorder yet from one that
    /// has finished. A rebuild on a memory store starts from its provider's
    /// rows and sends the recorder nothing.
    async fn rebuild_reached(
        &self,
        name: &str,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<()> {
        let input = &self.spec().recorders[name].input;
        if self.spec().store != crate::spec::Store::Durable
            || !self.spec().totals.contains_key(input)
        {
            return Ok(());
        }
        let contents = self.model.contents(input);
        let before = self.marks.get(name).copied().unwrap_or(0) + self.model.expected(name).len();
        loop {
            let received = self.received(name)?;
            let since = fold(received.get(before..).unwrap_or_default());
            if contents
                .iter()
                .all(|(element, image)| since.get(element) == Some(image))
            {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                anyhow::bail!(
                    "recorder `{name}` did not receive the rebuild of `{input}`: it received since the rebuild\n{}\nexpected to hold\n{}\n{}",
                    images(&since),
                    images(&contents),
                    self.lab.states()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Marks recorder `name` where it is now: a new recorder component.
    pub fn restart_mark(&mut self, name: &str) -> anyhow::Result<()> {
        let received = self.lab.recording(name)?.len();
        self.marks.insert(name.to_owned(), received);
        Ok(())
    }

    /// Forgets the mark of a removed recorder.
    pub fn forget_mark(&mut self, name: &str) {
        self.marks.remove(name);
    }

    /// Moves the mark of a recorder renamed with its ID.
    pub fn rename_mark(&mut self, from: &str, to: &str) {
        if let Some(mark) = self.marks.remove(from) {
            self.marks.insert(to.to_owned(), mark);
        }
    }

    /// Applies the model's spec (Replace) with `directives`.
    pub async fn apply(
        &mut self,
        directives: Vec<Directive>,
    ) -> anyhow::Result<ConfigurationChange> {
        let definition = self.spec().definition();
        self.lab
            .apply(&definition, ApplyMode::Replace, directives)
            .await
            .with_context(|| format!("applying\n{}", self.spec().to_json()))
    }

    /// Merges the entries `names` of the model's spec.
    pub async fn merge(&mut self, names: &[&str]) -> anyhow::Result<ConfigurationChange> {
        let definition = self.spec().partial(names);
        self.lab
            .apply(&definition, ApplyMode::Merge, Vec::new())
            .await
            .with_context(|| format!("merging {names:?}"))
    }
}

/// The plan the change gave the component `name`, as `mode/data`.
pub fn plan(change: &ConfigurationChange, name: &str) -> Option<String> {
    use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
    change
        .operations
        .iter()
        .find_map(|operation| match operation {
            ConfigurationOperation::Updated {
                after: ChangeRecord::Component(component),
                plan: Some(plan),
                ..
            } if component.name == name => Some(format!("{:?}/{:?}", plan.mode, plan.data)),
            _ => None,
        })
}

/// What a results view holds of the outputs of `producer` (by ID), by
/// element ID.
pub fn view_held(held: &Results, producer: &str) -> BTreeMap<String, Image> {
    held.iter()
        .filter(|(input, _)| input.starts_with(&format!("{producer}/")))
        .flat_map(|(_, elements)| elements.iter())
        .map(|((_, element), image)| {
            (
                element.clone(),
                Image {
                    labels: image.labels.clone(),
                    properties: image.properties.clone(),
                },
            )
        })
        .collect()
}

fn lines(changes: &[Change]) -> String {
    changes
        .iter()
        .map(|change| format!("  {change}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn images(state: &BTreeMap<String, Image>) -> String {
    state
        .iter()
        .map(|(id, image)| format!("  {id} {:?} {:?}", image.labels, image.properties))
        .collect::<Vec<_>>()
        .join("\n")
}
