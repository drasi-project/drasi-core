// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

// --- WriteBuffer: String operations ---

#[test]
fn string_set_and_get() {
    let mut buf = WriteBuffer::new();
    buf.string_set("k1".into(), b"hello".to_vec());
    match buf.string_get("k1") {
        BufferReadResult::Found(v) => assert_eq!(v, b"hello"),
        _ => panic!("expected Found"),
    }
}

#[test]
fn string_overwrite() {
    let mut buf = WriteBuffer::new();
    buf.string_set("k1".into(), b"v1".to_vec());
    buf.string_set("k1".into(), b"v2".to_vec());
    match buf.string_get("k1") {
        BufferReadResult::Found(v) => assert_eq!(v, b"v2"),
        _ => panic!("expected Found"),
    }
}

#[test]
fn string_get_not_in_buffer() {
    let buf = WriteBuffer::new();
    assert!(matches!(
        buf.string_get("k1"),
        BufferReadResult::NotInBuffer
    ));
}

#[test]
fn string_get_after_del_returns_key_deleted() {
    let mut buf = WriteBuffer::new();
    buf.string_set("k1".into(), b"v1".to_vec());
    buf.del("k1".into());
    assert!(matches!(buf.string_get("k1"), BufferReadResult::KeyDeleted));
}

// --- WriteBuffer: Hash operations ---

#[test]
fn hash_field_set_and_get() {
    let mut buf = WriteBuffer::new();
    buf.hash_set("h1".into(), "f1", b"val".to_vec());
    match buf.hash_get("h1", "f1") {
        BufferReadResult::Found(v) => assert_eq!(v, b"val"),
        _ => panic!("expected Found"),
    }
    // Unknown field falls through
    assert!(matches!(
        buf.hash_get("h1", "f2"),
        BufferReadResult::NotInBuffer
    ));
}

#[test]
fn hash_field_del() {
    let mut buf = WriteBuffer::new();
    buf.hash_set("h1".into(), "f1", b"val".to_vec());
    buf.hash_del("h1".into(), "f1");
    assert!(matches!(
        buf.hash_get("h1", "f1"),
        BufferReadResult::KeyDeleted
    ));
}

#[test]
fn hash_whole_key_del_then_field_set_creates_fresh() {
    let mut buf = WriteBuffer::new();
    buf.hash_set("h1".into(), "f1", b"old".to_vec());
    buf.del("h1".into());
    buf.hash_set("h1".into(), "f2", b"new".to_vec());
    // f1 should not be in the fresh hash — returns KeyDeleted because
    // the key was cleared and f1 is not in the new hash's fields.
    assert!(matches!(
        buf.hash_get("h1", "f1"),
        BufferReadResult::KeyDeleted
    ));
    match buf.hash_get("h1", "f2") {
        BufferReadResult::Found(v) => assert_eq!(v, b"new"),
        _ => panic!("expected Found"),
    }
}

// --- WriteBuffer: Set operations ---

#[test]
fn set_add_and_membership() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"m1".to_vec());
    match buf.set_is_member("s1", b"m1") {
        BufferReadResult::Found(true) => {}
        _ => panic!("expected Found(true)"),
    }
    assert!(matches!(
        buf.set_is_member("s1", b"m2"),
        BufferReadResult::NotInBuffer
    ));
}

#[test]
fn set_remove_and_membership() {
    let mut buf = WriteBuffer::new();
    buf.set_remove("s1".into(), b"m1".to_vec());
    match buf.set_is_member("s1", b"m1") {
        BufferReadResult::Found(false) => {}
        _ => panic!("expected Found(false)"),
    }
}

#[test]
fn set_double_toggle_add_remove_add() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"m1".to_vec());
    buf.set_remove("s1".into(), b"m1".to_vec());
    // After add→remove, the member is gone, whatever Redis has
    assert!(matches!(
        buf.set_is_member("s1", b"m1"),
        BufferReadResult::Found(false)
    ));
    // Re-add
    buf.set_add("s1".into(), b"m1".to_vec());
    match buf.set_is_member("s1", b"m1") {
        BufferReadResult::Found(true) => {}
        _ => panic!("expected Found(true) after re-add"),
    }
}

#[test]
fn set_del_then_add_creates_fresh() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"m1".to_vec());
    buf.del("s1".into());
    assert!(matches!(
        buf.set_is_member("s1", b"m1"),
        BufferReadResult::KeyDeleted
    ));
    buf.set_add("s1".into(), b"m2".to_vec());
    match buf.set_is_member("s1", b"m2") {
        BufferReadResult::Found(true) => {}
        _ => panic!("expected Found(true) after del+add"),
    }
    // Key should be tracked in cleared_keys so drain emits DEL before SADD
    assert!(buf.cleared_keys.contains("s1"));
}

#[test]
fn set_get_deltas() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"a".to_vec());
    buf.set_add("s1".into(), b"b".to_vec());
    buf.set_remove("s1".into(), b"c".to_vec());
    match buf.set_get_deltas("s1") {
        BufferReadResult::Found(deltas) => {
            assert!(deltas.added.contains(b"a".as_slice()));
            assert!(deltas.added.contains(b"b".as_slice()));
            assert!(deltas.removed.contains(b"c".as_slice()));
        }
        _ => panic!("expected Found"),
    }
}

// --- WriteBuffer: Sorted set operations ---

#[test]
fn zset_add_and_get_deltas() {
    let mut buf = WriteBuffer::new();
    buf.zset_add("z1".into(), b"m1".to_vec(), 1.0);
    buf.zset_add("z1".into(), b"m2".to_vec(), 2.0);
    match buf.zset_get_deltas("z1") {
        BufferReadResult::Found(deltas) => {
            assert_eq!(deltas.added.get(b"m1".as_slice()), Some(&1.0));
            assert_eq!(deltas.added.get(b"m2".as_slice()), Some(&2.0));
            assert!(deltas.removed.is_empty());
        }
        _ => panic!("expected Found"),
    }
}

#[test]
fn zset_remove() {
    let mut buf = WriteBuffer::new();
    buf.zset_remove("z1".into(), b"m1".to_vec());
    match buf.zset_get_deltas("z1") {
        BufferReadResult::Found(deltas) => {
            assert!(deltas.added.is_empty());
            assert!(deltas.removed.contains(b"m1".as_slice()));
        }
        _ => panic!("expected Found"),
    }
}

/// Redis can have a member that the session removed, added and removed again.
#[test]
fn zset_remove_of_an_added_member_removes_it_from_redis_too() {
    let mut buf = WriteBuffer::new();
    buf.zset_remove("z1".into(), b"m1".to_vec());
    buf.zset_add("z1".into(), b"m1".to_vec(), 1.0);
    buf.zset_remove("z1".into(), b"m1".to_vec());
    match buf.zset_get_deltas("z1") {
        BufferReadResult::Found(deltas) => {
            assert!(deltas.added.is_empty());
            assert!(deltas.removed.contains(b"m1".as_slice()));
        }
        _ => panic!("expected Found"),
    }
}

#[test]
fn zset_score_update() {
    let mut buf = WriteBuffer::new();
    buf.zset_add("z1".into(), b"m1".to_vec(), 1.0);
    buf.zset_add("z1".into(), b"m1".to_vec(), 5.0);
    match buf.zset_get_deltas("z1") {
        BufferReadResult::Found(deltas) => {
            assert_eq!(deltas.added.get(b"m1".as_slice()), Some(&5.0));
        }
        _ => panic!("expected Found"),
    }
}

// --- WriteBuffer: Cross-type operations ---

#[test]
fn del_string_then_set_as_hash() {
    let mut buf = WriteBuffer::new();
    buf.string_set("k1".into(), b"val".to_vec());
    buf.del("k1".into());
    buf.hash_set("k1".into(), "f1", b"hval".to_vec());
    // Should now be a hash
    match buf.hash_get("k1", "f1") {
        BufferReadResult::Found(v) => assert_eq!(v, b"hval"),
        _ => panic!("expected Found"),
    }
    // String accessor should not find it
    assert!(matches!(
        buf.string_get("k1"),
        BufferReadResult::NotInBuffer
    ));
}

// --- WriteBuffer: drain_into_pipeline ---

#[test]
fn drain_empty_buffer_produces_no_commands() {
    let mut buf = WriteBuffer::new();
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    // Pipeline should have no commands — we verify by checking it was not modified
    // (no public len method, but we can verify the buffer is now empty)
    assert!(buf.keys.is_empty());
}

#[test]
fn drain_deleted_key() {
    let mut buf = WriteBuffer::new();
    buf.del("k1".into());
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
}

#[test]
fn drain_string_value() {
    let mut buf = WriteBuffer::new();
    buf.string_set("k1".into(), b"v1".to_vec());
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
}

#[test]
fn drain_hash_with_set_and_del_fields() {
    let mut buf = WriteBuffer::new();
    buf.hash_set("h1".into(), "f1", b"v1".to_vec());
    buf.hash_set("h1".into(), "f2", b"v2".to_vec());
    buf.hash_del("h1".into(), "f3");
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
}

#[test]
fn drain_set_with_add_and_remove() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"a".to_vec());
    buf.set_remove("s1".into(), b"b".to_vec());
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
}

#[test]
fn drain_sorted_set_with_add_and_remove() {
    let mut buf = WriteBuffer::new();
    buf.zset_add("z1".into(), b"m1".to_vec(), 1.0);
    buf.zset_remove("z1".into(), b"m2".to_vec());
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
}

#[test]
fn drain_del_then_set_add_clears_stale_members() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"old".to_vec());
    buf.del("s1".into());
    buf.set_add("s1".into(), b"new".to_vec());
    assert!(buf.cleared_keys.contains("s1"));
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
    assert!(buf.cleared_keys.is_empty());
}

#[test]
fn drain_del_then_zset_add_clears_stale_members() {
    let mut buf = WriteBuffer::new();
    buf.zset_add("z1".into(), b"old".to_vec(), 1.0);
    buf.del("z1".into());
    buf.zset_add("z1".into(), b"new".to_vec(), 2.0);
    assert!(buf.cleared_keys.contains("z1"));
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
    assert!(buf.cleared_keys.is_empty());
}

#[test]
fn drain_del_then_hash_set_clears_stale_fields() {
    let mut buf = WriteBuffer::new();
    buf.hash_set("h1".into(), "f1", b"old".to_vec());
    buf.del("h1".into());
    buf.hash_set("h1".into(), "f2", b"new".to_vec());
    assert!(buf.cleared_keys.contains("h1"));
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
    assert!(buf.cleared_keys.is_empty());
}

#[test]
fn drain_del_only_no_rewrite_not_in_cleared() {
    let mut buf = WriteBuffer::new();
    buf.del("k1".into());
    // cleared_keys tracks it, but KeyState is still Deleted
    assert!(buf.cleared_keys.contains("k1"));
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
    assert!(buf.cleared_keys.is_empty());
}

#[test]
fn string_set_after_del_not_affected() {
    // SET is a full overwrite in Redis, so cleared_keys is tracked
    // but drain_into_pipeline skips DEL for StringValue.
    let mut buf = WriteBuffer::new();
    buf.string_set("k1".into(), b"v1".to_vec());
    buf.del("k1".into());
    buf.string_set("k1".into(), b"v2".to_vec());
    assert!(buf.cleared_keys.contains("k1"));
    let mut pipeline = redis::pipe();
    buf.drain_into_pipeline(&mut pipeline);
    assert!(buf.keys.is_empty());
    assert!(buf.cleared_keys.is_empty());
}

// --- GarnetSessionState unit tests ---

use shared_tests::redis_helpers::setup_redis;

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn begin_creates_buffer() {
    let redis = setup_redis().await;
    let client = redis::Client::open(redis.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection);
    state.begin().expect("begin should succeed");
    assert!(state.lock().expect("lock").is_some());
    redis.cleanup().await;
}

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn begin_twice_nests() {
    let redis = setup_redis().await;
    let client = redis::Client::open(redis.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection);
    state.begin().expect("first begin");
    state.begin().expect("second begin should succeed (nested)");
    // Buffer should still be present
    assert!(state.lock().expect("lock").is_some());
    redis.cleanup().await;
}

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn rollback_clears_buffer() {
    let redis = setup_redis().await;
    let client = redis::Client::open(redis.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection);
    state.begin().expect("begin");
    state.rollback().expect("rollback");
    assert!(!state.lock().expect("lock").is_some());
    redis.cleanup().await;
}

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn drop_warns_on_active_session() {
    let redis = setup_redis().await;
    let client = redis::Client::open(redis.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection);
    state.begin().expect("begin");
    drop(state); // Should warn but not panic
    redis.cleanup().await;
}

// --- Issue 1: cleared_keys / full_replace tests ---

#[test]
fn set_del_then_add_is_member_unknown_returns_false() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"m1".to_vec());
    buf.del("s1".into());
    buf.set_add("s1".into(), b"m2".to_vec());
    // m1 is not in the new set — should return Found(false), not NotInBuffer
    match buf.set_is_member("s1", b"m1") {
        BufferReadResult::Found(false) => {}
        other => panic!("expected Found(false), got {other:?}"),
    }
}

#[test]
fn set_del_then_add_get_deltas_full_replace() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"old".to_vec());
    buf.del("s1".into());
    buf.set_add("s1".into(), b"new".to_vec());
    match buf.set_get_deltas("s1") {
        BufferReadResult::Found(deltas) => {
            assert!(
                deltas.full_replace,
                "full_replace should be true after del+add"
            );
            assert!(deltas.added.contains(b"new".as_slice()));
        }
        other => panic!("expected Found, got {other:?}"),
    }
}

#[test]
fn set_no_del_get_deltas_not_full_replace() {
    let mut buf = WriteBuffer::new();
    buf.set_add("s1".into(), b"m1".to_vec());
    match buf.set_get_deltas("s1") {
        BufferReadResult::Found(deltas) => {
            assert!(
                !deltas.full_replace,
                "full_replace should be false without del"
            );
        }
        other => panic!("expected Found, got {other:?}"),
    }
}

#[test]
fn zset_del_then_add_get_deltas_full_replace() {
    let mut buf = WriteBuffer::new();
    buf.zset_add("z1".into(), b"old".to_vec(), 1.0);
    buf.del("z1".into());
    buf.zset_add("z1".into(), b"new".to_vec(), 2.0);
    match buf.zset_get_deltas("z1") {
        BufferReadResult::Found(deltas) => {
            assert!(
                deltas.full_replace,
                "full_replace should be true after del+add"
            );
            assert_eq!(deltas.added.get(b"new".as_slice()), Some(&2.0));
        }
        other => panic!("expected Found, got {other:?}"),
    }
}

#[test]
fn hash_del_then_set_get_unknown_field_returns_deleted() {
    let mut buf = WriteBuffer::new();
    buf.hash_set("h1".into(), "f1", b"v1".to_vec());
    buf.del("h1".into());
    buf.hash_set("h1".into(), "f2", b"v2".to_vec());
    // f1 is not in the new hash — should return KeyDeleted
    assert!(matches!(
        buf.hash_get("h1", "f1"),
        BufferReadResult::KeyDeleted
    ));
    // f2 should be found
    match buf.hash_get("h1", "f2") {
        BufferReadResult::Found(v) => assert_eq!(v, b"v2"),
        other => panic!("expected Found, got {other:?}"),
    }
}

// --- Nesting tests ---

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn nested_begin_commit() {
    let redis_guard = setup_redis().await;
    let client = redis::Client::open(redis_guard.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection.clone());

    state.begin().expect("outer begin"); // depth 0→1
    state.begin().expect("inner begin"); // depth 1→2

    {
        let mut guard = state.lock().expect("lock");
        guard
            .as_mut()
            .unwrap()
            .string_set("test:nest:k1".into(), b"v1".to_vec());
    }

    state.commit().await.expect("inner commit"); // depth 2→1 (no-op)

    // Write checkpoint between inner commit and outer commit
    {
        let mut guard = state.lock().expect("lock");
        guard
            .as_mut()
            .unwrap()
            .string_set("test:nest:k2".into(), b"v2".to_vec());
    }

    state.commit().await.expect("outer commit"); // depth 1→0 (real commit)

    // Verify both keys persisted in Redis
    let mut con = connection.clone();
    let v1: Option<Vec<u8>> = redis::cmd("GET")
        .arg("test:nest:k1")
        .query_async(&mut con)
        .await
        .unwrap();
    let v2: Option<Vec<u8>> = redis::cmd("GET")
        .arg("test:nest:k2")
        .query_async(&mut con)
        .await
        .unwrap();
    assert_eq!(v1.as_deref(), Some(b"v1".as_slice()));
    assert_eq!(v2.as_deref(), Some(b"v2".as_slice()));

    redis_guard.cleanup().await;
}

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn outer_rollback_after_inner_commit() {
    let redis_guard = setup_redis().await;
    let client = redis::Client::open(redis_guard.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection.clone());

    state.begin().expect("outer begin");
    state.begin().expect("inner begin");

    {
        let mut guard = state.lock().expect("lock");
        guard
            .as_mut()
            .unwrap()
            .string_set("test:rollback:k1".into(), b"v1".to_vec());
    }

    state.commit().await.expect("inner commit"); // depth 2→1 (no-op)
    state.rollback().expect("outer rollback"); // depth 1→0, buffer dropped

    // Nothing should be in Redis
    let mut con = connection.clone();
    let v: Option<Vec<u8>> = redis::cmd("GET")
        .arg("test:rollback:k1")
        .query_async(&mut con)
        .await
        .unwrap();
    assert!(v.is_none());

    redis_guard.cleanup().await;
}

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn inner_rollback_aborts_all() {
    let redis_guard = setup_redis().await;
    let client = redis::Client::open(redis_guard.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection);

    state.begin().expect("outer begin");
    state.begin().expect("inner begin");

    {
        let mut guard = state.lock().expect("lock");
        guard
            .as_mut()
            .unwrap()
            .string_set("test:innerrb:k1".into(), b"v1".to_vec());
    }

    state.rollback().expect("inner rollback"); // depth→0, buffer dropped

    // Buffer should be None
    assert!(!state.lock().expect("lock").is_some());
    // Commit at depth 0 should error
    assert!(state.commit().await.is_err());
    // Rollback at depth 0 should be a no-op
    assert!(state.rollback().is_ok());

    redis_guard.cleanup().await;
}

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn triple_nesting() {
    let redis_guard = setup_redis().await;
    let client = redis::Client::open(redis_guard.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection.clone());

    state.begin().expect("begin 1"); // depth 1
    state.begin().expect("begin 2"); // depth 2
    state.begin().expect("begin 3"); // depth 3

    {
        let mut guard = state.lock().expect("lock");
        guard
            .as_mut()
            .unwrap()
            .string_set("test:triple:k1".into(), b"v1".to_vec());
    }

    state.commit().await.expect("commit 3"); // depth 3→2
    state.commit().await.expect("commit 2"); // depth 2→1
    state.commit().await.expect("commit 1"); // depth 1→0 (real commit)

    let mut con = connection.clone();
    let v: Option<Vec<u8>> = redis::cmd("GET")
        .arg("test:triple:k1")
        .query_async(&mut con)
        .await
        .unwrap();
    assert_eq!(v.as_deref(), Some(b"v1".as_slice()));

    redis_guard.cleanup().await;
}

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn commit_at_depth_zero_errors() {
    let redis_guard = setup_redis().await;
    let client = redis::Client::open(redis_guard.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection);
    assert!(state.commit().await.is_err());
    redis_guard.cleanup().await;
}

#[allow(clippy::unwrap_used)]
#[tokio::test]
async fn rollback_at_depth_zero_is_noop() {
    let redis_guard = setup_redis().await;
    let client = redis::Client::open(redis_guard.url()).unwrap();
    let connection = client.get_multiplexed_async_connection().await.unwrap();
    let state = GarnetSessionState::new(connection);
    assert!(state.rollback().is_ok());
    redis_guard.cleanup().await;
}
