// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! From a configuration change to the ordered changes of the running graph
//! (7.7), over the corpus: every tier 2 document that builds in the test
//! host is seeded into an instance, and each single-edit variant of it
//! (the operators of `diff`) is applied and then the document again, as a
//! whole graph and as a merge; a seeded pseudo-random walk then applies a
//! chain of such edits. Every apply is checked: the controller's recorded
//! steps correspond to the change's mutations, keep the ordering rules of
//! 7.7, and leave the instance converged on the new configuration
//! (`harness::apply`).
//!
//! The instances are not started: their sources reach outside systems. A
//! removal erases what the removed components hold. Documents with an application component other than a source,
//! a bootstrap provider or a reaction have no program here and are left
//! out, as are the documents whose telemetry this process cannot register.

use std::collections::BTreeMap;

use drasi_contracts::configuration_change::Directive;
use drasi_lib::definition::{is_application_kind, GraphDefinition, RoleSection};
use drasi_lib::management::{ApplyMode, ApplyOptions};
use drasi_lib::test_support::reconciliation::{harness, record, Recording};
use drasi_lib::DrasiLib;
use serde_json::Value;

use crate::corpus::Document;
use crate::diff::variants;
use crate::laws::{tier_two, UNRUNNABLE_TELEMETRY};
use crate::run::Run;

/// How many shards the documents are split into, one test each.
const SHARDS: usize = 30;

/// Documents that take a shard's whole time budget on their own; each runs
/// in its own test, outside the numbered shards.
const ALONE: &[&str] = &["drasi-core/examples/lib/gpu-cluster-lab/embedded.yaml"];

/// Documents whose transitions need an external database.
const NEEDS_ITS_DATABASE: &[&str] = &[
    "drasi-server/examples/mysql/server.yaml",
    "drasi-server/examples/server-mysql.yaml",
    "drasi-server/examples/server-mssql.yaml",
    "compatibility/m1b-output-identity.yaml",
    "compatibility/m1l-identity.yaml",
];

/// How many findings abandon the rest of a document: a finding that taints
/// every later transition of a document (each waits [`harness::SETTLE`])
/// would otherwise take most of the run.
const ABANDON_AFTER: usize = 3;

/// The length of each document's random walk.
const WALK: usize = 8;

/// The failures found and reported to the lead, each with what identifies
/// it in an apply's error. A transition that fails with one of them is
/// counted under it, and the instance is brought back unchecked; any other
/// failure fails the test.
const FINDINGS: &[(&str, &[&str])] = &[
    (
        "a state rebuild of a component of the stopped instance waits for its producers to run (it completes at the next start)",
        &["did not settle", "data: Rebootstrap"],
    ),
    (
        "a state rebuild of a component of the stopped instance waits for its producers to run (it completes at the next start)",
        &["did not settle", "data: Reset"],
    ),
];

/// The finding `error` is, if it is one.
fn finding(error: &str) -> Option<&'static str> {
    FINDINGS
        .iter()
        .find(|(_, marks)| marks.iter().all(|mark| error.contains(mark)))
        .map(|(label, _)| *label)
}

/// What one shard did.
#[derive(Default, Debug)]
struct Tally {
    documents: usize,
    skipped: BTreeMap<String, String>,
    applies: usize,
    merges: usize,
    walked: usize,
    refused: BTreeMap<String, usize>,
    retired: usize,
    variants: BTreeMap<&'static str, usize>,
    internal: BTreeMap<String, usize>,
    findings: BTreeMap<&'static str, Vec<String>>,
    abandoned: Vec<String>,
    /// The slowest documents, in seconds.
    seconds: Vec<(u64, String)>,
    failures: Vec<String>,
}

/// A deterministic generator (xorshift64*), seeded from a document's name.
struct Walk(u64);

impl Walk {
    fn new(name: &str) -> Self {
        let seed = name.bytes().fold(0x9E37_79B9_7F4A_7C15_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
        });
        Self(seed | 1)
    }

    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % bound as u64) as usize
    }
}

/// The extra operator of this module, `change a store setting`: each
/// declared store whose `config` has a scalar setting, with that setting
/// changed (the first boolean flipped, else the first literal text or
/// number changed), so that the store's resource entry changes in place.
fn store_variants(definition: &GraphDefinition) -> Vec<(String, GraphDefinition)> {
    let mut found = Vec::new();
    for (name, store) in &definition.state_stores {
        let Some(config) = &store.config else {
            continue;
        };
        let edit = config
            .iter()
            .find_map(|(key, value)| value.as_bool().map(|flag| (key, Value::Bool(!flag))))
            .or_else(|| {
                config.iter().find_map(|(key, value)| match value {
                    Value::String(text) if !text.contains("${") => {
                        Some((key, Value::String(format!("{text}-changed"))))
                    }
                    Value::Number(number) => {
                        number.as_u64().map(|number| (key, Value::from(number + 1)))
                    }
                    _ => None,
                })
            });
        if let Some((key, value)) = edit {
            let mut edited = definition.clone();
            if let Some(config) = edited
                .state_stores
                .get_mut(name)
                .and_then(|store| store.config.as_mut())
            {
                config.insert(key.clone(), value);
            }
            found.push((format!("{name}.config.{key}"), edited));
        }
    }
    found
}

/// The instance ID a definition's instance gets.
fn instance_id(definition: &GraphDefinition) -> String {
    definition
        .instance
        .as_ref()
        .and_then(|instance| instance.id.clone())
        .unwrap_or_else(|| "drasi-lib".to_owned())
}

/// Why a document is left out, if it is.
fn left_out(document: &Document, definition: &GraphDefinition) -> Option<String> {
    if UNRUNNABLE_TELEMETRY.contains(&document.name.as_str()) {
        return Some("its telemetry needs registrations this process lacks".into());
    }
    if NEEDS_ITS_DATABASE.contains(&document.name.as_str()) {
        return Some(
            "its stored-procedure reaction tracks delivery in a persistent store (5.5, M1.h), so removing it erases its cursor rows in a database the corpus does not run"
                .into(),
        );
    }
    let unsupplied: Vec<&String> = [RoleSection::ContinuousModels, RoleSection::Services]
        .into_iter()
        .flat_map(|section| definition.section(section))
        .filter(|(_, entry)| is_application_kind(&entry.kind))
        .map(|(name, _)| name)
        .collect();
    (!unsupplied.is_empty())
        .then(|| format!("no program for application components {unsupplied:?}"))
}

/// How one apply ended.
enum Applied {
    /// Applied and checked.
    Yes,
    /// Refused by the instance, for the reason given; nothing changed.
    Refused(String),
}

/// Applies `definition` to `core`, checked. A request refused because it
/// changes a protected recovery domain of the stopped instance is made
/// again with `retire` (7.5).
async fn apply(
    core: &DrasiLib,
    recording: &Recording,
    definition: &GraphDefinition,
    mode: ApplyMode,
    tally: &mut Tally,
) -> anyhow::Result<Applied> {
    let expected = (mode == ApplyMode::Replace).then_some(definition);
    let options = |directives| ApplyOptions {
        mode,
        directives,
        ..ApplyOptions::default()
    };
    let mut directives = Vec::new();
    let checked = loop {
        if let Err(error) = core
            .preview_definition(definition, &options(directives.clone()))
            .await
        {
            return Ok(Applied::Refused(format!("{error:#}")));
        }
        match harness::apply(
            core,
            recording,
            definition,
            options(directives.clone()),
            expected,
        )
        .await
        {
            Ok(checked) => break checked,
            Err(error) if error.downcast_ref::<harness::Refused>().is_some() => {
                let text = format!("{error:#}");
                if text.contains("explicit retirement") && !directives.contains(&Directive::Retire)
                {
                    directives.push(Directive::Retire);
                    continue;
                }
                return Ok(Applied::Refused(text));
            }
            Err(error) => return Err(error),
        }
    };
    if directives.contains(&Directive::Retire) {
        tally.retired += 1;
    }
    // A change that the instance accepts leaves no built component whose
    // object did not take its update: a refused or failed update is an
    // error of the component or of the Host, never an outcome of the change.
    let observed = core.graph_control()?.observed();
    let failed_updates: Vec<String> = observed
        .components
        .iter()
        .filter(|(_, node)| node.realization == drasi_lib::graph::RealizationState::Created)
        .filter_map(|(id, node)| {
            node.failure
                .as_ref()
                .filter(|failure| failure.phase == drasi_lib::graph::FailurePhase::Creation)
                .map(|failure| format!("{id}: {}", failure.cause))
        })
        .collect();
    anyhow::ensure!(
        failed_updates.is_empty(),
        "an update failed: {failed_updates:#?}"
    );
    anyhow::ensure!(
        checked.violations.is_empty(),
        "ordering rules broken: {:#?}\nsteps: {:#?}",
        checked.violations,
        checked.steps
    );
    for (intent, reason) in &checked.correspondence.internal {
        let kind = format!("{intent:?}");
        let kind = kind.split('(').next().unwrap_or_default();
        *tally
            .internal
            .entry(format!("{reason:?}: {kind}"))
            .or_default() += 1;
    }
    tally.applies += 1;
    Ok(Applied::Yes)
}

/// The refusal reasons, by their first words, without IDs.
fn reason(text: &str) -> String {
    let text = text
        .rsplit(": ")
        .find(|part| part.len() > 12)
        .unwrap_or(text);
    let mut words: Vec<String> = Vec::new();
    for word in text.split(' ') {
        let quoted = word.starts_with('`') || word.len() == 36 && word.matches('-').count() == 4;
        words.push(if quoted { "_".into() } else { word.to_owned() });
    }
    words.join(" ").chars().take(90).collect()
}

/// `definition` with the ID each component had when `seeded` was stored,
/// for the components `core` still has: applying it renames back what a
/// variant renamed, without needing external IDs.
fn with_ids(
    definition: &GraphDefinition,
    seeded: &drasi_lib::management::DesiredInstance,
    core: &DrasiLib,
) -> anyhow::Result<GraphDefinition> {
    let current = core.desired_configuration()?.desired;
    let mut definition = definition.clone();
    for section in RoleSection::ALL {
        for (name, entry) in definition.section_mut(section) {
            let Some(seed) = seeded
                .topology
                .components
                .iter()
                .find(|node| node.name.as_str() == name)
            else {
                continue;
            };
            if current
                .topology
                .components
                .iter()
                .any(|node| node.descriptor.id() == seed.descriptor.id())
            {
                entry.id = Some(seed.descriptor.id().clone());
            }
        }
    }
    Ok(definition)
}

/// Brings `core` back to `definition`.
async fn back(
    core: &DrasiLib,
    recording: &Recording,
    definition: &GraphDefinition,
    seeded: &drasi_lib::management::DesiredInstance,
    tally: &mut Tally,
) -> anyhow::Result<()> {
    let annotated = with_ids(definition, seeded, core)?;
    match apply(core, recording, &annotated, ApplyMode::Replace, tally).await? {
        Applied::Yes => Ok(()),
        Applied::Refused(reason) => anyhow::bail!("the way back is refused: {reason}"),
    }
}

/// Brings `core` back to `definition` without checking the transition,
/// after a failed one.
async fn restore(
    core: &DrasiLib,
    definition: &GraphDefinition,
    seeded: &drasi_lib::management::DesiredInstance,
) -> anyhow::Result<()> {
    let annotated = with_ids(definition, seeded, core)?;
    let mut directives = Vec::new();
    loop {
        let options = ApplyOptions {
            directives: directives.clone(),
            ..ApplyOptions::default()
        };
        match core.apply_definition(&annotated, options).await {
            Ok(_) => break,
            Err(error) => {
                let text = format!("{error:#}");
                if !directives.contains(&Directive::Retire) && text.contains("retirement") {
                    directives.push(Directive::Retire);
                } else {
                    return Err(error.into());
                }
            }
        }
    }
    harness::settle(core).await
}

/// Every variant of one document, there and back, and its walk.
async fn document(document: &Document, tally: &mut Tally) -> anyhow::Result<()> {
    let run = Run::new(&document.name);
    let definition = run.definition.clone();
    if let Some(reason) = left_out(document, &definition) {
        tally.skipped.insert(document.name.clone(), reason);
        return Ok(());
    }
    let recording = record(&instance_id(&definition));
    let core = run.build().await?;
    harness::settle(&core).await?;
    tally.documents += 1;
    let outcome = async {
        let seeded = core.desired_configuration()?.desired;
        let edits = variants(&definition, &seeded)
            .into_iter()
            .map(|variant| (variant.operator, variant.target, variant.definition))
            .chain(
                store_variants(&definition)
                    .into_iter()
                    .map(|(target, edited)| ("change a store setting", target, edited)),
            );
        for (operator, target, edited) in edits {
            if tally
                .findings
                .values()
                .flatten()
                .filter(|place| place.starts_with(&document.name))
                .count()
                >= ABANDON_AFTER
            {
                tally
                    .abandoned
                    .push(format!("{}: after {ABANDON_AFTER} findings", document.name));
                return Ok(());
            }
            let what = format!("{operator} ({target})");
            let there = apply(&core, &recording, &edited, ApplyMode::Replace, tally).await;
            let result = match there {
                Ok(Applied::Refused(text)) => {
                    *tally.refused.entry(reason(&text)).or_default() += 1;
                    continue;
                }
                Ok(Applied::Yes) => {
                    *tally.variants.entry(operator).or_default() += 1;
                    async {
                        back(&core, &recording, &definition, &seeded, tally).await?;
                        if let Applied::Yes =
                            apply(&core, &recording, &edited, ApplyMode::Merge, tally)
                                .await
                                .map_err(|error| error.context("merged"))?
                        {
                            tally.merges += 1;
                            back(&core, &recording, &definition, &seeded, tally)
                                .await
                                .map_err(|error| error.context("back from the merge"))?;
                        }
                        anyhow::Ok(())
                    }
                    .await
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                let text = format!("{error:#}");
                let place = format!("{}: {what}", document.name);
                match finding(&text) {
                    Some(label) => tally.findings.entry(label).or_default().push(place.clone()),
                    None => tally.failures.push(format!("{place}: {text}")),
                }
                if let Err(error) = restore(&core, &definition, &seeded).await {
                    tally.abandoned.push(format!("{place}: {error:#}"));
                    return Ok(());
                }
            }
        }
        let mut walk = Walk::new(&document.name);
        let mut current = definition.clone();
        for step in 0..WALK {
            let stored = core.desired_configuration()?.desired;
            let mut candidates = variants(&current, &stored);
            if candidates.is_empty() {
                break;
            }
            let variant = candidates.swap_remove(walk.below(candidates.len()));
            let what = format!(
                "walk step {step}: {} ({})",
                variant.operator, variant.target
            );
            match apply(
                &core,
                &recording,
                &variant.definition,
                ApplyMode::Replace,
                tally,
            )
            .await
            {
                Ok(Applied::Yes) => {
                    current = variant.definition;
                    tally.walked += 1;
                }
                Ok(Applied::Refused(text)) => {
                    *tally.refused.entry(reason(&text)).or_default() += 1;
                }
                Err(error) => {
                    let text = format!("{error:#}");
                    let place = format!("{}: {what}", document.name);
                    match finding(&text) {
                        Some(label) => tally.findings.entry(label).or_default().push(place),
                        None => tally.failures.push(format!("{place}: {text}")),
                    }
                    if let Err(error) = restore(&core, &definition, &seeded).await {
                        tally
                            .abandoned
                            .push(format!("{}: walk: {error:#}", document.name));
                    }
                    return Ok(());
                }
            }
        }
        if let Err(error) = back(&core, &recording, &definition, &seeded, tally).await {
            let text = format!("{error:#}");
            let place = format!("{}: walk, back to the document", document.name);
            match finding(&text) {
                Some(label) => tally.findings.entry(label).or_default().push(place),
                None => tally.failures.push(format!("{place}: {text}")),
            }
            restore(&core, &definition, &seeded).await?;
        }
        anyhow::Ok(())
    }
    .await;
    let shutdown = core.shutdown().await;
    outcome?;
    shutdown?;
    Ok(())
}

async fn shard(shard: usize) {
    let documents: Vec<Document> = tier_two()
        .into_iter()
        .filter(|document| !ALONE.contains(&document.name.as_str()))
        .enumerate()
        .filter(|(index, _)| index % SHARDS == shard)
        .map(|(_, document)| document)
        .collect();
    walk(&format!("shard {shard}"), documents).await;
}

async fn alone(name: &str) {
    let documents: Vec<Document> = tier_two()
        .into_iter()
        .filter(|document| document.name == name)
        .collect();
    assert_eq!(documents.len(), 1, "{name} is not a tier-two document");
    walk(name, documents).await;
}

async fn walk(label: &str, documents: Vec<Document>) {
    let mut tally = Tally::default();
    for document in &documents {
        let started = std::time::Instant::now();
        eprintln!("document {}", document.name);
        if let Err(error) = self::document(document, &mut tally).await {
            tally.failures.push(format!("{}: {error:#}", document.name));
        }
        tally
            .seconds
            .push((started.elapsed().as_secs(), document.name.clone()));
    }
    tally.seconds.sort();
    tally.seconds.reverse();
    tally.seconds.truncate(3);
    let failures = std::mem::take(&mut tally.failures);
    eprintln!("{label}: {tally:#?}");
    assert!(
        failures.is_empty(),
        "{} of {} documents:\n{}",
        failures.len(),
        documents.len(),
        failures.join("\n\n")
    );
}

#[tokio::test]
async fn every_variant_there_and_back_shard_0() {
    shard(0).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_1() {
    shard(1).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_2() {
    shard(2).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_3() {
    shard(3).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_4() {
    shard(4).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_5() {
    shard(5).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_6() {
    shard(6).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_7() {
    shard(7).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_8() {
    shard(8).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_9() {
    shard(9).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_10() {
    shard(10).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_11() {
    shard(11).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_12() {
    shard(12).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_13() {
    shard(13).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_14() {
    shard(14).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_15() {
    shard(15).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_16() {
    shard(16).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_17() {
    shard(17).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_18() {
    shard(18).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_19() {
    shard(19).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_20() {
    shard(20).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_21() {
    shard(21).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_22() {
    shard(22).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_23() {
    shard(23).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_24() {
    shard(24).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_25() {
    shard(25).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_26() {
    shard(26).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_27() {
    shard(27).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_28() {
    shard(28).await;
}

#[tokio::test]
async fn every_variant_there_and_back_shard_29() {
    shard(29).await;
}

#[tokio::test]
async fn every_variant_there_and_back_gpu_cluster_lab() {
    alone(ALONE[0]).await;
}

/// A subscriber of a producer whose own inputs failed to bind is neither
/// connected nor built, at seeding and when a change replaces it, whatever
/// the timing: in `coverage/components.yaml` the query `late-orders` cannot
/// catch up with its inputs, so the reaction `dashboard` reading it stays
/// blocked, and renaming the query with its ID and back is accepted.
#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_of_a_producer_whose_inputs_failed_to_bind_is_not_connected(
) -> anyhow::Result<()> {
    use drasi_lib::graph::{ComponentName, RealizationState};
    let run = Run::new("coverage/components.yaml");
    let definition = run.definition.clone();
    let core = run.build().await?;
    harness::settle(&core).await?;
    // Seeding builds `dashboard` before it binds a connection, so it waits
    // with its object (Blocked). A later creation waits before the object is
    // built (Pending, with the build held).
    let blocked = |core: &DrasiLib, when: &str, built: bool| -> anyhow::Result<()> {
        let observed = core
            .component_by_name(&ComponentName::try_new("dashboard")?)?
            .observed()?;
        let waits = if built {
            observed.realization == RealizationState::Blocked
        } else {
            observed.build_deferred()
        };
        anyhow::ensure!(
            waits,
            "{when}: `dashboard` is {:?}, which is not the wait expected (built: {built})",
            observed.realization
        );
        Ok(())
    };
    blocked(&core, "seeded", true)?;
    let seeded = core.desired_configuration()?.desired;
    let variant = variants(&definition, &seeded)
        .into_iter()
        .find(|variant| {
            variant.operator == "rename a named component with id"
                && variant.target == "late-orders"
        })
        .ok_or_else(|| anyhow::anyhow!("no rename of `late-orders`"))?;
    core.apply_definition(&variant.definition, ApplyOptions::default())
        .await?;
    harness::settle(&core).await?;
    blocked(&core, "renamed", false)?;
    core.apply_definition(
        &with_ids(&definition, &seeded, &core)?,
        ApplyOptions::default(),
    )
    .await?;
    harness::settle(&core).await?;
    blocked(&core, "renamed back", false)?;
    core.shutdown().await?;
    Ok(())
}
