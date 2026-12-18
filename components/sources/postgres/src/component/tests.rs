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

use super::*;
use crate::changes::ChangeEmission;
use bytes::Bytes;
use drasi_plugin_sdk::contracts::{
    SourceProgressKey, SourceTransactionError, SourceTransactionLimits,
};
use drasi_plugin_sdk::lifecycle::StopMode;
use drasi_postgres_common::{
    capture::{Decoded, Position, ReplicationIo},
    config::TlsMode,
    connection::{parse_lsn, ReplicationConnection},
};
use std::{
    collections::{BTreeMap, HashMap},
    num::{NonZeroU64, NonZeroUsize},
    time::Duration,
};
use tokio::sync::watch;

fn unpaused() -> PauseGate {
    drasi_plugin_sdk::contracts::runtime::pause::PauseControl::new().gate()
}
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SOURCE_ID: &str = "5c3e49cc-32f8-5b75-888d-30b75b572221";

fn begin() -> Vec<u8> {
    let mut bytes = vec![b'B'];
    bytes.extend(100u64.to_be_bytes());
    bytes.extend(1_000_000i64.to_be_bytes());
    bytes.extend(5u32.to_be_bytes());
    bytes
}

fn commit() -> Vec<u8> {
    let mut bytes = vec![b'C', 0];
    bytes.extend(100u64.to_be_bytes());
    bytes.extend(120u64.to_be_bytes());
    bytes.extend(1_000_000i64.to_be_bytes());
    bytes
}

fn relation() -> Vec<u8> {
    let mut bytes = vec![b'R'];
    bytes.extend(1u32.to_be_bytes());
    bytes.extend(b"public\0person\0");
    bytes.push(b'd');
    bytes.extend(2u16.to_be_bytes());
    for (name, oid, key) in [("id", 23u32, true), ("name", 25, false)] {
        bytes.push(u8::from(key));
        bytes.extend(name.as_bytes());
        bytes.push(0);
        bytes.extend(oid.to_be_bytes());
        bytes.extend((-1i32).to_be_bytes());
    }
    bytes
}

fn insert(id: &[u8], name: &[u8]) -> Vec<u8> {
    let mut bytes = vec![b'I'];
    bytes.extend(1u32.to_be_bytes());
    bytes.push(b'N');
    bytes.extend(2u16.to_be_bytes());
    for value in [id, name] {
        bytes.push(b't');
        bytes.extend(u32::try_from(value.len()).unwrap().to_be_bytes());
        bytes.extend(value);
    }
    bytes
}

fn strict() -> PgOutputDecoder {
    PgOutputDecoder::strict(NonZeroUsize::new(65536).unwrap())
}

fn transactions() -> Transactions {
    Transactions::new(
        strict(),
        BTreeMap::from([(("public".into(), "person".into()), vec!["id".into()])]),
        ComponentId::try_new(SOURCE_ID).unwrap(),
        [1; 32],
        None,
        0,
        false,
    )
}

fn stream() -> StreamId {
    StreamId::try_new("stream").unwrap()
}

fn limits(changes: usize) -> SourceTransactionLimits {
    SourceTransactionLimits {
        max_changes: NonZeroUsize::new(changes).unwrap(),
        max_bytes: NonZeroUsize::new(65536).unwrap(),
        max_duration_ms: NonZeroU64::new(1000).unwrap(),
    }
}

fn whole(limits: SourceTransactionLimits) -> TransactionEmission {
    TransactionEmission::new(
        ComponentId::try_new(SOURCE_ID).unwrap(),
        stream(),
        limits,
        Arc::new(AtomicU64::new(0)),
    )
}

/// Feeds pgoutput frames to row emission, as the worker does.
fn feed_changes(
    transactions: &mut Transactions,
    rows: &mut ChangeEmission,
    frames: &[Vec<u8>],
    idle: bool,
) -> Result<VecDeque<OutputEnvelope>> {
    let mut output = VecDeque::new();
    for frame in frames {
        match transactions.decode(frame)? {
            Some(Decoded::Begin(info)) => rows.begin(&info)?,
            Some(Decoded::Changes(changes)) => rows.push(changes, transactions, &mut output)?,
            Some(Decoded::Commit(info)) => rows.commit(&info, idle, transactions, &mut output)?,
            None => {}
        }
    }
    Ok(output)
}

/// Feeds pgoutput frames to whole-transaction emission, as the worker does.
fn feed_whole(
    transactions: &mut Transactions,
    whole: &mut TransactionEmission,
    frames: &[Vec<u8>],
    idle: bool,
) -> Result<Option<OutputEnvelope>> {
    let mut output = None;
    for frame in frames {
        match transactions.decode(frame)? {
            Some(Decoded::Begin(_)) => whole.begin()?,
            Some(Decoded::Changes(changes)) => whole.push(changes)?,
            Some(Decoded::Commit(info)) => {
                output = whole.commit(
                    info.commit_lsn,
                    info.commit_timestamp,
                    idle,
                    transactions.binding,
                    None,
                )?;
            }
            None => {}
        }
    }
    Ok(output)
}

fn transaction() -> Vec<Vec<u8>> {
    vec![
        begin(),
        relation(),
        insert(b"1", b"one"),
        insert(b"2", b"two"),
        commit(),
    ]
}

#[test]
fn strict_decoder_rejects_invalid_boundaries_and_cannot_resume_after_failure() {
    for invalid in [
        vec![],
        vec![b'?'],
        vec![b'T'],
        commit(),
        insert(b"1", b"outside"),
        [begin(), vec![0]].concat(),
        begin()[..10].to_vec(),
    ] {
        let mut decoder = strict();
        assert!(decoder.decode_message(&invalid).is_err(), "{invalid:?}");
        assert!(decoder
            .decode_message(&begin())
            .unwrap_err()
            .to_string()
            .contains("reconstruction"));
    }
    let mut decoder = strict();
    decoder.decode_message(&begin()).unwrap();
    assert!(decoder.decode_message(&begin()).is_err());
    assert!(PgOutputDecoder::new()
        .decode_message(b"?")
        .unwrap()
        .is_none());
}

#[test]
fn strict_decoder_validates_commit_identity_flags_and_timestamp_overflow() {
    for index in [1, 9, 25] {
        let mut decoder = strict();
        decoder.decode_message(&begin()).unwrap();
        let mut invalid = commit();
        invalid[index] ^= 1;
        assert!(decoder.decode_message(&invalid).is_err());
    }
    let mut decoder = strict();
    decoder.decode_message(&begin()).unwrap();
    let mut invalid = commit();
    invalid[10..18].fill(0);
    assert!(decoder.decode_message(&invalid).is_err());
    let mut bytes = begin();
    bytes[9..17].copy_from_slice(&i64::MAX.to_be_bytes());
    assert!(strict().decode_message(&bytes).is_err());
}

#[test]
fn strict_decoder_rejects_bad_values_and_trailing_or_missing_tuple_columns() {
    for invalid in [
        insert(b"not-an-integer", b"name"),
        insert(b"1", &[255]),
        [insert(b"1", b"name"), vec![0]].concat(),
    ] {
        let mut decoder = strict();
        decoder.decode_message(&begin()).unwrap();
        decoder.decode_message(&relation()).unwrap();
        assert!(decoder.decode_message(&invalid).is_err());
    }
    let mut decoder = strict();
    decoder.decode_message(&begin()).unwrap();
    decoder.decode_message(&relation()).unwrap();
    let mut invalid = insert(b"1", b"name");
    invalid[7] = 1;
    assert!(decoder.decode_message(&invalid).is_err());
}

#[test]
fn strict_decoder_bounds_relation_metadata_and_replaces_without_leaking_budget() {
    let mut small = PgOutputDecoder::strict(NonZeroUsize::new(1).unwrap());
    assert!(small.decode_message(&relation()).is_err());
    let mut decoder = strict();
    for _ in 0..1000 {
        decoder.decode_message(&relation()).unwrap();
    }
    let mut invalid = relation();
    invalid[5] = 255;
    assert!(strict().decode_message(&invalid).is_err());
}

#[tokio::test]
async fn whole_transaction_mapping_is_stable_and_never_publishes_a_prefix() -> Result<()> {
    let limits = limits(1);
    let mut payloads = Vec::new();
    for _ in 0..2 {
        let mut transactions = transactions();
        let mut emission = whole(limits);
        let output = feed_whole(
            &mut transactions,
            &mut emission,
            &[begin(), relation(), insert(b"1", b"final"), commit()],
            false,
        )?
        .context("committed transaction")?;
        let transaction = SourceTransactionCodec::decode(&output.envelope, limits)?;
        let changes = transaction.into_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].transaction_time(), 946_684_801_000);
        payloads.push(serde_json::to_vec(&changes)?);
    }
    assert_eq!(payloads[0], payloads[1]);
    let mut transactions = transactions();
    let mut emission = whole(limits);
    feed_whole(
        &mut transactions,
        &mut emission,
        &[begin(), relation(), insert(b"1", b"first")],
        false,
    )?;
    let error = feed_whole(
        &mut transactions,
        &mut emission,
        &[insert(b"2", b"second")],
        false,
    )
    .unwrap_err();
    assert!(error.downcast_ref::<SourceTransactionError>().is_some());
    assert!(
        feed_whole(&mut transactions, &mut emission, &[commit()], false).is_err(),
        "rejected prefix must never publish"
    );
    Ok(())
}

#[tokio::test]
async fn empty_commits_are_progress_records_only_when_idle() -> Result<()> {
    let limits = limits(16);
    let empty = [begin(), relation(), commit()];
    let mut transactions = transactions();
    let mut emission = whole(limits);
    assert!(feed_whole(&mut transactions, &mut emission, &empty, false)?.is_none());
    assert_eq!(
        transactions.resume, 100,
        "a dropped empty commit is still handled"
    );
    let mut transactions = self::transactions();
    let output = feed_whole(&mut transactions, &mut emission, &empty, true)?
        .context("an idle empty commit is a progress record")?;
    let transaction = SourceTransactionCodec::decode(&output.envelope, limits)?;
    let position: Position = serde_json::from_slice(transaction.position())?;
    assert_eq!(position.commit_lsn, 100);
    assert!(transaction.into_changes().is_empty());

    let mut transactions = self::transactions();
    let mut rows = ChangeEmission::new(stream(), None, 0, 0, Arc::new(AtomicU64::new(0)), limits);
    assert!(feed_changes(&mut transactions, &mut rows, &empty, false)?.is_empty());
    let mut transactions = self::transactions();
    let output = feed_changes(&mut transactions, &mut rows, &empty, true)?;
    assert_eq!(output.len(), 1);
    assert!(output[0].envelope.changes().operations().is_empty());
    let position = change_cursor(&output[0])?;
    assert!(position.complete() && position.offset.is_none());
    assert_eq!((position.commit_lsn, position.sequence), (100, 1));
    Ok(())
}

/// The row cursor an output carries.
fn change_cursor(
    output: &OutputEnvelope,
) -> Result<drasi_postgres_common::capture::changes::ChangePosition> {
    let metadata = GraphChangeCodec::source_metadata(&output.envelope)?.context("row metadata")?;
    let position: drasi_postgres_common::capture::changes::ChangePosition =
        serde_json::from_slice(&metadata.source_position.context("row position")?)?;
    assert_eq!(metadata.sequence, Some(position.sequence));
    Ok(position)
}

#[tokio::test]
async fn an_oversized_row_transaction_streams_and_its_commit_completes_it() -> Result<()> {
    use drasi_plugin_sdk::types::interface::SourceCheckpoint;
    let limits = limits(2);
    let frames = [
        begin(),
        relation(),
        insert(b"1", b"one"),
        insert(b"2", b"two"),
        insert(b"3", b"three"),
        commit(),
    ];
    let mut transactions = transactions();
    let mut rows = ChangeEmission::new(stream(), None, 0, 0, Arc::new(AtomicU64::new(0)), limits);
    // The first two rows buffer; the third exceeds the limit and streams all.
    let streamed = feed_changes(&mut transactions, &mut rows, &frames[..5], false)?;
    assert_eq!(streamed.len(), 3, "rows stream before the commit");
    assert!(rows.at_boundary() && rows.deadline().is_none());
    let cursors = streamed
        .iter()
        .map(change_cursor)
        .collect::<Result<Vec<_>>>()?;
    assert!(cursors
        .iter()
        .all(|cursor| cursor.is_open() && cursor.feedback_lsn() == 0));
    // A subscriber may commit a streamed row before its commit arrives.
    let mut streamed = SourceProgressSnapshot::default();
    streamed.checkpoints.insert(
        SourceProgressKey::Source(ComponentId::try_new(SOURCE_ID)?),
        SourceCheckpoint::new(
            cursors[2].sequence,
            Some(serde_json::to_vec(&cursors[2])?.into()),
        ),
    );
    assert_eq!(rows.confirmed(&streamed, &transactions)?, Some(0));
    let completion = feed_changes(&mut transactions, &mut rows, &frames[5..], false)?;
    assert_eq!(completion.len(), 1);
    assert!(completion[0].envelope.changes().operations().is_empty());
    let complete = change_cursor(&completion[0])?;
    assert!(complete.complete());
    assert_eq!((complete.commit_lsn, complete.sequence), (100, 4));

    // A restart after the second streamed row replays the third, then the
    // completion record, even with a raised limit that now buffers it.
    let mut progress = SourceProgressSnapshot::default();
    progress.checkpoints.insert(
        SourceProgressKey::Source(ComponentId::try_new(SOURCE_ID)?),
        SourceCheckpoint::new(
            cursors[1].sequence,
            Some(serde_json::to_vec(&cursors[1])?.into()),
        ),
    );
    assert_eq!(rows.confirmed(&progress, &transactions)?, Some(0));
    let mut replay = ChangeEmission::new(
        stream(),
        Some(cursors[1].clone()),
        0,
        0,
        Arc::new(AtomicU64::new(10)),
        self::limits(16),
    );
    let mut transactions = self::transactions();
    transactions.resume = 99;
    let output = feed_changes(&mut transactions, &mut replay, &frames, false)?;
    assert_eq!(output.len(), 2);
    let third = change_cursor(&output[0])?;
    assert_eq!((third.offset, third.count, third.sequence), (Some(2), 3, 3));
    assert!(change_cursor(&output[1])?.complete());
    Ok(())
}

#[tokio::test]
async fn runtime_truncate_of_a_selected_table_is_a_typed_unsupported_failure() -> Result<()> {
    use drasi_plugin_sdk::contracts::{source_failure, SourceFailure};
    let truncate = |relation: u32| {
        let mut bytes = vec![b'T'];
        bytes.extend(1u32.to_be_bytes());
        bytes.push(0);
        bytes.extend(relation.to_be_bytes());
        bytes
    };
    let mut transactions = transactions();
    let mut emission = whole(limits(16));
    let error = feed_whole(
        &mut transactions,
        &mut emission,
        &[begin(), relation(), insert(b"1", b"one"), truncate(1)],
        false,
    )
    .unwrap_err();
    assert!(
        matches!(source_failure(&error), Some(SourceFailure::Unsupported(_))),
        "{error:#}"
    );
    // A TRUNCATE of a published but unselected table changes nothing here.
    let mut other = relation();
    other[1..5].copy_from_slice(&2u32.to_be_bytes());
    let name = other
        .windows(7)
        .position(|window| window == b"person\0")
        .unwrap();
    other.splice(name..name + 6, *b"others");
    let mut transactions = self::transactions();
    transactions.filtered = true;
    let mut emission = whole(limits(16));
    let output = feed_whole(
        &mut transactions,
        &mut emission,
        &[
            begin(),
            other,
            relation(),
            insert(b"1", b"one"),
            truncate(2),
            commit(),
        ],
        false,
    )?
    .context("the transaction still commits")?;
    assert_eq!(
        SourceTransactionCodec::decode(&output.envelope, limits(16))?
            .into_changes()
            .len(),
        1
    );
    Ok(())
}

#[test]
fn transaction_keys_preserve_tuple_boundaries_and_namespace() {
    let encode = drasi_postgres_common::transaction_element_id;
    let first = vec![("a".into(), "a_b".into()), ("b".into(), "c".into())];
    let second = vec![("a".into(), "a".into()), ("b".into(), "b_c".into())];
    assert_ne!(
        encode("public", "t", &first).unwrap(),
        encode("public", "t", &second).unwrap()
    );
    assert_ne!(
        encode("x", "y.z", &first).unwrap(),
        encode("x.y", "z", &first).unwrap()
    );
    assert!(encode("public", "t", &[]).is_err());
    let reversed = first.iter().rev().cloned().collect::<Vec<_>>();
    assert_eq!(
        encode("public", "t", &first).unwrap(),
        encode("public", "t", &reversed).unwrap()
    );
    assert!(encode(
        "public",
        "t",
        &[("id".into(), "1".into()), ("id".into(), "2".into())]
    )
    .is_err());
    assert!(parse_lsn("100000000/0").is_err());
    assert!(parse_lsn("0/100000000").is_err());
}

#[test]
fn checkpoint_rejects_missing_damaged_or_rebound_positions() {
    use drasi_plugin_sdk::types::interface::SourceCheckpoint;

    let source = ComponentId::try_new(SOURCE_ID).unwrap();
    let key = SourceProgressKey::Source(
        drasi_plugin_sdk::types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
            .expect("fixture UUID"),
    );
    let mut snapshot = SourceProgressSnapshot::default();
    assert_eq!(checkpoint(&snapshot, &source, [1; 32]).unwrap(), None);
    let position = serde_json::to_vec(&Position {
        version: 1,
        binding: [1; 32],
        commit_lsn: 100,
        managed_slot: None,
    })
    .unwrap();
    snapshot.checkpoints.insert(
        key.clone(),
        SourceCheckpoint::new(100, Some(Bytes::from(position.clone()))),
    );
    assert_eq!(checkpoint(&snapshot, &source, [1; 32]).unwrap(), Some(100));
    assert!(checkpoint(&snapshot, &source, [2; 32]).is_err());
    for invalid in [
        SourceCheckpoint::new(100, None),
        SourceCheckpoint::new(101, Some(Bytes::from(position))),
        SourceCheckpoint::new(100, Some(Bytes::from_static(b"not a cursor"))),
        SourceCheckpoint::new(
            100,
            Some(Bytes::from(
                serde_json::to_vec(&Position {
                    version: 2,
                    binding: [1; 32],
                    commit_lsn: 100,
                    managed_slot: None,
                })
                .unwrap(),
            )),
        ),
    ] {
        snapshot.checkpoints.insert(key.clone(), invalid);
        assert!(checkpoint(&snapshot, &source, [1; 32]).is_err());
    }
}

#[test]
fn configuration_rejects_malformed_connection_and_limits_before_start() {
    let valid = serde_json::json!({
        "database": "database",
        "user": "user",
        "publication": "publication",
        "slotOwnership": "external",
        "slotName": "slot",
        "startLsn": "0/10",
        "maxTransactionChanges": 16,
        "maxTransactionBytes": 4096,
        "maxTransactionDurationMs": 1000,
        "maxProtocolBytes": 4096,
        "ioTimeoutMs": 1000,
        "feedbackIntervalMs": 100,
    });
    let config: PostgresTransactionConfig = serde_json::from_value(valid.clone()).unwrap();
    config.validate().unwrap();
    let valid = serde_json::to_value(&config).unwrap();
    for (path, value) in [
        ("/host", serde_json::json!("host\0suffix")),
        ("/database", serde_json::json!("database\0suffix")),
        ("/user", serde_json::json!("user\0suffix")),
        ("/password", serde_json::json!("password\0suffix")),
        ("/database", serde_json::json!("")),
        ("/maxProtocolBytes", serde_json::json!(63)),
        ("/startLsn", serde_json::json!("100000000/0")),
        ("/reconnectBudgetMs", serde_json::json!(86_400_001u64)),
    ] {
        let mut invalid = valid.clone();
        invalid[&path[1..]] = value;
        let config: PostgresTransactionConfig = serde_json::from_value(invalid).unwrap();
        assert!(config.validate().is_err(), "{path}");
    }
    for field in [
        "maxTransactionChanges",
        "maxTransactionBytes",
        "maxTransactionDurationMs",
        "maxProtocolBytes",
        "ioTimeoutMs",
        "feedbackIntervalMs",
    ] {
        let mut invalid = valid.clone();
        invalid[field] = serde_json::json!(0);
        assert!(serde_json::from_value::<PostgresTransactionConfig>(invalid).is_err());
    }
    for slot in ["UPPERCASE", "unsafe';", &"a".repeat(64)] {
        let config = config.clone().with_external_slot(slot);
        assert!(config.validate().is_err());
    }
    for field in ["hostname", "ssl_mode", "password_typo", "connection"] {
        let mut invalid = valid.clone();
        invalid[field] = serde_json::json!("must not silently use a default");
        assert!(
            serde_json::from_value::<PostgresTransactionConfig>(invalid).is_err(),
            "{field}"
        );
    }
}

#[test]
fn managed_handover_requires_a_completed_owner_cursor_and_exact_slot_prefix() -> Result<()> {
    use drasi_plugin_sdk::types::interface::SourceCheckpoint;
    let source = ComponentId::try_new(SOURCE_ID)?;
    let mut config = PostgresTransactionConfig::new("host", 5432, "database", "user", "pub");
    config.bind_instance("instance")?;
    config.resolve("graph", &source)?;
    let owned = config.managed_prefix()?.to_owned();
    let mut progress = SourceProgressSnapshot::default();
    assert!(live_config(&config, &progress, &source).is_err());
    progress.bootstrap_complete = true;
    assert!(live_config(&config, &progress, &source).is_err());
    for slot in [
        None,
        Some(owned.clone()),
        Some(format!("someone_else_{}", "a".repeat(32))),
        Some(format!("{owned}_{}", "A".repeat(32))),
        Some(format!("{owned}_{}';", "a".repeat(32))),
    ] {
        progress.checkpoints.insert(
            SourceProgressKey::Source(
                drasi_plugin_sdk::types::ComponentId::try_new(
                    "5c3e49cc-32f8-5b75-888d-30b75b572221",
                )
                .expect("fixture UUID"),
            ),
            SourceCheckpoint::new(
                100,
                Some(
                    serde_json::to_vec(&Position {
                        version: 1,
                        binding: [1; 32],
                        commit_lsn: 100,
                        managed_slot: slot,
                    })?
                    .into(),
                ),
            ),
        );
        assert!(live_config(&config, &progress, &source).is_err());
    }

    let slot = format!("{owned}_{}", "a".repeat(32));
    progress.checkpoints.insert(
        SourceProgressKey::Source(
            drasi_plugin_sdk::types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
                .expect("fixture UUID"),
        ),
        SourceCheckpoint::new(
            100,
            Some(
                serde_json::to_vec(&Position {
                    version: 1,
                    binding: [1; 32],
                    commit_lsn: 100,
                    managed_slot: Some(slot.clone()),
                })?
                .into(),
            ),
        ),
    );
    let recovered = live_config(&config, &progress, &source)?;
    assert_eq!(recovered.slot_name(), slot);
    assert_eq!(recovered.start_lsn()?, Some(100));
    assert!(
        !recovered.creates_slot(),
        "a handed-over slot is never created"
    );
    progress.bootstrap_complete = false;
    assert!(live_config(&config, &progress, &source).is_err());
    Ok(())
}

#[tokio::test]
async fn plain_changes_preserve_partial_replay_and_confirm_only_complete_transactions() -> Result<()>
{
    use drasi_plugin_sdk::types::interface::SourceCheckpoint;
    use drasi_postgres_common::capture::changes::ChangePosition;
    let limits = limits(16);
    let mut transaction = transactions();
    let mut rows = ChangeEmission::new(stream(), None, 0, 0, Arc::new(AtomicU64::new(0)), limits);
    let output = feed_changes(&mut transaction, &mut rows, &self::transaction(), false)?;
    assert_eq!(output.len(), 2);
    let mut progress = SourceProgressSnapshot::default();
    let first = GraphChangeCodec::source_metadata(&output[0].envelope)?.context("row metadata")?;
    let first_position = first.source_position.context("row position")?;
    progress.checkpoints.insert(
        SourceProgressKey::Source(ComponentId::try_new(SOURCE_ID)?),
        SourceCheckpoint::new(
            first.sequence.context("sequence")?,
            Some(first_position.clone().into()),
        ),
    );
    assert_eq!(
        rows.confirmed(&progress, &transaction)?,
        Some(0),
        "a handled prefix cannot confirm the commit"
    );
    let resume: ChangePosition = serde_json::from_slice(&first_position)?;
    let mut replacement = ChangeEmission::new(
        stream(),
        Some(resume),
        0,
        0,
        Arc::new(AtomicU64::new(10)),
        limits,
    );
    let mut transaction = transactions();
    let replay = feed_changes(
        &mut transaction,
        &mut replacement,
        &self::transaction(),
        false,
    )?;
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].envelope.system().sequence(), 11);
    let second =
        GraphChangeCodec::source_metadata(&replay[0].envelope)?.context("replayed row metadata")?;
    assert_eq!(second.sequence, Some(2));
    progress.checkpoints.insert(
        SourceProgressKey::Source(ComponentId::try_new(SOURCE_ID)?),
        SourceCheckpoint::new(
            2,
            Some(second.source_position.context("row position")?.into()),
        ),
    );
    assert_eq!(replacement.confirmed(&progress, &transaction)?, Some(100));
    Ok(())
}

/// The source's port view confirms the oldest position its subscribers saved,
/// by the row ordering rule, exactly as that subscriber saved it; and the
/// view's reserved floor counts every subscriber's numbers, also those of a
/// subscriber that is not the oldest. A source resumed from the view replays
/// after the oldest position and numbers rows above the floor, so a replayed
/// row never reuses a number a subscriber has seen.
#[tokio::test]
async fn rows_resume_from_the_port_views_oldest_position_above_its_reserved_floor() -> Result<()> {
    use drasi_plugin_sdk::types::interface::SourceCheckpoint;
    use drasi_postgres_common::capture::changes::ChangePosition;
    let limits = limits(16);
    let mut transaction = transactions();
    let mut rows = ChangeEmission::new(stream(), None, 0, 0, Arc::new(AtomicU64::new(0)), limits);
    let output = feed_changes(&mut transaction, &mut rows, &self::transaction(), false)?;
    let saved: Vec<SourceCheckpoint> = output
        .iter()
        .map(|output| {
            let metadata =
                GraphChangeCodec::source_metadata(&output.envelope)?.context("row metadata")?;
            Ok(SourceCheckpoint::new(
                metadata.sequence.context("sequence")?,
                Some(metadata.source_position.context("row position")?.into()),
            ))
        })
        .collect::<Result<_>>()?;
    // The oldest of the two subscribers' positions, by the rule.
    let rule = crate::changes::ChangePositionComparator;
    let position = |checkpoint: &SourceCheckpoint| -> Result<Vec<u8>> {
        Ok(checkpoint
            .source_position
            .clone()
            .context("position")?
            .to_vec())
    };
    let oldest = if drasi_plugin_sdk::contracts::InputPositionComparator::is_after(
        &rule,
        &position(&saved[1])?,
        &position(&saved[0])?,
    )? {
        saved[0].clone()
    } else {
        saved[1].clone()
    };
    assert_eq!(oldest, saved[0], "the actual oldest cursor, unchanged");
    let floor = saved.iter().map(|saved| saved.sequence).max().unwrap_or(0) + (1 << 20);
    let mut view = SourceProgressSnapshot {
        ready: true,
        recovered: true,
        ..Default::default()
    };
    view.checkpoints.insert(
        SourceProgressKey::Source(ComponentId::try_new(SOURCE_ID)?),
        oldest.clone(),
    );
    view.checkpoints.insert(
        SourceProgressKey::Stream(stream()),
        SourceCheckpoint::new(floor, None),
    );
    view.transport_sequences.insert(stream(), floor);
    let resume: ChangePosition = serde_json::from_slice(&position(&oldest)?)?;
    let transport = Arc::new(AtomicU64::new(floor));
    let mut resumed = ChangeEmission::new(stream(), Some(resume), floor, 0, transport, limits);
    let mut transaction = transactions();
    let replay = feed_changes(&mut transaction, &mut resumed, &self::transaction(), false)?;
    assert_eq!(replay.len(), 1, "only the row after the oldest position");
    let replayed =
        GraphChangeCodec::source_metadata(&replay[0].envelope)?.context("replayed metadata")?;
    let again: ChangePosition =
        serde_json::from_slice(&replayed.source_position.context("replayed position")?)?;
    let newer: ChangePosition = serde_json::from_slice(&position(&saved[1])?)?;
    assert_eq!(
        (again.commit_lsn, again.offset, again.count),
        (newer.commit_lsn, newer.offset, newer.count),
        "the newer subscriber's row comes again: a repeat its edge drops"
    );
    assert!(replayed.sequence.context("sequence")? > floor);
    assert_eq!(again.sequence, replayed.sequence.context("sequence")?);
    assert!(replay[0].envelope.system().sequence() > floor);
    assert_eq!(
        resumed.confirmed(&view, &transaction)?,
        Some(0),
        "the view confirms no further than its oldest subscriber"
    );
    Ok(())
}

/// A worker connected to a scripted replication server.
async fn scripted_worker(
    limits: SourceTransactionLimits,
    emission: Emission,
    progress: watch::Receiver<Arc<SourceProgressSnapshot>>,
) -> Result<(Worker, tokio::io::DuplexStream)> {
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let connect = async {
        let client: Box<dyn ReplicationIo> = Box::new(client);
        let mut connection = ReplicationConnection::from_stream(
            client,
            "database",
            "user",
            "",
            NonZeroUsize::new(4096),
        )
        .await?;
        connection
            .start_replication("slot", Some(0), HashMap::new())
            .await?;
        Result::<_>::Ok(connection)
    };
    let handshake = async {
        let length = server.read_u32().await? as usize;
        server.read_exact(&mut vec![0; length - 4]).await?;
        server
            .write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 0, b'Z', 0, 0, 0, 5, b'I'])
            .await?;
        assert_eq!(server.read_u8().await?, b'Q');
        let length = server.read_u32().await? as usize;
        server.read_exact(&mut vec![0; length - 4]).await?;
        server.write_all(&[b'W', 0, 0, 0, 7, 0, 0, 0]).await?;
        Result::<_>::Ok(server)
    };
    let (connection, server) = tokio::join!(connect, handshake);
    let mut config =
        PostgresTransactionConfig::new("unused", 5432, "database", "user", "publication")
            .with_external_slot("slot");
    config.ssl_mode = Some(TlsMode::Disable);
    config.start_lsn = Some("0/0".into());
    config.max_transaction_changes = limits.max_changes;
    config.max_transaction_bytes = limits.max_bytes;
    config.max_transaction_duration_ms = limits.max_duration_ms;
    config.max_protocol_bytes = NonZeroUsize::new(4096).unwrap();
    config.io_timeout_ms = NonZeroU64::new(1000).unwrap();
    config.feedback_interval_ms = NonZeroU64::new(10).unwrap();
    config.reconnect_budget_ms = 0;
    let worker = Worker {
        connection: Some(connection?),
        stream: stream(),
        transactions: transactions(),
        progress: WorkerProgress {
            updates: Box::new(progress),
            generation: 0,
        },
        confirmed: 0,
        next_feedback: Instant::now(),
        config,
        emission,
        queue: VecDeque::new(),
        last_emission: Instant::now(),
        idle_progress: Duration::ZERO,
        pause: unpaused(),
        reconnect_budget_ms: Arc::new(AtomicU64::new(0)),
        wal_end: 0,
        released: 0,
    };
    Ok((worker, server?))
}

/// One CopyData frame carrying `data`.
fn copy_data(data: &[u8]) -> Vec<u8> {
    let mut frame = vec![b'd'];
    frame.extend(u32::try_from(data.len() + 4).unwrap().to_be_bytes());
    frame.extend(data);
    frame
}

fn xlog(payload: &[u8]) -> Vec<u8> {
    let mut data = vec![b'w'];
    data.extend([0; 24]);
    data.extend(payload);
    copy_data(&data)
}

fn keepalive(wal_end: u64) -> Vec<u8> {
    let mut data = vec![b'k'];
    data.extend(wal_end.to_be_bytes());
    data.extend(0i64.to_be_bytes());
    data.push(0);
    copy_data(&data)
}

fn ready_progress() -> (
    watch::Sender<Arc<SourceProgressSnapshot>>,
    watch::Receiver<Arc<SourceProgressSnapshot>>,
) {
    watch::channel(Arc::new(SourceProgressSnapshot {
        ready: true,
        persistent: true,
        ..Default::default()
    }))
}

#[tokio::test]
async fn worker_enforces_idle_transaction_deadline_without_publishing() -> Result<()> {
    let limits = SourceTransactionLimits {
        max_duration_ms: NonZeroU64::new(25).unwrap(),
        ..limits(16)
    };
    let (_progress, watch) = ready_progress();
    let (mut worker, mut server) =
        scripted_worker(limits, Emission::Transactions(whole(limits)), watch).await?;
    server.write_all(&xlog(&begin())).await?;
    let (sender, mut receiver) = mpsc::channel(1);
    let error = tokio::time::timeout(Duration::from_secs(1), worker.run(sender))
        .await?
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<SourceTransactionError>(),
        Some(SourceTransactionError::Deadline)
    ));
    assert!(receiver.recv().await.is_none());
    assert_eq!(worker.confirmed, 0);
    Ok(())
}

/// While the selected tables are quiet, a keepalive's WAL end minus one is
/// committed as a progress record in every output, and feedback follows the
/// progress owner's commit of it. A keepalive inside the quiet interval, or at a
/// position already handled, emits nothing.
#[tokio::test]
async fn quiet_keepalives_emit_progress_records_that_advance_feedback() -> Result<()> {
    use drasi_plugin_sdk::types::interface::SourceCheckpoint;
    let limits = limits(16);
    for rows in [false, true] {
        let emission = if rows {
            Emission::Changes(ChangeEmission::new(
                stream(),
                None,
                0,
                0,
                Arc::new(AtomicU64::new(0)),
                limits,
            ))
        } else {
            Emission::Transactions(whole(limits))
        };
        let (progress, watch) = ready_progress();
        let (mut worker, mut server) = scripted_worker(limits, emission, watch).await?;
        server.write_all(&keepalive(0x500)).await?;
        let (sender, mut receiver) = mpsc::channel(4);
        let run = tokio::spawn(async move {
            let result = worker.run(sender).await;
            (worker, result)
        });
        let record = tokio::time::timeout(Duration::from_secs(1), receiver.recv())
            .await?
            .context("a progress record")?;
        assert!(record.envelope.changes().operations().is_empty());
        let (sequence, position) = if rows {
            let cursor = change_cursor(&record)?;
            assert_eq!(cursor.commit_lsn, 0x4FF);
            (cursor.sequence, serde_json::to_vec(&cursor)?)
        } else {
            let transaction = SourceTransactionCodec::decode(&record.envelope, limits)?;
            let position: Position = serde_json::from_slice(transaction.position())?;
            assert_eq!(position.commit_lsn, 0x4FF);
            (0x4FF, transaction.position().to_vec())
        };
        // The same WAL end again is already handled.
        server.write_all(&keepalive(0x500)).await?;
        assert!(
            tokio::time::timeout(Duration::from_millis(100), receiver.recv())
                .await
                .is_err(),
            "nothing new to commit"
        );
        // The subscriber commits the record; standby feedback reports it.
        let mut committed = SourceProgressSnapshot {
            ready: true,
            persistent: true,
            ..Default::default()
        };
        committed.checkpoints.insert(
            SourceProgressKey::Source(ComponentId::try_new(SOURCE_ID)?),
            SourceCheckpoint::new(sequence, Some(position.into())),
        );
        progress.send_replace(Arc::new(committed));
        let flushed = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                assert_eq!(server.read_u8().await?, b'd');
                let length = server.read_u32().await? as usize;
                let mut data = vec![0; length - 4];
                server.read_exact(&mut data).await?;
                if data[0] == b'r' {
                    let flush = u64::from_be_bytes(data[9..17].try_into()?);
                    if flush == 0x4FF {
                        return Result::<u64>::Ok(flush);
                    }
                }
            }
        })
        .await??;
        assert_eq!(flushed, 0x4FF);
        drop(server);
        let (_worker, result) = run.await?;
        assert!(result.is_err(), "the scripted server closed");
    }
    Ok(())
}

use drasi_postgres_common::capture::changes::ChangePosition;

struct NoProgress(ComponentId);
impl drasi_plugin_sdk::contracts::SourceProgressProvider for NoProgress {
    fn graph_id(&self) -> &str {
        "graph"
    }
    fn component_id(&self) -> &ComponentId {
        &self.0
    }
    fn snapshot(&self) -> Result<Arc<SourceProgressSnapshot>> {
        Ok(Arc::default())
    }
    fn subscribe(&self) -> Result<Box<dyn drasi_plugin_sdk::contracts::SourceProgressUpdates>> {
        anyhow::bail!("construction must not subscribe to progress")
    }
}

fn change_position(commit_lsn: u64, count: usize, sequence: u64) -> ChangePosition {
    ChangePosition {
        version: 1,
        binding: [1; 32],
        commit_lsn,
        previous_lsn: commit_lsn - 1,
        // The last row of its commit.
        offset: Some(count - 1),
        count,
        sequence,
        managed_slot: None,
    }
}

#[test]
fn constructor_retains_capability_without_reading_and_policy_identity_is_stable() -> Result<()> {
    let mut config: PostgresTransactionConfig = serde_json::from_value(serde_json::json!({
        "database": "database", "user": "user", "publication": "publication",
        "startLsn": "0/10", "maxTransactionChanges": 16, "maxTransactionBytes": 4096,
        "maxTransactionDurationMs": 1000, "maxProtocolBytes": 4096, "ioTimeoutMs": 1000,
        "feedbackIntervalMs": 100
    }))?;
    config.bind_instance("instance")?;
    let id = ComponentId::try_new("6f2b9c0e-2c1a-5d7e-9a3b-1f4e8d6c2a10")?;
    let view = || {
        SourceProgressView::new(Arc::new(NoProgress(
            ComponentId::try_new("3f79afd1-493c-5244-9192-130ea10d824f").expect("owner"),
        )))
    };
    let changes =
        PostgresChangesSource::new(id.clone(), stream(), config.clone(), view(), false, true)?;
    let policy = changes
        .input_position_policy()
        .context("change ordering rule")?;
    assert!(Arc::ptr_eq(
        &policy,
        &changes
            .input_position_policy()
            .context("change ordering rule")?
    ));
    assert_eq!(policy.key(), &SourceProgressKey::Source(id.clone()));
    let transactions = PostgresTransactionsSource::new(id, stream(), config, view(), false)?;
    assert!(transactions.input_position_policy().is_none());
    Ok(())
}

#[test]
fn policy_orders_validated_wal_positions_not_logical_counters() -> Result<()> {
    let compare = |event: &ChangePosition, handled: &ChangePosition| {
        drasi_plugin_sdk::contracts::InputPositionComparator::is_after(
            &crate::changes::ChangePositionComparator,
            &serde_json::to_vec(event)?,
            &serde_json::to_vec(handled)?,
        )
    };
    let old = change_position(100, 1, 9_000);
    let new = change_position(101, 2, 2);
    assert!(compare(&new, &old)?);
    assert!(!compare(&old, &new)?);
    assert!(!compare(&old, &old)?, "equal is not after");
    let boundary = ChangePosition::snapshot([1; 32], "managed".into(), 101);
    assert!(!compare(&new, &boundary)?);
    assert!(!compare(&boundary, &new)?);
    assert!(compare(&change_position(102, 1, 1), &boundary)?);
    let mut invalid = old.clone();
    invalid.binding = [2; 32];
    assert!(compare(&invalid, &old).is_err());
    invalid = old.clone();
    invalid.count += 1;
    assert!(compare(&invalid, &old).is_err());
    assert!(
        drasi_plugin_sdk::contracts::InputPositionComparator::is_after(
            &crate::changes::ChangePositionComparator,
            b"invalid",
            b"invalid"
        )
        .is_err()
    );
    Ok(())
}

fn checkpoint_of(
    output: &OutputEnvelope,
) -> Result<drasi_plugin_sdk::types::interface::SourceCheckpoint> {
    let position = change_cursor(output)?;
    Ok(drasi_plugin_sdk::types::interface::SourceCheckpoint::new(
        position.sequence,
        Some(serde_json::to_vec(&position)?.into()),
    ))
}

fn viewing(
    checkpoint: drasi_plugin_sdk::types::interface::SourceCheckpoint,
) -> SourceProgressSnapshot {
    let mut view = SourceProgressSnapshot {
        ready: true,
        recovered: true,
        persistent: true,
        ..Default::default()
    };
    view.checkpoints.insert(
        SourceProgressKey::Source(ComponentId::try_new(SOURCE_ID).unwrap()),
        checkpoint,
    );
    view
}

/// After a restart the source resumes from the oldest subscriber's position.
/// A sibling's position saved before the restart becomes the view's
/// confirmation once the oldest subscriber leaves, before this run has
/// emitted that far again. Every active subscriber has handled it, so it is
/// valid feedback: the source keeps streaming instead of failing. A position
/// numbered above every number the source sent, or from another binding, is
/// still refused.
#[tokio::test]
async fn the_views_confirmation_beyond_what_this_run_emitted_is_feedback() -> Result<()> {
    let limits = limits(16);
    let mut transaction = transactions();
    let mut before = ChangeEmission::new(stream(), None, 0, 0, Arc::new(AtomicU64::new(0)), limits);
    let saved = feed_changes(&mut transaction, &mut before, &self::transaction(), false)?;
    let (oldest, sibling) = (change_cursor(&saved[0])?, checkpoint_of(&saved[1])?);
    let floor = sibling.sequence + (1 << 20);
    let resumed = ChangeEmission::new(
        stream(),
        Some(oldest),
        floor,
        0,
        Arc::new(AtomicU64::new(floor)),
        limits,
    );
    let transaction = transactions();
    assert_eq!(
        resumed.confirmed(&viewing(sibling.clone()), &transaction)?,
        Some(100),
        "the sibling's complete commit, although this run emitted nothing yet"
    );
    let mut foreign: ChangePosition =
        serde_json::from_slice(sibling.source_position.as_deref().context("position")?)?;
    foreign.binding = [9; 32];
    let rebound = drasi_plugin_sdk::types::interface::SourceCheckpoint::new(
        foreign.sequence,
        Some(serde_json::to_vec(&foreign)?.into()),
    );
    assert!(resumed.confirmed(&viewing(rebound), &transaction).is_err());
    let mut unsent: ChangePosition =
        serde_json::from_slice(sibling.source_position.as_deref().context("position")?)?;
    unsent.sequence = floor + 1;
    let unsent = drasi_plugin_sdk::types::interface::SourceCheckpoint::new(
        unsent.sequence,
        Some(serde_json::to_vec(&unsent)?.into()),
    );
    assert!(resumed.confirmed(&viewing(unsent), &transaction).is_err());

    // The worker sends it as standby feedback and keeps running.
    let emission = Emission::Changes(ChangeEmission::new(
        stream(),
        None,
        floor,
        0,
        Arc::new(AtomicU64::new(floor)),
        limits,
    ));
    let (progress, watch) = ready_progress();
    let (mut worker, mut server) = scripted_worker(limits, emission, watch).await?;
    worker.idle_progress = Duration::from_secs(3600);
    let (sender, _receiver) = mpsc::channel(4);
    let run = tokio::spawn(async move {
        let result = worker.run(sender).await;
        (worker, result)
    });
    progress.send_replace(Arc::new(viewing(sibling)));
    let flushed = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            assert_eq!(server.read_u8().await?, b'd');
            let length = server.read_u32().await? as usize;
            let mut data = vec![0; length - 4];
            server.read_exact(&mut data).await?;
            if data[0] == b'r' {
                let flush = u64::from_be_bytes(data[9..17].try_into()?);
                if flush == 100 {
                    return Result::<u64>::Ok(flush);
                }
            }
        }
    })
    .await??;
    assert_eq!(flushed, 100);
    assert!(!run.is_finished(), "the source keeps streaming");
    drop(server);
    let (worker, result) = run.await?;
    assert!(result.is_err(), "the scripted server closed");
    assert_eq!(worker.confirmed, 100);
    Ok(())
}

/// A reconnect or re-read replays from an older position but keeps the
/// logical numbering: a row sent again is numbered above everything sent
/// before, so no subscriber sees a number go backward.
#[tokio::test]
async fn a_rewound_stream_keeps_every_number_it_sent() -> Result<()> {
    let limits = limits(16);
    let mut transaction = transactions();
    let mut rows = ChangeEmission::new(stream(), None, 0, 0, Arc::new(AtomicU64::new(0)), limits);
    let first = feed_changes(&mut transaction, &mut rows, &self::transaction(), false)?;
    let numbers = first
        .iter()
        .map(|output| Ok(change_cursor(output)?.sequence))
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(numbers, [1, 2]);
    rows.rewind(Some(change_cursor(&first[0])?), 0);
    let mut transaction = transactions();
    transaction.resume = 99;
    let again = feed_changes(&mut transaction, &mut rows, &self::transaction(), false)?;
    assert_eq!(again.len(), 1, "only the row after the rewound position");
    let replayed = change_cursor(&again[0])?;
    assert_eq!((replayed.offset, replayed.count), (Some(1), 2));
    assert_eq!(replayed.sequence, 3, "above every number sent before");
    Ok(())
}

/// A catch-up read numbers the changes it replays between the subscriber's
/// saved number and the live source's number for its furthest emission. The
/// change at that position carries the live number, a later one is left to
/// the live stream, and a read that passes the position without a change
/// there ends with a progress record carrying the live number.
#[tokio::test]
async fn a_catch_up_ends_at_the_live_sources_position_and_number() -> Result<()> {
    use crate::changes::Bound;
    let limits = limits(16);
    let mut live = transactions();
    let mut rows = ChangeEmission::new(stream(), None, 0, 0, Arc::new(AtomicU64::new(0)), limits);
    let sent = feed_changes(&mut live, &mut rows, &self::transaction(), false)?;
    let (first, second) = (change_cursor(&sent[0])?, change_cursor(&sent[1])?);
    let after = ChangePosition::progress([1; 32], 90, 7, None);
    let catch_up = |bound: Bound| {
        ChangeEmission::new(
            stream(),
            Some(after.clone()),
            after.sequence,
            90,
            Arc::new(AtomicU64::new(after.sequence)),
            limits,
        )
        .catching_up(bound)
    };
    let read = |rows: &mut ChangeEmission| -> Result<Vec<ChangePosition>> {
        let mut transaction = transactions();
        transaction.resume = 90;
        feed_changes(&mut transaction, rows, &self::transaction(), false)?
            .iter()
            .map(change_cursor)
            .collect()
    };

    // The live source's furthest emission is the second row, numbered 50.
    let mut at = catch_up(Bound::new(
        ChangePosition {
            sequence: 50,
            ..second.clone()
        },
        50,
    ));
    let emitted = read(&mut at)?;
    assert_eq!(
        emitted.iter().map(|row| row.sequence).collect::<Vec<_>>(),
        [8, 50]
    );
    assert!(at.reached());
    assert_eq!(at.last(), emitted.last());
    assert!(at.finish(chrono::Utc::now(), &transactions())?.is_none());

    // It is the first row: the second is the live stream's.
    let mut before = catch_up(Bound::new(
        ChangePosition {
            sequence: 40,
            ..first.clone()
        },
        40,
    ));
    let emitted = read(&mut before)?;
    assert_eq!(emitted.len(), 1);
    assert_eq!((emitted[0].offset, emitted[0].sequence), (Some(0), 40));

    // It is a later progress record: the read ends there.
    let mut beyond = catch_up(Bound::new(
        ChangePosition::progress([1; 32], 0x200, 60, None),
        60,
    ));
    assert_eq!(read(&mut beyond)?.len(), 2);
    assert!(!beyond.reached());
    let record = beyond
        .finish(chrono::Utc::now(), &transactions())?
        .context("a final progress record")?;
    let record = change_cursor(&record)?;
    assert_eq!(
        (record.commit_lsn, record.offset, record.sequence),
        (0x200, None, 60)
    );
    assert!(beyond.reached());

    // The live source left too few numbers below its position.
    let mut short = catch_up(Bound::new(
        ChangePosition {
            sequence: 8,
            ..second
        },
        8,
    ));
    assert!(read(&mut short).is_err());
    Ok(())
}

/// While every subscriber is stopped, feedback releases the WAL beyond
/// `stoppedHistoryLimitBytes` behind the server's WAL end, but only WAL this
/// run has handled. While a subscriber runs, nothing is released.
#[tokio::test]
async fn stopped_subscribers_release_wal_beyond_the_limit() -> Result<()> {
    let limits = limits(16);
    let emission = Emission::Changes(ChangeEmission::new(
        stream(),
        None,
        0,
        0,
        Arc::new(AtomicU64::new(0)),
        limits,
    ));
    let (progress, watch) = ready_progress();
    let (mut worker, _server) = scripted_worker(limits, emission, watch).await?;
    worker.config.stopped_history_limit_bytes = 1000;
    worker.transactions.managed_slot = Some("slot".into());
    worker.wal_end = 5000;
    worker.transactions.resume = 3000;
    worker.feedback().await?;
    assert_eq!(
        worker.confirmed, 0,
        "a running subscriber holds the history"
    );
    progress.send_replace(Arc::new(SourceProgressSnapshot {
        ready: true,
        persistent: true,
        history_unheld: true,
        ..Default::default()
    }));
    worker.feedback().await?;
    assert_eq!(
        (worker.confirmed, worker.released),
        (3000, 3000),
        "only WAL this run handled is released"
    );
    worker.transactions.resume = 4500;
    worker.feedback().await?;
    assert_eq!(
        (worker.confirmed, worker.released),
        (4000, 4000),
        "the limit behind the WAL end is kept"
    );
    worker.wal_end = 4800;
    worker.feedback().await?;
    assert_eq!(
        worker.confirmed, 4000,
        "under the limit nothing more is released"
    );
    Ok(())
}

/// A worker that outlives the stop deadline, even its abort (it blocks
/// its thread), stays owned and the stop is retryable, so a later stop
/// joins it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_past_its_deadline_keeps_the_worker_and_is_retryable() -> Result<()> {
    let mut config: PostgresTransactionConfig = serde_json::from_value(serde_json::json!({
        "database": "database", "user": "user", "publication": "publication",
        "ioTimeoutMs": 1000
    }))?;
    config.bind_instance("instance")?;
    let mut source = PostgresTransactionsSource::new(
        ComponentId::try_new("6f2b9c0e-2c1a-5d7e-9a3b-1f4e8d6c2a10")?,
        stream(),
        config,
        SourceProgressView::new(Arc::new(NoProgress(ComponentId::try_new(
            "3f79afd1-493c-5244-9192-130ea10d824f",
        )?))),
        false,
    )?;
    let (release, held) = std::sync::mpsc::channel::<()>();
    own_component_worker(&mut source.worker, async move {
        let _ = held.recv();
        Ok(())
    })?;
    let stop = |deadline: Duration| {
        StopContext::new(
            drasi_plugin_sdk::lifecycle::OperationScope::new(
                "test",
                "component",
                1,
                Some(Instant::now() + deadline),
                drasi_plugin_sdk::lifecycle::CancellationToken::new(),
            ),
            StopMode::Drain,
        )
    };
    let error = source
        .stop(&stop(Duration::from_millis(50)))
        .await
        .expect_err("the held worker outlives the deadline");
    assert_eq!(
        error.kind(),
        drasi_plugin_sdk::lifecycle::FailureKind::Transient
    );
    assert!(source.worker.is_some(), "the worker stays owned");
    let _ = release.send(());
    source.stop(&stop(Duration::from_secs(5))).await?;
    assert!(source.worker.is_none());
    Ok(())
}

/// A port view a test drives.
struct Watched(ComponentId, watch::Receiver<Arc<SourceProgressSnapshot>>);
impl drasi_plugin_sdk::contracts::SourceProgressProvider for Watched {
    fn graph_id(&self) -> &str {
        "graph"
    }
    fn component_id(&self) -> &ComponentId {
        &self.0
    }
    fn snapshot(&self) -> Result<Arc<SourceProgressSnapshot>> {
        Ok(self.1.borrow().clone())
    }
    fn subscribe(&self) -> Result<Box<dyn drasi_plugin_sdk::contracts::SourceProgressUpdates>> {
        Ok(Box::new(self.1.clone()))
    }
}

/// Once every subscriber of a coordinated source is stopped or failed, none
/// holds its history and none may ever complete a snapshot, so Start does
/// not wait for one: the source starts parked, without connecting. When a
/// subscriber completes a snapshot, the source opens replication from it
/// (here the server refuses the connection, which `next` reports).
#[tokio::test]
async fn a_coordinated_source_parks_until_a_subscriber_completes_a_snapshot() -> Result<()> {
    use drasi_plugin_sdk::testing::contexts;
    let mut config = PostgresTransactionConfig::new("127.0.0.1", 1, "database", "user", "pub");
    config.io_timeout_ms = NonZeroU64::new(1000).context("timeout")?;
    config.bind_instance("instance")?;
    let (progress, view) = watch::channel(Arc::new(SourceProgressSnapshot {
        ready: true,
        persistent: true,
        history_unheld: true,
        ..Default::default()
    }));
    let mut source = PostgresChangesSource::new(
        ComponentId::try_new(SOURCE_ID)?,
        stream(),
        config,
        SourceProgressView::new(Arc::new(Watched(ComponentId::try_new(SOURCE_ID)?, view))),
        true,
        true,
    )?;
    tokio::time::timeout(Duration::from_secs(5), source.start(&mut contexts::start()))
        .await
        .context("Start must not wait for a snapshot nobody can complete")??;
    let next = tokio::time::timeout(Duration::from_millis(100), source.next()).await;
    assert!(next.is_err(), "a parked source emits nothing");
    progress.send_replace(Arc::new(SourceProgressSnapshot {
        ready: true,
        persistent: true,
        bootstrap_complete: true,
        ..Default::default()
    }));
    let opened = tokio::time::timeout(Duration::from_secs(5), source.next())
        .await
        .context("a completed snapshot unparks the source")?;
    assert!(opened.is_err(), "it opens replication from the snapshot");
    source.stop(&contexts::stop(StopMode::Abort)).await?;
    Ok(())
}
