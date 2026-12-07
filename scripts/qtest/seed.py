"""Seed a fresh worktree's Cargo target directory via copy-on-write cloning.

Cloning a warm sibling worktree's Cargo profile directories with APFS (`cp -cR`)
or Linux reflink (`cp --reflink=always -a`) takes a couple of seconds and uses
nearly zero extra disk space while keeping every worktree isolated.

Soundness rules:
- Never copy without CoW support (no slow full copies of gigabytes of artifacts).
- Acquire non-blocking shared locks on the donor's Cargo lock files (root
  `.cargo-lock` and per-profile `.cargo-lock`, `.cargo-build-lock`, and
  `.cargo-artifact-lock`) so we never clone artifacts from a worktree with an
  active Cargo build.
- Acquire non-blocking exclusive locks on the destination's Cargo lock files
  before modifying or replacing existing profiles so `--force` never races with
  a plain `cargo` build.
- Stage and prepare all donor profiles before installing any of them, and
  invalidate local workspace/vendor fingerprints in any retained destination
  profiles before aligning source mtimes.
- Always drop `qrow-build-info` fingerprints/outputs so the new worktree records
  its own Git commit and release identity.
- Compare tracked/untracked source, config, `vendor/`, and asset files
  byte-for-byte with the donor: identical files copy the donor's mtime so Cargo
  skips unchanged crates; any differing file (even from an older commit) gets a
  fresh mtime newer than the cloned fingerprints so Cargo always recompiles it.
"""
from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import time
import uuid

try:
    from process import lease as _process_lease
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from process import lease as _process_lease

# Tracked roots whose files are compilation inputs for Cargo/rustc.
SYNC_ROOTS = (
    "Cargo.toml",
    "Cargo.lock",
    "build.rs",
    "rust-toolchain.toml",
    ".cargo",
    "vendor",
    "crates",
    "src",
    "tests",
    "benches",
    "assets",
    "themes",
)

# Directories inside target/ that hold non-profile artifacts or recursive data.
SKIP_TARGET_ENTRIES = frozenset({
    ".cargo-lock",
    ".rustc_info.json",
    "CACHEDIR.TAG",
    "cargo-timings",
    "coverage",
    "doc",
    "e2e-tools",
    "hook-checks",
    "llvm-cov-target",
    "nextest",
    "package",
    "qtest",
    "tmp",
    "tools",
})

# Lock files Cargo holds inside target/ and each target/<profile>/ directory.
CARGO_LOCK_NAMES = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")

# Workspace build-identity crate whose build script depends on the worktree HEAD.
ALWAYS_INVALIDATE_CRATES = ("qrow-build-info", "qrow_build_info")


def _is_relative_to(path: Path, other: Path) -> bool:
    try:
        path.relative_to(other)
        return True
    except ValueError:
        return False


def _git(root: Path, *args: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["git", "-C", str(root), *args],
        capture_output=True,
        check=False,
    )


def git_worktrees(root: Path) -> list[Path]:
    """Return resolved paths of all linked and main Git worktrees."""
    result = _git(root, "worktree", "list", "--porcelain")
    if result.returncode != 0:
        return []
    paths: list[Path] = []
    for line in result.stdout.decode("utf-8", errors="replace").splitlines():
        if line.startswith("worktree "):
            candidate = Path(line.removeprefix("worktree ").strip())
            if candidate.is_dir():
                paths.append(candidate.resolve())
    return paths


def is_git_checkout(root: Path) -> bool:
    result = _git(root, "rev-parse", "--show-toplevel")
    if result.returncode != 0:
        return False
    top = result.stdout.decode("utf-8", errors="replace").strip()
    return bool(top) and Path(top).resolve() == root.resolve()


def profile_dirs(target: Path) -> list[Path]:
    """Cargo profile build directories (e.g. debug, release, perf) inside `target`."""
    if not target.is_dir():
        return []
    found: list[Path] = []
    try:
        entries = sorted(target.iterdir())
    except OSError:
        return []
    for entry in entries:
        if entry.name.startswith(".") or entry.name in SKIP_TARGET_ENTRIES:
            continue
        if not entry.is_dir() or entry.is_symlink():
            continue
        if (entry / "deps").is_dir() and (entry / ".fingerprint").is_dir():
            found.append(entry)
    return found


def has_cargo_builds(target: Path) -> bool:
    return bool(profile_dirs(target))


def cow_copy_command(src: Path, dst: Path) -> list[str] | None:
    """Return a CoW-only recursive copy command for this OS, or None."""
    system = platform.system()
    if system == "Darwin":
        return ["cp", "-cR", str(src), str(dst)]
    if system == "Linux":
        return ["cp", "--reflink=always", "-a", str(src), str(dst)]
    return None


def supports_cow_clone(donor_target: Path, dest_target: Path) -> bool:
    """Probe whether `donor_target` can be CoW-cloned into `dest_target`."""
    system = platform.system()
    if system not in ("Darwin", "Linux"):
        return False
    probe_src = None
    for profile in profile_dirs(donor_target):
        for candidate in (profile / ".fingerprint").rglob("*"):
            if candidate.is_file() and not candidate.is_symlink():
                probe_src = candidate
                break
        if probe_src is not None:
            break
    if probe_src is None:
        return False
    dest_target.mkdir(parents=True, exist_ok=True)
    probe_dst = dest_target / f".seed-cow-probe-{os.getpid()}-{uuid.uuid4().hex[:8]}"
    cmd = (
        ["cp", "-c", str(probe_src), str(probe_dst)]
        if system == "Darwin"
        else ["cp", "--reflink=always", str(probe_src), str(probe_dst)]
    )
    try:
        result = subprocess.run(cmd, capture_output=True, check=False, timeout=15)
        return result.returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False
    finally:
        probe_dst.unlink(missing_ok=True)


def cargo_lock_paths(target: Path) -> list[Path]:
    """Existing Cargo lock files under `target/` and each profile directory."""
    if not target.is_dir():
        return []
    paths: list[Path] = []
    for name in CARGO_LOCK_NAMES:
        root_lock = target / name
        if root_lock.is_file():
            paths.append(root_lock)
    for profile in profile_dirs(target):
        for name in CARGO_LOCK_NAMES:
            lock_file = profile / name
            if lock_file.is_file():
                paths.append(lock_file)
    return paths


@contextlib.contextmanager
def lock_cargo_target(target: Path, *, exclusive: bool = False):
    """Acquire non-blocking shared or exclusive locks on Cargo's lock files.

    Yields True when every existing lock file under `target` and its profile
    directories was locked without contention, else yields False.
    """
    if os.name == "nt":
        yield False
        return
    import fcntl

    flag = (fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH) | fcntl.LOCK_NB
    mode = "r+b" if exclusive else "rb"
    handles = []
    acquired = True
    try:
        for lock_path in cargo_lock_paths(target):
            try:
                handle = lock_path.open(mode)
            except OSError:
                acquired = False
                break
            handles.append(handle)
            try:
                fcntl.flock(handle.fileno(), flag)
            except OSError:
                acquired = False
                break
        if not acquired:
            for handle in reversed(handles):
                with contextlib.suppress(OSError):
                    fcntl.flock(handle.fileno(), fcntl.LOCK_UN)
                handle.close()
            handles.clear()
        yield acquired
    finally:
        for handle in reversed(handles):
            with contextlib.suppress(OSError):
                fcntl.flock(handle.fileno(), fcntl.LOCK_UN)
            handle.close()


def _file_sha256(path: Path) -> str | None:
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    try:
        with path.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
    except OSError:
        return None
    return digest.hexdigest()


def _newest_profile_mtime(target: Path) -> float:
    newest = 0.0
    for profile in profile_dirs(target):
        for probe in (profile / "deps", profile / ".fingerprint", profile):
            try:
                newest = max(newest, probe.stat().st_mtime)
            except OSError:
                pass
    return newest


def _is_nested_inside_target(dest: Path, worktrees: list[Path]) -> bool:
    for wt in worktrees:
        if wt != dest and _is_relative_to(dest, wt / "target"):
            return True
    return False


def choose_donor(dest: Path, explicit_from: Path | None = None) -> Path | None:
    """Pick the best warm sibling worktree to clone from."""
    dest = dest.resolve()
    if explicit_from is not None:
        donor = explicit_from.resolve()
        if donor == dest or not has_cargo_builds(donor / "target"):
            return None
        return donor

    worktrees = git_worktrees(dest)
    if _is_nested_inside_target(dest, worktrees):
        return None

    dest_lock_hash = _file_sha256(dest / "Cargo.lock")
    dest_toml_hash = _file_sha256(dest / "Cargo.toml")
    dest_toolchain_hash = _file_sha256(dest / "rust-toolchain.toml")
    candidates: list[tuple[int, int, int, int, float, int, Path]] = []
    for wt in worktrees:
        if wt == dest:
            continue
        # Never clone from a parent/child worktree to avoid recursive target trees.
        if _is_relative_to(dest, wt) or _is_relative_to(wt, dest):
            continue
        target = wt / "target"
        profiles = profile_dirs(target)
        if not profiles:
            continue
        lock_match = int(dest_lock_hash is not None and _file_sha256(wt / "Cargo.lock") == dest_lock_hash)
        toml_match = int(dest_toml_hash is not None and _file_sha256(wt / "Cargo.toml") == dest_toml_hash)
        toolchain_match = int(
            dest_toolchain_hash is not None and _file_sha256(wt / "rust-toolchain.toml") == dest_toolchain_hash
        )
        has_debug = int(any(p.name == "debug" for p in profiles))
        candidates.append(
            (lock_match, toml_match, toolchain_match, has_debug, _newest_profile_mtime(target), len(profiles), wt)
        )

    candidates.sort(key=lambda item: item[:-1], reverse=True)
    for item in candidates:
        wt = item[-1]
        with lock_cargo_target(wt / "target", exclusive=False) as acquired:
            if acquired:
                return wt
    return None


def _prepare_staged_profile(profile_dir: Path) -> None:
    """Strip Cargo lock files and `qrow-build-info` outputs from a staged profile."""
    for name in CARGO_LOCK_NAMES:
        (profile_dir / name).unlink(missing_ok=True)
    for subdir in (".fingerprint", "build"):
        parent = profile_dir / subdir
        if not parent.is_dir():
            continue
        for entry in parent.iterdir():
            if any(entry.name.startswith(prefix) for prefix in ALWAYS_INVALIDATE_CRATES):
                if entry.is_dir() and not entry.is_symlink():
                    shutil.rmtree(entry, ignore_errors=True)
                else:
                    entry.unlink(missing_ok=True)
    deps = profile_dir / "deps"
    if deps.is_dir():
        for entry in deps.iterdir():
            if any(
                entry.name.startswith(prefix)
                for prefix in ("libqrow_build_info-", "qrow_build_info-")
            ):
                entry.unlink(missing_ok=True)


def _max_fingerprint_mtime_ns(profiles: list[Path]) -> int:
    latest = 0
    for profile in profiles:
        fp_root = profile / ".fingerprint"
        if not fp_root.is_dir():
            continue
        for root_dir, _, filenames in os.walk(fp_root):
            for name in filenames:
                if name == "invoked.timestamp" or name.startswith("dep-"):
                    try:
                        latest = max(latest, os.stat(os.path.join(root_dir, name)).st_mtime_ns)
                    except OSError:
                        pass
    return latest


def _files_identical(a: Path, b: Path) -> bool:
    try:
        sa, sb = a.stat(), b.stat()
    except OSError:
        return False
    if sa.st_size != sb.st_size:
        return False
    try:
        with a.open("rb") as fa, b.open("rb") as fb:
            while True:
                ba = fa.read(65536)
                bb = fb.read(65536)
                if ba != bb:
                    return False
                if not ba:
                    return True
    except OSError:
        return False


def _drop_local_fingerprints(profile_dir: Path) -> None:
    """Drop workspace and vendored crate fingerprints so Cargo re-verifies them."""
    local_prefixes = (
        "qrow-",
        "qrow_",
        "qrow-core-",
        "qrow_core-",
        "gpui-base-",
        "gpui-component-",
        "gpui-pre-macos-",
        "reqwest-",
        "tokio-postgres-",
    )
    fp_root = profile_dir / ".fingerprint"
    if not fp_root.is_dir():
        return
    for entry in fp_root.iterdir():
        if any(entry.name.startswith(prefix) for prefix in local_prefixes):
            if entry.is_dir() and not entry.is_symlink():
                shutil.rmtree(entry, ignore_errors=True)
            else:
                entry.unlink(missing_ok=True)


def _sync_source_mtimes(donor: Path, dest: Path, cloned_profiles: list[Path]) -> tuple[int, int]:
    """Align mtimes of byte-identical source files to `donor`, and mark differing files fresh.

    Returns (synced_identical_count, touched_differing_count).
    """
    existing_roots = [name for name in SYNC_ROOTS if (dest / name).exists()]
    if not existing_roots:
        return 0, 0
    listed = _git(dest, "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--", *existing_roots)
    if listed.returncode != 0:
        for profile in cloned_profiles:
            _drop_local_fingerprints(profile)
        return 0, 0

    now_ns = time.time_ns()
    max_fp_ns = _max_fingerprint_mtime_ns(cloned_profiles)
    # If clock skew made cloned fingerprints appear in the future, do not risk
    # stale mtimes: drop workspace/vendor fingerprints in the cloned target.
    if max_fp_ns >= now_ns:
        for profile in cloned_profiles:
            _drop_local_fingerprints(profile)
        return 0, 0

    synced = 0
    touched = 0
    for raw in listed.stdout.split(b"\0"):
        if not raw:
            continue
        rel = os.fsdecode(raw)
        src_file = donor / rel
        dst_file = dest / rel
        if not dst_file.is_file() or dst_file.is_symlink():
            continue
        if src_file.is_file() and not src_file.is_symlink() and _files_identical(src_file, dst_file):
            try:
                st = src_file.stat()
                os.utime(dst_file, ns=(st.st_atime_ns, st.st_mtime_ns))
                synced += 1
            except OSError:
                pass
        else:
            # File differs from donor (could be an older commit with an older mtime).
            # Ensure its mtime is strictly newer than the cloned fingerprints.
            try:
                st = dst_file.stat()
                if st.st_mtime_ns <= max_fp_ns:
                    os.utime(dst_file, ns=(now_ns, now_ns))
                    touched += 1
            except OSError:
                pass
    return synced, touched


def seed_worktree(
    dest: Path,
    *,
    donor: Path | None = None,
    force: bool = False,
    respect_env: bool = True,
    use_lease: bool = True,
) -> dict:
    """Seed `dest/target` from a warm sibling worktree using CoW cloning.

    Returns a structured status dictionary with `status` in:
    `seeded`, `skipped`, `unsupported`, `no_donor`, `busy`, `failed`.
    """
    dest = dest.resolve()
    if os.environ.get("CARGO_TARGET_DIR"):
        return {"status": "skipped", "reason": "CARGO_TARGET_DIR is set"}
    if respect_env:
        if os.environ.get("CI"):
            return {"status": "skipped", "reason": "CI is set"}
        if os.environ.get("QROW_NO_TARGET_SEED") in ("1", "true", "TRUE", "yes"):
            return {"status": "skipped", "reason": "QROW_NO_TARGET_SEED is set"}

    if not is_git_checkout(dest):
        return {"status": "skipped", "reason": "Not a Git checkout"}

    dest_target = dest / "target"
    lock_ctx = (
        _process_lease([f"cargo:{dest_target.resolve()}"], timeout=2)
        if use_lease
        else contextlib.nullcontext()
    )
    try:
        with lock_ctx:
            return _seed_worktree_locked(dest, dest_target, donor=donor, force=force)
    except TimeoutError:
        return {"status": "busy", "reason": f"Target directory is in use: {dest_target}"}


def _seed_worktree_locked(
    dest: Path,
    dest_target: Path,
    *,
    donor: Path | None = None,
    force: bool = False,
) -> dict:
    if not force and has_cargo_builds(dest_target):
        return {"status": "skipped", "reason": "target already has Cargo builds"}

    chosen = choose_donor(dest, explicit_from=donor)
    if chosen is None:
        return {"status": "no_donor", "reason": "No idle sibling worktree with a built target directory"}

    donor_target = chosen / "target"
    if not supports_cow_clone(donor_target, dest_target):
        return {"status": "unsupported", "reason": "Filesystem does not support copy-on-write cloning"}

    started = time.monotonic()
    # Coordinate with plain `cargo` on both destination (exclusive) and donor (shared).
    with (
        lock_cargo_target(dest_target, exclusive=True) as dest_locked,
        lock_cargo_target(donor_target, exclusive=False) as donor_locked,
    ):
        if not dest_locked:
            return {"status": "busy", "reason": f"Destination target is currently building: {dest_target}"}
        if not donor_locked:
            return {"status": "busy", "reason": f"Donor worktree is currently building: {chosen}"}

        profiles = profile_dirs(donor_target)
        if not profiles:
            return {"status": "no_donor", "reason": f"No Cargo profiles found in {donor_target}"}

        to_clone = [p for p in profiles if force or not (dest_target / p.name).exists()]
        if not to_clone:
            return {"status": "skipped", "reason": "All donor profiles already exist in target"}

        staging = dest_target / f".seed-staging-{os.getpid()}-{uuid.uuid4().hex[:8]}"
        staging.mkdir(parents=True, exist_ok=True)
        staged_profiles: list[tuple[str, Path]] = []
        installed_names: list[str] = []
        try:
            # Stage and prepare every profile before installing any into target/.
            for profile in to_clone:
                staged = staging / profile.name
                cmd = cow_copy_command(profile, staged)
                if cmd is None:
                    return {"status": "unsupported", "reason": "Unsupported platform for CoW cloning"}
                result = subprocess.run(cmd, capture_output=True, text=True, check=False)
                if result.returncode != 0:
                    return {
                        "status": "failed",
                        "reason": f"CoW clone of {profile.name} failed: {result.stderr.strip()}",
                    }
                _prepare_staged_profile(staged)
                staged_profiles.append((profile.name, staged))

            # Invalidate local fingerprints in any retained destination profiles
            # before aligning source mtimes so retained profiles never reuse stale crates.
            cloned_name_set = {name for name, _ in staged_profiles}
            for existing in profile_dirs(dest_target):
                if existing.name not in cloned_name_set:
                    _drop_local_fingerprints(existing)

            for name, staged in staged_profiles:
                target_slot = dest_target / name
                if target_slot.exists():
                    shutil.rmtree(target_slot)
                os.replace(staged, target_slot)
                installed_names.append(name)
        except Exception:
            for name in installed_names:
                _drop_local_fingerprints(dest_target / name)
            raise
        finally:
            shutil.rmtree(staging, ignore_errors=True)

    cloned_paths = [dest_target / name for name in installed_names]
    synced, touched = _sync_source_mtimes(chosen, dest, cloned_paths)
    elapsed = round(time.monotonic() - started, 2)
    return {
        "status": "seeded",
        "donor": str(chosen),
        "profiles": installed_names,
        "synced_files": synced,
        "touched_files": touched,
        "duration_s": elapsed,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Seed this worktree's Cargo target directory via copy-on-write cloning."
    )
    parser.add_argument("--from", dest="donor", type=Path, default=None, help="Explicit donor worktree path.")
    parser.add_argument("--force", action="store_true", help="Replace existing profile directories in target/.")
    parser.add_argument("--quiet", action="store_true", help="Print nothing unless seeding fails.")
    parser.add_argument("--json", action="store_true", help="Print the result as JSON.")
    args = parser.parse_args(argv)

    root = Path(__file__).resolve().parents[2]
    result = seed_worktree(
        root,
        donor=args.donor,
        force=args.force,
        respect_env=args.donor is None and not args.force,
    )
    if args.json:
        print(json.dumps(result, indent=2))
    elif not args.quiet:
        status = result["status"]
        if status == "seeded":
            profiles = ", ".join(result["profiles"])
            print(
                f"[qtest] Seeded target ({profiles}) from {result['donor']} in {result['duration_s']:.1f}s "
                f"({result['synced_files']} unchanged files aligned).",
                file=sys.stderr,
            )
        else:
            print(f"[qtest] Seed {status}: {result.get('reason', '')}", file=sys.stderr)
    return 1 if result["status"] == "failed" else 0


if __name__ == "__main__":
    raise SystemExit(main())
