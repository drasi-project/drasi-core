// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Database containers for the database plugins' container suites: one image,
//! one readiness check and one creation attribution per database.
//!
//! [`postgres`], [`mysql`] and [`mssql`] return a request with the image, the
//! credentials and the server's readiness log line. A suite adds its own server
//! arguments, files or port mapping through [`DatabaseRequest::with`], then
//! [`DatabaseRequest::start`] records the creation in the
//! [`fixture_attribution`](crate::fixture_attribution) receipts (when
//! `DRASI_TEST_OWNER_TOKEN` and `DRASI_TEST_RECEIPT_DIR` are set), starts the
//! container and waits until it publishes its port and accepts TCP
//! connections. Dropping the [`DatabaseContainer`] removes the container and
//! its anonymous volumes.

use crate::fixture_attribution::{Attribution, Fixture};
use anyhow::{Context, Result};
use std::time::Duration;
use testcontainers::{
    core::{wait::LogWaitStrategy, WaitFor},
    runners::AsyncRunner,
    ContainerAsync, GenericImage,
};
/// The request settings a suite applies through [`DatabaseRequest::with`].
pub use testcontainers::{
    core::{ContainerPort, Mount},
    ContainerRequest, ImageExt,
};

/// The PostgreSQL image of every PostgreSQL suite.
pub const POSTGRES_IMAGE: (&str, &str) = ("postgres", "16-alpine");
/// The `postgres` superuser's password.
pub const POSTGRES_PASSWORD: &str = "postgres";
/// The `root` user's password of every MySQL fixture.
pub const MYSQL_PASSWORD: &str = "plugin-test";
/// The database every MySQL fixture creates.
pub const MYSQL_DATABASE: &str = "test";
/// The SQL Server image unless `DRASI_MSSQL_TEST_IMAGE` names another.
pub const MSSQL_IMAGE: (&str, &str) = ("mcr.microsoft.com/mssql/server", "2022-CU22-ubuntu-22.04");
/// The environment variable that selects another SQL Server image.
pub const MSSQL_IMAGE_ENV: &str = "DRASI_MSSQL_TEST_IMAGE";

/// The log line of a PostgreSQL server that accepts connections; the image
/// prints it twice, the second time for the final server.
pub const POSTGRES_READY: &str = "database system is ready to accept connections";
/// The log line of the final MySQL server (8.4 and 5.7), listening on 3306;
/// the initialization server listens on port 0.
pub const MYSQL_READY: &str = "port: 3306  MySQL Community Server";
/// The log line of a SQL Server that accepts client connections.
pub const MSSQL_READY: &str = "SQL Server is now ready for client connections";

/// How long a started container may take to publish its port and accept a
/// TCP connection after its readiness log line.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(60);

/// The MySQL server versions the suites run against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MySqlVersion {
    /// MySQL 8.4 LTS.
    V8_4,
    /// MySQL 5.7, for the binary-log format differences of older servers
    /// (an amd64 image, emulated on other hosts).
    V5_7,
}

impl MySqlVersion {
    /// The image name and tag.
    pub fn image(self) -> (&'static str, &'static str) {
        match self {
            Self::V8_4 => ("mysql", "8.4"),
            Self::V5_7 => ("mysql", "5.7.44"),
        }
    }

    /// The platform the image must run as, when not the host's.
    pub fn platform(self) -> Option<&'static str> {
        match self {
            Self::V8_4 => None,
            Self::V5_7 => Some("linux/amd64"),
        }
    }
}

/// Whether a server accepts TCP connections on the loopback `port`. A
/// container that prints its ready line may still be binding its socket.
pub async fn accepts_connections(port: u16) -> bool {
    tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok()
}

type Configure = Box<dyn FnOnce(ContainerRequest<GenericImage>) -> ContainerRequest<GenericImage>>;

/// A database container to start.
pub struct DatabaseRequest {
    fixture: &'static str,
    port: u16,
    image: GenericImage,
    settings: Vec<Configure>,
}

impl DatabaseRequest {
    /// `ready` is the log line of a server that accepts connections.
    fn new(fixture: &'static str, image: GenericImage, port: u16, ready: LogWaitStrategy) -> Self {
        Self {
            fixture,
            port,
            image: image
                .with_exposed_port(ContainerPort::Tcp(port))
                .with_wait_for(WaitFor::log(ready)),
            settings: Vec::new(),
        }
    }
}

/// PostgreSQL ([`POSTGRES_IMAGE`]) with the `postgres` superuser's password
/// [`POSTGRES_PASSWORD`]. The image restarts the server once after
/// initialization; readiness waits for the second start.
pub fn postgres() -> DatabaseRequest {
    let (name, tag) = POSTGRES_IMAGE;
    DatabaseRequest::new(
        "postgres",
        GenericImage::new(name, tag),
        5432,
        LogWaitStrategy::stdout_or_stderr(POSTGRES_READY).with_times(2),
    )
    .with(|request| request.with_env_var("POSTGRES_PASSWORD", POSTGRES_PASSWORD))
}

/// MySQL `version` with the database [`MYSQL_DATABASE`] and the `root`
/// password [`MYSQL_PASSWORD`]. The server arguments (binary log, server ID,
/// GTID) are the suite's; readiness waits for the server listening on 3306,
/// not the initialization server.
pub fn mysql(version: MySqlVersion) -> DatabaseRequest {
    let (name, tag) = version.image();
    let platform = version.platform();
    DatabaseRequest::new(
        "mysql",
        GenericImage::new(name, tag),
        3306,
        LogWaitStrategy::stdout_or_stderr(MYSQL_READY),
    )
    .with(move |request| {
        let request = request
            .with_env_var("MYSQL_ROOT_PASSWORD", MYSQL_PASSWORD)
            .with_env_var("MYSQL_DATABASE", MYSQL_DATABASE);
        match platform {
            Some(platform) => request.with_platform(platform),
            None => request,
        }
    })
}

/// SQL Server ([`MSSQL_IMAGE`] or `DRASI_MSSQL_TEST_IMAGE`), Developer
/// edition with the SQL Server Agent (needed by change data capture), and
/// the `sa` password `sa_password`. The image is amd64 only; it is emulated
/// on other hosts, so startup may take minutes.
pub fn mssql(sa_password: &str) -> DatabaseRequest {
    let (name, tag) = MSSQL_IMAGE;
    let image = std::env::var(MSSQL_IMAGE_ENV)
        .ok()
        .and_then(|image| {
            image
                .rsplit_once(':')
                .map(|(name, tag)| GenericImage::new(name, tag))
        })
        .unwrap_or_else(|| GenericImage::new(name, tag));
    let sa_password = sa_password.to_owned();
    DatabaseRequest::new(
        "mssql",
        image,
        1433,
        LogWaitStrategy::stdout_or_stderr(MSSQL_READY),
    )
    .with(move |request| {
        request
            .with_platform("linux/amd64")
            .with_env_var("ACCEPT_EULA", "Y")
            .with_env_var("MSSQL_PID", "Developer")
            .with_env_var("MSSQL_AGENT_ENABLED", "true")
            .with_env_var("MSSQL_SA_PASSWORD", sa_password)
            .with_startup_timeout(Duration::from_secs(300))
    })
}

impl DatabaseRequest {
    /// Applies a suite's own settings: server arguments (`with_cmd`), files
    /// or a fixed host port (`with_mapped_port`).
    pub fn with(
        mut self,
        configure: impl FnOnce(ContainerRequest<GenericImage>) -> ContainerRequest<GenericImage>
            + 'static,
    ) -> Self {
        self.settings.push(Box::new(configure));
        self
    }

    /// The server arguments.
    pub fn with_args(self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        self.with(|request| request.with_cmd(args))
    }

    /// Replaces the image's entrypoint, for a suite that prepares files
    /// before running the image's own entrypoint.
    pub fn with_entrypoint(mut self, entrypoint: &str) -> Self {
        self.image = self.image.with_entrypoint(entrypoint);
        self
    }

    /// Starts the container for the suite at `source` (recorded in the
    /// attribution receipts), and waits until it accepts connections.
    pub async fn start(self, source: &'static str) -> Result<DatabaseContainer> {
        let Self {
            fixture,
            port,
            image,
            settings,
        } = self;
        let mut request = settings
            .into_iter()
            .fold(ContainerRequest::from(image), |request, configure| {
                configure(request)
            });
        let attribution =
            Attribution::from_env(Fixture::new(fixture, request.descriptor(), source, 1))?;
        if let Some(owner) = &attribution {
            request = request
                .with_container_name(owner.container_name(1))
                .with_labels(owner.labels(1));
            owner.record_intent(1)?;
        }
        let container = request
            .start()
            .await
            .with_context(|| format!("start the {fixture} fixture"))?;
        if let Some(owner) = &attribution {
            owner.record_started(1, container.id())?;
        }
        let host_port = tokio::time::timeout(ACCEPT_TIMEOUT, async {
            // Some engines publish the port binding after the container
            // reports running.
            let host_port = loop {
                if let Some(host_port) = container.ports().await?.map_to_host_port_ipv4(port) {
                    break host_port;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            };
            while !accepts_connections(host_port).await {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Result::<u16>::Ok(host_port)
        })
        .await
        .with_context(|| {
            format!(
                "{fixture} fixture {} did not accept connections",
                container.id()
            )
        })??;
        Ok(DatabaseContainer {
            container,
            port: host_port,
        })
    }
}

/// A started database container. Dropping it removes the container and its
/// anonymous volumes.
pub struct DatabaseContainer {
    container: ContainerAsync<GenericImage>,
    port: u16,
}

impl DatabaseContainer {
    /// The engine's full container ID, for `exec`, `stop` or `kill`.
    pub fn id(&self) -> &str {
        self.container.id()
    }

    /// The loopback (`127.0.0.1`) host port of the database.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The container, for engine operations such as stop and start.
    pub fn container(&self) -> &ContainerAsync<GenericImage> {
        &self.container
    }

    /// Removes the container and its anonymous volumes now.
    pub async fn remove(self) -> Result<()> {
        Ok(self.container.rm().await?)
    }
}
