// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The generator: published configuration schemas to the Rust source of
//! their settings structs, and the file that holds it.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, ensure, Context, Result};
use drasi_contracts::ComponentRole;
use serde_json::Value;

use crate::config::{
    PublishedDetails, PublishedField, PublishedFieldDetails, PublishedSchema, ValueType,
};

/// The first line of the generated part of a settings file. Comment lines
/// above it are the plugin's own and are kept.
const MARKER: &str =
    "// @generated from this plugin's configuration schemas by `drasi_plugin_sdk::settings::check`.";
const DIGEST: &str = "// Digest: ";

/// One kind to generate a settings struct for.
pub(super) struct Kind<'a> {
    pub(super) name: &'a str,
    pub(super) version: &'a str,
    pub(super) role: ComponentRole,
    pub(super) schema: &'a PublishedSchema,
    pub(super) details: &'a PublishedDetails,
}

/// Returns the settings file's generated part for `kinds`: the marker, the
/// digest of what follows, and the source. Kinds of other roles than
/// source, continuous model and reaction are left out.
pub(super) fn source(kinds: &[Kind<'_>]) -> Result<String> {
    let mut module = Module::default();
    // The names the generated file itself uses.
    module.names.extend(
        [
            "Default",
            "Entry",
            "From",
            "Option",
            "Result",
            "Self",
            "Serialize",
            "Serializer",
            "String",
            "Vec",
            "Writer",
        ]
        .map(str::to_owned),
    );
    let kinds: Vec<_> = kinds
        .iter()
        .filter(|kind| builder(kind.role).is_some())
        .collect();
    let mut tops = Vec::new();
    for kind in &kinds {
        let several = kinds.iter().filter(|other| other.name == kind.name).count() > 1;
        let mut name = type_name(kind.name, kind.role)?;
        if several {
            name.push('V');
            name.push_str(&pascal(kind.version));
        }
        ensure!(
            !name.is_empty() && !name.starts_with(|first: char| first.is_ascii_digit()),
            "kind `{}` gives no Rust type name",
            kind.name
        );
        let name = module.claim(&name, &name)?;
        let top = Top {
            kind: kind.name.to_owned(),
            version: kind.version.to_owned(),
            role: kind.role,
        };
        tops.push(format!(
            "//! - [`{name}`]: `{}`, a {}",
            kind.name,
            role_words(kind.role)
        ));
        let doc = top_doc(&top);
        module.structure(
            &name,
            &name,
            doc,
            kind.schema,
            &kind.details.fields,
            Some(top),
        )?;
    }

    let mut body = String::new();
    if module.items.is_empty() {
        body.push_str(
            "//! This plugin has no source, continuous model or reaction kind, so it has no\n\
             //! settings structs.\n",
        );
    } else {
        body.push_str(
            "//! The settings of this plugin's kinds as Rust structs, for DrasiLib's builder\n\
             //! (`with_source`, `with_continuous_model`, `with_reaction`).\n//!\n",
        );
        for top in tops {
            body.push_str(&top);
            body.push('\n');
        }
        body.push_str(
            "\nuse drasi_plugin_sdk::contracts::definition::Entry;\n\
             use drasi_plugin_sdk::settings::serde::{Serialize, Serializer};\n\
             use drasi_plugin_sdk::settings::Writer;\n",
        );
        for item in &module.items {
            body.push('\n');
            match item {
                Item::Struct(structure) => structure.emit(&mut body)?,
                Item::Enum(values) => values.emit(&mut body)?,
            }
        }
    }
    Ok(format!(
        "{MARKER}\n\
         // Do not edit: change the schema, then run this crate's tests, which rewrite the file.\n\
         {DIGEST}{:016x}\n\n{body}",
        digest(&body)
    ))
}

/// Leaves the file at `path` alone when it holds `source`, and otherwise
/// writes it and fails.
pub(super) fn keep_current(source: &str, path: &Path) -> Result<()> {
    let existing = match std::fs::read_to_string(path) {
        Ok(existing) => existing.replace("\r\n", "\n"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };
    let (preamble, generated) = match existing.find(MARKER) {
        Some(start) => existing.split_at(start),
        None => {
            ensure!(
                existing
                    .lines()
                    .all(|line| line.trim().is_empty() || line.starts_with("//")),
                "{} is not a generated settings file; settings structs are generated into an \
                 empty file, or one that holds only a comment header",
                path.display()
            );
            (existing.as_str(), "")
        }
    };
    // With rustfmt the whole text is compared. Without it, only the digest
    // of the unformatted source, which a current file carries too.
    let formatted = format(source, path)?;
    let current = match &formatted {
        Some(formatted) => generated == formatted,
        None => digest_line(generated).is_some() && digest_line(generated) == digest_line(source),
    };
    if current {
        return Ok(());
    }
    let mut text = preamble.to_owned();
    if !text.is_empty() && !text.ends_with("\n\n") {
        text.push_str(if text.ends_with('\n') { "\n" } else { "\n\n" });
    }
    text.push_str(formatted.as_deref().unwrap_or(source));
    std::fs::write(path, text).with_context(|| format!("write {}", path.display()))?;
    bail!(
        "{} was out of date with the plugin's configuration schemas and has been rewritten{}; \
         run the tests again and commit it",
        path.display(),
        if formatted.is_some() {
            ""
        } else {
            " (unformatted: rustfmt is not installed)"
        }
    )
}

fn digest_line(text: &str) -> Option<&str> {
    text.lines().find_map(|line| line.strip_prefix(DIGEST))
}

/// FNV-1a, which gives the same digest on every platform and compiler.
fn digest(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Formats `source` as `cargo fmt` formats the file at `path`, or returns
/// `None` when rustfmt is not installed.
fn format(source: &str, path: &Path) -> Result<Option<String>> {
    let mut rustfmt = Command::new("rustfmt");
    rustfmt
        .args(["--edition", "2021"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // rustfmt reads its configuration from the directory it runs in.
    if let Some(directory) = path.parent().filter(|directory| directory.is_dir()) {
        rustfmt.current_dir(directory);
    }
    let mut child = match rustfmt.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("run rustfmt"),
    };
    // rustfmt reads all of its input before it writes.
    if let Some(mut input) = child.stdin.take() {
        input
            .write_all(source.as_bytes())
            .context("write to rustfmt")?;
    }
    let output = child.wait_with_output().context("wait for rustfmt")?;
    let errors = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() && errors.contains("is not installed") {
        return Ok(None);
    }
    ensure!(
        output.status.success(),
        "rustfmt refused the generated settings: {errors}"
    );
    Ok(Some(
        String::from_utf8(output.stdout)
            .context("read rustfmt's output")?
            .replace("\r\n", "\n"),
    ))
}

/// The kind a top-level struct is the settings of.
struct Top {
    kind: String,
    version: String,
    role: ComponentRole,
}

/// The types generated so far, in the order they are written.
#[derive(Default)]
struct Module {
    names: BTreeSet<String>,
    items: Vec<Item>,
}

enum Item {
    Struct(Structure),
    Enum(Values),
}

struct Structure {
    name: String,
    doc: Vec<String>,
    members: Vec<Member>,
    top: Option<Top>,
}

struct Member {
    key: String,
    ident: String,
    doc: Vec<String>,
    shape: Shape,
    presence: Presence,
}

/// An enum of a setting's allowed values: its variants and their values.
struct Values {
    name: String,
    doc: String,
    variants: Vec<(String, String)>,
}

enum Shape {
    Bool,
    Int(Int),
    Text,
    Enum(String, Vec<(String, String)>),
    Struct(String),
    List(Box<Shape>),
    Map(Box<Shape>),
    Json,
}

#[derive(Clone, Copy)]
enum Int {
    U16,
    U32,
    U64,
    I64,
}

enum Presence {
    Required,
    Default(DefaultValue),
    Optional,
}

enum DefaultValue {
    Bool(bool),
    Int(String),
    Text(String),
    Variant(String),
    EmptyList,
    EmptyMap,
}

impl Module {
    /// Reserves `short`, or `long` when `short` is taken.
    fn claim(&mut self, short: &str, long: &str) -> Result<String> {
        for name in [short, long] {
            if self.names.insert(name.to_owned()) {
                return Ok(name.to_owned());
            }
        }
        bail!("two settings types would both be named `{long}`")
    }

    /// Adds the struct `name` of `schema`'s fields, then the types of its
    /// members. `top` is the name of the kind's struct.
    fn structure(
        &mut self,
        top: &str,
        name: &str,
        doc: Vec<String>,
        schema: &PublishedSchema,
        details: &std::collections::BTreeMap<String, PublishedFieldDetails>,
        kind: Option<Top>,
    ) -> Result<()> {
        let place = self.items.len();
        let none = PublishedFieldDetails::default();
        let mut members = Vec::new();
        let mut idents = BTreeSet::new();
        for (key, field) in &schema.fields {
            if field.derived_setting().is_some() {
                continue;
            }
            let details = details.get(key).unwrap_or(&none);
            let ident = snake(key);
            ensure!(
                !ident.is_empty() && idents.insert(ident.clone()),
                "setting `{key}` of `{name}` gives no Rust field name of its own"
            );
            let shape = self.shape(top, name, key, "", field, details)?;
            let presence = presence(field, details, &shape);
            members.push(Member {
                doc: member_doc(field, details, &presence),
                key: key.clone(),
                ident: field_ident(&ident),
                shape,
                presence,
            });
        }
        self.items.insert(
            place,
            Item::Struct(Structure {
                name: name.to_owned(),
                doc,
                members,
                top: kind,
            }),
        );
        Ok(())
    }

    /// The Rust type of a setting, adding the types it needs.
    fn shape(
        &mut self,
        top: &str,
        parent: &str,
        key: &str,
        suffix: &str,
        field: &PublishedField,
        details: &PublishedFieldDetails,
    ) -> Result<Shape> {
        let none = PublishedFieldDetails::default();
        let part = format!("{}{suffix}", pascal(key));
        Ok(match field.value_type {
            ValueType::Boolean => Shape::Bool,
            ValueType::Integer => Shape::Int(Int::of(details)),
            ValueType::String => match variants(&details.allowed_values) {
                Some(variants) if !field.secret => {
                    let name = self.claim(&format!("{top}{part}"), &format!("{parent}{part}"))?;
                    self.items.push(Item::Enum(Values {
                        name: name.clone(),
                        doc: format!("The values of the `{key}` setting."),
                        variants: variants.clone(),
                    }));
                    Shape::Enum(name, variants)
                }
                _ => Shape::Text,
            },
            ValueType::ComponentId | ValueType::ComponentName => Shape::Text,
            ValueType::Object => match (&field.properties, &field.items) {
                (Some(members), _) => {
                    let name = self.claim(&format!("{top}{part}"), &format!("{parent}{part}"))?;
                    let what = match suffix {
                        "" => "The",
                        _ if suffix.ends_with("Item") => "An item of the",
                        _ => "A value of the",
                    };
                    let doc = vec![format!("{what} `{key}` setting of [`{parent}`].")];
                    self.structure(top, &name, doc, members, &details.fields, None)?;
                    Shape::Struct(name)
                }
                (None, Some(value)) => Shape::Map(Box::new(self.shape(
                    top,
                    parent,
                    key,
                    &format!("{suffix}Value"),
                    value,
                    details.items.as_deref().unwrap_or(&none),
                )?)),
                (None, None) => Shape::Json,
            },
            ValueType::Array => Shape::List(Box::new(match &field.items {
                Some(item) => self.shape(
                    top,
                    parent,
                    key,
                    &format!("{suffix}Item"),
                    item,
                    details.items.as_deref().unwrap_or(&none),
                )?,
                None => Shape::Json,
            })),
            ValueType::Json => Shape::Json,
        })
    }
}

impl Int {
    /// The narrowest of the generated integer types that holds the range.
    fn of(details: &PublishedFieldDetails) -> Self {
        if details.minimum.is_none_or(|minimum| minimum < 0) {
            return Self::I64;
        }
        match details.maximum {
            Some(maximum) if maximum <= u64::from(u16::MAX) => Self::U16,
            Some(maximum) if maximum <= u64::from(u32::MAX) => Self::U32,
            _ => Self::U64,
        }
    }

    fn holds(self, number: &serde_json::Number) -> bool {
        match self {
            Self::U16 => number
                .as_u64()
                .is_some_and(|value| u16::try_from(value).is_ok()),
            Self::U32 => number
                .as_u64()
                .is_some_and(|value| u32::try_from(value).is_ok()),
            Self::U64 => number.is_u64(),
            Self::I64 => number.is_i64(),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::I64 => "i64",
        }
    }
}

impl Shape {
    fn rust(&self) -> String {
        match self {
            Self::Bool => "bool".into(),
            Self::Int(int) => int.name().into(),
            Self::Text => "String".into(),
            Self::Enum(name, _) | Self::Struct(name) => name.clone(),
            Self::List(item) => format!("Vec<{}>", item.rust()),
            Self::Map(value) => format!("std::collections::BTreeMap<String, {}>", value.rust()),
            Self::Json => "drasi_plugin_sdk::settings::Value".into(),
        }
    }
}

impl DefaultValue {
    /// The expression of the default value.
    fn rust(&self) -> String {
        match self {
            Self::Bool(value) => value.to_string(),
            Self::Int(value) => value.clone(),
            Self::Text(value) if value.is_empty() => "String::new()".into(),
            Self::Text(value) => format!("String::from({value:?})"),
            Self::Variant(path) => path.clone(),
            Self::EmptyList => "Vec::new()".into(),
            Self::EmptyMap => "std::collections::BTreeMap::new()".into(),
        }
    }

    /// Whether the default is the type's own `Default`.
    fn plain(&self) -> bool {
        match self {
            Self::Bool(value) => !value,
            Self::Int(value) => value == "0",
            Self::Text(value) => value.is_empty(),
            Self::Variant(_) => false,
            Self::EmptyList | Self::EmptyMap => true,
        }
    }
}

/// How a setting is present in its struct: required, with the default the
/// schema gives when the field's type can hold it, or else optional.
fn presence(field: &PublishedField, details: &PublishedFieldDetails, shape: &Shape) -> Presence {
    if field.required {
        return Presence::Required;
    }
    if field.secret {
        return Presence::Optional;
    }
    let default = match (shape, &details.default) {
        (Shape::Bool, Some(Value::Bool(value))) => DefaultValue::Bool(*value),
        (Shape::Int(int), Some(Value::Number(value))) if int.holds(value) => {
            DefaultValue::Int(value.to_string())
        }
        (Shape::Text, Some(Value::String(value))) => DefaultValue::Text(value.clone()),
        (Shape::Enum(name, variants), Some(Value::String(value))) => {
            match variants.iter().find(|(_, allowed)| allowed == value) {
                Some((variant, _)) => DefaultValue::Variant(format!("{name}::{variant}")),
                None => return Presence::Optional,
            }
        }
        (Shape::List(_), Some(Value::Array(value))) if value.is_empty() => DefaultValue::EmptyList,
        (Shape::Map(_), Some(Value::Object(value))) if value.is_empty() => DefaultValue::EmptyMap,
        _ => return Presence::Optional,
    };
    Presence::Default(default)
}

/// The variants of an enum of `allowed`, when every value is text that
/// gives a variant name of its own.
fn variants(allowed: &[Value]) -> Option<Vec<(String, String)>> {
    if allowed.is_empty() {
        return None;
    }
    let mut names = BTreeSet::new();
    allowed
        .iter()
        .map(|value| {
            let value = value.as_str()?;
            let name = pascal(value);
            let named = name.starts_with(|first: char| first.is_ascii_alphabetic())
                && name != "Self"
                && names.insert(name.clone());
            named.then(|| (name, value.to_owned()))
        })
        .collect()
}

fn top_doc(top: &Top) -> Vec<String> {
    let mut doc = wrap(&format!(
        "The settings of a {} of kind `{}`, version {}, for DrasiLib's `{}`.",
        role_words(top.role),
        top.kind,
        top.version,
        builder(top.role).unwrap_or_default()
    ));
    doc.push(String::new());
    doc.extend(wrap(
        "A field left at its default is not written, so the plugin's default applies. `entry()` \
         gives the entry, for what has no field here: a reference such as `${param:name}` in a \
         setting that is not text, the component's store, or whether it starts.",
    ));
    doc
}

fn member_doc(
    field: &PublishedField,
    details: &PublishedFieldDetails,
    presence: &Presence,
) -> Vec<String> {
    let mut doc = wrap(&escape(&details.description));
    let mut notes = Vec::new();
    if doc.is_empty() {
        notes.push("A setting the plugin does not describe.".to_owned());
    }
    if details.deprecated {
        notes.push("Deprecated.".to_owned());
    }
    if field.secret {
        notes.push("A secret: write a reference, such as `${secret:name}`.".to_owned());
    }
    match (&details.default_description, &details.default, presence) {
        (Some(description), _, _) => notes.push(format!("Default: {}.", escape(description))),
        (None, Some(default), Presence::Default(_) | Presence::Optional) => {
            let default = default.to_string();
            if default.len() <= 60 && !default.contains('`') {
                notes.push(format!("Default: `{default}`."));
            }
        }
        _ => {}
    }
    if !notes.is_empty() {
        if !doc.is_empty() {
            doc.push(String::new());
        }
        doc.extend(wrap(&notes.join(" ")));
    }
    doc
}

impl Structure {
    fn emit(&self, out: &mut String) -> std::fmt::Result {
        let required: Vec<_> = self
            .members
            .iter()
            .filter(|member| matches!(member.presence, Presence::Required))
            .collect();
        let derived = required.is_empty()
            && self.members.iter().all(|member| match &member.presence {
                Presence::Default(default) => default.plain(),
                _ => true,
            });
        let name = &self.name;

        docs(out, "", &self.doc)?;
        let derives = if derived { ", Default" } else { "" };
        writeln!(out, "#[derive(Debug, Clone, PartialEq{derives})]")?;
        writeln!(out, "pub struct {name} {{")?;
        for member in &self.members {
            docs(out, "    ", &member.doc)?;
            let shape = member.shape.rust();
            match member.presence {
                Presence::Optional => writeln!(out, "    pub {}: Option<{shape}>,", member.ident)?,
                _ => writeln!(out, "    pub {}: {shape},", member.ident)?,
            }
        }
        writeln!(out, "}}")?;

        if !required.is_empty() || self.top.is_some() {
            writeln!(out, "\nimpl {name} {{")?;
            if let Some(top) = &self.top {
                writeln!(out, "    /// The kind these settings are of.")?;
                writeln!(out, "    pub const KIND: &str = {:?};", top.kind)?;
                writeln!(
                    out,
                    "    /// The version of the kind this struct was generated from."
                )?;
                writeln!(out, "    pub const VERSION: &str = {:?};\n", top.version)?;
            }
            if !required.is_empty() {
                writeln!(
                    out,
                    "    /// Returns the settings with the required ones as given and the others at\n    \
                     /// their defaults."
                )?;
                if required.len() > 7 {
                    writeln!(out, "    #[allow(clippy::too_many_arguments)]")?;
                }
                writeln!(out, "    pub fn new(")?;
                for member in &required {
                    let shape = match member.shape {
                        Shape::Text => "impl Into<String>".to_owned(),
                        _ => member.shape.rust(),
                    };
                    writeln!(out, "        {}: {shape},", member.ident)?;
                }
                writeln!(out, "    ) -> Self {{")?;
                self.literal(out, "        ")?;
                writeln!(out, "    }}")?;
            }
            if let Some(top) = &self.top {
                if !required.is_empty() {
                    writeln!(out)?;
                }
                writeln!(
                    out,
                    "    /// Returns the entry of these settings, to set what has no field here:\n    \
                     /// `setting(key, value)` for a reference, `state_store` or `auto_start`.\n    \
                     pub fn entry(self) -> Entry {{\n        \
                     Entry::kind(Self::KIND).version(Self::VERSION).config(self)\n    }}"
                )?;
                if top.role != ComponentRole::Source {
                    writeln!(
                        out,
                        "\n    /// Returns the entry of these settings with the input `producer`: a\n    \
                         /// producer's name, or `name.port`. Add further inputs to the entry.\n    \
                         pub fn input(self, producer: impl Into<String>) -> Entry {{\n        \
                         self.entry().input(producer)\n    }}"
                    )?;
                }
            }
            writeln!(out, "}}")?;
        }

        if required.is_empty() && !derived {
            writeln!(out, "\nimpl Default for {name} {{")?;
            writeln!(out, "    fn default() -> Self {{")?;
            self.literal(out, "        ")?;
            writeln!(out, "    }}\n}}")?;
        }

        writeln!(out, "\nimpl Serialize for {name} {{")?;
        writeln!(
            out,
            "    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {{"
        )?;
        let mutable = if self.members.is_empty() { "" } else { "mut " };
        writeln!(
            out,
            "        let {mutable}settings = Writer::new(serializer)?;"
        )?;
        for member in &self.members {
            let (key, ident) = (&member.key, &member.ident);
            match &member.presence {
                Presence::Required => {
                    writeln!(out, "        settings.required({key:?}, &self.{ident})?;")?;
                }
                Presence::Optional => {
                    writeln!(out, "        settings.optional({key:?}, &self.{ident})?;")?;
                }
                Presence::Default(DefaultValue::EmptyList | DefaultValue::EmptyMap) => writeln!(
                    out,
                    "        if !self.{ident}.is_empty() {{\n            \
                     settings.required({key:?}, &self.{ident})?;\n        }}"
                )?,
                Presence::Default(DefaultValue::Text(default)) => writeln!(
                    out,
                    "        settings.unless({key:?}, self.{ident}.as_str(), {default:?})?;"
                )?,
                Presence::Default(default) => writeln!(
                    out,
                    "        settings.unless({key:?}, &self.{ident}, &{})?;",
                    default.rust()
                )?,
            }
        }
        writeln!(out, "        settings.end()\n    }}\n}}")?;

        if self.top.is_some() {
            writeln!(
                out,
                "\nimpl From<{name}> for Entry {{\n    \
                 fn from(settings: {name}) -> Self {{\n        settings.entry()\n    }}\n}}"
            )?;
        }
        Ok(())
    }

    /// The struct with its required members from the parameters of `new`
    /// and the others at their defaults.
    fn literal(&self, out: &mut String, indent: &str) -> std::fmt::Result {
        writeln!(out, "{indent}Self {{")?;
        for member in &self.members {
            let ident = &member.ident;
            match (&member.presence, &member.shape) {
                (Presence::Required, Shape::Text) => {
                    writeln!(out, "{indent}    {ident}: {ident}.into(),")?;
                }
                (Presence::Required, _) => writeln!(out, "{indent}    {ident},")?,
                (Presence::Default(default), _) => {
                    writeln!(out, "{indent}    {ident}: {},", default.rust())?;
                }
                (Presence::Optional, _) => writeln!(out, "{indent}    {ident}: None,")?,
            }
        }
        writeln!(out, "{indent}}}")
    }
}

impl Values {
    fn emit(&self, out: &mut String) -> std::fmt::Result {
        let name = &self.name;
        writeln!(out, "/// {}", self.doc)?;
        writeln!(out, "#[derive(Debug, Clone, Copy, PartialEq, Eq)]")?;
        writeln!(out, "#[allow(clippy::enum_variant_names)]")?;
        writeln!(out, "pub enum {name} {{")?;
        for (variant, value) in &self.variants {
            writeln!(out, "    /// `{value}`")?;
            writeln!(out, "    {variant},")?;
        }
        writeln!(out, "}}\n\nimpl {name} {{")?;
        writeln!(out, "    /// Returns the value as the setting spells it.")?;
        writeln!(
            out,
            "    pub fn as_str(self) -> &'static str {{\n        match self {{"
        )?;
        for (variant, value) in &self.variants {
            writeln!(out, "            Self::{variant} => {value:?},")?;
        }
        writeln!(out, "        }}\n    }}\n}}")?;
        writeln!(
            out,
            "\nimpl Serialize for {name} {{\n    \
             fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {{\n        \
             serializer.serialize_str(self.as_str())\n    }}\n}}"
        )
    }
}

fn docs(out: &mut String, indent: &str, lines: &[String]) -> std::fmt::Result {
    for line in lines {
        if line.is_empty() {
            writeln!(out, "{indent}///")?;
        } else {
            writeln!(out, "{indent}/// {line}")?;
        }
    }
    Ok(())
}

/// The builder method that takes components of `role`, or `None` for a role
/// that has no settings struct.
/// The Rust type name of a kind's settings, from the kind's name and role:
/// `<Name><Role>` (`drasi.source/postgres-changes` is
/// `PostgresChangesSource`), and `Continuous<Name>` for a continuous model
/// (`drasi.continuous-model/query` is `ContinuousQuery`).
fn type_name(kind: &str, role: ComponentRole) -> Result<String> {
    let parsed = drasi_contracts::Kind::parse_as(kind, role)?;
    let name = pascal(parsed.name());
    Ok(match role {
        ComponentRole::ContinuousModel => format!("Continuous{name}"),
        ComponentRole::Source => format!("{name}Source"),
        ComponentRole::Reaction => format!("{name}Reaction"),
        ComponentRole::Service => format!("{name}Service"),
        ComponentRole::BootstrapProvider => format!("{name}BootstrapProvider"),
    })
}

fn builder(role: ComponentRole) -> Option<&'static str> {
    match role {
        ComponentRole::Source => Some("with_source"),
        ComponentRole::ContinuousModel => Some("with_continuous_model"),
        ComponentRole::Reaction => Some("with_reaction"),
        _ => None,
    }
}

fn role_words(role: ComponentRole) -> &'static str {
    match role {
        ComponentRole::Source => "source",
        ComponentRole::ContinuousModel => "continuous model",
        ComponentRole::Reaction => "reaction",
        _ => "component",
    }
}

/// The lower-case words of a key, kind or value: split at characters that
/// are not letters or digits and where lowerCamelCase starts a word.
fn words(text: &str) -> Vec<String> {
    let characters: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (index, &character) in characters.iter().enumerate() {
        if !character.is_ascii_alphanumeric() {
            words.push(std::mem::take(&mut word));
            continue;
        }
        let previous = index.checked_sub(1).and_then(|index| characters.get(index));
        let next = characters.get(index + 1);
        let starts = character.is_ascii_uppercase()
            && previous.is_some_and(|previous| {
                previous.is_ascii_lowercase()
                    || previous.is_ascii_digit()
                    || (previous.is_ascii_uppercase() && next.is_some_and(char::is_ascii_lowercase))
            });
        if starts {
            words.push(std::mem::take(&mut word));
        }
        word.push(character.to_ascii_lowercase());
    }
    words.push(word);
    words.retain(|word| !word.is_empty());
    words
}

fn snake(text: &str) -> String {
    words(text).join("_")
}

fn pascal(text: &str) -> String {
    words(text)
        .iter()
        .map(|word| {
            let mut characters = word.chars();
            characters.next().map_or_else(String::new, |first| {
                first.to_ascii_uppercase().to_string() + characters.as_str()
            })
        })
        .collect()
}

/// A snake_case name as a field name: a keyword is written raw, and a name
/// that cannot be (or starts with a digit) gets an underscore.
fn field_ident(name: &str) -> String {
    const KEYWORDS: &[&str] = &[
        "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do",
        "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in",
        "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
        "return", "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe",
        "unsized", "use", "virtual", "where", "while", "yield",
    ];
    if matches!(name, "self" | "super" | "crate") {
        format!("{name}_")
    } else if name.starts_with(|first: char| first.is_ascii_digit()) {
        format!("_{name}")
    } else if KEYWORDS.contains(&name) {
        format!("r#{name}")
    } else {
        name.to_owned()
    }
}

/// Description text as documentation: outside code spans, the characters
/// rustdoc reads as links or HTML are escaped.
fn escape(text: &str) -> String {
    text.split('`')
        .enumerate()
        .map(|(index, part)| {
            if index % 2 == 1 {
                return part.to_owned();
            }
            let mut escaped = String::new();
            for character in part.chars() {
                if matches!(character, '[' | ']' | '<' | '>') {
                    escaped.push('\\');
                }
                escaped.push(character);
            }
            escaped
        })
        .collect::<Vec<_>>()
        .join("`")
}

/// Text as lines of at most 76 characters, without line breaks of its own.
fn wrap(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.len() + 1 + word.len() > 76 {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}
