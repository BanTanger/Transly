//! Request construction and response interpretation for the frozen envelopes.

use crate::engine::{EngineError, IncomingFrame, PROTOCOL_VERSION};
use transly_core::{
    AcceptedResult, EngineCancelParams, EngineCancelRequest, EngineErrorFrame, EngineHelloParams,
    EngineHelloRequest, EnginePingParams, EnginePingRequest, EngineReleaseGpuParams,
    EngineReleaseGpuRequest, EngineResponse, EngineResult, EngineRunParams, EngineRunRequest,
    EngineShutdownParams, EngineShutdownRequest, EngineState, EngineStateResult, FrameRequest,
    Id, MethodCancel, MethodHello, MethodPing, MethodReleaseGpu, MethodRun, MethodShutdown,
    TransportCode, UnitResult, Validate,
};
use uuid::Uuid;

pub fn next_request_id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("UUIDv7 is a canonical id")
}

pub fn hello(generation: u32, session_nonce: &Id, data_endpoint: &str) -> EngineHelloRequest {
    EngineHelloRequest {
        version: PROTOCOL_VERSION,
        kind: FrameRequest::Request,
        request_id: next_request_id(),
        engine_generation: generation,
        method: MethodHello::EngineHello,
        params: EngineHelloParams {
            protocol_version: PROTOCOL_VERSION,
            session_nonce: session_nonce.clone(),
            engine_generation: generation,
            data_endpoint: data_endpoint.to_owned(),
        },
    }
}

pub fn ping(generation: u32) -> EnginePingRequest {
    EnginePingRequest {
        version: PROTOCOL_VERSION,
        kind: FrameRequest::Request,
        request_id: next_request_id(),
        engine_generation: generation,
        method: MethodPing::EnginePing,
        params: EnginePingParams {},
    }
}

pub fn run(generation: u32, params: EngineRunParams) -> EngineRunRequest {
    EngineRunRequest {
        version: PROTOCOL_VERSION,
        kind: FrameRequest::Request,
        request_id: next_request_id(),
        engine_generation: generation,
        method: MethodRun::EngineRun,
        params,
    }
}

pub fn cancel(generation: u32, job_generation: u32, job_id: Id) -> EngineCancelRequest {
    EngineCancelRequest {
        version: PROTOCOL_VERSION,
        kind: FrameRequest::Request,
        request_id: next_request_id(),
        engine_generation: generation,
        method: MethodCancel::EngineCancel,
        params: EngineCancelParams {
            job_id,
            generation: job_generation,
        },
    }
}

pub fn release_gpu(generation: u32, lease_id: Id) -> EngineReleaseGpuRequest {
    EngineReleaseGpuRequest {
        version: PROTOCOL_VERSION,
        kind: FrameRequest::Request,
        request_id: next_request_id(),
        engine_generation: generation,
        method: MethodReleaseGpu::EngineReleaseGpu,
        params: EngineReleaseGpuParams {
            lease_id,
            engine_generation: generation,
        },
    }
}

pub fn shutdown(generation: u32, deadline_ms: u32) -> EngineShutdownRequest {
    EngineShutdownRequest {
        version: PROTOCOL_VERSION,
        kind: FrameRequest::Request,
        request_id: next_request_id(),
        engine_generation: generation,
        method: MethodShutdown::EngineShutdown,
        params: EngineShutdownParams { deadline_ms },
    }
}

pub fn response_state(frame: IncomingFrame) -> Result<EngineState, EngineError> {
    match frame {
        IncomingFrame::Response(EngineResponse {
            result: EngineResult::State(EngineStateResult { state }),
            ..
        }) => Ok(state),
        IncomingFrame::Response(response) => match response.result {
            EngineResult::Accepted(AcceptedResult { accepted }) => {
                if accepted {
                    Err(EngineError::InvalidFrame("state response expected"))
                } else {
                    Err(EngineError::InvalidFrame("accepted=false"))
                }
            }
            _ => Err(EngineError::InvalidFrame("state response expected")),
        },
        IncomingFrame::Error(error) => Err(error_to_engine(&error)),
        IncomingFrame::Event(_) => Err(EngineError::InvalidFrame("event where response expected")),
    }
}

pub fn response_accepted(frame: IncomingFrame) -> Result<(), EngineError> {
    match frame {
        IncomingFrame::Response(response) => match response.result {
            EngineResult::Accepted(AcceptedResult { accepted: true }) => Ok(()),
            EngineResult::Accepted(_) => Err(EngineError::InvalidFrame("accepted=false")),
            _ => Err(EngineError::InvalidFrame("accepted response expected")),
        },
        IncomingFrame::Error(error) => Err(error_to_engine(&error)),
        IncomingFrame::Event(_) => Err(EngineError::InvalidFrame("event where response expected")),
    }
}

pub fn response_unit(frame: IncomingFrame) -> Result<UnitResult, EngineError> {
    match frame {
        IncomingFrame::Response(response) => match response.result {
            EngineResult::Unit(unit) => {
                unit.validate().map_err(EngineError::InvalidFrame)?;
                Ok(unit)
            }
            _ => Err(EngineError::InvalidFrame("unit result expected")),
        },
        IncomingFrame::Error(error) => Err(error_to_engine(&error)),
        IncomingFrame::Event(_) => Err(EngineError::InvalidFrame("event where response expected")),
    }
}

pub fn error_to_engine(error: &EngineErrorFrame) -> EngineError {
    match error.error.code {
        TransportCode::ProtocolMismatch => EngineError::ProtocolMismatch,
        TransportCode::EngineNotReady => match error.error.domain_code {
            // A classified video-link rejection carries its closed VL_* code;
            // a bare ENGINE_NOT_READY stays the plain not-ready variant.
            Some(domain_code) => EngineError::Transport {
                code: TransportCode::EngineNotReady,
                retryable: error.error.retryable,
                domain_code: Some(domain_code),
            },
            None => EngineError::NotReady,
        },
        TransportCode::CaptureCancelled => EngineError::Cancelled,
        TransportCode::IpcFrameTooLarge => EngineError::FrameTooLarge,
        code => EngineError::Transport {
            code,
            retryable: error.error.retryable,
            domain_code: error.error.domain_code,
        },
    }
}
