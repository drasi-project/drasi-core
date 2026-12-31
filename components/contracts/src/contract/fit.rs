// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Rule C3: a record has the form that its OUT port promises.

use drasi_core_types::{
    data_value::DataValue,
    models::ElementValue,
    schema::{PropertySchema, PropertyType},
};

use super::{graph_side::ReadOutPort, Change, Item, OutPortSpec, PushError, Schema, Value};

impl OutPortSpec {
    /// Checks a record against what the port carries (Rule C3). The graph does it
    /// at each push of a source and of a step, and so does the stand-in for the
    /// graph in tests. A port that declares no schema takes everything.
    ///
    /// The item of a change, and the item as it was before, must be of a kind and
    /// a label that the port declares. For a node with several labels, that is each
    /// of them. A property that the schema gives a type must have it. A property
    /// that is missing or null fits, and so does one that the schema does not name:
    /// a schema has no word for a property that must be there.
    ///
    /// # Errors
    ///
    /// Returns [`PushError::DoesNotFit`] for the first item that does not fit, with
    /// its id as the place.
    pub fn check(&self, changes: &[Change]) -> Result<(), PushError> {
        if self.schemas().is_empty() {
            return Ok(());
        }
        let items = changes
            .iter()
            .flat_map(|change| change.item().into_iter().chain(change.before()));
        for item in items {
            self.check_item(item)
                .map_err(|reason| PushError::DoesNotFit {
                    place: item.id().to_owned(),
                    reason: format!("`{}` {reason}", self.name()),
                })?;
        }
        Ok(())
    }

    fn check_item(&self, item: &Item) -> Result<(), String> {
        match item {
            Item::Node(node) => node.labels().try_for_each(|label| {
                let forms = self.forms(|schema| match schema {
                    Schema::Node(node) if node.label == label => Some(&node.properties),
                    _ => None,
                });
                fits_one(forms, item, || format!("has no node `{label}`"))
            }),
            Item::Relation(relation) => {
                let label = relation.label();
                let forms = self.forms(|schema| match schema {
                    Schema::Relation(relation) if relation.label == label => {
                        Some(&relation.properties)
                    }
                    _ => None,
                });
                fits_one(forms, item, || format!("has no relation `{label}`"))
            }
            Item::Row(_) => {
                let forms = self.forms(|schema| match schema {
                    Schema::Row(row) => Some(&row.properties),
                    _ => None,
                });
                fits_one(forms, item, || "has no rows".to_owned())
            }
        }
    }

    /// The properties of each schema that `about` picks.
    fn forms<'a>(
        &'a self,
        about: impl Fn(&'a Schema) -> Option<&'a Vec<PropertySchema>>,
    ) -> impl Iterator<Item = &'a Vec<PropertySchema>> {
        self.schemas().iter().filter_map(about)
    }
}

/// The item must have the types of one of the forms.
fn fits_one<'a>(
    forms: impl Iterator<Item = &'a Vec<PropertySchema>>,
    item: &Item,
    no_form: impl FnOnce() -> String,
) -> Result<(), String> {
    let mut wrong = None;
    for form in forms {
        match form.iter().find(|property| !has_type(property, item)) {
            None => return Ok(()),
            found => wrong = wrong.or(found),
        }
    }
    Err(wrong.map_or_else(no_form, |property| {
        let name = &property.name;
        let wanted = property.data_type.as_ref().map(wanted);
        let came = item.properties().get(name).map_or("nothing", came);
        format!(
            "wants {} as `{name}`, and got {came}",
            wanted.unwrap_or("anything")
        )
    }))
}

fn wanted(data_type: &PropertyType) -> &'static str {
    match data_type {
        PropertyType::String => "a text",
        PropertyType::Boolean => "true or false",
        PropertyType::Integer => "a whole number",
        PropertyType::Float => "a number",
        PropertyType::Timestamp => "a date or time",
        PropertyType::Json => "any value",
    }
}

fn came(value: &Value) -> &'static str {
    match value.as_ref() {
        ElementValue::Null => "null",
        ElementValue::Bool(_) => "true or false",
        ElementValue::Integer(_) => "a whole number",
        ElementValue::Float(_) => "a number with a fraction",
        ElementValue::String(_) => "a text",
        ElementValue::List(_) => "a list",
        ElementValue::Object(_) => "an object",
        ElementValue::LocalDateTime(_) | ElementValue::ZonedDateTime(_) => "a date and time",
        ElementValue::Typed(value) => match value.as_data_value() {
            DataValue::Unsigned(_) => "a whole number",
            DataValue::Date(_) => "a date",
            DataValue::LocalTime(_) | DataValue::ZonedTime(..) => "a time",
            DataValue::LocalDateTime(_) | DataValue::ZonedDateTime(..) => "a date and time",
            DataValue::Duration { .. } => "a duration",
            _ => "a value of the query engine",
        },
    }
}

fn has_type(property: &PropertySchema, item: &Item) -> bool {
    let value = item.properties().get(&property.name);
    let (Some(value), Some(data_type)) = (value, &property.data_type) else {
        return true;
    };
    let value = value.as_ref();
    let typed = match value {
        ElementValue::Typed(value) => Some(value.as_data_value()),
        _ => None,
    };
    let is_integer =
        matches!(value, ElementValue::Integer(_)) || matches!(typed, Some(DataValue::Unsigned(_)));
    match (data_type, value) {
        (_, ElementValue::Null) | (PropertyType::Json, _) => true,
        (PropertyType::String, value) => matches!(value, ElementValue::String(_)),
        (PropertyType::Boolean, value) => matches!(value, ElementValue::Bool(_)),
        (PropertyType::Integer, _) => is_integer,
        // An integer is a number that a reader of a float can take.
        (PropertyType::Float, value) => is_integer || matches!(value, ElementValue::Float(_)),
        (PropertyType::Timestamp, value) => {
            matches!(
                value,
                ElementValue::LocalDateTime(_) | ElementValue::ZonedDateTime(_)
            ) || matches!(
                typed,
                Some(
                    DataValue::Date(_)
                        | DataValue::LocalTime(_)
                        | DataValue::ZonedTime(..)
                        | DataValue::LocalDateTime(_)
                        | DataValue::ZonedDateTime(..)
                )
            )
        }
    }
}
