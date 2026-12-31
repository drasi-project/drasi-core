// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The settings of a component: `#[derive(Settings)]` and its marks.

use drasi_contracts::contract::{graph_side::ReadPorts, ComponentType};
use drasi_plugin_sdk::prelude::*;

/// Every mark of a setting.
///
/// A second paragraph.
#[derive(Debug, PartialEq, Settings)]
struct Marked {
    /// The text
    /// to look for.
    text: String,
    #[setting(default = "blue")]
    colour: String,
    #[setting(default = 1000, keeps_data)]
    every_ms: u64,
    #[setting(live)]
    limit: Option<f64>,
    #[setting(secret)]
    pass_word: Secret,
    #[setting(skip)]
    opened: Option<u8>,
}

#[test]
fn settings_are_read_with_their_defaults() -> Result<()> {
    let read = Marked::from_json(&serde_json::json!({ "text": "a", "passWord": "p" }))?;
    let expected = Marked {
        text: "a".to_owned(),
        colour: "blue".to_owned(),
        every_ms: 1000,
        limit: None,
        pass_word: Secret::new("p"),
        opened: None,
    };
    assert_eq!(read, expected);
    let read = Marked::from_json(
        &serde_json::json!({ "text": "a", "passWord": "p", "limit": 2, "everyMs": 5 }),
    )?;
    assert_eq!((read.limit, read.every_ms), (Some(2.0), 5));
    Ok(())
}

#[test]
fn a_wrong_setting_is_named() {
    let wrong = |json: serde_json::Value| Marked::from_json(&json).unwrap_err().to_string();
    assert_eq!(
        wrong(serde_json::json!({ "text": "a" })),
        "`passWord` is missing"
    );
    let more = serde_json::json!({ "text": "a", "passWord": "p", "opened": 1 });
    assert_eq!(wrong(more), "there is no setting `opened`");
    assert!(wrong(serde_json::json!({ "text": 7 })).starts_with("`text` does not fit"));
    let secret = wrong(serde_json::json!({ "text": "a", "passWord": 1234 }));
    assert!(
        secret.contains("`passWord`") && !secret.contains("1234"),
        "{secret}"
    );
    assert_eq!(
        wrong(serde_json::json!([])),
        "the settings are not an object"
    );
}

/// A setting whose value has parts, and one with a login in it.
#[derive(Debug, PartialEq, Settings)]
struct Deep {
    joins: Vec<Join>,
    login: Login,
    keys: std::collections::BTreeMap<String, Secret>,
    #[setting(default = 1)]
    size: u8,
}

#[derive(Debug, PartialEq, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Join {
    keys: Vec<String>,
}

#[derive(Debug, PartialEq, serde::Deserialize, schemars::JsonSchema)]
struct Login {
    user: String,
    password: Secret,
}

#[test]
fn a_refusal_names_every_setting_that_is_wrong_and_the_place_in_it() {
    let refused = Deep::from_json(&serde_json::json!({
        "joins": [{ "keys": ["a"] }, { "keys": "b" }], "size": 300, "sise": 1,
    }));
    let error = refused.unwrap_err();
    let faults = error.faults().iter();
    let faults: Vec<_> = faults
        .map(|fault| (fault.place(), fault.reason()))
        .collect();
    let expected = [
        (
            "config.joins[1].keys",
            "does not fit: invalid type: string \"b\", expected a sequence",
        ),
        ("config.login", "is missing"),
        ("config.keys", "is missing"),
        (
            "config.size",
            "does not fit: invalid value: integer `300`, expected u8",
        ),
        ("config.sise", "there is no setting with this name"),
    ];
    assert_eq!(faults, expected);
    let text = error.to_string();
    let first = "`joins` does not fit at `config.joins[1].keys`: invalid type";
    assert!(text.starts_with(first), "{text}");
    assert!(text.contains("; `login` is missing; "), "{text}");
}

#[test]
fn a_refusal_shows_nothing_of_a_setting_that_can_hold_a_secret() {
    let refused = Deep::from_json(&serde_json::json!({
        "joins": [], "login": "ann:p4ss", "keys": { "a": "ok", "b": 1234 },
    }));
    let error = refused.unwrap_err();
    let places: Vec<_> = error.faults().iter().map(|fault| fault.place()).collect();
    assert_eq!(places, ["config.login", "config.keys.b"]);
    let text = format!("{error} {error:?} {:?}", error.faults());
    assert!(!text.contains("p4ss") && !text.contains("1234"), "{text}");
}

/// The type decides what a secret is, and not its name.
mod of_the_author {
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    pub struct Secret(pub u64);
}

#[derive(Debug, PartialEq, Settings)]
struct Kinds {
    #[setting(default = of_the_author::Secret(7))]
    recipe: of_the_author::Secret,
    #[setting(secret)]
    keys: Vec<Secret>,
}

#[test]
fn the_type_says_what_is_a_secret() {
    let settings = &Kinds::json_schema()["properties"];
    assert!(settings["recipe"].get("writeOnly").is_none());
    assert_eq!(settings["keys"]["writeOnly"], true);
    let refused = Kinds::from_json(&serde_json::json!({ "recipe": "sugar", "keys": [] }));
    assert!(refused.unwrap_err().to_string().contains("sugar"));
}

#[test]
fn an_author_names_every_fault_that_he_finds() -> Result<()> {
    let mut faults = Faults::default();
    faults.add("config.tables[0].name", "it is empty");
    assert_eq!(faults.take(Ok(1))?, Some(1));
    assert_eq!(
        faults.take::<u8>(Err(Error::at("config.size", "it is 0")))?,
        None
    );
    // An error of something else is not a fault of the settings.
    assert!(faults
        .take::<u8>(Err(Error::retryable("no answer")))
        .is_err());
    let error = faults.into_result().unwrap_err();
    assert_eq!(
        error.to_string(),
        "`tables`, at `config.tables[0].name`: it is empty; `size`: it is 0"
    );
    assert!(!error.is_retryable());
    assert!(Faults::default().into_result().is_ok());
    Ok(())
}

#[test]
fn the_schema_has_the_defaults_and_the_marks() {
    let schema = Marked::json_schema();
    assert_eq!(
        schema["description"],
        "Every mark of a setting.\n\nA second paragraph."
    );
    assert_eq!(schema["required"], serde_json::json!(["text", "passWord"]));
    assert_eq!(schema["additionalProperties"], false);
    let settings = &schema["properties"];
    assert_eq!(
        settings["text"],
        serde_json::json!({
            "type": "string", "description": "The text to look for.", "x-drasi-change": "state"
        })
    );
    assert_eq!(settings["colour"]["default"], "blue");
    assert_eq!(settings["everyMs"]["default"], 1000);
    assert_eq!(settings["everyMs"]["x-drasi-change"], "runtime");
    assert_eq!(settings["limit"]["x-drasi-change"], "live");
    assert_eq!(settings["passWord"]["writeOnly"], true);
    assert!(settings.get("opened").is_none());
}

#[test]
fn a_new_value_loses_what_its_mark_says() -> Result<()> {
    let read = |name: &str, value: serde_json::Value| {
        let mut json = serde_json::json!({ "text": "a", "passWord": "p" });
        json[name] = value;
        Marked::from_json(&json)
    };
    let old = read("text", "a".into())?;
    assert_eq!(old.marked_loss(&old), Loss::None);
    assert_eq!(old.marked_loss(&read("limit", 1.into())?), Loss::None);
    assert_eq!(old.marked_loss(&read("everyMs", 1.into())?), Loss::Object);
    assert_eq!(old.marked_loss(&read("text", "b".into())?), Loss::Data);
    Ok(())
}

#[test]
fn a_component_publishes_the_schema_of_its_settings() -> Result<()> {
    let counter = ComponentType::of::<crate::source::Counter>()?;
    let schema = counter.settings_schema();
    assert_eq!(
        schema["description"],
        "Sends one new order at each interval."
    );
    assert_eq!(schema["required"], serde_json::json!([]));
    Ok(())
}

/// A setting of each type that the contract gives.
#[derive(Debug, PartialEq, Settings)]
struct Typed {
    from: GraphTime,
    until: Option<SourceTime>,
    key: Option<Secret>,
}

#[test]
fn a_time_is_a_text_in_the_settings_and_in_json() -> Result<()> {
    let read = Typed::from_json(&serde_json::json!({
        "from": "2027-01-01T01:00:00+01:00", "until": "1970-01-01T00:00:01Z"
    }))?;
    let expected = Typed {
        from: "2027-01-01T00:00:00Z".parse()?,
        until: Some(SourceTime::from_millis(1000)),
        key: None,
    };
    assert_eq!(read, expected);
    assert_eq!(serde_json::to_value(read.from)?, "2027-01-01T00:00:00.000Z");
    assert!(Typed::from_json(&serde_json::json!({ "from": 5 })).is_err());
    let schema = Typed::json_schema();
    assert_eq!(schema["properties"]["from"]["format"], "date-time");
    Ok(())
}

#[test]
fn a_secret_is_never_shown() -> Result<()> {
    let json = serde_json::json!({ "from": "2027-01-01T00:00:00Z", "key": "k3y" });
    let read = Typed::from_json(&json)?;
    assert_eq!(read.key.as_ref().map(Secret::reveal), Some("k3y"));
    assert!(!format!("{read:?}").contains("k3y"));
    // The type says it, with no mark.
    let schema = Typed::json_schema();
    assert_eq!(schema["properties"]["key"]["writeOnly"], true);
    let wrong = serde_json::from_value::<Secret>(serde_json::json!({ "k3y": 1 }));
    assert!(!wrong.unwrap_err().to_string().contains("k3y"));
    Ok(())
}

/// Has a port for each word of its key, which no component should do.
#[derive(Settings)]
struct Leaky {
    key: Secret,
}

#[component("example/leaky")]
impl Service for Leaky {
    fn ports(settings: &Self, _: &mut Ports) -> Result<()> {
        Err(Error::permanent(settings.key.reveal()))
    }

    async fn run(&self) -> Result<()> {
        Err(Error::permanent(self.key.reveal()))
    }
}

#[test]
fn ports_does_not_see_a_secret() -> Result<()> {
    let leaky = ComponentType::of::<Leaky>()?;
    let reference = serde_json::json!({ "key": { "secret": "k3y" } });
    for settings in [serde_json::json!({ "key": "k3y" }), reference] {
        let seen = leaky.ports(&settings).unwrap_err();
        assert_eq!(seen.to_string(), "(a secret, which is not read here)");
    }
    // After it, a secret is read again.
    let key: Secret = serde_json::from_value("k3y".into())?;
    assert_eq!(key.reveal(), "k3y");
    Ok(())
}

#[derive(Settings)]
struct Tables {
    tables: Vec<String>,
    low: u64,
    high: u64,
}

#[component("example/tables")]
impl Source for Tables {
    fn ports(settings: &Self, ports: &mut Ports) -> Result<()> {
        let mut faults = Faults::default();
        for (number, table) in settings.tables.iter().enumerate() {
            if table.is_empty() {
                faults.add(format!("config.tables[{number}]"), "the name is empty");
            } else {
                ports.output(table);
            }
        }
        if settings.low > settings.high {
            faults.add("config.low", "it is above `high`");
        }
        faults.into_result()
    }

    async fn run(&self, _: &Outputs) -> Result<()> {
        Ok(())
    }
}

#[test]
fn an_author_checks_the_settings_where_he_names_the_ports() -> Result<()> {
    let ports =
        |settings| drasi_contracts::contract::ComponentType::of::<Tables>()?.ports(&settings);
    let of = |tables: &[&str], low| serde_json::json!({ "tables": tables, "low": low, "high": 5 });
    assert_eq!(ports(of(&["a", "b"], 1))?.out_ports().len(), 2);
    let error = ports(of(&["a", ""], 7)).unwrap_err();
    let places: Vec<_> = error.faults().iter().map(|fault| fault.place()).collect();
    assert_eq!(places, ["config.tables[1]", "config.low"]);
    Ok(())
}
