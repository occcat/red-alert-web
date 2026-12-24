"""Shared console setup for Red Alert Web command-line tools."""

import sys


def use_utf8_output() -> None:
    """Print UTF-8 / Chinese text safely on legacy Windows code pages (e.g. cp936/cp1252)."""
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
