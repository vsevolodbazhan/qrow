#!/usr/bin/env python3
"""Key, prune, and mtime-align CI Rust build caches.

This cache stores only Cargo's cleaned `target/` directory, keeping external
dependencies, vendored crates under `vendor/`, `qrow-thrift`, and
`qrow-test-support` while dropping final binaries, test executables,
incremental state, and crates that change on every commit (`qrow`,
`qrow-core`, `qrow-build-info`).

On save, `prune` writes `target/.qrow-cache-mtimes.json` with `(sha256,
mtime_ns)` for every file in the cached local directories (`vendor/`,
`crates/qrow-thrift/`, `crates/qrow-test-support/`). On restore,
`restore-mtimes` restores the recorded `mtime_ns` only for byte-identical files
and pushes differing or newly added files strictly newer than the recorded
timestamps so Cargo always recompiles changed inputs even across runner clock
skew.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
MTIMES_FILE = ".qrow-cache-mtimes.json"
CACHE_PREFIX = "v1-rust"

# Local source trees whose compiled artifacts stay in the CI cache.
# `qrow-core` depends on `qrow-build-info` (which changes on every commit),
# so only stable local crates and vendored dependencies are retained.
CACHED_LOCAL_DIRS = (
    "vendor",
    "crates/qrow-thrift",
    "crates/qrow-test-support",
)

# Files whose contents influence Cargo's compiled dependency graph.
DEPS_KEY_FILES = (
    "Cargo.lock",
    "Cargo.toml",
    ".cargo/config.toml",
    "crates/qrow-build-info/Cargo.toml",
    "crates/qrow-core/Cargo.toml",
    "crates/qrow-test-support/Cargo.toml",
    "crates/qrow-thrift/Cargo.toml",
)

# Crates pruned from every profile because they change on every commit or hold
# root-package artifacts.
PRUNED_PACKAGES = frozenset({
    "qrow",
    "qrow-core",
    "qrow-build-info",
})
PRUNED_DEP_STEMS = frozenset({
    "qrow",
    "qrow_core",
    "qrow_build_info",
    "qrow_probe",
    "ui",
    "e2e",
    "integration",
    "perf",
    "sql",
    "dbt",
    "export",
    "completion",
    "tooltip_layout",
})

# Non-Cargo directories and files created inside `target/` by qtest/CI.
NON_CARGO_TARGET_ENTRIES = frozenset({
    "qtest",
    "package",
    "platform",
    "common",
    "coverage",
    "native-tools",
    "e2e-tools",
    "tools",
    "nextest",
    "tmp",
    "native-transfer.tar",
})

# File extensions inside `deps/` that represent library/proc-macro artifacts
# Cargo reuses across builds. Executables (extensionless or `.exe`), `.d`,
# `.pdb`, and `.dSYM` are excluded.
KEEP_DEP_SUFFIXES = (
    ".rlib",
    ".rmeta",
    ".so",
    ".dylib",
    ".dll",
    ".dll.lib",
    ".dll.exp",
    ".lib",
    ".a",
)

HASHED_NAME = re.compile(r"^(?:lib)?(?P<stem>.+)-[0-9a-f]{16}(?:\..+)?$")
FINGERPRINT_NAME = re.compile(r"^(?P<pkg>.+)-[0-9a-f]{16}$")


def runner_os():
    env = os.environ.get("RUNNER_OS")
    if env:
        return env
    return {"Darwin": "macOS", "Linux": "Linux", "Windows": "Windows"}.get(platform.system(), platform.system())


def runner_arch():
    env = os.environ.get("RUNNER_ARCH")
    if env:
        return env
    machine = platform.machine().lower()
    return {"x86_64": "X64", "amd64": "X64", "arm64": "ARM64", "aarch64": "ARM64"}.get(machine, machine.upper())


def sha256_file(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def iter_tracked_files(root, directories):
    for relative in directories:
        base = root / relative
        if not base.exists():
            continue
        for current, dirs, files in os.walk(base):
            dirs.sort()
            dirs[:] = [name for name in dirs if name not in (".git", "target", "__pycache__")]
            for name in sorted(files):
                path = Path(current) / name
                if path.is_file() and not path.is_symlink():
                    yield path


def compute_rustc_hash(root, rust_target=""):
    version = subprocess.run(["rustc", "-Vv"], cwd=root, capture_output=True, text=True, check=True).stdout
    digest = hashlib.sha256()
    digest.update(version.encode("utf-8"))
    digest.update(b"\0target:")
    digest.update((rust_target or os.environ.get("CARGO_BUILD_TARGET", "")).encode("utf-8"))
    digest.update(b"\0rustflags:")
    digest.update(os.environ.get("RUSTFLAGS", "").encode("utf-8"))
    digest.update(b"\0encoded:")
    digest.update(os.environ.get("CARGO_ENCODED_RUSTFLAGS", "").encode("utf-8"))
    return digest.hexdigest()[:8]


def compute_deps_hash(root, keep_profiles=()):
    digest = hashlib.sha256()
    digest.update(("profiles:" + ",".join(sorted(keep_profiles)) + "\n").encode("utf-8"))
    for relative in DEPS_KEY_FILES:
        path = root / relative
        if path.is_file():
            digest.update(f"file:{relative}\0".encode("utf-8"))
            digest.update(path.read_bytes())
            digest.update(b"\0")
    for path in iter_tracked_files(root, CACHED_LOCAL_DIRS):
        rel = path.relative_to(root).as_posix()
        digest.update(f"local:{rel}\0".encode("utf-8"))
        digest.update(sha256_file(path).encode("ascii"))
        digest.update(b"\0")
    return digest.hexdigest()[:8]


def cache_keys(shared_key, root=ROOT, keep_profiles=(), rust_target=""):
    os_name = runner_os()
    arch = runner_arch()
    rustc_hash = compute_rustc_hash(root, rust_target)
    deps_hash = compute_deps_hash(root, keep_profiles)
    prefix = f"{CACHE_PREFIX}-{shared_key}-{os_name}-{arch}-{rustc_hash}-"
    return prefix + deps_hash, prefix


def record_mtimes(root, target_dir):
    entries = {}
    for path in iter_tracked_files(root, CACHED_LOCAL_DIRS):
        rel = path.relative_to(root).as_posix()
        entries[rel] = [sha256_file(path), path.stat().st_mtime_ns]
    target_dir.mkdir(parents=True, exist_ok=True)
    (target_dir / MTIMES_FILE).write_text(
        json.dumps({"schema": 1, "files": entries}, sort_keys=True, separators=(",", ":")) + "\n",
        encoding="utf-8",
    )
    return len(entries)


def restore_mtimes(root, target_dir):
    manifest_path = target_dir / MTIMES_FILE
    if not manifest_path.is_file():
        return {"aligned": 0, "touched": 0}
    data = json.loads(manifest_path.read_text(encoding="utf-8"))
    recorded = data.get("files", {})
    max_mtime = max((item[1] for item in recorded.values()), default=0)
    newer_ns = max(time.time_ns(), max_mtime + 1_000_000_000)
    aligned = 0
    touched = 0
    for path in iter_tracked_files(root, CACHED_LOCAL_DIRS):
        rel = path.relative_to(root).as_posix()
        entry = recorded.get(rel)
        if entry and sha256_file(path) == entry[0]:
            mtime_ns = int(entry[1])
            os.utime(path, ns=(mtime_ns, mtime_ns))
            aligned += 1
        else:
            if path.stat().st_mtime_ns <= max_mtime:
                os.utime(path, ns=(newer_ns, newer_ns))
                touched += 1
    return {"aligned": aligned, "touched": touched}


def _rm(path):
    if path.is_symlink() or path.is_file():
        path.unlink(missing_ok=True)
    elif path.is_dir():
        shutil.rmtree(path, ignore_errors=True)


def _is_profile_dir(path):
    return path.is_dir() and any((path / marker).is_dir() for marker in ("deps", ".fingerprint", "build"))


def _keep_dep_file(name):
    if not any(name.endswith(suffix) for suffix in KEEP_DEP_SUFFIXES):
        return False
    match = HASHED_NAME.fullmatch(name)
    if match and match["stem"] in PRUNED_DEP_STEMS:
        return False
    return True


def _clean_profile_dir(profile_dir):
    keep_subdirs = {"deps", "build", ".fingerprint"}
    for child in list(profile_dir.iterdir()):
        if child.name not in keep_subdirs or not child.is_dir():
            _rm(child)
    deps = profile_dir / "deps"
    if deps.is_dir():
        for child in list(deps.iterdir()):
            if child.is_dir() or not _keep_dep_file(child.name):
                _rm(child)
    for meta_name in (".fingerprint", "build"):
        meta = profile_dir / meta_name
        if not meta.is_dir():
            continue
        for child in list(meta.iterdir()):
            match = FINGERPRINT_NAME.fullmatch(child.name)
            pkg = match["pkg"] if match else child.name
            if pkg in PRUNED_PACKAGES:
                _rm(child)


def _walk_target(directory, keep_profiles, is_root=True):
    for child in list(directory.iterdir()):
        if is_root and child.name in ("CACHEDIR.TAG", MTIMES_FILE):
            continue
        if is_root and child.name in NON_CARGO_TARGET_ENTRIES:
            _rm(child)
            continue
        if not child.is_dir() or child.is_symlink():
            _rm(child)
            continue
        if _is_profile_dir(child):
            if keep_profiles and child.name not in keep_profiles:
                _rm(child)
            else:
                _clean_profile_dir(child)
        else:
            _walk_target(child, keep_profiles, is_root=False)
            if child.exists() and not any(child.iterdir()):
                _rm(child)


def prune(root=ROOT, target_dir=None, keep_profiles=()):
    target_dir = Path(target_dir) if target_dir else root / "target"
    keep = frozenset(profile for profile in keep_profiles if profile)
    if target_dir.is_dir():
        _walk_target(target_dir, keep)
    recorded = record_mtimes(root, target_dir)
    return {"recorded": recorded}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)

    key_cmd = commands.add_parser("key", help="Print key and restore-key lines for GITHUB_OUTPUT.")
    key_cmd.add_argument("--shared-key", required=True)
    key_cmd.add_argument("--keep-profiles", default="")
    key_cmd.add_argument("--rust-target", default="")

    restore_cmd = commands.add_parser("restore-mtimes", help="Align local crate mtimes with restored target/.")
    restore_cmd.add_argument("--target-dir", type=Path, default=None)

    prune_cmd = commands.add_parser("prune", help="Prune target/ and record local crate mtimes before cache save.")
    prune_cmd.add_argument("--keep-profiles", default="")
    prune_cmd.add_argument("--target-dir", type=Path, default=None)

    args = parser.parse_args()
    if args.command == "key":
        profiles = tuple(args.keep_profiles.split())
        primary, restore = cache_keys(args.shared_key, ROOT, profiles, args.rust_target)
        print(f"key={primary}")
        print(f"restore-key={restore}")
    elif args.command == "restore-mtimes":
        target_dir = args.target_dir or (ROOT / "target")
        stats = restore_mtimes(ROOT, target_dir)
        print(f"Aligned {stats['aligned']} cached local files ({stats['touched']} pushed newer).", file=sys.stderr)
    elif args.command == "prune":
        profiles = tuple(args.keep_profiles.split())
        stats = prune(ROOT, args.target_dir, profiles)
        print(f"Pruned target/ and recorded {stats['recorded']} cached local files.", file=sys.stderr)


if __name__ == "__main__":
    main()
