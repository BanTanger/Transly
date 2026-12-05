"""Authored source content for the frozen evaluation corpus."""

from . import comic, pdf, subtitle, web

SAMPLES = subtitle.SAMPLES + comic.SAMPLES + web.SAMPLES + pdf.SAMPLES
