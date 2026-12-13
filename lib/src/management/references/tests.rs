// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use serde_json::json;

use super::*;

/// Declarations whose environment variables start with `prefix`, unique
/// to each test.
fn declarations(prefix: &str) -> BTreeMap<String, ParameterDefinition> {
    let declare = |default: Option<Value>, env: Option<&str>| ParameterDefinition {
        default,
        env: env.map(str::to_owned),
        description: None,
    };
    BTreeMap::from([
        (
            "LIMIT".to_owned(),
            declare(Some(json!(25)), Some(&format!("{prefix}_LIMIT"))),
        ),
        (
            "NAME".to_owned(),
            declare(None, Some(&format!("{prefix}_NAME"))),
        ),
        ("UNSET".to_owned(), declare(None, None)),
    ])
}

#[test]
fn a_parameter_takes_the_run_value_then_its_environment_variable_then_its_default() {
    let declarations = declarations("DRASI_LIB_REFERENCES");
    let none = BTreeMap::new();
    let given = BTreeMap::from([("LIMIT".to_owned(), json!(40))]);
    let run = |parameters| Run {
        declarations: &declarations,
        parameters,
    };
    assert_eq!(run(&none).parameter("LIMIT"), Ok(json!(25)));
    std::env::set_var("DRASI_LIB_REFERENCES_LIMIT", "30");
    // Environment text takes the type of the default.
    assert_eq!(run(&none).parameter("LIMIT"), Ok(json!(30)));
    assert_eq!(run(&given).parameter("LIMIT"), Ok(json!(40)));
    std::env::remove_var("DRASI_LIB_REFERENCES_LIMIT");

    let unset = run(&none).parameter("NAME").unwrap_err();
    assert!(
        unset.contains("environment variable DRASI_LIB_REFERENCES_NAME is unset"),
        "{unset}"
    );
    std::env::set_var("DRASI_LIB_REFERENCES_NAME", "42");
    assert_eq!(run(&none).parameter("NAME"), Ok(json!("42")));
    std::env::remove_var("DRASI_LIB_REFERENCES_NAME");
    assert!(run(&none)
        .parameter("UNSET")
        .unwrap_err()
        .contains("has no value"));
    assert!(run(&none)
        .parameter("OTHER")
        .unwrap_err()
        .contains("not declared"));
    let extra = BTreeMap::from([("OTHER".to_owned(), json!(1))]);
    assert_eq!(run(&extra).undeclared()[0].location, "parameters.OTHER");
}

#[test]
fn an_expression_is_a_whole_reference_or_text_with_parameters() {
    let declarations = declarations("DRASI_LIB_EXPRESSIONS");
    let parameters = BTreeMap::from([("NAME".to_owned(), json!("east"))]);
    let run = Run {
        declarations: &declarations,
        parameters: &parameters,
    };
    std::env::set_var("DRASI_LIB_REFERENCES_CAPACITY", "64");
    assert_eq!(
        evaluate("${env:DRASI_LIB_REFERENCES_CAPACITY}", &run),
        Ok(json!("64"))
    );
    std::env::remove_var("DRASI_LIB_REFERENCES_CAPACITY");
    assert_eq!(
        evaluate("${env:DRASI_LIB_REFERENCES_CAPACITY:-8}", &run),
        Ok(json!("8"))
    );
    assert!(evaluate("${env:DRASI_LIB_REFERENCES_CAPACITY}", &run)
        .unwrap_err()
        .contains("is unset"));
    assert_eq!(evaluate("${param:LIMIT}", &run), Ok(json!(25)));
    assert_eq!(
        evaluate("reader-${param:NAME}-${param:LIMIT} $${param:NAME}", &run),
        Ok(json!("reader-east-25 ${param:NAME}"))
    );
    assert!(evaluate("host-${env:HOST}", &run)
        .unwrap_err()
        .contains("only a parameter reference"));
    assert!(evaluate("${secret:KEY}", &run)
        .unwrap_err()
        .contains("only inside a `config` block"));
    // A nested definition keeps every reference but its parameters.
    assert_eq!(
        fill_parameters("${env:HOST}/${param:NAME} $${env:X}", &run),
        Ok(json!("${env:HOST}/east $${env:X}"))
    );
}

#[test]
fn a_resolved_value_is_converted_to_the_setting_s_type() {
    assert_eq!(convert::<u64>(&json!("64")), Ok(64));
    assert_eq!(convert::<u64>(&json!(64)), Ok(64));
    assert_eq!(convert::<bool>(&json!(" true ")), Ok(true));
    assert_eq!(
        convert::<d::Retention>(&json!("pruneOldest")),
        Ok(d::Retention::PruneOldest)
    );
    assert!(convert::<u64>(&json!("lots"))
        .unwrap_err()
        .starts_with("resolves to \"lots\""));
    assert!(positive(&json!("0")).unwrap_err().contains("at least 1"));
    assert_eq!(coerce(json!("7"), Some("integer")), json!(7));
    assert_eq!(coerce(json!("7"), None), json!("7"));
}
