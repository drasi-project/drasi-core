// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::{Context, Result};
use serde_json::{json, Value};
use shared_tests::{
    databases::{accepts_connections, MySqlVersion, MYSQL_DATABASE, MYSQL_PASSWORD, MYSQL_READY},
    fixture_attribution::{Attribution, Fixture},
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, LazyLock, Mutex, Once,
    },
    time::Duration,
};

/// Component IDs are UUIDs; fixtures name components and map each name to a
/// stable UUID (a UUID is kept as is).
pub(crate) fn fixture_id(name: &str) -> String {
    if name.len() == 36
        && name
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return name.to_owned();
    }
    let hash = |seed: u64| {
        name.bytes().fold(seed, |state, byte| {
            (state ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    };
    let hex = format!(
        "{:016x}{:016x}",
        hash(0xcbf2_9ce4_8422_2325),
        hash(0x8422_2325_cbf2_9ce4)
    );
    // The canonical hyphenated form, so stream names derived from the
    // configured component match the graph's.
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

pub(crate) struct Database {
    pub(crate) container: String,
    pub(crate) port: u16,
    pub(crate) volumes: Vec<String>,
    /// The database the fixture's SQL and plugin settings use.
    pub(crate) name: String,
    ownership: Option<Value>,
    record: Option<PathBuf>,
    /// On a shared server, this test's turn, held until [`Database::cleanup`].
    turn: Option<tokio::sync::OwnedMutexGuard<()>>,
}

/// The servers that consecutive tests of this process share, by GTID mode and
/// version (5.7), each idle between turns. They are removed when the process
/// exits.
static SHARED: Mutex<Vec<(bool, bool, Database)>> = Mutex::new(Vec::new());
/// One test at a time uses the shared servers: the tests' session checks
/// cover the whole server.
static TURN: LazyLock<Arc<tokio::sync::Mutex<()>>> = LazyLock::new(Default::default);
static SHARED_DATABASES: AtomicUsize = AtomicUsize::new(0);

extern "C" fn remove_shared_servers() {
    let servers = match SHARED.lock() {
        Ok(mut servers) => std::mem::take(&mut *servers),
        Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
    };
    for (_, _, mut server) in servers {
        if let Err(error) = server.cleanup() {
            eprintln!("shared MySQL fixture cleanup: {error:#}");
        }
    }
}

impl Database {
    pub(crate) fn evidence_directory() -> PathBuf {
        std::env::var_os("DRASI_MYSQL_FIXTURE_RECORDS")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("CARGO_TARGET_DIR")
                    .map(|path| PathBuf::from(path).join("plugin-mysql-fixtures"))
            })
            .unwrap_or_else(|| std::env::temp_dir().join("drasi-plugin-mysql-fixtures"))
    }
    pub(crate) async fn new() -> Result<Self> {
        Self::with_gtid(false).await
    }
    pub(crate) async fn with_gtid(gtid: bool) -> Result<Self> {
        Self::start(gtid, false).await
    }
    pub(crate) async fn start(gtid: bool, mysql57: bool) -> Result<Self> {
        Self::start_recorded(gtid, mysql57, &[], None).await
    }
    pub(crate) async fn start_recorded(
        gtid: bool,
        mysql57: bool,
        extra_arguments: &[&str],
        records: Option<&Path>,
    ) -> Result<Self> {
        let version = if mysql57 {
            MySqlVersion::V5_7
        } else {
            MySqlVersion::V8_4
        };
        let (name, tag) = version.image();
        let image = format!("{name}:{tag}");
        // The engine CLI keeps this fixture's ownership evidence (container,
        // anonymous volumes) from creation to teardown, which the shared
        // container request cannot observe.
        let attribution = Attribution::from_env(Fixture::new(
            "mysql",
            image.clone(),
            "components/host-sdk/tests/fixtures/mysql/database.rs",
            1,
        ))?;
        let mut run = tokio::process::Command::new("podman");
        run.args([
            "run",
            "--detach",
            "--publish",
            "127.0.0.1::3306",
            "--env",
            &format!("MYSQL_ROOT_PASSWORD={MYSQL_PASSWORD}"),
            "--env",
            &format!("MYSQL_DATABASE={MYSQL_DATABASE}"),
            "--label",
            "drasi.qualification=plugin-mysql-family",
        ]);
        if let Some(owner) = &attribution {
            run.args(["--name", &owner.container_name(1)]);
            for (label, value) in owner.labels(1) {
                run.args(["--label", &format!("{label}={value}")]);
            }
            owner.record_intent(1)?;
        }
        if let Some(platform) = version.platform() {
            run.args(["--platform", platform]);
        }
        let output = run
            .arg(&image)
            .args([
                "--log-bin=mysql-bin",
                "--binlog-format=ROW",
                "--binlog-row-image=FULL",
                "--server-id=1",
            ])
            .args(if mysql57 {
                &["--expire-logs-days=0"][..]
            } else {
                &[
                    "--binlog-row-metadata=FULL",
                    "--binlog-expire-logs-seconds=0",
                ][..]
            })
            .args(if gtid {
                &["--gtid-mode=ON", "--enforce-gtid-consistency=ON"][..]
            } else {
                &[]
            })
            .args(extra_arguments)
            .kill_on_drop(true)
            .output()
            .await?;
        anyhow::ensure!(
            output.status.success(),
            "Podman MySQL startup: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let container = String::from_utf8(output.stdout)?.trim().to_owned();
        anyhow::ensure!(
            container.len() == 64 && container.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid owned container ID"
        );
        if let Some(owner) = &attribution {
            owner.record_started(1, &container)?;
        }
        let mut database = Self {
            container,
            port: 0,
            volumes: Vec::new(),
            name: MYSQL_DATABASE.into(),
            ownership: None,
            record: None,
            turn: None,
        };
        database.record_ownership(records)?;
        let output = tokio::process::Command::new("podman")
            .args(["port", &database.container, "3306/tcp"])
            .output()
            .await?;
        anyhow::ensure!(output.status.success(), "MySQL fixture port unavailable");
        database.port = String::from_utf8(output.stdout)?
            .trim()
            .strip_prefix("127.0.0.1:")
            .context("loopback binding")?
            .parse()?;
        // The shared readiness: the final server's ready line, then a TCP
        // connection.
        let ready = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let logs = tokio::process::Command::new("podman")
                    .args(["logs", &database.container])
                    .output()
                    .await?;
                if (String::from_utf8_lossy(&logs.stdout).contains(MYSQL_READY)
                    || String::from_utf8_lossy(&logs.stderr).contains(MYSQL_READY))
                    && accepts_connections(database.port).await
                {
                    return Result::<()>::Ok(());
                }
                let state = tokio::process::Command::new("podman")
                    .args([
                        "inspect",
                        "--format",
                        "{{.State.Running}}",
                        &database.container,
                    ])
                    .output()
                    .await?;
                anyhow::ensure!(
                    state.status.success() && state.stdout.starts_with(b"true"),
                    "owned MySQL fixture exited before readiness"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result);
        if let Err(error) = ready {
            let logs = tokio::process::Command::new("podman")
                .args(["logs", "--tail", "40", &database.container])
                .output()
                .await;
            let diagnostic = match logs {
                Ok(logs) => format!(
                    "{} {}",
                    String::from_utf8_lossy(&logs.stdout),
                    String::from_utf8_lossy(&logs.stderr),
                ),
                Err(error) => format!("could not read fixture logs: {error}"),
            };
            return Err(error.context(format!(
                "MySQL fixture {} failed to start; ownership record {:?}; logs: {}",
                database.container, database.record, diagnostic,
            )));
        }
        Ok(database)
    }
    /// A fresh database on this process's shared server for `gtid` and
    /// `mysql57`, for a test whose statements stay in its own database and
    /// that neither stops, pauses nor purges the server, nor kills its
    /// sessions. The test has the server to itself until
    /// [`Database::cleanup`] drops the database. A server that still has
    /// sessions from an earlier test (one that failed before closing them)
    /// is replaced by a new one.
    pub(crate) async fn shared(gtid: bool, mysql57: bool) -> Result<Self> {
        let turn = TURN.clone().lock_owned().await;
        static REMOVE_AT_EXIT: Once = Once::new();
        REMOVE_AT_EXIT.call_once(|| {
            // SAFETY: `remove_shared_servers` is a plain function that stays
            // valid until the process ends.
            unsafe { libc::atexit(remove_shared_servers) };
        });
        let idle = {
            let mut servers = SHARED
                .lock()
                .map_err(|_| anyhow::anyhow!("shared MySQL servers"))?;
            servers
                .iter()
                .position(|(g, v, _)| (*g, *v) == (gtid, mysql57))
                .map(|index| servers.swap_remove(index).2)
        };
        let server = match idle {
            Some(mut server) => {
                let sessions = server
                    .sql("SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='root' AND ID<>CONNECTION_ID()")
                    .await;
                if matches!(sessions.as_deref(), Ok("0")) {
                    server
                } else {
                    server.cleanup()?;
                    Self::start(gtid, mysql57).await?
                }
            }
            None => Self::start(gtid, mysql57).await?,
        };
        let name = format!("test_{}", SHARED_DATABASES.fetch_add(1, Ordering::Relaxed));
        let created = server.sql(&format!("CREATE DATABASE {name}")).await;
        let database = Self {
            container: server.container.clone(),
            port: server.port,
            volumes: Vec::new(),
            name,
            ownership: None,
            record: None,
            turn: Some(turn),
        };
        SHARED
            .lock()
            .map_err(|_| anyhow::anyhow!("shared MySQL servers"))?
            .push((gtid, mysql57, server));
        created?;
        Ok(database)
    }
    fn record_ownership(&mut self, directory: Option<&Path>) -> Result<()> {
        let inspected = Command::new("podman")
            .args(["inspect", &self.container])
            .output()?;
        anyhow::ensure!(
            inspected.status.success(),
            "cannot inspect owned MySQL fixture {}",
            self.container
        );
        let values: Vec<Value> = serde_json::from_slice(&inspected.stdout)?;
        let value = values.first().context("owned MySQL container inspection")?;
        anyhow::ensure!(
            value["Id"].as_str() == Some(self.container.as_str())
                && value["Config"]["Labels"]["drasi.qualification"] == "plugin-mysql-family",
            "MySQL fixture ownership changed; refusing cleanup"
        );
        let mounts = value["Mounts"].as_array().context("MySQL volume mounts")?;
        self.volumes.clear();
        for mount in mounts.iter().filter(|mount| mount["Type"] == "volume") {
            let name = mount["Name"].as_str().context("owned MySQL volume name")?;
            anyhow::ensure!(
                name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "unexpected MySQL fixture volume identity"
            );
            let inspected = Command::new("podman")
                .args(["volume", "inspect", name])
                .output()?;
            anyhow::ensure!(
                inspected.status.success(),
                "cannot inspect owned MySQL volume {name}"
            );
            let volumes: Vec<Value> = serde_json::from_slice(&inspected.stdout)?;
            let volume = volumes.first().context("owned MySQL volume inspection")?;
            // Podman reports an anonymous volume in a field, Docker in a label.
            anyhow::ensure!(
                volume["Anonymous"] == true
                    || volume["Labels"]["com.docker.volume.anonymous"].is_string(),
                "MySQL fixture has a non-anonymous volume; refusing automatic volume removal"
            );
            self.volumes.push(name.to_owned());
        }
        anyhow::ensure!(
            !self.volumes.is_empty(),
            "MySQL fixture data volume missing"
        );
        let directory = directory
            .map(Path::to_path_buf)
            .unwrap_or_else(Self::evidence_directory);
        std::fs::create_dir_all(&directory)?;
        self.record = Some(directory.join(format!("{}.json", self.container)));
        self.ownership = Some(json!({
            "container":self.container,"label":"plugin-mysql-family",
            "image":value["ImageName"],"mounts":mounts,"volumes":self.volumes,"removed":false
        }));
        self.write_record(false)
    }
    fn write_record(&self, removed: bool) -> Result<()> {
        let mut record = self
            .ownership
            .clone()
            .context("MySQL ownership evidence missing")?;
        record["removed"] = json!(removed);
        if removed {
            record["remaining_owned_volume_count"] = json!(0);
            record["remaining_owned_volume_bytes"] = json!(0);
        }
        std::fs::write(
            self.record
                .as_ref()
                .context("MySQL ownership record path")?,
            serde_json::to_vec_pretty(&record)?,
        )?;
        Ok(())
    }
    pub(crate) async fn sql(&self, sql: &str) -> Result<String> {
        let output = tokio::process::Command::new("podman")
            .args([
                "exec",
                &self.container,
                "mysql",
                "-uroot",
                &format!("-p{MYSQL_PASSWORD}"),
                "--batch",
                "--skip-column-names",
                &self.name,
                "-e",
                sql,
            ])
            .kill_on_drop(true)
            .output()
            .await?;
        anyhow::ensure!(
            output.status.success(),
            "MySQL fixture SQL: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }
    pub(crate) async fn expect_count(&self, statement: &str, expected: &str) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.sql(statement).await? != expected {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Result::<()>::Ok(())
        })
        .await?
    }
    pub(crate) async fn initialize(&self) -> Result<()> {
        self.initialize_columns("id INT PRIMARY KEY,value VARCHAR(80) NOT NULL")
            .await
    }
    pub(crate) async fn initialize_columns(&self, columns: &str) -> Result<()> {
        self.sql(&format!("CREATE TABLE items({columns}); INSERT INTO items(id,value) VALUES(1,'initial'); \
            CREATE TABLE effects(query_id VARCHAR(64),id INT,value TEXT,PRIMARY KEY(query_id,id)); \
            CREATE TABLE audit(query_id VARCHAR(64),operation VARCHAR(16),id INT);\n\
            DELIMITER //\n\
            CREATE PROCEDURE effect(IN q VARCHAR(64),IN op VARCHAR(16),IN i INT,IN v TEXT) BEGIN \
            INSERT INTO audit VALUES(q,op,i); IF op='DELETE' THEN DELETE FROM effects WHERE query_id=q AND id=i; \
            ELSE INSERT INTO effects VALUES(q,i,v) ON DUPLICATE KEY UPDATE value=v; END IF; END //\n\
            CREATE PROCEDURE wait_effect(IN q VARCHAR(64)) BEGIN DO SLEEP(1); INSERT INTO audit VALUES(q,'wait',900); END //\n\
            CREATE PROCEDURE fail_effect(IN q VARCHAR(64)) BEGIN INSERT INTO audit VALUES(q,'failed',901); \
            SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='expected failure'; END //\n\
            DELIMITER ;\n")).await?;
        Ok(())
    }
    /// The flat MySQL source configuration (without `stream` and
    /// `persistent`). `retention` is kept for the tracked factories and the
    /// coordinated bootstrap providers; untracked users remove it.
    pub(crate) fn source_settings(&self) -> Value {
        json!({
            "host":"127.0.0.1","port":self.port,"database":self.name,"user":"root","password":MYSQL_PASSWORD,
            "sslMode":"disable","serverId":811,"heartbeatIntervalMs":100,
            "tables":["items"],"startFrom":"snapshot","snapshotLockTimeoutMs":5000,"retention":"server",
            "maxTransactionChanges":64,"maxTransactionBytes":1048576,"maxTransactionDurationMs":10000,
            "maxProtocolBytes":1048576,"ioTimeoutMs":10000
        })
    }
    pub(crate) fn reaction_settings(&self) -> Value {
        json!({
            "host":"127.0.0.1","sslMode":"disable","port":self.port,"database":self.name,"user":"root","password":MYSQL_PASSWORD,
            "outputs":{"left":{"component":fixture_id("left"),"port":"out"},"right":{"component":fixture_id("right"),"port":"out"}},
            "defaultTemplate":{
                "added":{"template":"CALL effect({{param output.alias}},{{param operation}},{{param after.id}},{{param after.value}})"},
                "updated":{"template":"CALL effect({{param output.alias}},{{param operation}},{{param after.id}},{{param after.value}})"},
                "deleted":{"template":"CALL effect({{param output.alias}},{{param operation}},{{param before.id}},NULL)"}
            }
        })
    }
    pub(crate) fn cleanup(&mut self) -> Result<()> {
        if self.container.is_empty() {
            return Ok(());
        }
        if self.turn.is_some() {
            let result = Command::new("podman")
                .args([
                    "exec",
                    &self.container,
                    "mysql",
                    "-uroot",
                    &format!("-p{MYSQL_PASSWORD}"),
                    "-e",
                    // A session the test left open fails the drop instead of
                    // blocking it; the next test then gets a new server.
                    &format!(
                        "SET SESSION lock_wait_timeout=10; DROP DATABASE {}",
                        self.name
                    ),
                ])
                .output()?;
            anyhow::ensure!(
                result.status.success(),
                "shared MySQL fixture database {} cleanup failed: {}",
                self.name,
                String::from_utf8_lossy(&result.stderr)
            );
            self.container.clear();
            self.turn = None;
            return Ok(());
        }
        if self.ownership.is_none() {
            self.record_ownership(None)?;
        }
        let result = Command::new("podman")
            .args(["rm", "--force", "--volumes", &self.container])
            .output()?;
        anyhow::ensure!(
            result.status.success(),
            "owned MySQL fixture cleanup failed; evidence {:?}: {}",
            self.record,
            String::from_utf8_lossy(&result.stderr)
        );
        self.container.clear();
        for name in &self.volumes {
            anyhow::ensure!(
                !volume_exists(name)?,
                "owned MySQL volume {name} remains or cannot be verified; evidence {:?}",
                self.record,
            );
        }
        self.write_record(true)?;
        Ok(())
    }
}
/// Whether the engine has the volume `name`, with a command that Podman and
/// Docker both have.
pub(crate) fn volume_exists(name: &str) -> Result<bool> {
    let listed = Command::new("podman")
        .args(["volume", "ls", "--quiet", "--filter"])
        .arg(format!("name={name}"))
        .output()?;
    anyhow::ensure!(listed.status.success(), "cannot list the engine's volumes");
    Ok(String::from_utf8(listed.stdout)?
        .lines()
        .any(|listed| listed == name))
}
impl Drop for Database {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            log::error!("MySQL fixture cleanup: {error:#}");
        }
    }
}
