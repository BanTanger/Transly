"""Video-link capability package.

``cookies`` holds the in-memory cookie reading machinery (T18): it never copies
a browser database, never modifies the source, and never writes cookie values to
disk. ``resolve`` owns the single-media probe and the per-hop public-network
gate; ``worker`` owns source-language selection, subtitle/audio download with
budget, extraction and cleanup. The pipeline Stage handlers that consume these
adapters live in ``transly_engine.pipelines.registrations.video``.
"""

from . import cookies, resolve, worker

__all__ = ["cookies", "resolve", "worker"]
