"""Delivered pipeline capability registrations.

Each capability ticket owns one file here and one ``pipeline_handlers/<name>.rs``
on the Rust side. A file is only added when its Stage handling functions exist;
an empty registration is rejected by the generator and by the registry.
"""
