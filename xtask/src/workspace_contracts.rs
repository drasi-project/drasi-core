// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Mechanical workspace contract checks replacing prose rules across `AGENTS.md` files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::{parse_plugin_type_kind, Package};

/// Plugins that link statically by design (in-process Rust handles or platform adapters).
const STATIC_ONLY_PLUGINS: &[&str] = &[
    "drasi-bootstrap-application",
    "drasi-bootstrap-noop",
    "drasi-bootstrap-platform",
    "drasi-reaction-application",
    "drasi-reaction-platform",
    "drasi-source-application",
    "drasi-source-platform",
];

/// Non-plugin helper crates residing under plugin subdirectories.
const PLUGIN_SUBDIR_HELPERS: &[&str] = &["drasi-source-mapping"];

/// Publish=false FFI test harness crates exempt from `dynamic-plugin` feature gating.
const FFI_HARNESS_CRATES: &[&str] = &["drasi-reaction-snapshot-test"];

/// Shared lexical and expression helper rules that MUST stay identical between
/// `query-cypher/src/lib.rs` and `query-gql/src/lib.rs`.
const SHARED_PEG_RULES: &[&str] = &[
    "_",
    "__",
    "comment",
    "alpha",
    "num",
    "alpha_num",
    "integer",
    "real",
    "boolean",
    "text",
    "literal",
    "year",
    "month",
    "day",
    "week",
    "quarter",
    "date_format",
    "hour",
    "minute",
    "second",
    "time_fraction",
    "time_format",
    "date_for_date_time",
    "timezone",
    "space",
    "duration",
    "ident",
    "function_name",
    "component",
    "annotation",
];

/// Required TypeSpec wire-format documentation files.
const REQUIRED_TYPESPEC_FILES: &[&str] = &[
    "typespec/core-types.tsp",
    "components/sources/application/src/application-api.tsp",
    "components/sources/http/src/http-format.tsp",
    "components/sources/platform/src/platform-format.tsp",
    "components/sources/postgres/src/postgres-types.tsp",
];

pub fn check_all(packages: &[Package], workspace_root: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    violations.extend(check_plugin_manifest_contracts(packages, workspace_root));
    violations.extend(check_bylaw_completeness(packages, workspace_root));
    violations.extend(check_ffi_primitives_std_only(workspace_root));
    violations.extend(check_no_custom_allocator_attribute(workspace_root));
    violations.extend(check_examples_contracts(workspace_root));
    violations.extend(check_peg_grammar_parity_and_clauses(workspace_root));
    violations.extend(check_function_implementation_boundaries(workspace_root));
    violations.extend(check_reaction_and_descriptor_contracts(workspace_root));
    violations.extend(check_typespec_and_gh_aw_lockfiles(workspace_root));
    violations
}

pub fn check_plugin_manifest_contracts(packages: &[Package], workspace_root: &Path) -> Vec<String> {
    let mut violations = Vec::new();

    for pkg in packages {
        let Some(pkg_dir) = pkg.manifest_path.parent() else {
            continue;
        };
        let Ok(rel_dir) = pkg_dir.strip_prefix(workspace_root) else {
            continue;
        };
        let rel = rel_dir.to_string_lossy().replace('\\', "/");

        let is_plugin_dir = rel.starts_with("components/sources/")
            || rel.starts_with("components/reactions/")
            || rel.starts_with("components/bootstrappers/")
            || rel.starts_with("components/identity/")
            || rel.starts_with("components/secret_stores/");

        let is_static_storage_dir = rel.starts_with("components/indexes/")
            || rel.starts_with("components/state_stores/")
            || rel.starts_with("components/wals/");

        let has_cdylib = pkg
            .targets
            .iter()
            .filter(|t| t.kind.iter().any(|k| k == "lib" || k == "cdylib"))
            .any(|t| t.crate_types.iter().any(|ct| ct == "cdylib"));
        let has_dyn_feature = pkg.features.contains_key("dynamic-plugin");

        if is_static_storage_dir {
            if has_cdylib || has_dyn_feature {
                violations.push(format!(
                    "{} ({rel}): indexes, state stores, and WALs link statically and must not declare `cdylib` or `dynamic-plugin`",
                    pkg.name
                ));
            }
            continue;
        }

        if !is_plugin_dir || PLUGIN_SUBDIR_HELPERS.contains(&pkg.name.as_str()) {
            continue;
        }

        if parse_plugin_type_kind(&pkg.name).is_none() {
            violations.push(format!(
                "{} ({rel}): plugin crate name must match `drasi-{{source|reaction|bootstrap|identity|secret-store}}-<kind>`",
                pkg.name
            ));
        }

        if FFI_HARNESS_CRATES.contains(&pkg.name.as_str()) {
            if pkg.publish.as_deref() != Some(&[]) {
                violations.push(format!(
                    "{} ({rel}): FFI test harness must set `publish = false`",
                    pkg.name
                ));
            }
            continue;
        }

        if STATIC_ONLY_PLUGINS.contains(&pkg.name.as_str()) {
            continue;
        }

        if !has_dyn_feature {
            violations.push(format!(
                "{} ({rel}): missing `dynamic-plugin` feature in Cargo.toml (or register in STATIC_ONLY_PLUGINS)",
                pkg.name
            ));
        }
        if !has_cdylib {
            violations.push(format!(
                "{} ({rel}): `[lib] crate-type` must include `\"cdylib\"` and `\"lib\"`",
                pkg.name
            ));
        }

        let lib_rs = pkg_dir.join("src/lib.rs");
        if let Ok(src) = fs::read_to_string(&lib_rs) {
            if src.contains("export_plugin!(") && !is_export_plugin_feature_gated(&src) {
                violations.push(format!(
                    "{} ({rel}/src/lib.rs): `export_plugin!` must be gated behind `#[cfg(feature = \"dynamic-plugin\")]`",
                    pkg.name
                ));
            }
        }
    }

    violations
}

fn is_export_plugin_feature_gated(src: &str) -> bool {
    let lines: Vec<&str> = src.lines().collect();
    let mut seen = false;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        let code = trimmed.split("//").next().unwrap_or(trimmed);
        if code.contains("export_plugin!(") {
            seen = true;
            let start = idx.saturating_sub(4);
            let window = lines[start..=idx]
                .iter()
                .filter(|l| !l.trim().starts_with("//"))
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
            if !window.contains("cfg(feature = \"dynamic-plugin\")") {
                return false;
            }
        }
    }
    seen
}

fn parse_toml_string_array_in_section(
    toml_src: &str,
    section_header: &str,
    key: &str,
) -> BTreeSet<String> {
    let mut in_section = false;
    let mut collecting = false;
    let mut buf = String::new();

    for raw_line in toml_src.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if collecting {
                break;
            }
            in_section = line == section_header;
            continue;
        }
        if !in_section {
            continue;
        }
        if !collecting {
            if let Some(rest) = line.strip_prefix(key) {
                let rest = rest.trim_start();
                if let Some(after_eq) = rest.strip_prefix('=') {
                    collecting = true;
                    buf.push_str(after_eq);
                    if after_eq.contains(']') {
                        break;
                    }
                }
            }
        } else {
            buf.push(' ');
            buf.push_str(line);
            if line.contains(']') {
                break;
            }
        }
    }

    let mut items = BTreeSet::new();
    let mut chars = buf.chars();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            let mut val = String::new();
            for next in chars.by_ref() {
                if next == '"' {
                    break;
                }
                val.push(next);
            }
            if !val.is_empty() {
                items.insert(val);
            }
        }
    }
    items
}

fn check_bylaw_completeness(packages: &[Package], workspace_root: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    let bylaw_path = workspace_root.join("bylaw.toml");
    let Ok(bylaw) = fs::read_to_string(&bylaw_path) else {
        return vec!["Missing bylaw.toml at workspace root".to_string()];
    };

    if !bylaw.contains("incomplete = \"deny\"") {
        violations.push("bylaw.toml must retain `incomplete = \"deny\"`".to_string());
    }
    for required_rule in [
        "ffi-is-std-only",
        "runtime-does-not-depend-on-plugins",
        "runtime-does-not-depend-on-indexes",
        "ast-does-not-depend-on-upper-layers",
        "parsers-do-not-depend-on-upper-layers",
    ] {
        if !bylaw.contains(&format!("id = \"{required_rule}\"")) {
            violations.push(format!(
                "bylaw.toml is missing required architecture boundary rule `{required_rule}`"
            ));
        }
    }

    let mut expected_plugins = BTreeSet::new();
    let mut expected_indexes = BTreeSet::new();
    for pkg in packages {
        let Some(pkg_dir) = pkg.manifest_path.parent() else {
            continue;
        };
        let Ok(rel_dir) = pkg_dir.strip_prefix(workspace_root) else {
            continue;
        };
        let rel = rel_dir.to_string_lossy().replace('\\', "/");

        if (rel.starts_with("components/sources/")
            || rel.starts_with("components/reactions/")
            || rel.starts_with("components/bootstrappers/")
            || rel.starts_with("components/identity/")
            || rel.starts_with("components/secret_stores/"))
            && !PLUGIN_SUBDIR_HELPERS.contains(&pkg.name.as_str())
        {
            expected_plugins.insert(pkg.name.clone());
        } else if rel.starts_with("components/indexes/")
            || rel.starts_with("components/state_stores/")
            || rel.starts_with("components/wals/")
        {
            expected_indexes.insert(pkg.name.clone());
        }
    }

    let actual_plugins =
        parse_toml_string_array_in_section(&bylaw, "[selectors.plugins]", "packages");
    let actual_ext_plugins = parse_toml_string_array_in_section(
        &bylaw,
        "[selectors.external-plugins]",
        "external_crates",
    );
    let expected_ext_plugins: BTreeSet<String> = expected_plugins
        .iter()
        .map(|n| n.replace('-', "_"))
        .collect();

    if actual_plugins != expected_plugins {
        let missing: Vec<_> = expected_plugins.difference(&actual_plugins).collect();
        let extra: Vec<_> = actual_plugins.difference(&expected_plugins).collect();
        violations.push(format!(
            "bylaw.toml `[selectors.plugins]` out of sync: missing={missing:?}, stale={extra:?}"
        ));
    }
    if actual_ext_plugins != expected_ext_plugins {
        let missing: Vec<_> = expected_ext_plugins
            .difference(&actual_ext_plugins)
            .collect();
        let extra: Vec<_> = actual_ext_plugins
            .difference(&expected_ext_plugins)
            .collect();
        violations.push(format!(
            "bylaw.toml `[selectors.external-plugins]` out of sync: missing={missing:?}, stale={extra:?}"
        ));
    }

    let actual_indexes =
        parse_toml_string_array_in_section(&bylaw, "[selectors.indexes]", "packages");
    let actual_ext_indexes = parse_toml_string_array_in_section(
        &bylaw,
        "[selectors.external-indexes]",
        "external_crates",
    );
    let expected_ext_indexes: BTreeSet<String> = expected_indexes
        .iter()
        .map(|n| n.replace('-', "_"))
        .collect();

    if actual_indexes != expected_indexes {
        let missing: Vec<_> = expected_indexes.difference(&actual_indexes).collect();
        let extra: Vec<_> = actual_indexes.difference(&expected_indexes).collect();
        violations.push(format!(
            "bylaw.toml `[selectors.indexes]` out of sync: missing={missing:?}, stale={extra:?}"
        ));
    }
    if actual_ext_indexes != expected_ext_indexes {
        let missing: Vec<_> = expected_ext_indexes
            .difference(&actual_ext_indexes)
            .collect();
        let extra: Vec<_> = actual_ext_indexes
            .difference(&expected_ext_indexes)
            .collect();
        violations.push(format!(
            "bylaw.toml `[selectors.external-indexes]` out of sync: missing={missing:?}, stale={extra:?}"
        ));
    }

    violations
}

fn check_ffi_primitives_std_only(workspace_root: &Path) -> Vec<String> {
    let manifest_path = workspace_root.join("components/ffi-primitives/Cargo.toml");
    let Ok(src) = fs::read_to_string(&manifest_path) else {
        return vec!["Missing components/ffi-primitives/Cargo.toml".to_string()];
    };
    let mut in_deps = false;
    let mut found_deps = Vec::new();
    for raw in src.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_deps = line == "[dependencies]";
            continue;
        }
        if in_deps {
            found_deps.push(line.to_string());
        }
    }
    if found_deps.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "components/ffi-primitives must stay std-only; found `[dependencies]`: {found_deps:?}"
        )]
    }
}

fn walk_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name == "target" || name == ".git" || name == "workspace_contracts.rs" {
                continue;
            }
        }
        if path.is_dir() {
            walk_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn check_no_custom_allocator_attribute(workspace_root: &Path) -> Vec<String> {
    // Construct needle dynamically so `.github/workflows/cargo-deny.yml`'s
    // literal grep over `*.rs` does not match this check itself.
    let attr_needle = format!("#[{}]", "global_allocator");
    let mut rs_files = Vec::new();
    walk_rs_files(workspace_root, &mut rs_files);
    let mut violations = Vec::new();
    for file in rs_files {
        let Ok(src) = fs::read_to_string(&file) else {
            continue;
        };
        for line in src.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with("//") && trimmed.contains(&attr_needle) {
                violations.push(format!(
                    "{}: custom global allocator attribute breaks cross-cdylib System allocator ABI",
                    file.display()
                ));
            }
        }
    }
    violations
}

fn check_examples_contracts(workspace_root: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    let root_cargo = fs::read_to_string(workspace_root.join("Cargo.toml")).unwrap_or_default();
    let excludes = parse_toml_string_array_in_section(&root_cargo, "[workspace]", "exclude");
    let members = parse_toml_string_array_in_section(&root_cargo, "[workspace]", "members");

    if !members.contains("examples/query") {
        violations.push("examples/query must remain in root Cargo.toml `members`".to_string());
    }

    let mut manifests = Vec::new();
    collect_named_files(
        &workspace_root.join("examples"),
        "Cargo.toml",
        &mut manifests,
    );
    for manifest in manifests {
        let Ok(src) = fs::read_to_string(&manifest) else {
            continue;
        };
        let rel_dir = manifest
            .parent()
            .and_then(|p| p.strip_prefix(workspace_root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();

        let has_publish_false = src.lines().any(|raw| {
            let line = raw.split('#').next().unwrap_or("").replace(' ', "");
            line == "publish=false"
        });
        if !has_publish_false {
            violations.push(format!(
                "{rel_dir}/Cargo.toml: examples must set `publish = false`"
            ));
        }

        if rel_dir.starts_with("examples/lib/") {
            let has_workspace_table = src
                .lines()
                .any(|raw| raw.split('#').next().unwrap_or("").trim() == "[workspace]");
            if !has_workspace_table && !excludes.contains(&rel_dir) {
                violations.push(format!(
                    "{rel_dir}/Cargo.toml: standalone `examples/lib/*` crates must include an empty `[workspace]` table (or be listed in root Cargo.toml `exclude`)"
                ));
            }
        }
    }
    violations
}

fn collect_named_files(dir: &Path, target_name: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name == "target" || name == ".git" {
                continue;
            }
            if path.is_file() && name == target_name {
                out.push(path);
                continue;
            }
        }
        if path.is_dir() {
            collect_named_files(&path, target_name, out);
        }
    }
}

pub fn extract_peg_rules(grammar_src: &str) -> BTreeMap<String, String> {
    let mut rules = BTreeMap::new();
    let lines: Vec<&str> = grammar_src.lines().collect();
    let mut idx = 0;

    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        let rule_rest = trimmed
            .strip_prefix("pub rule ")
            .or_else(|| trimmed.strip_prefix("rule "));
        if let Some(rest) = rule_rest {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                let mut body = Vec::new();
                body.push(normalize_peg_line(trimmed));
                idx += 1;
                while idx < lines.len() {
                    let next = lines[idx].trim();
                    if next.starts_with("rule ")
                        || next.starts_with("pub rule ")
                        || next.starts_with("#[cache_left_rec]")
                        || (lines[idx].starts_with("    }") && next == "}")
                    {
                        break;
                    }
                    let norm = normalize_peg_line(next);
                    if !norm.is_empty() {
                        body.push(norm);
                    }
                    idx += 1;
                }
                rules.insert(name, body.join("\n"));
                continue;
            }
        }
        idx += 1;
    }
    rules
}

fn normalize_peg_line(line: &str) -> String {
    let without_comment = if let Some(pos) = line.find("//") {
        // Preserve `"//"` inside comment() rule string literal!
        if line[..pos].contains("\"//\"") || line[pos..].starts_with("//\"") {
            line
        } else {
            &line[..pos]
        }
    } else {
        line
    };
    without_comment
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn check_peg_grammar_parity_and_clauses(workspace_root: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    let cypher_src =
        fs::read_to_string(workspace_root.join("query-cypher/src/lib.rs")).unwrap_or_default();
    let gql_src =
        fs::read_to_string(workspace_root.join("query-gql/src/lib.rs")).unwrap_or_default();

    let cypher_rules = extract_peg_rules(&cypher_src);
    let gql_rules = extract_peg_rules(&gql_src);

    for &rule_name in SHARED_PEG_RULES {
        match (cypher_rules.get(rule_name), gql_rules.get(rule_name)) {
            (Some(c_def), Some(g_def)) => {
                if c_def != g_def {
                    violations.push(format!(
                        "Shared PEG lexical rule `{rule_name}` diverged between query-cypher and query-gql:\n    cypher: {c_def}\n    gql:    {g_def}"
                    ));
                }
            }
            (c, g) => {
                violations.push(format!(
                    "Shared PEG lexical rule `{rule_name}` missing (cypher={}, gql={})",
                    c.is_some(),
                    g.is_some()
                ));
            }
        }
    }

    for forbidden in ["kw_order", "kw_limit", "kw_skip", "kw_offset"] {
        if cypher_rules.contains_key(forbidden) || gql_rules.contains_key(forbidden) {
            violations.push(format!(
                "Forbidden snapshot-ordering/pagination rule `{forbidden}` found in PEG grammar"
            ));
        }
    }

    violations
}

fn strip_test_submodule_body(src: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut idx = 0;
    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        if trimmed.starts_with("#[cfg(test)]") {
            if let Some(next_line) = lines.get(idx + 1) {
                let next_trimmed = next_line.trim();
                if next_trimmed.starts_with("mod ") && next_trimmed.ends_with(';') {
                    // External `#[cfg(test)] mod tests;` declaration at top of file — skip only these 2 lines!
                    idx += 2;
                    continue;
                }
                if next_trimmed.starts_with("mod ") && next_trimmed.contains('{') {
                    // Inline `#[cfg(test)] mod tests { ... }` at end of file — stop here.
                    break;
                }
            }
        }
        out.push(lines[idx]);
        idx += 1;
    }
    out.join("\n")
}

fn check_function_implementation_boundaries(workspace_root: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    let forbidden_traits = [
        "ScalarFunction",
        "AggregatingFunction",
        "LazyScalarFunction",
        "ContextMutator",
    ];

    let mut cypher_files = Vec::new();
    walk_rs_files(
        &workspace_root.join("functions-cypher/src"),
        &mut cypher_files,
    );
    for file in cypher_files {
        if file.file_name().is_some_and(|n| n == "tests.rs") {
            continue;
        }
        let src = fs::read_to_string(&file).unwrap_or_default();
        let prod = strip_test_submodule_body(&src);
        for trait_name in &forbidden_traits {
            if prod.contains(&format!("impl {trait_name} for")) {
                violations.push(format!(
                    "{}: function implementations belong in `drasi-core`, not `functions-cypher` (found `impl {trait_name}`)",
                    file.display()
                ));
            }
        }
    }

    let mut gql_files = Vec::new();
    walk_rs_files(&workspace_root.join("functions-gql/src"), &mut gql_files);
    for file in gql_files {
        if file.file_name().is_some_and(|n| n == "tests.rs") {
            continue;
        }
        let src = fs::read_to_string(&file).unwrap_or_default();
        let prod = strip_test_submodule_body(&src);
        for line in prod.lines() {
            let trimmed = line.trim();
            for trait_name in &forbidden_traits {
                let prefix = format!("impl {trait_name} for ");
                if let Some(rest) = trimmed.strip_prefix(&prefix) {
                    let ty = rest.split_whitespace().next().unwrap_or("");
                    if !(*trait_name == "ScalarFunction" && ty == "Cast") {
                        violations.push(format!(
                            "{}: only `Cast` may be implemented in `functions-gql`; move `{ty}` to `drasi-core`",
                            file.display()
                        ));
                    }
                }
            }
        }
    }

    violations
}

/// Shrink-only legacy ratchet of pre-existing descriptors that do not yet call `set_raw_config`.
/// New or updated dynamic plugin descriptors MUST call `set_raw_config` (and remove themselves here).
const LEGACY_DESCRIPTORS_WITHOUT_RAW_CONFIG: &[&str] = &[
    "components/reactions/application/src/descriptor.rs",
    "components/reactions/aws-sqs/src/descriptor.rs",
    "components/reactions/azure-storage/src/descriptor.rs",
    "components/reactions/file/src/descriptor.rs",
    "components/reactions/platform/src/descriptor.rs",
    "components/reactions/profiler/src/descriptor.rs",
    "components/reactions/rabbitmq/src/descriptor.rs",
    "components/sources/cloudflare-radar/src/descriptor.rs",
    "components/sources/dataverse/src/descriptor.rs",
    "components/sources/here-traffic/src/descriptor.rs",
    "components/sources/hyperliquid/src/descriptor.rs",
    "components/sources/neo4j/src/descriptor.rs",
    "components/sources/platform/src/descriptor.rs",
    "components/sources/ris-live/src/descriptor.rs",
    "components/sources/sui-deepbook/src/descriptor.rs",
];

fn extract_registered_drasi_functions(src: &str) -> BTreeSet<String> {
    let prod = strip_test_submodule_body(src);
    let stripped: String = prod
        .lines()
        .filter_map(|l| {
            let t = l.trim_start();
            if t.starts_with("//") {
                None
            } else {
                Some(t)
            }
        })
        .collect::<Vec<_>>()
        .join(" ");

    let mut names = BTreeSet::new();
    let mut rest = stripped.as_str();
    while let Some((_, after)) = rest.split_once("register_function") {
        let trimmed = after.trim_start();
        if let Some(after_paren) = trimmed.strip_prefix('(') {
            let arg_trimmed = after_paren.trim_start();
            if let Some(after_quote) = arg_trimmed.strip_prefix('"') {
                if let Some((name, remaining)) = after_quote.split_once('"') {
                    if name.starts_with("drasi.") {
                        names.insert(name.to_string());
                    }
                    rest = remaining;
                    continue;
                }
            }
        }
        rest = after;
    }
    names
}

fn check_reaction_and_descriptor_contracts(workspace_root: &Path) -> Vec<String> {
    let mut violations = Vec::new();

    // Enforce `drasi.*` extension function parity (including multiline `register_function(\n "drasi.changeDateTime", ...)`)
    // and parser-dependency isolation across `functions-cypher` and `functions-gql`.
    // Note: Neo4j APOC `coll.*` functions are openCypher-specific, not ISO GQL 39075.
    let cypher_fn_src =
        fs::read_to_string(workspace_root.join("functions-cypher/src/lib.rs")).unwrap_or_default();
    let gql_fn_src =
        fs::read_to_string(workspace_root.join("functions-gql/src/lib.rs")).unwrap_or_default();
    let cypher_drasi = extract_registered_drasi_functions(&cypher_fn_src);
    let gql_drasi = extract_registered_drasi_functions(&gql_fn_src);
    if cypher_drasi.is_empty() || cypher_drasi != gql_drasi {
        violations.push(format!(
            "`drasi.*` extension function registrations diverged between functions-cypher ({cypher_drasi:?}) and functions-gql ({gql_drasi:?})"
        ));
    }
    for fn_manifest in ["functions-cypher/Cargo.toml", "functions-gql/Cargo.toml"] {
        let m_src = fs::read_to_string(workspace_root.join(fn_manifest)).unwrap_or_default();
        if m_src.contains("drasi-query-cypher") || m_src.contains("drasi-query-gql") {
            violations.push(format!(
                "{fn_manifest}: function binding crates must not depend on query parser crates (`drasi-query-*`)"
            ));
        }
    }

    let mut reaction_files = Vec::new();
    walk_rs_files(
        &workspace_root.join("components/reactions"),
        &mut reaction_files,
    );
    for file in reaction_files {
        if file.file_name().is_some_and(|n| n == "tests.rs") {
            continue;
        }
        let src = fs::read_to_string(&file).unwrap_or_default();
        let prod = strip_test_submodule_body(&src);
        if prod.contains("impl Reaction for ") && !prod.contains("fn enqueue_query_result") {
            violations.push(format!(
                "{}: `impl Reaction` must explicitly override `enqueue_query_result` (the trait default is a no-op that silently drops results)",
                file.display()
            ));
        }
    }

    let legacy_missing: BTreeSet<&str> = LEGACY_DESCRIPTORS_WITHOUT_RAW_CONFIG
        .iter()
        .copied()
        .collect();
    let mut observed_missing = BTreeSet::new();

    let mut component_files = Vec::new();
    walk_rs_files(&workspace_root.join("components"), &mut component_files);
    for file in component_files {
        let rel = file
            .strip_prefix(workspace_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if rel.starts_with("components/plugin-sdk/")
            || rel.starts_with("components/host-sdk/")
            || rel.starts_with("components/reactions/snapshot-test/")
            || file.file_name().is_some_and(|n| n == "tests.rs")
        {
            continue;
        }
        let src = fs::read_to_string(&file).unwrap_or_default();
        let prod = strip_test_submodule_body(&src);
        let is_src_or_rx_desc = prod.contains("impl SourcePluginDescriptor for")
            || prod.contains("impl ReactionPluginDescriptor for");
        if is_src_or_rx_desc && prod.contains("_auto_start: bool") {
            violations.push(format!(
                "{rel}: plugin descriptor ignores `auto_start` (`_auto_start: bool`); forward it to `.with_auto_start(auto_start)`"
            ));
        }
        if is_src_or_rx_desc && !prod.contains("set_raw_config") {
            observed_missing.insert(rel.clone());
            if !legacy_missing.contains(rel.as_str()) {
                violations.push(format!(
                    "{rel}: plugin descriptor must call `set_raw_config(config_json.clone())` to preserve `ConfigValue` envelopes"
                ));
            }
        }
        // Prevent unserialized global `register_secret_resolver` mutations in parallel component tests
        if rel != "components/sources/postgres/src/lib.rs"
            && src.contains("register_secret_resolver(")
            && !src.contains("#[serial]")
        {
            violations.push(format!(
                "{rel}: `register_secret_resolver` mutates process-global state; use `DtoMapper::with_resolver` or `#[serial]`"
            ));
        }
    }

    for fixed in legacy_missing.difference(&observed_missing.iter().map(String::as_str).collect()) {
        violations.push(format!(
            "Remove `{fixed}` from LEGACY_DESCRIPTORS_WITHOUT_RAW_CONFIG now that it calls `set_raw_config`"
        ));
    }

    violations
}

fn check_typespec_and_gh_aw_lockfiles(workspace_root: &Path) -> Vec<String> {
    let mut violations = Vec::new();

    for rel in REQUIRED_TYPESPEC_FILES {
        let path = workspace_root.join(rel);
        match fs::metadata(&path) {
            Ok(meta) if meta.len() > 0 => {}
            _ => violations.push(format!(
                "Required TypeSpec wire-format spec `{rel}` is missing or empty"
            )),
        }
    }

    // Ensure `.github/agents/*.md` workflow imports never inject passive interactive tool bloat
    let agents_dir = workspace_root.join(".github/agents");
    if let Ok(entries) = fs::read_dir(&agents_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "md") {
                let src = fs::read_to_string(&path).unwrap_or_default();
                if !src.contains("disable-model-invocation: true") {
                    violations.push(format!(
                        "{}: must set `disable-model-invocation: true` to avoid passive agent context bloat",
                        path.display()
                    ));
                }
            }
        }
    }

    let workflows_dir = workspace_root.join(".github/workflows");
    if let Ok(entries) = fs::read_dir(&workflows_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(stem) = name.strip_suffix(".lock.yml") {
                let md_sibling = workflows_dir.join(format!("{stem}.md"));
                if !md_sibling.is_file() {
                    violations.push(format!(
                        ".github/workflows/{name} has no sibling source `{stem}.md`"
                    ));
                }
                let lock_src = fs::read_to_string(&path).unwrap_or_default();
                if !lock_src.contains("# gh-aw-metadata:") {
                    violations.push(format!(
                        ".github/workflows/{name} is missing `# gh-aw-metadata:` compiled header"
                    ));
                }
                if let Ok(md_src) = fs::read_to_string(&md_sibling) {
                    if let Some(frontmatter) = md_src
                        .strip_prefix("---")
                        .and_then(|rest| rest.split("---").next())
                    {
                        let mut in_imports = false;
                        for line in frontmatter.lines() {
                            let t = line.trim();
                            if t == "imports:" {
                                in_imports = true;
                                continue;
                            }
                            if in_imports {
                                if let Some(imp) = t.strip_prefix("- ") {
                                    let imp_path = workflows_dir.join(imp.trim());
                                    if !imp_path.is_file() {
                                        violations.push(format!(
                                            ".github/workflows/{stem}.md imports missing file `{}`",
                                            imp.trim()
                                        ));
                                    }
                                } else if !t.is_empty() {
                                    in_imports = false;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    violations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load_cargo_metadata;

    #[test]
    fn live_workspace_satisfies_all_mechanical_contracts() {
        let metadata = load_cargo_metadata(true);
        let violations = check_all(&metadata.packages, &metadata.workspace_root);
        assert!(
            violations.is_empty(),
            "Workspace contract violations:\n  {}",
            violations.join("\n  ")
        );
    }

    #[test]
    fn peg_rule_extractor_detects_lexical_divergence() {
        let cypher = r#"
            rule ident() -> Arc<str>
                = quiet!{ident:$(alpha()alpha_num()*) { Arc::from(ident) }}
        "#;
        let gql_diverged = r#"
            rule ident() -> Arc<str>
                = quiet!{ident:$(alpha()*) { Arc::from(ident) }}
        "#;
        assert_ne!(
            extract_peg_rules(cypher).get("ident"),
            extract_peg_rules(gql_diverged).get("ident")
        );
    }

    #[test]
    fn export_plugin_gate_check_catches_ungated_macro() {
        assert!(is_export_plugin_feature_gated(
            "#[cfg(feature = \"dynamic-plugin\")]\ndrasi_plugin_sdk::export_plugin!(foo);"
        ));
        assert!(!is_export_plugin_feature_gated(
            "drasi_plugin_sdk::export_plugin!(foo);"
        ));
    }

    #[test]
    fn drasi_function_extractor_handles_multiline_rustfmt_calls() {
        let src = r#"
            registry.register_function(
                "drasi.changeDateTime",
                Function::Scalar(Arc::new(ChangeDateTime {})),
            );
            registry.register_function("drasi.listMax", Function::Scalar(Arc::new(DrasiMax {})));
            // registry.register_function("drasi.commentedOut", ...);
        "#;
        let extracted = extract_registered_drasi_functions(src);
        assert_eq!(
            extracted,
            BTreeSet::from([
                "drasi.changeDateTime".to_string(),
                "drasi.listMax".to_string(),
            ])
        );
    }
}
