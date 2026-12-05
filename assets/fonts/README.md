# Fonts

The typesetting capability (engine `transly_engine.image`) resolves a CJK font
from this directory. The recommended bundled fonts are Adobe's Source Han Sans
and Source Han Serif, both under the SIL Open Font License 1.1 (see
`OFL-1.1.txt`).

## What must ship

- The font binary (`.ttf`/`.otf`/`.ttc`) with full CJK coverage, copied here at
  package time. The binary is not committed to this repository (it is a build
  artifact, like the model weights), so real glyph rendering is NOT VERIFIED in
  the source tree. The deterministic `SyntheticCjkFont` metrics font drives the
  layout and QA test suite.
- `OFL-1.1.txt` must travel with every copy of the font; `MANIFEST.json` records
  the families, roles and the license they are under.

## Packaging

`scripts/package-desktop.py` stages this directory into the engine sidecar's
`_internal/fonts`, so the packaged engine resolves the font from
`bundled_font_dir()` and the OFL attribution ships next to the binary. The
product typesets with `require_real=True`; an absent binary makes the packaged
engine classify a missing font as a pause, never typeset tofu with the test-only
synthetic font.

## Attribution

The product must surface the OFL attribution. The Reserved Font Names are
`Noto`, `Source`, `Sans` and `Serif`; a derivative font must not reuse those
names without Adobe's permission (OFL §3).
