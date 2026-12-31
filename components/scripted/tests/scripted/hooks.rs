// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Each hook of each component ends as the script says.

use drasi_contracts::contract::{prelude::*, testing::LoneComponent};
use drasi_scripted_components::*;
use futures_util::{poll, FutureExt};
use std::{panic::AssertUnwindSafe, pin::pin};

use crate::{built, none, text};

const CALLED: [Hook; 7] = [
    Hook::Initialize,
    Hook::Start,
    Hook::SettingsChanged,
    Hook::Pause,
    Hook::Resume,
    Hook::Stop,
    Hook::Dispose,
];

async fn call(lone: &mut LoneComponent, hook: Hook) -> Result<()> {
    let any = lone.object_mut().any_mut();
    match hook {
        Hook::Initialize => any.initialize().await,
        Hook::Start => any.start().await,
        Hook::Pause => any.pause().await,
        Hook::Resume => any.resume().await,
        Hook::Stop => any.stop(StopMode::Drain).await,
        Hook::Dispose => any.dispose(Data::Erase).await,
        _ => any.settings_changed(none()).await,
    }
}

async fn each_outcome_of_each_hook<C: Component>() -> Result<()> {
    let (mut lone, script) = built::<C>(none())?;
    for hook in CALLED {
        script.fail_next(hook, Error::retryable("not yet"));
        script.fail_next(hook, Error::permanent("never"));
        assert_eq!(script.next_numbered(hook, Outcome::Panic), 3);
        let gate = script.hold(hook);

        for can_pass in [true, false] {
            let error = call(&mut lone, hook).await.expect_err("a scripted failure");
            assert_eq!(error.is_retryable(), can_pass);
        }
        let panicked = AssertUnwindSafe(call(&mut lone, hook)).catch_unwind();
        assert!(panicked.await.is_err());
        {
            let mut held = pin!(call(&mut lone, hook));
            assert!(poll!(held.as_mut()).is_pending());
            gate.entered().await?;
            assert!(poll!(held.as_mut()).is_pending());
            gate.release();
            held.await?;
        }
        call(&mut lone, hook).await?;
        assert_eq!(script.count(hook), 5, "{hook:?}");
    }
    Ok(())
}

#[tokio::test]
async fn p2_each_hook_of_a_source_is_scripted() -> Result<()> {
    each_outcome_of_each_hook::<ScriptedSource>().await
}

#[tokio::test]
async fn p2_each_hook_of_a_continuous_model_is_scripted() -> Result<()> {
    each_outcome_of_each_hook::<ScriptedModel>().await
}

#[tokio::test]
async fn p2_each_hook_of_a_reaction_is_scripted() -> Result<()> {
    each_outcome_of_each_hook::<ScriptedReaction>().await
}

#[tokio::test]
async fn p2_each_hook_of_a_bootstrap_provider_is_scripted() -> Result<()> {
    each_outcome_of_each_hook::<ScriptedBootstrapProvider>().await
}

#[tokio::test]
async fn the_arguments_of_a_hook_are_recorded() -> Result<()> {
    let settings = serde_json::json!({ "setting": 1 });
    let (mut lone, script) = built::<ScriptedSource>(settings)?;
    let any = lone.object_mut().any_mut();
    any.settings_changed(serde_json::json!({ "liveSetting": 2 }))
        .await?;
    any.stop(StopMode::Abort).await?;
    any.dispose(Data::Keep).await?;

    let calls = script.calls();
    assert!(
        matches!(&calls[0].with, With::Build { settings, identity: None }
        if settings.setting == Some(1.into()))
    );
    assert!(matches!(&calls[1].with, With::Settings(settings)
        if settings.live_setting == Some(2.into())));
    assert_eq!(calls[2].with, With::Stop(StopMode::Abort));
    assert_eq!(calls[3].with, With::Dispose(Data::Keep));
    Ok(())
}

#[test]
fn p8_a_build_can_fail_but_not_wait() -> Result<()> {
    let scripts = Scripts::new();
    let script = scripts.script("a");
    script.fail_next(Hook::Build, Error::retryable("not yet"));
    script.hold(Hook::Build);
    let build =
        || LoneComponent::named::<ScriptedSource>(scripts.instance(), "a", none()).map(drop);
    assert_eq!(text(build()), "not yet");
    assert_eq!(text(build()), "Build cannot wait at a gate");
    build()?;
    assert_eq!(script.objects(), [1, 2, 3]);
    Ok(())
}

#[tokio::test]
async fn an_outcome_can_be_for_a_later_call_and_be_taken_back() -> Result<()> {
    let (mut lone, script) = built::<ScriptedSource>(none())?;
    script.nth(
        Hook::Start,
        2,
        Outcome::Fail(Error::retryable("the second")),
    );
    script.nth(Hook::Start, 3, Outcome::Panic);
    call(&mut lone, Hook::Start).await?;
    assert_eq!(text(call(&mut lone, Hook::Start).await), "the second");
    script.clear(Hook::Start);
    call(&mut lone, Hook::Start).await
}
