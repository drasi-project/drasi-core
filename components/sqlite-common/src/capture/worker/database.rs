// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The worker's database connection: initialization, statements,
//! transactions and capture.

use super::*;
use drasi_contracts::sync::MutexExt;
use rusqlite::fallible_iterator::FallibleIterator;

pub(super) struct Database {
    pub(super) connection: Connection,
    pub(super) config: SqliteConfig,
    pub(super) capture: Arc<Mutex<Capture>>,
    pub(super) authorization: Arc<Mutex<AuthorizationState>>,
    pub(super) journal: Option<super::super::journal::Journal>,
    pub(super) fenced: bool,
    pub(super) schema_version: Cell<Option<i64>>,
    /// The capture identity element IDs are bound to; the journal records it.
    pub(super) identity: super::super::identity::CaptureIdentity,
    /// The reserved objects present when the first transaction began, after
    /// any journal was opened.
    pub(super) reserved: std::cell::RefCell<Option<std::collections::BTreeSet<String>>>,
    /// The schema version when the current transaction began.
    pub(super) begun_version: Cell<Option<i64>>,
}

/// Runs `initSql` with a guard that keeps it away from the source's own
/// journal objects, attached databases and extensions. Everything else,
/// including DDL and pragmas, is allowed: the regular authorizer is installed
/// afterwards.
pub(super) fn run_init_sql(connection: &mut Connection, sql: &str) -> Result<()> {
    connection.authorizer(Some(|context: AuthContext<'_>| {
        let reserved = |name: Option<&str>| {
            name.is_some_and(|name| name.to_ascii_lowercase().starts_with("__drasi_"))
        };
        match context.action {
            AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
            AuthAction::Function { function_name }
                if function_name.eq_ignore_ascii_case("load_extension") =>
            {
                Authorization::Deny
            }
            _ => match init_object(&context.action) {
                Some(name) if reserved(Some(name)) => Authorization::Deny,
                _ => Authorization::Allow,
            },
        }
    }))?;
    let result = connection
        .execute_batch(sql)
        .context("SQLite initSql failed");
    connection.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
    result?;
    anyhow::ensure!(
        connection.is_autocommit(),
        "SQLite initSql left a transaction open"
    );
    Ok(())
}

/// The object an authorizer action names, for the `initSql` reserved-name guard.
pub(super) fn init_object<'a>(action: &AuthAction<'a>) -> Option<&'a str> {
    match *action {
        AuthAction::Read { table_name, .. }
        | AuthAction::Insert { table_name }
        | AuthAction::Update { table_name, .. }
        | AuthAction::Delete { table_name }
        | AuthAction::CreateTable { table_name }
        | AuthAction::DropTable { table_name }
        | AuthAction::AlterTable { table_name, .. }
        | AuthAction::Analyze { table_name }
        | AuthAction::CreateTempTable { table_name }
        | AuthAction::DropTempTable { table_name } => Some(table_name),
        AuthAction::CreateIndex { index_name, .. }
        | AuthAction::DropIndex { index_name, .. }
        | AuthAction::CreateTempIndex { index_name, .. }
        | AuthAction::DropTempIndex { index_name, .. }
        | AuthAction::Reindex { index_name } => Some(index_name),
        AuthAction::CreateTrigger { trigger_name, .. }
        | AuthAction::DropTrigger { trigger_name, .. }
        | AuthAction::CreateTempTrigger { trigger_name, .. }
        | AuthAction::DropTempTrigger { trigger_name, .. } => Some(trigger_name),
        AuthAction::CreateView { view_name }
        | AuthAction::DropView { view_name }
        | AuthAction::CreateTempView { view_name }
        | AuthAction::DropTempView { view_name } => Some(view_name),
        _ => None,
    }
}

impl Database {
    pub(super) fn open(
        config: SqliteConfig,
        options: &SqliteConnectionOptions,
        source: ComponentId,
        interrupt: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self> {
        options.validate(&config)?;
        let mut connection = match &config.path {
            Some(path) => Connection::open(path)?,
            None => Connection::open_in_memory()?,
        };
        connection.busy_timeout(config.transactions.duration())?;
        connection.set_limit(
            Limit::SQLITE_LIMIT_SQL_LENGTH,
            i32::try_from(config.max_sql_bytes.get())?,
        )?;
        connection.set_limit(
            Limit::SQLITE_LIMIT_LENGTH,
            i32::try_from(config.transactions.max_bytes.get())?,
        )?;
        connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;")?;
        if config.replay.is_some() {
            let file: String = connection.query_row(
                "SELECT file FROM pragma_database_list WHERE name='main'",
                [],
                |row| row.get(0),
            )?;
            anyhow::ensure!(
                !file.is_empty(),
                "SQLite replay requires an actual persistent database file"
            );
            connection.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA locking_mode=EXCLUSIVE; PRAGMA synchronous=FULL; BEGIN EXCLUSIVE; COMMIT;")?;
            if let Some(sql) = &options.init_sql {
                run_init_sql(&mut connection, sql)?;
            }
        } else {
            if options.wal {
                let mode: String =
                    connection.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
                anyhow::ensure!(
                    mode.eq_ignore_ascii_case("wal"),
                    "SQLite could not enable WAL mode (journal_mode is {mode})"
                );
            }
            if let Some(sql) = &options.init_sql {
                run_init_sql(&mut connection, sql)?;
            }
            let has_journal: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE lower(substr(name,1,8))='__drasi_')",
                [], |row| row.get(0),
            )?;
            anyhow::ensure!(
                !has_journal,
                "SQLite cannot disable replay on a journal-owned database"
            );
        }
        let capture = Arc::new(Mutex::new(Capture {
            source,
            tables: BTreeMap::new(),
            changes: Vec::new(),
            bytes: 0,
            markers: Vec::new(),
            failure: None,
            limits: config.transactions,
            deadline: None,
            timestamp: Utc::now(),
        }));
        let authorization = Arc::new(Mutex::new(AuthorizationState::default()));
        let auth = authorization.clone();
        connection.authorizer(Some(move |context: AuthContext<'_>| {
            let Ok(mut state) = auth.lock() else {
                return Authorization::Deny;
            };
            if state.internal {
                return Authorization::Allow;
            }
            let reserved = |name: &str| name.to_ascii_lowercase().starts_with("__drasi_");
            match context.action {
                AuthAction::Transaction { .. }
                | AuthAction::Pragma { .. }
                | AuthAction::Attach { .. }
                | AuthAction::Detach { .. }
                | AuthAction::CreateVtable { .. }
                | AuthAction::DropVtable { .. }
                | AuthAction::CreateTempTable { .. }
                | AuthAction::DropTempTable { .. }
                | AuthAction::CreateTempIndex { .. }
                | AuthAction::DropTempIndex { .. }
                | AuthAction::CreateTempTrigger { .. }
                | AuthAction::DropTempTrigger { .. }
                | AuthAction::CreateTempView { .. }
                | AuthAction::DropTempView { .. } => Authorization::Deny,
                AuthAction::Savepoint {
                    operation,
                    savepoint_name,
                } => {
                    if !state.scoped {
                        return Authorization::Deny;
                    }
                    state.savepoint = match operation {
                        TransactionOperation::Begin => {
                            Some(Savepoint::Begin(savepoint_name.into()))
                        }
                        TransactionOperation::Rollback => {
                            Some(Savepoint::Rollback(savepoint_name.into()))
                        }
                        TransactionOperation::Release => {
                            Some(Savepoint::Release(savepoint_name.into()))
                        }
                        _ => return Authorization::Deny,
                    };
                    Authorization::Allow
                }
                AuthAction::Read { table_name, .. }
                | AuthAction::Insert { table_name }
                | AuthAction::Update { table_name, .. }
                | AuthAction::Delete { table_name }
                | AuthAction::CreateTable { table_name }
                // Schema changes are checked against the capture identity at
                // commit: only one that would orphan element IDs is refused.
                | AuthAction::AlterTable { table_name, .. }
                | AuthAction::DropTable { table_name }
                | AuthAction::Analyze { table_name } => {
                    if reserved(table_name) {
                        Authorization::Deny
                    } else {
                        Authorization::Allow
                    }
                }
                AuthAction::CreateIndex {
                    index_name,
                    table_name,
                }
                | AuthAction::DropIndex {
                    index_name,
                    table_name,
                } => {
                    if reserved(index_name) || reserved(table_name) {
                        Authorization::Deny
                    } else {
                        Authorization::Allow
                    }
                }
                AuthAction::CreateTrigger {
                    trigger_name,
                    table_name,
                }
                | AuthAction::DropTrigger {
                    trigger_name,
                    table_name,
                } => {
                    if reserved(trigger_name) || reserved(table_name) {
                        Authorization::Deny
                    } else {
                        Authorization::Allow
                    }
                }
                AuthAction::CreateView { view_name } | AuthAction::DropView { view_name } => {
                    if reserved(view_name) {
                        Authorization::Deny
                    } else {
                        Authorization::Allow
                    }
                }
                AuthAction::Reindex { index_name } => {
                    if reserved(index_name) {
                        Authorization::Deny
                    } else {
                        Authorization::Allow
                    }
                }
                AuthAction::Function { function_name } => {
                    if function_name.eq_ignore_ascii_case("load_extension") {
                        Authorization::Deny
                    } else {
                        Authorization::Allow
                    }
                }
                AuthAction::Select | AuthAction::Recursive => Authorization::Allow,
                _ => Authorization::Deny,
            }
        }))?;
        let state = capture.clone();
        let allowed = config.tables.clone();
        connection.preupdate_hook(Some(
            move |_, database: &str, table: &str, case: &PreUpdateCase| {
                if database != "main"
                    || table.starts_with("sqlite_")
                    || table.starts_with("__drasi_")
                    || (!allowed.is_empty() && !allowed.iter().any(|name| name == table))
                {
                    return;
                }
                // A poisoned capture records nothing more: the commit hook
                // below refuses the transaction.
                if let Ok(mut capture) = state.lock_checked("SQLite capture") {
                    if capture.failure.is_none() {
                        if let Err(error) = capture.capture(table, case) {
                            capture.failure = Some(error);
                        }
                    }
                }
            },
        ))?;
        let state = capture.clone();
        connection.commit_hook(Some(move || {
            // Rolls back a failed or poisoned capture.
            state
                .lock_checked("SQLite capture")
                .map_or(true, |capture| capture.failure.is_some())
        }))?;
        let state = capture.clone();
        let auth = authorization.clone();
        connection.progress_handler(
            1000,
            Some(move || {
                // Poisoned state fails closed: not internal, and interrupted.
                if auth
                    .lock_checked("SQLite authorization")
                    .is_ok_and(|state| state.internal)
                {
                    return false;
                }
                interrupt()
                    || state.lock_checked("SQLite capture").map_or(true, |state| {
                        state
                            .deadline
                            .is_some_and(|deadline| Instant::now() >= deadline)
                    })
            }),
        )?;
        let mut database = Self {
            connection,
            config,
            capture,
            authorization,
            journal: None,
            fenced: false,
            schema_version: Cell::new(None),
            identity: super::super::identity::CaptureIdentity::new(&BTreeMap::new()),
            reserved: std::cell::RefCell::new(None),
            begun_version: Cell::new(None),
        };
        database.identity = database.current_identity()?;
        Ok(database)
    }

    /// The names of the source's reserved (`__drasi_`) schema objects.
    pub(super) fn reserved_objects(&self) -> Result<std::collections::BTreeSet<String>> {
        self.internal(|connection| {
            let mut statement = connection.prepare(
                "SELECT name FROM sqlite_schema WHERE lower(substr(name,1,8))='__drasi_'",
            )?;
            let names = statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(names)
        })
    }

    /// The capture identity of the current schema.
    pub(super) fn current_identity(&self) -> Result<super::super::identity::CaptureIdentity> {
        self.refresh_tables()?;
        Ok(super::super::identity::CaptureIdentity::new(
            &self.capture.lock_checked("SQLite capture")?.tables,
        ))
    }

    pub(super) fn internal<T>(&self, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.authorization
            .lock_checked("SQLite authorizer")?
            .internal = true;
        let result = work(&self.connection);
        self.authorization
            .lock_checked("SQLite authorizer")?
            .internal = false;
        result
    }
    pub(super) fn sql_internal(&self, sql: &str) -> Result<()> {
        self.internal(|connection| {
            connection.execute_batch(sql)?;
            Ok(())
        })
    }
    pub(super) fn refresh_tables(&self) -> Result<()> {
        let version: i64 = self.internal(|connection| {
            Ok(connection.query_row("PRAGMA main.schema_version", [], |row| row.get(0))?)
        })?;
        if self.schema_version.get() == Some(version) {
            return Ok(());
        }
        let tables = self.internal(|connection| {
            crate::read_table_schemas(
                connection,
                &self.config.tables,
                &self.config.table_keys,
                self.config.transactions.max_changes.get(),
                self.config.transactions.max_bytes.get(),
            )
        })?;
        self.capture.lock_checked("SQLite capture")?.tables = tables;
        self.schema_version.set(Some(version));
        Ok(())
    }
    pub(super) fn begin(&self) -> Result<Instant> {
        let deadline = Instant::now()
            .checked_add(self.config.transactions.duration())
            .context("SQLite transaction deadline overflow")?;
        {
            let mut capture = self.capture.lock_checked("SQLite capture")?;
            capture.clear();
            capture.timestamp = Utc::now();
            capture.deadline = Some(deadline);
        }
        self.sql_internal("BEGIN IMMEDIATE")?;
        self.refresh_tables()?;
        if self.reserved.borrow().is_none() {
            *self.reserved.borrow_mut() = Some(self.reserved_objects()?);
        }
        self.begun_version.set(self.schema_version.get());
        self.authorization.lock_checked("SQLite authorizer")?.scoped = true;
        Ok(deadline)
    }
    pub(super) fn rollback(&self) -> Result<()> {
        if !self.connection.is_autocommit() {
            self.sql_internal("ROLLBACK")?;
        }
        anyhow::ensure!(
            self.connection.is_autocommit(),
            "SQLite rollback did not restore autocommit"
        );
        self.authorization.lock_checked("SQLite authorizer")?.scoped = false;
        self.capture.lock_checked("SQLite capture")?.clear();
        self.refresh_tables()
    }
    pub(super) fn check_capture(&self) -> Result<()> {
        let mut capture = self.capture.lock_checked("SQLite capture")?;
        if let Some(error) = capture.failure.take() {
            return Err(error);
        }
        anyhow::ensure!(
            capture
                .deadline
                .is_none_or(|deadline| Instant::now() < deadline),
            "SQLite transaction deadline exceeded"
        );
        Ok(())
    }
    pub(super) fn execute(&self, sql: &str, params: &[SqliteParam], script: bool) -> Result<usize> {
        let mut batch = Batch::new(&self.connection, sql);
        let mut count = 0usize;
        let mut statements = 0usize;
        loop {
            self.authorization
                .lock_checked("SQLite authorizer")?
                .savepoint = None;
            let Some(mut statement) = batch.next()? else {
                break;
            };
            statements += 1;
            anyhow::ensure!(
                script || statements == 1,
                "execute accepts exactly one SQLite statement"
            );
            let values = values(params);
            let result = statement.execute(rusqlite::params_from_iter(values.iter()));
            self.check_capture()?;
            count = count
                .checked_add(result?)
                .context("SQLite affected-row count overflow")?;
            drop(statement);
            let savepoint = self
                .authorization
                .lock_checked("SQLite authorizer")?
                .savepoint
                .take();
            if let Some(command) = savepoint {
                self.capture
                    .lock_checked("SQLite capture")?
                    .savepoint(command)?;
            }
            self.refresh_tables()?;
        }
        anyhow::ensure!(statements > 0, "SQLite statement is empty");
        Ok(count)
    }
    pub(super) fn query(&self, sql: &str, params: &[SqliteParam]) -> Result<Vec<SqliteRow>> {
        self.authorization
            .lock_checked("SQLite authorizer")?
            .savepoint = None;
        let mut batch = Batch::new(&self.connection, sql);
        let mut statement = batch.next()?.context("SQLite query is empty")?;
        anyhow::ensure!(
            self.authorization
                .lock_checked("SQLite authorizer")?
                .savepoint
                .is_none(),
            "SQLite query API cannot change savepoints"
        );
        anyhow::ensure!(
            statement.readonly(),
            "SQLite query API accepts only read-only statements"
        );
        anyhow::ensure!(
            batch.next()?.is_none(),
            "SQLite query API accepts exactly one statement"
        );
        let deadline = self.capture.lock_checked("SQLite capture")?.deadline;
        let result = read_rows(&mut statement, params, self.config.transactions, deadline)?;
        self.check_capture()?;
        Ok(result)
    }
    pub(super) fn committed(
        &mut self,
        stream: &StreamId,
        sequence: u64,
    ) -> Result<Option<OutputEnvelope>> {
        self.check_capture()?;
        let (source, changes, timestamp) = {
            let mut capture = self.capture.lock_checked("SQLite capture")?;
            (
                capture.source.clone(),
                std::mem::take(&mut capture.changes),
                capture.timestamp,
            )
        };
        let payload = if changes.is_empty() {
            None
        } else {
            Some(match self.config.output {
                SqliteOutput::Changes => {
                    let envelope = GraphChangeCodec::encode_changes(
                        &changes,
                        stream.clone(),
                        sequence,
                        Some(timestamp),
                    )?;
                    anyhow::ensure!(
                        bincode::serialized_size(&changes)?
                            <= self.config.transactions.max_bytes.get() as u64,
                        "SQLite output byte limit exceeded"
                    );
                    Pending::Changes(envelope)
                }
                SqliteOutput::Transactions => {
                    let mut builder =
                        SourceTransactionBuilder::new(&source, self.config.transactions)?;
                    for change in changes {
                        builder.push(change)?;
                    }
                    let identity = match &self.journal {
                        Some(journal) => journal.identity(
                            journal
                                .head
                                .checked_add(1)
                                .context("SQLite journal sequence exhausted")?,
                        )?,
                        None => Bytes::copy_from_slice(&sequence.to_be_bytes()),
                    };
                    Pending::Transaction(builder.prepare(identity.clone(), identity)?)
                }
            })
        };
        let appended = match (&self.journal, &payload) {
            (Some(journal), Some(Pending::Transaction(transaction))) => {
                let bytes = transaction.encode()?;
                Some(self.internal(|connection| journal.append(connection, &bytes, timestamp))?)
            }
            _ => None,
        };
        // DDL in this transaction may only extend the capture identity; the
        // journal records the extension in the same transaction.
        let identity = self.current_identity()?;
        if self.schema_version.get() != self.begun_version.get() {
            // The authorizer cannot see a rename's target name; a renamed
            // table must not take a reserved journal name.
            anyhow::ensure!(
                self.reserved.borrow().as_ref() == Some(&self.reserved_objects()?),
                "SQLite DDL cannot create or rename __drasi_ objects"
            );
        }
        let schema = if identity != self.identity {
            identity.check_extends(&self.identity)?;
            let encoded = identity.encode()?;
            if let Some(journal) = &self.journal {
                self.internal(|connection| {
                    anyhow::ensure!(connection.execute(
                        "UPDATE __drasi_journal_state_v1 SET source_schema=?1 WHERE singleton=1 AND source_schema=?2",
                        rusqlite::params![encoded, journal.schema],
                    )? == 1, "SQLite stored capture identity changed unexpectedly");
                    Ok(())
                })?;
            }
            Some(encoded)
        } else {
            None
        };
        self.check_capture()?;
        if let Err(error) = self.sql_internal("COMMIT") {
            self.fenced = self.connection.is_autocommit();
            return Err(error);
        }
        anyhow::ensure!(
            self.connection.is_autocommit(),
            "SQLite commit did not complete"
        );
        self.authorization.lock_checked("SQLite authorizer")?.scoped = false;
        self.capture.lock_checked("SQLite capture")?.clear();
        if let Some(journal) = &mut self.journal {
            if let Some(appended) = appended {
                journal.head = appended.head;
                journal.bytes = appended.bytes;
                journal.retired = appended.retired;
                journal.publish_bounds();
            }
            if let Some(schema) = schema {
                journal.schema = schema;
            }
            self.identity = identity;
            return Ok(None);
        }
        self.identity = identity;
        payload
            .map(|payload| {
                Ok(OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("out")?,
                    envelope: match payload {
                        Pending::Changes(envelope) => envelope,
                        Pending::Transaction(transaction) => transaction
                            .confirm_committed()
                            .into_envelope(stream.clone(), sequence, timestamp)?,
                    },
                })
            })
            .transpose()
    }

    /// Follows the port view; returns whether the live replay moved back
    /// for a re-read.
    pub(super) fn feedback(
        &mut self,
        snapshot: &SourceProgressSnapshot,
        floor: Option<u64>,
    ) -> Result<bool> {
        let Some(journal) = self.journal.as_mut() else {
            return Ok(false);
        };
        self.authorization
            .lock_checked("SQLite authorizer")?
            .internal = true;
        let result = journal.feedback(&self.connection, snapshot, floor);
        self.authorization
            .lock_checked("SQLite authorizer")?
            .internal = false;
        result
    }

    pub(super) fn replay(
        &mut self,
        stream: &StreamId,
        sequence: &AtomicU64,
    ) -> Result<Option<OutputEnvelope>> {
        let Some(journal) = self.journal.as_mut() else {
            return Ok(None);
        };
        self.authorization
            .lock_checked("SQLite authorizer")?
            .internal = true;
        let result = journal.next(&self.connection, self.config.transactions);
        self.authorization
            .lock_checked("SQLite authorizer")?
            .internal = false;
        let Some((logical, timestamp, transaction)) = result? else {
            return Ok(None);
        };
        let transport = next_sequence(sequence)?;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: transaction.into_replay_envelope(
                stream.clone(),
                logical,
                transport,
                timestamp,
            )?,
        }))
    }
}
