// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A deterministic pseudo-random walk of migrations from each base graph:
//! every migration is one change chosen by a seeded generator (a setting of
//! any component under each of its plans, a directive, a reader added,
//! removed or renamed, a stop and start), with steps before it, during it
//! where the change does not decide what the steps are, and after it; the
//! oracle is checked after every migration. A migration stopped by a
//! reported finding is counted under it, and the walk goes on from a graph
//! seeded afresh from the walk's current definition; any other failure
//! fails the walk.

use std::collections::BTreeMap;

use drasi_contracts::configuration_change::Directive;

use crate::findings::finding;
use crate::lab::Configuration;
use crate::run::Run;
use crate::spec::Store;

/// How many migrations each walk makes.
const MIGRATIONS: usize = 24;

/// A deterministic generator (xorshift64*).
struct Walk(u64);

impl Walk {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % bound as u64) as usize
    }

    fn pick<'a>(&mut self, names: &'a [String]) -> &'a str {
        &names[self.below(names.len())]
    }
}

/// What one walk did.
#[derive(Default, Debug)]
struct Tally {
    migrations: BTreeMap<&'static str, usize>,
    checks: usize,
    reseeded: usize,
    findings: BTreeMap<&'static str, usize>,
}

fn names(map: &BTreeMap<String, impl Sized>) -> Vec<String> {
    map.keys().cloned().collect()
}

/// The migrations, by the number [`migrate`] takes.
const MIGRATION_NAMES: [&str; 16] = [
    "source seed (in place)",
    "source label (in place)",
    "source keys and groups (restart)",
    "total label (in place)",
    "total tag (recreate, preserve)",
    "total scale (recreate, rebootstrap)",
    "map-filter rule (in place)",
    "map-filter scale (restart)",
    "map-filter label (recreate)",
    "recorder note (in place)",
    "reader added (merge)",
    "reader removed (replace)",
    "reader renamed with id",
    "restart directive",
    "replace directive",
    "stop, change, start",
];

/// Makes migration `kind` on `run`, choosing its subjects with `walk`.
async fn migrate(
    run: &mut Run,
    walk: &mut Walk,
    kind: usize,
    counter: usize,
) -> anyhow::Result<()> {
    let sources = names(&run.spec().sources);
    let totals = names(&run.spec().totals);
    let filters = names(&run.spec().filters);
    let recorders = names(&run.spec().recorders);
    let source = walk.pick(&sources).to_owned();
    match kind {
        0 => {
            run.model
                .spec
                .sources
                .get_mut(&source)
                .expect("source")
                .seed += 1;
            run.apply(Vec::new()).await?;
            Ok(())
        }
        1 => {
            run.model
                .spec
                .sources
                .get_mut(&source)
                .expect("source")
                .label = format!("Row{counter}");
            run.apply(Vec::new()).await?;
            Ok(())
        }
        2 => {
            let spec = run.model.spec.sources.get_mut(&source).expect("source");
            spec.keys = 6 + (spec.keys + 1) % 6;
            spec.groups = 2 + (spec.groups + 1) % 3;
            run.apply(Vec::new()).await?;
            Ok(())
        }
        3 => {
            let total = walk.pick(&totals).to_owned();
            run.model.spec.totals.get_mut(&total).expect("total").label = format!("Total{counter}");
            run.apply(Vec::new()).await?;
            Ok(())
        }
        4 => {
            let total = walk.pick(&totals).to_owned();
            run.model.spec.totals.get_mut(&total).expect("total").tag = format!("t{counter}");
            let during = run.during(&source, 3)?;
            run.apply(Vec::new()).await?;
            run.emit_requested(&source, during).await?;
            // A recreation rebuilds a total on a memory store (7.2).
            if run.replace_rebuilds(&total) {
                run.rebuilt(&total).await?;
            }
            Ok(())
        }
        5 => {
            let total = walk.pick(&totals).to_owned();
            run.model.spec.totals.get_mut(&total).expect("total").scale += 1;
            run.apply(Vec::new()).await?;
            run.rebuilt(&total).await?;
            Ok(())
        }
        6 => {
            let filter = walk.pick(&filters).to_owned();
            let spec = run.model.spec.filters.get_mut(&filter).expect("filter");
            spec.remainder = (spec.remainder + 1) % spec.modulus;
            run.apply(Vec::new()).await?;
            Ok(())
        }
        7 => {
            let filter = walk.pick(&filters).to_owned();
            run.model
                .spec
                .filters
                .get_mut(&filter)
                .expect("filter")
                .scale += 1;
            run.apply(Vec::new()).await?;
            Ok(())
        }
        8 => {
            let filter = walk.pick(&filters).to_owned();
            run.model
                .spec
                .filters
                .get_mut(&filter)
                .expect("filter")
                .label = format!("Kept{counter}");
            run.apply(Vec::new()).await?;
            Ok(())
        }
        9 => {
            let recorder = walk.pick(&recorders).to_owned();
            run.model
                .spec
                .recorders
                .get_mut(&recorder)
                .expect("recorder")
                .note = format!("n{counter}");
            let during = run.during(&source, 3)?;
            run.apply(Vec::new()).await?;
            run.emit_requested(&source, during).await?;
            Ok(())
        }
        10 => {
            let producers: Vec<String> = sources
                .iter()
                .chain(&totals)
                .chain(&filters)
                .cloned()
                .collect();
            let producer = walk.pick(&producers).to_owned();
            let name = format!("r{counter}");
            run.model.spec = run.model.spec.clone().recorder(&name, &producer);
            run.merge(&[name.as_str()]).await?;
            run.model.attach_recorder(&name);
            if !run.model.journaled(&producer) {
                run.restart_mark(&name)?;
            }
            Ok(())
        }
        11 => {
            let recorder = walk.pick(&recorders).to_owned();
            run.model.spec.remove(&recorder);
            run.apply(Vec::new()).await?;
            run.model.remove(&recorder);
            run.forget_mark(&recorder);
            Ok(())
        }
        12 => {
            let recorder = walk.pick(&recorders).to_owned();
            let renamed = format!("{recorder}-{counter}");
            let id = run.lab.id(&recorder)?;
            run.model.spec.rename(&recorder, &renamed, Some(id));
            run.model.rename(&recorder, &renamed);
            run.rename_mark(&recorder, &renamed);
            let during = run.during(&source, 3)?;
            run.apply(Vec::new()).await?;
            run.emit_requested(&source, during).await?;
            Ok(())
        }
        13 => {
            let all = run.spec().names();
            let name = walk.pick(&all).to_owned();
            let during = run.during(&source, 3)?;
            run.apply(vec![Directive::Restart(vec![name])]).await?;
            run.emit_requested(&source, during).await?;
            Ok(())
        }
        14 => {
            let all = run.spec().names();
            let name = walk.pick(&all).to_owned();
            let during = run.during(&source, 3)?;
            run.apply(vec![Directive::Replace(vec![name.clone()])])
                .await?;
            run.emit_requested(&source, during).await?;
            if run.replace_rebuilds(&name) {
                run.rebuilt(&name).await?;
            }
            Ok(())
        }
        15 => {
            run.lab.stop().await?;
            if let Some(total) = totals.first() {
                run.model.spec.totals.get_mut(total).expect("total").tag = format!("s{counter}");
            }
            run.apply(Vec::new()).await?;
            run.lab.start().await?;
            if let Some(total) = totals.first().filter(|total| run.replace_rebuilds(total)) {
                run.rebuilt(total).await?;
            }
            Ok(())
        }
        _ => anyhow::bail!("no migration {kind}"),
    }
}

/// A migration `walk` chooses that `spec` can take.
fn choose(walk: &mut Walk, spec: &crate::spec::Spec) -> usize {
    loop {
        let kind = walk.below(MIGRATION_NAMES.len());
        let possible = match kind {
            3..=5 => !spec.totals.is_empty(),
            6..=8 => !spec.filters.is_empty(),
            9 | 12 => !spec.recorders.is_empty(),
            11 => spec.recorders.len() > 1,
            _ => true,
        };
        if possible {
            return kind;
        }
    }
}

/// Drives `steps` steps of every source and checks.
async fn steps(run: &mut Run, steps: u64) -> anyhow::Result<()> {
    for source in names(&run.spec().sources) {
        run.emit(&source, steps).await?;
    }
    run.check().await
}

async fn walk(store: Store, seed: u64) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    let base = crate::cases::base(store)
        .source("more", 5, 6, 2)
        .total("more-totals", "more")
        .recorder("more-sums", "more-totals");
    let mut walk = Walk(seed | 1);
    let mut tally = Tally::default();
    let mut run = Run::seed(&base, Configuration::for_spec(&base)).await?;
    steps(&mut run, 10).await?;
    for counter in 1..=MIGRATIONS {
        let kind = choose(&mut walk, run.spec());
        let name = MIGRATION_NAMES[kind];
        let result = async {
            migrate(&mut run, &mut walk, kind, counter).await?;
            steps(&mut run, 5).await
        }
        .await
        .map_err(|error| error.context(format!("migration: {name}")));
        match result {
            Ok(()) => *tally.migrations.entry(name).or_default() += 1,
            Err(error) => {
                let text = format!("{error:#}");
                let Some(label) = finding("walk", Some(store), &text) else {
                    return Err(error.context(format!("walk {store:?} {seed} after {tally:?}")));
                };
                *tally.findings.entry(label).or_default() += 1;
                // Go on from the walk's current definition, seeded afresh.
                let spec = run.model.spec.without_ids();
                let _ = run.lab.core.shutdown().await;
                tally.checks += run.checks;
                run = Run::seed(&spec, Configuration::for_spec(&spec)).await?;
                tally.reseeded += 1;
                steps(&mut run, 5).await?;
            }
        }
    }
    tally.checks += run.checks;
    run.lab.core.shutdown().await.result?;
    eprintln!(
        "walk {store:?} seed {seed}: {} migrations in {:?}: {tally:#?}",
        MIGRATIONS,
        started.elapsed()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_random_walk_of_migrations_on_memory() -> anyhow::Result<()> {
    walk(Store::Memory, 0x5EED_0001).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_random_walk_of_migrations_on_a_durable_store() -> anyhow::Result<()> {
    walk(Store::Durable, 0x5EED_0002).await
}
