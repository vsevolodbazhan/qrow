#!/usr/bin/env python3
"""Pull the pinned Docker images used by server validation suites in parallel.

Reads image references directly from the fixture Dockerfiles, Compose file,
and connector scripts so image pins stay single-sourced. Intended to run in
parallel with Rust compilation in CI to hide network pull latency.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]

FROM_LINE = re.compile(r"^FROM\s+(?:--platform=(\S+)\s+)?(\S+)", re.MULTILINE)
COMPOSE_IMAGE = re.compile(r"^\s+image:\s*(\S+)", re.MULTILINE)
PYTHON_IMAGE = re.compile(r'^(?:IMAGE|STORAGE_IMAGE)\s*=\s*"([^"]+)"', re.MULTILINE)


def collect_images(root=ROOT):
    """Return deduplicated `(platform_or_none, image_ref)` tuples for all Docker fixtures."""
    seen = set()
    images = []

    def add(image, platform_arg=None):
        if "${" in image or image.startswith("qrow-"):
            return
        key = (platform_arg, image)
        if key not in seen:
            seen.add(key)
            images.append(key)

    for dockerfile in (
        root / "tests/fixture/server/Dockerfile",
        root / "tests/fixture/server/ldap.Dockerfile",
    ):
        if dockerfile.is_file():
            for match in FROM_LINE.finditer(dockerfile.read_text(encoding="utf-8")):
                add(match.group(2), match.group(1))

    compose = root / "tests/fixture/compose.yml"
    if compose.is_file():
        for match in COMPOSE_IMAGE.finditer(compose.read_text(encoding="utf-8")):
            add(match.group(1))

    for script in (
        root / "scripts/e2e/postgres.py",
        root / "scripts/e2e/trino.py",
    ):
        if script.is_file():
            for match in PYTHON_IMAGE.finditer(script.read_text(encoding="utf-8")):
                add(match.group(1))

    return images


def pull_image(entry):
    platform_arg, image = entry
    command = ["docker", "pull", "--quiet"]
    if platform_arg:
        command.extend(["--platform", platform_arg])
    command.append(image)
    result = subprocess.run(command, capture_output=True, text=True)
    return image, result.returncode, result.stderr.strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--list", action="store_true", help="Print the pinned images without pulling them.")
    parser.add_argument("--workers", type=int, default=4, help="Concurrent docker pull workers.")
    args = parser.parse_args()

    images = collect_images(ROOT)
    if args.list:
        for platform_arg, image in images:
            prefix = f"--platform={platform_arg} " if platform_arg else ""
            print(f"{prefix}{image}")
        return

    with ThreadPoolExecutor(max_workers=max(1, args.workers)) as pool:
        for image, code, stderr in pool.map(pull_image, images):
            if code != 0:
                print(f"[prefetch] Warning: failed to pull {image}: {stderr}", file=sys.stderr)


if __name__ == "__main__":
    main()
