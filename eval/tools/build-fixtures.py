#!/usr/bin/env python3
"""Build and verify the frozen evaluation corpus described by docs/design/17-eval.md.

Every non-recording artifact under eval/corpus is produced by this script from
the authored content in eval/tools/corpus_content/ and can be rebuilt byte for
byte. Human recordings, human review and raster artwork (real manga pages,
scanned paper) are NOT available in this repository: samples that need them
carry an explicit declared gap in their manifest, and `--require-reviewed`
reports E_REVIEW_REQUIRED instead of claiming the gap is closed.

Exit codes follow docs/design/17-eval.md:
    0  corpus contract satisfied (gaps may still be declared)
    2  E_INPUT: manifest, rights record, asset, hash, path or suite quota invalid
    4  E_REVIEW_REQUIRED: structure is valid, human review/recording/artwork absent

Usage:
    python eval/tools/build-fixtures.py            # rebuild eval/corpus in place
    python eval/tools/build-fixtures.py --verify   # rebuild to temp and compare
    python eval/tools/build-fixtures.py --verify --require-reviewed
    python eval/tools/build-fixtures.py --print-fingerprint
"""

from __future__ import annotations

import hashlib
import json
import re
import shutil
import struct
import sys
import tempfile
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
EVAL_ROOT = HERE.parent
CORPUS_ROOT = EVAL_ROOT / "corpus"
RIGHTS_ROOT = EVAL_ROOT / "rights"
sys.path.insert(0, str(HERE))

CORPUS_REVISION = "1"
CC0_NOTICE = """\
CC0 1.0 Universal (public domain dedication)
https://creativecommons.org/publicdomain/zero/1.0/

This sample is original material authored for the Transly evaluation corpus.
To the extent possible under law, the Transly project dedicates it to the
public domain under CC0-1.0. No third-party text, artwork, audio, font or
page is reproduced.
"""

# --------------------------------------------------------------------------
# Frozen contract from docs/design/17-eval.md
# --------------------------------------------------------------------------

FEATURES = ("subtitle", "comic", "web", "pdf")

FULL_COUNTS = {"subtitle": 20, "comic": 20, "web": 10, "pdf": 10}

CORE_IDS = {
    "subtitle": [f"sub-{n:02d}" for n in list(range(1, 9)) + [11, 12, 15, 16, 19, 20]],
    "comic": [f"com-{n:02d}" for n in list(range(1, 13)) + [17, 18]],
    "web": [f"web-{n:02d}" for n in list(range(1, 5)) + [7, 8]],
    "pdf": [f"pdf-{n:02d}" for n in list(range(1, 5)) + [7, 8]],
}

DIFFICULTY_QUOTA = {
    "subtitle": {"easy": 5, "medium": 9, "hard": 6},
    "comic": {"easy": 5, "medium": 9, "hard": 6},
    "web": {"easy": 2, "medium": 5, "hard": 3},
    "pdf": {"easy": 2, "medium": 5, "hard": 3},
}

HND_MIN = {"subtitle": 6, "comic": 6, "web": 3, "pdf": 3}
LONG_MIN = {"subtitle": 5, "comic": 4, "web": 4, "pdf": 4}
NUMBER_MIN = {"subtitle": 4, "comic": 3, "web": 3, "pdf": 3}
JA_PHENOMENA_MIN = {"subject_ellipsis": 2, "honorific": 2, "onomatopoeia": 2, "false_friend": 2}

# Tag vocabulary. Tags are the machine-readable facts the design quotas are
# computed from; anything outside this set is a manifest error.
TAGS = {
    # discourse / translation phenomena
    "subject_ellipsis", "honorific", "onomatopoeia", "false_friend",
    "number_unit", "long_sentence", "high_name_density",
    # subtitle routing facts
    "human_subtitles", "asr_required", "multi_format", "clean_audio", "noisy_audio",
    # comic layout facts
    "vertical", "rtl_order", "horizontal", "mixed_orientation",
    "solid_bubble", "screentone", "gradient", "line_art",
    # web facts
    "static_article", "js_rendered", "mixed_media_table",
    # pdf facts
    "born_digital", "scanned", "mixed_text_scan",
    "two_column", "table", "footnote_formula",
}
DIFFICULTY_TAGS = {
    "subject_ellipsis", "honorific", "onomatopoeia", "false_friend",
    "number_unit", "long_sentence", "high_name_density",
    "vertical", "rtl_order", "mixed_orientation", "screentone", "gradient",
    "line_art", "two_column", "table", "footnote_formula", "mixed_text_scan",
    "noisy_audio", "js_rendered",
}
OBSTACLE_TAGS = {
    "noisy_audio", "screentone", "gradient", "line_art", "scanned",
    "mixed_text_scan", "rtl_order", "js_rendered", "two_column",
}
LINGUISTIC_TAGS = {
    "subject_ellipsis", "honorific", "onomatopoeia", "false_friend",
    "number_unit", "long_sentence", "high_name_density",
}


def difficulty_units(tags) -> int:
    """Count distinct phenomena per #17: difficulty is a combination of phenomena.

    Vertical + right-to-left reading is one layout fact, not two; any of the
    background textures is one; horizontal text on solid bubbles is the plain
    baseline and still counts as the single unambiguous phenomenon of an easy
    sample. Linguistic tags each count once.
    """
    tags = set(tags)
    units = 0
    if tags & {"vertical", "rtl_order"}:
        units += 1
    if "mixed_orientation" in tags:
        units += 1
    if tags & {"screentone", "gradient", "line_art"}:
        units += 1
    if "horizontal" in tags:
        units += 1
    if "js_rendered" in tags:
        units += 1
    if tags & {"scanned", "mixed_text_scan"}:
        units += 1
    if "two_column" in tags:
        units += 1
    if "table" in tags or "mixed_media_table" in tags:
        units += 1
    if "footnote_formula" in tags:
        units += 1
    if "noisy_audio" in tags:
        units += 1
    units += len(tags & LINGUISTIC_TAGS)
    return units

INPUT_ROLES = {"primary", "audio", "subtitles", "rendered_dom", "asset", "derived"}
MEDIA_TYPES = {
    ".srt": "application/x-subrip", ".vtt": "text/vtt", ".ass": "text/x-ssa",
    ".json": "application/json", ".png": "image/png", ".pdf": "application/pdf",
    ".html": "text/html", ".js": "text/javascript", ".txt": "text/plain",
    ".wav": "audio/wav", ".md": "text/markdown",
}
PROVENANCE = {"authored", "recorded", "rendered", "derived", "schematic"}
BANNED_PROVENANCE = {"tts", "synthetic", "model_generated", "model_judge", "llm"}

REVIEW_SCOPES = {
    "subtitle": ["transcript", "timing_windows", "reference_translations",
                 "layout_monolingual", "layout_bilingual"],
    "comic": ["transcript", "regions", "reference_translations"],
    "web": ["body_text", "dom_labels", "reference_translations"],
    "pdf": ["transcript", "regions", "reference_translations"],
}
REVIEW_METHODS = {"human"}

# Per-ID coverage rules from the design table. Each entry is
# (required-tag, optional-check-name); all required tags must be present.
def _range(n0, n1, prefix):
    return [f"{prefix}-{n:02d}" for n in range(n0, n1 + 1)]


def style_rules(sample, feature):
    """Return required-tag groups for one sample id, frozen from #17."""
    groups = []
    if feature == "subtitle":
        idx = int(sample["id"][4:])
        if idx <= 10:
            groups.append(["human_subtitles"])
        elif idx <= 14:
            groups.append(["human_subtitles", "multi_format"])
        else:
            groups.append(["asr_required"])
            if idx in (15, 16):
                groups.append(["clean_audio"])
            elif idx in (17, 18):
                groups.append(["noisy_audio"])
            elif idx == 19:
                groups.append(["clean_audio"])
            else:
                groups.append(["noisy_audio"])
    elif feature == "comic":
        idx = int(sample["id"][4:])
        if idx <= 12:
            groups.append(["vertical", "rtl_order"])
        elif idx <= 16:
            groups.append(["mixed_orientation"])
        else:
            groups.append(["horizontal"])
        if idx <= 8 or idx in (17, 18):
            groups.append(["solid_bubble"])
        else:
            groups.append([["screentone", "gradient", "line_art"]])
    elif feature == "web":
        idx = int(sample["id"][4:])
        if idx in (5, 9):
            groups.append(["js_rendered"])
        elif idx in (6, 10):
            groups.append(["mixed_media_table"])
        else:
            groups.append(["static_article"])
    elif feature == "pdf":
        idx = int(sample["id"][4:])
        if idx in (1, 2, 7, 8):
            groups.append(["born_digital"])
        elif idx in (3, 4, 9, 10):
            groups.append(["scanned"])
        else:
            groups.append(["mixed_text_scan"])
    return groups


# --------------------------------------------------------------------------
# Small deterministic writers
# --------------------------------------------------------------------------

def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    return sha256_bytes(path.read_bytes())


def write_bytes(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def dump_json(obj) -> bytes:
    return (json.dumps(obj, ensure_ascii=False, indent=2) + "\n").encode("utf-8")


def _png_chunk(kind: bytes, body: bytes) -> bytes:
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF)


def png_rgb(width: int, height: int, pixel_fn) -> bytes:
    """Deterministic RGB PNG. pixel_fn(x, y) -> (r, g, b)."""
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        for x in range(width):
            raw.extend(pixel_fn(x, y))
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + _png_chunk(b"IHDR", ihdr)
            + _png_chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + _png_chunk(b"IEND", b""))


def png_gray_mask(width: int, height: int, inside) -> bytes:
    """1-bit-ish grayscale mask PNG (8-bit gray) for region masks."""
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        for x in range(width):
            raw.append(255 if inside(x, y) else 0)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + _png_chunk(b"IHDR", ihdr)
            + _png_chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + _png_chunk(b"IEND", b""))


def ellipse_inside(rect):
    x0, y0, x1, y1 = rect
    cx, cy = (x0 + x1) / 2.0, (y0 + y1) / 2.0
    rx, ry = max((x1 - x0) / 2.0, 1.0), max((y1 - y0) / 2.0, 1.0)
    return lambda x, y: ((x - cx) / rx) ** 2 + ((y - cy) / ry) ** 2 <= 1.0


def srt_time(ms: int) -> str:
    h, rem = divmod(ms, 3600000)
    m, rem = divmod(rem, 60000)
    s, ms = divmod(rem, 1000)
    return f"{h:02d}:{m:02d}:{s:02d},{ms:03d}"


def vtt_time(ms: int) -> str:
    return srt_time(ms).replace(",", ".")


def ass_time(ms: int) -> str:
    h, rem = divmod(ms, 3600000)
    m, rem = divmod(rem, 60000)
    s, cs = divmod(rem, 1000)
    return f"{h}:{m:02d}:{s:02d}.{cs // 10:02d}"


def render_srt(cues):
    out = []
    for i, cue in enumerate(cues, 1):
        out.append(f"{i}\n{srt_time(cue['start'])} --> {srt_time(cue['end'])}\n{cue['source']}\n")
    return "\n".join(out)


def render_vtt(cues):
    out = ["WEBVTT\n"]
    for i, cue in enumerate(cues, 1):
        out.append(f"\n{i}\n{vtt_time(cue['start'])} --> {vtt_time(cue['end'])}\n{cue['source']}\n")
    return "".join(out)


def render_ass(cues):
    head = (
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n"
        "WrapStyle: 0\nScaledBorderAndShadow: yes\n\n"
        "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour,"
        " OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY,"
        " Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR,"
        " MarginV, Encoding\n"
        "Style: Default,Noto Sans CJK JP,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,"
        "0,0,0,0,100,100,0,0,1,2,1,2,40,40,60,1\n\n"
        "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV,"
        " Effect, Text\n"
    )
    body = []
    for cue in cues:
        body.append(f"Dialogue: 0,{ass_time(cue['start'])},{ass_time(cue['end'])},"
                    f"Default,,0,0,0,,{cue['source']}")
    return head + "\n".join(body) + "\n"


# --------------------------------------------------------------------------
# PDF writer (predefined CJK CMap for ja, Helvetica for en, image pages for scans)
# --------------------------------------------------------------------------

def _pdf_escape(text: str) -> str:
    return text.replace("\\", r"\\").replace("(", r"\(").replace(")", r"\)")


def _vertical_text_ops(x, y, size, text, lang) -> list:
    """Stack glyphs top-to-bottom for a vertical CJK text run.

    Each glyph becomes its own text object placed below the previous one, so the
    stream reads downward in the rendered page. This is a deterministic vertical
    layout for the fixture; it does not claim real CID vertical metrics.
    """
    ops = []
    for i, ch in enumerate(text):
        cy = y - i * size
        if lang == "ja":
            encoded = ("\ufeff" + ch).encode("utf-16-be").hex().upper()
            ops.append(f"BT /F1 {size} Tf 1 0 0 1 {x} {cy} Tm <{encoded}> Tj ET")
        else:
            ops.append(f"BT /F2 {size} Tf 1 0 0 1 {x} {cy} Tm ({_pdf_escape(ch)}) Tj ET")
    return ops


def pdf_document(pages, title: str) -> bytes:
    """pages: list of dicts {size:(w,h), text:[(x,y,size,text,lang)], image: bytes|None}."""
    objects = []

    def add(body: bytes) -> int:
        objects.append(body)
        return len(objects)

    catalog = add(b"")  # placeholder, filled at the end
    pages_obj = add(b"")
    font_ja = add(
        b"<< /Type /Font /Subtype /Type0 /BaseFont /KozMinPro-Regular "
        b"/Encoding /UniJIS-UTF16-H /DescendantFonts [" + str(len(objects) + 2).encode() + b" 0 R] >>")
    cid = add(
        b"<< /Type /Font /Subtype /CIDFontType0 /BaseFont /KozMinPro-Regular "
        b"/CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 6 >> "
        b"/DW 1000 /W [1 63 1000] >>")
    assert cid == font_ja + 1, "descendant font must follow its Type0 parent"
    font_latin = add(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
                     b"/Encoding /WinAnsiEncoding >>")

    page_ids = []
    for page in pages:
        contents = []
        if page.get("image") is not None:
            img_id = add(b"")
            objects[img_id - 1] = (
                b"<< /Type /XObject /Subtype /Image /Width " + str(page["image_w"]).encode()
                + b" /Height " + str(page["image_h"]).encode()
                + b" /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode "
                + b"/Length " + str(len(page["image"])).encode() + b" >>\nstream\n"
                + page["image"] + b"\nendstream")
            contents.append(b"q 1 0 0 1 0 0 cm " + str(page["size"][0]).encode() + b" 0 0 "
                            + str(page["size"][1]).encode() + b" 0 0 cm /Im0 Do Q")
        ops = []
        vertical = bool(page.get("vertical"))
        for x, y, size, text, lang in page.get("text", []):
            if vertical:
                ops.extend(_vertical_text_ops(x, y, size, text, lang))
            elif lang == "ja":
                encoded = ("\ufeff" + text).encode("utf-16-be").hex().upper()
                ops.append(f"BT /F1 {size} Tf 1 0 0 1 {x} {y} Tm <{encoded}> Tj ET")
            else:
                ops.append(f"BT /F2 {size} Tf 1 0 0 1 {x} {y} Tm ({_pdf_escape(text)}) Tj ET")
        stream = "\n".join(ops).encode("latin-1")
        contents.append(stream)
        if page.get("image") is not None:
            xobj = f" /XObject << /Im0 {len(objects)} 0 R >>"
        else:
            xobj = ""
        content_id = add(
            b"<< /Length " + str(sum(len(c) + 1 for c in contents)).encode() + b" >>\nstream\n"
            + b"\n".join(contents) + b"\nendstream")
        page_id = add(
            b"<< /Type /Page /Parent " + str(pages_obj).encode() + b" 0 R /MediaBox [0 0 "
            + f"{page['size'][0]} {page['size'][1]}".encode()
            + b"] /Resources << /Font << /F1 " + str(font_ja).encode() + b" 0 R /F2 "
            + str(font_latin).encode() + b" 0 R >>" + xobj.encode() + b" >> /Contents "
            + str(content_id).encode() + b" 0 R >>")
        page_ids.append(page_id)

    objects[pages_obj - 1] = (
        b"<< /Type /Pages /Count " + str(len(page_ids)).encode() + b" /Kids ["
        + b" ".join(str(p).encode() + b" 0 R" for p in page_ids) + b"] >>")
    objects[catalog - 1] = (
        b"<< /Type /Catalog /Pages " + str(pages_obj).encode() + b" 0 R >>")
    info = add(b"<< /Title (" + _pdf_escape(title).encode("latin-1") + b") "
               b"/Producer (Transly corpus fixture builder) >>")

    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = [0]
    for i, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += f"{i} 0 obj\n".encode() + body + b"\nendobj\n"
    xref_at = len(out)
    out += f"xref\n0 {len(objects) + 1}\n".encode()
    out += b"0000000000 65535 f \n"
    for off in offsets[1:]:
        out += f"{off:010d} 00000 n \n".encode()
    out += (f"trailer\n<< /Size {len(objects) + 1} /Root {catalog} 0 R "
            f"/Info {info} 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").encode()
    return bytes(out)


def fake_scan_image(width: int, height: int) -> bytes:
    """Deterministic grayscale 'scanned paper' bitmap: low-contrast noise + text bars."""
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        for x in range(width):
            v = 236 + ((x * 7 + y * 13) % 12)
            if 40 < x < width - 40 and 60 < y < height - 60 and (y // 26) % 5 != 4:
                if (x // 3) % 17 != 0:
                    v = 96
            raw.append(max(0, min(255, v)))
    return zlib.compress(bytes(raw), 9)


# --------------------------------------------------------------------------
# Emit one sample
# --------------------------------------------------------------------------

def golden_digest(content_bytes: bytes, layout_bytes: bytes) -> str:
    return sha256_bytes(content_bytes + layout_bytes)


def rights_files(sample) -> dict:
    declaration = (
        "Original work declaration\n"
        f"sample: {sample['id']}\n"
        f"authoring: {sample.get('authoring', 'authored for the Transly evaluation corpus')}\n"
        f"license: CC0-1.0\n"
        f"dedication_status: {sample.get('dedication_status', 'pending_operator_signoff')}\n"
        "statement: this sample contains no third-party text, artwork, audio, font or page; "
        "it is produced by eval/tools/build-fixtures.py from authored source text.\n"
    )
    return {
        "rights/CC0-1.0.txt": CC0_NOTICE.encode("utf-8"),
        "rights/declaration.txt": declaration.encode("utf-8"),
    }


def review_record(sample, content_bytes: bytes, layout_bytes: bytes) -> bytes:
    digest = golden_digest(content_bytes, layout_bytes)
    scopes = []
    for scope in REVIEW_SCOPES[sample["feature"]]:
        scopes.append({
            "scope": scope,
            "status": "pending",
            "reviewer": None,
            "method": None,
            "reviewed_at": None,
            "golden_sha256": digest,
        })
    return dump_json({
        "schema_version": 1,
        "sample_id": sample["id"],
        "feature": sample["feature"],
        "status": "pending",
        "checks": scopes,
    })


def build_sample(sample) -> dict:
    """Write one sample directory. Returns the manifest dict (without files_sha256)."""
    feature = sample["feature"]
    sid = sample["id"]
    root = CORPUS_ROOT / feature / sid
    files = {}

    if feature == "subtitle":
        content = subtitle_content(sample)
        layout = subtitle_layout(sample)
        fmt = sample.get("subtitle_format")
        if fmt:
            cues = sample["cues"]
            rendered = {"srt": render_srt, "vtt": render_vtt, "ass": render_ass}[fmt](cues)
            files[f"input/dialogue.{fmt}"] = rendered.encode("utf-8")
            inputs = [{"path": f"input/dialogue.{fmt}", "role": "subtitles",
                       "media_type": MEDIA_TYPES['.' + fmt], "provenance": "authored"}]
        else:
            inputs = []
        if sample.get("recording", {}).get("status") == "available":
            files["input/audio.wav"] = sample["recording"]["wav_bytes"]
            inputs.append({"path": "input/audio.wav", "role": "audio",
                           "media_type": "audio/wav", "provenance": "recorded"})
        if sample.get("noise"):
            files["input/noise.json"] = dump_json(sample["noise"])
            inputs.append({"path": "input/noise.json", "role": "derived",
                           "media_type": "application/json", "provenance": "authored"})
    elif feature == "comic":
        content = comic_content(sample)
        layout = comic_layout(sample)
        files["input/page.png"] = comic_page_png(sample)
        inputs = [{"path": "input/page.png", "role": "primary",
                   "media_type": "image/png", "provenance": "schematic"}]
        for page_mask in mask_files(sample):
            files[page_mask[0]] = page_mask[1]
    elif feature == "web":
        content = web_content(sample)
        layout = web_layout(sample)
        files["input/page.html"] = web_html(sample, rendered=False).encode("utf-8")
        inputs = [{"path": "input/page.html", "role": "primary",
                   "media_type": "text/html", "provenance": "authored"}]
        if sample.get("rendered"):
            files["input/render.js"] = (JS_RENDERER + "\n").encode("utf-8")
            files["input/rendered_dom.html"] = web_html(sample, rendered=True).encode("utf-8")
            inputs.append({"path": "input/rendered_dom.html", "role": "rendered_dom",
                           "media_type": "text/html", "provenance": "rendered"})
            inputs.append({"path": "input/render.js", "role": "asset",
                           "media_type": "text/javascript", "provenance": "authored"})
        if sample.get("figure"):
            files["input/assets/figure.png"] = figure_png(sample)
            inputs.append({"path": "input/assets/figure.png", "role": "asset",
                           "media_type": "image/png", "provenance": "schematic"})
    elif feature == "pdf":
        content = pdf_content(sample)
        layout = pdf_layout(sample)
        files["input/document.pdf"] = pdf_sample_pdf(sample)
        inputs = [{"path": "input/document.pdf", "role": "primary",
                   "media_type": "application/pdf", "provenance": "authored"}]
    else:
        raise AssertionError(feature)

    content_bytes = dump_json(content)
    layout_bytes = dump_json(layout)
    files["golden/content.json"] = content_bytes
    files["golden/layout.json"] = layout_bytes
    files["golden/review.json"] = review_record(sample, content_bytes, layout_bytes)
    files.update(rights_files(sample))

    # Nothing stale may survive from an earlier build.
    if root.exists():
        shutil.rmtree(root)
    for rel, data in files.items():
        write_bytes(root / rel, data)

    digest_map = {rel: sha256_bytes(data) for rel, data in files.items()}
    for item in inputs:
        item["sha256"] = digest_map[item["path"]]
    recording = dict(sample["recording"]) if sample.get("recording") else None
    if recording:
        recording.pop("wav_bytes", None)
    manifest = {
        "schema_version": 1,
        "corpus_revision": CORPUS_REVISION,
        "id": sid,
        "feature": feature,
        "suite": ["core", "full"] if sid in CORE_IDS[feature] else ["full"],
        "source_language": sample["lang"],
        "target_language": "zh-Hans",
        "difficulty": sample["difficulty"],
        "tags": sample["tags"],
        "source_sentence_count": len(content["segments"]),
        "proper_noun_occurrence_count": proper_noun_occurrences(content),
        "proper_noun_unique_count": proper_noun_uniques(content),
        "source": {
            "kind": "original",
            "uri": f"urn:transly:corpus:{sid}",
            "author": "Transly evaluation corpus authors",
            "acquired_at": "2026-12-05",
            "license": "CC0-1.0",
            "attribution": "",
            "modified": False,
            "rights_files": ["rights/CC0-1.0.txt", "rights/declaration.txt"],
        },
        "inputs": inputs,
        "variants": variants_for(sample, content),
        "expected_routes": sample["routes"],
        "required_metrics": metrics_for(sample),
        "golden": {
            "content": "golden/content.json",
            "layout": "golden/layout.json",
            "reference_author": "Transly evaluation corpus authors",
            "reviewer": None,
            "review": "golden/review.json",
        },
        "human_review": {
            "record": "golden/review.json",
            "scopes": REVIEW_SCOPES[feature],
            "status": "pending",
        },
        "recording": recording,
        "gaps": list(sample.get("gaps", [])),
        "files_sha256": digest_map,
    }
    write_bytes(root / "manifest.json", dump_json(manifest))
    return manifest


# --------------------------------------------------------------------------
# Feature projectors (content.json / layout.json)
# --------------------------------------------------------------------------

def proper_noun_terms(content) -> list:
    return [t for t in content.get("glossary_terms", []) if t["term_id"].startswith("pn.")]


def _segment_texts(content) -> list:
    texts = []
    for seg in content["segments"]:
        texts.append(seg["source_text"])
        for block in seg.get("text_blocks", []) or []:
            texts.append(block["source_text"])
    return texts


def proper_noun_occurrences(content) -> int:
    total = 0
    for term in proper_noun_terms(content):
        total += sum(text.count(term["source"]) for text in _segment_texts(content))
    return total


def proper_noun_uniques(content) -> int:
    return len(proper_noun_terms(content))


def variants_for(sample, content) -> list:
    if sample["feature"] == "subtitle":
        return ["end_to_end", "gold_text", "gold_translation"]
    return ["end_to_end", "gold_text", "gold_translation"]


def metrics_for(sample) -> list:
    base = ["rubric", "proper_noun", "chrf"]
    extra = {
        "subtitle": ["cps", "line_length", "timing", "asr_cer"],
        "comic": ["ocr_cer", "fill_iou", "overflow", "visual"],
        "web": ["body_precision", "body_recall", "dom_order"],
        "pdf": ["ocr_cer", "fill_iou", "overflow", "visual", "structure"],
    }[sample["feature"]]
    return base + extra


def subtitle_content(sample) -> dict:
    segments = []
    for i, cue in enumerate(sample["cues"], 1):
        segments.append({
            "segment_id": f"{sample['id']}-s{i:02d}",
            "source_text": cue["source"],
            "translations": cue["targets"],
            "acceptable_notes": cue.get("notes", []),
            "facts": cue.get("facts", []),
        })
    content = {
        "segments": segments,
        "glossary_terms": sample.get("glossary", []),
    }
    if sample.get("subtitle_format") is None:
        content["asr"] = {
            "transcript": " ".join(c["source"] for c in sample["cues"]),
            "speech_intervals_ms": [list(i) for i in sample["speech_intervals"]],
            "language": sample["lang"],
            "status": ("pending_recording"
                       if sample.get("recording", {}).get("status") != "available"
                       else "available"),
        }
    else:
        content["asr"] = None
    return content


def subtitle_layout(sample) -> dict:
    cues = []
    for i, cue in enumerate(sample["cues"], 1):
        cues.append({
            "cue_id": f"{sample['id']}-c{i:02d}",
            "segment_id": f"{sample['id']}-s{i:02d}",
            "start_ms": cue["start"],
            "end_ms": cue["end"],
            "source_text": cue["source"],
            "allowed_start_ms": [max(0, cue["start"] - 300), cue["start"] + 300],
            "allowed_end_ms": [max(0, cue["end"] - 300), cue["end"] + 300],
        })
    mono = []
    bilingual = []
    for i, cue in enumerate(sample["cues"], 1):
        cue_id = f"{sample['id']}-c{i:02d}"
        mono.append({"cue_id": cue_id, "start_ms": cue["start"],
                     "end_ms": cue["end"], "lines": [cue["source"]],
                     "cps_limit": 9 if sample["lang"] in ("ja", "zh") else 20,
                     "line_char_limit": 16 if sample["lang"] in ("ja", "zh") else 42})
        bilingual.append({"cue_id": cue_id, "start_ms": cue["start"],
                          "end_ms": cue["end"],
                          "lines": [cue["source"], cue["targets"][0]],
                          "cps_limit": (4.5, 10), "line_char_limit": (16, 42)})
    return {
        "pages": [],
        "regions": [],
        "subtitle_cues": cues,
        "subtitle_layouts": {
            "monolingual": mono,
            "bilingual": bilingual,
        },
        "pdf": None,
    }


def comic_content(sample) -> dict:
    segments = []
    for i, block in enumerate(sample["blocks"], 1):
        segments.append({
            "segment_id": f"{sample['id']}-s{i:02d}",
            "source_text": block["source"],
            "translations": block["targets"],
            "acceptable_notes": [],
            "facts": block.get("facts", []),
            "text_blocks": [{
                "block_id": block["id"],
                "reading_order": block["order"],
                "source_text": block["source"],
                "glossary_occurrences": block.get("glossary_occurrences", []),
            }],
        })
    return {"segments": segments, "glossary_terms": sample.get("glossary", [])}


def _block_rect(block):
    pts = block["polygon"]
    xs = pts[0::2]
    ys = pts[1::2]
    return min(xs), min(ys), max(xs), max(ys)


def comic_layout(sample) -> dict:
    regions = []
    for block in sample["blocks"]:
        x0, y0, x1, y1 = _block_rect(block)
        pad = 10
        regions.append({
            "block_id": block["id"],
            "page_index": 0,
            "text_polygon_px": block["polygon"],
            "placement_polygon_px": block["placement"],
            "allowed_ink_mask": f"golden/masks/allowed_ink/{block['id']}.png",
            "erase_mask": f"golden/masks/erase/{block['id']}.png",
            "protected_mask": "golden/masks/protected.png",
            "direction": block["direction"],
            "min_font_px": block.get("min_font_px", 18),
            "reading_order": block["order"],
            "bubble_kind": block["bubble"],
        })
    return {
        "pages": [{"page_index": 0, "width_px": sample["page"]["width"],
                   "height_px": sample["page"]["height"],
                   "source_to_pixel_matrix": [1, 0, 0, 0, 1, 0]}],
        "regions": regions,
        "subtitle_cues": [],
        "pdf": None,
        "tone": sample.get("page_tone", "solid"),
    }


def mask_files(sample):
    out = []
    width = sample["page"]["width"]
    height = sample["page"]["height"]
    erase_rects = []
    for block in sample["blocks"]:
        x0, y0, x1, y1 = _block_rect(block)
        rect = (x0, y0, x1, y1)
        erase_rects.append(rect)
        w, h = x1 - x0, y1 - y0
        out.append((f"golden/masks/allowed_ink/{block['id']}.png",
                    png_gray_mask(w, h, ellipse_inside((0, 0, w, h)))))
        w2, h2 = x1 - x0, y1 - y0
        out.append((f"golden/masks/erase/{block['id']}.png",
                    png_gray_mask(w2, h2, ellipse_inside((0, 0, w2, h2)))))
    def protected(x, y):
        for (x0, y0, x1, y1) in erase_rects:
            if x0 <= x <= x1 and y0 <= y <= y1:
                return False
        return True
    out.append(("golden/masks/protected.png",
                png_gray_mask(width, height, protected)))
    return out


def comic_page_png(sample) -> bytes:
    """Schematic page: panels, bubble shapes, screentone/gradient fills.

    No glyphs are drawn: legible raster artwork needs a human illustrator and is
    declared as a per-sample gap instead of pretending a rendered placeholder is
    the real page.
    """
    w = sample["page"]["width"]
    h = sample["page"]["height"]
    panels = sample["panels"]
    blocks = sample["blocks"]
    tone = sample.get("page_tone", "solid")
    overrides = {}
    for block in blocks:
        x0, y0, x1, y1 = block["bubble_rect"]
        inside = ellipse_inside((x0, y0, x1, y1))
        for yy in range(max(0, y0), min(h, y1 + 1)):
            for xx in range(max(0, x0), min(w, x1 + 1)):
                if not inside(xx, yy):
                    continue
                if xx - x0 < 2 or x1 - xx < 2 or yy - y0 < 2 or y1 - yy < 2:
                    overrides[(xx, yy)] = (40, 40, 44)
                elif block["bubble"] == "screentone":
                    overrides[(xx, yy)] = (222, 222, 226)
                elif block["bubble"] == "gradient":
                    overrides[(xx, yy)] = (232, 232, 240)
                elif block["bubble"] == "line_art":
                    overrides[(xx, yy)] = (240, 240, 244) if (xx + yy) % 8 < 2 else (255, 255, 255)
                else:
                    overrides[(xx, yy)] = (255, 255, 255)

    def pixel(x, y):
        hit = overrides.get((x, y))
        if hit is not None:
            return hit
        for (px0, py0, px1, py1) in panels:
            if not (px0 <= x <= px1 and py0 <= y <= py1):
                continue
            if x - px0 < 3 or px1 - x < 3 or y - py0 < 3 or py1 - y < 3:
                return (32, 32, 36)
            if tone == "screentone":
                return (226, 226, 232) if ((x + y) // 4) % 2 == 0 else (250, 250, 250)
            if tone == "gradient":
                g = 200 + (y - py0) * 40 // max(1, py1 - py0)
                return (g, g, min(255, g + 8))
            if tone == "line_art":
                return (238, 238, 243) if (x + y) % 8 < 2 else (255, 255, 255)
            return (255, 255, 255)
        return (250, 250, 250)

    return png_rgb(w, h, pixel)


def web_content(sample) -> dict:
    segments = []
    units = []
    for i, unit in enumerate(sample["units"], 1):
        if unit["label"] != "body":
            continue
        sid = f"{sample['id']}-s{len(segments) + 1:02d}"
        segments.append({
            "segment_id": sid,
            "source_text": unit["text"],
            "translations": [unit["target"]],
            "acceptable_notes": [],
            "facts": [],
        })
        units.append({
            "unit_id": unit["unit_id"],
            "segment_id": sid,
            "source_text": unit["text"],
            "label": "body",
            "dom_path": unit["dom_path"],
            "ordinal": len(units),
        })
    for unit in sample["units"]:
        if unit["label"] == "body":
            continue
        units.append({
            "unit_id": unit["unit_id"],
            "segment_id": None,
            "source_text": unit["text"],
            "label": "boilerplate",
            "dom_path": unit["dom_path"],
            "ordinal": len(units),
        })
    return {"segments": segments, "glossary_terms": sample.get("glossary", []),
            "web_units": units}


def web_layout(sample) -> dict:
    return {"pages": [], "regions": [], "subtitle_cues": [], "pdf": None,
            "web": {"rendered": bool(sample.get("rendered")),
                    "title": sample["title"]}}


JS_RENDERER = """// Freezes the rendered DOM from the static fixture body. No network access.
(function () {
  const article = document.getElementById("article");
  const nodes = article.querySelectorAll("[data-unit]");
  const out = document.createElement("main");
  nodes.forEach((node) => {
    const clone = node.cloneNode(true);
    clone.setAttribute("data-rendered", "true");
    out.appendChild(clone);
  });
  document.body.replaceChildren(out);
})();
"""


def web_html(sample, rendered: bool) -> str:
    body_units = [u for u in sample["units"] if u["label"] == "body"]
    boiler = [u for u in sample["units"] if u["label"] != "body"]
    parts = [
        "<!DOCTYPE html>",
        f'<html lang="{sample["lang"]}">',
        "<head>",
        '<meta charset="utf-8">',
        f'<title>{sample["title"]}</title>',
        "</head>",
        "<body>",
        '<nav aria-label="site">',
    ]
    for unit in boiler:
        if unit["label"] == "navigation":
            parts.append(f'<a href="#{unit["unit_id"]}" data-unit="{unit["unit_id"]}">{unit["text"]}</a>')
    parts.append("</nav>")
    parts.append('<article id="article">')
    i = 0
    while i < len(body_units):
        unit = body_units[i]
        tag = unit.get("tag", "p")
        if tag == "td":
            cells = [u for u in body_units[i:] if u.get("tag") == "td"]
            parts.append("<table>")
            row = None
            for cell in cells:
                cell_row = cell.get("row", 0)
                if cell_row != row:
                    if row is not None:
                        parts.append("</tr>")
                    parts.append("<tr>")
                    row = cell_row
                parts.append(f'<td data-unit="{cell["unit_id"]}">{cell["text"]}</td>')
            parts.append("</tr></table>")
            i += len(cells)
            continue
        if tag == "li":
            items = [u for u in body_units[i:] if u.get("tag") == "li"]
            parts.append("<ul>")
            for item in items:
                parts.append(f'<li data-unit="{item["unit_id"]}">{item["text"]}</li>')
            parts.append("</ul>")
            i += len(items)
            continue
        if tag == "figcaption":
            parts.append('<figure><img src="assets/figure.png" alt="">'
                         f'<figcaption data-unit="{unit["unit_id"]}">{unit["text"]}</figcaption></figure>')
            i += 1
            continue
        parts.append(f'<{tag} data-unit="{unit["unit_id"]}">{unit["text"]}</{tag}>')
        i += 1
    parts.append("</article>")
    parts.append('<footer data-unit="footer">')
    for unit in boiler:
        if unit["label"] == "footer":
            parts.append(f'<p>{unit["text"]}</p>')
    parts.append("</footer>")
    if rendered:
        parts.append('<script src="render.js"></script>')
        parts.append('<noscript><p>This fixture requires the local renderer.</p></noscript>')
    parts.append("</body>")
    parts.append("</html>")
    return "\n".join(parts) + "\n"


def figure_png(sample) -> bytes:
    w, h = 320, 200
    def pixel(x, y):
        if x < 4 or y < 4 or x > w - 5 or y > h - 5:
            return (60, 60, 70)
        band = (y // 20) % 3
        return [(210, 226, 240), (232, 240, 226), (240, 228, 232)][band]
    return png_rgb(w, h, pixel)


def pdf_content(sample) -> dict:
    segments = []
    for block in sample["blocks"]:
        segments.append({
            "segment_id": f"{sample['id']}-s{len(segments) + 1:02d}",
            "source_text": block["source"],
            "translations": block["targets"],
            "acceptable_notes": [],
            "facts": [],
            "text_blocks": [{
                "block_id": block["id"],
                "reading_order": block["order"],
                "source_text": block["source"],
                "glossary_occurrences": block.get("glossary_occurrences", []),
            }],
        })
    return {"segments": segments, "glossary_terms": sample.get("glossary", [])}


def pdf_layout(sample) -> dict:
    pages = []
    regions = []
    scale = 216 / 72
    width_px = round(sample["page_size_pt"][0] * scale)
    height_px = round(sample["page_size_pt"][1] * scale)
    for idx in range(sample["pages"]):
        pages.append({"page_index": idx, "width_px": width_px, "height_px": height_px,
                      "source_to_pixel_matrix": [scale, 0, 0, 0, scale, 0]})
    for block in sample["blocks"]:
        regions.append({
            "block_id": block["id"],
            "page_index": block["page"],
            "text_polygon_px": block["px"],
            "placement_polygon_px": block["placement"],
            "allowed_ink_mask": None,
            "erase_mask": None,
            "protected_mask": None,
            "direction": block.get("direction", "horizontal"),
            "min_font_px": block.get("min_font_px", 20),
            "reading_order": block["order"],
        })
    return {
        "pages": pages,
        "regions": regions,
        "subtitle_cues": [],
        "pdf": {"page_count": sample["pages"],
                "page_sizes_pt": [sample["page_size_pt"]] * sample["pages"],
                "untranslated_regions": []},
    }


def pdf_sample_pdf(sample) -> bytes:
    pages = []
    size = tuple(sample["page_size_pt"])
    vertical = "vertical" in sample["tags"]
    if sample["kind"] == "scanned":
        pages.append({"size": size, "image": fake_scan_image(600, 800),
                      "image_w": 600, "image_h": 800})
    else:
        text_pages = 1 if sample["kind"] == "mixed_text_scan" else sample["pages"]
        for idx in range(text_pages):
            text = []
            for block in sample["blocks"]:
                if block["page"] != idx:
                    continue
                x, y, _w, _h = block["rect_pt"]
                text.append((x, size[1] - y, block.get("font_pt", 10),
                             block["source"], sample["lang"]))
            pages.append({"size": size, "text": text, "vertical": vertical})
        if sample["kind"] == "mixed_text_scan":
            pages.append({"size": size, "image": fake_scan_image(600, 800),
                          "image_w": 600, "image_h": 800})
    return pdf_document(pages, f"{sample['id']} corpus fixture")


# --------------------------------------------------------------------------
# Corpus specification checks (before writing anything)
# --------------------------------------------------------------------------

def all_samples():
    import corpus_content
    return list(corpus_content.SAMPLES)


def check_spec(spec) -> list:
    errors = []
    ids = {}
    for sample in spec:
        feature = sample.get("feature")
        sid = sample.get("id")
        if feature not in FEATURES:
            errors.append(f"{sid}: unknown feature {feature!r}")
            continue
        ids.setdefault(feature, []).append(sid)
        if not re.fullmatch(rf"{feature[:3]}-\d{{2}}", sid or ""):
            errors.append(f"{sid}: id does not match feature prefix")
        for tag in sample.get("tags", []):
            if tag not in TAGS:
                errors.append(f"{sid}: unknown tag {tag!r}")
        if sample.get("lang") not in ("ja", "en"):
            errors.append(f"{sid}: source language must be ja or en")
    for feature in FEATURES:
        got = sorted(ids.get(feature, []))
        want = sorted(f"{feature[:3]}-{n:02d}" for n in range(1, FULL_COUNTS[feature] + 1))
        if got != want:
            missing = sorted(set(want) - set(got))
            extra = sorted(set(got) - set(want))
            errors.append(f"{feature}: id set mismatch missing={missing} extra={extra}")
    return errors


# --------------------------------------------------------------------------
# Manifest validator
# --------------------------------------------------------------------------

MANIFEST_FIELDS = {
    "schema_version", "corpus_revision", "id", "feature", "suite",
    "source_language", "target_language", "difficulty", "tags",
    "source_sentence_count", "proper_noun_occurrence_count",
    "proper_noun_unique_count", "source", "inputs", "variants",
    "expected_routes", "required_metrics", "golden", "human_review",
    "recording", "gaps", "files_sha256",
}
SOURCE_FIELDS = {"kind", "uri", "author", "acquired_at", "license",
                 "attribution", "modified", "rights_files"}
INPUT_FIELDS = {"path", "role", "media_type", "sha256", "provenance"}
GOLDEN_FIELDS = {"content", "layout", "reference_author", "reviewer", "review"}
HUMAN_REVIEW_FIELDS = {"record", "scopes", "status"}
SEGMENT_FIELDS = {"segment_id", "source_text", "translations",
                  "acceptable_notes", "facts", "text_blocks"}
CONTENT_FIELDS = {"segments", "glossary_terms", "web_units", "asr"}
LAYOUT_FIELDS = {"pages", "regions", "subtitle_cues", "subtitle_layouts", "pdf", "web",
                 "tone"}
HEX64 = re.compile(r"^[0-9a-f]{64}$")
BANNED_REFERENCE = re.compile(r"(?i)\b(tts|synthetic|model|judge|llm|gpt|claude|qwen|"
                              r"gemma)\b")


def _load_json(path: Path, errors, label):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        errors.append(f"{label}: file missing")
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        errors.append(f"{label}: not valid UTF-8 JSON ({exc})")
    return None


def _safe_rel(path_str: str) -> bool:
    if not isinstance(path_str, str) or not path_str:
        return False
    if path_str.startswith("/") or path_str.startswith("\\"):
        return False
    return ".." not in Path(path_str).parts


def collect_manifests(root: Path) -> tuple:
    """Return (manifests, errors) and enforce exact directory membership."""
    errors = []
    manifests = {}
    for feature in FEATURES:
        feat_dir = root / feature
        if not feat_dir.is_dir():
            errors.append(f"{feature}: feature directory missing")
            continue
        expected = {f"{feature[:3]}-{n:02d}" for n in range(1, FULL_COUNTS[feature] + 1)}
        for entry in sorted(feat_dir.iterdir()):
            if entry.is_dir():
                if entry.name not in expected:
                    errors.append(f"{feature}/{entry.name}: unexpected sample directory")
        for sid in sorted(expected):
            sample_dir = feat_dir / sid
            manifest_path = sample_dir / "manifest.json"
            if not sample_dir.is_dir():
                errors.append(f"{feature}/{sid}: sample directory missing")
                continue
            manifest = _load_json(manifest_path, errors, f"{feature}/{sid}/manifest.json")
            if manifest is not None:
                manifests.setdefault(feature, []).append(manifest)
    return manifests, errors


def validate_pdf_bytes(path: Path, layout) -> list:
    """Structural checks that do not need a PDF library."""
    errors = []
    data = path.read_bytes()
    if not data.startswith(b"%PDF-1."):
        return [f"{path.parent.parent.name}: not a PDF document"]
    match = re.search(rb"startxref\n(\d+)\n%%EOF", data)
    if not match:
        return [f"{path.parent.parent.name}: missing xref/trailer"]
    xref_at = int(match.group(1))
    if data[xref_at:xref_at + 4] != b"xref":
        return [f"{path.parent.parent.name}: startxref does not point at the table"]
    lines = data[xref_at:].split(b"\n")
    size = int(lines[1].split()[1])
    offsets = [int(line.split()[0]) for line in lines[2:2 + size]]
    for index, offset in enumerate(offsets[1:], 1):
        if not data[offset:].startswith(f"{index} 0 obj".encode()):
            errors.append(f"{path.parent.parent.name}: xref offset {index} is broken")
            break
    pages = len(re.findall(rb"/Type /Page\b", data))
    expected = (layout.get("pdf") or {}).get("page_count")
    if expected is not None and pages != expected:
        errors.append(f"{path.parent.parent.name}: PDF has {pages} pages, layout says {expected}")
    return errors


def png_size(path: Path):
    data = path.read_bytes()[:33]
    if not data.startswith(b"\x89PNG\r\n\x1a\n") or data[12:16] != b"IHDR":
        return None
    return struct.unpack(">II", data[16:24])


def validate_sample(root: Path, feature: str, manifest: dict) -> tuple:
    """Validate one sample. Returns (errors, unverified_gaps)."""
    sid = manifest.get("id", "<no-id>")
    label = f"{feature}/{sid}"
    errors = []
    gaps = []

    def err(message):
        errors.append(f"{label}: {message}")

    if not isinstance(manifest, dict):
        return [f"{label}: manifest is not an object"], []
    unknown = set(manifest) - MANIFEST_FIELDS
    if unknown:
        err(f"unknown manifest fields {sorted(unknown)}")
    if manifest.get("schema_version") != 1:
        err("schema_version must be 1")
    if manifest.get("corpus_revision") != CORPUS_REVISION:
        err("corpus_revision mismatch")
    if manifest.get("feature") != feature:
        err("feature does not match directory")
    if not re.fullmatch(rf"{feature[:3]}-\d{{2}}", str(manifest.get("id", ""))):
        err("id does not match directory")
    if manifest.get("source_language") not in ("ja", "en"):
        err("source_language must be ja or en")
    if manifest.get("target_language") != "zh-Hans":
        err("target_language must be zh-Hans")
    expected_suite = ["core", "full"] if sid in CORE_IDS[feature] else ["full"]
    if manifest.get("suite") != expected_suite:
        err(f"suite {manifest.get('suite')} != frozen membership {expected_suite}")
    if manifest.get("difficulty") not in ("easy", "medium", "hard"):
        err("difficulty must be easy/medium/hard")
    tags = manifest.get("tags")
    if not isinstance(tags, list) or not all(isinstance(t, str) for t in tags):
        err("tags must be a list of strings")
        tags = []
    unknown_tags = set(tags) - TAGS
    if unknown_tags:
        err(f"unknown tags {sorted(unknown_tags)}")
    diff_tags = set(tags) & DIFFICULTY_TAGS
    difficulty = manifest.get("difficulty")
    units = difficulty_units(tags)
    if difficulty == "easy" and units != 1:
        err(f"easy requires exactly one phenomenon, got {units} ({sorted(diff_tags)})")
    elif difficulty == "medium" and units != 2:
        err(f"medium requires exactly two phenomena, got {units} ({sorted(diff_tags)})")
    elif difficulty == "hard" and not (
            units >= 3 or (units >= 2 and (diff_tags | set(tags)) & OBSTACLE_TAGS)):
        err(f"hard requires >=3 phenomena or a layout/audio obstacle, got {units}")
    for group in style_rules(manifest, feature):
        for required in group:
            options = required if isinstance(required, list) else [required]
            if not set(options) & set(tags):
                err(f"missing required coverage tag(s) {options}")

    # Source / rights
    source = manifest.get("source")
    if not isinstance(source, dict):
        err("source object missing")
    else:
        if set(source) - SOURCE_FIELDS:
            err(f"unknown source fields {sorted(set(source) - SOURCE_FIELDS)}")
        if source.get("kind") not in ("original", "licensed", "public_domain"):
            err("source.kind invalid")
        if source.get("license") not in ("CC0-1.0", "CC-BY-4.0", "public-domain"):
            err("source.license not redistributable")
        if not str(source.get("author") or "").strip():
            err("source.author missing")
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", str(source.get("acquired_at", ""))):
            err("source.acquired_at must be YYYY-MM-DD")
        rights_files = source.get("rights_files")
        sample_dir = root / feature / sid
        if not isinstance(rights_files, list) or not rights_files:
            err("source.rights_files missing")
            rights_files = []
        for rel in rights_files:
            if not _safe_rel(rel):
                err(f"rights path unsafe: {rel}")
            elif not (sample_dir / rel).is_file():
                err(f"rights file missing: {rel}")
        declaration = sample_dir / "rights/declaration.txt"
        if declaration.is_file():
            text = declaration.read_text(encoding="utf-8", errors="replace")
            if "CC0-1.0" not in text or "Original work declaration" not in text:
                err("rights declaration does not state CC0-1.0 originality")

    # inputs and hashes
    sample_dir = root / feature / sid
    inputs = manifest.get("inputs")
    if not isinstance(inputs, list):
        err("inputs must be a list")
        inputs = []
    input_paths = set()
    for item in inputs:
        if not isinstance(item, dict):
            err("input entry is not an object")
            continue
        if set(item) - INPUT_FIELDS:
            err(f"unknown input fields {sorted(set(item) - INPUT_FIELDS)}")
        rel = item.get("path")
        if not _safe_rel(rel):
            err(f"input path unsafe: {rel}")
            continue
        input_paths.add(rel)
        if item.get("role") not in INPUT_ROLES:
            err(f"{rel}: invalid role {item.get('role')!r}")
        if str(item.get("provenance", "")) in BANNED_PROVENANCE:
            err(f"{rel}: banned provenance {item.get('provenance')!r}")
        elif item.get("provenance") not in PROVENANCE:
            err(f"{rel}: unknown provenance {item.get('provenance')!r}")
        media = MEDIA_TYPES.get(Path(rel).suffix.lower())
        if media is None:
            err(f"{rel}: unsupported media extension")
        elif item.get("media_type") != media:
            err(f"{rel}: media_type {item.get('media_type')!r} != {media!r}")
        target = sample_dir / rel
        if not target.is_file():
            err(f"asset missing: {rel}")
            continue
        digest = item.get("sha256")
        if not isinstance(digest, str) or not HEX64.fullmatch(digest):
            err(f"{rel}: sha256 must be 64 lowercase hex")
        elif sha256_file(target) != digest:
            err(f"{rel}: sha256 does not match file")

    files_sha = manifest.get("files_sha256")
    if not isinstance(files_sha, dict):
        err("files_sha256 missing")
        files_sha = {}
    on_disk = set()
    for path in sample_dir.rglob("*"):
        if path.is_symlink():
            err(f"symbolic link not allowed: {path.relative_to(sample_dir).as_posix()}")
            continue
        if path.is_file() and path.name != "manifest.json":
            rel = path.relative_to(sample_dir).as_posix()
            on_disk.add(rel)
    unlisted = on_disk - set(files_sha)
    phantom = set(files_sha) - on_disk
    if unlisted:
        err(f"files not covered by files_sha256: {sorted(unlisted)}")
    if phantom:
        err(f"files_sha256 lists missing files: {sorted(phantom)}")
    for rel, digest in files_sha.items():
        if not _safe_rel(rel):
            err(f"hash path unsafe: {rel}")
            continue
        if not isinstance(digest, str) or not HEX64.fullmatch(digest):
            err(f"{rel}: hash must be 64 lowercase hex")
        elif (sample_dir / rel).is_file() and sha256_file(sample_dir / rel) != digest:
            err(f"{rel}: hash does not match file")

    # golden
    golden = manifest.get("golden")
    if not isinstance(golden, dict):
        err("golden object missing")
        golden = {}
    if set(golden) - GOLDEN_FIELDS:
        err(f"unknown golden fields {sorted(set(golden) - GOLDEN_FIELDS)}")
    content = layout = None
    for key in ("content", "layout"):
        rel = golden.get(key)
        if not _safe_rel(rel or ""):
            err(f"golden.{key} path invalid")
            continue
        if rel not in files_sha:
            err(f"golden.{key} not covered by files_sha256")
        data = _load_json(sample_dir / rel, errors, f"{label}/{rel}")
        if key == "content":
            content = data
        else:
            layout = data
    reference_author = str(golden.get("reference_author") or "")
    if not reference_author.strip():
        err("golden.reference_author missing")
    elif BANNED_REFERENCE.search(reference_author):
        err("golden.reference_author names a synthetic or model source")

    human = manifest.get("human_review")
    if not isinstance(human, dict):
        err("human_review object missing")
        human = {}
    if set(human) - HUMAN_REVIEW_FIELDS:
        err(f"unknown human_review fields {sorted(set(human) - HUMAN_REVIEW_FIELDS)}")
    review_rel = human.get("record")
    if review_rel != golden.get("review"):
        err("human_review.record must equal golden.review")
    if human.get("status") not in ("pending", "approved"):
        err("human_review.status must be pending or approved")
    review = None
    if _safe_rel(review_rel or ""):
        review = _load_json(sample_dir / review_rel, errors, f"{label}/{review_rel}")
        gaps.extend(check_review(review, manifest, feature, sid, content, layout, sample_dir))
    else:
        err("human_review.record missing")

    gaps.extend(check_recording(manifest, sample_dir, inputs))

    if content is not None:
        errors.extend(validate_content(sample_dir, manifest, content, layout))
        errors.extend(validate_tag_evidence(manifest, content))
    if layout is not None:
        errors.extend(validate_layout(sample_dir, manifest, layout, content))
        if content is not None:
            errors.extend(validate_type_evidence(sample_dir, manifest, content, layout))
        if feature == "pdf" and (sample_dir / "input/document.pdf").is_file():
            errors.extend(validate_pdf_bytes(sample_dir / "input/document.pdf", layout))
        elif feature == "comic" and (sample_dir / "input/page.png").is_file():
            size = png_size(sample_dir / "input/page.png")
            page = (layout.get("pages") or [{}])[0]
            if size is None:
                errors.append(f"{label}: page.png is not a PNG")
            elif size != (page.get("width_px"), page.get("height_px")):
                errors.append(f"{label}: page.png size {size} != layout "
                              f"{(page.get('width_px'), page.get('height_px'))}")
    gaps.extend(check_sample_gaps(manifest))
    return errors, gaps


def check_review(review, manifest, feature, sid, content, layout, sample_dir) -> list:
    gaps = []
    label = f"{feature}/{sid}"
    if not isinstance(review, dict):
        return [f"NOT VERIFIED: {label}: human review record unreadable"]
    if review.get("sample_id") != sid:
        return [f"NOT VERIFIED: {label}: human review record bound to another sample"]
    checks = review.get("checks")
    if not isinstance(checks, list):
        return [f"NOT VERIFIED: {label}: human review checks missing"]
    scopes = [c.get("scope") for c in checks if isinstance(c, dict)]
    if sorted(scopes) != sorted(REVIEW_SCOPES[feature]):
        gaps.append(f"NOT VERIFIED: {label}: human review scopes incomplete")
    digest = None
    if content is not None and layout is not None:
        digest = golden_digest(dump_json(content), dump_json(layout))
    for check in checks:
        if not isinstance(check, dict):
            continue
        method = check.get("method")
        reviewer = check.get("reviewer")
        if method is not None and method not in REVIEW_METHODS:
            gaps.append(f"E_INPUT {label}: review method {method!r} is not human work")
        if reviewer is not None and (not isinstance(reviewer, str) or BANNED_REFERENCE.search(reviewer)):
            gaps.append(f"E_INPUT {label}: reviewer {reviewer!r} is not a human name")
        if check.get("status") == "approved":
            if method != "human" or not reviewer or not check.get("reviewed_at"):
                gaps.append(f"E_INPUT {label}: approved review lacks human reviewer evidence")
            if digest and check.get("golden_sha256") != digest:
                gaps.append(f"E_INPUT {label}: review is not bound to the frozen golden")
        elif check.get("status") == "pending":
            gaps.append(f"NOT VERIFIED: {label}: human review pending for {check.get('scope')}")
        else:
            gaps.append(f"E_INPUT {label}: review status {check.get('status')!r} invalid")
    return gaps


def check_recording(manifest, sample_dir, inputs) -> list:
    feature = manifest["feature"]
    sid = manifest["id"]
    label = f"{feature}/{sid}"
    tags = set(manifest.get("tags", []))
    gaps = []
    needs_audio = "asr_required" in tags
    recording = manifest.get("recording")
    audio_inputs = [i for i in inputs if isinstance(i, dict) and i.get("role") == "audio"]
    if needs_audio:
        if not isinstance(recording, dict):
            return [f"E_INPUT {label}: ASR sample has no recording record"]
        status = recording.get("status")
        if status == "available":
            if recording.get("synthesis") is not False:
                gaps.append(f"E_INPUT {label}: recording must be declared non-synthetic")
            consent_rel = recording.get("consent_record")
            if not _safe_rel(consent_rel or ""):
                gaps.append(f"E_INPUT {label}: recording consent record missing")
            else:
                consent = _load_json(sample_dir / consent_rel, [], f"{label}/{consent_rel}")
                if not isinstance(consent, dict) or consent.get("redistribution") is not True:
                    gaps.append(f"E_INPUT {label}: recording lacks redistribution consent")
                elif not str(consent.get("consent_statement") or "").strip():
                    gaps.append(f"E_INPUT {label}: recording consent statement empty")
            if not audio_inputs:
                gaps.append(f"E_INPUT {label}: recording marked available but no audio input")
        elif status == "pending_contribution":
            gaps.append(f"NOT VERIFIED: {label}: human recording not available")
            if audio_inputs:
                gaps.append(f"E_INPUT {label}: pending recording must not ship audio")
        else:
            gaps.append(f"E_INPUT {label}: recording status {status!r} invalid")
        if "noisy_audio" in tags:
            noise = sample_dir / "input/noise.json"
            if not noise.is_file():
                gaps.append(f"E_INPUT {label}: noisy sample lacks its noise model")
            else:
                try:
                    spec = json.loads(noise.read_text(encoding="utf-8"))
                except json.JSONDecodeError:
                    spec = None
                if not isinstance(spec, dict) or spec.get("snr_db") != 10 \
                        or not spec.get("clean_source"):
                    gaps.append(f"E_INPUT {label}: noise model must fix 10 dB SNR with clean source")
    elif audio_inputs or (isinstance(recording, dict) and recording.get("status") == "available"):
        gaps.append(f"E_INPUT {label}: non-ASR sample must not declare a recording")
    return gaps


def check_sample_gaps(manifest) -> list:
    out = []
    for gap in manifest.get("gaps") or []:
        if not isinstance(gap, str):
            continue
        if gap.startswith("NOT VERIFIED") or gap.startswith("E_INPUT"):
            out.append(gap)
    return out


def validate_content(sample_dir, manifest, content, layout) -> list:
    label = f"{manifest['feature']}/{manifest['id']}"
    errors = []
    if not isinstance(content, dict):
        return [f"{label}: content.json is not an object"]
    unknown = set(content) - CONTENT_FIELDS
    if unknown:
        errors.append(f"{label}: unknown content fields {sorted(unknown)}")
    segments = content.get("segments")
    if not isinstance(segments, list) or not segments:
        return [f"{label}: content.segments missing"]
    if len(segments) != manifest.get("source_sentence_count"):
        errors.append(f"{label}: source_sentence_count does not match content")
    seen = set()
    for seg in segments:
        if not isinstance(seg, dict):
            errors.append(f"{label}: segment is not an object")
            continue
        unknown = set(seg) - SEGMENT_FIELDS
        if unknown:
            errors.append(f"{label}: unknown segment fields {sorted(unknown)}")
        sid = seg.get("segment_id")
        if not isinstance(sid, str) or not sid:
            errors.append(f"{label}: segment_id missing")
        elif sid in seen:
            errors.append(f"{label}: duplicate segment_id {sid}")
        seen.add(sid)
        source_text = seg.get("source_text")
        if not isinstance(source_text, str) or not source_text.strip():
            errors.append(f"{label}/{sid}: source_text empty")
        targets = seg.get("translations")
        if not isinstance(targets, list) or not targets \
                or not all(isinstance(t, str) and t.strip() for t in targets):
            errors.append(f"{label}/{sid}: translations must be non-empty strings")
        for block in seg.get("text_blocks") or []:
            if not isinstance(block, dict) or block.get("reading_order") is None:
                errors.append(f"{label}/{sid}: text_block lacks reading_order")
            if block.get("source_text") != source_text:
                errors.append(f"{label}/{sid}: text_block source_text mismatch")
    terms = content.get("glossary_terms", [])
    if not isinstance(terms, list):
        errors.append(f"{label}: glossary_terms must be a list")
        terms = []
    term_ids = set()
    for term in terms:
        if not isinstance(term, dict) or set(term) != {
                "term_id", "source", "preferred_target", "allowed_targets", "notes"}:
            errors.append(f"{label}: glossary term shape invalid")
            continue
        if term["term_id"] in term_ids:
            errors.append(f"{label}: duplicate glossary term {term['term_id']}")
        term_ids.add(term["term_id"])
        if not str(term["source"]).strip() or not str(term["preferred_target"]).strip():
            errors.append(f"{label}: glossary term {term['term_id']} empty")
    # Manifest counts must be recomputable from human-annotated glossary terms.
    occurrences = proper_noun_occurrences(content)
    uniques = proper_noun_uniques(content)
    if manifest.get("proper_noun_occurrence_count") != occurrences:
        errors.append(f"{label}: proper_noun_occurrence_count not recomputable")
    if manifest.get("proper_noun_unique_count") != uniques:
        errors.append(f"{label}: proper_noun_unique_count not recomputable")
    features = manifest["feature"]
    if features == "web":
        units = content.get("web_units")
        if not isinstance(units, list):
            errors.append(f"{label}: web_units missing")
        else:
            body_chars = sum(len(re.sub(r"\s+", "", u.get("source_text", "")))
                             for u in units if u.get("label") == "body")
            if not 800 <= body_chars <= 2000:
                errors.append(f"{label}: body text is {body_chars} chars, needs 800-2000")
            if [u.get("ordinal") for u in units] != list(range(len(units))):
                errors.append(f"{label}: web unit ordinals not contiguous")
            if any(u.get("label") not in ("body", "boilerplate") for u in units):
                errors.append(f"{label}: web unit label must be body/boilerplate")
    if features == "subtitle":
        asr = content.get("asr")
        cues = [s for s in segments]
        if "asr_required" in set(manifest.get("tags", [])):
            if not isinstance(asr, dict):
                errors.append(f"{label}: ASR sample lacks asr projection")
            else:
                intervals = asr.get("speech_intervals_ms") or []
                if not intervals:
                    errors.append(f"{label}: ASR sample lacks speech intervals")
                gaps = [(intervals[i][1], intervals[i + 1][0]) for i in range(len(intervals) - 1)]
                if not any(b - a >= 2000 for a, b in gaps):
                    errors.append(f"{label}: ASR sample needs a >=2s silence/music interval")
                if asr.get("transcript") != " ".join(s.get("source_text", "") for s in cues):
                    errors.append(f"{label}: ASR transcript does not match segments")
        else:
            if asr is not None:
                errors.append(f"{label}: human-subtitle sample must not carry ASR output")
    if features in ("comic", "pdf"):
        blocks = [b for s in segments for b in (s.get("text_blocks") or [])]
        if features == "comic" and len(blocks) < 4:
            errors.append(f"{label}: comic page needs >=4 text blocks")
        if features == "pdf" and len(blocks) < 10:
            errors.append(f"{label}: pdf needs >=10 text blocks")
        block_ids = [b.get("block_id") for b in blocks]
        if len(set(block_ids)) != len(block_ids):
            errors.append(f"{label}: duplicate text block ids")
    return errors


def validate_layout(sample_dir, manifest, layout, content) -> list:
    label = f"{manifest['feature']}/{manifest['id']}"
    errors = []
    if not isinstance(layout, dict):
        return [f"{label}: layout.json is not an object"]
    unknown = set(layout) - LAYOUT_FIELDS
    if unknown:
        errors.append(f"{label}: unknown layout fields {sorted(unknown)}")
    feature = manifest["feature"]
    if feature == "subtitle":
        cues = layout.get("subtitle_cues")
        if not isinstance(cues, list):
            return [f"{label}: subtitle_cues missing"]
        if not 8 <= len(cues) <= 25:
            errors.append(f"{label}: needs 8-25 cues, got {len(cues)}")
        last_end = 0
        prev_end = None
        for cue in cues:
            if not isinstance(cue, dict):
                errors.append(f"{label}: cue is not an object")
                continue
            start, end = cue.get("start_ms"), cue.get("end_ms")
            if not isinstance(start, int) or not isinstance(end, int) or not 0 <= start < end:
                errors.append(f"{label}/{cue.get('cue_id')}: cue timing invalid")
                continue
            if prev_end is not None and start - prev_end < 80:
                errors.append(f"{label}/{cue.get('cue_id')}: gap below 80 ms")
            prev_end = end
            last_end = max(last_end, end)
            lo, hi = cue.get("allowed_start_ms") or [None, None]
            if not (isinstance(lo, int) and lo <= start <= hi):
                errors.append(f"{label}/{cue.get('cue_id')}: start outside golden window")
            lo, hi = cue.get("allowed_end_ms") or [None, None]
            if not (isinstance(lo, int) and lo <= end <= hi):
                errors.append(f"{label}/{cue.get('cue_id')}: end outside golden window")
        if not 30000 <= last_end <= 90000:
            errors.append(f"{label}: clip duration {last_end} ms outside 30-90 s")
        layouts = layout.get("subtitle_layouts")
        if not isinstance(layouts, dict) or set(layouts) != {"monolingual", "bilingual"}:
            errors.append(f"{label}: monolingual and bilingual layout golden required")
        else:
            for kind in ("monolingual", "bilingual"):
                if len(layouts[kind]) != len(cues):
                    errors.append(f"{label}: {kind} layout does not cover every cue")
        if content:
            source_by_seg = {s["segment_id"]: s["source_text"] for s in content["segments"]}
            for cue in cues:
                if source_by_seg.get(cue.get("segment_id")) != cue.get("source_text"):
                    errors.append(f"{label}/{cue.get('cue_id')}: cue source does not match segment")
    elif feature in ("comic", "pdf"):
        regions = layout.get("regions")
        if not isinstance(regions, list) or not regions:
            return [f"{label}: regions missing"]
        blocks = [b for s in (content or {}).get("segments", [])
                  for b in (s.get("text_blocks") or [])]
        block_ids = [b["block_id"] for b in blocks]
        if sorted(r.get("block_id") for r in regions) != sorted(block_ids):
            errors.append(f"{label}: regions do not cover every text block exactly once")
        orders = [r.get("reading_order") for r in regions]
        if sorted(orders) != list(range(len(orders))):
            errors.append(f"{label}: reading_order not contiguous")
        if feature == "comic":
            if not 14 <= min(r.get("min_font_px", 0) for r in regions):
                errors.append(f"{label}: comic min_font_px below 14")
            if any(r.get("text_polygon_px") is None or len(r.get("text_polygon_px")) != 8
                   for r in regions):
                errors.append(f"{label}: comic region polygon must be 8 coordinates")
        else:
            pdf = layout.get("pdf") or {}
            if pdf.get("page_count") != len(layout.get("pages") or []):
                errors.append(f"{label}: pdf page_count mismatch")
            if regions and any(r.get("min_font_px", 0) < 27 for r in regions):
                errors.append(f"{label}: pdf min_font_px below 27 (9pt at 216 dpi)")
    return errors


def rights_registry_documents(spec) -> dict:
    """Deterministic corpus-level rights evidence, regenerated with every build."""
    recordings = []
    for sample in spec:
        recording = sample.get("recording")
        if not recording:
            continue
        recordings.append({
            "sample_id": sample["id"],
            "feature": sample["feature"],
            "status": recording["status"],
            "contributor": recording.get("contributor"),
            "consent_statement": None,
            "redistribution": None,
            "recorded_at": None,
            "synthesis_permitted": False,
            "required_before_use": (
                "a signed statement from the speaker allowing redistribution of the "
                "real recording inside the evaluation corpus; synthetic or TTS audio "
                "does not satisfy this requirement"),
        })
    licenses = {
        "schema_version": 1,
        "licenses": [
            {
                "id": "CC0-1.0",
                "uri": "https://creativecommons.org/publicdomain/zero/1.0/",
                "applies_to": [
                    "original text, subtitle files, HTML pages, PDFs, comic page "
                    "geometry and reference translations authored for this corpus",
                ],
                "redistribution_allowed": True,
                "modification_allowed": True,
                "translation_allowed": True,
            },
        ],
        "forbidden": [
            "all rights reserved", "research only", "no derivatives",
            "non-commercial", "unknown provenance", "personal use only",
        ],
        "operator_signoff": "pending_operator_signoff",
        "operator_gap": (
            "NOT VERIFIED: CC0 dedication operator signoff pending; the fixture "
            "generator cannot dedicate copyright on the operator's behalf"),
    }
    manual = (
        "# 语料权利证据\n\n"
        "本目录是 T26 冻结语料的语料级权利记录，逐样本证据在 "
        "`eval/corpus/<feature>/<id>/rights/`。\n\n"
        "- 文本、字幕、网页、PDF、漫画版面几何与参考译文由本仓库原创，按 CC0-1.0 奉献，"
        "许可证原文见 CC0-1.0.txt 指向的官方地址。\n"
        "- 真人录音尚不存在。`recordings.json` 为每个 ASR 样本记录所需同意书与再分发条件；"
        "在贡献者签署前，样本只以 E_REVIEW_REQUIRED 的形式暴露缺口，不会被当作已通过。\n"
        "- 禁止 TTS、声音克隆或合成音频冒充真人录音；`synthesis_permitted` 恒为 false。\n"
        "- 不接受 all rights reserved、仅研究、禁止衍生、来源不明或仅限个人下载的材料；"
        "CC-BY 需附署名与修改说明，公有领域需注明来源地区与依据。\n"
    )
    return {
        "CC0-1.0.txt": CC0_NOTICE.encode("utf-8"),
        "licenses.json": dump_json(licenses),
        "recordings.json": dump_json({"schema_version": 1, "recordings": recordings}),
        "README.md": manual.encode("utf-8"),
    }


def write_rights(root: Path, spec) -> None:
    root.mkdir(parents=True, exist_ok=True)
    for name, data in rights_registry_documents(spec).items():
        write_bytes(root / name, data)


def validate_rights_registry(rights: Path, manifests) -> list:
    errors = []
    for name in ("CC0-1.0.txt", "licenses.json", "recordings.json", "README.md"):
        if not (rights / name).is_file():
            errors.append(f"eval/rights/{name}: rights record missing")
    if errors:
        return errors
    licenses = _load_json(rights / "licenses.json", errors, "eval/rights/licenses.json")
    if isinstance(licenses, dict):
        ids = {entry.get("id") for entry in licenses.get("licenses", [])
               if isinstance(entry, dict)}
        if "CC0-1.0" not in ids:
            errors.append("eval/rights/licenses.json: CC0-1.0 entry missing")
        if not licenses.get("forbidden"):
            errors.append("eval/rights/licenses.json: forbidden license list missing")
    registry = _load_json(rights / "recordings.json", errors, "eval/rights/recordings.json")
    if not isinstance(registry, dict) or not isinstance(registry.get("recordings"), list):
        return errors
    entries = {}
    for entry in registry["recordings"]:
        if not isinstance(entry, dict) or not isinstance(entry.get("sample_id"), str):
            errors.append("eval/rights/recordings.json: malformed entry")
            continue
        entries[entry["sample_id"]] = entry
    asr_ids = set()
    for feature in FEATURES:
        for manifest in manifests.get(feature, []):
            if not isinstance(manifest, dict):
                continue
            if "asr_required" not in set(manifest.get("tags") or []):
                continue
            sid = manifest.get("id")
            asr_ids.add(sid)
            entry = entries.get(sid)
            if entry is None:
                errors.append(f"eval/rights/recordings.json: no consent record for {sid}")
                continue
            status = (manifest.get("recording") or {}).get("status")
            if entry.get("status") != status:
                errors.append(f"eval/rights/recordings.json: {sid} status disagrees with manifest")
            if entry.get("synthesis_permitted") is not False:
                errors.append(f"eval/rights/recordings.json: {sid} must forbid synthetic audio")
            if status == "pending_contribution":
                if entry.get("contributor") is not None or entry.get("consent_statement") is not None:
                    errors.append(f"eval/rights/recordings.json: {sid} pending entry claims consent")
                if not str(entry.get("required_before_use") or "").strip():
                    errors.append(f"eval/rights/recordings.json: {sid} lacks required consent terms")
            else:
                if not str(entry.get("contributor") or "").strip():
                    errors.append(f"eval/rights/recordings.json: {sid} contributor missing")
                if not str(entry.get("consent_statement") or "").strip():
                    errors.append(f"eval/rights/recordings.json: {sid} consent statement missing")
                if entry.get("redistribution") is not True:
                    errors.append(f"eval/rights/recordings.json: {sid} redistribution not granted")
                if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", str(entry.get("recorded_at", ""))):
                    errors.append(f"eval/rights/recordings.json: {sid} recorded_at invalid")
    for sid in set(entries) - asr_ids:
        errors.append(f"eval/rights/recordings.json: unexpected recording entry {sid}")
    return errors


def validate_corpus(root: Path, rights_root: Path = None) -> tuple:
    """Return (e_input_errors, unverified_gaps, manifests)."""
    if rights_root is None:
        candidate = root.parent / "rights"
        rights_root = candidate if candidate.is_dir() else RIGHTS_ROOT
    manifests, errors = collect_manifests(root)
    gaps = []
    for feature in FEATURES:
        for manifest in manifests.get(feature, []):
            sample_errors, sample_gaps = validate_sample(root, feature, manifest)
            errors.extend(sample_errors)
            for gap in sample_gaps:
                if gap.startswith("E_INPUT"):
                    errors.append(gap[len("E_INPUT "):].strip())
                else:
                    gaps.append(gap)
    errors.extend(validate_rights_registry(rights_root, manifests))
    if errors:
        return errors, gaps, manifests
    errors.extend(check_quotas(manifests))
    return errors, gaps, manifests


def check_quotas(manifests) -> list:
    errors = []
    full_total = 0
    core_total = 0
    langs = {}
    for feature in FEATURES:
        items = manifests.get(feature, [])
        if len(items) != FULL_COUNTS[feature]:
            errors.append(f"{feature}: full membership {len(items)} != {FULL_COUNTS[feature]}")
            continue
        full_total += len(items)
        core = [m for m in items if "core" in m["suite"]]
        core_total += len(core)
        if sorted(m["id"] for m in core) != sorted(CORE_IDS[feature]):
            errors.append(f"{feature}: core membership does not match #17")
        diff = {"easy": 0, "medium": 0, "hard": 0}
        for m in items:
            diff[m["difficulty"]] += 1
            langs[m["source_language"]] = langs.get(m["source_language"], 0) + 1
            tags = set(m["tags"])
            for tag in tags:
                if BANNED_REFERENCE.search(tag):
                    errors.append(f"{m['id']}: banned tag source")
            if "high_name_density" in tags:
                occ = m["proper_noun_occurrence_count"]
                uniq = m["proper_noun_unique_count"]
                if m["source_sentence_count"] == 0 or occ / m["source_sentence_count"] < 0.5 \
                        or uniq < 3:
                    errors.append(f"{m['id']}: high_name_density arithmetic fails")
        for level, count in DIFFICULTY_QUOTA[feature].items():
            if diff[level] != count:
                errors.append(f"{feature}: difficulty {level} {diff[level]} != {count}")
        if sum(1 for m in items if "high_name_density" in m["tags"]) < HND_MIN[feature]:
            errors.append(f"{feature}: high_name_density quota below {HND_MIN[feature]}")
        if sum(1 for m in items if "long_sentence" in m["tags"]) < LONG_MIN[feature]:
            errors.append(f"{feature}: long_sentence quota below {LONG_MIN[feature]}")
        if sum(1 for m in items if "number_unit" in m["tags"]) < NUMBER_MIN[feature]:
            errors.append(f"{feature}: number_unit quota below {NUMBER_MIN[feature]}")
        if sum(1 for m in items if m["proper_noun_unique_count"] == 0) < 1:
            errors.append(f"{feature}: needs at least one sample without proper nouns")
        if feature in ("subtitle", "comic"):
            for phenomenon, minimum in JA_PHENOMENA_MIN.items():
                count = sum(1 for m in items
                            if m["source_language"] == "ja" and phenomenon in m["tags"])
                if count < minimum:
                    errors.append(f"{feature}: ja {phenomenon} count {count} < {minimum}")
        if feature == "subtitle":
            for m in items:
                tags = set(m["tags"])
                if "asr_required" in tags and any(
                        i["role"] == "subtitles" for i in m["inputs"]):
                    errors.append(f"{m['id']}: ASR sample must not ship a subtitle file")
                if "human_subtitles" in tags and not any(
                        i["role"] == "subtitles" for i in m["inputs"]):
                    errors.append(f"{m['id']}: human subtitle sample lacks subtitle input")
            if sum(1 for m in items
                   if m["source_language"] == "ja" and "clean_audio" in m["tags"]) < 2:
                errors.append("subtitle: clean ja ASR below 2")
            if sum(1 for m in items
                   if m["source_language"] == "ja" and "noisy_audio" in m["tags"]) < 2:
                errors.append("subtitle: noisy ja ASR below 2")
            formats = {Path(i["path"]).suffix.lower() for m in items if "core" in m["suite"]
                       for i in m["inputs"] if i["role"] == "subtitles"}
            if len(formats) < 2:
                errors.append("subtitle: core samples need at least two subtitle formats")
        if feature == "comic":
            bubble = [m for m in items if "solid_bubble" in m["tags"]]
            textured = [m for m in items
                        if {"screentone", "gradient", "line_art"} & set(m["tags"])]
            if len(bubble) < 10 or len(textured) < 10:
                errors.append("comic: bubble background coverage incomplete")
        if feature == "web":
            if sum(1 for m in items if "js_rendered" in m["tags"]) != 2:
                errors.append("web: js_rendered count != 2")
            if sum(1 for m in items if "mixed_media_table" in m["tags"]) != 2:
                errors.append("web: mixed_media_table count != 2")
        if feature == "pdf":
            for tag, minimum in (("vertical", 2), ("two_column", 2), ("table", 2),
                                 ("footnote_formula", 2)):
                if sum(1 for m in items if tag in m["tags"]) < minimum:
                    errors.append(f"pdf: {tag} count below {minimum}")
    if full_total != 60:
        errors.append(f"full total {full_total} != 60")
    if core_total != 40:
        errors.append(f"core total {core_total} != 40")
    if langs.get("ja") != 42:
        errors.append(f"full ja samples {langs.get('ja')} != 42")
    core_ja = sum(1 for feature in FEATURES
                  for m in manifests.get(feature, [])
                  if "core" in m["suite"] and m["source_language"] == "ja")
    if core_ja != 30:
        errors.append(f"core ja samples {core_ja} != 30")
    return errors


def validate_tag_evidence(manifest, content) -> list:
    """Computable phenomenon tags must be backed by the frozen content."""
    label = f"{manifest['feature']}/{manifest['id']}"
    errors = []
    tags = set(manifest.get("tags", []))
    sources = [s.get("source_text", "") for s in content.get("segments", [])]
    if "long_sentence" in tags:
        if manifest["source_language"] == "ja":
            ok = any(len(re.sub(r"\s+", "", s)) >= 60 for s in sources)
        else:
            ok = any(len(s.split()) >= 35 for s in sources)
        if not ok:
            errors.append(f"{label}: long_sentence tag without a qualifying source sentence")
    if "number_unit" in tags:
        number = re.compile(r"[0-9０-９一二三四五六七八九十百千万億]|"
                            r"\b(one|two|three|four|five|six|seven|eight|nine|ten|"
                            r"eleven|twelve|twenty|thirty|forty|fifty|hundred|thousand)\b",
                            re.IGNORECASE)
        if not any(number.search(s) for s in sources):
            errors.append(f"{label}: number_unit tag without a number in the source")
    if "high_name_density" in tags:
        for term in proper_noun_terms(content):
            count = sum(s.count(term["source"]) for s in sources)
            if count < 2:
                errors.append(f"{label}: proper noun {term['source']} appears {count} times")
    return errors


def _region_x_centers(regions) -> list:
    """Center x of every region polygon, used to detect column splits."""
    out = []
    for region in regions:
        poly = region.get("text_polygon_px")
        if isinstance(poly, list) and len(poly) == 8:
            out.append(round((poly[0] + poly[2]) / 2))
    return out


def validate_type_evidence(sample_dir, manifest, content, layout) -> list:
    """Bind every layout/type tag to the artifact that renders it.

    Quota checks only counted tags; this makes the tag honest by requiring the
    matching geometry, direction, tone or DOM to exist in the frozen artifacts.
    Human review and recordings stay declared gaps and are not checked here.
    """
    label = f"{manifest['feature']}/{manifest['id']}"
    feature = manifest["feature"]
    tags = set(manifest.get("tags", []))
    errors = []
    regions = (layout or {}).get("regions") or []
    directions = [r.get("direction") for r in regions]

    if feature == "pdf":
        if "vertical" in tags and not any(d == "vertical" for d in directions):
            errors.append(f"{label}: vertical tag but no region has vertical direction")
        if "vertical" not in tags and any(d == "vertical" for d in directions):
            errors.append(f"{label}: vertical region direction without vertical tag")
        if "two_column" in tags and len(set(_region_x_centers(regions))) < 2:
            errors.append(f"{label}: two_column tag but regions share one x column")
        if "table" in tags:
            ys = set()
            for region in regions:
                poly = region.get("text_polygon_px")
                if isinstance(poly, list) and len(poly) == 8:
                    ys.add(round((poly[1] + poly[5]) / 2))
            if len(set(_region_x_centers(regions))) < 2 or len(ys) < 2:
                errors.append(f"{label}: table tag but regions do not form a grid")
        if "footnote_formula" in tags:
            sources = [s.get("source_text", "") for s in content.get("segments", [])]
            joined = "\n".join(sources)
            if not re.search(r"(?i)footnote|脚注", joined) and \
                    not re.search(r"(?i)formula|公式|=", joined):
                errors.append(f"{label}: footnote_formula tag without footnote or formula text")
    elif feature == "comic":
        if "vertical" in tags and not all(d == "vertical" for d in directions):
            errors.append(f"{label}: vertical tag but regions are not all vertical")
        if "horizontal" in tags and not all(d == "horizontal" for d in directions):
            errors.append(f"{label}: horizontal tag but regions are not all horizontal")
        if "mixed_orientation" in tags and not (
                "vertical" in directions and "horizontal" in directions):
            errors.append(f"{label}: mixed_orientation tag without a direction mix")
        if "rtl_order" in tags:
            ordered = sorted(regions, key=lambda r: r.get("reading_order", 0))
            xs = []
            for region in ordered:
                poly = region.get("text_polygon_px")
                xs.append(poly[0] if isinstance(poly, list) and len(poly) == 8 else 0)
            if any(xs[i] < xs[i + 1] for i in range(len(xs) - 1)):
                errors.append(f"{label}: rtl_order tag but reading order runs left-to-right")
        tones = {"solid_bubble": "solid", "screentone": "screentone",
                 "gradient": "gradient", "line_art": "line_art"}
        for tag, tone in tones.items():
            if tag in tags and (layout or {}).get("tone") != tone:
                errors.append(f"{label}: {tag} tag but layout tone is "
                              f"{(layout or {}).get('tone')!r}")
    elif feature == "web":
        if "mixed_media_table" in tags:
            html = (sample_dir / "input/page.html").read_text(encoding="utf-8",
                                                              errors="replace")
            if not re.search(r"<table", html):
                errors.append(f"{label}: mixed_media_table tag but HTML has no table")
            if not re.search(r"<ul[ >]|<li[ >]", html):
                errors.append(f"{label}: mixed_media_table tag but HTML has no list")
            if not re.search(r"<img[ >]", html):
                errors.append(f"{label}: mixed_media_table tag but HTML has no image")
    return errors


# --------------------------------------------------------------------------
# Rebuild comparison, fingerprint and CLI
# --------------------------------------------------------------------------

def corpus_fingerprint(root: Path) -> str:
    lines = []
    for feature in FEATURES:
        feat_dir = root / feature
        if not feat_dir.is_dir():
            continue
        for sample_dir in sorted(p for p in feat_dir.iterdir() if p.is_dir()):
            manifest = sample_dir / "manifest.json"
            if manifest.is_file():
                lines.append(f"{feature}/{sample_dir.name}/{sha256_file(manifest)}")
    return sha256_bytes("\n".join(lines).encode("utf-8"))


def build_all(spec, root: Path, rights_root: Path = None) -> list:
    global CORPUS_ROOT
    previous = CORPUS_ROOT
    CORPUS_ROOT = root
    try:
        manifests = []
        for sample in spec:
            sample = dict(sample)
            manifests.append(build_sample(sample))
        if rights_root is not None:
            write_rights(rights_root, spec)
        return manifests
    finally:
        CORPUS_ROOT = previous


def tree_files(root: Path) -> dict:
    return {p.relative_to(root).as_posix(): sha256_file(p)
            for p in sorted(root.rglob("*")) if p.is_file()}


def compare_trees(committed: Path, rebuilt: Path) -> list:
    a = tree_files(committed)
    b = tree_files(rebuilt)
    diffs = []
    for rel in sorted(set(a) - set(b)):
        diffs.append(f"missing after rebuild: {rel}")
    for rel in sorted(set(b) - set(a)):
        diffs.append(f"not committed: {rel}")
    for rel in sorted(set(a) & set(b)):
        if a[rel] != b[rel]:
            diffs.append(f"content differs: {rel}")
    return diffs


def main(argv) -> int:
    verify = "--verify" in argv
    validate_only = "--validate-only" in argv
    write = not verify and not validate_only
    require_reviewed = "--require-reviewed" in argv
    print_fingerprint = "--print-fingerprint" in argv

    spec = all_samples()
    spec_errors = check_spec(spec)
    if spec_errors:
        print(json.dumps({"status": "error", "code": "E_INPUT",
                          "errors": spec_errors}, ensure_ascii=False, indent=2))
        return 2

    if write:
        build_all(spec, CORPUS_ROOT, RIGHTS_ROOT)

    if verify:
        if not CORPUS_ROOT.is_dir():
            print(json.dumps({"status": "error", "code": "E_INPUT",
                              "errors": ["eval/corpus is absent"]}))
            return 2
        with tempfile.TemporaryDirectory() as tmp:
            rebuilt = Path(tmp) / "corpus"
            rebuilt_rights = Path(tmp) / "rights"
            build_all(spec, rebuilt, rebuilt_rights)
            diffs = compare_trees(CORPUS_ROOT, rebuilt)
            diffs.extend(f"eval/rights/{d}" for d in
                         compare_trees(RIGHTS_ROOT, rebuilt_rights))
        if diffs:
            print(json.dumps({"status": "error", "code": "E_INPUT",
                              "errors": diffs}, ensure_ascii=False, indent=2))
            return 2

    errors, gaps, manifests = validate_corpus(CORPUS_ROOT)
    try:
        licenses = json.loads((RIGHTS_ROOT / "licenses.json").read_text(encoding="utf-8"))
        if licenses.get("operator_signoff") != "signed" and licenses.get("operator_gap"):
            gaps.append(licenses["operator_gap"])
    except (OSError, json.JSONDecodeError):
        pass
    result = {
        "corpus_revision": CORPUS_REVISION,
        "corpus_sha256": corpus_fingerprint(CORPUS_ROOT),
        "counts": {
            "full": sum(1 for feature in FEATURES for m in manifests.get(feature, [])
                        if "full" in m["suite"]),
            "core": sum(1 for feature in FEATURES for m in manifests.get(feature, [])
                        if "core" in m["suite"]),
        },
    }
    if errors:
        result.update({"status": "error", "code": "E_INPUT", "errors": errors})
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 2
    result["status"] = "ok"
    result["unverified"] = gaps
    if print_fingerprint:
        print(result["corpus_sha256"])
    if require_reviewed and gaps:
        reviewed = dict(result)
        reviewed.pop("status", None)
        reviewed.update({
            "status": "review_required",
            "code": "E_REVIEW_REQUIRED",
            "pending_count": len(gaps),
            "pending": gaps,
        })
        print(json.dumps(reviewed, ensure_ascii=False, indent=2))
        return 4
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
