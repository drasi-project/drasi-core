// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Journal retention follows the bound query's committed progress.

use super::*;

/// A transaction the query has not committed stays journaled across a stop,
/// and the same component replays it at its original position on restart.
#[tokio::test(flavor = "current_thread")]
async fn unconsumed_transaction_stays_journaled_and_replays_after_restart() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = free_port()?;
    let progress = progress();
    let mut query = query(directory.path(), progress.clone()).await?;
    query.start(&hooks::start_ctx()).await?;
    let mut source = source(config(directory.path(), Some(port)), progress.clone()).await?;
    source.start(&hooks::start_ctx()).await?;
    execute(
        port,
        &["CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT)"],
    )
    .await?;
    execute(port, &["INSERT INTO items VALUES(1,'retained')"]).await?;
    let original = next(&mut source).await?;
    source.stop(&hooks::stop_ctx()).await?;
    assert!(progress.snapshot().checkpoints.is_empty());
    let (head, retired, bytes) = journal_state(directory.path())?;
    assert_eq!((head, retired), (1, 0));
    assert!(bytes > 0);

    source.start(&hooks::start_ctx()).await?;
    let replay = next(&mut source).await?;
    assert_eq!(
        original.envelope.system().source_position(),
        replay.envelope.system().source_position()
    );
    assert!(replay.envelope.system().sequence() > original.envelope.system().sequence());
    apply(&mut query, replay).await?;
    assert_eq!(rows(&query).await, [json!({"id":1,"value":"retained"})]);
    read(port, "SELECT 1").await?;
    source.stop(&hooks::stop_ctx()).await?;
    assert_eq!(journal_state(directory.path())?, (1, 1, 0));
    query.stop(&hooks::stop_ctx()).await?;
    Ok(())
}
