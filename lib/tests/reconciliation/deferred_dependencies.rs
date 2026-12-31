// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component whose secret store is not in the graph waits, and is built when the store
//! comes. A component whose plugin is gone waits in the same way. A build that failed for
//! good is no wait: what comes to the graph does not try it again.

use crate::support::query::Plugins;
use std::sync::Arc;

use drasi_contracts::contract::Error;
use drasi_lib::{
    graph::LifecycleState,
    management::Request,
    status::{Fix, Problem},
    DrasiError, DrasiLib, Entry,
};
use drasi_scripted_components::{
    Hook, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts, With,
};

use crate::support::{
    definition::host_resources,
    kept_store::KeptStore,
    scripted_instance::{
        builder, called, hooks, in_time, settle, state, yaml, ALL, DEFINITION, STARTED,
    },
    wait_status, MODEL, SOURCE,
};

const VAULT: &str =
    "version: 1\nsecretStores: { vault: { kind: drasi.secret-store/application } }\n";

/// `orders` with its password from the secret store of the graph.
fn waiting(auto_start: bool) -> String {
    format!(
        "version: 1
sources:
  waiting: {{ kind: {SOURCE}, autoStart: {auto_start}, config: {{ password: '${{secret:mail-password}}' }} }}
"
    )
}

/// A running instance with nothing in it, of a program that has the store `vault`.
async fn empty(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let vault = host_resources().with_secret("vault", "mail-password", "forty-two");
    let core = builder(scripts, "version: 1").with_plugins(&Plugins::new(Arc::new(vault)));
    let core = core.build().await?;
    core.start().await?;
    Ok(core)
}

async fn verify_late_resource() -> anyhow::Result<()> {
    for (auto_start, explicit_stop) in [(true, false), (false, false), (true, true)] {
        let scripts = Scripts::new();
        let core = empty(&scripts).await?;
        let script = scripts.script("waiting");
        core.apply(yaml(&waiting(auto_start))?).await?;
        settle(&core).await?;
        assert_eq!(state(&core, "waiting").await?, LifecycleState::Pending);
        let info = core.component("waiting").await?;
        assert!(info.failure.is_none(), "{info:?}");
        assert_eq!(info.waiting_for.len(), 1, "{info:?}");
        let causes = core.needs_fixing().await?;
        assert_eq!(causes.len(), 1, "{causes:?}");
        let line = causes[0].to_string();
        assert!(line.starts_with("waiting: a secret store absent"), "{line}");
        assert_eq!(script.hooks(), []);

        core.add_source("independent", Entry::kind(SOURCE)).await?;
        wait_status(&core, "independent", LifecycleState::Running).await;
        assert_eq!(scripts.script("independent").count(Hook::Start), 1);
        if explicit_stop {
            core.stop_component("waiting").await?;
        }

        core.apply(Request::merge(yaml(VAULT)?)).await?;
        settle(&core).await?;
        let info = core.component("waiting").await?;
        assert!(info.waiting_for.is_empty(), "{info:?}");
        assert!(core.needs_fixing().await?.is_empty());
        let built = script.calls().into_iter().find_map(|call| match call.with {
            With::Build { settings, .. } => settings.password,
            _ => None,
        });
        assert_eq!(built.expect("a password").reveal(), "forty-two");
        if auto_start && !explicit_stop {
            wait_status(&core, "waiting", LifecycleState::Running).await;
            assert_eq!(hooks(&script)[..3], STARTED);
            assert_eq!(script.count(Hook::Build), 1);
        } else {
            assert_eq!(
                info.state,
                LifecycleState::Stopped,
                "auto_start={auto_start}, explicit_stop={explicit_stop}"
            );
            assert_eq!(hooks(&script), [Hook::Build, Hook::Initialize]);
        }
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn missing_resources_wait_and_resume_without_overriding_stop_current_thread(
) -> anyhow::Result<()> {
    verify_late_resource().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_resources_wait_and_resume_without_overriding_stop_multi_thread(
) -> anyhow::Result<()> {
    verify_late_resource().await
}

/// T2: a plugin that goes away after its components were accepted is an absent part.
async fn verify_unresolved_reconstruction() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let store = KeptStore::default();
    // A program that has the kind of `big-orders`, or not.
    let open = async |has_the_kind: bool| -> anyhow::Result<DrasiLib> {
        let program = DrasiLib::builder()
            .with_id(scripts.instance().as_str())
            .with_component::<ScriptedSource>()
            .with_component::<ScriptedReaction>()
            .with_configuration_store(Arc::new(store.clone()));
        let program = match has_the_kind {
            true => program.with_component::<ScriptedModel>(),
            false => program,
        };
        let core = program.build().await?;
        core.start().await?;
        settle(&core).await?;
        Ok(core)
    };
    let model = scripts.script("big-orders");

    let core = open(true).await?;
    core.apply(yaml(DEFINITION)?).await?;
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    let accepted = core.configuration()?;
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(model.count(Hook::Build), 1);

    let core = open(false).await?;
    assert_eq!(core.configuration()?.desired, accepted.desired);
    let info = core.component("big-orders").await?;
    assert_eq!(info.state, LifecycleState::Pending);
    assert!(info.failure.is_none(), "{info:?}");
    assert_eq!(info.waiting_for.len(), 1, "{info:?}");
    let causes = core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        anyhow::bail!("one plugin is missing: {causes:?}");
    };
    assert_eq!(cause.component, "big-orders");
    let kind = MODEL.to_owned();
    assert_eq!(cause.problem, Problem::PluginMissing { kind });
    assert_eq!(cause.fix, Fix::RegisterPlugin);
    assert_eq!(cause.holds_back, ["big-orders"]);
    // `orders` does not wait for its reader, and a producer that cannot be built holds back
    // no reader (W3).
    for name in ["orders", "email"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    // The absent plugin holds back no other change.
    core.add_source("independent", Entry::kind(SOURCE)).await?;
    wait_status(&core, "independent", LifecycleState::Running).await;
    core.remove_component("independent").await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Pending);
    assert_eq!(model.count(Hook::Build), 1);
    in_time("the shutdown", core.shutdown()).await.result?;

    let core = open(true).await?;
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    assert!(core.needs_fixing().await?.is_empty());
    assert_eq!(core.configuration()?.desired, accepted.desired);
    assert_eq!(model.count(Hook::Build), 2);
    in_time("the shutdown", core.shutdown()).await.result?;

    // A component whose plugin is absent can be removed (T3).
    let core = open(false).await?;
    core.remove_component("big-orders").await?;
    settle(&core).await?;
    let gone = core.component("big-orders").await;
    assert!(matches!(gone, Err(DrasiError::NotFound { .. })), "{gone:?}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn unresolved_definition_reopens_and_resumes_when_the_type_arrives_current_thread(
) -> anyhow::Result<()> {
    verify_unresolved_reconstruction().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unresolved_definition_reopens_and_resumes_when_the_type_arrives_multi_thread(
) -> anyhow::Result<()> {
    verify_unresolved_reconstruction().await
}

async fn verify_no_failure_retry() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = empty(&scripts).await?;
    let failed = scripts.script("failed");
    failed.fail_next(
        Hook::Build,
        Error::permanent("injected constructor failure"),
    );
    core.add_source("failed", Entry::kind(SOURCE)).await?;
    wait_status(&core, "failed", LifecycleState::CreationFailed).await;
    for index in 0..3 {
        let name = format!("healthy-{index}");
        core.add_source(name.as_str(), Entry::kind(SOURCE)).await?;
        wait_status(&core, &name, LifecycleState::Running).await;
        called(&scripts.script(&name), Hook::Start, 1).await?;
    }
    settle(&core).await?;
    assert_eq!(
        hooks(&failed),
        [Hook::Build],
        "dependency activity must not retry a real failure"
    );
    let info = core.component("failed").await?;
    assert_eq!(info.state, LifecycleState::CreationFailed);
    let failure = format!("{:?}", info.failure.expect("the failure"));
    assert!(
        failure.contains("injected constructor failure"),
        "{failure}"
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn dependency_events_do_not_retry_genuine_failures_current_thread() -> anyhow::Result<()> {
    verify_no_failure_retry().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dependency_events_do_not_retry_genuine_failures_multi_thread() -> anyhow::Result<()> {
    verify_no_failure_retry().await
}
