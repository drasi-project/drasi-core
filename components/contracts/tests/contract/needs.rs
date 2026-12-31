// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.11 What a component needs.

use drasi_contracts::contract::{
    graph_side::{ReadInPort, ReadOutPort, ReadPorts},
    testing::LoneComponent,
    ComponentType,
};
use drasi_plugin_sdk::prelude::*;

#[derive(Settings)]
struct ReportSettings {
    tables: Vec<String>,
}

struct Report;

#[component("example/report")]
impl ContinuousModel for Report {
    type Settings = ReportSettings;

    fn build(_: ReportSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    fn ports(settings: &ReportSettings, ports: &mut Ports) -> Result<()> {
        ports.inputs(); // one IN port for each input of the definition
        for table in &settings.tables {
            ports.output(table);
        }
        ports.needs(Need::StateStore); // a store on disk
        ports.accepts(Need::Identity); // used when the definition gives one
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn k4_the_ports_and_the_needs_come_from_the_settings() -> Result<()> {
    let report = ComponentType::of::<Report>()?;
    let ports = report.ports(&serde_json::json!({ "tables": ["a", "b"] }))?;
    let names: Vec<_> = ports.out_ports().iter().map(|port| port.name()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(ports.has_inputs_of_definition());
    assert_eq!(ports.needed(), [Need::StateStore]);
    assert_eq!(ports.accepted(), [Need::Identity]);
    assert!(report
        .ports(&serde_json::json!({ "tables": ["a b"] }))
        .is_err());
    Ok(())
}

#[derive(Settings)]
struct Joined {
    /// The names of inputs that want customers. The others want orders.
    customers: Vec<String>,
}

#[component("example/joined")]
impl ContinuousModel for Joined {
    fn ports(settings: &Self, ports: &mut Ports) -> Result<()> {
        for name in &settings.customers {
            ports.input(name).labels(["Customer"]);
        }
        ports.inputs().labels(["Order"]);
        ports.notice("due");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let way = if record.is_notice() {
            "notice"
        } else {
            "input"
        };
        let way = Row::new(format!("{way} {}", record.port()));
        Ok(step.push("out", Change::insert(way))?)
    }
}

#[test]
fn c1_each_input_of_the_definition_has_its_labels() -> Result<()> {
    let joined = ComponentType::of::<Joined>()?;
    let ports = joined.ports(&serde_json::json!({ "customers": ["right"] }))?;
    let given = ports.in_ports_for(&["left", "right", "third"])?;
    let labels: Vec<_> = given
        .iter()
        .map(|port| (port.name(), port.wanted_labels().join(",")))
        .collect();
    let expected = [("left", "Order"), ("right", "Customer"), ("third", "Order")];
    assert_eq!(
        labels,
        expected.map(|(name, label)| (name, label.to_owned()))
    );

    let refused = |names: &[&str]| ports.in_ports_for(names).unwrap_err().to_string();
    assert_eq!(
        refused(&["left"]),
        "ports.right: the definition gives no input with this name"
    );
    assert_eq!(
        refused(&["right", "out"]),
        "inputs.out: `out` is the name of an OUT port of the component; give the input \
         another port name with `toPort`"
    );
    let faults = ports.in_ports_for(&["left", "out"]).unwrap_err();
    let places: Vec<_> = faults.faults().iter().map(|fault| fault.place()).collect();
    assert_eq!(places, ["inputs.out", "ports.right"]);
    Ok(())
}

#[test]
fn c1_a_port_that_a_setting_names_is_refused_at_the_setting() {
    let mut ports = Ports::default();
    ports.inputs();
    ports.input("right").named_at("config.customers[0]");
    let refused = ports.in_ports_for(&["left"]).unwrap_err();
    assert_eq!(refused.faults()[0].place(), "config.customers[0]");
    let why = "`customers`, at `config.customers[0]`: the definition gives no input with \
               this name";
    assert_eq!(refused.to_string(), why);
}

/// A user names his input as the component names its notices, and says something of
/// the input in the settings.
#[tokio::test]
async fn c1_c10_an_input_can_have_the_name_of_a_port_of_notices() -> Result<()> {
    let settings = serde_json::json!({ "customers": ["due"] });
    let ports = ComponentType::of::<Joined>()?.ports(&settings)?;
    let given = ports.in_ports_for(&["due", "orders"])?;
    assert_eq!(given[0].name(), "due");
    assert_eq!(given[0].wanted_labels(), ["Customer"]);
    assert_eq!(ports.notice_ports(), ["due"]);

    let graph = LoneComponent::started::<Joined>(settings).await?;
    let graph = graph.with_inputs(["due", "orders"])?;
    let schema = Schema::node("Customer");
    graph.side().set_input_schema("due", [schema.clone()]);
    let customer = || Change::insert(Node::new("Customer", "ann"));
    assert_eq!(graph.record("due", customer()).schema(), [schema]);
    graph.step("due", customer()).await?;
    graph.step_notice("due", "ann").await?;
    let sent = graph.side().sent("out");
    let ways: Vec<_> = sent.iter().map(|change| change.id()).collect();
    assert_eq!(ways, ["input due", "notice due"]);
    Ok(())
}

#[test]
fn c1_the_order_of_inputs_and_input_does_not_matter() -> Result<()> {
    let mut ports = Ports::default();
    ports.inputs().labels(["Order"]); // each input wants orders
    ports.input("right").labels(["Customer"]); // but `right` wants customers
    let mut turned = Ports::default();
    turned.input("right").labels(["Customer"]);
    turned.inputs().labels(["Order"]);
    let names = ["left", "right"];
    assert_eq!(ports.in_ports_for(&names)?, turned.in_ports_for(&names)?);
    Ok(())
}

#[test]
fn c1_a_component_with_ports_of_its_own_refuses_another_input() -> Result<()> {
    let mut ports = Ports::default();
    ports.input("orders");
    ports.input("payments");
    // An input that the definition leaves out still has its port.
    let names: Vec<_> = ports.in_ports_for(&["payments"])?;
    assert_eq!(names, ports.in_ports());
    let refused = ports.in_ports_for(&["order"]).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "inputs.order: the component has no IN port `order`"
    );
    Ok(())
}

#[derive(Settings)]
struct Echo {}

#[component("example/echo")]
impl Reaction for Echo {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn k3_a_reaction_has_no_out_port() -> Result<()> {
    let refused = ComponentType::of::<Echo>()?.ports(&serde_json::json!({}));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "a reaction has no OUT port"
    );
    Ok(())
}

#[derive(Settings)]
struct Chosen {
    needs: Vec<Need>,
}

#[component("example/chosen")]
impl Service for Chosen {
    fn ports(settings: &Self, ports: &mut Ports) -> Result<()> {
        settings.needs.iter().for_each(|need| ports.needs(*need));
        Ok(())
    }

    async fn run(&self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn k4_a_need_can_be_a_setting() -> Result<()> {
    let chosen = ComponentType::of::<Chosen>()?;
    let needs = serde_json::json!({ "needs": ["stateStore", "identity"] });
    assert_eq!(
        chosen.ports(&needs)?.needed(),
        [Need::StateStore, Need::Identity]
    );
    assert!(chosen.settings_schema().to_string().contains("indexStore"));
    assert_eq!(serde_json::to_value(Need::Archive)?, "archive");
    assert!(chosen
        .ports(&serde_json::json!({ "needs": ["disk"] }))
        .is_err());
    Ok(())
}
