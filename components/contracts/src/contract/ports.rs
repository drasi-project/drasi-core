// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use drasi_core_types::{
    component_identity::is_identifier,
    schema::{NodeSchema, PropertySchema, PropertyType, RelationSchema},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    graph_side::{ReadInPort, ReadOutPort, ReadPorts, SetOutPort},
    Error, Faults, Result,
};
use crate::Role;

/// The form of the items that an OUT port carries (Rule C3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schema {
    /// Nodes with this label. They may have others too, each with a schema of its
    /// own.
    Node(NodeSchema),
    /// Relations with one label.
    Relation(RelationSchema),
    /// Rows, with the label that their sender names.
    Row(RowSchema),
}

/// The rows that an OUT port carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSchema {
    /// The label of every row. A query that reads the port matches it, as in
    /// `MATCH (b:BigOrder)`.
    pub label: String,
    /// The properties that are known.
    pub properties: Vec<PropertySchema>,
}

impl Schema {
    /// Nodes with this label.
    pub fn node(label: impl Into<String>) -> Self {
        Self::Node(NodeSchema::new(label))
    }

    /// Relations with this label.
    pub fn relation(label: impl Into<String>) -> Self {
        Self::Relation(RelationSchema::new(label))
    }

    /// Rows with this label.
    pub fn row(label: impl Into<String>) -> Self {
        Self::Row(RowSchema {
            label: label.into(),
            properties: Vec::new(),
        })
    }

    /// Adds a property and its type.
    #[must_use]
    pub fn property(mut self, name: impl Into<String>, data_type: PropertyType) -> Self {
        let property = PropertySchema {
            data_type: Some(data_type),
            ..PropertySchema::new(name)
        };
        match &mut self {
            Self::Node(node) => node.properties.push(property),
            Self::Relation(relation) => relation.properties.push(property),
            Self::Row(row) => row.properties.push(property),
        }
        self
    }
}

/// Something that the graph can provide for a component (Rule K4). As a setting
/// it is written in camel case, such as `stateStore`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum Need {
    /// A state store on disk (Rule C7).
    StateStore,
    /// An index store (Rule C7).
    IndexStore,
    /// An index store that also keeps the earlier versions of the elements
    /// ([`super::IndexHandle::archive`]). It grows with every change, so a component
    /// asks for it only when it reads them.
    Archive,
    /// An identity provider.
    Identity,
}

/// What the part that provides it does, as in "the store `disk` does not keep an
/// archive".
impl std::fmt::Display for Need {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::StateStore => "keep data on disk",
            Self::IndexStore => "keep an index",
            Self::Archive => "keep an archive",
            Self::Identity => "give an identity",
        })
    }
}

/// The ports that a component has, and what it needs (Rules C1, K4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ports {
    inputs: Vec<InPort>,
    inputs_of_definition: Option<InPort>,
    outputs: Vec<OutPortSpec>,
    notices: Vec<String>,
    needs: Vec<Need>,
    accepts: Vec<Need>,
}

/// An IN port that a component declares, or with [`Ports::inputs`] each of the IN
/// ports that the definition names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InPort {
    name: String,
    labels: Vec<String>,
    /// Where the definition names the port, when a setting does.
    named_at: Option<String>,
}

impl InPort {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            labels: Vec::new(),
            named_at: None,
        }
    }

    /// Says which setting names the port, such as `config.labels.right`. When the
    /// definition gives no input with this name, the refusal has that place.
    pub fn named_at(&mut self, place: impl Into<String>) -> &mut Self {
        self.named_at = Some(place.into());
        self
    }

    /// Names the labels that the port wants from a bootstrap provider
    /// ([`super::StartRequest::labels`]). A port that names none wants every label.
    ///
    /// They select nothing of what an input gives: the component gets the whole present
    /// state of the port that it reads, as it gets every change of it.
    pub fn labels(&mut self, labels: impl IntoIterator<Item = impl Into<String>>) -> &mut Self {
        self.labels.extend(labels.into_iter().map(Into::into));
        self
    }
}

/// An OUT port that a component declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutPortSpec {
    name: String,
    /// Each record that a reader gets from the port shares it.
    schemas: Arc<Vec<Schema>>,
    gives_state: bool,
}

impl OutPortSpec {
    /// Says what the port carries (Rule C3). A port that carries items of
    /// several labels says it once for each, also when one node has several of
    /// them. All rows of a port have one label. A reader gets the schema with each
    /// record ([`super::Record::schema`]).
    pub fn schema(&mut self, schema: Schema) -> &mut Self {
        Arc::make_mut(&mut self.schemas).push(schema);
        self
    }

    /// Says that the port gives no present state, in a component that has a
    /// `present_state`: the port carries events, and there is nothing that a
    /// reader could start from. The graph then does not ask for it, and a reader
    /// starts empty.
    pub fn without_present_state(&mut self) -> &mut Self {
        self.gives_state = false;
        self
    }

    pub(super) fn shared_schemas(&self) -> Arc<Vec<Schema>> {
        self.schemas.clone()
    }
}

impl Ports {
    /// Declares an IN port. The same name again gives the same port.
    ///
    /// Beside [`Ports::inputs`] it speaks of the one input with this name, and
    /// adds no port. What it says takes the place of what `inputs` says: when it
    /// names no labels, that input wants every label. A name that the definition
    /// does not give is then refused.
    pub fn input(&mut self, name: &str) -> &mut InPort {
        let at = self.inputs.iter().position(|port| port.name == name);
        let at = at.unwrap_or_else(|| {
            self.inputs.push(InPort::new(name));
            self.inputs.len() - 1
        });
        &mut self.inputs[at]
    }

    /// Declares one IN port for each input that the definition gives to the
    /// component. What the caller says of the port that it gets, such as its
    /// labels, holds for each of them.
    ///
    /// [`Ports::input`] beside it speaks of one input. The order of the two calls
    /// does not matter.
    ///
    /// ```
    /// # use drasi_contracts::contract::Ports;
    /// # let mut ports = Ports::default();
    /// ports.inputs().labels(["Order"]); // each input wants orders
    /// ports.input("right").labels(["Customer"]); // but `right` wants customers
    /// ```
    pub fn inputs(&mut self) -> &mut InPort {
        self.inputs_of_definition
            .get_or_insert_with(|| InPort::new(""))
    }

    /// Declares an OUT port. The same name again gives the same port.
    pub fn output(&mut self, name: &str) -> &mut OutPortSpec {
        let at = self.outputs.iter().position(|port| port.name == name);
        let at = at.unwrap_or_else(|| {
            self.outputs.push(OutPortSpec {
                name: name.to_owned(),
                schemas: Arc::default(),
                gives_state: true,
            });
            self.outputs.len() - 1
        });
        &mut self.outputs[at]
    }

    /// Declares a port that only the notices of the component come through
    /// (Rule C10). Its name is not in the way of an input: an IN port can have the
    /// same name, and [`super::Record::is_notice`] tells the records of the two apart.
    pub fn notice(&mut self, name: &str) {
        if !self.notices.iter().any(|notice| notice == name) {
            self.notices.push(name.to_owned());
        }
    }

    /// Says that the component cannot be built without this (Rule K4).
    pub fn needs(&mut self, need: Need) {
        if !self.needs.contains(&need) {
            self.needs.push(need);
        }
    }

    /// Says that the component uses this when the definition gives it.
    pub fn accepts(&mut self, need: Need) {
        if !self.accepts.contains(&need) {
            self.accepts.push(need);
        }
    }

    /// No OUT port gives a present state: the component has none.
    pub(super) fn without_present_state(&mut self) {
        for port in &mut self.outputs {
            port.without_present_state();
        }
    }

    /// Checks the names, and the ports that the role can have (Rule K3).
    pub(super) fn check(&self, role: Role) -> Result<()> {
        let has_in =
            !self.inputs.is_empty() || self.has_inputs_of_definition() || !self.notices.is_empty();
        let has_out = !self.outputs.is_empty();
        let (in_allowed, out_allowed) = match role {
            Role::Source => (false, true),
            Role::ContinuousModel => (true, true),
            Role::Reaction => (true, false),
            _ => (false, false),
        };
        let role = role.words();
        if has_in && !in_allowed {
            return Err(Error::permanent(format!("a {role} has no IN port")));
        }
        if has_out && !out_allowed {
            return Err(Error::permanent(format!("a {role} has no OUT port")));
        }
        let names = self.inputs.iter().map(|port| &port.name);
        let names = names.chain(self.outputs.iter().map(|port| &port.name));
        if let Some(name) = names.chain(&self.notices).find(|name| !is_identifier(name)) {
            return Err(Error::permanent(format!("`{name}` is not a port name")));
        }
        for port in &self.outputs {
            let is_row = |schema: &&Schema| matches!(schema, Schema::Row(_));
            if port.schemas.iter().filter(is_row).count() > 1 {
                let name = &port.name;
                return Err(Error::permanent(format!(
                    "`{name}`: all rows of an OUT port have one label"
                )));
            }
        }
        let is_out = |name: &&String| self.outputs.iter().any(|port| port.name == **name);
        let names = self.inputs.iter().map(|port| &port.name);
        if let Some(name) = names.chain(&self.notices).find(is_out) {
            return Err(Error::permanent(format!(
                "`{name}` is an IN port and an OUT port: each port has a name of its own"
            )));
        }
        Ok(())
    }
}

impl ReadInPort for InPort {
    fn name(&self) -> &str {
        &self.name
    }

    fn wanted_labels(&self) -> &[String] {
        &self.labels
    }
}

impl ReadOutPort for OutPortSpec {
    fn gives_state(&self) -> bool {
        self.gives_state
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn schemas(&self) -> &[Schema] {
        &self.schemas
    }
}

impl SetOutPort for OutPortSpec {
    fn set_schemas(&mut self, schemas: impl IntoIterator<Item = Schema>) {
        self.schemas = Arc::new(schemas.into_iter().collect());
    }

    fn forget_schemas(&mut self) {
        let rows = self.schemas.iter().filter_map(|schema| match schema {
            Schema::Row(row) => Some(Schema::row(&row.label)),
            _ => None,
        });
        self.schemas = Arc::new(rows.collect());
    }
}

impl ReadPorts for Ports {
    fn in_ports_for(&self, inputs: &[&str]) -> Result<Vec<InPort>> {
        let declared = |name: &str| self.inputs.iter().find(|port| port.name == name);
        let mut faults = Faults::default();
        for name in inputs {
            let place = format!("inputs.{name}");
            if self.outputs.iter().any(|port| port.name == *name) {
                faults.add(
                    place,
                    format!(
                        "`{name}` is the name of an OUT port of the component; give the input \
                         another port name with `toPort`"
                    ),
                );
            } else if self.inputs_of_definition.is_none() && declared(name).is_none() {
                faults.add(place, format!("the component has no IN port `{name}`"));
            }
        }
        if self.inputs_of_definition.is_some() {
            for port in &self.inputs {
                if !inputs.contains(&port.name()) {
                    let place = port.named_at.clone();
                    faults.add(
                        place.unwrap_or_else(|| format!("ports.{}", port.name)),
                        "the definition gives no input with this name",
                    );
                }
            }
        }
        faults.into_result()?;
        let Some(each) = &self.inputs_of_definition else {
            return Ok(self.inputs.clone());
        };
        let port = |name: &&str| {
            declared(name).cloned().unwrap_or_else(|| InPort {
                name: (*name).to_owned(),
                ..each.clone()
            })
        };
        Ok(inputs.iter().map(port).collect())
    }

    fn in_ports(&self) -> &[InPort] {
        &self.inputs
    }

    fn has_inputs_of_definition(&self) -> bool {
        self.inputs_of_definition.is_some()
    }

    fn out_ports(&self) -> &[OutPortSpec] {
        &self.outputs
    }

    fn notice_ports(&self) -> &[String] {
        &self.notices
    }

    fn needed(&self) -> &[Need] {
        &self.needs
    }

    fn accepted(&self) -> &[Need] {
        &self.accepts
    }
}
