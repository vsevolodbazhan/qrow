"""Unit and end-to-end soundness tests for CoW worktree target seeding."""
from __future__ import annotations

import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/qtest"))
import seed  # noqa: E402


def _git(cwd: Path, *args: str) -> str:
    env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "Test",
        "GIT_AUTHOR_EMAIL": "test@example.com",
        "GIT_COMMITTER_NAME": "Test",
        "GIT_COMMITTER_EMAIL": "test@example.com",
    }
    return subprocess.check_output(["git", "-C", str(cwd), *args], env=env, text=True).strip()


def _make_fake_profile(target: Path, name: str = "debug") -> Path:
    profile = target / name
    (profile / "deps").mkdir(parents=True, exist_ok=True)
    for lock_name in seed.CARGO_LOCK_NAMES:
        (profile / lock_name).write_bytes(b"")
    fp = profile / ".fingerprint" / "demo-1234"
    fp.mkdir(parents=True, exist_ok=True)
    (fp / "invoked.timestamp").write_bytes(b"stamp")
    (fp / "dep-lib-demo").write_bytes(b"dep")
    qrow_fp = profile / ".fingerprint" / "qrow-9999"
    qrow_fp.mkdir(parents=True, exist_ok=True)
    (qrow_fp / "invoked.timestamp").write_bytes(b"qrow")
    # Include qrow-build-info artifacts to verify they are always stripped.
    bi_fp = profile / ".fingerprint" / "qrow-build-info-abcd"
    bi_fp.mkdir(parents=True, exist_ok=True)
    (bi_fp / "invoked.timestamp").write_bytes(b"bi")
    bi_build = profile / "build" / "qrow-build-info-abcd"
    bi_build.mkdir(parents=True, exist_ok=True)
    (bi_build / "output").write_text("commit=old\n", encoding="utf-8")
    (profile / "deps" / "libqrow_build_info-abcd.rlib").write_bytes(b"rlib")
    (profile / "deps" / "libdemo-1234.rlib").write_bytes(b"rlib")
    return profile


def _clean_seed_env() -> dict[str, str]:
    return {
        k: v
        for k, v in os.environ.items()
        if k not in ("CI", "CARGO_TARGET_DIR", "QROW_NO_TARGET_SEED", "RUSTC_WRAPPER")
    }


class SeedUnitTests(unittest.TestCase):
    def test_environment_guards_skip_seeding(self):
        with tempfile.TemporaryDirectory() as directory:
            dest = Path(directory)
            with patch.dict(os.environ, {"CI": "true"}, clear=False):
                self.assertEqual(seed.seed_worktree(dest)["status"], "skipped")
            with patch.dict(os.environ, {"QROW_NO_TARGET_SEED": "1"}, clear=False):
                env = {k: v for k, v in os.environ.items() if k != "CI"}
                with patch.dict(os.environ, env, clear=True):
                    self.assertEqual(seed.seed_worktree(dest)["status"], "skipped")
            with patch.dict(os.environ, {"CARGO_TARGET_DIR": "/tmp/custom"}, clear=True):
                self.assertEqual(seed.seed_worktree(dest, respect_env=False)["status"], "skipped")

    def test_donor_selection_checks_per_profile_cargo_locks_and_skips_nested(self):
        if os.name == "nt":
            self.skipTest("fcntl lock test is POSIX-only")
        import fcntl

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory).resolve()
            main_wt = base / "main"
            main_wt.mkdir()
            _git(main_wt, "init", "-b", "main")
            (main_wt / "Cargo.lock").write_text("lock-v1\n", encoding="utf-8")
            (main_wt / "Cargo.toml").write_text("[package]\nname='x'\nversion='0.1.0'\n", encoding="utf-8")
            _git(main_wt, "add", ".")
            _git(main_wt, "commit", "-m", "v1")
            _make_fake_profile(main_wt / "target")

            other_wt = base / "other"
            _git(main_wt, "worktree", "add", "-b", "other", str(other_wt), "HEAD")
            (other_wt / "Cargo.lock").write_text("lock-v2\n", encoding="utf-8")
            _make_fake_profile(other_wt / "target")

            dest_wt = base / "dest"
            _git(main_wt, "worktree", "add", "-b", "dest", str(dest_wt), "HEAD")

            # Matching Cargo.lock wins (main_wt over other_wt).
            self.assertEqual(seed.choose_donor(dest_wt), main_wt)

            # Matching Cargo.toml beats an extra profile with a different Cargo.toml.
            (other_wt / "Cargo.lock").write_text("lock-v1\n", encoding="utf-8")
            (other_wt / "Cargo.toml").write_text("[package]\nname='x'\nversion='0.2.0'\n", encoding="utf-8")
            _make_fake_profile(other_wt / "target", "release")
            self.assertEqual(seed.choose_donor(dest_wt), main_wt)
            (other_wt / "Cargo.lock").write_text("lock-v2\n", encoding="utf-8")
            (other_wt / "Cargo.toml").write_text("[package]\nname='x'\nversion='0.1.0'\n", encoding="utf-8")

            # Nested worktree inside target/ must never seed.
            nested_wt = main_wt / "target" / "qtest" / "compare" / "abc"
            nested_wt.parent.mkdir(parents=True, exist_ok=True)
            _git(main_wt, "worktree", "add", "--detach", str(nested_wt), "HEAD")
            self.assertIsNone(seed.choose_donor(nested_wt))

            # Holding an exclusive lock on target/debug/.cargo-build-lock makes choose_donor skip main_wt.
            for lock_name in seed.CARGO_LOCK_NAMES:
                lock_file = main_wt / "target" / "debug" / lock_name
                with lock_file.open("r+b") as handle:
                    fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                    try:
                        self.assertEqual(seed.choose_donor(dest_wt), other_wt)
                    finally:
                        fcntl.flock(handle.fileno(), fcntl.LOCK_UN)

    def test_force_refuses_to_replace_active_destination_cargo_build(self):
        if os.name == "nt" or platform.system() not in ("Darwin", "Linux"):
            self.skipTest("POSIX CoW test")
        import fcntl

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory).resolve()
            donor = base / "donor"
            donor.mkdir()
            _git(donor, "init", "-b", "main")
            (donor / "Cargo.toml").write_text("[package]\nname='x'\nversion='0.1.0'\n", encoding="utf-8")
            _git(donor, "add", ".")
            _git(donor, "commit", "-m", "v1")
            _make_fake_profile(donor / "target", "debug")

            dest = base / "dest"
            _git(donor, "worktree", "add", "-b", "dest", str(dest), "HEAD")
            dest_profile = _make_fake_profile(dest / "target", "debug")
            sentinel = dest_profile / "deps" / "keep-me"
            sentinel.write_bytes(b"active")

            if not seed.supports_cow_clone(donor / "target", dest / "target"):
                self.skipTest("Temporary filesystem does not support CoW cloning")

            lock_file = dest_profile / ".cargo-build-lock"
            with lock_file.open("r+b") as handle:
                fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                try:
                    with patch.dict(os.environ, _clean_seed_env(), clear=True):
                        result = seed.seed_worktree(dest, donor=donor, force=True)
                finally:
                    fcntl.flock(handle.fileno(), fcntl.LOCK_UN)

            self.assertEqual(result["status"], "busy")
            self.assertTrue(sentinel.exists())

    def test_seed_invalidates_build_info_retained_profiles_and_handles_dirty_donor(self):
        if platform.system() not in ("Darwin", "Linux"):
            self.skipTest("CoW seeding runs on macOS and Linux")

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory).resolve()
            donor = base / "donor"
            donor.mkdir()
            _git(donor, "init", "-b", "main")
            (donor / "src").mkdir()
            (donor / "vendor" / "dep").mkdir(parents=True)
            (donor / "Cargo.toml").write_text("[package]\nname='x'\nversion='0.1.0'\n", encoding="utf-8")
            (donor / "Cargo.lock").write_text("lock\n", encoding="utf-8")
            (donor / "src" / "lib.rs").write_text("pub fn v() -> u32 { 1 }\n", encoding="utf-8")
            (donor / "src" / "dirty.rs").write_text("pub fn dirty() -> u32 { 1 }\n", encoding="utf-8")
            (donor / "vendor" / "dep" / "lib.rs").write_text("pub fn d() -> u32 { 1 }\n", encoding="utf-8")
            _git(donor, "add", ".")
            _git(donor, "commit", "-m", "v1")

            # Make an uncommitted edit in donor so donor is dirty relative to committed dest.
            (donor / "src" / "dirty.rs").write_text("pub fn dirty() -> u32 { 99 }\n", encoding="utf-8")

            old_ns = int((time.time() - 3600) * 1e9)
            for rel in ("Cargo.toml", "Cargo.lock", "src/lib.rs", "src/dirty.rs", "vendor/dep/lib.rs"):
                os.utime(donor / rel, ns=(old_ns, old_ns))
            profile = _make_fake_profile(donor / "target", "debug")
            fp_ns = int((time.time() - 60) * 1e9)
            for fp_file in (profile / ".fingerprint").rglob("*"):
                if fp_file.is_file():
                    os.utime(fp_file, ns=(fp_ns, fp_ns))

            dest = base / "dest"
            _git(donor, "worktree", "add", "-b", "feature", str(dest), "HEAD")
            # Existing retained profile (`perf`) that donor does not have.
            retained_perf = _make_fake_profile(dest / "target", "perf")
            # Modify src/lib.rs, add an untracked src/added.rs, and backdate all of them.
            (dest / "src" / "lib.rs").write_text("pub fn v() -> u32 { 2 }\n", encoding="utf-8")
            (dest / "src" / "added.rs").write_text("pub fn added() {}\n", encoding="utf-8")
            ancient_ns = int((time.time() - 7200) * 1e9)
            for rel in ("src/lib.rs", "src/dirty.rs", "src/added.rs"):
                os.utime(dest / rel, ns=(ancient_ns, ancient_ns))

            if not seed.supports_cow_clone(donor / "target", dest / "target"):
                self.skipTest("Temporary filesystem does not support CoW cloning")

            with patch.dict(os.environ, _clean_seed_env(), clear=True):
                result = seed.seed_worktree(dest, force=True)

            self.assertEqual(result["status"], "seeded")
            self.assertEqual(result["profiles"], ["debug"])
            cloned = dest / "target" / "debug"
            # qrow-build-info and lock files must be removed from the cloned profile.
            self.assertFalse((cloned / ".fingerprint" / "qrow-build-info-abcd").exists())
            self.assertFalse((cloned / "build" / "qrow-build-info-abcd").exists())
            self.assertFalse((cloned / "deps" / "libqrow_build_info-abcd.rlib").exists())
            for lock_name in seed.CARGO_LOCK_NAMES:
                self.assertFalse((cloned / lock_name).exists())
            self.assertTrue((cloned / "deps" / "libdemo-1234.rlib").exists())

            # Retained `perf` profile had local qrow fingerprints dropped while keeping registry deps.
            self.assertFalse((retained_perf / ".fingerprint" / "qrow-9999").exists())
            self.assertTrue((retained_perf / ".fingerprint" / "demo-1234").exists())

            # Unchanged vendor file keeps donor's older mtime.
            self.assertEqual((dest / "vendor" / "dep" / "lib.rs").stat().st_mtime_ns, old_ns)
            # Differing files (edited, dirty-in-donor, and added) are bumped strictly newer than cloned fps.
            for rel in ("src/lib.rs", "src/dirty.rs", "src/added.rs"):
                self.assertGreater((dest / rel).stat().st_mtime_ns, fp_ns, msg=rel)

    def test_partial_copy_failure_leaves_no_installed_profiles(self):
        if platform.system() not in ("Darwin", "Linux"):
            self.skipTest("CoW seeding runs on macOS and Linux")

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory).resolve()
            donor = base / "donor"
            donor.mkdir()
            _git(donor, "init", "-b", "main")
            (donor / "Cargo.toml").write_text("[package]\nname='x'\nversion='0.1.0'\n", encoding="utf-8")
            _git(donor, "add", ".")
            _git(donor, "commit", "-m", "v1")
            _make_fake_profile(donor / "target", "debug")
            _make_fake_profile(donor / "target", "release")

            dest = base / "dest"
            _git(donor, "worktree", "add", "-b", "dest", str(dest), "HEAD")
            if not seed.supports_cow_clone(donor / "target", dest / "target"):
                self.skipTest("Temporary filesystem does not support CoW cloning")

            real_run = subprocess.run
            clone_calls = 0

            def fail_second_clone(cmd, *args, **kwargs):
                nonlocal clone_calls
                if cmd and cmd[0] == "cp" and ("-cR" in cmd or "-a" in cmd):
                    clone_calls += 1
                    if clone_calls == 2:
                        return subprocess.CompletedProcess(cmd, 1, "", "simulated failure")
                return real_run(cmd, *args, **kwargs)

            with patch.dict(os.environ, _clean_seed_env(), clear=True), \
                    patch.object(seed.subprocess, "run", side_effect=fail_second_clone):
                result = seed.seed_worktree(dest)

            self.assertEqual(result["status"], "failed")
            self.assertFalse((dest / "target" / "debug").exists())
            self.assertFalse((dest / "target" / "release").exists())

    def test_clock_skew_drops_local_fingerprints_instead_of_syncing_mtimes(self):
        if platform.system() not in ("Darwin", "Linux"):
            self.skipTest("CoW seeding runs on macOS and Linux")

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory).resolve()
            donor = base / "donor"
            donor.mkdir()
            _git(donor, "init", "-b", "main")
            (donor / "src").mkdir()
            (donor / "Cargo.toml").write_text("[package]\nname='x'\nversion='0.1.0'\n", encoding="utf-8")
            (donor / "src" / "lib.rs").write_text("pub fn v() -> u32 { 1 }\n", encoding="utf-8")
            _git(donor, "add", ".")
            _git(donor, "commit", "-m", "v1")
            profile = _make_fake_profile(donor / "target", "debug")
            future_ns = int((time.time() + 3600) * 1e9)
            for fp_file in (profile / ".fingerprint").rglob("*"):
                if fp_file.is_file():
                    os.utime(fp_file, ns=(future_ns, future_ns))

            dest = base / "dest"
            _git(donor, "worktree", "add", "-b", "dest", str(dest), "HEAD")
            if not seed.supports_cow_clone(donor / "target", dest / "target"):
                self.skipTest("Temporary filesystem does not support CoW cloning")

            with patch.dict(os.environ, _clean_seed_env(), clear=True):
                result = seed.seed_worktree(dest)

            self.assertEqual(result["status"], "seeded")
            self.assertEqual(result["synced_files"], 0)
            self.assertFalse((dest / "target" / "debug" / ".fingerprint" / "qrow-9999").exists())

    def test_real_cargo_build_never_uses_stale_artifacts_on_older_commit_or_deletions(self):
        if platform.system() not in ("Darwin", "Linux"):
            self.skipTest("CoW seeding runs on macOS and Linux")

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory).resolve()
            repo = base / "repo"
            repo.mkdir()
            _git(repo, "init", "-b", "main")
            (repo / "src").mkdir()
            (repo / "vendor" / "dep" / "src").mkdir(parents=True)
            (repo / "vendor" / "dep" / "Cargo.toml").write_text(
                '[package]\nname = "dep"\nversion = "0.1.0"\nedition = "2021"\n',
                encoding="utf-8",
            )
            (repo / "vendor" / "dep" / "src" / "lib.rs").write_text(
                'pub fn tag() -> &\'static str { "vendor-v1" }\n',
                encoding="utf-8",
            )
            (repo / "Cargo.toml").write_text(
                '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\n\n'
                '[dependencies]\ndep = { path = "vendor/dep" }\n',
                encoding="utf-8",
            )
            (repo / "src" / "main.rs").write_text(
                'fn main() { println!("v1:{}", dep::tag()); }\n',
                encoding="utf-8",
            )
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "v1")
            v1_sha = _git(repo, "rev-parse", "HEAD")

            # Advance donor repo to v2 with an extra module in src/ and updated vendor/dep/.
            (repo / "vendor" / "dep" / "src" / "lib.rs").write_text(
                'pub fn tag() -> &\'static str { "vendor-v2" }\n',
                encoding="utf-8",
            )
            (repo / "src" / "extra.rs").write_text(
                'pub fn extra() -> &\'static str { "extra" }\n',
                encoding="utf-8",
            )
            (repo / "src" / "main.rs").write_text(
                'mod extra;\nfn main() { println!("v2:{}:{}", dep::tag(), extra::extra()); }\n',
                encoding="utf-8",
            )
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "v2")

            clean_env = _clean_seed_env()
            subprocess.run(["cargo", "build"], cwd=repo, env=clean_env, check=True, capture_output=True)

            # Check out the OLDER v1 commit (which lacks src/extra.rs and has older src/vendor content),
            # backdate its files, seed, and verify Cargo compiles v1 cleanly.
            older_wt = base / "older"
            _git(repo, "worktree", "add", "--detach", str(older_wt), v1_sha)
            if not seed.supports_cow_clone(repo / "target", older_wt / "target"):
                self.skipTest("Temporary filesystem does not support CoW cloning")

            ancient = time.time() - 3600
            for rel in ("src/main.rs", "vendor/dep/src/lib.rs"):
                os.utime(older_wt / rel, (ancient, ancient))

            with patch.dict(os.environ, clean_env, clear=True):
                result = seed.seed_worktree(older_wt)
            self.assertEqual(result["status"], "seeded")

            out = subprocess.check_output(
                ["cargo", "run", "--quiet"], cwd=older_wt, env=clean_env, text=True
            ).strip()
            self.assertEqual(out, "v1:vendor-v1")

    def test_post_checkout_hook_only_runs_on_new_worktree_checkout(self):
        if os.name == "nt":
            self.skipTest("POSIX shell hook test")
        hook = ROOT / ".githooks" / "post-checkout"
        zeros = "0" * 40
        other_sha = "a" * 40
        res = subprocess.run(
            ["sh", str(hook), other_sha, other_sha, "1"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0)
        res = subprocess.run(
            ["sh", str(hook), zeros, other_sha, "0"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0)


if __name__ == "__main__":
    unittest.main()
