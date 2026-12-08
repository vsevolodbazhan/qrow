#!/usr/bin/env python3
"""Key, prune, and mtime-align CI Rust build caches.

This cache stores Cargo's cleaned `target/` directory, keeping external
dependencies, vendored crates under `vendor/`, `qrow-thrift`, and
`qrow-test-support` while dropping final binaries, test executables,
incremental state, and crates that change on every commit (`qrow`,
`qrow-core`, `qrow-build-info`).

On save, `prune` writes `target/.qrow-cache-mtimes.json` with `(sha256,
mtime_ns)` for every file (and directory mtimes) in the cached local
directories (`vendor/`, `crates/qrow-thrift/`, `crates/qrow-test-support/`),
plus the maximum mtime across `target/` fingerprints/artifacts. It also
snapshots any crates.io registry package directory watched via
`cargo:rerun-if-changed=` by a cached local crate's build script (for example
`gpui-kit-assets` watched by `vendor/gpui-component/build.rs`) into
`target/.qrow-cache-registry-src/`.

On restore, `restore-mtimes` restores watched registry packages into
`$CARGO_HOME/registry/src/` with their recorded timestamps, aligns local file
and directory mtimes only for byte-identical files, pushes differing or newly
added files strictly newer than all cached target/fingerprint timestamps, and
invalidates fingerprints of any local crate with changed, added, or deleted
files.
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
import tomllib

ROOT = Path(__file__).resolve().parents[2]
MTIMES_FILE = ".qrow-cache-mtimes.json"
REGISTRY_SRC_DIR = ".qrow-cache-registry-src"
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
RERUN_IF_CHANGED = re.compile(r"^cargo:(?::)?rerun-if-changed=(.+)$")


def cargo_home():
    return Path(os.environ.get("CARGO_HOME") or (Path.home() / ".cargo")).resolve()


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


def iter_tracked_dirs(root, directories):
    for relative in directories:
        base = root / relative
        if not base.is_dir():
            continue
        for current, dirs, _ in os.walk(base):
            dirs.sort()
            dirs[:] = [name for name in dirs if name not in (".git", "target", "__pycache__")]
            yield Path(current)


def local_packages(root):
    """Map cached local package root relative posix paths to their Cargo package names."""
    mapping = {}
    for relative in CACHED_LOCAL_DIRS:
        base = root / relative
        if not base.is_dir():
            continue
        for manifest in sorted(base.rglob("Cargo.toml")):
            if any(part in (".git", "target") for part in manifest.parts):
                continue
            try:
                data = tomllib.loads(manifest.read_text(encoding="utf-8"))
            except (OSError, tomllib.TOMLDecodeError):
                continue
            name = data.get("package", {}).get("name")
            if name:
                mapping[manifest.parent.relative_to(root).as_posix()] = name
    return mapping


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


def _max_mtime_ns(directory):
    maximum = 0
    if not directory.is_dir():
        return maximum
    for current, dirs, files in os.walk(directory):
        for name in files:
            path = Path(current) / name
            try:
                mtime = path.stat().st_mtime_ns
            except OSError:
                continue
            if mtime > maximum:
                maximum = mtime
    return maximum


def _find_profile_dirs(target_dir):
    profiles = []
    if not target_dir.is_dir():
        return profiles

    def visit(directory):
        for child in sorted(directory.iterdir()):
            if child.name in ("CACHEDIR.TAG", MTIMES_FILE, REGISTRY_SRC_DIR):
                continue
            if not child.is_dir() or child.is_symlink():
                continue
            if _is_profile_dir(child):
                profiles.append(child)
            else:
                visit(child)

    visit(target_dir)
    return profiles


def _iter_build_script_outputs(entry):
    direct = entry / "output"
    if direct.is_file():
        yield direct
    if not entry.is_dir():
        return
    for unit in sorted(entry.iterdir()):
        if not unit.is_dir() or unit.name == "out":
            continue
        for candidate in (unit / "run" / "stdout", unit / "run" / "output", unit / "output"):
            if candidate.is_file():
                yield candidate


def _snapshot_watched_registry_crates(root, target_dir):
    """Copy registry crates watched via rerun-if-changed by cached local crates."""
    snapshot_root = target_dir / REGISTRY_SRC_DIR
    _rm(snapshot_root)
    local_names = set(local_packages(root).values())
    if not local_names:
        return {}
    reg_src = cargo_home() / "registry" / "src"
    if not reg_src.is_dir():
        return {}

    watched_crates = set()
    for profile in _find_profile_dirs(target_dir):
        build_dir = profile / "build"
        if not build_dir.is_dir():
            continue
        for entry in build_dir.iterdir():
            match = FINGERPRINT_NAME.fullmatch(entry.name)
            pkg = match["pkg"] if match else entry.name
            if pkg not in local_names:
                continue
            for output_file in _iter_build_script_outputs(entry):
                for line in output_file.read_text(encoding="utf-8", errors="replace").splitlines():
                    hit = RERUN_IF_CHANGED.match(line.strip())
                    if not hit:
                        continue
                    watched_path = Path(hit.group(1).strip())
                    if not watched_path.is_absolute():
                        continue
                    try:
                        rel = watched_path.resolve().relative_to(reg_src)
                    except (OSError, ValueError):
                        continue
                    if len(rel.parts) >= 2:
                        watched_crates.add((rel.parts[0], rel.parts[1]))

    recorded = {}
    for index_name, crate_dir_name in sorted(watched_crates):
        source = reg_src / index_name / crate_dir_name
        if not source.is_dir():
            continue
        key = f"{index_name}/{crate_dir_name}"
        dest = snapshot_root / index_name / crate_dir_name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(source, dest)
        files = {}
        dirs = {}
        for current, subdirs, filenames in os.walk(source):
            current_path = Path(current)
            rel_dir = current_path.relative_to(source).as_posix()
            dirs[rel_dir] = current_path.stat().st_mtime_ns
            for name in filenames:
                file_path = current_path / name
                if file_path.is_file() and not file_path.is_symlink():
                    files[file_path.relative_to(source).as_posix()] = file_path.stat().st_mtime_ns
        recorded[key] = {"files": files, "dirs": dirs}
    return recorded


def _restore_watched_registry_crates(target_dir, registry_records):
    snapshot_root = target_dir / REGISTRY_SRC_DIR
    if not snapshot_root.is_dir() or not registry_records:
        return 0
    reg_src = cargo_home() / "registry" / "src"
    restored = 0
    for key, meta in registry_records.items():
        source = snapshot_root / key
        if not source.is_dir():
            continue
        dest = reg_src / key
        if dest.exists():
            _rm(dest)
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(source, dest)
        for rel_file, mtime_ns in meta.get("files", {}).items():
            file_path = dest / rel_file
            if file_path.is_file():
                os.utime(file_path, ns=(int(mtime_ns), int(mtime_ns)))
        # Restore directory mtimes bottom-up so child updates do not clobber parent mtimes.
        dirs = meta.get("dirs", {})
        for rel_dir in sorted(dirs, key=lambda item: (0 if item == "." else len(Path(item).parts)), reverse=True):
            dir_path = dest if rel_dir == "." else dest / rel_dir
            if dir_path.is_dir():
                mtime_ns = int(dirs[rel_dir])
                os.utime(dir_path, ns=(mtime_ns, mtime_ns))
        restored += 1
    return restored


def _invalidate_packages(target_dir, package_names):
    if not package_names or not target_dir.is_dir():
        return 0
    invalidated = 0
    for profile in _find_profile_dirs(target_dir):
        for meta_name in (".fingerprint", "build"):
            meta = profile / meta_name
            if not meta.is_dir():
                continue
            for child in list(meta.iterdir()):
                match = FINGERPRINT_NAME.fullmatch(child.name)
                pkg = match["pkg"] if match else child.name
                if pkg in package_names:
                    _rm(child)
                    invalidated += 1
    return invalidated


def record_mtimes(root, target_dir):
    entries = {}
    for path in iter_tracked_files(root, CACHED_LOCAL_DIRS):
        rel = path.relative_to(root).as_posix()
        entries[rel] = [sha256_file(path), path.stat().st_mtime_ns]
    dirs = {}
    for path in iter_tracked_dirs(root, CACHED_LOCAL_DIRS):
        rel = path.relative_to(root).as_posix()
        dirs[rel] = path.stat().st_mtime_ns
    registry_records = _snapshot_watched_registry_crates(root, target_dir)
    target_max = max(time.time_ns(), _max_mtime_ns(target_dir))
    target_dir.mkdir(parents=True, exist_ok=True)
    (target_dir / MTIMES_FILE).write_text(
        json.dumps(
            {
                "schema": 2,
                "target_max_mtime_ns": target_max,
                "files": entries,
                "dirs": dirs,
                "registry_src": registry_records,
            },
            sort_keys=True,
            separators=(",", ":"),
        )
        + "\n",
        encoding="utf-8",
    )
    return len(entries)


def _owning_package(rel_path, packages):
    """Return the deepest local package name containing `rel_path`, or None."""
    best_prefix = ""
    best_name = None
    for prefix, name in packages.items():
        if rel_path == prefix or rel_path.startswith(prefix + "/"):
            if len(prefix) > len(best_prefix):
                best_prefix = prefix
                best_name = name
    return best_name


def restore_mtimes(root, target_dir):
    manifest_path = target_dir / MTIMES_FILE
    if not manifest_path.is_file():
        return {"aligned": 0, "touched": 0, "invalidated": 0, "registry_restored": 0}
    data = json.loads(manifest_path.read_text(encoding="utf-8"))
    recorded = data.get("files", {})
    recorded_dirs = data.get("dirs", {})
    registry_restored = _restore_watched_registry_crates(target_dir, data.get("registry_src", {}))

    max_source_mtime = max((int(item[1]) for item in recorded.values()), default=0)
    ceiling_ns = max(
        time.time_ns(),
        int(data.get("target_max_mtime_ns", 0)),
        _max_mtime_ns(target_dir),
        max_source_mtime,
    )
    # Push changed/new files strictly above every cached fingerprint and target
    # artifact timestamp so Cargo always recompiles even under runner clock skew.
    newer_ns = ceiling_ns + 2_000_000_000

    packages = local_packages(root)
    dirty_packages = set()
    dirty_dirs = set()
    seen_files = set()
    aligned = 0
    touched = 0

    for path in iter_tracked_files(root, CACHED_LOCAL_DIRS):
        rel = path.relative_to(root).as_posix()
        seen_files.add(rel)
        entry = recorded.get(rel)
        if entry and sha256_file(path) == entry[0]:
            mtime_ns = int(entry[1])
            os.utime(path, ns=(mtime_ns, mtime_ns))
            aligned += 1
        else:
            os.utime(path, ns=(newer_ns, newer_ns))
            touched += 1
            owner = _owning_package(rel, packages)
            if owner:
                dirty_packages.add(owner)
            parent = Path(rel).parent
            while str(parent) not in ("", "."):
                dirty_dirs.add(parent.as_posix())
                parent = parent.parent

    # Any deleted file also dirties its owning package and ancestor directories.
    for missing in set(recorded) - seen_files:
        owner = _owning_package(missing, packages)
        if owner:
            dirty_packages.add(owner)
        parent = Path(missing).parent
        while str(parent) not in ("", "."):
            dirty_dirs.add(parent.as_posix())
            parent = parent.parent

    # Restore directory mtimes bottom-up for clean directories so directory-watching
    # build scripts stay fresh; push dirty directories above ceiling_ns.
    all_dirs = sorted(iter_tracked_dirs(root, CACHED_LOCAL_DIRS), key=lambda p: len(p.parts), reverse=True)
    for dir_path in all_dirs:
        rel_dir = dir_path.relative_to(root).as_posix()
        if rel_dir in dirty_dirs:
            os.utime(dir_path, ns=(newer_ns, newer_ns))
        elif rel_dir in recorded_dirs:
            mtime_ns = int(recorded_dirs[rel_dir])
            os.utime(dir_path, ns=(mtime_ns, mtime_ns))

    invalidated = _invalidate_packages(target_dir, dirty_packages)
    return {
        "aligned": aligned,
        "touched": touched,
        "invalidated": invalidated,
        "registry_restored": registry_restored,
    }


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


def _is_prunable_build_unit(unit_dir):
    fingerprint_dir = unit_dir / "fingerprint"
    if not fingerprint_dir.is_dir():
        return False
    names = [item.name for item in fingerprint_dir.iterdir() if item.is_file()]
    if any(name.startswith(("lib-", "build-script-", "run-build-script-")) for name in names):
        return False
    return any(name.startswith(("test-", "bench-", "example-")) for name in names)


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
            elif meta_name == "build" and not match and child.is_dir():
                for unit in list(child.iterdir()):
                    if unit.is_dir() and _is_prunable_build_unit(unit):
                        _rm(unit)
                if child.exists() and not any(child.iterdir()):
                    _rm(child)


def _walk_target(directory, keep_profiles, is_root=True):
    for child in list(directory.iterdir()):
        if is_root and child.name in ("CACHEDIR.TAG", MTIMES_FILE, REGISTRY_SRC_DIR):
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
        print(
            f"Aligned {stats['aligned']} cached local files "
            f"({stats['touched']} pushed newer, {stats['invalidated']} fingerprints invalidated, "
            f"{stats['registry_restored']} watched registry crates restored).",
            file=sys.stderr,
        )
    elif args.command == "prune":
        profiles = tuple(args.keep_profiles.split())
        stats = prune(ROOT, args.target_dir, profiles)
        print(f"Pruned target/ and recorded {stats['recorded']} cached local files.", file=sys.stderr)


if __name__ == "__main__":
    main()
