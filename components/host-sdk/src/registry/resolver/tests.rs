// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::registry::types::{RegistryAuth, RegistryConfig};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[test]
fn artifact_filenames_preserve_custom_crate_names_but_not_paths() {
    let valid = std::collections::BTreeMap::from([(
        annotations::FILENAME.into(),
        "libdrasi_custom_fixture.dylib".into(),
    )]);
    assert_eq!(
        plugin_filename(&valid).unwrap(),
        "libdrasi_custom_fixture.dylib"
    );
    assert!(plugin_filename(&Default::default()).is_err());
    for filename in [
        "",
        "..",
        "../plugin.so",
        "/plugin.so",
        "nested/plugin.so",
        "C:plugin.dll",
        "plugin\0.so",
        "nested\\plugin.dll",
    ] {
        let annotations =
            std::collections::BTreeMap::from([(annotations::FILENAME.into(), filename.into())]);
        assert!(plugin_filename(&annotations).is_err(), "{filename:?}");
    }
}

const TARGET: &str = "aarch64-apple-darwin";
const ABI: &str = drasi_plugin_abi::ABI_VERSION;

fn test_client() -> OciRegistryClient {
    crate::registry::install_test_crypto_provider();
    OciRegistryClient::new(RegistryConfig::default()).expect("registry client")
}

fn host() -> HostVersionInfo {
    HostVersionInfo::new(TARGET)
}

fn plugin_annotations(abi: &str) -> BTreeMap<String, String> {
    [
        (annotations::ABI_VERSION, abi),
        (annotations::PLUGIN_TYPE, "plugin"),
        (annotations::PLUGIN_NAME, "counter"),
        (annotations::TARGET_TRIPLE, TARGET),
        (annotations::FILENAME, "libdrasi_source_counter.dylib"),
        // Rust package versions are irrelevant to the plugin ABI.
        (annotations::SDK_VERSION, "99.1.0"),
        (annotations::CORE_VERSION, "98.2.0"),
        (annotations::LIB_VERSION, "97.3.0"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect()
}

fn newer_minor() -> String {
    let abi = Version::parse(ABI).expect("plugin ABI");
    format!("{}.{}.0", abi.major, abi.minor + 1)
}

/// Minimal OCI distribution endpoint serving manifests for one repository.
struct TestRegistry {
    prefix: String,
    manifests: BTreeMap<String, (String, String)>,
    requests: Arc<Mutex<Vec<String>>>,
    stopped: Arc<AtomicBool>,
    server: Option<thread::JoinHandle<()>>,
}

impl TestRegistry {
    fn new(repository: &str, artifacts: &[(&str, BTreeMap<String, String>)]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test registry");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let prefix = format!("{}/test", listener.local_addr().expect("registry address"));
        let manifests: BTreeMap<_, _> = artifacts
            .iter()
            .map(|(tag, annotations)| {
                let body = serde_json::json!({
                    "schemaVersion": 2,
                    "mediaType": "application/vnd.oci.image.manifest.v1+json",
                    "config": {
                        "mediaType": "application/vnd.drasi.plugin.v1+config",
                        "digest": format!("sha256:{:x}", Sha256::digest(b"{}")),
                        "size": 2
                    },
                    "layers": [],
                    "annotations": annotations
                })
                .to_string();
                let digest = format!("sha256:{:x}", Sha256::digest(body.as_bytes()));
                (tag.to_string(), (body, digest))
            })
            .collect();
        let responses = manifests.clone();
        let tags_path = format!("/v2/test/{repository}/tags/list");
        let manifests_path = format!("/v2/test/{repository}/manifests/");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded_requests = requests.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let repository = repository.to_string();
        let server = thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("test registry accept: {error}"),
                };
                stream
                    .set_nonblocking(false)
                    .expect("blocking registry connection");
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("registry read timeout");
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).expect("registry request line");
                let path = line
                    .split_whitespace()
                    .nth(1)
                    .expect("registry request path")
                    .to_string();
                loop {
                    line.clear();
                    if reader
                        .read_line(&mut line)
                        .expect("registry request header")
                        == 0
                        || line == "\r\n"
                    {
                        break;
                    }
                }
                recorded_requests
                    .lock()
                    .expect("request log")
                    .push(path.clone());
                let (status, content_type, body, digest) = if path.starts_with(&tags_path) {
                    let tags: Vec<_> = if path.contains("last=") {
                        Vec::new()
                    } else {
                        responses.keys().cloned().collect()
                    };
                    (
                        "200 OK",
                        "application/json",
                        serde_json::json!({"name": format!("test/{repository}"), "tags": tags})
                            .to_string(),
                        String::new(),
                    )
                } else if let Some((body, digest)) = path
                    .strip_prefix(&manifests_path)
                    .and_then(|tag| responses.get(tag))
                {
                    (
                        "200 OK",
                        "application/vnd.oci.image.manifest.v1+json",
                        body.clone(),
                        digest.clone(),
                    )
                } else if path == "/v2/" {
                    (
                        "200 OK",
                        "application/json",
                        "{}".to_string(),
                        String::new(),
                    )
                } else {
                    (
                        "404 Not Found",
                        "application/json",
                        r#"{"errors":[{"code":"MANIFEST_UNKNOWN","message":"not found"}]}"#
                            .to_string(),
                        String::new(),
                    )
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nDocker-Content-Digest: {digest}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .expect("registry response");
            }
        });
        Self {
            prefix,
            manifests,
            requests,
            stopped,
            server: Some(server),
        }
    }

    fn client(&self) -> OciRegistryClient {
        OciRegistryClient::for_test_registry(RegistryConfig {
            default_registry: self.prefix.clone(),
            auth: RegistryAuth::Anonymous,
        })
    }

    fn manifest_requests(&self, tag: &str) -> usize {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|path| path.ends_with(&format!("/manifests/{tag}")))
            .count()
    }
}

impl Drop for TestRegistry {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Err(error) = self.server.take().expect("registry server").join() {
            if thread::panicking() {
                eprintln!("test registry thread failed: {error:?}");
            } else {
                std::panic::resume_unwind(error);
            }
        }
    }
}

#[test]
fn the_host_abi_comes_from_the_binary_loader_not_package_versions() {
    assert_eq!(host().abi_version(), ABI);
}

#[test]
fn rejects_each_missing_required_declaration() {
    let client = test_client();
    let host = host();
    let resolver = PluginResolver::new(&client, &host);
    for key in [annotations::ABI_VERSION, annotations::TARGET_TRIPLE] {
        let mut ann = plugin_annotations(ABI);
        ann.remove(key);
        assert!(!resolver.is_compatible(&ann), "{key}");
        let error = resolver
            .check_compatibility(&ann, "test")
            .expect_err("missing annotation");
        assert!(error.to_string().contains(key), "{error}");
    }
}

#[test]
fn compatibility_uses_the_loader_rule_not_rust_package_versions() {
    let client = test_client();
    let host = host();
    let resolver = PluginResolver::new(&client, &host);
    let abi = Version::parse(ABI).expect("plugin ABI");
    let patch = format!("{}.{}.{}", abi.major, abi.minor, abi.patch + 3);
    for accepted in [ABI, patch.as_str()] {
        let ann = plugin_annotations(accepted);
        assert!(resolver.is_compatible(&ann), "{accepted}");
        assert_eq!(
            resolver.derive_filename(&ann).unwrap(),
            "libdrasi_source_counter.dylib"
        );
    }
    for rejected in [
        newer_minor(),
        format!("{}.0.0", abi.major + 1),
        format!("{}.{}.0", abi.major, abi.minor - 1),
        "invalid".to_string(),
    ] {
        let ann = plugin_annotations(&rejected);
        let error = resolver
            .check_compatibility(&ann, "test")
            .expect_err("incompatible plugin ABI");
        assert!(
            error
                .to_string()
                .contains(&format!("plugin ABI: host={ABI}, plugin={rejected}")),
            "{error}"
        );
    }
    let mut other_target = plugin_annotations(ABI);
    other_target.insert(
        annotations::TARGET_TRIPLE.into(),
        "x86_64-unknown-linux-gnu".into(),
    );
    assert!(!resolver.is_compatible(&other_target));
}

#[tokio::test]
async fn floating_resolution_skips_incompatible_and_undeclared_artifacts() {
    let mut undeclared_abi = plugin_annotations(ABI);
    undeclared_abi.remove(annotations::ABI_VERSION);
    let registry = TestRegistry::new(
        "plugin/counter",
        &[
            ("1.0.0-darwin-arm64", plugin_annotations(ABI)),
            ("1.1.0-darwin-arm64", plugin_annotations(&newer_minor())),
            ("1.2.0-darwin-arm64", undeclared_abi),
            ("1.4.0-dev.1-darwin-arm64", plugin_annotations(ABI)),
            ("9.0.0-linux-arm64", plugin_annotations(ABI)),
        ],
    );
    let client = registry.client();
    let host = host();
    let resolved = PluginResolver::new(&client, &host)
        .resolve("plugin/counter", &registry.prefix)
        .await
        .expect("older compatible artifact");
    assert_eq!(resolved.version, "1.0.0");
    assert_eq!(resolved.sdk_version, "99.1.0");
    assert_eq!(resolved.abi_version, ABI);
    assert_eq!(resolved.platform, "darwin/arm64");
    assert_eq!(resolved.filename, "libdrasi_source_counter.dylib");
    let digest = &registry.manifests["1.0.0-darwin-arm64"].1;
    assert_eq!(&resolved.digest, digest);
    assert!(resolved.reference.ends_with(digest));
    assert_eq!(
        registry.manifest_requests("1.0.0-darwin-arm64"),
        1,
        "the selected digest must come from the manifest whose annotations were checked"
    );
    let requests = registry.requests.lock().expect("requests");
    assert!(!requests
        .iter()
        .any(|path| path.contains("/manifests/9.0.0-")));
    assert!(!requests
        .iter()
        .any(|path| path.contains("/manifests/1.4.0-")));
}

#[tokio::test]
async fn explicit_incompatible_pin_fails_during_resolution() {
    let incompatible = newer_minor();
    let registry = TestRegistry::new(
        "plugin/counter",
        &[
            ("1.0.0-darwin-arm64", plugin_annotations(ABI)),
            ("1.1.0-darwin-arm64", plugin_annotations(&incompatible)),
        ],
    );
    let client = registry.client();
    let host = host();
    let resolver = PluginResolver::new(&client, &host);
    let error = resolver
        .resolve("plugin/counter:1.1.0", &registry.prefix)
        .await
        .expect_err("explicit ABI mismatch");
    assert!(
        error
            .to_string()
            .contains(&format!("plugin ABI: host={ABI}, plugin={incompatible}")),
        "{error}"
    );
    let compatible = resolver
        .resolve("plugin/counter:1.0.0", &registry.prefix)
        .await
        .expect("compatible explicit pin");
    assert_eq!(compatible.abi_version, ABI);
    assert_eq!(registry.manifest_requests("1.0.0-darwin-arm64"), 1);
}

#[tokio::test]
async fn undeclared_pin_and_floating_reference_without_compatible_candidates_fail() {
    let mut undeclared = plugin_annotations(ABI);
    undeclared.remove(annotations::ABI_VERSION);
    let registry = TestRegistry::new(
        "plugin/counter",
        &[
            ("1.0.0-darwin-arm64", undeclared),
            ("1.1.0-darwin-arm64", plugin_annotations(&newer_minor())),
        ],
    );
    let client = registry.client();
    let host = host();
    let resolver = PluginResolver::new(&client, &host);
    let pinned = resolver
        .resolve("plugin/counter:1.0.0", &registry.prefix)
        .await
        .expect_err("pin without an ABI version");
    assert!(
        pinned.to_string().contains(annotations::ABI_VERSION),
        "{pinned}"
    );
    let floating = resolver
        .resolve("plugin/counter", &registry.prefix)
        .await
        .expect_err("no compatible artifact");
    assert!(
        floating.to_string().contains("no compatible version found"),
        "{floating}"
    );
    assert!(
        floating
            .to_string()
            .contains(&format!("Host plugin ABI: {ABI}")),
        "{floating}"
    );
}

#[test]
fn test_prerelease_tags_are_parseable_but_skipped() {
    // Pre-release tags should parse as valid semver
    let v = Version::parse("0.1.8-dev.1").unwrap();
    assert!(!v.pre.is_empty());

    // Stable versions have empty pre
    let v = Version::parse("0.1.8").unwrap();
    assert!(v.pre.is_empty());

    // Explicit pre-release references (with tag) should still resolve via resolve_exact
    let parsed = PluginReference::parse(
        "plugin/source-postgres:0.1.8-dev.1",
        "ghcr.io/drasi-project",
    );
    assert!(parsed.is_ok());
    let parsed = parsed.unwrap();
    assert_eq!(parsed.tag, Some("0.1.8-dev.1".to_string()));
}
