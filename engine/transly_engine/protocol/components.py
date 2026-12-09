"""The installable component a classified adapter fault names.

Every capability has its own ``MissingModelError`` and ``DependencyError``, but
the transport exposes one field: ``CapabilityUnavailable.component``. Reading
the two attributes in one place keeps the ASR and OCR registrations from
drifting, and a fault that names no single install stays ``None`` unchanged.
"""

from __future__ import annotations

__all__ = ["component_of"]


def component_of(error: BaseException) -> str | None:
    """The stable component name ``error`` carries, or ``None``.

    A ``MissingModelError`` names a model id (``model_id``); a
    ``DependencyError`` names the Python package or binary that did not import
    (``dependency``). An undecodable input and every unclassified fault name no
    component: the input or the pipeline is wrong, not an install.
    """

    for attribute in ("model_id", "dependency"):
        value = getattr(error, attribute, None)
        if isinstance(value, str) and value:
            return value
    return None
