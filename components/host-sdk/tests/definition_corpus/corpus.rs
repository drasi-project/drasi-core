// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The corpus documents and the values of the run they compile in.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use serde_json::Value;

/// The corpus directory.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/definition_corpus/documents")
}

/// The directory of the refusal corpus, which holds invalid documents only.
pub const REFUSALS: &str = "refusals";

/// The run values: environment variables and parameter values.
const RUN_VALUES: &str = "run-values.yaml";

/// The documents left to tier 1, with the reason each cannot compile in the
/// test host.
pub const TIER_ONE: &[(&str, &str)] = &[
    (
        "drasi-server/dev-tools/react/examples/config/server.yaml",
        "drasi.bootstrap-provider/script-file has no plugin",
    ),
    (
        "learning-drasi-server/tutorials/building-comfort/server-config.yaml",
        "drasi.reaction/dashboard has no plugin",
    ),
    (
        "learning-drasi-server/tutorials/curbside-pickup/server-config.yaml",
        "drasi.reaction/dashboard has no plugin",
    ),
    (
        "learning-drasi-server/tutorials/getting-started/server-config.yaml",
        "drasi.bootstrap-provider/script-file has no plugin",
    ),
    (
        "learning-drasi-server/tutorials/high-risk-containers/server-config.yaml",
        "drasi.source/kubernetes-changes, drasi.bootstrap-provider/kubernetes-snapshot and drasi.reaction/dashboard have no plugin",
    ),
    (
        "learning-drasi-server/tutorials/otel-observability/server-config.yaml",
        "drasi.source/kubernetes-changes, drasi.bootstrap-provider/kubernetes-snapshot and drasi.reaction/dashboard have no plugin",
    ),
];

/// One valid document of the corpus.
pub struct Document {
    pub path: PathBuf,
    /// The path below the corpus directory, `/`-separated.
    pub name: String,
}

impl Document {
    pub fn load(&self) -> GraphDefinition {
        GraphDefinition::from_path(&self.path)
            .unwrap_or_else(|error| panic!("{}: {error}", self.name))
    }

    /// The document as parsed YAML.
    pub fn value(&self) -> Value {
        let text = std::fs::read_to_string(&self.path)
            .unwrap_or_else(|error| panic!("{}: {error}", self.name));
        yaml_serde::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", self.name))
    }

    /// Whether the document is left to tier 1.
    pub fn tier_one(&self) -> bool {
        TIER_ONE.iter().any(|(name, _)| *name == self.name)
    }
}

/// Every valid document, in path order.
pub fn documents() -> Vec<Document> {
    let root = root();
    let mut paths = Vec::new();
    collect(&root, &mut paths);
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let name = path
                .strip_prefix(&root)
                .expect("below the corpus")
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            (!name.starts_with(&format!("{REFUSALS}/")) && name != RUN_VALUES)
                .then_some(Document { path, name })
        })
        .collect()
}

/// The YAML files below `directory`.
pub fn collect(directory: &Path, paths: &mut Vec<PathBuf>) {
    let entries =
        std::fs::read_dir(directory).unwrap_or_else(|error| panic!("{directory:?}: {error}"));
    for entry in entries {
        let path = entry.expect("corpus entry").path();
        if path.is_dir() {
            collect(&path, paths);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "yaml")
        {
            paths.push(path);
        }
    }
}

/// The values of the run the corpus compiles in.
pub struct RunValues {
    pub parameters: BTreeMap<String, Value>,
}

/// Sets the corpus' environment variables, once per process, and returns
/// its parameter values.
pub fn run_values() -> &'static RunValues {
    static VALUES: OnceLock<RunValues> = OnceLock::new();
    VALUES.get_or_init(|| {
        let text = std::fs::read_to_string(root().join(RUN_VALUES)).expect("run values");
        let values: Value = yaml_serde::from_str(&text).expect("run values YAML");
        let section = |key: &str| {
            values
                .get(key)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        for (name, value) in section("environment") {
            let text = match value {
                Value::String(text) => text,
                other => other.to_string(),
            };
            std::env::set_var(name, text);
        }
        RunValues {
            parameters: section("parameters").into_iter().collect(),
        }
    })
}
