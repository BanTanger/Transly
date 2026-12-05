"""PTS sampling schedule and difference-hash dedup."""

from __future__ import annotations

from transly_engine.hardsub import SampledFrame, dedupe_frames, sample_schedule


def test_schedule_is_pts_based_and_ascending():
    samples = sample_schedule(10_000)
    assert samples == sorted(samples)
    assert samples[0] >= 0
    assert samples[-1] < 10_000


def test_schedule_targets_two_per_second():
    samples = sample_schedule(10_000)
    # 10 seconds at 2 fps is 20 samples, one every 500 ms.
    assert len(samples) == 20
    assert samples[1] - samples[0] == 500


def test_empty_duration_has_no_samples():
    assert sample_schedule(0) == []
    assert sample_schedule(-5) == []


def test_first_frame_is_always_kept():
    frames = [SampledFrame(500, 0b1010), SampledFrame(1000, 0b1010)]
    kept = dedupe_frames(frames)
    # The second frame is identical, so only the first is kept.
    assert [frame.pts_ms for frame in kept] == [500]


def test_near_identical_frame_is_skipped():
    frames = [
        SampledFrame(500, 0b0),
        SampledFrame(1000, 0b1),  # hamming 1, within 3 -> skipped
        SampledFrame(1500, 0b1111),  # hamming 4 -> kept
    ]
    kept = dedupe_frames(frames)
    assert [frame.pts_ms for frame in kept] == [500, 1500]


def test_fade_accumulates_until_a_real_change():
    # Each frame is a little closer to fully-on; only once it differs from the
    # last kept frame by more than the threshold does a new frame survive.
    hashes = [0b0, 0b1, 0b11, 0b111, 0b1111]
    frames = [SampledFrame(pts, h) for pts, h in zip(range(500, 3000, 500), hashes)]
    kept = dedupe_frames(frames)
    assert [frame.pts_ms for frame in kept] == [500, 2500]
