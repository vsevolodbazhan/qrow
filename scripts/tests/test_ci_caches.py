"""Check Rust build cache pruning, mtime alignment, Cargo soundness, and stale cache cleanup."""
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def load_module(name, relative):
    spec = importlib.util.spec_from_file_location(name, ROOT / relative)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


rust_caches = load_module("rust_caches", "scripts/ci/rust_caches.py")
rust_cache = load_module("rust_cache", "scripts/ci/rust_cache.py")


def cache(id, key, created, ref="refs/heads/main", accessed="2026-10-05T23:00:00Z"):
    return {"id": id, "key": key, "ref": ref, "created_at": created, "last_accessed_at": accessed,
            "size_in_bytes": 1}


def deleted(*caches):
    return [entry["id"] for entry in rust_caches.superseded(list(caches))]


class SupersededTests(unittest.TestCase):
    def test_keeps_the_newest_cache_of_each_job(self):
        self.assertEqual(deleted(
            cache(1, "v1-rust-native-macos-arm64-macOS-ARM64-31cc04a2-3e35e2ad", "2026-10-01T10:00:00Z"),
            cache(2, "v1-rust-native-macos-arm64-macOS-ARM64-31cc04a2-577146a6", "2026-10-03T10:00:00Z"),
            cache(3, "v1-rust-native-macos-arm64-macOS-ARM64-31cc04a2-9377a56a", "2026-10-05T10:00:00Z"),
            cache(4, "v1-rust-common-core-Linux-X64-c9181961-577146a6", "2026-10-03T10:00:00Z"),
            cache(5, "v1-rust-common-core-Linux-X64-c9181961-9377a56a", "2026-10-05T10:00:00Z"),
        ), [4, 1, 2])

    def test_a_toolchain_change_supersedes_the_old_cache(self):
        self.assertEqual(deleted(
            cache(1, "v1-rust-common-core-Linux-X64-c9181961-9377a56a", "2026-10-03T10:00:00Z"),
            cache(2, "v1-rust-common-core-Linux-X64-0badf00d-9377a56a", "2026-10-05T10:00:00Z"),
        ), [1])

    def test_windows_and_legacy_windows_nt_caches_are_cleaned_up(self):
        self.assertEqual(deleted(
            cache(1, "v1-rust-native-windows-x86_64-Windows-X64-11111111-aaaaaaaa", "2026-10-01T10:00:00Z"),
            cache(2, "v1-rust-native-windows-x86_64-Windows-X64-11111111-bbbbbbbb", "2026-10-05T10:00:00Z"),
            cache(3, "v0-rust-native-windows-arm64-Windows_NT-arm64-f66f5be8-f32900ee", "2026-11-25T07:09:53Z"),
            cache(4, "v0-rust-native-windows-arm64-Windows_NT-arm64-f66f5be8-8bed896d", "2026-11-30T03:24:03Z"),
            cache(5, "v0-rust-native-windows-arm64-Windows_NT-arm64-bdb4fed1-5b5bbaa9", "2026-12-07T09:18:03Z"),
        ), [4, 3, 1])

    def test_a_pull_request_that_restores_an_old_cache_does_not_keep_it(self):
        # Pull requests restore the caches of main, which changes their time of last use.
        self.assertEqual(deleted(
            cache(1, "v1-rust-common-core-Linux-X64-c9181961-577146a6", "2026-10-03T10:00:00Z",
                  accessed="2026-10-05T12:01:00Z"),
            cache(2, "v1-rust-common-core-Linux-X64-c9181961-9377a56a", "2026-10-05T10:00:00Z",
                  accessed="2026-10-05T12:00:00Z"),
        ), [1])

    def test_jobs_on_other_architectures_are_separate(self):
        self.assertEqual(deleted(
            cache(1, "v1-rust-native-macos-arm64-macOS-ARM64-31cc04a2-9377a56a", "2026-10-05T10:00:00Z"),
            cache(2, "v1-rust-native-macos-arm64-macOS-X64-5f00ba11-9377a56a", "2026-10-04T10:00:00Z"),
        ), [])

    def test_fractions_of_a_second_order_the_caches(self):
        self.assertEqual(deleted(
            cache(1, "v1-rust-common-core-Linux-X64-c9181961-9377a56a", "2026-10-05T14:41:10.990567Z"),
            cache(2, "v1-rust-common-core-Linux-X64-c9181961-577146a6", "2026-10-05T14:41:10Z"),
        ), [2])

    def test_other_caches_and_branches_stay(self):
        self.assertEqual(deleted(
            cache(1, "v1-rust-native-macos-arm64-macOS-ARM64-31cc04a2-9377a56a", "2026-10-05T10:00:00Z"),
            cache(2, "v1-rust-native-macos-arm64-macOS-ARM64-31cc04a2-577146a6", "2026-10-04T10:00:00Z",
                  ref="refs/pull/154/merge"),
            cache(3, "setup-uv-1-x86_64-unknown-linux-gnu-3.12.3-pruned-c137d2e2", "2026-10-01T10:00:00Z"),
            cache(4, "setup-uv-1-x86_64-unknown-linux-gnu-3.12.3-pruned-0badf00d", "2026-10-05T10:00:00Z"),
        ), [])


class RetiredTests(unittest.TestCase):
    def test_legacy_v0_and_removed_job_caches_are_deleted_while_current_v1_keys_stay(self):
        caches = [
            cache(1, "v1-rust-native-intel-macOS-X64-d0bd5839-6d15defd", "2026-11-06T20:00:00Z"),
            cache(2, "v0-rust-common-headless-ui-Linux-x64-4d0ce471-6d15defd", "2026-11-07T01:46:00Z"),
            cache(3, "v0-rust-native-windows-arm64-Windows_NT-arm64-bdb4fed1-5b5bbaa9", "2026-12-07T09:18:03Z"),
            cache(4, "v1-rust-native-macos-x86_64-macOS-ARM64-0f7e5248-6d15defd", "2026-11-07T01:46:00Z"),
            cache(5, "v1-rust-common-headless-ui-Linux-X64-4d0ce471-6d15defd", "2026-11-07T01:46:00Z"),
            cache(6, "v0-rust-native-intel-Darwin-x64-d0bd5839-6d15defd", "2026-11-06T20:00:00Z", ref="refs/pull/1/merge"),
            cache(7, "setup-uv-1-x86_64-unknown-linux-gnu-3.12.3-pruned-280628a8", "2026-11-07T01:46:00Z"),
        ]
        self.assertEqual([entry["id"] for entry in rust_caches.retired(caches)], [2, 3, 1])

    def test_a_cache_both_retired_and_superseded_is_deleted_once(self):
        caches = [cache(1, "v1-rust-core-Linux-X64-c9181961-577146a6", "2026-10-03T10:00:00Z"),
                  cache(2, "v1-rust-core-Linux-X64-c9181961-9377a56a", "2026-10-05T10:00:00Z")]
        self.assertEqual([entry["id"] for entry in rust_caches.stale(caches)], [1, 2])


class RustCachePruneAndMtimeTests(unittest.TestCase):
    def test_prune_retains_vendor_and_stable_crates_and_drops_ephemeral_artifacts(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "vendor/gpui-base/src").mkdir(parents=True)
            (root / "vendor/gpui-base/src/lib.rs").write_text("pub fn a() {}\n")
            (root / "crates/qrow-thrift/src").mkdir(parents=True)
            (root / "crates/qrow-thrift/src/lib.rs").write_text("pub fn t() {}\n")

            target = root / "target"
            for rel in (
                "CACHEDIR.TAG",
                "qtest/runs/r1/summary.json",
                "package/Qrow.tar.gz",
                "platform/plan.json",
                "native-transfer.tar",
                "debug/qrow",
                "debug/incremental/qrow/s.bin",
                "debug/examples/tooltip-layout",
                "debug/deps/libgpui_base-0123456789abcdef.rlib",
                "debug/deps/libgpui_base-0123456789abcdef.rmeta",
                "debug/deps/libgpui_base-0123456789abcdef.d",
                "debug/deps/libqrow_thrift-0123456789abcdef.rlib",
                "debug/deps/libqrow_test_support-0123456789abcdef.rlib",
                "debug/deps/libqrow_core-0123456789abcdef.rlib",
                "debug/deps/libqrow-0123456789abcdef.rlib",
                "debug/deps/libqrow_build_info-0123456789abcdef.rlib",
                "debug/deps/ui-0123456789abcdef",
                "debug/deps/ui-0123456789abcdef.exe",
                "debug/deps/serde_derive-0123456789abcdef.dylib",
                "debug/deps/serde_derive-0123456789abcdef.dll",
                "debug/deps/serde_derive-0123456789abcdef.pdb",
                "debug/.fingerprint/gpui-base-0123456789abcdef/lib-gpui_base",
                "debug/.fingerprint/qrow-0123456789abcdef/bin-qrow",
                "debug/.fingerprint/qrow-core-0123456789abcdef/lib-qrow_core",
                "debug/.fingerprint/qrow-build-info-0123456789abcdef/lib-qrow_build_info",
                "debug/build/qrow-0123456789abcdef/out/resource.lib",
                "debug/build/ring-0123456789abcdef/out/libring.a",
                "release/deps/libgpui_base-fedcba9876543210.rlib",
                "release/qrow",
            ):
                path = target / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"x")

            rust_cache.prune(root, target, keep_profiles=())

            self.assertTrue((target / "CACHEDIR.TAG").exists())
            self.assertTrue((target / rust_cache.MTIMES_FILE).exists())
            self.assertFalse((target / "qtest").exists())
            self.assertFalse((target / "package").exists())
            self.assertFalse((target / "platform").exists())
            self.assertFalse((target / "native-transfer.tar").exists())
            self.assertFalse((target / "debug/qrow").exists())
            self.assertFalse((target / "debug/incremental").exists())
            self.assertFalse((target / "debug/examples").exists())
            self.assertTrue((target / "debug/deps/libgpui_base-0123456789abcdef.rlib").exists())
            self.assertTrue((target / "debug/deps/libgpui_base-0123456789abcdef.rmeta").exists())
            self.assertFalse((target / "debug/deps/libgpui_base-0123456789abcdef.d").exists())
            self.assertTrue((target / "debug/deps/libqrow_thrift-0123456789abcdef.rlib").exists())
            self.assertTrue((target / "debug/deps/libqrow_test_support-0123456789abcdef.rlib").exists())
            self.assertFalse((target / "debug/deps/libqrow_core-0123456789abcdef.rlib").exists())
            self.assertFalse((target / "debug/deps/libqrow-0123456789abcdef.rlib").exists())
            self.assertFalse((target / "debug/deps/libqrow_build_info-0123456789abcdef.rlib").exists())
            self.assertFalse((target / "debug/deps/ui-0123456789abcdef").exists())
            self.assertFalse((target / "debug/deps/ui-0123456789abcdef.exe").exists())
            self.assertTrue((target / "debug/deps/serde_derive-0123456789abcdef.dylib").exists())
            self.assertTrue((target / "debug/deps/serde_derive-0123456789abcdef.dll").exists())
            self.assertFalse((target / "debug/deps/serde_derive-0123456789abcdef.pdb").exists())
            self.assertTrue((target / "debug/.fingerprint/gpui-base-0123456789abcdef/lib-gpui_base").exists())
            self.assertFalse((target / "debug/.fingerprint/qrow-0123456789abcdef").exists())
            self.assertFalse((target / "debug/.fingerprint/qrow-core-0123456789abcdef").exists())
            self.assertFalse((target / "debug/.fingerprint/qrow-build-info-0123456789abcdef").exists())
            self.assertFalse((target / "debug/build/qrow-0123456789abcdef").exists())
            self.assertTrue((target / "debug/build/ring-0123456789abcdef/out/libring.a").exists())
            self.assertTrue((target / "release/deps/libgpui_base-fedcba9876543210.rlib").exists())
            self.assertFalse((target / "release/qrow").exists())

            # With keep_profiles=("release",), debug is dropped while release stays.
            rust_cache.prune(root, target, keep_profiles=("release",))
            self.assertFalse((target / "debug").exists())
            self.assertTrue((target / "release/deps/libgpui_base-fedcba9876543210.rlib").exists())

    def test_cache_key_keeps_restore_prefix_when_cargo_toml_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "Cargo.toml").write_text('[package]\nname = "demo"\nversion = "0.6.0"\n')
            (root / "Cargo.lock").write_text("version = 4\n")
            key1, restore1 = rust_cache.cache_keys("native-linux-x86_64", root)
            (root / "Cargo.toml").write_text('[package]\nname = "demo"\nversion = "0.7.0"\n')
            key2, restore2 = rust_cache.cache_keys("native-linux-x86_64", root)
            self.assertNotEqual(key1, key2)
            self.assertEqual(restore1, restore2)
            self.assertTrue(key1.startswith(restore1))
            self.assertTrue(key2.startswith(restore2))

    @staticmethod
    def _copy_repo_toolchain(root):
        toolchain = rust_cache.ROOT / "rust-toolchain.toml"
        if toolchain.is_file():
            shutil.copy2(toolchain, root / "rust-toolchain.toml")

    def test_cargo_soundness_reuses_unchanged_vendor_crate_and_rebuilds_modified_one(self):
        if not shutil.which("cargo"):
            self.skipTest("cargo is required")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self._copy_repo_toolchain(root)
            (root / "vendor/dep/src").mkdir(parents=True)
            (root / "vendor/dep/Cargo.toml").write_text(
                '[package]\nname = "dep"\nversion = "0.1.0"\nedition = "2024"\n'
            )
            dep_lib = root / "vendor/dep/src/lib.rs"
            dep_lib.write_text("pub fn value() -> u32 { 41 }\n")
            (root / "src").mkdir()
            (root / "Cargo.toml").write_text(
                '[package]\nname = "qrow"\nversion = "0.1.0"\nedition = "2024"\n'
                '[dependencies]\ndep = { path = "vendor/dep" }\n'
            )
            (root / "src/main.rs").write_text('fn main() { println!("{}", dep::value()); }\n')

            excluded_env = {"RUSTC_WRAPPER", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"}
            env = {key: value for key, value in os.environ.items() if key not in excluded_env}
            subprocess.run(["cargo", "build"], cwd=root, env=env, capture_output=True, text=True, check=True)
            rust_cache.prune(root, root / "target", keep_profiles=())

            # Simulate a fresh git checkout that sets newer mtimes on all files.
            future_ns = dep_lib.stat().st_mtime_ns + 5_000_000_000
            os.utime(dep_lib, ns=(future_ns, future_ns))
            os.utime(root / "vendor/dep/Cargo.toml", ns=(future_ns, future_ns))
            stats = rust_cache.restore_mtimes(root, root / "target")
            self.assertEqual(stats["aligned"], 2)

            rebuild = subprocess.run(["cargo", "build"], cwd=root, env=env, capture_output=True, text=True, check=True)
            self.assertNotIn("Compiling dep", rebuild.stderr)
            self.assertIn("Compiling qrow", rebuild.stderr)
            out1 = subprocess.run([str(root / "target/debug/qrow")], capture_output=True, text=True, check=True).stdout
            self.assertEqual(out1.strip(), "41")

            # Simulate clock skew where a changed file's mtime falls strictly
            # between the earlier source mtime and the later Cargo fingerprint
            # timestamp (Finding 1 regression).
            fp_files = [
                path
                for meta in (root / "target/debug/.fingerprint", root / "target/debug/build")
                if meta.is_dir()
                for path in meta.rglob("*")
                if path.is_file()
            ]
            self.assertTrue(fp_files)
            max_fp_ns = max(path.stat().st_mtime_ns for path in fp_files)
            source_ns = dep_lib.stat().st_mtime_ns
            between_ns = source_ns + max(1, (max_fp_ns - source_ns) // 2)
            if between_ns >= max_fp_ns:
                # Ensure a clear gap between source_ns and max_fp_ns.
                future_fp = source_ns + 10_000_000_000
                for path in fp_files:
                    os.utime(path, ns=(future_fp, future_fp))
                between_ns = source_ns + 5_000_000_000
            dep_lib.write_text("pub fn value() -> u32 { 42 }\n")
            os.utime(dep_lib, ns=(between_ns, between_ns))
            stats2 = rust_cache.restore_mtimes(root, root / "target")
            self.assertEqual(stats2["touched"], 1)
            self.assertGreaterEqual(stats2["invalidated"], 1)

            rebuild2 = subprocess.run(["cargo", "build"], cwd=root, env=env, capture_output=True, text=True, check=True)
            self.assertIn("Compiling dep", rebuild2.stderr)
            out2 = subprocess.run([str(root / "target/debug/qrow")], capture_output=True, text=True, check=True).stdout
            self.assertEqual(out2.strip(), "42")

    def test_cargo_soundness_preserves_watched_local_and_registry_directories(self):
        if not shutil.which("cargo"):
            self.skipTest("cargo is required")
        with tempfile.TemporaryDirectory() as directory:
            tmp = Path(directory)
            root = tmp / "proj"
            cargo_home = tmp / "cargo-home"
            watched_reg = cargo_home / "registry/src/index.example-00000000/fake-assets-0.1.0/assets/icons"
            watched_reg.mkdir(parents=True)
            (watched_reg / "icon.svg").write_text("<svg/>\n")
            (watched_reg.parents[1] / ".cargo-ok").write_text('{"v":1}')

            (root / "vendor/dep/src").mkdir(parents=True)
            self._copy_repo_toolchain(root)
            (root / "vendor/dep/assets").mkdir(parents=True)
            (root / "vendor/dep/assets/a.txt").write_text("hello\n")
            (root / "vendor/dep/Cargo.toml").write_text(
                '[package]\nname = "dep"\nversion = "0.1.0"\nedition = "2024"\n'
            )
            (root / "vendor/dep/build.rs").write_text(
                'fn main() {\n'
                f'    println!("cargo:rerun-if-changed={watched_reg.resolve().as_posix()}");\n'
                '    println!("cargo:rerun-if-changed=assets");\n'
                '    println!("cargo:rerun-if-changed=build.rs");\n'
                '}\n'
            )
            (root / "vendor/dep/src/lib.rs").write_text("pub fn value() -> u32 { 7 }\n")
            (root / "src").mkdir()
            (root / "Cargo.toml").write_text(
                '[package]\nname = "qrow"\nversion = "0.1.0"\nedition = "2024"\n'
                '[dependencies]\ndep = { path = "vendor/dep" }\n'
            )
            (root / "src/main.rs").write_text('fn main() { println!("{}", dep::value()); }\n')

            excluded_env = {"RUSTC_WRAPPER", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"}
            env = {key: value for key, value in os.environ.items() if key not in excluded_env}
            env["CARGO_HOME"] = str(cargo_home)

            subprocess.run(["cargo", "build"], cwd=root, env=env, capture_output=True, text=True, check=True)
            old_cargo_home = os.environ.get("CARGO_HOME")
            os.environ["CARGO_HOME"] = str(cargo_home)
            try:
                rust_cache.prune(root, root / "target", keep_profiles=())
                # Simulate a clean CI runner: wipe CARGO_HOME/registry and set newer checkout mtimes.
                shutil.rmtree(cargo_home / "registry")
                future_ns = (root / "vendor/dep/assets/a.txt").stat().st_mtime_ns + 10_000_000_000
                for p in list((root / "vendor").rglob("*")) + [root / "vendor"]:
                    os.utime(p, ns=(future_ns, future_ns))

                stats = rust_cache.restore_mtimes(root, root / "target")
                self.assertEqual(stats["registry_restored"], 1)
                self.assertTrue((watched_reg / "icon.svg").is_file())

                rebuild = subprocess.run(["cargo", "build"], cwd=root, env=env, capture_output=True, text=True, check=True)
                self.assertNotIn("Compiling dep", rebuild.stderr)
                self.assertIn("Compiling qrow", rebuild.stderr)
            finally:
                if old_cargo_home is None:
                    os.environ.pop("CARGO_HOME", None)
                else:
                    os.environ["CARGO_HOME"] = old_cargo_home

    def test_unit_based_cargo_layout_prunes_snapshots_and_invalidates(self):
        with tempfile.TemporaryDirectory() as directory:
            tmp = Path(directory)
            root = tmp / "proj"
            cargo_home = tmp / "cargo-home"
            watched = cargo_home / "registry/src/index.example-00000000/fake-assets-0.1.0/assets"
            ignored = cargo_home / "registry/src/index.example-00000000/ignored-0.1.0/assets"
            watched.mkdir(parents=True)
            ignored.mkdir(parents=True)
            (watched / "icon.svg").write_text("<svg/>\n")
            (ignored / "other.svg").write_text("<svg/>\n")

            (root / "vendor/dep/src").mkdir(parents=True)
            (root / "vendor/dep/Cargo.toml").write_text('[package]\nname = "dep"\nversion = "0.1.0"\n')
            dep_lib = root / "vendor/dep/src/lib.rs"
            dep_lib.write_text("pub fn v() -> u32 { 1 }\n")

            target = root / "target"
            (target / "debug/build/qrow/0123456789abcdef/out").mkdir(parents=True)
            (target / "debug/build/qrow/0123456789abcdef/out/libqrow.rlib").write_bytes(b"q")
            (target / "debug/build/dep/fedcba9876543210/fingerprint").mkdir(parents=True)
            (target / "debug/build/dep/fedcba9876543210/fingerprint/run-build-script-build-script-build").write_text("1")
            (target / "debug/build/dep/fedcba9876543210/run").mkdir(parents=True)
            (target / "debug/build/dep/fedcba9876543210/run/stdout").write_text(
                f"cargo:rerun-if-changed={watched.resolve().as_posix()}\n"
            )
            # Build-script binary units must survive pruning.
            (target / "debug/build/dep/1111111111111111/fingerprint").mkdir(parents=True)
            (target / "debug/build/dep/1111111111111111/fingerprint/build-script-build-script-build").write_text("1")
            (target / "debug/build/dep/1111111111111111/out").mkdir(parents=True)
            (target / "debug/build/dep/1111111111111111/out/build_script_build").write_bytes(b"bin")
            # Test executable units must be pruned even for cached packages.
            (target / "debug/build/dep/2222222222222222/fingerprint").mkdir(parents=True)
            (target / "debug/build/dep/2222222222222222/fingerprint/test-lib-dep").write_text("1")
            (target / "debug/build/dep/2222222222222222/out").mkdir(parents=True)
            (target / "debug/build/dep/2222222222222222/out/dep-2222222222222222").write_bytes(b"test")
            # Files inside OUT_DIR (`out/`) must not be read as build-script directives.
            (target / "debug/build/dep/out").mkdir(parents=True)
            (target / "debug/build/dep/out/output").write_text(
                f"cargo:rerun-if-changed={ignored.resolve().as_posix()}\n"
            )

            old_cargo_home = os.environ.get("CARGO_HOME")
            os.environ["CARGO_HOME"] = str(cargo_home)
            try:
                rust_cache.prune(root, target, keep_profiles=())
                self.assertFalse((target / "debug/build/qrow").exists())
                self.assertTrue((target / "debug/build/dep/fedcba9876543210").exists())
                self.assertTrue((target / "debug/build/dep/1111111111111111/out/build_script_build").exists())
                self.assertFalse((target / "debug/build/dep/2222222222222222").exists())

                shutil.rmtree(cargo_home / "registry")
                stats = rust_cache.restore_mtimes(root, target)
                self.assertEqual(stats["registry_restored"], 1)
                self.assertTrue((watched / "icon.svg").is_file())
                self.assertFalse((ignored / "other.svg").exists())

                dep_lib.write_text("pub fn v() -> u32 { 2 }\n")
                stats2 = rust_cache.restore_mtimes(root, target)
                self.assertEqual(stats2["touched"], 1)
                self.assertGreaterEqual(stats2["invalidated"], 1)
                self.assertFalse((target / "debug/build/dep").exists())
            finally:
                if old_cargo_home is None:
                    os.environ.pop("CARGO_HOME", None)
                else:
                    os.environ["CARGO_HOME"] = old_cargo_home


if __name__ == "__main__":
    unittest.main()
