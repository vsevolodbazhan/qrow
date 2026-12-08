#!/usr/bin/env python3
"""Delete the Rust build caches of `main` that a newer cache replaced or that no job uses.

The custom Rust cache action names a cache `v1-rust-SHARED-OS-ARCH-RUSTC-DEPS`
(earlier `Swatinem/rust-cache` caches used `v0-rust-...`, including `Windows_NT`
for Windows runners). The two hashes change with the toolchain and with
`Cargo.lock`, `Cargo.toml`, or `vendor/`, and each change saves a new cache
next to the old one. The old caches fill the repository cache limit. Of the
caches with the same name before the hashes, this script keeps the newest and
deletes the others. It also deletes legacy `v0-rust` caches and caches of
shared keys that the workflow no longer uses.

Only pushes to `main` save these caches. Pull requests and release
qualification restore them too, so the time of last use does not show which
cache `main` uses. The weekly scheduled run restores and saves no cache.
"""
import argparse
import datetime
import json
import os
import re
import subprocess
import sys

REF = "refs/heads/main"
CURRENT_PREFIX = "v1-rust"
RUST_KEY = re.compile(
    r"(?P<group>(?P<prefix>v[01]-rust)-(?P<shared>.+)-(?:Linux|Darwin|macOS|Windows(?:_NT)?)-[^-]+)"
    r"-[0-9a-f]{8}-[0-9a-f]{8}"
)
# The rust-cache shared keys of the test workflow. A cache of another key
# belongs to a removed or renamed job, and no job restores it again.
# scripts/tests/test_workflows.py keeps this list equal to the workflow.
CURRENT_KEYS = frozenset({
    "common-core", "common-backend", "common-headless-ui", "common-performance",
    "native-macos-arm64", "native-macos-x86_64", "native-linux-x86_64", "native-linux-arm64", "native-windows-x86_64", "native-windows-arm64",
})


def time(text):
    return datetime.datetime.fromisoformat(text.replace("Z", "+00:00"))


def superseded(caches):
    """The caches to delete: all Rust caches of `main` except the newest of each group."""
    groups = {}
    for cache in caches:
        match = RUST_KEY.fullmatch(cache["key"])
        if cache["ref"] == REF and match:
            groups.setdefault(match["group"], []).append(cache)
    stale = []
    for group in groups.values():
        group.sort(key=lambda cache: (time(cache["created_at"]), cache["id"]))
        stale.extend(group[:-1])
    return sorted(stale, key=lambda cache: cache["key"])


def retired(caches):
    """The Rust caches of `main` whose prefix or shared key the workflow no longer uses."""
    return sorted((cache for cache in caches if cache["ref"] == REF and (match := RUST_KEY.fullmatch(cache["key"]))
                   and (match["prefix"] != CURRENT_PREFIX or match["shared"] not in CURRENT_KEYS)),
                  key=lambda cache: cache["key"])


def stale(caches):
    chosen = {cache["id"]: cache for cache in (*superseded(caches), *retired(caches))}
    return sorted(chosen.values(), key=lambda cache: cache["key"])


def gh(*args):
    return subprocess.run(("gh", "api", *args), check=True, capture_output=True, text=True).stdout


def list_caches(repository):
    lines = gh("--paginate", "--jq", ".actions_caches[]",
               f"repos/{repository}/actions/caches?ref={REF}&per_page=100")
    return [json.loads(line) for line in lines.splitlines() if line]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repository", default=os.environ.get("GITHUB_REPOSITORY"),
                        help="OWNER/NAME. The default is GITHUB_REPOSITORY.")
    parser.add_argument("--dry-run", action="store_true", help="Show the caches to delete, and keep them.")
    options = parser.parse_args()
    if not options.repository:
        parser.error("set --repository or GITHUB_REPOSITORY")
    caches = stale(list_caches(options.repository))
    for cache in caches:
        print(f"{'Would delete' if options.dry_run else 'Delete'} {cache['key']} "
              f"({cache['size_in_bytes'] / 1e9:.2f} GB, saved {cache['created_at']})")
        if not options.dry_run:
            gh("--method", "DELETE", f"repos/{options.repository}/actions/caches/{cache['id']}")
    total = sum(cache["size_in_bytes"] for cache in caches) / 1e9
    print(f"{len(caches)} superseded or retired Rust caches, {total:.2f} GB.")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(f"gh api failed: {error.stderr.strip()}")
