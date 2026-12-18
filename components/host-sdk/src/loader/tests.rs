// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use std::fs;

#[test]
fn only_the_host_plugin_abi_is_supported() {
    assert!(supported_plugin_abi(PLUGIN_ABI_VERSION));
    assert!(!supported_plugin_abi("99.0.0"));
}

fn build_fixture_library(dir: &Path, source: &str) -> PathBuf {
    let input = dir.join("fixture.rs");
    let output = dir.join(format!(
        "{}fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    fs::write(&input, source).unwrap();
    let build =
        std::process::Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--crate-type", "cdylib", "--edition", "2021", "-o"])
            .arg(&output)
            .arg(&input)
            .output()
            .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    output
}

fn assert_unsupported_plugin_abi(path: &Path) {
    let error = load_plugin_from_path(path)
        .err()
        .expect("a library of another ABI must be refused");
    assert!(
        error.to_string().starts_with("unsupported plugin ABI"),
        "{error:#}"
    );
    assert!(scan_plugin_metadata(path).is_none());
}

#[test]
fn a_library_without_the_plugin_abi_is_an_unsupported_plugin_abi() {
    let dir = tempfile::tempdir().unwrap();
    let output = build_fixture_library(
        dir.path(),
        "#[no_mangle] pub extern \"C\" fn drasi_fixture() -> u32 { 7 }",
    );
    assert_unsupported_plugin_abi(&output);
}

/// Libraries of the retired plugin model export their own
/// `drasi_plugin_metadata`, with another layout; the host must not call it.
#[test]
fn a_retired_model_library_is_an_unsupported_plugin_abi_without_calling_it() {
    let dir = tempfile::tempdir().unwrap();
    let output = build_fixture_library(
        dir.path(),
        "#[no_mangle] pub extern \"C\" fn drasi_plugin_metadata() -> *const u8 { std::process::abort() }\n\
         #[no_mangle] pub extern \"C\" fn drasi_plugin_init() -> *mut u8 { std::process::abort() }",
    );
    assert_unsupported_plugin_abi(&output);
}

/// Create a temp dir with the given filenames (empty files).
fn setup_temp_dir(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for f in files {
        fs::write(dir.path().join(f), b"").unwrap();
    }
    dir
}

// ── matches_glob tests ──

#[test]
fn test_matches_glob_prefix_wildcard() {
    assert!(matches_glob("libdrasi_*", "libdrasi_mock"));
    assert!(matches_glob("libdrasi_*", "libdrasi_source_http"));
    assert!(!matches_glob("libdrasi_*", "libunrelated"));
    assert!(!matches_glob("libdrasi_source_*", "libdrasi_mock"));
    assert!(matches_glob("libdrasi_source_*", "libdrasi_source_http"));
    assert!(!matches_glob("libdrasi_source_*", "libdrasi_reaction_log"));
}

#[test]
fn test_matches_glob_exact() {
    assert!(matches_glob("libdrasi_mock", "libdrasi_mock"));
    assert!(!matches_glob("libdrasi_mock", "libdrasi_source_http"));
}

#[test]
fn test_matches_glob_middle_wildcard() {
    assert!(matches_glob("lib*mock", "libdrasi_mock"));
    assert!(!matches_glob("lib*mock", "libdrasi_source_http"));
}

// ── discover_plugin_candidates tests ──

#[test]
fn test_discover_groups_by_base_name() {
    let dir = setup_temp_dir(&[
        "libdrasi_mock.dylib",
        "libdrasi_mock.rlib",
        "libdrasi_mock.d",
    ]);
    let patterns = vec!["libdrasi_*".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert_eq!(groups.len(), 1);
    assert!(groups.contains_key("libdrasi_mock"));
    assert_eq!(groups["libdrasi_mock"].len(), 3);
}

#[test]
fn test_discover_ignores_non_matching_files() {
    let dir = setup_temp_dir(&["libdrasi_mock.dylib", "unrelated_file.txt", "libfoo.so"]);
    let patterns = vec!["libdrasi_*".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert_eq!(groups.len(), 1);
    assert!(groups.contains_key("libdrasi_mock"));
}

#[test]
fn test_discover_multiple_plugins() {
    let dir = setup_temp_dir(&[
        "libdrasi_mock.dylib",
        "libdrasi_mock.rlib",
        "libdrasi_source_http.so",
        "libdrasi_source_http.rmeta",
    ]);
    let patterns = vec!["libdrasi_*".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert_eq!(groups.len(), 2);
    assert!(groups.contains_key("libdrasi_mock"));
    assert!(groups.contains_key("libdrasi_source_http"));
}

#[test]
fn test_discover_empty_dir() {
    let dir = tempfile::tempdir().unwrap();
    let patterns = vec!["libdrasi_*".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert!(groups.is_empty());
}

#[test]
fn test_discover_nonexistent_dir() {
    let groups = discover_plugin_candidates(Path::new("/nonexistent"), &["libdrasi_*".into()]);
    assert!(groups.is_empty());
}

// ── cdylib filtering tests ──

#[test]
fn test_cdylib_only_filtering() {
    let dir = setup_temp_dir(&[
        "libdrasi_mock.dylib",
        "libdrasi_mock.rlib",
        "libdrasi_mock.d",
    ]);
    let patterns = vec!["libdrasi_*".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);
    let files = &groups["libdrasi_mock"];

    let cdylib_files: Vec<&PathBuf> = files
        .iter()
        .filter(|p| {
            CDYLIB_EXTENSIONS
                .iter()
                .any(|ext| p.to_string_lossy().ends_with(ext))
        })
        .collect();

    assert_eq!(cdylib_files.len(), 1);
    assert!(cdylib_files[0]
        .to_string_lossy()
        .ends_with("libdrasi_mock.dylib"));
}

#[test]
fn test_ambiguous_cdylib_detected() {
    let dir = setup_temp_dir(&["libdrasi_mock.dylib", "libdrasi_mock.so"]);
    let patterns = vec!["libdrasi_*".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);
    let files = &groups["libdrasi_mock"];

    let cdylib_files: Vec<&PathBuf> = files
        .iter()
        .filter(|p| {
            CDYLIB_EXTENSIONS
                .iter()
                .any(|ext| p.to_string_lossy().ends_with(ext))
        })
        .collect();

    assert_eq!(
        cdylib_files.len(),
        2,
        "Should detect 2 ambiguous cdylib files"
    );
}

#[test]
fn test_no_cdylib_skips_silently() {
    let dir = setup_temp_dir(&["libdrasi_mock.rlib", "libdrasi_mock.d"]);
    let patterns = vec!["libdrasi_*".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);
    let files = &groups["libdrasi_mock"];

    let cdylib_files: Vec<&PathBuf> = files
        .iter()
        .filter(|p| {
            CDYLIB_EXTENSIONS
                .iter()
                .any(|ext| p.to_string_lossy().ends_with(ext))
        })
        .collect();

    assert!(
        cdylib_files.is_empty(),
        "Should find no cdylib files when only .rlib and .d exist"
    );
}

#[test]
fn test_discover_with_pattern_including_extension() {
    let dir = setup_temp_dir(&["libdrasi_mock.dylib", "libdrasi_mock.rlib"]);
    // Pattern includes an extension — should still match base name
    let patterns = vec!["libdrasi_*.dylib".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert_eq!(groups.len(), 1);
    assert!(groups.contains_key("libdrasi_mock"));
    assert_eq!(groups["libdrasi_mock"].len(), 2);
}

#[test]
fn test_discover_multiple_patterns() {
    let dir = setup_temp_dir(&[
        "libdrasi_mock.dylib",
        "libdrasi_reaction_log.so",
        "libdrasi_bootstrap_provider_mock.dylib",
    ]);
    let patterns = vec![
        "libdrasi_mock".to_string(),
        "libdrasi_reaction_*".to_string(),
    ];
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert_eq!(groups.len(), 2);
    assert!(groups.contains_key("libdrasi_mock"));
    assert!(groups.contains_key("libdrasi_reaction_log"));
    assert!(!groups.contains_key("libdrasi_bootstrap_provider_mock"));
}

#[test]
fn test_default_patterns_discover_all_plugin_names() {
    // Regression test for #661: the default patterns must cover every
    // role spelling, multi-role mock and future plugin names without
    // changing DEFAULT_PLUGIN_FILE_PATTERNS.
    let dir = setup_temp_dir(&[
        "libdrasi_mock.dylib",
        "libdrasi_source_http.dylib",
        "libdrasi_reaction_log.dylib",
        "libdrasi_bootstrap_provider_postgres.dylib",
        "libdrasi_continuous_model_query.dylib",
        "libdrasi_secret_store_file.dylib",
        "libdrasi_identity_provider_test_fixture.dylib",
        "libdrasi_state_store_rocksdb.dylib",
        "libdrasi_brand_new_type_example.dylib",
    ]);
    let patterns = default_plugin_file_patterns();
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert_eq!(groups.len(), 9, "every drasi_* plugin must be discovered");
    assert!(groups.contains_key("libdrasi_mock"));
    assert!(groups.contains_key("libdrasi_source_http"));
    assert!(groups.contains_key("libdrasi_reaction_log"));
    assert!(groups.contains_key("libdrasi_bootstrap_provider_postgres"));
    assert!(groups.contains_key("libdrasi_continuous_model_query"));
    assert!(groups.contains_key("libdrasi_secret_store_file"));
    assert!(groups.contains_key("libdrasi_identity_provider_test_fixture"));
    assert!(groups.contains_key("libdrasi_state_store_rocksdb"));
    assert!(groups.contains_key("libdrasi_brand_new_type_example"));
}

#[test]
fn test_default_patterns_discover_windows_naming() {
    // Windows artifacts have no `lib` prefix; the `drasi_*` pattern must
    // cover every type there too, current and future.
    let dir = setup_temp_dir(&[
        "drasi_secret_store_file.dll",
        "drasi_identity_provider_test_fixture.dll",
        "drasi_state_store_rocksdb.dll",
    ]);
    let patterns = default_plugin_file_patterns();
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert_eq!(groups.len(), 3);
    assert!(groups.contains_key("drasi_secret_store_file"));
    assert!(groups.contains_key("drasi_identity_provider_test_fixture"));
    assert!(groups.contains_key("drasi_state_store_rocksdb"));
}

#[test]
fn test_default_patterns_ignore_non_drasi_libraries() {
    // The generic `drasi_` prefix must not sweep up unrelated shared
    // libraries that happen to sit alongside the plugins.
    let dir = setup_temp_dir(&[
        "libdrasi_mock.dylib",
        "libssl.dylib",
        "libcrypto.so",
        "my_helper.dll",
        "notes.txt",
    ]);
    let patterns = default_plugin_file_patterns();
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    assert_eq!(groups.len(), 1);
    assert!(groups.contains_key("libdrasi_mock"));
}

#[test]
fn test_matched_but_invalid_plugin_fails_to_load() {
    // Complements the discovery tests: a file whose name matches the
    // generic `drasi_` prefix but which is not a valid plugin binary must
    // fail to load with an error, not be silently ignored. Silent skips
    // are the failure mode #661 was about, so the error path matters.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("libdrasi_not_a_plugin.dylib");
    fs::write(&path, b"this is not a valid shared library").unwrap();

    let result = load_plugin_from_path(&path);

    assert!(
        result.is_err(),
        "a matched file that is not a valid plugin must fail to load, not be skipped silently"
    );
}

#[test]
fn test_file_without_known_extension_matched_by_base() {
    let dir = setup_temp_dir(&["libdrasi_mock"]);
    let patterns = vec!["libdrasi_*".to_string()];
    let groups = discover_plugin_candidates(dir.path(), &patterns);

    // File has no known extension, so base_name == filename
    assert_eq!(groups.len(), 1);
    assert!(groups.contains_key("libdrasi_mock"));
}

// ── Naming / discovery helper tests ──

#[test]
fn test_plugin_reference_from_filename_unix() {
    assert_eq!(
        plugin_reference_from_filename("libdrasi_source_postgres.so"),
        Some("plugin/source-postgres".to_string())
    );
    assert_eq!(
        plugin_reference_from_filename("libdrasi_reaction_log.dylib"),
        Some("plugin/reaction-log".to_string())
    );
    assert_eq!(
        plugin_reference_from_filename("libdrasi_bootstrap_provider_postgres.so"),
        Some("plugin/bootstrap-provider-postgres".to_string())
    );
    assert_eq!(
        plugin_reference_from_filename("libdrasi_continuous_model_query.dylib"),
        Some("plugin/continuous-model-query".to_string())
    );
    assert_eq!(
        plugin_reference_from_filename("libdrasi_identity_provider_test_fixture.so"),
        Some("plugin/identity-provider-test-fixture".to_string())
    );
    assert_eq!(
        plugin_reference_from_filename("libdrasi_mock.dylib"),
        Some("plugin/mock".to_string())
    );
}

#[test]
fn test_plugin_reference_from_filename_windows() {
    assert_eq!(
        plugin_reference_from_filename("drasi_source_postgres.dll"),
        Some("plugin/source-postgres".to_string())
    );
}

#[test]
fn test_plugin_reference_from_filename_underscore_to_hyphen() {
    assert_eq!(
        plugin_reference_from_filename("libdrasi_source_postgres_replication.so"),
        Some("plugin/source-postgres-replication".to_string())
    );
}

#[test]
fn test_plugin_reference_from_filename_not_a_plugin() {
    assert_eq!(plugin_reference_from_filename("random_lib.so"), None);
    assert_eq!(plugin_reference_from_filename("not_a_plugin.txt"), None);
    assert_eq!(plugin_reference_from_filename("libdrasi_.so"), None);
}

#[test]
fn test_is_plugin_binary() {
    assert!(is_plugin_binary("libdrasi_mock.so"));
    assert!(is_plugin_binary("drasi_reaction_log.dll"));
    assert!(is_plugin_binary(
        "libdrasi_bootstrap_provider_postgres.dylib"
    ));
    assert!(!is_plugin_binary("plugin.rlib"));
    assert!(!is_plugin_binary("readme.md"));
}

#[test]
#[allow(clippy::const_is_empty)]
fn test_default_patterns_not_empty() {
    assert!(!DEFAULT_PLUGIN_FILE_PATTERNS.is_empty());
}
