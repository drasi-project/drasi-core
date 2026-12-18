// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Dashboard definitions: one closed schema shared by configured dashboards
//! (declarative and authoritative) and in-memory drafts edited in the browser.
//!
//! Widget `config` is kept as the literal JSON the author wrote, so
//! `configuration()` returns exactly the configured value, and is validated
//! against the closed per-type shape below.

use anyhow::{ensure, Context, Result};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// The browser grid always has twelve columns.
pub(crate) const GRID_COLUMNS: u32 = 12;
pub(crate) const MAX_DASHBOARDS: usize = 256;
pub(crate) const MAX_WIDGETS: usize = 256;
pub(crate) const MAX_GRID_ROWS: u32 = 1_000;
pub(crate) const MAX_NAME_CHARS: usize = 200;
pub(crate) const MAX_FIELD_CHARS: usize = 256;
pub(crate) const MAX_FIELDS: usize = 64;
pub(crate) const MAX_TEMPLATE_BYTES: usize = 65_536;
pub(crate) const MAX_DRAFTS: usize = 256;
/// Draft identities are assigned by the sink and never collide with
/// configured dashboards, which may not use this prefix.
pub(crate) const DRAFT_PREFIX: &str = "draft-";
const DASHBOARD_ID_PATTERN: &str = "^[a-z0-9]([-a-z0-9]{0,61}[a-z0-9])?$";
const WIDGET_ID_PATTERN: &str = "^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$";
const AGGREGATIONS: [&str; 8] = [
    "last", "first", "sum", "avg", "count", "min", "max", "filter",
];
const LAYOUTS: [&str; 2] = ["force", "circular"];
const SORT_ORDERS: [&str; 2] = ["asc", "desc"];

/// A browser widget's presentation type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetType {
    /// Time-series line chart.
    LineChart,
    /// Categorical bar chart.
    BarChart,
    /// Proportional pie chart.
    PieChart,
    /// Sortable row table.
    Table,
    /// Aggregated gauge.
    Gauge,
    /// Aggregated numeric indicator.
    Kpi,
    /// Sanitized, templated rich text.
    Text,
    /// Geographic point presentation.
    Map,
    /// Node-and-edge presentation.
    Graph,
}

/// Optional layout settings; omitted values use the browser defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GridOptions {
    /// Grid row height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_height: Option<u32>,
    /// Widget margin in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<u32>,
}

/// A widget's cell position and size on the twelve-column grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetGrid {
    /// Zero-based column.
    pub x: u32,
    /// Zero-based row.
    pub y: u32,
    /// Width in columns.
    pub w: u32,
    /// Height in rows.
    pub h: u32,
}

/// One authored or draft browser widget.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Widget {
    /// Identity, unique within its dashboard.
    pub id: String,
    /// Presentation type, serialized as `type`.
    #[serde(rename = "type")]
    pub widget_type: WidgetType,
    /// Display title.
    pub title: String,
    /// Position and size within the grid.
    pub grid: WidgetGrid,
    /// The per-type settings, validated by [`Widget::validate`].
    pub config: Value,
}

/// An authoritative authored dashboard or an in-memory browser draft.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Dashboard {
    /// Dashboard identity; the `draft-` prefix is reserved.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Optional grid presentation settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_options: Option<GridOptions>,
    /// Its widgets, each with a unique identity.
    pub widgets: Vec<Widget>,
}

// ------------------------------------------------------------ widget configs

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct LineChart {
    query: String,
    x_field: String,
    y_fields: Vec<String>,
    #[serde(default)]
    max_points: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct BarChart {
    query: String,
    category_field: String,
    value_fields: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct PieChart {
    query: String,
    name_field: String,
    value_field: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct Table {
    query: String,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    sort_by: Option<SortBy>,
}

/// The table's initial row order; the browser can still sort by a column.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SortBy {
    field: String,
    #[serde(default)]
    order: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct Gauge {
    query: String,
    value_field: String,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    aggregation: Option<String>,
    #[serde(default)]
    filter_field: Option<String>,
    #[serde(default)]
    filter_value: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct Kpi {
    query: String,
    value_field: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    aggregation: Option<String>,
    #[serde(default)]
    filter_field: Option<String>,
    #[serde(default)]
    filter_value: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct Text {
    query: String,
    template: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct Map {
    query: String,
    lat_field: String,
    lng_field: String,
    #[serde(default)]
    value_field: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct Graph {
    query: String,
    node_field: String,
    #[serde(default)]
    connects_to_field: Option<String>,
    #[serde(default)]
    node_label_field: Option<String>,
    #[serde(default)]
    connects_to_label_field: Option<String>,
    #[serde(default)]
    node_category_field: Option<String>,
    #[serde(default)]
    connects_to_category_field: Option<String>,
    #[serde(default)]
    edge_label_field: Option<String>,
    #[serde(default)]
    value_field: Option<String>,
    #[serde(default)]
    layout: Option<String>,
}

fn parse<T: DeserializeOwned>(config: &Value) -> Result<T> {
    T::deserialize(config).map_err(anyhow::Error::from)
}

fn text(value: &str, what: &str, max_chars: usize, required: bool) -> Result<()> {
    ensure!(
        !required || !value.trim().is_empty(),
        "{what} must not be empty"
    );
    ensure!(
        value.chars().count() <= max_chars,
        "{what} exceeds {max_chars} characters"
    );
    ensure!(
        !value.chars().any(char::is_control),
        "{what} must not contain control characters"
    );
    Ok(())
}

fn field(value: &str, what: &str) -> Result<()> {
    text(value, what, MAX_FIELD_CHARS, true)
}

fn optional_field(value: Option<&String>, what: &str) -> Result<()> {
    value.map_or(Ok(()), |value| text(value, what, MAX_FIELD_CHARS, false))
}

fn fields(values: &[String], what: &str, required: bool) -> Result<()> {
    ensure!(!required || !values.is_empty(), "{what} must name a field");
    ensure!(
        values.len() <= MAX_FIELDS,
        "{what} names more than {MAX_FIELDS} fields"
    );
    values.iter().try_for_each(|value| field(value, what))
}

fn one_of(value: Option<&String>, allowed: &[&str], what: &str) -> Result<()> {
    if let Some(value) = value {
        ensure!(
            allowed.contains(&value.as_str()),
            "{what} must be one of {allowed:?}"
        );
    }
    Ok(())
}

fn aggregation(
    mode: Option<&String>,
    filter_field: Option<&String>,
    filter_value: Option<&String>,
) -> Result<()> {
    one_of(mode, &AGGREGATIONS, "aggregation")?;
    optional_field(filter_field, "filterField")?;
    optional_field(filter_value, "filterValue")?;
    if mode.is_some_and(|mode| mode == "filter") {
        ensure!(
            filter_field.is_some_and(|field| !field.trim().is_empty()),
            "aggregation filter requires filterField"
        );
    }
    Ok(())
}

fn identifier(value: &str, pattern_ok: impl Fn(&str) -> bool, what: &str) -> Result<()> {
    ensure!(pattern_ok(value), "invalid {what} {value:?}");
    Ok(())
}

/// `^[a-z0-9]([-a-z0-9]{0,61}[a-z0-9])?$`: a Kubernetes-style DNS label.
fn dashboard_id_ok(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
}

/// `^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$`.
fn widget_id_ok(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=128).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

impl Widget {
    /// The output alias this widget reads.
    pub(crate) fn query(&self) -> Option<&str> {
        self.config.get("query").and_then(Value::as_str)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        identifier(&self.id, widget_id_ok, "widget id")?;
        text(&self.title, "widget title", MAX_NAME_CHARS, false)?;
        let grid = self.grid;
        ensure!(
            (1..=GRID_COLUMNS).contains(&grid.w)
                && grid.x < GRID_COLUMNS
                && grid.x + grid.w <= GRID_COLUMNS,
            "widget grid must fit the {GRID_COLUMNS}-column grid (x + w <= {GRID_COLUMNS}, w >= 1)"
        );
        ensure!(
            (1..=MAX_GRID_ROWS).contains(&grid.h) && grid.y <= MAX_GRID_ROWS,
            "widget grid height must be 1..={MAX_GRID_ROWS} and y at most {MAX_GRID_ROWS}"
        );
        ensure!(self.config.is_object(), "widget config must be an object");
        let query = self.query().context("widget config requires query")?;
        field(query, "query")?;
        let config = &self.config;
        match self.widget_type {
            WidgetType::LineChart => {
                let c: LineChart = parse(config)?;
                field(&c.x_field, "xField")?;
                fields(&c.y_fields, "yFields", true)?;
                if let Some(points) = c.max_points {
                    ensure!(
                        (1..=100_000).contains(&points),
                        "maxPoints must be in 1..=100000"
                    );
                }
            }
            WidgetType::BarChart => {
                let c: BarChart = parse(config)?;
                field(&c.category_field, "categoryField")?;
                fields(&c.value_fields, "valueFields", true)?;
            }
            WidgetType::PieChart => {
                let c: PieChart = parse(config)?;
                field(&c.name_field, "nameField")?;
                field(&c.value_field, "valueField")?;
            }
            WidgetType::Table => {
                let c: Table = parse(config)?;
                fields(&c.columns, "columns", false)?;
                if let Some(sort) = &c.sort_by {
                    field(&sort.field, "sortBy.field")?;
                    one_of(sort.order.as_ref(), &SORT_ORDERS, "sortBy.order")?;
                }
            }
            WidgetType::Gauge => {
                let c: Gauge = parse(config)?;
                field(&c.value_field, "valueField")?;
                if let (Some(min), Some(max)) = (c.min, c.max) {
                    ensure!(min < max, "gauge min must be below max");
                }
                aggregation(
                    c.aggregation.as_ref(),
                    c.filter_field.as_ref(),
                    c.filter_value.as_ref(),
                )?;
            }
            WidgetType::Kpi => {
                let c: Kpi = parse(config)?;
                field(&c.value_field, "valueField")?;
                if let Some(label) = &c.label {
                    text(label, "label", MAX_NAME_CHARS, false)?;
                }
                aggregation(
                    c.aggregation.as_ref(),
                    c.filter_field.as_ref(),
                    c.filter_value.as_ref(),
                )?;
            }
            WidgetType::Text => {
                let c: Text = parse(config)?;
                ensure!(
                    c.template.len() <= MAX_TEMPLATE_BYTES,
                    "template exceeds {MAX_TEMPLATE_BYTES} bytes"
                );
            }
            WidgetType::Map => {
                let c: Map = parse(config)?;
                field(&c.lat_field, "latField")?;
                field(&c.lng_field, "lngField")?;
                optional_field(c.value_field.as_ref(), "valueField")?;
            }
            WidgetType::Graph => {
                let c: Graph = parse(config)?;
                field(&c.node_field, "nodeField")?;
                for (value, what) in [
                    (&c.connects_to_field, "connectsToField"),
                    (&c.node_label_field, "nodeLabelField"),
                    (&c.connects_to_label_field, "connectsToLabelField"),
                    (&c.node_category_field, "nodeCategoryField"),
                    (&c.connects_to_category_field, "connectsToCategoryField"),
                    (&c.edge_label_field, "edgeLabelField"),
                    (&c.value_field, "valueField"),
                ] {
                    optional_field(value.as_ref(), what)?;
                }
                one_of(c.layout.as_ref(), &LAYOUTS, "layout")?;
            }
        }
        Ok(())
    }
}

impl Dashboard {
    /// Validates the dashboard on its own; [`Dashboard::check_queries`]
    /// checks its widgets against the sink's outputs.
    pub(crate) fn validate(&self) -> Result<()> {
        identifier(&self.id, dashboard_id_ok, "dashboard id")?;
        text(&self.name, "dashboard name", MAX_NAME_CHARS, true)?;
        if let Some(options) = &self.grid_options {
            if let Some(height) = options.row_height {
                ensure!(
                    (10..=1_000).contains(&height),
                    "gridOptions.rowHeight must be in 10..=1000"
                );
            }
            if let Some(margin) = options.margin {
                ensure!(margin <= 100, "gridOptions.margin must be at most 100");
            }
        }
        ensure!(
            self.widgets.len() <= MAX_WIDGETS,
            "a dashboard has at most {MAX_WIDGETS} widgets"
        );
        let mut ids = BTreeSet::new();
        for widget in &self.widgets {
            widget
                .validate()
                .with_context(|| format!("widget {:?}", widget.id))?;
            ensure!(
                ids.insert(widget.id.as_str()),
                "duplicate widget id {:?}",
                widget.id
            );
        }
        Ok(())
    }

    /// Every widget must read an output this sink receives.
    pub(crate) fn check_queries(&self, aliases: &BTreeSet<&str>) -> Result<()> {
        for widget in &self.widgets {
            let query = widget.query().unwrap_or_default();
            ensure!(
                aliases.contains(query),
                "dashboard {:?} widget {:?} reads query {query:?}, which is not an output of this sink; outputs: {aliases:?}",
                self.id,
                widget.id
            );
        }
        Ok(())
    }
}

/// Validates the configured dashboards: each dashboard, unique identities and
/// the reserved draft prefix.
pub(crate) fn validate_configured(dashboards: &[Dashboard]) -> Result<()> {
    ensure!(
        dashboards.len() <= MAX_DASHBOARDS,
        "at most {MAX_DASHBOARDS} dashboards may be configured"
    );
    let mut ids = BTreeSet::new();
    for dashboard in dashboards {
        dashboard
            .validate()
            .with_context(|| format!("dashboard {:?}", dashboard.id))?;
        ensure!(
            !dashboard.id.starts_with(DRAFT_PREFIX),
            "dashboard id {:?} uses the reserved prefix {DRAFT_PREFIX:?}",
            dashboard.id
        );
        ensure!(
            ids.insert(dashboard.id.as_str()),
            "duplicate dashboard id {:?}",
            dashboard.id
        );
    }
    Ok(())
}

/// The published JSON Schema (draft 7) of the `dashboards` setting. It states
/// the same closed shape [`validate_configured`] enforces; numeric and
/// cross-field rules are checked by the sink as well.
pub(crate) fn schema() -> Value {
    let name = json!({"type": "string", "minLength": 1, "maxLength": MAX_FIELD_CHARS});
    let optional = json!({"type": "string", "maxLength": MAX_FIELD_CHARS});
    let names = json!({"type": "array", "maxItems": MAX_FIELDS, "items": name});
    let aggregation = json!({"enum": AGGREGATIONS});
    let config = |required: &[&str], properties: Value| {
        let mut all = json!({"query": name});
        if let Some(all) = all.as_object_mut() {
            all.extend(properties.as_object().cloned().unwrap_or_default());
        }
        let mut required_fields = vec!["query"];
        required_fields.extend_from_slice(required);
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": required_fields,
            "properties": all,
        })
    };
    let widget = |widget_type: &str, config: Value| {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["id", "type", "title", "grid", "config"],
            "properties": {
                "id": {"type": "string", "pattern": WIDGET_ID_PATTERN},
                "type": {"const": widget_type},
                "title": {"type": "string", "maxLength": MAX_NAME_CHARS},
                "grid": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["x", "y", "w", "h"],
                    "properties": {
                        "x": {"type": "integer", "minimum": 0, "maximum": GRID_COLUMNS - 1},
                        "y": {"type": "integer", "minimum": 0, "maximum": MAX_GRID_ROWS},
                        "w": {"type": "integer", "minimum": 1, "maximum": GRID_COLUMNS},
                        "h": {"type": "integer", "minimum": 1, "maximum": MAX_GRID_ROWS},
                    },
                },
                "config": config,
            },
        })
    };
    let aggregated = json!({
        "aggregation": aggregation,
        "filterField": optional,
        "filterValue": optional,
    });
    let with = |base: Value, extra: &Value| {
        let mut base = base;
        if let Some(base) = base.as_object_mut() {
            base.extend(extra.as_object().cloned().unwrap_or_default());
        }
        base
    };
    let widgets = vec![
        widget(
            "line_chart",
            config(
                &["xField", "yFields"],
                json!({"xField": name, "yFields": names, "maxPoints": {"type": "integer", "minimum": 1, "maximum": 100_000}}),
            ),
        ),
        widget(
            "bar_chart",
            config(
                &["categoryField", "valueFields"],
                json!({"categoryField": name, "valueFields": names}),
            ),
        ),
        widget(
            "pie_chart",
            config(
                &["nameField", "valueField"],
                json!({"nameField": name, "valueField": name}),
            ),
        ),
        widget(
            "table",
            config(
                &[],
                json!({
                    "columns": names,
                    "sortBy": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["field"],
                        "properties": {"field": name, "order": {"enum": SORT_ORDERS}},
                    },
                }),
            ),
        ),
        widget(
            "gauge",
            config(
                &["valueField"],
                with(
                    json!({"valueField": name, "min": {"type": "number"}, "max": {"type": "number"}}),
                    &aggregated,
                ),
            ),
        ),
        widget(
            "kpi",
            config(
                &["valueField"],
                with(
                    json!({"valueField": name, "label": {"type": "string", "maxLength": MAX_NAME_CHARS}}),
                    &aggregated,
                ),
            ),
        ),
        widget(
            "text",
            config(
                &["template"],
                json!({"template": {"type": "string", "maxLength": MAX_TEMPLATE_BYTES}}),
            ),
        ),
        widget(
            "map",
            config(
                &["latField", "lngField"],
                json!({"latField": name, "lngField": name, "valueField": optional}),
            ),
        ),
        widget(
            "graph",
            config(
                &["nodeField"],
                json!({
                    "nodeField": name,
                    "connectsToField": optional,
                    "nodeLabelField": optional,
                    "connectsToLabelField": optional,
                    "nodeCategoryField": optional,
                    "connectsToCategoryField": optional,
                    "edgeLabelField": optional,
                    "valueField": optional,
                    "layout": {"enum": LAYOUTS},
                }),
            ),
        ),
    ];
    json!({
        "type": "array",
        "maxItems": MAX_DASHBOARDS,
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["id", "name", "widgets"],
            "properties": {
                "id": {"type": "string", "pattern": DASHBOARD_ID_PATTERN},
                "name": {"type": "string", "minLength": 1, "maxLength": MAX_NAME_CHARS},
                "gridOptions": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "rowHeight": {"type": "integer", "minimum": 10, "maximum": 1000},
                        "margin": {"type": "integer", "minimum": 0, "maximum": 100},
                    },
                },
                "widgets": {"type": "array", "maxItems": MAX_WIDGETS, "items": {"oneOf": widgets}},
            },
        },
    })
}

// ------------------------------------------------------------------ drafts

/// A dashboard edited in the browser. Drafts live only in this sink's memory:
/// they survive Pause and restart updates of the same object and are lost
/// when the Worker restarts or the Reaction is recreated.
#[derive(Clone, Debug)]
pub(crate) struct Draft {
    pub(crate) dashboard: Dashboard,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

/// A draft body from the browser: a dashboard without its identity.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DraftBody {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) grid_options: Option<GridOptions>,
    pub(crate) widgets: Vec<Widget>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DraftError {
    Disabled,
    Full(usize),
    NotFound,
}

impl std::fmt::Display for DraftError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => {
                formatter.write_str("draft dashboards are disabled (maxDraftDashboards is 0)")
            }
            Self::Full(max) => write!(
                formatter,
                "at most {max} draft dashboards may exist; delete one first"
            ),
            Self::NotFound => formatter.write_str("no such draft dashboard"),
        }
    }
}

impl std::error::Error for DraftError {}

#[derive(Default)]
pub(crate) struct Drafts(Mutex<BTreeMap<String, Draft>>);

impl Drafts {
    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Draft>> {
        // Every mutation inserts or removes a complete, validated draft.
        self.0.lock_recover()
    }

    pub(crate) fn list(&self) -> Vec<Draft> {
        self.entries().values().cloned().collect()
    }

    pub(crate) fn get(&self, id: &str) -> Option<Draft> {
        self.entries().get(id).cloned()
    }

    fn now() -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    /// Creates a draft under a fresh identity. `body` is already validated.
    pub(crate) fn create(&self, body: DraftBody, max: usize) -> Result<Draft, DraftError> {
        if max == 0 {
            return Err(DraftError::Disabled);
        }
        let mut entries = self.entries();
        if entries.len() >= max {
            return Err(DraftError::Full(max));
        }
        let id = loop {
            let candidate = format!(
                "{DRAFT_PREFIX}{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            );
            if !entries.contains_key(&candidate) {
                break candidate;
            }
        };
        let now = Self::now();
        let draft = Draft {
            dashboard: body.into_dashboard(id.clone()),
            created_at: now.clone(),
            updated_at: now,
        };
        entries.insert(id, draft.clone());
        Ok(draft)
    }

    pub(crate) fn update(
        &self,
        id: &str,
        body: DraftBody,
        max: usize,
    ) -> Result<Draft, DraftError> {
        if max == 0 {
            return Err(DraftError::Disabled);
        }
        let mut entries = self.entries();
        let draft = entries.get_mut(id).ok_or(DraftError::NotFound)?;
        draft.dashboard = body.into_dashboard(id.to_owned());
        draft.updated_at = Self::now();
        Ok(draft.clone())
    }

    pub(crate) fn delete(&self, id: &str) -> Result<(), DraftError> {
        self.entries()
            .remove(id)
            .map(|_| ())
            .ok_or(DraftError::NotFound)
    }
}

impl DraftBody {
    pub(crate) fn into_dashboard(self, id: String) -> Dashboard {
        Dashboard {
            id,
            name: self.name,
            grid_options: self.grid_options,
            widgets: self.widgets,
        }
    }

    /// Validates the body as the dashboard it would become.
    pub(crate) fn validate(&self, aliases: &BTreeSet<&str>) -> Result<()> {
        let dashboard = Dashboard {
            id: format!("{DRAFT_PREFIX}validation"),
            name: self.name.clone(),
            grid_options: self.grid_options.clone(),
            widgets: self.widgets.clone(),
        };
        dashboard.validate()?;
        dashboard.check_queries(aliases)
    }
}
