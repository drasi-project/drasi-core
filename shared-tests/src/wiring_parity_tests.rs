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

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

/// Use cases that exclusively exercise stateless expression/middleware behavior in-memory
/// rather than index-backend storage traits. Any new `shared-tests/src/use_cases/*` module
/// MUST either be wired into all three consumer suites (`in_memory`, `rocksdb`, `garnet`)
/// or be explicitly added to this allowlist.
const IN_MEMORY_ONLY_USE_CASES: &[&str] = &[
    "crosses_above_a_threshold",
    "crosses_above_and_stays_above",
    "crosses_above_three_times_in_an_hour",
    "dapr_state_store",
    "decoder",
    "decrease_by_ten",
    "document",
    "exceeds_one_standard_deviation",
    "future_aggregations",
    "logical_conditions",
    "optional_match",
    "parse_json",
    "promote",
    "relabel",
    "remap",
    "rolling_average_decrease_by_ten",
    "string_operators",
    "unwind",
    "windows",
];

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("shared-tests sits under workspace root")
        .to_path_buf()
}

fn declared_use_cases(mod_src: &str) -> BTreeSet<String> {
    mod_src
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("pub mod ")
                .and_then(|rest| rest.strip_suffix(';'))
                .map(|name| name.trim().to_string())
        })
        .collect()
}

fn referenced_use_cases<'a>(
    candidates: &'a BTreeSet<String>,
    suite_src: &str,
) -> BTreeSet<&'a str> {
    candidates
        .iter()
        .filter(|uc| suite_src.contains(&format!("{}::", uc.as_str())))
        .map(String::as_str)
        .collect()
}

#[test]
fn shared_use_cases_stay_wired_across_all_index_backends() {
    let root = workspace_root();
    let use_cases_mod = fs::read_to_string(root.join("shared-tests/src/use_cases/mod.rs")).unwrap();
    let in_memory_src = fs::read_to_string(root.join("shared-tests/src/in_memory/mod.rs")).unwrap();
    let rocksdb_src =
        fs::read_to_string(root.join("components/indexes/rocksdb/tests/scenario_tests.rs"))
            .unwrap();
    let garnet_src =
        fs::read_to_string(root.join("components/indexes/garnet/tests/scenario_tests.rs")).unwrap();

    let all_use_cases = declared_use_cases(&use_cases_mod);
    assert!(!all_use_cases.is_empty(), "expected declared use_cases");

    let in_memory_wired = referenced_use_cases(&all_use_cases, &in_memory_src);
    let rocksdb_wired = referenced_use_cases(&all_use_cases, &rocksdb_src);
    let garnet_wired = referenced_use_cases(&all_use_cases, &garnet_src);

    let all_refs: BTreeSet<&str> = all_use_cases.iter().map(String::as_str).collect();
    assert_eq!(
        in_memory_wired, all_refs,
        "Every shared-tests use_case module must be wired in shared-tests/src/in_memory/mod.rs"
    );

    assert_eq!(
        rocksdb_wired, garnet_wired,
        "RocksDB and Garnet scenario_tests.rs must wire the exact same shared-tests use_cases"
    );

    let in_memory_only: BTreeSet<&str> = IN_MEMORY_ONLY_USE_CASES.iter().copied().collect();
    if let Some(unknown) = in_memory_only.difference(&all_refs).next() {
        panic!("Stale entry in IN_MEMORY_ONLY_USE_CASES: {unknown}");
    }

    let expected_backend_wired: BTreeSet<&str> =
        all_refs.difference(&in_memory_only).copied().collect();
    assert_eq!(
        rocksdb_wired, expected_backend_wired,
        "New shared-tests use_cases must be wired into in_memory, rocksdb, and garnet (or explicitly classified in IN_MEMORY_ONLY_USE_CASES)"
    );
}
