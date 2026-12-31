// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The settings of a component when it is built: the secrets are placeholders until a
//! rule has to judge the value of one, and a refusal names the setting and its references.

use super::*;
use drasi_contracts::{PortDirection, PortId};
use serde_json::json;

fn literal(value: serde_json::Value) -> ConfigurationValue {
    ConfigurationValue::Literal(value)
}

fn secret(key: &str) -> ConfigurationValue {
    ConfigurationValue::Reference {
        resource: ResourceId::try_new("secrets").expect("resource"),
        key: Arc::from(key),
        secret: true,
    }
}

fn descriptor() -> ComponentDescriptor {
    let schema = drasi_contracts::GraphChangeCodec::schema()
        .descriptor()
        .clone();
    ComponentDescriptor::try_new(
        crate::test_fixtures::component_id(9),
        vec![
            crate::graph::PortDescriptor::new(
                PortId::try_new("in").expect("port"),
                PortDirection::Input,
                schema.clone(),
                crate::graph::PipeRequirements::default(),
            ),
            crate::graph::PortDescriptor::new(
                PortId::try_new("out").expect("port"),
                PortDirection::Output,
                schema,
                crate::graph::PipeRequirements::default(),
            ),
        ],
    )
    .expect("descriptor")
}

#[test]
fn secrets_are_placeholders_at_any_depth_and_listed() {
    let written = BTreeMap::from([
        (Arc::from("host"), literal(json!("db"))),
        (Arc::from("password"), secret("secret:db")),
        (
            Arc::from("auth"),
            ConfigurationValue::Object(BTreeMap::from([
                (Arc::from("user"), literal(json!("u"))),
                (Arc::from("token"), secret("secret:token")),
            ])),
        ),
        (
            Arc::from("headers"),
            ConfigurationValue::Array(vec![literal(json!("a")), secret("secret:h")]),
        ),
    ]);
    let resolved = BTreeMap::from([
        (Arc::from("host"), json!("db")),
        (Arc::from("password"), json!("hunter2")),
        (Arc::from("auth"), json!({"user": "u", "token": "t0k3n"})),
        (Arc::from("headers"), json!(["a", "h3"])),
    ]);
    let mut unresolved = Vec::new();
    let masked = secret_placeholders(&written, &resolved, &mut unresolved);
    unresolved.sort();
    assert_eq!(unresolved, ["/auth/token", "/headers/1", "/password"]);
    assert_eq!(masked["password"], json!("${secret:db}"));
    assert_eq!(
        masked["auth"],
        json!({"user": "u", "token": "${secret:token}"})
    );
    assert_eq!(masked["headers"], json!(["a", "${secret:h}"]));
    assert_eq!(masked["host"], json!("db"));
}

#[test]
fn a_refusal_at_build_names_the_setting_and_its_references() {
    let specification = ComponentSpecification {
        descriptor: descriptor(),
        role: ComponentRole::Source,
        completion: None,
        implementation: ImplementationIdentity::try_new("test.continuous-model/kind", "1")
            .expect("identity"),
        configuration_version: 1,
        configuration: BTreeMap::from([(
            Arc::from("groups"),
            ConfigurationValue::Reference {
                resource: ResourceId::try_new("env").expect("resource"),
                key: Arc::from("env:GROUPS"),
                secret: false,
            },
        )]),
        dependencies: BTreeMap::new(),
    };
    let refused = refused_for_build(
        &specification,
        drasi_contracts::ConfigurationRefusal::at("groups", "cannot exceed keys").into(),
    );
    let message = format!("{refused:#}");
    assert!(message.contains("at `groups`"), "{message}");
    assert!(
        message.contains("`${env:GROUPS}` as resolved for this build"),
        "{message}"
    );
    assert!(drasi_contracts::ConfigurationRefusal::of(&refused).is_some());
    let other = refused_for_build(&specification, anyhow::anyhow!("not a refusal"));
    assert_eq!(format!("{other:#}"), "not a refusal");
}

/// At a build, as at configuration, a plugin's refusal of a secret's
/// placeholder does not refuse the component: its rule judges the secret
/// this build resolved, never the reference's name. A literal, or a secret
/// that breaks the rule, is still refused at its setting.
#[test]
fn a_build_judges_the_secret_not_its_placeholder() {
    // A rule that refuses an `authToken` shorter than 16 characters, with the values
    // that it was asked about.
    let seen = std::cell::RefCell::new(Vec::new());
    let rule = |settings: &BTreeMap<Arc<str>, serde_json::Value>| {
        let token = settings["authToken"].clone();
        seen.borrow_mut().push(token.clone());
        drasi_contracts::ConfigurationRefusal::ensure(
            token.as_str().is_some_and(|token| token.len() >= 16),
            "authToken",
            "must be at least 16 characters",
        )?;
        Ok(())
    };
    let specification = |token: ConfigurationValue| ComponentSpecification {
        descriptor: descriptor(),
        role: ComponentRole::Reaction,
        completion: None,
        implementation: ImplementationIdentity::try_new("test.reaction/token", "1")
            .expect("identity"),
        configuration_version: 1,
        configuration: BTreeMap::from([(Arc::from("authToken"), token)]),
        dependencies: BTreeMap::new(),
    };
    let build = |token: ConfigurationValue, value: &str| {
        seen.borrow_mut().clear();
        let resolved = BTreeMap::from([(Arc::from("authToken"), json!(value))]);
        let checked = check_for_build(&specification(token), &resolved, rule);
        (checked, seen.borrow().clone())
    };
    let long = "a-token-of-twenty-chars";
    // `${secret:token}` is 15 characters: the placeholder alone is refused,
    // the secret it stands for is not.
    let (checked, seen) = build(secret("secret:token"), long);
    checked.expect("the secret meets the rule");
    assert_eq!(seen, [json!("${secret:token}"), json!(long)]);
    // A secret that breaks the rule, and a literal, are refused there.
    for (token, value) in [(secret("secret:token"), "short"), (literal(json!("short")), "short")] {
        let error = build(token, value).0.expect_err("refused");
        assert_eq!(
            drasi_contracts::ConfigurationRefusal::of(&error)
                .and_then(|refusal| refusal.field.as_deref()),
            Some("authToken"),
            "{error:#}"
        );
    }
    // A placeholder that the rule accepts is asked about once, without the secret's
    // value; the component judges the secret itself when it is built.
    let (checked, seen) = build(secret("secret:a-long-enough-secret-name"), "short");
    checked.expect("no refusal");
    assert_eq!(seen, [json!("${secret:a-long-enough-secret-name}")]);
}

#[test]
fn a_refusal_of_a_placeholder_names_a_setting_at_or_inside_it() {
    let unresolved = ["/auth/token".to_owned(), "/headers/1".to_owned()];
    for (field, expected) in [
        (Some("auth.token"), true),
        (Some("auth.token.inner"), true),
        (Some("headers[1]"), true),
        (Some("headers[0]"), false),
        (Some("auth.tokens"), false),
        (Some("auth"), false),
        (None, false),
    ] {
        let refusal = drasi_contracts::ConfigurationRefusal {
            field: field.map(str::to_owned),
            message: "refused".into(),
        };
        assert_eq!(
            refused_at_placeholder(&refusal, &unresolved),
            expected,
            "{field:?}"
        );
    }
}
