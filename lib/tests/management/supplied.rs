// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component whose object the program built itself (`Entry::object`; rules 29 to 31 and 44
//! to 49 of `lib/spec/rules/drasilib-as-a-unit.md`), through the public API of DrasiLib only.
//!
//! The running example is the source `orders`, the continuous model `big-orders` that reads
//! it, and the reaction `email`, whose object the program hands over.

use std::sync::{Arc, Mutex};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{Bootstrap, Entry, ExportOptions, GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::Request,
    status::{Fix, Persistence},
    DrasiError, DrasiLib, ObjectEntry,
};
use drasi_scripted_components::Scripts;
use tokio::sync::watch;

use super::new_data_path::{builder, in_time, push, settle};
use crate::support::kept_store::KeptStore;

pub(super) const SHOP: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
";

pub(super) const AUDIT: &str = "
version: 1
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

/// What the program sees of its object: each hook that was called, each row and the drop.
#[derive(Clone)]
pub(super) struct Report {
    calls: Arc<watch::Sender<Vec<&'static str>>>,
    /// What fails, once.
    fails: Arc<Mutex<Option<&'static str>>>,
    panics: Option<&'static str>,
    /// The hook that ends only when the test lets it.
    holds: Option<&'static str>,
    is_released: Arc<watch::Sender<bool>>,
}

impl Default for Report {
    fn default() -> Self {
        Self {
            calls: Arc::new(watch::Sender::new(Vec::new())),
            fails: Arc::default(),
            panics: None,
            holds: None,
            is_released: Arc::new(watch::Sender::new(false)),
        }
    }
}

impl Report {
    pub(super) fn failing(hook: &'static str) -> Self {
        Self {
            fails: Arc::new(Mutex::new(Some(hook))),
            ..Self::default()
        }
    }

    fn panicking(hook: &'static str) -> Self {
        Self {
            panics: Some(hook),
            ..Self::default()
        }
    }

    pub(super) fn holding(hook: &'static str) -> Self {
        Self {
            holds: Some(hook),
            ..Self::default()
        }
    }

    pub(super) fn release(&self) {
        self.is_released.send_replace(true);
    }

    /// The object is in the hook `call`.
    pub(super) async fn comes_to(&self, call: &'static str) -> Result<()> {
        let told = self.told(call);
        if self.holds == Some(call) {
            let mut is_released = self.is_released.subscribe();
            let released = is_released.wait_for(|released| *released).await;
            released.expect("the report is there");
        }
        told
    }

    pub(super) async fn disposed(&self, data: Data) -> Result<()> {
        self.comes_to(match data {
            Data::Erase => "dispose and erase",
            _ => "dispose",
        })
        .await
    }

    pub(super) fn is_dropped(&self) {
        self.calls.send_modify(|calls| calls.push("drop"));
    }

    fn told(&self, call: &'static str) -> Result<()> {
        self.calls.send_modify(|calls| calls.push(call));
        if self.panics == Some(call) {
            panic!("`{call}` of the object panics");
        }
        let mut fails = self.fails.lock().expect("what fails");
        match fails.take_if(|it| *it == call) {
            Some(_) => Err(Error::permanent("no mail server")),
            None => Ok(()),
        }
    }

    pub(super) fn calls(&self) -> Vec<&'static str> {
        self.calls.borrow().clone()
    }

    pub(super) async fn has(&self, call: &'static str) {
        let mut calls = self.calls.subscribe();
        let came = calls.wait_for(|calls| calls.contains(&call));
        in_time(call, came).await.expect("the report is there");
    }
}

/// The reaction that the program builds. Its type is registered in one test only.
pub(super) struct Email(Report);

impl Email {
    pub(super) fn entry(report: &Report) -> ObjectEntry {
        Entry::object(Self(report.clone()))
            .input("big-orders")
            .bootstrap(Bootstrap::None)
    }
}

impl Drop for Email {
    fn drop(&mut self) {
        self.0.is_dropped();
    }
}

#[derive(Settings)]
pub(super) struct NoSettings {}

#[component("shop/email")]
impl Reaction for Email {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.accepts(Need::IndexStore);
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        let report = Report::default();
        report.told("build")?;
        Err(Error::permanent("the graph builds one of the program"))
    }

    async fn initialize(&mut self) -> Result<()> {
        self.0.comes_to("initialize").await
    }

    async fn start(&mut self) -> Result<()> {
        self.0.comes_to("start").await
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        self.0.comes_to("stop").await
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        self.0.disposed(data).await
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        self.0.told("row")
    }
}

pub(super) fn yaml(text: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(text)?)
}

pub(super) async fn shop(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, SHOP).build().await?;
    core.start().await?;
    settle(&core).await?;
    Ok(core)
}

/// Hands the object over as `email`, and waits until the graph has carried that out.
async fn hands_over(core: &DrasiLib, report: &Report) -> anyhow::Result<()> {
    core.add_reaction("email", Email::entry(report)).await?;
    settle(core).await
}

async fn applied(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<()> {
    core.apply(request).await?;
    settle(core).await
}

async fn removed(core: &DrasiLib, name: &str) -> anyhow::Result<()> {
    core.remove_component(name).await?;
    settle(core).await
}

pub(super) async fn state(core: &DrasiLib, name: &str) -> anyhow::Result<LifecycleState> {
    Ok(core.component(name).await?.state)
}

/// `email` has failed for good: the way out is another object, and no request is a retry.
async fn is_final(core: &DrasiLib, expected: LifecycleState) -> anyhow::Result<()> {
    assert_eq!(state(core, "email").await?, expected);
    let causes = core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    assert_eq!((&cause.component[..], cause.fix), ("email", Fix::AddAgain));
    assert_eq!(cause.fix.to_string(), "remove it and add it again");
    let start = core.start_component("email").await.map(|_| ());
    for refused in [start, core.retry_component("email").await] {
        let is_refused = matches!(
            &refused,
            Err(DrasiError::RequestRefused { state, fix: Fix::AddAgain, .. })
                if *state == expected
        );
        assert!(is_refused, "{refused:?}");
    }
    Ok(())
}

/// The places and the text of a refusal before acceptance.
pub(super) fn refused<T>(answer: drasi_lib::Result<T>) -> (Vec<String>, String) {
    match answer {
        Err(DrasiError::Refused(refused)) => {
            let places = refused.issues.iter().map(|it| it.location.clone());
            (places.collect(), refused.to_string())
        }
        Err(other) => panic!("another refusal: {other}"),
        Ok(_) => panic!("it is accepted"),
    }
}

pub(super) async fn ended(core: DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn u7_a_supplied_object_runs_like_any_other() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = shop(&scripts).await?;
    let report = Report::default();
    hands_over(&core, &report).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    push(&scripts.script("orders"), 1).await?;
    report.has("row").await;
    core.stop_component("email").await?;
    core.start_component("email").await?;
    removed(&core, "email").await?;
    let expected = [
        "initialize",
        "start",
        "row",
        "stop",
        "start",
        "stop",
        "dispose and erase",
        "drop",
    ];
    assert_eq!(report.calls(), expected);
    ended(core).await
}

#[tokio::test]
async fn u7_a_registered_type_does_not_build_a_supplied_object() -> anyhow::Result<()> {
    let core = builder(&Scripts::new(), SHOP).with_component::<Email>();
    let core = core.build().await?;
    core.start().await?;
    let report = Report::default();
    hands_over(&core, &report).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(report.calls(), ["initialize", "start"]);
    // The kind still means the registered type in an entry.
    let text = "version: 1\nreactions: { other: { kind: shop.reaction/email, bootstrap: none, inputs: [big-orders] } }";
    applied(&core, Request::merge(yaml(text)?)).await?;
    assert_eq!(state(&core, "other").await?, LifecycleState::CreationFailed);
    let other = core.component("other").await?;
    assert!(!other.supplied);
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    ended(core).await
}

#[tokio::test]
async fn u7_a_builder_takes_an_object() -> anyhow::Result<()> {
    let report = Report::default();
    let core = builder(&Scripts::new(), SHOP).with_reaction("email", Email::entry(&report));
    let core = core.build().await?;
    core.start().await?;
    settle(&core).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    ended(core).await?;
    assert_eq!(
        report.calls(),
        ["initialize", "start", "stop", "dispose", "drop"]
    );
    Ok(())
}

#[tokio::test]
async fn u7_a_failed_object_is_not_built_again() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let report = Report::failing("initialize");
    hands_over(&core, &report).await?;
    is_final(&core, LifecycleState::CreationFailed).await?;
    core.stop().await?;
    assert!(matches!(
        core.start().await,
        Err(DrasiError::PartialStart { failed, .. }) if failed == ["email"]
    ));
    settle(&core).await?;
    is_final(&core, LifecycleState::CreationFailed).await?;
    assert_eq!(report.calls(), ["initialize", "dispose"]);

    removed(&core, "email").await?;
    assert_eq!(report.calls(), ["initialize", "dispose", "drop"]);
    let another = Report::default();
    hands_over(&core, &another).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    ended(core).await
}

/// An object that a panic damaged is the same case, and one whose step failed is whole.
#[tokio::test]
async fn u7_a_damaged_object_is_not_built_again_and_a_whole_one_starts() -> anyhow::Result<()> {
    for (report, is_whole) in [(Report::panicking("row"), false), (Report::failing("row"), true)] {
        let scripts = Scripts::new();
        let core = shop(&scripts).await?;
        hands_over(&core, &report).await?;
        push(&scripts.script("orders"), 1).await?;
        crate::support::wait_status(&core, "email", LifecycleState::Failed).await;
        if is_whole {
            core.start_component("email").await?;
        } else {
            is_final(&core, LifecycleState::Failed).await?;
            // Nor does the start of the instance, or a change of others, build one.
            core.stop().await?;
            assert!(core.start().await.is_err());
            applied(&core, Request::merge(yaml(AUDIT)?)).await?;
            is_final(&core, LifecycleState::Failed).await?;
        }
        settle(&core).await?;
        let initialized = report.calls().into_iter().filter(|it| *it == "initialize");
        assert_eq!(initialized.count(), 1);
        removed(&core, "email").await?;
        ended(core).await?;
    }
    Ok(())
}

#[tokio::test]
async fn u7_a_definition_of_others_is_still_taken() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = shop(&scripts).await?;
    let report = Report::default();
    hands_over(&core, &report).await?;
    applied(&core, Request::merge(yaml(AUDIT)?)).await?;
    let changed = AUDIT.replace("inputs:", "config: { keptSetting: 2 }, inputs:");
    applied(&core, Request::merge(yaml(&changed)?)).await?;
    // Also one of what it reads (rule 47).
    let model = SHOP.replace(
        "bootstrap: none, inputs: [orders]",
        "bootstrap: none, inputs: [orders], config: { keptSetting: 2 }",
    );
    applied(&core, Request::merge(yaml(&model)?)).await?;
    push(&scripts.script("orders"), 1).await?;
    report.has("row").await;
    assert_eq!(report.calls(), ["initialize", "start", "row"]);
    ended(core).await
}

#[tokio::test]
async fn u7_a_supplied_reader_waits_for_its_producer() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = shop(&scripts).await?;
    let report = Report::default();
    hands_over(&core, &report).await?;
    push(&scripts.script("orders"), 1).await?;
    report.has("row").await;
    removed(&core, "big-orders").await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Blocked);
    applied(&core, Request::merge(yaml(SHOP)?)).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(
        report.calls(),
        ["initialize", "start", "row", "stop", "start"]
    );
    ended(core).await
}

#[tokio::test]
async fn u7_an_absent_name_in_a_full_definition_removes_it() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let report = Report::default();
    hands_over(&core, &report).await?;
    applied(&core, yaml(SHOP)?).await?;
    assert!(matches!(
        core.component("email").await,
        Err(DrasiError::NotFound { .. })
    ));
    assert_eq!(
        report.calls(),
        ["initialize", "start", "stop", "dispose and erase", "drop"]
    );
    ended(core).await
}

#[tokio::test]
async fn u8_no_snapshot_and_no_export_while_an_object_is_held() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    core.save_snapshot("before").await?;
    let report = Report::default();
    hands_over(&core, &report).await?;
    let export = core.export_definition(ExportOptions::default());
    let export = export.await.map(|_| ());
    let snapshot = core.save_snapshot("held").await.map(|_| ());
    for answer in [export, snapshot] {
        assert!(
            matches!(&answer, Err(DrasiError::HoldsSuppliedObject { components })
                if *components == ["email"]),
            "{answer:?}"
        );
    }
    applied(&core, Request::snapshot("before")).await?;
    assert!(core.component("email").await.is_err());
    assert!(report.calls().contains(&"dispose and erase"));
    core.export_definition(ExportOptions::default()).await?;
    core.save_snapshot("after").await?;
    ended(core).await
}

#[tokio::test]
async fn u7_a_keeping_instance_refuses_it_without_the_word() -> anyhow::Result<()> {
    let core = builder(&Scripts::new(), SHOP)
        .with_configuration_store(Arc::new(KeptStore::default()))
        .build()
        .await?;
    let before = core.configuration()?.revision;
    let report = Report::default();
    let answer = core.add_reaction("email", Email::entry(&report)).await;
    assert!(
        matches!(&answer, Err(DrasiError::WouldEndPersistence { component })
            if component == "email"),
        "{answer:?}"
    );
    assert_eq!(core.configuration()?.revision, before);
    assert_eq!(report.calls(), ["drop"]);
    ended(core).await
}

/// `keeping_ends.rs` has what follows from it.
#[tokio::test]
async fn u7_a_keeping_instance_takes_it_with_the_word() -> anyhow::Result<()> {
    let core = builder(&Scripts::new(), SHOP)
        .with_configuration_store(Arc::new(KeptStore::default()))
        .build()
        .await?;
    core.start().await?;
    // Every other request takes the word, which changes nothing.
    let audit = Request::merge(yaml(AUDIT)?);
    core.apply(audit).ending_persistence().await?;
    assert_eq!(core.status().await?.persistence, Persistence::Kept);
    let last_on_disk = core.configuration()?.revision;
    let report = Report::default();
    let request = core.add_reaction("email", Email::entry(&report));
    let outcome = request.ending_persistence().await?;
    assert_eq!(outcome.revision, last_on_disk + 1);
    settle(&core).await?;
    let persistence = core.status().await?.persistence;
    assert_eq!(persistence, Persistence::Ended { last_on_disk });
    assert_eq!(report.calls(), ["initialize", "start"]);
    ended(core).await
}

#[tokio::test]
async fn u7_the_builder_of_a_keeping_instance_refuses_an_object() {
    let report = Report::default();
    let built = builder(&Scripts::new(), SHOP)
        .with_configuration_store(Arc::new(KeptStore::default()))
        .with_reaction("email", Email::entry(&report))
        .build()
        .await;
    let why = built.err().expect("no such instance").to_string();
    assert!(
        why.contains("add it after the build, with `.ending_persistence()`"),
        "{why}"
    );
    assert_eq!(report.calls(), ["drop"]);
}

#[tokio::test]
async fn u7_a_repeated_request_gets_its_receipt() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let [first, second] = [Report::default(), Report::default()];
    let mut answers = Vec::new();
    for report in [&first, &second] {
        let request = core.add_reaction("email", Email::entry(report));
        answers.push(request.request_id("once").ending_persistence().await?);
        settle(&core).await?;
    }
    assert_eq!(answers[0].revision, answers[1].revision);
    assert_eq!(first.calls(), ["initialize", "start"]);
    assert_eq!(second.calls(), ["drop"]);
    ended(core).await
}

#[tokio::test]
async fn u7_a_refused_name_releases_its_object() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let [first, second] = [Report::default(), Report::default()];
    hands_over(&core, &first).await?;
    let taken = core.add_reaction("email", Email::entry(&second)).await;
    assert!(matches!(taken, Err(DrasiError::NameTaken { .. })));
    assert_eq!(second.calls(), ["drop"]);
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(first.calls(), ["initialize", "start"]);
    ended(core).await
}

#[tokio::test]
async fn u7_every_other_change_of_it_is_refused() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let report = Report::default();
    hands_over(&core, &report).await?;
    let before = core.configuration()?.revision;
    let entry = "reactions:\n  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
    let id = core.component("email").await?.id;
    let renamed = format!(
        "version: 1\n{}",
        entry.replace("email: {", &format!("mail: {{ id: {id},"))
    );
    let merge = || Request::merge(GraphDefinition::new());
    let answers = [
        core.apply(yaml(&format!("{SHOP}{entry}"))?).await,
        core.apply(Request::merge(yaml(&format!("version: 1\n{entry}"))?))
            .await,
        core.apply(Request::merge(yaml(&renamed)?)).await,
        core.update_component("email", |entry| entry.input("orders"))
            .await,
        core.apply(merge()).replace("email").await,
        core.apply(merge()).begin_again("email").await,
    ];
    let mut at = Vec::new();
    for answer in answers {
        let (places, why) = refused(answer);
        assert!(why.contains("remove it and add it again"), "{why}");
        at.extend(places);
    }
    assert_eq!(
        at,
        [
            "reactions.email",
            "reactions.email",
            "reactions.mail",
            "reactions.email",
            "replace[0]",
            "begin_again[0]"
        ]
    );
    assert_eq!(core.configuration()?.revision, before);
    assert_eq!(report.calls(), ["initialize", "start"]);
    ended(core).await
}

#[tokio::test]
async fn u7_an_object_that_was_never_initialized_gets_no_dispose() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let refused = Report::default();
    let request = core.add_reaction("email", Email::entry(&refused));
    request.expected_revision(77).await.unwrap_err();
    assert_eq!(refused.calls(), ["drop"]);

    let waits = Report::default();
    let entry = Email::entry(&waits).state_store("disk");
    core.add_reaction("email", entry).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Pending);
    assert!(waits.calls().is_empty());
    removed(&core, "email").await?;
    assert_eq!(waits.calls(), ["drop"]);

    // Nor does one that waits when the instance is shut down, before its last handle goes.
    let last = Report::default();
    let entry = Email::entry(&last).state_store("disk");
    core.add_reaction("email", entry).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(last.calls(), ["drop"]);
    Ok(())
}

#[tokio::test]
async fn u7_a_host_reads_the_kind_of_its_type() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    hands_over(&core, &Report::default()).await?;
    let email = core.component("email").await?;
    assert_eq!(email.kind.as_deref(), Some("shop.reaction/email"));
    assert!(email.supplied);
    assert!(!core.component("big-orders").await?.supplied);
    ended(core).await
}

/// A reaction whose ports are those that its settings name.
struct Topics;

#[derive(Settings)]
struct TopicSettings {
    topic: String,
}

#[component("shop/topics")]
impl Reaction for Topics {
    type Settings = TopicSettings;

    fn ports(settings: &TopicSettings, ports: &mut Ports) -> Result<()> {
        ports.input(&settings.topic);
        Ok(())
    }

    fn build(_: TopicSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn u7_a_type_that_needs_a_setting_for_its_ports_is_refused() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let request = core.add_reaction("topics", Entry::object(Topics).input("big-orders"));
    let (places, why) = refused(request.await);
    assert_eq!(places, ["reactions.topics"]);
    assert!(why.contains("topic"), "{why}");
    assert!(
        why.contains("register the type with `with_component`"),
        "{why}"
    );
    ended(core).await
}

#[tokio::test]
async fn u7_the_role_of_the_type_is_the_one_of_the_call() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let report = Report::default();
    let (places, _) = refused(core.add_source("email", Email::entry(&report)).await);
    assert_eq!(places, ["sources.email.kind"]);
    assert_eq!(report.calls(), ["drop"]);
    ended(core).await
}
