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
            None => EngineError::NotReady {
                component: error.error.component.clone(),
            },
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

#[cfg(test)]
mod tests {
    use super::*;
    use transly_core::{DomainCode, FrameError, TransportError, WebLinkError};

    fn error_frame(
        code: TransportCode,
        retryable: bool,
        domain_code: Option<DomainCode>,
    ) -> EngineErrorFrame {
        error_frame_with_component(code, retryable, domain_code, None)
    }

    fn error_frame_with_component(
        code: TransportCode,
        retryable: bool,
        domain_code: Option<DomainCode>,
        component: Option<&str>,
    ) -> EngineErrorFrame {
        EngineErrorFrame {
            version: PROTOCOL_VERSION,
            kind: FrameError::Error,
            request_id: next_request_id(),
            engine_generation: 3,
            error: TransportError {
                code,
                retryable,
                domain_code,
                component: component.map(|name| {
                    transly_core::Label::try_from(name.to_owned()).expect("label")
                }),
            },
        }
    }

    #[test]
    fn a_classified_domain_code_survives_the_not_ready_mapping() {
        let error = error_to_engine(&error_frame(
            TransportCode::EngineNotReady,
            false,
            Some(DomainCode::WebLink(WebLinkError::QueryNotDurable)),
        ));
        match error {
            EngineError::Transport {
                code,
                retryable,
                domain_code,
            } => {
                assert_eq!(code, TransportCode::EngineNotReady);
                assert!(!retryable);
                assert_eq!(
                    domain_code,
                    Some(DomainCode::WebLink(WebLinkError::QueryNotDurable))
                );
            }
            other => panic!("expected a transport error, got {other:?}"),
        }
    }

    #[test]
    fn a_bare_not_ready_stays_the_plain_variant() {
        let error = error_to_engine(&error_frame(TransportCode::EngineNotReady, true, None));
        assert!(matches!(
            error,
            EngineError::NotReady { component: None }
        ));
    }

    #[test]
    fn a_component_survives_the_not_ready_mapping() {
        let error = error_to_engine(&error_frame_with_component(
            TransportCode::EngineNotReady,
            false,
            None,
            Some("onnxruntime"),
        ));
        match error {
            EngineError::NotReady { component } => {
                assert_eq!(component.as_ref().map(|value| value.as_str()), Some("onnxruntime"));
            }
            other => panic!("expected the not-ready variant, got {other:?}"),
        }
    }

    #[test]
    fn a_web_error_frame_deserializes_its_domain_code() {
        let frame: EngineErrorFrame = serde_json::from_value(serde_json::json!({
            "v": 1,
            "kind": "error",
            "request_id": "019ba100-0000-7000-8000-000000000001",
            "engine_generation": 3,
            "error": {
                "code": "ENGINE_NOT_READY",
                "retryable": false,
                "domain_code": "WEB_QUERY_NOT_DURABLE",
                "component": null
            }
        }))
        .expect("the web domain code is part of the frozen contract");
        assert_eq!(
            frame.error.domain_code,
            Some(DomainCode::WebLink(WebLinkError::QueryNotDurable))
        );
    }


    #[test]
    fn a_runtime_error_frame_deserializes_its_domain_code() {
        use transly_core::RuntimeError;
        let frame: EngineErrorFrame = serde_json::from_value(serde_json::json!({
            "v": 1,
            "kind": "error",
            "request_id": "019ba100-0000-7000-8000-000000000002",
            "engine_generation": 3,
            "error": {
                "code": "ENGINE_NOT_READY",
                "retryable": false,
                "domain_code": "RT_MISSING_FFPROBE",
                "component": null
            }
        }))
        .expect("runtime domain codes are part of the frozen contract");
        assert_eq!(
            frame.error.domain_code,
            Some(DomainCode::Runtime(RuntimeError::MissingFfprobe))
        );
        let mapped = error_to_engine(&frame);
        match mapped {
            EngineError::Transport { code, retryable, domain_code } => {
                assert_eq!(code, TransportCode::EngineNotReady);
                assert!(!retryable);
                assert_eq!(domain_code, Some(DomainCode::Runtime(RuntimeError::MissingFfprobe)));
            }
            other => panic!("expected transport error, got {other:?}"),
        }
    }

    #[test]
    fn an_image_error_frame_deserializes_its_domain_code() {
        use transly_core::{ImageError, TransportCode};
        // The engine's IMG_* rejection (#120) must survive the frame parse, or a
        // refused page falls back to an unclassified transport fault.
        let frame: EngineErrorFrame = serde_json::from_value(serde_json::json!({
            "v": 1,
            "kind": "error",
            "request_id": "019ba100-0000-7000-8000-000000000003",
            "engine_generation": 3,
            "error": {
                "code": "ENGINE_NOT_READY",
                "retryable": false,
                "domain_code": "IMG_UNSUPPORTED_FORMAT",
                "component": null
            }
        }))
        .expect("image domain codes are part of the frozen contract");
        assert_eq!(
            frame.error.domain_code,
            Some(DomainCode::Image(ImageError::UnsupportedFormat))
        );
        match error_to_engine(&frame) {
            EngineError::Transport { code, retryable, domain_code } => {
                assert_eq!(code, TransportCode::EngineNotReady);
                assert!(!retryable);
                assert_eq!(
                    domain_code,
                    Some(DomainCode::Image(ImageError::UnsupportedFormat))
                );
            }
            other => panic!("expected transport error, got {other:?}"),
        }
    }
}
