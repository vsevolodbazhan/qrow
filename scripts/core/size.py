#!/usr/bin/env python3
"""Check optimized distributable sizes. Never measures debug binaries."""
from pathlib import Path
import os
import sys

root = Path(__file__).resolve().parents[2]
dist = os.environ.get("QROW_DIST_DIR", "dist")
# The TLS stack and OpenID Connect sign-in took the executable over 24 MiB.
# The dbt projects (manifest index, details sheet, and assistant tools) took
# the Intel zip over 10 MiB with Qrow's own code, not new dependencies.
# The ARM executable reached 29.35 MiB before data export. A Parquet writer
# adds 0.64 MiB to the executable but only 0.22 MiB to the zip, which is the
# download size.
# The bundled IBM Plex Sans and JetBrains Mono fonts add about 2 MiB to the
# executable. The owner set the zip budget to 15 MiB for them and later UI work.
# The speed-tuned release profile took the Intel executable to 40.3 MiB and its
# zip to 15.4 MiB. The owner raised the budgets to 44 and 17 MiB.
limits = {
    f"{dist}/Qrow.app/Contents/MacOS/qrow": 44 * 1024 * 1024,
    f"{dist}/Qrow-macos.zip": 17 * 1024 * 1024,
}
errors = []
for name, limit in limits.items():
    path = root / name
    if not path.is_file():
        errors.append(f"Missing {name}; run sh scripts/package/macos.sh first.")
        continue
    size = path.stat().st_size
    print(f"{name}: {size / 1024 / 1024:.2f} MiB / {limit / 1024 / 1024:.0f} MiB")
    if size > limit:
        errors.append(f"{name} exceeded its release size budget. Investigate dependencies before changing the limit.")
if errors:
    sys.exit("\n".join(errors))
