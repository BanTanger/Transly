#!/usr/bin/env python3
"""Drive one text `segment` unit through a Transly engine binary.

The engine speaks one UTF-8 JSON frame per line on stdin/stdout. This probe
sends the frozen `engine.hello` handshake, then one `engine.run` request for
`stage: segment` with a text payload, and reads the reply.

    probe.py --engine <path/to/transly-engine> [--text 世界] [--lang ja]
    probe.py --engine "engine/.venv/bin/python engine/entry.py"

Exit codes:
    0  a `response` frame carrying at least one segment
    1  an `error` frame (the engine classified the unit as a failure)
    2  the protocol did not answer in time / the process died
"""

from __future__ import annotations

import argparse
import json
import os
import select
import shlex
import subprocess
import time
from typing import Any

GENERATION = 3
JOB_GENERATION = 7
TIMEOUT_SECONDS = 20.0
DIGEST = "sha256:" + "0" * 64


def uuid7(value: int) -> str:
    return f"019ba100-0000-7000-8000-{value:012x}"


def options(source_lang: str) -> dict[str, Any]:
    return {
        "allow_stale_user": False,
        "bilingual": False,
        "keyword_rules_version": "1",
        "output_format": "none",
        "pipeline_schema_version": 1,
        "polish": False,
        "provider_profile_id": None,
        "quality": "standard",
        "rerun_nonce": None,
        "selected_segment_ids": [],
        "source_lang": source_lang,
        "target_lang": "zh-Hans",
    }


def frames(text: str, lang: str) -> list[dict[str, Any]]:
    return [
        {
            "v": 1,
            "kind": "request",
            "request_id": uuid7(1),
            "engine_generation": GENERATION,
            "method": "engine.hello",
            "params": {
                "protocol_version": 1,
                "session_nonce": uuid7(2),
                "engine_generation": GENERATION,
                "data_endpoint": "stdio",
            },
        },
        {
            "v": 1,
            "kind": "request",
            "request_id": uuid7(21),
            "engine_generation": GENERATION,
            "method": "engine.run",
            "params": {
                "job_id": uuid7(31),
                "generation": JOB_GENERATION,
                "input_refs": [{"type": "asset", "asset_id": uuid7(41)}],
                "options": options(lang),
                "unit": {
                    "stage": "segment",
                    "unit_key": DIGEST,
                    "input_fingerprint": DIGEST,
                    "execution_fingerprint": DIGEST,
                    "payload": {"source_text": text, "source_lang": lang},
                },
            },
        },
    ]


class FrameReader:
    """One buffered line reader with a deadline; never blocks past it."""

    def __init__(self, stream: Any) -> None:
        self._fd = stream.fileno()
        self._buffer = b""

    def read(self, deadline: float) -> dict[str, Any] | None:
        while True:
            newline = self._buffer.find(b"\n")
            if newline >= 0:
                line, self._buffer = self._buffer[:newline], self._buffer[newline + 1 :]
                if line.strip():
                    return json.loads(line)
                continue
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return None
            ready, _, _ = select.select([self._fd], [], [], remaining)
            if not ready:
                return None
            chunk = os.read(self._fd, 65536)
            if not chunk:
                return None
            self._buffer += chunk


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", required=True, help="engine binary or a quoted dev command")
    parser.add_argument("--text", default="世界", help="source text for the segment unit")
    parser.add_argument("--lang", default="ja", help="source language code")
    parser.add_argument("--json", action="store_true", help="print the raw frames")
    args = parser.parse_args(argv)

    hello, run = frames(args.text, args.lang)
    process = subprocess.Popen(
        shlex.split(args.engine),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        assert process.stdin is not None and process.stdout is not None
        reader = FrameReader(process.stdout)
        process.stdin.write((json.dumps(hello, ensure_ascii=False) + "\n").encode("utf-8"))
        process.stdin.flush()
        ready = reader.read(time.monotonic() + TIMEOUT_SECONDS)
        if ready is None or ready.get("kind") != "response":
            print(json.dumps({"stdout": ready, "verdict": "handshake failed"}, ensure_ascii=False))
            return 1

        process.stdin.write((json.dumps(run, ensure_ascii=False) + "\n").encode("utf-8"))
        process.stdin.flush()
        reply = reader.read(time.monotonic() + TIMEOUT_SECONDS)
        if args.json:
            print(json.dumps(reply, ensure_ascii=False, indent=2))
        if reply is None:
            print(json.dumps({"verdict": "no reply"}, ensure_ascii=False))
            return 2
        if reply.get("kind") == "error":
            print(
                json.dumps(
                    {"verdict": "engine error", "error": reply.get("error")},
                    ensure_ascii=False,
                )
            )
            return 1
        envelope = reply.get("result") or {}
        payload = (
            envelope.get("result")
            if isinstance(envelope, dict) and envelope.get("type") == "unit_result"
            else envelope
        )
        segments = payload.get("segments") if isinstance(payload, dict) else None
        if not isinstance(segments, list) or not segments:
            print(json.dumps({"verdict": "response without segments", "reply": reply}, ensure_ascii=False))
            return 1
        if not args.json:
            print(
                json.dumps(
                    {
                        "verdict": "ok",
                        "segments": len(segments),
                        "first": segments[0].get("origin_locator"),
                    },
                    ensure_ascii=False,
                )
            )
        return 0
    finally:
        if process.stdin is not None:
            try:
                process.stdin.close()
            except OSError:
                pass
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


if __name__ == "__main__":
    raise SystemExit(main())
