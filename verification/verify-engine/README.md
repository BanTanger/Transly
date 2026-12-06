# verify-engine evidence

`runs/<UTC stamp>/` holds the raw frames from
`.omp/skills/verify-transly-engine/probe.py`: one run against the dev engine and
one against the packaged sidecar. A failing run is kept on purpose; the
`ENGINE_CRASHED` frame from a stale sidecar is the failing-before evidence for
the sidecar dependency lock.
