"""Video-link capability package.

``cookies`` holds the in-memory cookie reading machinery (T18): it never copies
a browser database, never modifies the source, and never writes cookie values to
disk. The probe/worker stages that consume these adapters land in T19.
"""

from . import cookies

__all__ = ["cookies"]
