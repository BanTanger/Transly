"""32x8 difference hash for burned-in subtitle frame dedup.

The region is downscaled to 32x8 grayscale and each pixel is compared to its
right neighbour (wrapping at the row edge), yielding exactly 256 bits. The
batch deduplicator tolerates ``MAX_SKIP_HAMMING`` bits of jitter. Live OCR
compares hashes for equality because even one word can change just two bits.
The hash operates on integer rows so the core needs no imaging runtime.
"""

from __future__ import annotations

from collections.abc import Sequence

__all__ = [
    "DHASH_COLUMNS",
    "DHASH_ROWS",
    "MAX_SKIP_HAMMING",
    "difference_hash",
    "hamming_distance",
]

DHASH_COLUMNS = 32
DHASH_ROWS = 8

MAX_SKIP_HAMMING = 3


def difference_hash(gray: Sequence[Sequence[int]]) -> int:
    """Compute the 256-bit difference hash of a 32x8 grayscale image.

    ``gray`` is eight rows of 32 luminance values (0-255). Each pixel is
    compared to its right neighbour; the last column wraps to the first so the
    result is exactly ``DHASH_ROWS * DHASH_COLUMNS`` (256) bits.
    """

    bits = 0
    index = 0
    for row in gray:
        if len(row) != DHASH_COLUMNS:
            raise ValueError(f"dhash row must have {DHASH_COLUMNS} values")
        for column in range(DHASH_COLUMNS):
            if row[column] < row[(column + 1) % DHASH_COLUMNS]:
                bits |= 1 << index
            index += 1
    if index != DHASH_ROWS * DHASH_COLUMNS:
        raise ValueError(f"dhash input must have {DHASH_ROWS} rows")
    return bits


def hamming_distance(left: int, right: int) -> int:
    """Number of differing bits between two difference hashes."""

    return (left ^ right).bit_count()
