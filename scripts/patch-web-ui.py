#!/usr/bin/env python3
"""Make the stock CasaOS-UI file browser show dotfiles.

The UI hard-filters names starting with "." in its Home view; this port has no
user-service setting for it. We flip that one predicate in the release bundle.
Idempotent: running it on an already-patched tree prints "none".
"""

import pathlib
import sys

root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "/var/lib/casaos/www")
needle = '!item.name.startsWith(".")'
replacement = "true"
patched = []

for bundle in root.glob("src_views_Home_vue.*.js"):
    source = bundle.read_text()
    if needle in source:
        bundle.write_text(source.replace(needle, replacement, 1))
        patched.append(bundle.name)

print("patched: " + (", ".join(patched) if patched else "none"))
