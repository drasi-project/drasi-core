// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Classification of plugin failures into component errors.

use super::*;

pub(in crate::plugins) fn plugin_failure_disposition(error: &Failure) -> FailureDisposition {
    if error.code == abi::status::FAILED && error.retryable {
        FailureDisposition::Retryable
    } else {
        FailureDisposition::Terminal
    }
}

pub(super) fn operation_failure(error: Failure) -> anyhow::Error {
    ComponentOperationError::new(
        plugin_failure_disposition(&error),
        plugin_operation_cause(error),
    )
    .into()
}

/// The [`FailureKind`] of a plugin failure. The status code decides
/// cancelled and unsupported; a failed status keeps the plugin's kind when
/// it agrees with the retryable flag, and is otherwise transient when
/// retryable. Other statuses (panicked, protocol, closed) are unclassified.
pub(in crate::plugins) fn plugin_failure_kind(error: &Failure) -> Option<FailureKind> {
    match error.code {
        abi::status::UNSUPPORTED => Some(FailureKind::Unsupported),
        abi::status::CANCELLED => Some(FailureKind::Cancelled),
        abi::status::FAILED => match error.kind {
            Some(kind)
                if kind != FailureKind::Cancelled && kind.is_retryable() == error.retryable =>
            {
                Some(kind)
            }
            _ => error.retryable.then_some(FailureKind::Transient),
        },
        _ => None,
    }
}

/// A Host request's failure as the plugin receives it, typed where the
/// graph's refusal decides what happens next: a reset that waits for its
/// readers to be rebuilt is retryable, since reconciliation rebuilds them; a
/// reset a subscriber's own state holds back needs an operator
/// (`ResetRequired`), so it is never retried as it is.
pub(in crate::plugins) fn host_failure(error: anyhow::Error) -> Failure {
    let kind =
        error
            .chain()
            .find_map(|cause| match cause.downcast_ref::<OutputBindingError>()? {
                OutputBindingError::ResetAwaitsReaderRebuild { .. } => Some(FailureKind::Transient),
                OutputBindingError::ResetRequiresDownstreamRecovery { .. } => {
                    Some(FailureKind::ResetRequired)
                }
                _ => None,
            });
    Failure::from(match kind {
        Some(kind) => ClassifiedError::new(kind, error).into(),
        None => error,
    })
}

/// Lifecycle hooks restore the plugin's failure kind for the graph's retry
/// policy and callers; the plugin's cause stays in the chain.
pub(super) fn lifecycle_failure(error: Failure) -> anyhow::Error {
    let kind = plugin_failure_kind(&error);
    let error = operation_failure(error);
    match kind {
        Some(kind) => LifecycleError::new(kind, error).into(),
        None => error,
    }
}

/// The host-side cause of a failure. A reaction's delivery classification
/// is restored as the typed [`DeliveryFailure`] the graph acts on, and a
/// kind the plugin reported as a [`ClassifiedError`], so
/// `downcast_ref` and [`drasi_contracts::failure_kind`] classify plugin
/// failures as they do in-process ones.
pub(in crate::plugins) fn plugin_operation_cause(error: Failure) -> anyhow::Error {
    if error.code == abi::status::PANICKED {
        return ComponentPanic::new(error).into();
    }
    if let Some(class) = error.delivery {
        return DeliveryFailure::new(class, error).into();
    }
    match error.kind.and(plugin_failure_kind(&error)) {
        Some(kind) => ClassifiedError::new(kind, error).into(),
        None => error.into(),
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    #[test]
    fn terminal_status_cannot_be_made_retryable_by_its_flag() {
        for (code, retryable, expected) in [
            (abi::status::FAILED, true, FailureDisposition::Retryable),
            (abi::status::FAILED, false, FailureDisposition::Terminal),
            (abi::status::PANICKED, true, FailureDisposition::Terminal),
            (abi::status::PROTOCOL, true, FailureDisposition::Terminal),
            (abi::status::CANCELLED, true, FailureDisposition::Terminal),
            (abi::status::CLOSED, true, FailureDisposition::Terminal),
            (u32::MAX, true, FailureDisposition::Terminal),
        ] {
            let error = operation_failure(Failure {
                code,
                message: "retained cause".into(),
                retryable,
                data: None,
                delivery: None,
                kind: None,
                refusal: None,
            })
            .context("host operation");
            assert_eq!(
                error
                    .downcast_ref::<ComponentOperationError>()
                    .unwrap()
                    .disposition,
                expected
            );
            let source = error
                .chain()
                .find_map(|source| source.downcast_ref::<Failure>())
                .unwrap();
            assert_eq!(source.code, code);
            assert_eq!(source.message, "retained cause");
            assert_eq!(
                error.chain().any(|cause| cause.is::<ComponentPanic>()),
                code == abi::status::PANICKED,
                "only PANICKED marks the generation as damaged"
            );
        }
    }

    #[test]
    fn a_plugin_failure_kind_crosses_the_abi_as_a_typed_cause() {
        let reported = Failure::from(
            anyhow::Error::new(drasi_contracts::SourceFailure::SchemaChanged(
                "orders".into(),
            ))
            .context("start replication"),
        );
        let decoded: Failure =
            serde_json::from_slice(&serde_json::to_vec(&reported).unwrap()).unwrap();
        assert_eq!(decoded.kind, Some(FailureKind::ResetRequired));

        let cause = plugin_operation_cause(decoded.clone()).context("host operation");
        assert_eq!(
            drasi_contracts::failure_kind(&cause),
            Some(FailureKind::ResetRequired)
        );
        assert!(cause
            .chain()
            .any(|cause| cause.downcast_ref::<ClassifiedError>().is_some()));
        assert!(format!("{cause:#}").contains("schema"));
        assert_eq!(
            lifecycle_failure(decoded)
                .downcast_ref::<LifecycleError>()
                .unwrap()
                .kind(),
            FailureKind::ResetRequired
        );
    }

    #[test]
    fn a_kind_that_contradicts_the_status_is_not_restored() {
        let mut failure = Failure::failed("refused");
        failure.kind = Some(FailureKind::Transient);
        assert_eq!(plugin_failure_kind(&failure), None);
        assert!(plugin_operation_cause(failure)
            .downcast_ref::<Failure>()
            .is_some());

        let mut failure = Failure::new(abi::status::PROTOCOL, "bad frame");
        failure.kind = Some(FailureKind::Authentication);
        assert_eq!(plugin_failure_kind(&failure), None);

        let failure = Failure::of_kind(FailureKind::Authentication, "token expired");
        assert_eq!(
            plugin_failure_kind(&failure),
            Some(FailureKind::Authentication)
        );
    }
}
