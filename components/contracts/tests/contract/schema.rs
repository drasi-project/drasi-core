// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What an OUT port carries: the check of a push, and what a reader sees of it.

use drasi_contracts::contract::{
    graph_side::{self, position, record_id, MarkRecord, ReadOutPort, ReadPorts},
    testing::LoneComponent,
    ComponentType,
};
use drasi_core_types::{data_value::DataValue, models::ElementValue};
use drasi_plugin_sdk::prelude::*;

use crate::model_with_state::CustomerTotals;

/// Writes the label and the key of each row that it gets.
#[derive(Settings)]
struct RowLog {}

#[component("example/row-log")]
impl Reaction for RowLog {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("due");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let mut lines = Vec::new();
        for total in record.changes() {
            if let Some(label) = record.row_label() {
                lines.push(format!("{label} {}", total.id())); // "CustomerTotal ann"
            }
        }
        step.state().put("lines", &lines).await?;
        if record.port() == "in" {
            step.notify_at("due", "again", step.graph_time()).await?;
        }
        Ok(())
    }
}

async fn lines(log: &LoneComponent) -> Result<Vec<String>> {
    Ok(log.state().get("lines").await?.unwrap_or_default())
}

#[tokio::test]
async fn c3_a_reader_gets_the_label_that_the_sender_names_for_its_rows() -> Result<()> {
    let totals = LoneComponent::started::<CustomerTotals>(serde_json::json!({})).await?;
    let order = Node::new("Order", "1")
        .set("customer", "ann")
        .set("total", 5);
    totals.step("orders", Change::insert(order)).await?;
    let sent = totals.side().sent("totals");

    let log = LoneComponent::started::<RowLog>(serde_json::json!({})).await?;
    log.step("in", sent.clone()).await?;
    assert!(lines(&log).await?.is_empty(), "no sender says a label");

    let ports = totals.side().ports();
    let carried = ports.out_ports()[0].schemas();
    log.side().set_input_schema("in", carried.to_vec());
    let live = log.record("in", sent.clone());
    for record in [live].into_iter().chain(log.starting_records("in", sent)) {
        assert_eq!(record.schema(), carried);
        log.step_record(record).await?;
        assert_eq!(lines(&log).await?, ["CustomerTotal ann"]);
    }
    // A notice comes from no sender.
    log.advance(Duration::ZERO).await?;
    assert!(lines(&log).await?.is_empty());
    Ok(())
}

#[test]
fn c3_the_records_of_a_port_share_its_schema() {
    let mut ports = Ports::default();
    ports.output("out").schema(Schema::row("BigOrder"));
    let record = |number| {
        let id = ComponentId::predictable([("name", "big-orders")]);
        let id = record_id(id, "out", position(1, number), None);
        graph_side::record(id, "in", Changes::new(), SourceTime::default())
    };
    let sender = &ports.out_ports()[0];
    let [one, two] = [1, 2].map(|number| record(number).with_schema(sender));
    assert_eq!(one.schema(), [Schema::row("BigOrder")]);
    assert!(std::ptr::eq(one.schema(), two.schema()));
    assert!(std::ptr::eq(one.schema(), sender.schemas()));
    assert_ne!(record(1), one);
    assert!(record(1).schema().is_empty());
}

#[derive(Settings)]
struct TwoForms {}

#[component("example/two-forms")]
impl ContinuousModel for TwoForms {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("out").schema(Schema::row("BigOrder"));
        ports.output("out").schema(Schema::row("RushOrder"));
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn c3_the_rows_of_a_port_have_one_label() -> Result<()> {
    let refused = ComponentType::of::<TwoForms>()?.ports(&serde_json::json!({}));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "`out`: all rows of an OUT port have one label"
    );
    Ok(())
}

/// Sends what it gets, through a port of users, staff, relations and rows.
#[derive(Settings)]
struct Typed {}

#[component("example/typed")]
impl ContinuousModel for Typed {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        let out = ports
            .output("out")
            .schema(Schema::node("User").property("name", PropertyType::String))
            .schema(Schema::node("Staff").property("since", PropertyType::Integer))
            .schema(Schema::relation("KNOWS").property("since", PropertyType::Integer));
        let order = Schema::row("BigOrder")
            .property("total", PropertyType::Float)
            .property("count", PropertyType::Integer)
            .property("open", PropertyType::Boolean)
            .property("at", PropertyType::Timestamp)
            .property("more", PropertyType::Json);
        out.schema(order);
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        Ok(step.push("out", record.changes().to_vec())?)
    }
}

/// Why the port refuses the change.
async fn refusal(change: Change) -> Result<Option<String>> {
    let mut graph = LoneComponent::started::<Typed>(serde_json::json!({})).await?;
    let refused = graph.step("in", change.clone()).await.err();
    graph.start().await?;
    // A push of a source is checked as the push of a step.
    let push = graph.outputs().push("out", change).await.err();
    assert_eq!(refused.is_some(), push.is_some());
    Ok(refused.map(|error| {
        assert!(matches!(
            error.as_push(),
            Some(PushError::DoesNotFit { .. })
        ));
        error.to_string()
    }))
}

#[tokio::test]
async fn c3_an_item_has_the_kind_and_every_label_that_the_port_names() -> Result<()> {
    let user = Node::new("User", "7");
    let staff = user.clone().and_label("Staff");
    let knows = |label: &str| Relation::new(label, "7", "a", "b");
    for right in [
        Change::insert(user.clone()),
        Change::insert(staff.clone().set("name", "ann").set("since", 2020)),
        Change::insert(knows("KNOWS")),
        Change::insert(Row::new("7")),
        Change::delete("7"),
    ] {
        assert_eq!(refusal(right).await?, None);
    }
    let guest = staff.clone().and_label("Guest");
    for (wrong, why) in [
        (Change::insert(guest), "`out` has no node `Guest`"),
        (
            Change::insert(Node::new("KNOWS", "7")),
            "`out` has no node `KNOWS`",
        ),
        (
            Change::insert(knows("User")),
            "`out` has no relation `User`",
        ),
        (
            Change::delete("7").with_before(Node::new("Guest", "7")),
            "`out` has no node `Guest`",
        ),
        // The schema of each label holds, also that of the second one.
        (
            Change::insert(staff.set("since", "2020")),
            "`out` wants a whole number as `since`, and got a text",
        ),
    ] {
        assert_eq!(refusal(wrong).await?, Some(format!("7: {why}")));
    }
    // The schema of a label that the node does not have says nothing of it.
    assert_eq!(
        refusal(Change::insert(user.set("since", "2020"))).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn c3_a_property_has_the_type_that_the_port_names() -> Result<()> {
    let row = Row::new("7");
    let day = DataValue::Date(chrono::NaiveDate::default());
    for right in [
        row.clone().set("total", 1.5).set("count", 3),
        row.clone().set("total", 1).set("count", u64::MAX),
        row.clone().set("open", true).set("more", vec![1, 2]),
        row.clone().set("at", chrono::DateTime::UNIX_EPOCH),
        row.clone()
            .set("at", ElementValue::Typed(Box::new(day.try_into()?))),
        row.clone().set("total", None::<i64>),
        row.clone().set("other", "not in the schema"),
    ] {
        assert_eq!(refusal(Change::insert(right)).await?, None);
    }
    for (name, value, wanted, came) in [
        ("total", "1.5".into_value(), "a number", "a text"),
        (
            "count",
            1.5.into_value(),
            "a whole number",
            "a number with a fraction",
        ),
        ("open", 1.into_value(), "true or false", "a whole number"),
        ("at", "2026".into_value(), "a date or time", "a text"),
    ] {
        let wrong = Change::insert(row.clone().set(name, value));
        let why = format!("7: `out` wants {wanted} as `{name}`, and got {came}");
        assert_eq!(refusal(wrong).await?, Some(why));
    }
    Ok(())
}

/// A component that has what it carries as a setting.
#[derive(Settings)]
struct Carries {
    carries: Schemas,
}

#[component("example/carries")]
impl Source for Carries {
    fn ports(settings: &Self, ports: &mut Ports) -> Result<()> {
        let out = ports.output("out");
        for schema in settings.carries.clone() {
            out.schema(schema);
        }
        Ok(())
    }

    async fn run(&self, _: &Outputs) -> Result<()> {
        Ok(())
    }
}

#[test]
fn c3_a_schema_has_one_written_form_and_it_is_the_same_as_in_code() -> Result<()> {
    let written = serde_json::json!({
        "nodes": [
            { "label": "Order", "properties": [{ "name": "total", "dataType": "float" }] },
        ],
        "relations": [{ "label": "PLACED", "from": "Customer", "to": "Order" }],
        "rows": [
            { "label": "BigOrder", "properties": [{ "name": "id" }] },
        ],
    });
    let component = ComponentType::of::<Carries>()?;
    let settings = serde_json::json!({ "carries": written });
    let ports = component.ports(&settings)?;
    let carried = ports.out_ports()[0].schemas();
    let mut placed = drasi_core_types::schema::RelationSchema::new("PLACED");
    placed.from = Some("Customer".to_owned());
    placed.to = Some("Order".to_owned());
    let expected = [
        Schema::node("Order").property("total", PropertyType::Float),
        Schema::Relation(placed),
        Schema::Row(RowSchema {
            label: "BigOrder".to_owned(),
            properties: vec![PropertySchema::new("id")],
        }),
    ];
    assert_eq!(carried, expected);
    let again: Schemas = carried.iter().cloned().collect();
    assert_eq!(serde_json::to_value(again)?, written);

    // A name that is not known is refused, and so is one in the JSON schema.
    let typo = serde_json::json!({ "carries": { "nodes": [{ "label": "Order", "type": "x" }] } });
    let refused = component.ports(&typo).unwrap_err().to_string();
    assert!(refused.contains("config.carries.nodes[0]"), "{refused}");
    let schema = component.settings_schema().to_string();
    assert!(schema.contains("dataType") && schema.contains("timestamp"));
    Ok(())
}
