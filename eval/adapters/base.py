"""Shared adapter machinery: exit codes, errors, fingerprints and the
translation provider (local Rust host or the labelled DeepSeek cloud stand-in).

The local translation path invokes the Rust ``eval-host`` scenario; it raises
``EExecutionError`` when no local model is installed. The DeepSeek path is a
``test_override`` that reads its key from the environment (never hardcoded) and
is always recorded as ``provider=deepseek, local=false, test_override``.
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Protocol

__all__ = [
    "EXIT_BASELINE_MISMATCH",
    "EXIT_CANCELLED",
    "EXIT_EXECUTION",
    "EXIT_GATE_FAILED",
    "EXIT_INPUT",
    "EXIT_OK",
    "EXIT_REVIEW_REQUIRED",
    "Adapter",
    "EBaselineMismatch",
    "ECancelled",
    "EExecutionError",
    "EGateFailed",
    "EInputError",
    "EReviewRequired",
    "EvalError",
    "block_network",
    "canonical_json",
    "corpus_sample_dir",
    "execution_fingerprint",
    "input_fingerprint",
    "translate_segments",
    "unblock_network",
]

EXIT_OK = 0
EXIT_GATE_FAILED = 1
EXIT_INPUT = 2
EXIT_EXECUTION = 3
EXIT_REVIEW_REQUIRED = 4
EXIT_BASELINE_MISMATCH = 5
EXIT_CANCELLED = 130


class EvalError(Exception):
    """Base for classified eval failures, each with a prescribed exit code."""

    exit_code = EXIT_EXECUTION

    def __init__(self, message: str, *, reason: str | None = None) -> None:
        super().__init__(message)
        self.reason = reason or message


class EInputError(EvalError):
    exit_code = EXIT_INPUT


class EExecutionError(EvalError):
    exit_code = EXIT_EXECUTION


class EReviewRequired(EvalError):
    exit_code = EXIT_REVIEW_REQUIRED


class EBaselineMismatch(EvalError):
    exit_code = EXIT_BASELINE_MISMATCH


class ECancelled(EvalError):
    exit_code = EXIT_CANCELLED


class EGateFailed(EvalError):
    exit_code = EXIT_GATE_FAILED


EVAL_CORPUS_ROOT = Path(__file__).resolve().parents[1] / "corpus"

_saved_socket: tuple | None = None


def block_network() -> None:
    """Block every outbound connection so an offline run cannot reach the network.

    ``socket.socket`` stays the real class; only the *connection* entry points
    (``socket.socket.connect``/``connect_ex``, ``socket.create_connection`` and
    ``socket.getaddrinfo``) are replaced with raising stubs. Keeping the class
    matters: Trafilatura 2.4.0 evaluates ``socket.socket | int`` in a
    module-level annotation at import, which fails with ``TypeError`` when
    ``socket.socket`` is a plain function. ``urllib``/``http.client`` resolve
    sockets through these entry points, so a declared-offline run still cannot
    secretly POST to a cloud provider.
    """

    import socket

    global _saved_socket
    if _saved_socket is not None:
        return

    def _forbidden(*args: Any, **kwargs: Any) -> None:
        raise EExecutionError(
            "network access blocked: run declared offline (runtime.network=none)"
        )

    _saved_socket = (
        socket.socket.connect,
        socket.socket.connect_ex,
        socket.create_connection,
        socket.getaddrinfo,
    )
    socket.socket.connect = _forbidden  # type: ignore[method-assign]
    socket.socket.connect_ex = _forbidden  # type: ignore[method-assign]
    socket.create_connection = _forbidden  # type: ignore[assignment]
    socket.getaddrinfo = _forbidden  # type: ignore[assignment]


def unblock_network() -> None:
    """Restore the real socket entry points after :func:`block_network`."""

    import socket

    global _saved_socket
    if _saved_socket is None:
        return
    connect, connect_ex, create_connection, getaddrinfo = _saved_socket
    socket.socket.connect = connect  # type: ignore[method-assign]
    socket.socket.connect_ex = connect_ex  # type: ignore[method-assign]
    socket.create_connection = create_connection  # type: ignore[assignment]
    socket.getaddrinfo = getaddrinfo  # type: ignore[assignment]
    _saved_socket = None


def corpus_sample_dir(manifest: dict[str, Any]) -> Path:
    """The frozen corpus directory that owns this sample's input files."""

    return EVAL_CORPUS_ROOT / manifest["feature"] / manifest["id"]


def canonical_json(obj: Any) -> bytes:
    return json.dumps(
        obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False
    ).encode("utf-8")


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def input_fingerprint(
    *,
    source_text: str,
    source_revision: str,
    source_lang: str,
    target_lang: str,
    context_texts: list[str],
    context_source_revisions: list[str],
    glossary_fingerprint: str,
    prompt_template_version: str,
) -> str:
    payload = {
        "source_text": source_text,
        "source_revision": source_revision,
        "source_lang": source_lang,
        "target_lang": target_lang,
        "context_texts_in_order": context_texts,
        "context_source_revisions": context_source_revisions,
        "glossary_fingerprint": glossary_fingerprint,
        "prompt_template_version": prompt_template_version,
    }
    return _sha256(canonical_json(payload))


def execution_fingerprint(
    *,
    provider_profile_id: str,
    provider_profile_revision: str,
    model_manifest_hash: str,
    model_file_hashes: list[str],
    runtime_version: str,
    template_hash: str,
    effective_parameters: dict[str, Any],
    quality: str,
) -> str:
    payload = {
        "provider_profile_id": provider_profile_id,
        "provider_profile_revision": provider_profile_revision,
        "model_manifest_hash_or_cloud_model": model_manifest_hash,
        "model_file_hashes_sorted": sorted(model_file_hashes),
        "runtime_version": runtime_version,
        "template_hash": template_hash,
        "effective_parameters": effective_parameters,
        "quality": quality,
    }
    return _sha256(canonical_json(payload))


class Adapter(Protocol):
    feature: str

    def prepare(self, manifest: dict, work_dir: Path) -> dict: ...

    def execute(
        self,
        prepared: dict,
        candidate: dict,
        quality: str,
        variant: str,
        work_dir: Path,
    ) -> dict: ...

    def project(self, execution: dict, work_dir: Path) -> dict: ...


# --------------------------------------------------------------------------
# Translation provider
# --------------------------------------------------------------------------

_DEFAULT_BASE_URL = "https://tokenhub.zhuanspirit.com/anthropic"
_DEFAULT_MODEL = "deepseek-v4-flash"


def _deepseek_call(
    prompt: str,
    *,
    source_lang: str,
    target_lang: str,
    sampling: dict[str, Any],
) -> str:
    key = os.environ.get("TOKENHUB_API_KEY", "")
    if not key:
        raise EExecutionError(
            "DeepSeek test-override requires TOKENHUB_API_KEY in the environment"
        )
    base_url = os.environ.get("TRANSLY_EVAL_LLM_BASE_URL", _DEFAULT_BASE_URL).rstrip("/")
    model = os.environ.get("TRANSLY_EVAL_LLM_MODEL", _DEFAULT_MODEL)
    url = f"{base_url}/v1/messages"
    body = {
        "model": model,
        "max_tokens": int(sampling.get("max_tokens", 512)),
        "temperature": float(sampling.get("temperature", 0.0)),
        "messages": [{"role": "user", "content": prompt}],
    }
    request = urllib.request.Request(
        url,
        data=json.dumps(body).encode("utf-8"),
        method="POST",
        headers={
            "Content-Type": "application/json",
            "anthropic-version": "2023-06-01",
            "Authorization": f"Bearer {key}",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            data = json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        raise EExecutionError(
            f"DeepSeek provider returned HTTP {error.code}"
        ) from error
    except (urllib.error.URLError, TimeoutError) as error:
        raise EExecutionError(f"DeepSeek provider unreachable: {error}") from error
    parts = [
        block.get("text", "")
        for block in data.get("content", [])
        if isinstance(block, dict) and block.get("type") == "text"
    ]
    return "".join(parts).strip()


def _prompt_for(
    source_text: str,
    context_texts: list[str],
    source_lang: str,
    target_lang: str,
    glossary_terms: list[dict[str, Any]],
) -> str:
    glossary = ""
    if glossary_terms:
        lines = [
            f'- "{t["source"]}" → "{t.get("preferred_target", "")}"'
            for t in glossary_terms
            if t.get("preferred_target")
        ]
        if lines:
            glossary = "Use these exact term translations:\n" + "\n".join(lines) + "\n"
    context = ""
    if context_texts:
        context = "Context (surrounding sentences, in order):\n" + "\n".join(
            f"{i + 1}. {text}" for i, text in enumerate(context_texts)
        ) + "\n"
    return (
        f"Translate the following {source_lang} text into {target_lang}.\n"
        "Output only the translation, no explanation, no notes.\n"
        f"{glossary}{context}Source: {source_text}"
    )


def translate_segments(
    segments: list[dict[str, Any]],
    *,
    source_lang: str,
    target_lang: str,
    quality: str,
    candidate: dict[str, Any],
    glossary_terms: list[dict[str, Any]],
    prompt_template_version: str,
    glossary_fingerprint: str,
) -> list[dict[str, Any]]:
    """Translate one sample's segments. Returns translations with fingerprints."""

    provider = (candidate.get("provider_profile_snapshot") or {}).copy()
    local = provider.get("local", True)
    sampling = candidate.get("sampling", {})
    source_revision = candidate.get("source_revision", "1")
    runtime_version = candidate.get("engine_versions", {}).get("llm", "unknown")
    model_hash = candidate.get("model_files_hash", "unavailable")

    translated: list[dict[str, Any]] = []
    for index, segment in enumerate(segments):
        context_texts = [
            s.get("source_text", "")
            for s in segments[max(0, index - 2) : index + 3]
            if s.get("segment_id") != segment.get("segment_id")
        ]
        source_text = segment.get("source_text", "")
        context_revisions = [source_revision] * len(context_texts)
        in_fp = input_fingerprint(
            source_text=source_text,
            source_revision=source_revision,
            source_lang=source_lang,
            target_lang=target_lang,
            context_texts=context_texts,
            context_source_revisions=context_revisions,
            glossary_fingerprint=glossary_fingerprint,
            prompt_template_version=prompt_template_version,
        )
        if local:
            text = _translate_local(
                source_text,
                context_texts,
                source_lang,
                target_lang,
                glossary_terms,
            )
            provider_id = provider.get("provider", "local")
            local_flag = True
            test_override = False
        else:
            prompt = _prompt_for(
                source_text, context_texts, source_lang, target_lang, glossary_terms
            )
            text = _deepseek_call(prompt, source_lang=source_lang, target_lang=target_lang, sampling=sampling)
            provider_id = provider.get("provider", "deepseek")
            local_flag = False
            test_override = bool(provider.get("test_override", False))

        ex_fp = execution_fingerprint(
            provider_profile_id=provider_id,
            provider_profile_revision=provider.get("revision", "0"),
            model_manifest_hash=model_hash,
            model_file_hashes=candidate.get("model_files", [])
            if isinstance(candidate.get("model_files"), list)
            else [],
            runtime_version=runtime_version,
            template_hash=candidate.get("chat_template_sha256", "unavailable"),
            effective_parameters={
                "temperature": sampling.get("temperature"),
                "top_p": sampling.get("top_p"),
                "top_k": sampling.get("top_k"),
                "max_tokens": sampling.get("max_tokens"),
            },
            quality=quality,
        )
        translated.append(
            {
                "segment_id": segment.get("segment_id"),
                "quality": quality,
                "source_language": source_lang,
                "target_language": target_lang,
                "text": text,
                "input_fingerprint": in_fp,
                "execution_fingerprint": ex_fp,
                "provider": provider_id,
                "local": local_flag,
                "test_override": test_override,
            }
        )
    return translated


def _translate_local(
    source_text: str,
    context_texts: list[str],
    source_lang: str,
    target_lang: str,
    glossary_terms: list[dict[str, Any]],
) -> str:
    """Invoke the Rust eval-host scenario for local translation.

    The scenario classifies a missing local model as a failure, so a production
    run without installed weights raises instead of fabricating a translation.
    """

    driver = os.environ.get("TRANSLY_DRIVER_BIN", "transly-driver")
    request = {
        "source_text": source_text,
        "context": context_texts,
        "source_lang": source_lang,
        "target_lang": target_lang,
        "glossary": glossary_terms,
    }
    try:
        completed = subprocess.run(
            [driver, "scenario", "eval-host", json.dumps(request, ensure_ascii=False)],
            capture_output=True,
            text=True,
            timeout=1800,
        )
    except (FileNotFoundError, OSError) as error:
        raise EExecutionError(
            f"local translation host unavailable: {error}"
        ) from error
    if completed.returncode != 0:
        raise EExecutionError(
            "local translation unavailable: " + (completed.stderr or "").strip()[:200]
        )
    try:
        payload = json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        raise EExecutionError("eval-host returned non-JSON") from error
    if not isinstance(payload, dict):
        raise EExecutionError("eval-host returned a non-object response")
    status = payload.get("status")
    if status != "available":
        reason = payload.get("reason") or "local translation unavailable"
        raise EExecutionError(str(reason))
    text = payload.get("text")
    if not isinstance(text, str) or not text:
        raise EExecutionError("eval-host returned no translation text")
    return text
