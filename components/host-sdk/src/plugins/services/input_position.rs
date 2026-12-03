// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context as _;
use std::sync::Arc;

use drasi_contracts::{
    decode_bounded_messagepack, InputPositionComparator, InputPositionPolicy,
    MAX_SOURCE_POSITION_BYTES,
};
use drasi_plugin_sdk::{
    __host::transport::{take_reply, Failure},
    abi::{self, position_policy::InputPositionPolicy as PolicyTable},
    input_position::decode_key,
};

use crate::plugins::proxy::plugin_operation_cause;

struct Comparator(PolicyTable);
// SAFETY: The producer alone dereferences and releases its immutable policy context.
unsafe impl Send for Comparator {}
// SAFETY: as for `Send` above.
unsafe impl Sync for Comparator {}
impl Drop for Comparator {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { self.0.release.expect("validated")(self.0.context) };
    }
}

impl InputPositionComparator for Comparator {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> anyhow::Result<bool> {
        anyhow::ensure!(
            event.len() <= MAX_SOURCE_POSITION_BYTES && handled.len() <= MAX_SOURCE_POSITION_BYTES,
            "input position exceeds the source cursor limit"
        );
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let bytes = unsafe {
            take_reply(self.0.is_after.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                self.0.context,
                abi::BorrowedBytes::new(event),
                abi::BorrowedBytes::new(handled),
            ))
        }
        .map_err(plugin_operation_cause)?;
        decode_bounded_messagepack(&bytes, 1)
            .map_err(|error| plugin_operation_cause(Failure::protocol(error.to_string())))
    }
}

pub(crate) unsafe fn from_borrowed(
    raw: PolicyTable,
) -> anyhow::Result<Option<Arc<InputPositionPolicy>>> {
    raw.header.validate::<PolicyTable>()?;
    if raw.context.is_null() {
        anyhow::ensure!(
            raw.retain.is_none()
                && raw.release.is_none()
                && raw.describe.is_none()
                && raw.is_after.is_none(),
            "empty input position policy contains callbacks"
        );
        return Ok(None);
    }
    anyhow::ensure!(
        raw.retain.is_some()
            && raw.release.is_some()
            && raw.describe.is_some()
            && raw.is_after.is_some(),
        "incomplete input position policy"
    );
    // SAFETY: the callback table was validated when it was bound and its context stays retained
    // until release; the call follows the callback's ABI contract.
    let description = unsafe {
        take_reply(raw.describe.context(
            "plugin callback table lacks an entry it was validated to have",
        )?(raw.context))
    }
    .map_err(plugin_operation_cause)?;
    let key = decode_key(&description)?;
    // SAFETY: the callback table was validated when it was bound and its context stays retained
    // until release; the call follows the callback's ABI contract.
    unsafe {
        raw.retain
            .context("plugin callback table lacks an entry it was validated to have")?(
            raw.context
        )
    };
    let comparator = Arc::new(Comparator(raw));
    Ok(Some(Arc::new(InputPositionPolicy::new(key, comparator)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::SourceProgressKey;
    use drasi_plugin_sdk::{
        __host::transport,
        input_position::{encode, encode_key},
    };
    use std::{
        ffi::c_void,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Foreign {
        references: AtomicUsize,
        description: Vec<u8>,
        response: Vec<u8>,
    }
    unsafe extern "C" fn retain(context: *mut c_void) {
        unsafe { &*context.cast::<Foreign>() }
            .references
            .fetch_add(1, Ordering::AcqRel);
    }
    unsafe extern "C" fn release(context: *mut c_void) {
        unsafe { &*context.cast::<Foreign>() }
            .references
            .fetch_sub(1, Ordering::AcqRel);
    }
    unsafe extern "C" fn describe(context: *mut c_void) -> abi::Reply {
        transport::reply_boundary(|| Ok(unsafe { &*context.cast::<Foreign>() }.description.clone()))
    }
    unsafe extern "C" fn compare(
        context: *mut c_void,
        _: abi::BorrowedBytes,
        _: abi::BorrowedBytes,
    ) -> abi::Reply {
        transport::reply_boundary(|| Ok(unsafe { &*context.cast::<Foreign>() }.response.clone()))
    }
    fn table(state: &Foreign) -> PolicyTable {
        PolicyTable {
            header: abi::Header::new::<PolicyTable>(),
            context: state as *const Foreign as *mut c_void,
            retain: Some(retain),
            release: Some(release),
            describe: Some(describe),
            is_after: Some(compare),
        }
    }

    #[test]
    fn position_policy_checks_tables_keys_boolean_replies_and_release() -> anyhow::Result<()> {
        let mut foreign = Foreign {
            references: AtomicUsize::new(1),
            description: encode_key(&SourceProgressKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
            ))?,
            response: encode(&true)?,
        };
        assert!(unsafe { from_borrowed(PolicyTable::null())? }.is_none());
        for field in 0..6 {
            let mut raw = table(&foreign);
            match field {
                0 => raw.header.size += 1,
                1 => raw.context = std::ptr::null_mut(),
                2 => raw.retain = None,
                3 => raw.release = None,
                4 => raw.describe = None,
                _ => raw.is_after = None,
            }
            assert!(unsafe { from_borrowed(raw) }.is_err());
            assert_eq!(foreign.references.load(Ordering::Acquire), 1);
        }
        let policy = unsafe { from_borrowed(table(&foreign))? }.unwrap();
        assert_eq!(
            policy.key(),
            &SourceProgressKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID")
            )
        );
        assert!(policy.is_after(&[0], &[1])?);
        assert_eq!(foreign.references.load(Ordering::Acquire), 2);
        let clone = policy.clone();
        drop(policy);
        assert_eq!(foreign.references.load(Ordering::Acquire), 2);
        drop(clone);
        assert_eq!(foreign.references.load(Ordering::Acquire), 1);
        foreign.response = encode(&"not a boolean")?;
        let policy = unsafe { from_borrowed(table(&foreign))? }.unwrap();
        let error = policy.is_after(&[0], &[1]).unwrap_err();
        assert_eq!(
            error.downcast_ref::<Failure>().unwrap().code,
            abi::status::PROTOCOL
        );
        drop(policy);
        foreign.description = encode(&serde_json::json!({"version": 1, "key": {"Source": ""}}))?;
        assert!(unsafe { from_borrowed(table(&foreign)) }.is_err());
        assert_eq!(foreign.references.load(Ordering::Acquire), 1);
        Ok(())
    }
}
