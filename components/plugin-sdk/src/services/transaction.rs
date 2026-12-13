// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::PluginContinuousModel as ContinuousModel;
use crate::{
    abi,
    transport::{checked_table, take_status, Failure, OperationFuture},
    wire,
};
use async_trait::async_trait;
use drasi_contracts::{BinaryEnvelopeCodec, ChangeEnvelope, ChangeSetRef, ComponentId, Schema};
use drasi_core_types::models::{Element, ElementReference, ElementValue};
use serde::{de::DeserializeOwned, Serialize};
use std::sync::Arc;

/// A continuous model that runs inside its input's transaction.
///
/// Only configuration/caches belong on self. State belongs in the borrowed step
/// context; no I/O workers, external effects or commit operation are permitted.
#[async_trait]
pub trait TransactionalComponent: ContinuousModel {
    /// Returns the schema of the envelopes the component receives.
    fn transaction_input_schema(&self) -> Arc<Schema>;
    /// Returns the schema of the envelopes the component emits.
    fn transaction_output_schema(&self) -> Arc<Schema>;
    /// Transforms one input inside its transaction, keeping state only through
    /// `context`.
    ///
    /// # Errors
    ///
    /// Returns an error when the input cannot be processed; the transaction
    /// then fails.
    async fn transform_in_transaction(
        &self,
        input: ChangeEnvelope,
        context: &HostTransactionContext<'_>,
    ) -> anyhow::Result<ChangeEnvelope>;
}

checked_table! {
    struct CheckedTransaction(abi::Transaction) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        request: unsafe extern "C" fn(*mut std::ffi::c_void, u32, abi::BorrowedBytes, *mut abi::OperationHandle) -> abi::Status,
    }
}

pub(crate) struct RetainedTransaction(CheckedTransaction);
// SAFETY: the pointers in this type are only passed back to the producer's callbacks, which the
// ABI requires to be callable from any thread.
unsafe impl Send for RetainedTransaction {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RetainedTransaction {}
impl RetainedTransaction {
    pub(crate) unsafe fn new(raw: *const abi::Transaction) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let raw = CheckedTransaction::check(*unsafe { checked_table(raw)? })
            .filter(|raw| !raw.context.is_null())
            .ok_or_else(|| Failure::protocol("incomplete transaction callbacks"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (raw.retain)(raw.context) };
        Ok(Self(raw))
    }
    pub(crate) async fn call<I: Serialize, O: DeserializeOwned>(
        &self,
        code: u32,
        input: &I,
    ) -> anyhow::Result<O> {
        let bytes = wire::encode(input)?;
        let operation = {
            let mut operation = abi::OperationHandle::null();
            // SAFETY: a successful request returned this operation handle, and this side owns
            // it.
            unsafe {
                take_status((self.0.request)(
                    self.0.context,
                    code,
                    abi::BorrowedBytes::new(&bytes),
                    &mut operation,
                ))?;
                OperationFuture::new(operation)?
            }
        };
        wire::decode(&operation.await?)
    }
}
impl Drop for RetainedTransaction {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
    }
}

/// A non-cloneable borrow, valid for one participant invocation. Host state is
/// accessed by serialized RPCs polled inside the host's original transaction
/// borrow. No Rust TransactionContext or task-local scope crosses the ABI.
pub struct HostTransactionContext<'a> {
    step: &'a ComponentId,
    transaction: &'a RetainedTransaction,
    codec: &'a BinaryEnvelopeCodec,
}
impl<'a> HostTransactionContext<'a> {
    pub(crate) fn new(
        step: &'a ComponentId,
        transaction: &'a RetainedTransaction,
        codec: &'a BinaryEnvelopeCodec,
    ) -> Self {
        Self {
            step,
            transaction,
            codec,
        }
    }
    /// Returns the identifier of the step being invoked.
    pub fn step_id(&self) -> &ComponentId {
        self.step
    }
    async fn call<I: Serialize, O: DeserializeOwned>(
        &self,
        code: u32,
        input: &I,
    ) -> anyhow::Result<O> {
        self.transaction.call(code, input).await
    }
    /// Returns the component's value for `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the Host refuses the request.
    pub async fn get(&self, key: &str) -> anyhow::Result<Option<ElementValue>> {
        self.call(abi::transaction::GET, &key).await
    }
    /// Writes the component's value for `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the Host refuses the request.
    pub async fn put(&self, key: &str, value: ElementValue) -> anyhow::Result<()> {
        self.call(abi::transaction::PUT, &(key, value)).await
    }
    /// Removes the component's value for `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the Host refuses the request.
    pub async fn remove(&self, key: &str) -> anyhow::Result<()> {
        self.call(abi::transaction::REMOVE, &key).await
    }
    /// Returns the element `reference` names.
    ///
    /// # Errors
    ///
    /// Returns an error when the Host refuses the request.
    pub async fn get_element(
        &self,
        reference: &ElementReference,
    ) -> anyhow::Result<Option<Arc<Element>>> {
        let value: Option<Element> = self.call(abi::transaction::GET_ELEMENT, reference).await?;
        Ok(value.map(Arc::new))
    }
    /// Writes an element.
    ///
    /// # Errors
    ///
    /// Returns an error when the Host refuses the request.
    pub async fn put_element(&self, element: &Element) -> anyhow::Result<()> {
        self.call(abi::transaction::PUT_ELEMENT, element).await
    }
    /// Removes the element `reference` names.
    ///
    /// # Errors
    ///
    /// Returns an error when the Host refuses the request.
    pub async fn remove_element(&self, reference: &ElementReference) -> anyhow::Result<()> {
        self.call(abi::transaction::REMOVE_ELEMENT, reference).await
    }
    /// Assigns the host step's authoritative intermediate identity and preserves
    /// annotations/lineage. Final publication/commit remains container-owned.
    pub async fn derive(
        &self,
        input: &ChangeEnvelope,
        changes: ChangeSetRef,
    ) -> anyhow::Result<ChangeEnvelope> {
        self.derive_with_control(input, changes, None).await
    }

    /// Emits an explicit control with the new data, rather than inheriting an input control.
    /// The input's ordering policy is retained.
    pub async fn derive_with_control(
        &self,
        input: &ChangeEnvelope,
        changes: ChangeSetRef,
        control: Option<drasi_contracts::ControlMessage>,
    ) -> anyhow::Result<ChangeEnvelope> {
        self.derive_with_ordering(input, changes, control, input.system().ordering())
            .await
    }

    /// Emits new data with an explicitly chosen ordering policy. `ProducerSequence`
    /// must only be chosen when the receiver has validated the producer's order.
    pub async fn derive_with_ordering(
        &self,
        input: &ChangeEnvelope,
        changes: ChangeSetRef,
        control: Option<drasi_contracts::ControlMessage>,
        ordering: drasi_contracts::ChangeOrdering,
    ) -> anyhow::Result<ChangeEnvelope> {
        let mut system = drasi_contracts::SystemMetadata::new(
            input.system().stream().clone(),
            input.system().sequence(),
        )
        .with_ordering(ordering);
        if let Some(control) = control {
            system = system.with_control(control);
        }
        let output = input.derive(input.id().clone(), changes, system);
        let bytes: serde_bytes::ByteBuf = self
            .call(
                abi::transaction::DERIVE,
                &wire::DeriveRequest {
                    input: self.codec.encode(input)?.into(),
                    output: self.codec.encode(&output)?.into(),
                },
            )
            .await?;
        Ok(self.codec.decode(&bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport;
    use drasi_contracts::GraphChangeCodec;
    use drasi_core_types::models::{ElementMetadata, ElementPropertyMap};
    use std::{
        collections::HashMap,
        ffi::c_void,
        sync::{
            atomic::{AtomicBool, Ordering},
            Mutex,
        },
    };

    #[derive(Default)]
    struct Values {
        values: HashMap<String, ElementValue>,
        elements: HashMap<ElementReference, Element>,
    }
    struct Producer {
        values: Mutex<Values>,
        active: AtomicBool,
    }
    unsafe extern "C" fn retain(context: *mut c_void) {
        transport::drop_boundary(|| unsafe {
            Arc::increment_strong_count(context.cast::<Producer>())
        });
    }
    unsafe extern "C" fn release(context: *mut c_void) {
        transport::drop_boundary(|| unsafe {
            Arc::decrement_strong_count(context.cast::<Producer>())
        });
    }
    unsafe extern "C" fn request(
        context: *mut c_void,
        code: u32,
        input: abi::BorrowedBytes,
        out: *mut abi::OperationHandle,
    ) -> abi::Status {
        transport::status_boundary(|| {
            if out.is_null() {
                return Err(Failure::protocol("null output"));
            }
            let input =
                unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? }.to_vec();
            unsafe { Arc::increment_strong_count(context.cast::<Producer>()) };
            let producer = unsafe { Arc::from_raw(context.cast::<Producer>()) };
            let operation = transport::export_operation(
                async move {
                    if !producer.active.load(Ordering::Acquire) {
                        return Err(Failure::closed());
                    }
                    let execute = || -> anyhow::Result<Vec<u8>> {
                        let mut state = producer.values.lock().unwrap();
                        match code {
                            abi::transaction::GET => {
                                let key: String = wire::decode(&input)?;
                                anyhow::ensure!(key != "denied", "explicit state failure");
                                wire::encode(&state.values.get(&key))
                            }
                            abi::transaction::PUT => {
                                let (key, value): (String, ElementValue) = wire::decode(&input)?;
                                state.values.insert(key, value);
                                wire::encode(&())
                            }
                            abi::transaction::REMOVE => {
                                state.values.remove(&wire::decode::<String>(&input)?);
                                wire::encode(&())
                            }
                            abi::transaction::GET_ELEMENT => wire::encode(
                                &state
                                    .elements
                                    .get(&wire::decode::<ElementReference>(&input)?),
                            ),
                            abi::transaction::PUT_ELEMENT => {
                                let element: Element = wire::decode(&input)?;
                                let reference = match &element {
                                    Element::Node { metadata, .. }
                                    | Element::Relation { metadata, .. } => {
                                        metadata.reference.clone()
                                    }
                                };
                                state.elements.insert(reference, element);
                                wire::encode(&())
                            }
                            abi::transaction::REMOVE_ELEMENT => {
                                state
                                    .elements
                                    .remove(&wire::decode::<ElementReference>(&input)?);
                                wire::encode(&())
                            }
                            abi::transaction::DERIVE => {
                                let request: wire::DeriveRequest<'_> = wire::decode(&input)?;
                                wire::encode_buffer(&request.output)
                            }
                            _ => anyhow::bail!("unsupported state request"),
                        }
                    };
                    execute().map_err(Failure::from)
                },
                None,
            );
            unsafe { transport::write_out(out, operation) }
        })
    }

    #[tokio::test]
    async fn transaction_values_and_elements_round_trip_through_c_operations() {
        let owner = Arc::new(Producer {
            values: Mutex::new(Values::default()),
            active: AtomicBool::new(true),
        });
        let raw = abi::Transaction {
            header: abi::Header::new::<abi::Transaction>(),
            context: Arc::as_ptr(&owner).cast_mut().cast(),
            retain: Some(retain),
            release: Some(release),
            request: Some(request),
        };
        let retained = unsafe { RetainedTransaction::new(&raw) }.unwrap();
        let codec = wire::codec(&[GraphChangeCodec::schema()]).unwrap();
        let step = ComponentId::try_new("5f6b6bd3-1794-4ba5-8fc4-a65f2e12dfbd").unwrap();
        let context = HostTransactionContext::new(&step, &retained, &codec);
        assert_eq!(context.step_id(), &step);
        assert_eq!(context.get("key").await.unwrap(), None);
        let value = ElementValue::List(vec![
            ElementValue::Integer(i64::MAX),
            ElementValue::Float(f64::NAN.into()),
            ElementValue::String(Arc::from("not JSON-coerced")),
        ]);
        context.put("key", value.clone()).await.unwrap();
        assert_eq!(context.get("key").await.unwrap(), Some(value));
        context.remove("key").await.unwrap();
        assert_eq!(context.get("key").await.unwrap(), None);
        let reference = ElementReference::new("source", "element");
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: reference.clone(),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: 9,
            },
            properties: ElementPropertyMap::from(serde_json::json!({"x":1})),
        };
        context.put_element(&element).await.unwrap();
        assert_eq!(
            context.get_element(&reference).await.unwrap().as_deref(),
            Some(&element)
        );
        context.remove_element(&reference).await.unwrap();
        assert!(context.get_element(&reference).await.unwrap().is_none());
        let input = GraphChangeCodec::encode_futures_due(
            drasi_contracts::StreamId::try_new("clock/out").unwrap(),
            1,
            "2026-01-01T00:00:00Z".parse().unwrap(),
        )
        .unwrap();
        let data = context
            .derive(&input, input.changes().clone())
            .await
            .unwrap();
        assert!(data.system().control().is_none());
        assert!(input.system().control().is_some());
        let controlled = context
            .derive_with_control(
                &input,
                input.changes().clone(),
                input.system().control().cloned(),
            )
            .await
            .unwrap();
        assert_eq!(controlled.system().control(), input.system().control());
        use drasi_contracts::ChangeOrdering;
        assert_eq!(data.system().ordering(), ChangeOrdering::EventTime);
        let sequenced = context
            .derive_with_ordering(
                &input,
                input.changes().clone(),
                None,
                ChangeOrdering::ProducerSequence,
            )
            .await
            .unwrap();
        assert_eq!(
            sequenced.system().ordering(),
            ChangeOrdering::ProducerSequence
        );
        let retained_order = context
            .derive(&sequenced, sequenced.changes().clone())
            .await
            .unwrap();
        assert_eq!(
            retained_order.system().ordering(),
            ChangeOrdering::ProducerSequence
        );
        assert!(context.get("denied").await.is_err());
        owner.active.store(false, Ordering::Release);
        assert_eq!(
            context
                .get("key")
                .await
                .unwrap_err()
                .downcast::<Failure>()
                .unwrap()
                .code,
            abi::status::CLOSED
        );
        assert_eq!(Arc::strong_count(&owner), 2);
        drop(retained);
        assert_eq!(Arc::strong_count(&owner), 1);
    }
}
