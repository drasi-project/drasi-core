// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use tempfile::TempDir;

fn sample_entry() -> LockedPlugin {
    LockedPlugin {
        reference: "ghcr.io/drasi-project/plugin/source-postgres@sha256:abc123".to_string(),
        version: "0.1.8".to_string(),
        digest: "sha256:abc123".to_string(),
        sdk_version: "0.3.1".to_string(),
        abi_version: Some("0.1.0".to_string()),
        core_version: "0.3.3".to_string(),
        lib_version: "0.3.8".to_string(),
        platform: "linux/amd64".to_string(),
        filename: "libdrasi_source_postgres.so".to_string(),
        file_hash: None,
        git_commit: None,
        build_timestamp: None,
        signature: None,
    }
}

#[test]
fn test_lockfile_roundtrip() {
    let dir = TempDir::new().unwrap();
    let mut lockfile = PluginLockfile::new();
    lockfile.insert("plugin/source-postgres".to_string(), sample_entry());
    lockfile.insert(
        "plugin/reaction-log".to_string(),
        LockedPlugin {
            reference: "ghcr.io/drasi-project/plugin/reaction-log@sha256:def456".to_string(),
            version: "0.1.7".to_string(),
            digest: "sha256:def456".to_string(),
            sdk_version: "0.3.1".to_string(),
            abi_version: Some("0.1.0".to_string()),
            core_version: "0.3.3".to_string(),
            lib_version: "0.3.8".to_string(),
            platform: "linux/amd64".to_string(),
            filename: "libdrasi_reaction_log.so".to_string(),
            file_hash: None,
            git_commit: None,
            build_timestamp: None,
            signature: None,
        },
    );

    lockfile.write(dir.path()).unwrap();

    let loaded = PluginLockfile::read(dir.path()).unwrap().unwrap();
    assert_eq!(loaded.version, 1);
    assert_eq!(loaded.plugins.len(), 2);
    assert_eq!(
        loaded.get("plugin/source-postgres").unwrap(),
        &sample_entry()
    );
}

#[test]
fn an_entry_without_an_abi_does_not_infer_one_from_the_sdk_package_version() {
    let dir = TempDir::new().expect("temporary plugin directory");
    let mut lockfile = PluginLockfile::new();
    let mut entry = sample_entry();
    entry.abi_version = None;
    lockfile.insert("plugin/source-postgres".to_string(), entry);
    lockfile.write(dir.path()).expect("lockfile without an ABI");
    let content =
        std::fs::read_to_string(dir.path().join("plugins.lock")).expect("lockfile contents");
    assert!(!content.contains("abi_version"));
    let loaded = PluginLockfile::read(dir.path())
        .expect("read lockfile without an ABI")
        .expect("existing lockfile");
    let locked = loaded.get("plugin/source-postgres").expect("locked plugin");
    assert_eq!(locked.abi_version, None);
    assert_eq!(locked.sdk_version, "0.3.1");
}

#[test]
fn test_lockfile_missing_returns_none() {
    let dir = TempDir::new().unwrap();
    assert!(PluginLockfile::read(dir.path()).unwrap().is_none());
}

#[test]
fn test_lockfile_toml_format() {
    let mut lockfile = PluginLockfile::new();
    lockfile.insert("plugin/source-postgres".to_string(), sample_entry());
    let mut signed = sample_entry();
    signed.reference = "ghcr.io/drasi-project/plugin/reaction-log@sha256:def456".to_string();
    signed.filename = "libdrasi_reaction_log.so".to_string();
    signed.file_hash = Some("0f".repeat(32));
    signed.git_commit = Some("4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_string());
    signed.build_timestamp = Some("2026-01-02T03:04:05Z".to_string());
    signed.signature = Some(PluginSignatureInfo {
        verified: true,
        issuer: "https://token.actions.githubusercontent.com".to_string(),
        subject: "https://github.com/drasi-project/drasi-core/.github/workflows/publish.yml@refs/heads/main".to_string(),
    });
    lockfile.insert("plugin/reaction-log".to_string(), signed);

    // `plugins.lock` is written with this exact layout.
    let content = toml::to_string_pretty(&lockfile).unwrap();
    assert_eq!(
        content,
        r#"version = 1

[plugins."plugin/reaction-log"]
reference = "ghcr.io/drasi-project/plugin/reaction-log@sha256:def456"
version = "0.1.8"
digest = "sha256:abc123"
sdk_version = "0.3.1"
abi_version = "0.1.0"
core_version = "0.3.3"
lib_version = "0.3.8"
platform = "linux/amd64"
filename = "libdrasi_reaction_log.so"
file_hash = "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f"
git_commit = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
build_timestamp = "2026-01-02T03:04:05Z"

[plugins."plugin/reaction-log".signature]
verified = true
issuer = "https://token.actions.githubusercontent.com"
subject = "https://github.com/drasi-project/drasi-core/.github/workflows/publish.yml@refs/heads/main"

[plugins."plugin/source-postgres"]
reference = "ghcr.io/drasi-project/plugin/source-postgres@sha256:abc123"
version = "0.1.8"
digest = "sha256:abc123"
sdk_version = "0.3.1"
abi_version = "0.1.0"
core_version = "0.3.3"
lib_version = "0.3.8"
platform = "linux/amd64"
filename = "libdrasi_source_postgres.so"
"#
    );
}

#[test]
fn test_lockfile_remove() {
    let mut lockfile = PluginLockfile::new();
    lockfile.insert("plugin/source-postgres".to_string(), sample_entry());
    assert!(lockfile.get("plugin/source-postgres").is_some());

    lockfile.remove("plugin/source-postgres");
    assert!(lockfile.get("plugin/source-postgres").is_none());
}

#[test]
fn test_lockfile_deduplicates_by_filename() {
    let mut lockfile = PluginLockfile::new();

    // Install from file
    lockfile.insert(
        "file:///path/to/libdrasi_source_postgres.so".to_string(),
        LockedPlugin {
            reference: "file:///path/to/libdrasi_source_postgres.so".to_string(),
            version: "0.1.8".to_string(),
            digest: String::new(),
            sdk_version: "0.3.1".to_string(),
            abi_version: Some("0.1.0".to_string()),
            core_version: "0.3.3".to_string(),
            lib_version: "0.3.8".to_string(),
            platform: "x86_64-unknown-linux-gnu".to_string(),
            filename: "libdrasi_source_postgres.so".to_string(),
            file_hash: None,
            git_commit: None,
            build_timestamp: None,
            signature: None,
        },
    );
    assert_eq!(lockfile.plugins.len(), 1);

    // Install same plugin from OCI — should replace the file entry
    lockfile.insert("plugin/source-postgres".to_string(), sample_entry());
    assert_eq!(lockfile.plugins.len(), 1);
    assert!(lockfile.get("plugin/source-postgres").is_some());
    assert!(lockfile
        .get("file:///path/to/libdrasi_source_postgres.so")
        .is_none());
}

#[test]
fn test_compute_file_hash() {
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("test_plugin.so");
    std::fs::write(&file_path, b"hello world").unwrap();

    let hash = compute_file_hash(&file_path).unwrap();

    // SHA-256 of "hello world" (test constant, not a secret)
    assert_eq!(
        hash,
        "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9" // DevSkim: ignore DS173237
    );
}

#[test]
fn test_compute_file_hash_missing_file() {
    let dir = TempDir::new().unwrap();
    let result = compute_file_hash(&dir.path().join("nonexistent.so"));
    assert!(result.is_err());
}

#[test]
fn test_verify_file_integrity_ok() {
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("libdrasi_source_postgres.so");
    std::fs::write(&file_path, b"plugin binary content").unwrap();

    let hash = compute_file_hash(&file_path).unwrap();

    let mut lockfile = PluginLockfile::new();
    let mut entry = sample_entry();
    entry.file_hash = Some(hash);
    lockfile.insert("plugin/source-postgres".to_string(), entry);

    let results = lockfile.verify_file_integrity(dir.path());
    assert_eq!(
        results.get("libdrasi_source_postgres.so"),
        Some(&FileIntegrityStatus::Ok)
    );
}

#[test]
fn test_verify_file_integrity_tampered() {
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("libdrasi_source_postgres.so");
    std::fs::write(&file_path, b"original content").unwrap();

    let original_hash = compute_file_hash(&file_path).unwrap();

    let mut lockfile = PluginLockfile::new();
    let mut entry = sample_entry();
    entry.file_hash = Some(original_hash.clone());
    lockfile.insert("plugin/source-postgres".to_string(), entry);

    // Tamper with the file
    std::fs::write(&file_path, b"tampered content").unwrap();

    let results = lockfile.verify_file_integrity(dir.path());
    match results.get("libdrasi_source_postgres.so") {
        Some(FileIntegrityStatus::Tampered { expected, actual }) => {
            assert_eq!(expected, &original_hash);
            assert_ne!(expected, actual);
        }
        other => panic!("Expected Tampered, got {other:?}"),
    }
}

#[test]
fn test_verify_file_integrity_missing() {
    let dir = TempDir::new().unwrap();

    let mut lockfile = PluginLockfile::new();
    let mut entry = sample_entry();
    entry.file_hash = Some("abc123".to_string());
    lockfile.insert("plugin/source-postgres".to_string(), entry);

    let results = lockfile.verify_file_integrity(dir.path());
    assert_eq!(
        results.get("libdrasi_source_postgres.so"),
        Some(&FileIntegrityStatus::Missing)
    );
}

#[test]
fn test_verify_file_integrity_no_hash() {
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("libdrasi_source_postgres.so");
    std::fs::write(&file_path, b"plugin content").unwrap();

    let mut lockfile = PluginLockfile::new();
    lockfile.insert("plugin/source-postgres".to_string(), sample_entry());

    let results = lockfile.verify_file_integrity(dir.path());
    assert_eq!(
        results.get("libdrasi_source_postgres.so"),
        Some(&FileIntegrityStatus::NoHash)
    );
}

#[test]
fn test_file_hash_roundtrip_in_lockfile() {
    let dir = TempDir::new().unwrap();

    let mut lockfile = PluginLockfile::new();
    let mut entry = sample_entry();
    entry.file_hash = Some("abcdef1234567890".to_string());
    lockfile.insert("plugin/source-postgres".to_string(), entry);

    lockfile.write(dir.path()).unwrap();

    let loaded = PluginLockfile::read(dir.path()).unwrap().unwrap();
    let loaded_entry = loaded.get("plugin/source-postgres").unwrap();
    assert_eq!(loaded_entry.file_hash.as_deref(), Some("abcdef1234567890"));
}

#[test]
fn test_file_hash_none_not_serialized() {
    let mut lockfile = PluginLockfile::new();
    lockfile.insert("plugin/source-postgres".to_string(), sample_entry());

    let content = toml::to_string_pretty(&lockfile).unwrap();
    assert!(!content.contains("file_hash"));
}

#[test]
fn test_file_hash_some_is_serialized() {
    let mut lockfile = PluginLockfile::new();
    let mut entry = sample_entry();
    entry.file_hash = Some("deadbeef".to_string());
    lockfile.insert("plugin/source-postgres".to_string(), entry);

    let content = toml::to_string_pretty(&lockfile).unwrap();
    assert!(content.contains("file_hash = \"deadbeef\""));
}
