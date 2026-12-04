"""Engine control plane: JSONL protocol, cancellation and lifecycle.

T03 owns the transport and process generation. Pipeline compute is reached only
through :class:`~transly_engine.protocol.dispatch.PipelineDispatcher`; T10
supplies the real registry.
"""

from __future__ import annotations

from .dispatch import (
    CancelToken,
    CapabilityUnavailable,
    DispatchContext,
    JobCancelled,
    PipelineDispatcher,
    UnavailableDispatcher,
    resolve_default_dispatcher,
)
from .errors import (
    Diagnostics,
    DispatchContractError,
    ProtocolFault,
    TransportCode,
)
from .frames import MAX_FRAME_BYTES, UNKNOWN_REQUEST_ID, FrameReader, FrameWriter
from .server import EngineServer, build_server, main
from .worker import JobHandle, WorkerExecutor, build_unit_result

__all__ = [
    "MAX_FRAME_BYTES",
    "UNKNOWN_REQUEST_ID",
    "CancelToken",
    "CapabilityUnavailable",
    "Diagnostics",
    "DispatchContext",
    "DispatchContractError",
    "EngineServer",
    "FrameReader",
    "FrameWriter",
    "JobCancelled",
    "JobHandle",
    "PipelineDispatcher",
    "ProtocolFault",
    "TransportCode",
    "UnavailableDispatcher",
    "WorkerExecutor",
    "build_server",
    "build_unit_result",
    "main",
    "resolve_default_dispatcher",
]
