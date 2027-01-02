// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The rules of the accepted design models on graphs of more than three
//! components, through DrasiLib's public API only, with the scripted
//! components of `drasi-scripted-components` in place of plugins.
//!
//! The models are checked on graphs of about three components; these tests
//! run the same rules on chains, fan-outs, fan-ins, a diamond, two islands
//! and a mixed graph of twelve components. Each test names the rule it
//! asserts: `component_state.qnt` (cs), `graph_topology.qnt` (gt),
//! `changing_graph.qnt` (cg) and `dependency_wait.qnt` (dw).
//!
//! The graphs:
//! - CHAIN: the source `orders`, the continuous models `clean`, `priced`,
//!   `taxed`, `ranked` and `summary` in a row, and the reaction `email`.
//! - FAN-OUT: the source `orders`, four continuous models `eu`, `us`, `asia`
//!   and `africa` that each read it, and a reaction on each (`eu-mail` and
//!   so on).
//! - FAN-IN: the sources `web`, `shop` and `phone` read by the continuous
//!   model `all-orders`, which the reactions `report` and `audit` read.
//! - TWO CHAINS IN: the chains `web` → `web-clean` → `web-priced` and `shop`
//!   → `shop-clean` → `shop-priced`, joined by `joined`, read by `report`.
//! - DIAMOND: the source `orders`, the continuous models `left` and `right`
//!   that read it, `joined` that reads both, and the reaction `report`.
//! - TWO ISLANDS: `a-source` → `a-clean` → `a-priced` → `a-mail`, and the
//!   same chain for `b`, with no connection between them.
//! - MIXED: the sources `orders` and `stock`; the shared middle `enrich`,
//!   which reads both; `big`, `low-stock`, `totals` and `archive`; the
//!   reactions `email`, `audit`, `alert`, `report` and `dashboard`.

use crate::support::query::Plugins;
use std::time::Duration;

use drasi_contracts::contract::{Data, Error, Loss};
use drasi_lib::definition::{ExportOptions, GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::LifecycleState;
use drasi_lib::management::Request;
use drasi_lib::status::{Cause, Fix, Problem};
use drasi_lib::DrasiLib;

use drasi_scripted_components::{Hook, Scripts, With};

use super::new_data_path::builder;
use crate::support::{wait_status, MODEL, REACTION, SOURCE};

pub(super) const WAIT: Duration = Duration::from_secs(30);

const EMPTY: &str = "version: 1\n";

// ---------------------------------------------------------------------
// Building the graphs.
// ---------------------------------------------------------------------

/// A definition written entry by entry: `(name, inputs, extra settings)`
/// in each role section.
#[derive(Default, Clone)]
pub(super) struct Graph {
    sources: Vec<(String, String)>,
    pub(super) models: Vec<(String, Vec<String>, String)>,
    pub(super) reactions: Vec<(String, Vec<String>, String)>,
}

impl Graph {
    fn source(mut self, name: &str) -> Self {
        self.sources.push((name.into(), String::new()));
        self
    }

    fn model(mut self, name: &str, inputs: &[&str]) -> Self {
        self.models.push((
            name.into(),
            inputs.iter().map(|input| (*input).to_owned()).collect(),
            String::new(),
        ));
        self
    }

    fn reaction(mut self, name: &str, inputs: &[&str]) -> Self {
        self.reactions.push((
            name.into(),
            inputs.iter().map(|input| (*input).to_owned()).collect(),
            String::new(),
        ));
        self
    }

    /// The graph without the entry `name`; readers keep their inputs.
    pub(super) fn without(mut self, name: &str) -> Self {
        self.sources.retain(|(each, _)| each != name);
        self.models.retain(|(each, _, _)| each != name);
        self.reactions.retain(|(each, _, _)| each != name);
        self
    }

    /// The graph with `setting: value` on the entry `name`.
    fn with_setting(mut self, name: &str, value: u32) -> Self {
        let extra = format!("setting: {value}");
        for (each, settings) in &mut self.sources {
            if each == name {
                *settings = extra.clone();
            }
        }
        for (each, _, settings) in self.models.iter_mut().chain(self.reactions.iter_mut()) {
            if each == name {
                *settings = extra.clone();
            }
        }
        self
    }

    pub(super) fn names(&self) -> Vec<String> {
        self.sources
            .iter()
            .map(|(name, _)| name.clone())
            .chain(self.models.iter().map(|(name, _, _)| name.clone()))
            .chain(self.reactions.iter().map(|(name, _, _)| name.clone()))
            .collect()
    }

    fn yaml(&self) -> String {
        let mut yaml = String::from("version: 1\n");
        if !self.sources.is_empty() {
            yaml.push_str("sources:\n");
            for (name, setting) in &self.sources {
                yaml.push_str(&format!(
                    "  {name}: {{kind: {SOURCE}, config: {{{setting}}}}}\n"
                ));
            }
        }
        if !self.models.is_empty() {
            yaml.push_str("continuousModels:\n");
            for (name, inputs, setting) in &self.models {
                let reads = reads(inputs, setting);
                yaml.push_str(&format!(
                    "  {name}: {{kind: {MODEL}, bootstrap: none, {reads}}}\n"
                ));
            }
        }
        if !self.reactions.is_empty() {
            yaml.push_str("reactions:\n");
            for (name, inputs, setting) in &self.reactions {
                let reads = reads(inputs, setting);
                yaml.push_str(&format!("  {name}: {{kind: {REACTION}, {reads}}}\n"));
            }
        }
        yaml
    }

    fn definition(&self) -> GraphDefinition {
        GraphDefinition::from_yaml(&self.yaml()).expect("a definition")
    }
}

/// The inputs and the config of an entry. An IN port has one sender (C1), so a
/// component with several inputs has a port for each, with the name of its sender.
fn reads(inputs: &[String], setting: &str) -> String {
    if let [input] = inputs {
        return format!("inputs: [{input}], config: {{{setting}}}");
    }
    let each: Vec<String> = inputs
        .iter()
        .map(|input| format!("{{from: {input}, toPort: {input}}}"))
        .collect();
    let comma = if setting.is_empty() { "" } else { ", " };
    format!(
        "inputs: [{}], config: {{inputs: [{}]{comma}{setting}}}",
        each.join(", "),
        inputs.join(", ")
    )
}

pub(super) const CHAIN_UPSTREAM: [&str; 3] = ["orders", "clean", "priced"];
pub(super) const CHAIN_DOWNSTREAM: [&str; 3] = ["ranked", "summary", "email"];

/// CHAIN: a source, five continuous models in a row, a reaction.
pub(super) fn chain() -> Graph {
    Graph::default()
        .source("orders")
        .model("clean", &["orders"])
        .model("priced", &["clean"])
        .model("taxed", &["priced"])
        .model("ranked", &["taxed"])
        .model("summary", &["ranked"])
        .reaction("email", &["summary"])
}

/// FAN-OUT: one source, four continuous models that each read it, a
/// reaction on each.
pub(super) fn fan_out() -> Graph {
    let mut graph = Graph::default().source("orders");
    for region in ["eu", "us", "asia", "africa"] {
        graph = graph
            .model(region, &["orders"])
            .reaction(&format!("{region}-mail"), &[region]);
    }
    graph
}

/// FAN-IN: three sources into one continuous model, two reactions on it.
pub(super) fn fan_in() -> Graph {
    Graph::default()
        .source("web")
        .source("shop")
        .source("phone")
        .model("all-orders", &["web", "shop", "phone"])
        .reaction("report", &["all-orders"])
        .reaction("audit", &["all-orders"])
}

/// TWO CHAINS IN: a continuous model with two inputs fed by two chains.
pub(super) fn two_chains_in() -> Graph {
    Graph::default()
        .source("web")
        .source("shop")
        .model("web-clean", &["web"])
        .model("web-priced", &["web-clean"])
        .model("shop-clean", &["shop"])
        .model("shop-priced", &["shop-clean"])
        .model("joined", &["web-priced", "shop-priced"])
        .reaction("report", &["joined"])
}

/// DIAMOND: a source, two continuous models that read it, one that reads
/// both, a reaction.
pub(super) fn diamond() -> Graph {
    Graph::default()
        .source("orders")
        .model("left", &["orders"])
        .model("right", &["orders"])
        .model("joined", &["left", "right"])
        .reaction("report", &["joined"])
        .reaction("audit", &["left"])
}

/// TWO ISLANDS: two chains with no connection between them.
pub(super) fn two_islands() -> Graph {
    let mut graph = Graph::default();
    for island in ["a", "b"] {
        graph = graph
            .source(&format!("{island}-source"))
            .model(&format!("{island}-clean"), &[&format!("{island}-source")])
            .model(&format!("{island}-priced"), &[&format!("{island}-clean")])
            .reaction(&format!("{island}-mail"), &[&format!("{island}-priced")]);
    }
    graph
}

/// MIXED: twelve components, two sources, a shared middle, five reactions.
fn mixed() -> Graph {
    Graph::default()
        .source("orders")
        .source("stock")
        .model("enrich", &["orders", "stock"])
        .model("big", &["enrich"])
        .model("low-stock", &["enrich"])
        .model("totals", &["big"])
        .model("archive", &["orders"])
        .reaction("email", &["big"])
        .reaction("audit", &["enrich"])
        .reaction("alert", &["low-stock"])
        .reaction("report", &["totals"])
        .reaction("dashboard", &["totals", "archive"])
}

// ---------------------------------------------------------------------
// Helpers.
// ---------------------------------------------------------------------

/// An instance seeded with `graph`, started, and settled on its revision.
/// A start that leaves a component failed is a partial start, which the
/// tests of a failure expect, so the start's answer is not checked here.
pub(super) async fn started(scripts: &Scripts, graph: &Graph) -> anyhow::Result<DrasiLib> {
    let lib = builder(scripts, &graph.yaml()).build().await?;
    let _ = lib.start().await;
    settle(&lib).await?;
    Ok(lib)
}

/// Waits until the graph has settled on the current revision, and returns
/// what needs fixing then.
pub(super) async fn settle(lib: &DrasiLib) -> anyhow::Result<Vec<Cause>> {
    let revision = lib.configuration()?.revision;
    Ok(tokio::time::timeout(WAIT, lib.settled(revision))
        .await??
        .needs_fixing)
}

pub(super) async fn state(lib: &DrasiLib, name: &str) -> anyhow::Result<LifecycleState> {
    Ok(lib.component(name).await?.state)
}

/// Asserts that each of `names` is in `expected`.
pub(super) async fn assert_states(
    lib: &DrasiLib,
    names: impl IntoIterator<Item = impl AsRef<str>>,
    expected: LifecycleState,
) -> anyhow::Result<()> {
    let mut wrong = Vec::new();
    for name in names {
        let name = name.as_ref();
        let actual = state(lib, name).await?;
        if actual != expected {
            wrong.push(format!("{name}: {actual:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "expected {expected:?}, but {}",
        wrong.join(", ")
    );
    Ok(())
}

fn sorted(names: &[String]) -> Vec<String> {
    let mut names = names.to_vec();
    names.sort();
    names
}

fn strings(names: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    names.sort();
    names
}

/// Asserts that `causes` has exactly one entry, at `component`, that its
/// problem matches, and that it holds back exactly `held` (in any order).
pub(super) fn assert_one_cause(
    causes: &[Cause],
    component: &str,
    problem: impl Fn(&Problem) -> bool,
    held: &[&str],
) {
    assert_eq!(causes.len(), 1, "one entry: {causes:#?}");
    let cause = &causes[0];
    assert_eq!(cause.component, component, "{causes:#?}");
    assert!(problem(&cause.problem), "{causes:#?}");
    assert_eq!(sorted(&cause.holds_back), strings(held), "{causes:#?}");
}

/// The hooks called on `name` after `mark`, with their objects, leaving out
/// `pause` and `resume`: a change of the graph may pause and resume any
/// started component (cs requestPause, requestResume).
pub(super) fn hooks_since(scripts: &Scripts, mark: usize, name: &str) -> Vec<(Hook, u64)> {
    scripts
        .calls_since(mark)
        .into_iter()
        .filter(|call| call.component == name && call.hook.is_life())
        .filter(|call| !matches!(call.hook, Hook::Pause | Hook::Resume))
        .map(|call| (call.hook, call.object))
        .collect()
}

/// Rule (a) on `graph`: every component is built, initialized and started
/// once on one object and is Running; nothing needs fixing.
async fn starts_whole(graph: Graph) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = builder(&scripts, &graph.yaml()).build().await?;
    lib.start().await?;
    let causes = settle(&lib).await?;
    assert!(causes.is_empty(), "{causes:#?}");
    assert!(lib.needs_fixing().await?.is_empty());
    assert_states(&lib, graph.names(), LifecycleState::Running).await?;
    for name in graph.names() {
        let objects = scripts.script(&name).objects();
        assert_eq!(objects.len(), 1, "{name}");
        // cs, VALID_CALLS: initialize from Pending, start from Stopped; no
        // hook twice.
        assert_eq!(
            scripts.script(&name).hooks(),
            vec![
                (Hook::Build, objects[0]),
                (Hook::Initialize, objects[0]),
                (Hook::Start, objects[0]),
            ],
            "{name}"
        );
    }
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (a) A whole definition starts.
// ---------------------------------------------------------------------

/// cs nothingToFixRunsWhatItCan, hooksOnlyWhereValid: a chain of seven.
#[tokio::test]
async fn a_chain_starts_whole() -> anyhow::Result<()> {
    starts_whole(chain()).await
}

/// cs nothingToFixRunsWhatItCan, hooksOnlyWhereValid: a fan-out of nine.
#[tokio::test]
async fn a_fan_out_starts_whole() -> anyhow::Result<()> {
    starts_whole(fan_out()).await
}

/// cs nothingToFixRunsWhatItCan, hooksOnlyWhereValid: three sources into one
/// continuous model.
#[tokio::test]
async fn a_fan_in_starts_whole() -> anyhow::Result<()> {
    starts_whole(fan_in()).await
}

/// cs nothingToFixRunsWhatItCan, hooksOnlyWhereValid: two chains into one
/// continuous model with two inputs.
#[tokio::test]
async fn a_two_chains_into_one_model_start_whole() -> anyhow::Result<()> {
    starts_whole(two_chains_in()).await
}

/// cs nothingToFixRunsWhatItCan, hooksOnlyWhereValid: a diamond.
#[tokio::test]
async fn a_diamond_starts_whole() -> anyhow::Result<()> {
    starts_whole(diamond()).await
}

/// cs nothingToFixRunsWhatItCan, hooksOnlyWhereValid: two islands.
#[tokio::test]
async fn a_two_islands_start_whole() -> anyhow::Result<()> {
    starts_whole(two_islands()).await
}

/// cs nothingToFixRunsWhatItCan, hooksOnlyWhereValid: the mixed graph of
/// twelve.
#[tokio::test]
async fn a_mixed_graph_starts_whole() -> anyhow::Result<()> {
    starts_whole(mixed()).await
}

/// cs graphStatus, nothingToFixRunsWhatItCan: the chain of seven applied
/// as a definition to a running instance with no configuration. Once the
/// change has settled and nothing needs fixing, every component is Running,
/// each built, initialized and started once.
#[tokio::test]
async fn a_a_chain_applied_to_a_running_instance_runs_when_settled() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = builder(&scripts, EMPTY).build().await?;
    lib.start().await?;
    let outcome = lib.apply(chain().definition()).await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
    assert!(
        settled.needs_fixing.is_empty(),
        "{:#?}",
        settled.needs_fixing
    );
    assert_states(&lib, chain().names(), LifecycleState::Running).await?;
    for name in chain().names() {
        assert_eq!(
            scripts
                .script(&name)
                .hooks()
                .iter()
                .map(|(hook, _)| *hook)
                .collect::<Vec<_>>(),
            vec![Hook::Build, Hook::Initialize, Hook::Start],
            "{name}"
        );
    }
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (b) A part absent in the middle; (c) a merge adds it.
// ---------------------------------------------------------------------

/// gt T2, V1; cs nothingToFixRunsWhatItCan: a merge that adds the absent
/// middle starts everything in that one request: the instance settles,
/// every component runs, the list is empty, and the answer says the merge
/// clears the wait.
#[tokio::test]
async fn c_a_merge_that_adds_the_absent_middle_starts_the_rest_of_the_chain() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let lib = started(&scripts, &chain().without("taxed")).await?;
    let before = lib.needs_fixing().await?;
    let added = lib
        .apply(Request::merge(
            Graph::default().model("taxed", &["priced"]).definition(),
        ))
        .await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(added.revision)).await??;
    assert!(
        settled.needs_fixing.is_empty(),
        "{:#?}",
        settled.needs_fixing
    );
    assert!(added.findings.will_wait.is_empty());
    assert_eq!(added.findings.clears, before);
    assert_states(&lib, chain().names(), LifecycleState::Running).await?;
    for name in chain().names() {
        assert_eq!(scripts.script(&name).objects().len(), 1, "{name}");
    }
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (d) Removal of a middle component.
// ---------------------------------------------------------------------

/// gt T3; cs settle (Blocked → Stopped → Starting on the same object): a
/// merge that adds the removed middle again brings every dependant back
/// to Running on its own object; nothing needs fixing.
#[tokio::test]
async fn d_adding_the_removed_middle_again_brings_every_dependant_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = started(&scripts, &chain()).await?;
    let removed = lib.remove_component("taxed").await?;
    tokio::time::timeout(WAIT, lib.settled(removed.revision)).await??;
    let added = lib
        .apply(Request::merge(
            Graph::default().model("taxed", &["priced"]).definition(),
        ))
        .await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(added.revision)).await??;
    assert!(
        settled.needs_fixing.is_empty(),
        "{:#?}",
        settled.needs_fixing
    );
    assert_states(&lib, chain().names(), LifecycleState::Running).await?;
    for name in CHAIN_UPSTREAM.iter().chain(CHAIN_DOWNSTREAM.iter()) {
        assert_eq!(
            scripts.script(name).objects().len(),
            1,
            "{name} keeps its object"
        );
    }
    assert_eq!(scripts.script("taxed").objects().len(), 2);
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (e) A failure in one branch and in one island.
// ---------------------------------------------------------------------

/// cs requestStartAgain (the same object starts again): a retry of the
/// failed branch, which the script now lets start, brings it and its
/// reaction back; nothing needs fixing.
#[tokio::test]
async fn e_a_retry_brings_the_failed_branch_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    scripts
        .script("us")
        .fail_next(Hook::Start, Error::permanent("scripted"));
    let graph = fan_out();
    let lib = started(&scripts, &graph).await?;
    assert_eq!(state(&lib, "us").await?, LifecycleState::Failed);
    lib.retry_component("us").await?;
    let causes = settle(&lib).await?;
    assert!(causes.is_empty(), "{causes:#?}");
    assert_states(&lib, graph.names(), LifecycleState::Running).await?;
    assert_eq!(scripts.script("us").objects().len(), 1, "the same object");
    assert_eq!(scripts.script("us").count(Hook::Start), 2);
    lib.shutdown().await.result?;
    Ok(())
}

/// cs requestCreateAgain: a retry of the failed creation builds a new
/// object and the whole island runs; nothing needs fixing.
#[tokio::test]
async fn e_a_retry_of_the_failed_creation_brings_the_island_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    scripts
        .script("a-clean")
        .fail_next(Hook::Build, Error::permanent("scripted"));
    let graph = two_islands();
    let lib = started(&scripts, &graph).await?;
    assert_eq!(
        state(&lib, "a-clean").await?,
        LifecycleState::CreationFailed
    );
    lib.retry_component("a-clean").await?;
    let causes = settle(&lib).await?;
    assert!(causes.is_empty(), "{causes:#?}");
    assert_states(&lib, graph.names(), LifecycleState::Running).await?;
    assert_eq!(scripts.script("a-clean").count(Hook::Build), 2);
    lib.shutdown().await.result?;
    Ok(())
}

/// "never depends on a component that takes input from it"; dw W3: the
/// creation of `a-clean` fails with a failure that can pass, at the build,
/// at the retry that the start of the instance makes and at every retry of the
/// graph's own: `a-clean` is CreationFailed and its producer `a-source` runs,
/// although no build of `a-clean` is under way. A retry request then builds
/// it; it connects to its running producer, which is not started again, and
/// the island runs.
/// Between two retries CreationFailed lasts as long as the delay before the
/// next one, which can be less than a poll of the state. So the failure
/// lasts until the graph has no retry left, and the state then rests.
#[tokio::test]
async fn e_a_retryable_failed_creation_holds_back_only_its_dependants() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    for _ in 0..(RETRIES + 5) {
        scripts
            .script("a-clean")
            .fail_next(Hook::Build, Error::retryable("scripted"));
    }
    let graph = two_islands();
    let lib = builder(&scripts, &graph.yaml()).build().await?;
    let _ = lib.start().await;
    scripts
        .script("a-clean")
        .wait_count(Hook::Build, 2)
        .await
        .expect("two builds of a-clean");
    settle(&lib).await?;
    // The first build, the retry that the start of the instance makes, and the retries of
    // the graph's own.
    assert_eq!(scripts.script("a-clean").count(Hook::Build), RETRIES + 2);
    wait_status(&lib, "a-clean", LifecycleState::CreationFailed).await;
    // The producer of the failed component is not held back by it.
    wait_status(&lib, "a-source", LifecycleState::Running).await;
    assert_eq!(scripts.script("a-source").count(Hook::Start), 1);
    scripts.script("a-clean").clear(Hook::Build);
    let mark = scripts.mark();
    lib.retry_component("a-clean").await?;
    let causes = settle(&lib).await?;
    assert!(causes.is_empty(), "{causes:#?}");
    assert_states(&lib, graph.names(), LifecycleState::Running).await?;
    assert!(hooks_since(&scripts, mark, "a-source").is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// The graph's own retries of one component (cs RETRY_LIMIT).
const RETRIES: usize = drasi_lib::internals::DEFAULT_RETRY_LIMIT as usize;

/// An instance with nothing in it, started; the graph is then applied, so
/// that no start of the instance asks for a retry.
async fn applied_to_a_running_instance(
    scripts: &Scripts,
    graph: &Graph,
) -> anyhow::Result<(DrasiLib, Vec<Cause>)> {
    let lib = builder(scripts, EMPTY).build().await?;
    lib.start().await?;
    let outcome = lib.apply(graph.definition()).await?;
    let causes = tokio::time::timeout(WAIT, lib.settled(outcome.revision))
        .await??
        .needs_fixing;
    Ok((lib, causes))
}

/// cs requestCreateAgain by the graph (canCreateAgain), RETRY_LIMIT,
/// graphStatus, needsFixing: the build of the reaction `a-mail`, the last
/// component of island `a`, fails every time with a failure that can pass.
/// The graph builds it again by itself until its retries are used up: one
/// build and RETRY_LIMIT retries. Then the graph is Settled, `a-mail` rests
/// in CreationFailed, every other component runs, and the one entry names
/// `a-mail` with the fix "retry". A retry request builds it again and the
/// whole graph runs.
#[tokio::test]
async fn e_a_build_that_always_fails_retryably_settles_at_the_retry_limit() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    for _ in 0..(RETRIES + 5) {
        scripts
            .script("a-mail")
            .fail_next(Hook::Build, Error::retryable("scripted"));
    }
    let graph = two_islands();
    let (lib, causes) = applied_to_a_running_instance(&scripts, &graph).await?;
    assert_eq!(scripts.script("a-mail").count(Hook::Build), RETRIES + 1);
    assert_eq!(state(&lib, "a-mail").await?, LifecycleState::CreationFailed);
    let others: Vec<String> = graph
        .names()
        .into_iter()
        .filter(|name| name != "a-mail")
        .collect();
    assert_states(&lib, &others, LifecycleState::Running).await?;
    assert_one_cause(
        &causes,
        "a-mail",
        |problem| matches!(problem, Problem::CreationFailed { .. }),
        &["a-mail"],
    );
    assert_eq!(causes[0].fix, Fix::Retry);
    scripts.script("a-mail").clear(Hook::Build);
    lib.retry_component("a-mail").await?;
    let causes = settle(&lib).await?;
    assert!(causes.is_empty(), "{causes:#?}");
    assert_states(&lib, graph.names(), LifecycleState::Running).await?;
    assert_eq!(scripts.script("a-mail").count(Hook::Build), RETRIES + 2);
    lib.shutdown().await.result?;
    Ok(())
}

/// cs canRetryStart, RETRY_LIMIT, graphStatus, needsFixing: the start of
/// the reaction `a-mail` fails every time with a failure that can pass. The
/// graph starts the same object again by itself until its retries are used
/// up: one start and RETRY_LIMIT retries. Then the graph is Settled,
/// `a-mail` rests in Failed, every other component runs, and the one entry
/// names `a-mail` with the fix "retry". A retry request starts it again and
/// the whole graph runs.
#[tokio::test]
async fn e_a_start_that_always_fails_retryably_settles_at_the_retry_limit() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    for _ in 0..(RETRIES + 5) {
        scripts
            .script("a-mail")
            .fail_next(Hook::Start, Error::retryable("scripted"));
    }
    let graph = two_islands();
    let (lib, causes) = applied_to_a_running_instance(&scripts, &graph).await?;
    assert_eq!(scripts.script("a-mail").count(Hook::Start), RETRIES + 1);
    assert_eq!(
        scripts.script("a-mail").objects().len(),
        1,
        "the same object"
    );
    assert_eq!(state(&lib, "a-mail").await?, LifecycleState::Failed);
    let others: Vec<String> = graph
        .names()
        .into_iter()
        .filter(|name| name != "a-mail")
        .collect();
    assert_states(&lib, &others, LifecycleState::Running).await?;
    assert_one_cause(
        &causes,
        "a-mail",
        |problem| matches!(problem, Problem::Failed { .. }),
        &["a-mail"],
    );
    assert_eq!(causes[0].fix, Fix::Retry);
    scripts.script("a-mail").clear(Hook::Start);
    lib.retry_component("a-mail").await?;
    let causes = settle(&lib).await?;
    assert!(causes.is_empty(), "{causes:#?}");
    assert_states(&lib, graph.names(), LifecycleState::Running).await?;
    assert_eq!(scripts.script("a-mail").count(Hook::Start), RETRIES + 2);
    lib.shutdown().await.result?;
    Ok(())
}

/// cs "never depends on a component that takes input from it"; dw W3; gt
/// T2; data_flow F6: the last reader of a chain, `totals`, keeps its state
/// on the store `disk`, which is absent: `totals` is Pending, and the
/// producers above it run. The one entry names the store at `totals` and
/// holds back only `totals`. A merge that declares the store builds
/// `totals`, which connects to its running producer and starts; neither
/// producer is started again.
#[tokio::test]
async fn e_a_reader_on_an_absent_store_holds_back_only_itself() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = builder(&scripts, EMPTY)
        .with_plugins(&Plugins::new(std::sync::Arc::new(
            crate::support::definition::host_resources(),
        )))
        .build()
        .await?;
    lib.start().await?;
    let outcome = lib
        .apply(GraphDefinition::from_yaml(&format!(
            "version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  late: {{kind: {MODEL}, bootstrap: none, inputs: [orders]}}\n  totals: {{kind: {MODEL}, config: {{accepts: [stateStore]}}, stateStore: disk, bootstrap: none, inputs: [late]}}\n"
        ))?)
        .await?;
    let causes = tokio::time::timeout(WAIT, lib.settled(outcome.revision))
        .await??
        .needs_fixing;
    assert_states(&lib, ["orders", "late"], LifecycleState::Running).await?;
    assert_eq!(state(&lib, "totals").await?, LifecycleState::Pending);
    assert_one_cause(
        &causes,
        "totals",
        |problem| matches!(problem, Problem::ResourceMissing { .. }),
        &["totals"],
    );
    let mark = scripts.mark();
    let outcome = lib
        .apply(Request::merge(GraphDefinition::from_yaml(
            "version: 1\nstateStores:\n  disk: {kind: drasi.state-store/memory}\n",
        )?))
        .await?;
    let causes = tokio::time::timeout(WAIT, lib.settled(outcome.revision))
        .await??
        .needs_fixing;
    assert!(causes.is_empty(), "{causes:#?}");
    assert_states(&lib, ["orders", "late", "totals"], LifecycleState::Running).await?;
    assert_eq!(
        hooks_since(&scripts, mark, "totals")
            .into_iter()
            .map(|(hook, _)| hook)
            .collect::<Vec<_>>(),
        vec![Hook::Build, Hook::Initialize, Hook::Start]
    );
    for name in ["orders", "late"] {
        assert!(hooks_since(&scripts, mark, name).is_empty(), "{name}");
    }
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (f) Stop and start of a middle component.
// ---------------------------------------------------------------------

/// cs requestStop, "never depends on a component that takes input from
/// it": a stop of the middle of a chain calls no hook upstream but a
/// pause and a resume, and upstream runs.
#[tokio::test]
async fn f_a_stop_in_the_middle_leaves_upstream_untouched() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = started(&scripts, &chain()).await?;
    let mark = scripts.mark();
    lib.stop_component("taxed").await?;
    settle(&lib).await?;
    assert_eq!(state(&lib, "taxed").await?, LifecycleState::Stopped);
    for name in CHAIN_UPSTREAM {
        assert!(hooks_since(&scripts, mark, name).is_empty(), "{name}");
    }
    assert_states(&lib, CHAIN_UPSTREAM, LifecycleState::Running).await?;
    lib.shutdown().await.result?;
    Ok(())
}

/// cs requestStart, settle (Blocked → Stopped), canAutoStart: the start of
/// the stopped middle brings every dependant back to Running on its own
/// object; nothing needs fixing.
#[tokio::test]
async fn f_a_start_of_the_stopped_middle_brings_the_dependants_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = started(&scripts, &chain()).await?;
    lib.stop_component("taxed").await?;
    settle(&lib).await?;
    lib.start_component("taxed").await?;
    let causes = settle(&lib).await?;
    assert!(causes.is_empty(), "{causes:#?}");
    assert_states(&lib, chain().names(), LifecycleState::Running).await?;
    for name in chain().names() {
        assert_eq!(scripts.script(&name).objects().len(), 1, "{name}");
    }
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (g) An update near the top.
// ---------------------------------------------------------------------

/// cs requestReplace (a replacement retires only the component replaced;
/// a component that waits keeps its object), cg C1 (rebuilds follow only in
/// subscribers that keep state, and no scripted kind keeps state): an
/// update of the diamond's source that needs a new object builds no other
/// object, and the whole diamond runs again.
#[tokio::test]
async fn g_a_replacement_at_the_top_of_a_diamond_builds_no_other_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let graph = diamond();
    let lib = started(&scripts, &graph).await?;
    scripts.script("orders").loses(Ok(Loss::Object));
    let changed = graph.clone().with_setting("orders", 2);
    let outcome = lib.apply(changed.definition()).await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
    assert!(
        settled.needs_fixing.is_empty(),
        "{:#?}",
        settled.needs_fixing
    );
    assert_eq!(
        scripts.script("orders").objects().len(),
        2,
        "orders is replaced"
    );
    for name in graph.names().into_iter().filter(|name| name != "orders") {
        assert_eq!(
            scripts.script(&name).objects().len(),
            1,
            "{name} is not rebuilt"
        );
    }
    assert_states(&lib, graph.names(), LifecycleState::Running).await?;
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (h) An update that a middle component refuses.
// ---------------------------------------------------------------------

/// A running chain in which `taxed` refused its update to `setting: 2`;
/// returns the instance and the applied graph.
pub(super) async fn refused_in_the_middle(
    scripts: &Scripts,
) -> anyhow::Result<(DrasiLib, Graph, Vec<Cause>)> {
    let lib = started(scripts, &chain()).await?;
    let taxed = scripts.script("taxed");
    taxed.loses(Ok(Loss::None));
    taxed.fail_next(
        Hook::SettingsChanged,
        Error::permanent("scripted refusal of the update"),
    );
    let changed = chain().with_setting("taxed", 2);
    let outcome = lib.apply(changed.definition()).await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
    Ok((lib, changed, settled.needs_fixing))
}

/// cs fails (a refused update is the failure of a started component),
/// U4 as lib/AGENTS.md states it: `taxed` is Failed with the refusal, the
/// accepted definition stays accepted, and upstream runs.
#[tokio::test]
async fn h_a_refused_update_in_the_middle_fails_only_that_component() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (lib, changed, _) = refused_in_the_middle(&scripts).await?;
    assert_eq!(state(&lib, "taxed").await?, LifecycleState::Failed);
    assert_states(&lib, CHAIN_UPSTREAM, LifecycleState::Running).await?;
    assert_eq!(
        Some(lib.export_definition(ExportOptions::default()).await?),
        lib.preview(changed.definition()).await?.normal_form
    );
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (i) One request that changes several parts at once.
// ---------------------------------------------------------------------

/// gt V1, V2; cs needsFixing: one merge on the mixed graph adds `forecast`
/// and `pager`, removes `totals` and updates `audit` in place. It settles;
/// the added components run; `audit` keeps its object; the readers of
/// `totals` wait for it; and what the request says will wait equals what
/// needs fixing once it has settled.
#[tokio::test]
async fn i_one_request_with_several_changes_settles_and_its_findings_match() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = started(&scripts, &mixed()).await?;
    scripts.script("audit").loses(Ok(Loss::None));
    let audit = scripts.script("audit").objects()[0];
    let put = Graph::default()
        .model("forecast", &["stock"])
        .reaction("pager", &["low-stock"])
        .reaction("audit", &["enrich"])
        .with_setting("audit", 2);
    let outcome = lib
        .apply(Request::merge(put.definition()).remove("totals"))
        .await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
    assert_eq!(outcome.findings.will_wait, settled.needs_fixing);
    assert_eq!(lib.needs_fixing().await?, settled.needs_fixing);
    assert_one_cause(
        &settled.needs_fixing,
        "totals",
        |problem| *problem == Problem::NotInGraph,
        &["report", "dashboard"],
    );
    assert_states(
        &lib,
        [
            "orders",
            "stock",
            "enrich",
            "big",
            "low-stock",
            "archive",
            "email",
            "audit",
            "alert",
            "forecast",
            "pager",
        ],
        LifecycleState::Running,
    )
    .await?;
    assert_states(&lib, ["report", "dashboard"], LifecycleState::Blocked).await?;
    assert_eq!(scripts.script("audit").objects(), vec![audit]);
    assert_eq!(scripts.script("audit").count(Hook::SettingsChanged), 1);
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// (j) Shutdown of a larger graph.
// ---------------------------------------------------------------------

/// cs requestShutdown, VALID_CALLS, savedStateKeptUntilRemoval: a shutdown
/// of the mixed graph calls on each component one stop and then one
/// dispose for the shutdown, keeping its state.
#[tokio::test]
async fn j_shutdown_of_the_mixed_graph_stops_and_disposes_each_component_once() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let graph = mixed();
    let lib = started(&scripts, &graph).await?;
    let mark = scripts.mark();
    lib.shutdown().await.result?;
    for name in graph.names() {
        let object = scripts.script(&name).objects()[0];
        assert_eq!(
            hooks_since(&scripts, mark, &name),
            vec![(Hook::Stop, object), (Hook::Dispose, object)],
            "{name}"
        );
        let disposal = scripts
            .calls_since(mark)
            .into_iter()
            .find(|call| call.component == name && call.hook == Hook::Dispose)
            .map(|call| call.with);
        assert_eq!(disposal, Some(With::Dispose(Data::Keep)), "{name}");
    }
    Ok(())
}
