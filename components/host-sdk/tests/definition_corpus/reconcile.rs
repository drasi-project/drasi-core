// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! From a configuration change to the ordered changes of the running graph
//! (7.7), over the corpus: every tier 2 document that builds in the test
//! host is seeded into an instance, and each single-edit variant of it
//! (the operators of `diff`) is applied and then the document again, as a
//! whole graph and as a merge; a seeded pseudo-random walk then applies a
//! chain of such edits. Every apply is checked: the controller's recorded
//! steps correspond to the change's mutations, keep the ordering rules of
//! 7.7 apart from the reported deviations, and leave the instance
//! converged on the new configuration (`harness::apply`).
//!
//! The instances are not started: their sources reach outside systems. A
//! removal of durable data takes a `keepData` directive naming what it
//! removes. Documents with an application component other than a source,
//! a bootstrap provider or a reaction have no program here and are left
//! out, as are the documents whose telemetry this process cannot register.

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::configuration_change::{DataTarget, Directive};
use drasi_lib::definition::{GraphDefinition, ProviderSection, RoleSection, APPLICATION_KIND};
use drasi_lib::management::{ApplyMode, ApplyOptions};
use drasi_lib::test_support::reconciliation::checks::{Rule, ENGINE_DEVIATIONS};
use drasi_lib::test_support::reconciliation::{harness, record, Recording};
use drasi_lib::DrasiLib;
use serde_json::Value;

use crate::corpus::Document;
use crate::diff::variants;
use crate::laws::{tier_two, UNRUNNABLE_TELEMETRY};
use crate::run::Run;

/// How many shards the documents are split into, one test each.
const SHARDS: usize = 8;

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
        "the graph refuses an edit configuration management accepted (validation at reconcile)",
        &["validation failed"],
    ),
    (
        "the controller updates in place a component the change gives no plan (not built when planned)",
        &["unexpected UpdateComponent"],
    ),
    (
        "an in-place plan cannot be reverted on a stopped instance",
        &["InPlace requires an activated component"],
    ),
    (
        "an accepted update of a component that is not built never completes on a stopped instance",
        &["error: None, applied: true", "pending updates [AcceptedComponentUpdate"],
    ),
    (
        "a later request is refused while that update is incomplete",
        &["has an incomplete accepted update"],
    ),
    (
        "a state rebuild of a blocked component fails its activation",
        &["activation failed", "Blocked"],
    ),
    (
        "recovery verification fails when a reconciliation touches a domain whose members are not built",
        &["recovery requirement for"],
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
    kept: usize,
    retired: usize,
    variants: BTreeMap<&'static str, usize>,
    deviations: BTreeMap<Rule, usize>,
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
    for (name, store) in &definition.storage {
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
                .storage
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
    let unsupplied: Vec<&String> = [RoleSection::Transformers, RoleSection::Services]
        .into_iter()
        .flat_map(|section| definition.section(section))
        .filter(|(_, entry)| entry.kind == APPLICATION_KIND)
        .map(|(name, _)| name)
        .collect();
    (!unsupplied.is_empty())
        .then(|| format!("no program for application components {unsupplied:?}"))
}

/// The `keepData` directive for what applying `definition` to `core`
/// removes: components no entry names, and declared stores.
fn keep(core: &DrasiLib, definition: &GraphDefinition) -> anyhow::Result<Directive> {
    let current = core.desired_configuration()?.desired;
    let named: BTreeSet<&str> = definition
        .components()
        .map(|(_, name, _)| name.as_str())
        .collect();
    let ids: BTreeSet<String> = definition
        .components()
        .filter_map(|(_, _, entry)| entry.id.as_ref().map(ToString::to_string))
        .collect();
    let mut targets: Vec<DataTarget> = current
        .topology
        .components
        .iter()
        .filter(|node| {
            !named.contains(node.name.as_str()) && !ids.contains(node.descriptor.id().as_str())
        })
        .map(|node| DataTarget::Component(node.name.to_string()))
        .collect();
    targets.extend(
        current
            .providers
            .iter()
            .filter(|provider| {
                provider.section == ProviderSection::Storage
                    && !definition.storage.contains_key(&provider.name)
            })
            .map(|provider| DataTarget::Store(provider.name.clone())),
    );
    Ok(Directive::KeepData(targets))
}

/// How one apply ended.
enum Applied {
    /// Applied and checked.
    Yes,
    /// Refused by the instance, for the reason given; nothing changed.
    Refused(String),
}

/// Applies `definition` to `core`, checked. A request refused because it
/// removes durable data is made again with `keepData`, and one refused
/// because it changes a protected recovery domain of the stopped instance
/// again with `retire` too (7.2, 7.5).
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
            let text = format!("{error:#}");
            if text.contains("keepData") && directives.is_empty() {
                directives.push(keep(core, definition)?);
                continue;
            }
            return Ok(Applied::Refused(text));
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
                    if directives.is_empty() {
                        directives.push(keep(core, definition)?);
                    }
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
    } else if !directives.is_empty() {
        tally.kept += 1;
    }
    let broken: Vec<_> = checked
        .violations
        .iter()
        .filter(|violation| !ENGINE_DEVIATIONS.contains(&violation.rule))
        .collect();
    anyhow::ensure!(
        broken.is_empty(),
        "ordering rules broken: {broken:#?}\nsteps: {:#?}",
        checked.steps
    );
    for violation in &checked.violations {
        *tally.deviations.entry(violation.rule).or_default() += 1;
    }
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
                if directives.is_empty()
                    && (text.contains("keepData") || text.contains("retirement"))
                {
                    directives.push(keep(core, &annotated)?);
                } else if !directives.contains(&Directive::Retire) && text.contains("retirement") {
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
        .enumerate()
        .filter(|(index, _)| index % SHARDS == shard)
        .map(|(_, document)| document)
        .collect();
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
    eprintln!("shard {shard}: {tally:#?}");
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
