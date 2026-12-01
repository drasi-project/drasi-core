// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::lifecycle_ctx;

use super::direct::PostgresSnapshot;
use super::*;
use drasi_plugin_sdk::testing::network::{TestCa, Usage};

/// A certificate, CA or handshake failure reported by the TLS layer.
fn tls_failure(cause: &(dyn std::error::Error + 'static)) -> bool {
    cause.is::<rustls::Error>() || cause.is::<rustls::pki_types::pem::Error>()
}

pub(super) struct Certificates {
    ca: String,
    server: String,
    key: String,
}

impl Certificates {
    pub(super) fn new(expired: bool) -> Result<Self> {
        let ca = TestCa::valid_for_days("Drasi PostgreSQL fixture CA", -14, 7);
        let server = ca.issue_valid_for_days(
            &["localhost"],
            Usage::Server,
            -7,
            if expired { -1 } else { 7 },
        );
        Ok(Self {
            ca: ca.certificate_pem(),
            server: server.certificate,
            key: server.private_key,
        })
    }

    pub(super) async fn database(&self) -> Result<Database> {
        let (server, key) = (
            self.server.clone().into_bytes(),
            self.key.clone().into_bytes(),
        );
        let container = postgres()
            .with_entrypoint("/bin/sh")
            .with(|request| {
                request
                    .with_copy_to("/tmp/plugin-server.crt", server)
                    .with_copy_to("/tmp/plugin-server.key", key)
                    .with_cmd([
                        "-c",
                        "chown postgres:postgres /tmp/plugin-server.key && \
                         chmod 600 /tmp/plugin-server.key && \
                         exec docker-entrypoint.sh postgres -c wal_level=logical \
                         -c wal_sender_timeout=1500 -c ssl=on \
                         -c ssl_cert_file=/tmp/plugin-server.crt -c ssl_key_file=/tmp/plugin-server.key",
                    ])
            })
            .start(FIXTURE_SOURCE)
            .await?;
        let mut database = Database::from_container(container).await?;
        database.config.host = "localhost".into();
        database.config.ssl_mode = SslMode::Require;
        database.config.tls_ca_pem = Some(self.ca.clone());
        Ok(database)
    }
}

#[cfg(unix)]
#[test]
fn generated_tls_chain_is_accepted_by_openssl_and_rejects_an_unrelated_ca() -> Result<()> {
    let certificates = Certificates::new(false)?;
    let unrelated = Certificates::new(false)?;
    let directory = tempfile::tempdir()?;
    let ca = directory.path().join("ca.pem");
    let other = directory.path().join("other-ca.pem");
    let server = directory.path().join("server.pem");
    std::fs::write(&ca, certificates.ca)?;
    std::fs::write(&other, unrelated.ca)?;
    std::fs::write(&server, certificates.server)?;
    for (authority, valid) in [(&ca, true), (&other, false)] {
        let output = std::process::Command::new("openssl")
            .arg("verify")
            .arg("-CAfile")
            .arg(authority)
            .arg(&server)
            .output()
            .context("TLS fixture checks require the OpenSSL command-line tool")?;
        assert_eq!(
            output.status.success(),
            valid,
            "certificate-chain verification: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

fn paired(
    config: PostgresTransactionConfig,
    owner: Arc<QuerySourceProgress>,
    initialize: bool,
) -> Result<(PostgresTransactionSource, Option<Arc<PostgresSnapshot>>)> {
    if initialize {
        let (source, snapshot) = PostgresTransactionSource::coordinated(
            ComponentId::try_new("9822e285-3fa0-54e3-82b5-58fa220b5f79")?,
            StreamId::try_new("changes")?,
            super::coordinated_config(&config),
            owner,
        )?;
        Ok((source, Some(snapshot)))
    } else {
        Ok((source(config, owner)?, None))
    }
}

pub(super) async fn retired(database: &Database) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let count: i64 = database
                .client()
                .query_one(
                    "SELECT COUNT(*) FROM pg_stat_activity WHERE pid<>pg_backend_pid() \
                 AND backend_type IN ('client backend','walsender')",
                    &[],
                )
                .await?
                .get(0);
            if count == 0 {
                return Result::<()>::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("TLS sessions did not retire")?
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_verified_tls_streams_initial_and_live_state_and_recovers() -> Result<()> {
    let certificates = Certificates::new(false)?;
    for initialize in [false, true] {
        let mut database = certificates.database().await?;
        if !initialize {
            database.config.ssl_mode = SslMode::Prefer;
        }
        let path = tempfile::tempdir()?;
        if initialize {
            database
                .client()
                .batch_execute("INSERT INTO person VALUES (1,'initial')")
                .await?;
        }
        {
            let owner = progress();
            let (mut source, snapshot) =
                paired(database.config.clone(), owner.clone(), initialize)?;
            let mut query = query(path.path(), owner).await?;
            if let Some(snapshot) = snapshot {
                query = query.with_bootstrap(snapshot);
            }
            query.start(&lifecycle_ctx::start()).await?;
            assert_eq!(rows(&query).len(), usize::from(initialize));
            source.start(&lifecycle_ctx::start()).await?;
            let sessions = database
                .client()
                .query(
                    "SELECT s.ssl FROM pg_stat_ssl s JOIN pg_stat_activity a USING (pid) \
                 WHERE a.backend_type='walsender'",
                    &[],
                )
                .await?;
            assert!(!sessions.is_empty());
            assert!(sessions.iter().all(|row| row.get::<_, bool>(0)));
            database
                .client()
                .batch_execute("INSERT INTO person VALUES (2,'live')")
                .await?;
            apply(&mut query, next(&mut source).await?).await?;
            assert_eq!(rows(&query).len(), usize::from(initialize) + 1);
            source.stop(&lifecycle_ctx::stop()).await?;
            query.stop(&lifecycle_ctx::stop()).await?;
        }
        retired(&database).await?;
        database
            .client()
            .batch_execute("INSERT INTO person VALUES (3,'offline')")
            .await?;
        {
            let owner = progress();
            let (mut source, snapshot) =
                paired(database.config.clone(), owner.clone(), initialize)?;
            let mut query = query(path.path(), owner).await?;
            if let Some(snapshot) = snapshot {
                query = query.with_bootstrap(snapshot);
            }
            query.start(&lifecycle_ctx::start()).await?;
            source.start(&lifecycle_ctx::start()).await?;
            apply(&mut query, next(&mut source).await?).await?;
            assert_eq!(rows(&query).len(), usize::from(initialize) + 2);
            source.stop(&lifecycle_ctx::stop()).await?;
            query.stop(&lifecycle_ctx::stop()).await?;
        }
        retired(&database).await?;
        database.shutdown().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_tls_rejects_untrusted_wrong_host_and_invalid_ca_without_progress() -> Result<()> {
    let certificates = Certificates::new(false)?;
    let database = certificates.database().await?;
    let unrelated = Certificates::new(false)?;
    let path = tempfile::tempdir()?;
    let owner = progress();
    let mut query = query(path.path(), owner.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    for mode in [SslMode::Prefer, SslMode::Require] {
        for (host, ca) in [
            ("localhost", None),
            ("localhost", Some(unrelated.ca.clone())),
            ("127.0.0.1", Some(certificates.ca.clone())),
        ] {
            let mut config = database.config.clone();
            config.ssl_mode = mode;
            config.host = host.into();
            config.tls_ca_pem = ca;
            let mut source = source(config, owner.clone())?;
            let error = source
                .start(&lifecycle_ctx::start())
                .await
                .expect_err("invalid TLS identity");
            anyhow::ensure!(error.chain().any(tls_failure), "{error:#}");
            source.stop(&lifecycle_ctx::stop()).await?;
            assert!(owner.snapshot().checkpoints.is_empty());
            assert!(rows(&query).is_empty());
            retired(&database).await?;
        }
    }
    // The shared client TLS rules refuse these before any connection: an
    // invalid CA, an empty or oversized value and NUL.
    for ca in [
        "not a certificate".into(),
        String::new(),
        "x".repeat(256 * 1024 + 1),
        "\0".into(),
    ] {
        let mut config = database.config.clone();
        config.tls_ca_pem = Some(ca);
        assert!(source(config, owner.clone()).is_err());
    }
    let mut previous = serde_json::to_value(&database.config)?;
    previous
        .as_object_mut()
        .context("configuration object")?
        .remove("tlsCaPem");
    assert!(
        serde_json::from_value::<PostgresTransactionConfig>(previous)?
            .tls_ca_pem
            .is_none()
    );
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_tls_rejects_expired_certificates_without_plaintext_retry() -> Result<()> {
    let certificates = Certificates::new(true)?;
    let database = certificates.database().await?;
    let path = tempfile::tempdir()?;
    let owner = progress();
    let mut query = query(path.path(), owner.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    for mode in [SslMode::Prefer, SslMode::Require] {
        let mut config = database.config.clone();
        config.ssl_mode = mode;
        let mut source = source(config, owner.clone())?;
        let error = source
            .start(&lifecycle_ctx::start())
            .await
            .expect_err("expired certificate");
        anyhow::ensure!(error.chain().any(tls_failure), "{error:#}");
        source.stop(&lifecycle_ctx::stop()).await?;
        assert!(owner.snapshot().checkpoints.is_empty());
        retired(&database).await?;
    }
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}
