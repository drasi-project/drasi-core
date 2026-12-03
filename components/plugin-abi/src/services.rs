// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host services bound to one construction. A factory declares the services it
//! is constructed with once, in its manifest capabilities; the Host binds any
//! subset of them together and passes them through the single
//! [`FactoryVtable::create`] entry. All tables obey base ABI ownership.

use super::*;

/// Every Host service bound to one construction.
///
/// A null pointer (or a zero `delivery_reaction`) means that service is not
/// bound for this construction. The Host binds only services the factory's
/// manifest declares; the producer refuses an undeclared binding and a
/// missing required one (indexed processing, delivery-reaction delivery). Each pointer is borrowed
/// for the duration of the create call; the producer retains what it keeps.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServiceBindings {
    /// The table's version header.
    pub header: Header,
    /// Source admission, when the factory declares it.
    pub admission: *const SourceAdmission,
    /// The source's subscriber progress, when the factory declares it.
    pub source_progress: *const recovery::SourceProgress,
    /// Read-only snapshots of graph outputs, when the factory declares them.
    pub output_snapshots: *const output_snapshots::OutputSnapshots,
    /// Processing sessions: a [`Processing`](processing::Processing) table,
    /// or the prefix of a
    /// [`ScheduledProcessing`](processing::ScheduledProcessing) when the
    /// factory declares scheduled processing.
    pub processing: *const processing::Processing,
    /// The source's retained bootstrap coordinator, created through
    /// `PluginBootstrapCoordination::create` from the same progress owners.
    pub coordinator: *const bootstrap_coordination::BootstrapCoordinatorHandle,
    /// On-demand credentials from the component's bound identity resource,
    /// present when the factory declares the service and an identity is bound.
    pub credentials: *const identity::HostCredentials,
    /// Durable component state, present when the factory declares the service
    /// and the Host has storage for it.
    pub state: *const component_state::ComponentState,
    /// Nonzero when the Host-owned delivery-reaction service is bound.
    pub delivery_reaction: u32,
}

impl ServiceBindings {
    /// No bound services.
    pub const fn none() -> Self {
        Self {
            header: Header::new::<Self>(),
            admission: ptr::null(),
            source_progress: ptr::null(),
            output_snapshots: ptr::null(),
            processing: ptr::null(),
            coordinator: ptr::null(),
            credentials: ptr::null(),
            state: ptr::null(),
            delivery_reaction: 0,
        }
    }
}

/// Host-owned source admission: how a source hands its inputs to the graph.
///
/// An ADMIT request carries `wait`
/// (back-pressure instead of `Busy`/`CapacityExhausted`) and may carry
/// component state mutations committed with the admitted input.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SourceAdmission {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Begins an [`admission`] request with its MessagePack input; on success the
    /// out handle owns the operation.
    pub request: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OperationHandle) -> Status,
    >,
    /// Reports the first fatal listener or worker failure, as 1..=4096 UTF-8
    /// bytes.
    ///
    /// Synchronous, bounded and independent of request capacity; it never
    /// performs storage I/O.
    pub report_failure: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Status>,
    /// Returns the immutable GraphProducerIdentity as bounded MessagePack,
    /// without storage I/O.
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
}

/// Request codes of [`SourceAdmission::request`].
pub mod admission {
    /// Registers a producer session.
    pub const REGISTER: u32 = 1;
    /// Retires a producer session.
    pub const RETIRE: u32 = 2;
    /// Returns a producer session's admission status.
    pub const STATUS: u32 = 3;
    /// Returns the receipt of an earlier admission.
    pub const RECEIPT: u32 = 4;
    /// Admits one input from a registered producer.
    pub const ADMIT: u32 = 5;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_binding_table_carries_every_service() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<ServiceBindings>(), 24 + 7 * pointer);
        assert_eq!(size_of::<SourceAdmission>(), 16 + 6 * pointer);
        assert_eq!(size_of::<PluginVtable>(), 16 + 3 * pointer);
        assert_eq!(size_of::<FactoryVtable>(), 16 + 4 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        let none = ServiceBindings::none();
        none.header.validate::<ServiceBindings>().unwrap();
        assert!(
            none.admission.is_null()
                && none.processing.is_null()
                && none.credentials.is_null()
                && none.state.is_null()
                && none.delivery_reaction == 0
        );
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
