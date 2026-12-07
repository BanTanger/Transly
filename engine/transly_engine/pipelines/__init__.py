"""Pipeline package: fixed Stage registry and the real dispatcher seam.

``protocol`` imports this package lazily through ``build_dispatcher``. This
package never imports the protocol layer at module import time, and it never
writes Job state, opens a model runtime or reads a credential.
"""
