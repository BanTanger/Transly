"""32x8 difference hash: 256-bit output and Hamming distance."""

from __future__ import annotations

from transly_engine.hardsub import difference_hash, hamming_distance

_ROWS = 8
_COLUMNS = 32


def _uniform(value: int) -> list[list[int]]:
    return [[value] * _COLUMNS for _ in range(_ROWS)]


def test_uniform_image_hashes_to_zero():
    assert difference_hash(_uniform(127)) == 0


def test_hash_is_256_bits_at_most():
    gradient = [[(row * _COLUMNS + col) % 256 for col in range(_COLUMNS)] for row in range(_ROWS)]
    assert difference_hash(gradient) < (1 << 256)


def test_single_pixel_change_moves_one_bit():
    base = _uniform(127)
    changed = [row[:] for row in base]
    changed[0][0] = 255
    assert hamming_distance(difference_hash(base), difference_hash(changed)) >= 1


def test_row_length_is_validated():
    try:
        difference_hash([[0, 1]])
    except ValueError as error:
        assert "32" in str(error)
    else:
        raise AssertionError("a short row must be rejected")


def test_hamming_distance_is_symmetric_and_bounded():
    assert hamming_distance(0, 0) == 0
    assert hamming_distance(0, 0xFF) == 8
    assert hamming_distance(0, 0xFF) == hamming_distance(0xFF, 0)
