"""Persistent benchmark league and training quality dashboard for AlphaArena.

Standard library only. Drives the native `alphaarena league`, `eval` and `compare` commands and keeps
their results in an append-only store. See docs/league-history.md.
"""

SCHEMA_VERSION = 1
