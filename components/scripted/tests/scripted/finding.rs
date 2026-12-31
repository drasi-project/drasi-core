// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How a component finds its script, and what the record of the calls shows.

use drasi_contracts::contract::{prelude::*, testing::LoneComponent, ComponentType};
use drasi_scripted_components::*;

use crate::{none, order};

#[test]
fn the_four_kinds_are_test_components() -> Result<()> {
    let kinds = [
        ComponentType::of::<ScriptedSource>()?,
        ComponentType::of::<ScriptedModel>()?,
        ComponentType::of::<ScriptedReaction>()?,
        ComponentType::of::<ScriptedBootstrapProvider>()?,
    ];
    assert_eq!(
        kinds.map(|kind| kind.kind().as_str().to_owned()),
        [
            "test.source/scripted",
            "test.continuous-model/scripted",
            "test.reaction/scripted",
            "test.bootstrap-provider/scripted",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_script_belongs_to_one_name_in_one_instance() -> Result<()> {
    let (one, other) = (Scripts::new(), Scripts::new());
    one.script("audit")
        .fail_next(Hook::Start, Error::permanent("never"));
    for (scripts, name, fails) in [
        (&one, "audit", true),
        (&one, "email", false),
        (&other, "audit", false),
    ] {
        let mut lone = LoneComponent::named::<ScriptedReaction>(scripts.instance(), name, none())?;
        assert_eq!(lone.start().await.is_err(), fails);
    }
    assert_eq!(one.calls().len(), 6);
    assert_eq!(other.calls().len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_new_object_goes_on_with_the_script_of_its_component() -> Result<()> {
    let scripts = Scripts::new();
    let audit = scripts.script("audit"); // before the component is built
    audit.fail_step(2, Error::retryable("no answer"));
    let mut lone = LoneComponent::named::<ScriptedReaction>(scripts.instance(), "audit", none())?;
    lone.start().await?;
    lone.step("in", order("1", 1)).await?;
    lone.rebuild(none())?;
    lone.start().await?;
    assert!(lone.step("in", order("2", 1)).await.is_err());

    assert_eq!(audit.objects(), [1, 2]);
    let same = Scripts::of(scripts.instance().as_str());
    assert_eq!(same.script("audit").objects(), [1, 2]);
    Ok(())
}

#[tokio::test]
async fn the_record_can_be_read_whole_by_component_and_since_a_mark() -> Result<()> {
    let scripts = Scripts::new();
    let mut a = LoneComponent::named::<ScriptedSource>(scripts.instance(), "a", none())?;
    let mark = scripts.mark();
    let mut b = LoneComponent::named::<ScriptedReaction>(scripts.instance(), "b", none())?;
    b.start().await?;
    a.start().await?;

    let names = |calls: Vec<Call>| calls.into_iter().map(|call| call.component);
    assert_eq!(names(scripts.calls()).collect::<String>(), "abbbaa");
    assert_eq!(
        names(scripts.calls_since(mark)).collect::<String>(),
        "bbbaa"
    );
    let b = scripts.script("b");
    assert_eq!(
        b.hooks(),
        [(Hook::Build, 2), (Hook::Initialize, 2), (Hook::Start, 2)]
    );
    assert_eq!(b.calls().len(), 3);
    assert_eq!((b.count(Hook::Start), b.count(Hook::Stop)), (1, 0));
    Ok(())
}
