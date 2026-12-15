
from __future__ import annotations

from typing import Any

from transly_engine.ocr import ModelAssets, OcrError
from transly_engine.ocr.recognize import (
    _import, _rec_alphabet, _rec_decode, _rec_metadata, _rec_preprocess,
)

from .region import Region
from .sampling import SampledFrame


class SubtitleReader:
    def __init__(self, assets: ModelAssets) -> None:
        assets.require_rapid_ocr()
        self.np = _import("numpy")
        ort = _import("onnxruntime")
        directory = assets.files_dir(assets.rapid_ocr)
        options = ort.SessionOptions()
        options.intra_op_num_threads = 2
        try:
            self.detector, self.recognizer = (
                ort.InferenceSession(
                    str(directory / part / "inference.onnx"), options,
                    providers=["CPUExecutionProvider"],
                ) for part in ("det", "rec")
            )
        except Exception as error:
            raise OcrError("subtitle models cannot be loaded") from error
        self.alphabet = _rec_alphabet(_rec_metadata(self.recognizer), directory)

    @staticmethod
    def _run(session: Any, tensor: Any) -> Any:
        try:
            return session.run(None, {session.get_inputs()[0].name: tensor})[0]
        except Exception as error:
            raise OcrError("subtitle inference failed") from error

    def read(self, image: Any, region: Region, frame: SampledFrame) -> SampledFrame:
        np = self.np
        width, height = image.size
        size = tuple(max(32, round(n / 32) * 32) for n in image.size)
        pixels = np.asarray(image.resize(size), dtype=np.float32)[:, :, None] / 255
        tensor = (pixels - np.array([0.485, 0.456, 0.406], dtype=np.float32))
        tensor /= np.array([0.229, 0.224, 0.225], dtype=np.float32)
        mask = self._run(self.detector, tensor.transpose(2, 0, 1)[None])[0, 0] > 0.3
        rows = np.flatnonzero(mask.sum(axis=1) >= 3)
        lines = []
        for run in np.split(rows, np.flatnonzero(np.diff(rows) > 2) + 1):
            if len(run) < 3:
                continue
            columns = np.flatnonzero(mask[run].any(axis=0))
            left, right = columns[0] / mask.shape[1], (columns[-1] + 1) / mask.shape[1]
            top, bottom = run[0] / mask.shape[0], (run[-1] + 1) / mask.shape[0]
            pad = (bottom - top) * height * 0.45
            box = (max(0, left * width - pad), max(0, top * height - pad),
                   min(width, right * width + pad), min(height, bottom * height + pad))
            crop = image.crop(box)
            if not crop.width or not crop.height:
                continue
            result = self._run(self.recognizer, _rec_preprocess(np, crop))
            text, confidence = _rec_decode(np, result, self.alphabet)
            if text:
                lines.append((text, confidence, left, top, right, bottom))
        if not lines:
            return SampledFrame(frame.pts_ms, frame.dhash, "", 0.0)
        return SampledFrame(
            frame.pts_ms, frame.dhash, "\n".join(line[0] for line in lines),
            min(line[1] for line in lines),
            (region.x0 + min(line[2] for line in lines) * region.width,
             region.y0 + lines[0][3] * region.height,
             region.x0 + max(line[4] for line in lines) * region.width,
             region.y0 + lines[-1][5] * region.height),
        )
