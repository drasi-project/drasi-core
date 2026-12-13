// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `drasi.admission.v1.AdmissionService`: the gRPC producer-session protocol.
//!
//! Clients register a producer and submit events with consecutive sequences;
//! retrying the same session and sequence is idempotent. Each response is a
//! receipt or a typed error, never a cumulative count.

use crate::{
    component::{peer, status, Services},
    durable::invalid,
    proto::admission as proto,
    wire,
};
use drasi_plugin_sdk::contracts::{AdmissionReceipt, ComponentId, ProducerSession, ProducerStatus};
use drasi_plugin_sdk::{AdmissionError, AdmissionErrorKind};
use futures::Stream;
use std::pin::Pin;
use tonic::{Request, Response, Status};

pub(crate) struct AdmissionService(pub Services);

impl From<ProducerSession> for proto::ProducerSession {
    fn from(value: ProducerSession) -> Self {
        Self {
            incarnation: value.incarnation.to_string(),
            producer: value.producer.to_string(),
            epoch: value.epoch,
        }
    }
}
impl From<AdmissionReceipt> for proto::Receipt {
    fn from(value: AdmissionReceipt) -> Self {
        Self {
            session: Some(value.session.into()),
            sequence: value.sequence,
            position: value.position,
        }
    }
}
impl From<ProducerStatus> for proto::ProducerStatus {
    fn from(value: ProducerStatus) -> Self {
        Self {
            session: Some(value.session.into()),
            next_sequence: value.next_sequence,
            earliest_receipt: value.earliest_receipt,
        }
    }
}
impl From<AdmissionError> for proto::AdmissionError {
    fn from(value: AdmissionError) -> Self {
        use AdmissionErrorKind::*;
        let kind = match value.kind {
            NotEnabled => proto::ErrorKind::NotEnabled,
            Busy => proto::ErrorKind::Busy,
            Closed => proto::ErrorKind::Closed,
            CapacityExhausted => proto::ErrorKind::CapacityExhausted,
            SessionExpired => proto::ErrorKind::SessionExpired,
            Sequence => proto::ErrorKind::Sequence,
            ReceiptExpired => proto::ErrorKind::ReceiptExpired,
            PayloadConflict => proto::ErrorKind::PayloadConflict,
            PendingObligations => proto::ErrorKind::PendingObligations,
            IdentifierTooLong => proto::ErrorKind::IdentifierTooLong,
            AcceptanceUnknown => proto::ErrorKind::AcceptanceUnknown,
            MetadataUnknown => proto::ErrorKind::MetadataUnknown,
            Invalid => proto::ErrorKind::Invalid,
        };
        Self {
            kind: kind as i32,
            message: value.message,
        }
    }
}

fn failed(error: AdmissionError) -> proto::AdmissionError {
    log::debug!("durable gRPC request failed: {error}");
    error.into()
}

fn session(value: Option<proto::ProducerSession>) -> Result<ProducerSession, AdmissionError> {
    let value = value.ok_or_else(|| invalid("producer session is required"))?;
    Ok(ProducerSession {
        incarnation: value.incarnation.parse().map_err(invalid)?,
        producer: ComponentId::try_new(value.producer).map_err(invalid)?,
        epoch: value.epoch,
    })
}

async fn admit(
    services: &Services,
    request: proto::AdmitRequest,
) -> Result<AdmissionReceipt, AdmissionError> {
    let ingress = &services.ingress;
    ingress.check_source(&request.source_id)?;
    let session = session(request.session)?;
    let change = wire::grpc_change(
        request.event.ok_or_else(|| invalid("event is required"))?,
        &ingress.source_id,
    )
    .map_err(invalid)?;
    let outcome = ingress
        .admit_durable(&session, request.sequence, vec![change])
        .await?;
    if let Some(error) = outcome.error {
        return Err(error);
    }
    outcome
        .receipts
        .into_iter()
        .next()
        .ok_or_else(|| invalid("admission returned no receipt"))
}

/// The answer to one admitted event. A full journal refuses the event with
/// the status `RESOURCE_EXHAUSTED`, whose details carry the typed
/// `AdmissionError`; every other failure is a typed error result.
fn admit_response(
    result: Result<AdmissionReceipt, AdmissionError>,
) -> Result<proto::AdmitResponse, Status> {
    Ok(proto::AdmitResponse {
        result: Some(match result {
            Ok(value) => proto::admit_response::Result::Receipt(value.into()),
            Err(error) if error.kind == AdmissionErrorKind::CapacityExhausted => {
                return Err(journal_full(failed(error)));
            }
            Err(error) => proto::admit_response::Result::Error(failed(error)),
        }),
    })
}

fn journal_full(error: proto::AdmissionError) -> Status {
    Status::with_details(
        tonic::Code::ResourceExhausted,
        error.message.clone(),
        prost::Message::encode_to_vec(&error).into(),
    )
}

impl AdmissionService {
    fn permit(&self) -> Result<tokio::sync::OwnedSemaphorePermit, Status> {
        self.0
            .ingress
            .request_permit()
            .map_err(|error| status(&error))
    }
}

#[tonic::async_trait]
impl proto::admission_service_server::AdmissionService for AdmissionService {
    async fn register_producer(
        &self,
        request: Request<proto::RegisterRequest>,
    ) -> Result<Response<proto::RegisterResponse>, Status> {
        let _permit = self.permit()?;
        let ingress = &self.0.ingress;
        let request = request.into_inner();
        let result = async {
            ingress.check_source(&request.source_id)?;
            let producer = ComponentId::try_new(request.producer).map_err(invalid)?;
            if producer == ingress.source_id {
                return Err(invalid(
                    "the source's own component UUID is reserved for its server-sequenced producer",
                ));
            }
            ingress
                .admission_call(
                    AdmissionErrorKind::MetadataUnknown,
                    ingress.admission_service()?.register_producer(&producer),
                )
                .await
        }
        .await;
        Ok(Response::new(proto::RegisterResponse {
            result: Some(match result {
                Ok(value) => proto::register_response::Result::Session(value.into()),
                Err(error) => proto::register_response::Result::Error(failed(error)),
            }),
        }))
    }

    async fn producer_status(
        &self,
        request: Request<proto::SessionRequest>,
    ) -> Result<Response<proto::StatusResponse>, Status> {
        let _permit = self.permit()?;
        let ingress = &self.0.ingress;
        let request = request.into_inner();
        let result = async {
            ingress.check_source(&request.source_id)?;
            let session = session(request.session)?;
            ingress
                .admission_call(
                    AdmissionErrorKind::Closed,
                    ingress.admission_service()?.producer_status(&session),
                )
                .await
        }
        .await;
        Ok(Response::new(proto::StatusResponse {
            result: Some(match result {
                Ok(value) => proto::status_response::Result::Status(value.into()),
                Err(error) => proto::status_response::Result::Error(failed(error)),
            }),
        }))
    }

    async fn retire_producer(
        &self,
        request: Request<proto::SessionRequest>,
    ) -> Result<Response<proto::RetireResponse>, Status> {
        let _permit = self.permit()?;
        let ingress = &self.0.ingress;
        let request = request.into_inner();
        let result = async {
            ingress.check_source(&request.source_id)?;
            let session = session(request.session)?;
            ingress
                .admission_call(
                    AdmissionErrorKind::MetadataUnknown,
                    ingress.admission_service()?.retire_producer(&session),
                )
                .await
        }
        .await;
        Ok(Response::new(proto::RetireResponse {
            result: Some(match result {
                Ok(()) => proto::retire_response::Result::Retired(true),
                Err(error) => proto::retire_response::Result::Error(failed(error)),
            }),
        }))
    }

    async fn admission_receipt(
        &self,
        request: Request<proto::ReceiptRequest>,
    ) -> Result<Response<proto::ReceiptResponse>, Status> {
        let _permit = self.permit()?;
        let ingress = &self.0.ingress;
        let request = request.into_inner();
        let result = async {
            ingress.check_source(&request.source_id)?;
            let session = session(request.session)?;
            ingress
                .admission_call(
                    AdmissionErrorKind::Closed,
                    ingress
                        .admission_service()?
                        .admission_receipt(&session, request.sequence),
                )
                .await
        }
        .await;
        Ok(Response::new(proto::ReceiptResponse {
            result: Some(match result {
                Ok(Some(value)) => proto::receipt_response::Result::Receipt(value.into()),
                Ok(None) => proto::receipt_response::Result::NotAccepted(true),
                Err(error) => proto::receipt_response::Result::Error(failed(error)),
            }),
        }))
    }

    async fn admit(
        &self,
        request: Request<proto::AdmitRequest>,
    ) -> Result<Response<proto::AdmitResponse>, Status> {
        let _permit = self.permit()?;
        let scope = crate::component::request_scope(&self.0.ingress, &request);
        admit_response(scope.scope(admit(&self.0, request.into_inner())).await).map(Response::new)
    }

    type StreamEventsStream =
        Pin<Box<dyn Stream<Item = Result<proto::AdmitResponse, Status>> + Send>>;
    async fn stream_events(
        &self,
        request: Request<tonic::Streaming<proto::AdmitRequest>>,
    ) -> Result<Response<Self::StreamEventsStream>, Status> {
        let permit = self.0.stream_permit()?;
        let services = self.0.clone();
        let peer = peer(&request);
        let scope = crate::component::request_scope(&services.ingress, &request);
        let mut input = request.into_inner();
        let output = async_stream::try_stream! {
            let _permit = permit;
            loop {
                let Some(request) = services.next_message(&mut input).await? else { break; };
                services.ingress.rate_limit(peer).map_err(|error| status(&error))?;
                let result = scope.scope(admit(&services, request)).await;
                let failed = result.is_err();
                yield admit_response(result)?;
                if failed { break; }
            }
        };
        Ok(Response::new(Box::pin(output)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_journal_is_refused_with_resource_exhausted_and_other_errors_are_typed_results() {
        let error = |kind| AdmissionError {
            kind,
            message: "the journal had no capacity".into(),
        };
        let refused = admit_response(Err(error(AdmissionErrorKind::CapacityExhausted)))
            .expect_err("a full journal refuses the event");
        assert_eq!(refused.code(), tonic::Code::ResourceExhausted);
        assert_eq!(refused.message(), "the journal had no capacity");
        let typed = <proto::AdmissionError as prost::Message>::decode(refused.details()).unwrap();
        assert_eq!(typed.kind, proto::ErrorKind::CapacityExhausted as i32);
        for (kind, expected) in [
            (AdmissionErrorKind::Busy, proto::ErrorKind::Busy),
            (AdmissionErrorKind::Sequence, proto::ErrorKind::Sequence),
            (
                AdmissionErrorKind::AcceptanceUnknown,
                proto::ErrorKind::AcceptanceUnknown,
            ),
        ] {
            let response = admit_response(Err(error(kind))).unwrap();
            assert!(
                matches!(response.result, Some(proto::admit_response::Result::Error(ref typed)) if typed.kind == expected as i32),
                "{response:?}"
            );
        }
    }
}
