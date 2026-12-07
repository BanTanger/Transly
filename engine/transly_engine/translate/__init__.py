"""Pure text helpers shared by pipeline stages.

Nothing here calls a model, opens a socket or reads a credential. Translation
for the delivered text route runs in Rust; this package only produces
deterministic source structure.
"""

from .segmentation import Sentence, SegmentationError, split_sentences

__all__ = ["Sentence", "SegmentationError", "split_sentences"]
