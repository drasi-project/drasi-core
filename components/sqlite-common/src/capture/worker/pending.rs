// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Pending output and the helpers that answer commands.

use super::*;

pub(super) enum Pending {
    Changes(ChangeEnvelope),
    Transaction(PreparedSourceTransaction),
}

pub(super) fn values(params: &[SqliteParam]) -> Vec<Value> {
    params
        .iter()
        .map(|param| match param {
            SqliteParam::Null => Value::Null,
            SqliteParam::Integer(value) => Value::Integer(*value),
            SqliteParam::Bool(value) => Value::Integer(i64::from(*value)),
            SqliteParam::Real(value) => Value::Real(*value),
            SqliteParam::Text(value) => Value::Text(value.clone()),
        })
        .collect()
}

pub(super) fn read_rows(
    statement: &mut Statement<'_>,
    params: &[SqliteParam],
    limits: SourceTransactionLimits,
    deadline: Option<Instant>,
) -> Result<Vec<SqliteRow>> {
    let names: Vec<_> = statement
        .column_names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    anyhow::ensure!(
        names
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == names.len(),
        "duplicate SQLite query column names require aliases"
    );
    let values = values(params);
    let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))?;
    let mut result = Vec::new();
    let mut bytes = 0u64;
    while let Some(row) = rows.next()? {
        anyhow::ensure!(
            deadline.is_none_or(|deadline| Instant::now() < deadline),
            "SQLite query deadline exceeded"
        );
        anyhow::ensure!(
            result.len() < limits.max_changes.get(),
            "SQLite query row limit exceeded"
        );
        let mut item = SqliteRow::new();
        for (index, name) in names.iter().enumerate() {
            item.insert(name.clone(), json(row.get_ref(index)?)?);
        }
        bytes = bytes
            .checked_add(serde_json::to_vec(&item)?.len() as u64)
            .context("SQLite query byte count overflow")?;
        anyhow::ensure!(
            bytes <= limits.max_bytes.get() as u64,
            "SQLite query byte limit exceeded"
        );
        result.push(item);
    }
    Ok(result)
}

pub(super) fn respond<T>(response: oneshot::Sender<Result<T>>, result: Result<T>) -> Result<()> {
    match result {
        Ok(value) => {
            let _ = response.send(Ok(value));
            Ok(())
        }
        Err(error) => {
            let failure = Failure(Arc::new(error));
            let _ = response.send(Err(failure.clone().into()));
            Err(failure.into())
        }
    }
}

/// Serves one transaction scope. Abort rolls it back at once. Stop rolls it
/// back too unless the worker drains open transactions, in which case it may
/// finish within its own deadline.
pub(super) fn scoped(
    database: &Database,
    commands: &mut mpsc::Receiver<TransactionCommand>,
    control: &mut WorkerControl,
    deadline: Instant,
) -> Result<bool> {
    let runtime = tokio::runtime::Handle::current();
    let drain = control.drain_transactions;
    let (abort, stop) = (&mut control.abort, &mut control.stop);
    loop {
        let command = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = abort.wait_for(|aborted| *aborted) => anyhow::bail!("SQLite transaction aborted by Stop"),
                _ = stop.wait_for(|stopped| *stopped), if !drain => anyhow::bail!("SQLite transaction stopped"),
                _ = tokio::time::sleep_until(deadline) => anyhow::bail!("SQLite transaction deadline exceeded"),
                command = commands.recv() => command.context("SQLite transaction abandoned"),
            }
        })?;
        anyhow::ensure!(
            !database.connection.is_autocommit(),
            "SQLite transaction was rolled back"
        );
        match command {
            TransactionCommand::Execute {
                sql,
                params,
                batch,
                response,
            } => respond(response, database.execute(&sql, &params, batch))?,
            TransactionCommand::Query {
                sql,
                params,
                response,
            } => respond(response, database.query(&sql, &params))?,
            TransactionCommand::Finish { commit } => return Ok(commit),
            TransactionCommand::Reject { error, response } => respond(response, Err(error))?,
        }
    }
}
