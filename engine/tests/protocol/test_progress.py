"""Byte/page progress crosses the engine protocol as throttled ``job.progress`` events."""

from __future__ import annotations

import time
from typing import Any

from support import Harness, hello_frame, id7, run_frame, shutdown_frame, translate_unit


class ProgressDispatcher:
    """Reports progress around the unit result, like a real downloading stage."""

    def __init__(self) -> None:
        self.contexts: list[Any] = []

    def dispatch(self, context: Any) -> dict[str, Any]:
        self.contexts.append(context)
        context.report_progress(1, 4)
        time.sleep(0.12)
        context.report_progress(2, 4)
        time.sleep(0.12)
        context.report_progress(4, 4)
        return {"segments": [{"segment_id": id7(11), "text": "translated"}]}

    def close(self) -> None:
        return None


def test_dispatch_progress_becomes_job_progress_event_frames() -> None:
    dispatcher = ProgressDispatcher()
    harness = Harness(dispatcher).start()
    try:
        harness.send(hello_frame(generation=3))
        assert harness.read()["result"] == {"state": "ready"}
        harness.send(run_frame(generation=3, job_generation=7, job_id=id7(31)))

        events = []
        while True:
            frame = harness.read(2.0)
            if frame["kind"] == "event":
                events.append(frame)
                continue
            assert frame["kind"] == "response"
            break

        assert [(event["payload"]["completed"], event["payload"]["total"]) for event in events] == [
            (1, 4),
            (2, 4),
            (4, 4),
        ]
        assert all(event["type"] == "job.progress" for event in events)
        assert all(event["job_id"] == id7(31) and event["generation"] == 7 for event in events)
        assert [event["source_seq"] for event in events] == sorted(
            event["source_seq"] for event in events
        )
        assert len({event["source_seq"] for event in events}) == len(events)

        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_unknown_total_is_a_null_event_field_not_a_fabricated_percent() -> None:
    class UnknownTotal(ProgressDispatcher):
        def dispatch(self, context: Any) -> dict[str, Any]:
            context.report_progress(4096, None)
            return {"segments": [{"segment_id": id7(11), "text": "translated"}]}

    harness = Harness(UnknownTotal()).start()
    try:
        harness.send(hello_frame(generation=3))
        assert harness.read()["result"] == {"state": "ready"}
        harness.send(run_frame(generation=3, job_generation=7, job_id=id7(31)))
        event = harness.read(2.0)
        assert event["kind"] == "event"
        assert event["payload"] == {"stage": "translate", "completed": 4096, "total": None}
        assert harness.read(2.0)["kind"] == "response"
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()
