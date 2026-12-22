"""CI ownership, dependency order, source identity, and release artifact promotion."""
from pathlib import Path
import re
import shlex
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/qtest"))
sys.path.insert(0, str(ROOT / "scripts/ci"))
import catalog  # noqa: E402
import cli  # noqa: E402
import platforms  # noqa: E402

VALIDATION = ".github/workflows/test.yml"
TEST = ".github/workflows/test.yml"
RELEASE = ".github/workflows/release.yml"


def read(path):
    return (ROOT / path).read_text()


def job(name, path=VALIDATION):
    match = re.search(rf"^  {re.escape(name)}:\n(?P<body>.*?)(?=^  [a-z0-9-]+:\n|\Z)",
                      read(path), re.MULTILINE | re.DOTALL)
    if match is None:
        raise AssertionError(f"{path} has no job {name}")
    return match.group("body")


def needs(body):
    match = re.search(r"^    needs: (?:\[(.*)\]|(\S+))$", body, re.MULTILINE)
    return [name.strip() for name in (match.group(1) or match.group(2)).split(",")] if match else []


class ValidationGraphTests(unittest.TestCase):
    def test_native_tests_start_after_their_build_and_the_final_gate_needs_everything(self):
        targets = [target for target in platforms.TARGETS.values() if target.supported]
        for target in targets:
            key = target.name.replace("_", "-")
            build, test = job("build-" + key), job("test-" + key)
            self.assertEqual(needs(build), ["plan"])
            self.assertIn(f"if: contains(fromJSON(needs.plan.outputs.targets), '{target.name}')", build)
            # A native test does not wait for common validation. ci-required needs both.
            self.assertEqual(needs(test), ["plan", "build-" + key])
            self.assertEqual(platforms.TEST_JOB.format(key), "test-" + key)
            self.assertIn("runs-on: " + target.build_runner, build)
            self.assertIn("runs-on: " + target.runner, test)
            self.assertIn(f"native.py build --target {target.name} ", build)
            self.assertEqual(f"rust-target: {target.triple}" in build, target.build_runner != target.runner)
            for body in (build, test):
                self.assertIn("ref: ${{ inputs.ref || github.sha }}", body)
                self.assertNotIn("if: inputs.full", body)
            self.assertIn("name: prepared-" + target.name, build)
            self.assertIn("name: prepared-" + target.name, test)
            self.assertIn("name: candidate-" + target.name, test)
            self.assertNotIn("rust-cache-restore", test)
            self.assertNotIn("rust-cache-save", test)
            if target.system == "windows":
                for body in (build, test):
                    self.assertIn('UV_NO_DEV: "1"', body)
        self.assertEqual(needs(job("common-required")), ["plan", "common"])
        self.assertEqual(set(needs(job("ci-required"))), {"plan", "common-required", *("test-" + t.name.replace("_", "-") for t in targets)})
        self.assertIn("platforms.py gate", job("ci-required"))
        self.assertIn('--targets "$TARGETS"', job("ci-required"))
        self.assertIn("always()", job("common-required"))
        self.assertIn("always()", job("ci-required"))
        self.assertIn("verify-common evidence", job("common-required"))
        self.assertIn("platforms.py verify evidence", job("ci-required"))

    def test_windows_launcher_keeps_nested_uv_commands_out_of_dev_dependencies(self):
        self.assertIn('set "UV_NO_DEV=1"', read("qtest.cmd"))
        self.assertIn("setlocal", read("qtest.cmd"))

    def test_pull_requests_qualify_one_target_and_the_merge_queue_qualifies_all(self):
        supported = [name for name, target in platforms.TARGETS.items() if target.supported]
        self.assertIn("merge_group:", read(TEST))
        self.assertEqual(platforms.tier("pull_request"), "pr")
        self.assertEqual(platforms.tier("merge_group"), "merge")
        for event in ("push", "schedule", "workflow_dispatch"):
            self.assertEqual(platforms.tier(event), "full")
        self.assertEqual(platforms.tier("pull_request", full=True), "full")
        self.assertEqual(platforms.native_targets("pr"), ["linux-x86_64"])
        self.assertNotIn("windows-x86_64", platforms.native_targets("pr"))
        for selected in ("merge", "full"):
            self.assertIn("windows-x86_64", platforms.native_targets(selected))
            self.assertIn("windows-arm64", platforms.native_targets(selected))
        self.assertEqual(platforms.native_targets("merge"), supported)
        self.assertEqual(platforms.native_targets("full"), supported)
        self.assertEqual(platforms.outputs("merge_group")["full"], "false")
        self.assertEqual(platforms.outputs("push")["full"], "true")
        # Full-mode work comes only from the plan, never from the event name.
        self.assertNotIn("inputs.full || github.event_name", read(TEST))
        self.assertIn("platforms.py outputs --event", job("plan"))

    def test_gate_requires_selected_tests_and_rejects_unselected_runs(self):
        def results(**overrides):
            value = {"plan": {"result": "success"}, "common-required": {"result": "success"}}
            for name in platforms.native_targets("full"):
                value[platforms.TEST_JOB.format(name.replace("_", "-"))] = {"result": "skipped"}
            value.update({key.replace("_", "-"): {"result": result} for key, result in overrides.items()})
            return value
        full = platforms.native_targets("full")
        platforms.gate(results(test_linux_x86_64="success"), ["linux-x86_64"], "pr", "pull_request")
        platforms.gate(results(), [], "static", "pull_request")
        everything = {f"test_{name.replace('-', '_')}": "success" for name in full}
        platforms.gate(results(**everything), full, "full", "push")
        platforms.gate(results(**everything), full, "merge", "merge_group")
        failures = [
            (results(test_linux_x86_64="failure"), ["linux-x86_64"], "pr", "pull_request"),
            (results(test_linux_x86_64="success", common_required="failure"), ["linux-x86_64"], "pr", "pull_request"),
            (results(test_linux_x86_64="success", test_macos_arm64="success"), ["linux-x86_64"], "pr", "pull_request"),
            (results(test_linux_x86_64="success"), full, "full", "push"),
            (results(**everything), ["macos-arm64"], "full", "push"),
            (results(test_linux_x86_64="success"), ["linux-x86_64", "windows-x86_64"], "pr", "pull_request"),
            # Only a pull request can select fewer than all targets.
            (results(test_linux_x86_64="success"), ["linux-x86_64"], "pr", "push"),
            (results(), [], "static", "push"),
            (results(), [], "static", "merge_group"),
            # The static level runs no native test, and its target list must be empty.
            (results(test_linux_x86_64="success"), [], "static", "pull_request"),
            (results(test_linux_x86_64="success"), ["linux-x86_64"], "static", "pull_request"),
        ]
        for value, targets, selected, event in failures:
            with self.subTest(targets=targets, tier=selected, event=event), self.assertRaises(ValueError):
                platforms.gate(value, targets, selected, event)

    def test_pull_requests_that_cannot_change_a_build_run_only_static_checks(self):
        light = ["docs/ci.md", "README.md", "AGENTS.md", "scripts/README.md", "scripts/tests/test_workflows.py",
                 ".github/workflows/maintenance.yml", ".github/workflows/release.yml", "scripts/ci/rust_caches.py",
                 ".agents/skills/x/SKILL.md", ".claude", "website/index.html", "website/media/hero.webp",
                 ".github/workflows/website.yml"]
        self.assertTrue(platforms.static_only(light))
        self.assertEqual(platforms.tier("pull_request", paths=light), "static")
        outputs = platforms.outputs("pull_request", paths=light)
        self.assertEqual(outputs["targets"], "[]")
        self.assertEqual(outputs["common_jobs"], '["static"]')
        self.assertEqual([item["job"] for item in platforms.common_matrix("static")["include"]], ["static"])
        heavy = ["src/lib.rs", "Cargo.lock", "tests/ui/queries.rs", "tests/fixture/server/Oidc.java",
                 ".github/workflows/test.yml", ".github/actions/ci-setup/action.yml", "scripts/ci/platforms.py",
                 "scripts/qtest/runner.py", "scripts/e2e/trino.py", ".config/nextest.toml",
                 # A vendored crate can embed its README in the build.
                 "vendor/reqwest/README.md", "docs"]
        for path in heavy:
            with self.subTest(path=path):
                self.assertFalse(platforms.static_only([*light, path]))
                self.assertEqual(platforms.tier("pull_request", paths=[*light, path]), "pr")
        self.assertFalse(platforms.static_only([]))
        self.assertEqual(platforms.tier("pull_request", paths=[]), "pr")
        # main and release runs always qualify everything.
        for event in ("push", "schedule", "workflow_dispatch", "merge_group"):
            self.assertNotEqual(platforms.tier(event, paths=light), "static")
        plan = job("plan")
        self.assertIn("fetch-depth: 2", plan)
        self.assertIn("--changed-since HEAD^1", plan)
        self.assertIn('--jobs "$JOBS"', job("common-required"))
        self.assertIn("if: needs.plan.outputs.targets != '[]'", job("ci-required"))

    def test_a_file_moved_into_a_static_directory_selects_the_complete_level(self):
        import os
        import subprocess
        import tempfile
        env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def git(*args):
                subprocess.run(["git", "-c", "user.name=Synthetic", "-c", "user.email=synthetic@example.invalid", *args],
                               cwd=root, env=env, check=True, capture_output=True)
            git("init", "-q")
            (root / "tests").mkdir()
            (root / "tests/format.sql").write_text("SELECT 1;\n" * 20)
            (root / "docs").mkdir()
            (root / "docs/ci.md").write_text("synthetic\n")
            git("add", ".")
            git("commit", "-qm", "base")
            git("mv", "tests/format.sql", "docs/format with space.sql")
            git("commit", "-qm", "move")
            with patch.dict(os.environ, env, clear=True):
                paths = platforms.changed_paths("HEAD^1", root)
            self.assertEqual(sorted(paths), ["docs/format with space.sql", "tests/format.sql"])
            self.assertEqual(platforms.tier("pull_request", paths=paths), "pr")

    def test_cache_cleanup_knows_every_current_cache_key(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location("rust_caches", ROOT / "scripts/ci/rust_caches.py")
        rust_caches = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(rust_caches)
        keys = set(re.findall(r"shared-key: (native-[a-z0-9_-]+)", read(VALIDATION)))
        self.assertIn("shared-key: common-${{ matrix.cache }}", job("common"))
        self.assertIn("matrix.job != 'static'", job("common"))
        caches = {item["cache"] for item in platforms.common_matrix()["include"] if item["job"] != "static"}
        keys |= {"common-" + name for name in caches}
        self.assertEqual(keys, rust_caches.CURRENT_KEYS)

    def test_server_ui_runs_beside_headless_ui_and_shares_its_cache(self):
        matrix = {item["job"]: item for item in platforms.common_matrix()["include"]}
        self.assertEqual(matrix["server-ui"]["cache"], "headless-ui")
        self.assertTrue(matrix["server-ui"]["prepare"] and matrix["headless-ui"]["prepare"])
        # Every cache has exactly one saving job: the job that owns its name.
        owners = [name for name, item in matrix.items() if item["cache"] == name and name != "static"]
        self.assertEqual(sorted(owners), sorted({item["cache"] for name, item in matrix.items() if name != "static"}))
        self.assertIn("matrix.cache == matrix.job", job("common"))
        self.assertIn("matrix.job == 'server-ui'", job("common"))
        # The UI timing stress stays with the binaries that headless-ui prepares.
        self.assertIn("matrix.job == 'headless-ui'", job("common"))

    def test_intel_macos_compiles_on_apple_silicon_and_tests_on_intel(self):
        intel = platforms.TARGETS["macos-x86_64"]
        self.assertEqual(intel.build_runner, platforms.TARGETS["macos-arm64"].runner)
        self.assertEqual(intel.runner, "macos-15-intel")
        self.assertEqual([t.name for t in platforms.TARGETS.values() if t.supported and t.build_runner != t.runner],
                         ["macos-x86_64"])

    def test_builds_use_all_runner_cores(self):
        self.assertNotIn("CARGO_BUILD_JOBS", read(VALIDATION))

    def test_no_legacy_scheduler_or_workflow_remains(self):
        self.assertFalse((ROOT / ".github/workflows/checks.yml").exists())
        self.assertFalse(hasattr(catalog, "CI_JOBS"))
        self.assertFalse((ROOT / ".github/workflows/platforms.yml").exists())
        self.assertIn("workflow_call:", read(TEST))
        self.assertNotIn("uses: ./.github/workflows/", read(TEST))
        self.assertIn("uses: ./.github/workflows/test.yml", job("validation", RELEASE))
        self.assertNotIn("workflows/checks.yml", read(RELEASE))
        self.assertIn("platforms.py verify evidence", job("ci-required"))

    def test_backend_has_no_ui_dependency_or_feature(self):
        self.assertEqual(platforms.COMMON["backend"], ["backend", "postgres-core", "trino-core"])
        for name in platforms.COMMON["backend"]:
            suite = catalog.suites_for_platform("linux")[name]
            self.assertNotIn("linux-app-libs", suite.requires)
            commands = [*suite.builds, *(s.command for s in suite.steps if s.nextest_filter)]
            self.assertTrue(commands)
            self.assertTrue(all("--no-default-features" in command for command in commands))
            self.assertTrue(all("ui-test" not in command for command in commands))

    def test_portable_scenarios_have_one_owner_and_native_has_only_os_assertions(self):
        self.assertEqual(set(platforms.COMMON), {"static", "core", "backend", "headless-ui", "server-ui", "performance"})
        owned = [name for suites in platforms.COMMON.values() for name in suites]
        self.assertEqual(len(owned), len(set(owned)))
        self.assertEqual(set(platforms.COMMON["headless-ui"]), {"clippy-app", "app-unit", "ui"})
        self.assertEqual(set(platforms.COMMON["server-ui"]), {"e2e", "postgres-ui", "trino-ui"})
        for target in platforms.TARGETS.values():
            if not target.supported:
                continue
            suites = platforms.suites(target)
            self.assertEqual(suites, platforms.suites(target, True))
            self.assertTrue(({"windows-unit", "windows-storage", "package-smoke"} if target.system == "windows" else {"native-storage", "package-smoke"}) <= set(suites))
            self.assertFalse(set(suites) & {"unit", "ui", "backend", "postgres", "trino", "e2e"})
            if target.system == "macos":
                self.assertTrue({"desktop", "native-font", "native-ui", "native-assistant"} <= set(suites))
        self.assertIn("--fail-under-lines", catalog.SUITES["coverage"].steps[1].command)
        self.assertIn("80", catalog.SUITES["coverage"].steps[1].command)
        self.assertIn("perf", platforms.COMMON["performance"])
        self.assertIn("--all-targets", catalog.suites_for_platform("macos")["clippy-native"].steps[0].command)

    def test_all_local_suites_have_ci_coverage_or_explicit_equivalents(self):
        owned = {name for suites in platforms.COMMON.values() for name in suites}
        owned.update(name for target in platforms.TARGETS.values() if target.supported for name in platforms.suites(target))
        # Production lint/package builds run in the build phase. Measurements
        # run once per baseline host in full mode. Local convenience suites
        # partition into CI suites instead of running again.
        owned.update({"clippy-native", "package", "linux-package", "windows-package", "perf-ui", "perf-e2e", "perf-package",
                      "perf-kyuubi", "perf-postgres", "perf-trino"})
        equivalents = {"unit": {"coverage", "app-unit"}, "postgres": {"postgres-core", "postgres-ui"},
                       "trino": {"trino-core", "trino-ui"}, "perf-app": {"perf-package"}}
        self.assertTrue(all(replacement <= owned for replacement in equivalents.values()))
        self.assertEqual(owned | equivalents.keys(), set(catalog.SUITES))

    def test_conditional_headless_assertions_keep_their_macos_branch(self):
        definitions = catalog.suites_for_platform("macos")
        for relative in ("tests/ui/queries.rs", "tests/ui/metadata.rs", "tests/ui/assistant_sql.rs", "tests/e2e/assistant.rs"):
            source = read(relative)
            expression = definitions["native-assistant" if "/e2e/" in relative else "native-ui"].steps[0].nextest_filter
            for position in re.finditer(r'cfg!\(target_os = "macos"\)', source):
                function = list(re.finditer(r"^fn (\w+)\(", source[:position.start()], re.MULTILINE))[-1][1]
                self.assertIn(function, expression)

    def test_evidence_does_not_upload_extracted_test_binaries(self):
        validation = read(VALIDATION)
        self.assertEqual(validation.count("            target/qtest/runs/\n"),
                         validation.count("            !target/qtest/runs/**/prepared/*/target/**\n"))
        for exclusion in (
            "            !target/qtest/runs/**/fixture/kyuubi-jars/**\n",
            "            !target/qtest/runs/**/fixture/engine-work/**\n",
            "            !target/qtest/runs/**/fixture/spark-work/**\n",
            "            !target/qtest/runs/**/fixture/spark-executor-logs/**\n",
            "            !target/qtest/runs/**/fixture/zookeeper/**\n",
            "            !target/qtest/runs/**/fixture/classes/**\n",
            "            !target/qtest/runs/**/fixture/*.jar\n",
        ):
            self.assertEqual(validation.count("            target/qtest/runs/\n"), validation.count(exclusion))
        self.assertEqual(validation.count("name: candidate-"), 2 * sum(t.supported for t in platforms.TARGETS.values()) + 1)
        for target in platforms.TARGETS.values():
            if target.supported:
                body = job("build-" + target.name.replace("_", "-"))
                self.assertIn("compression-level: 0", body)
                self.assertNotIn("path: target/package/\n", body)
                if target.system == "macos":
                    self.assertIn('QROW_SKIP_DMG: "true"', body)

    def test_runs_share_source_and_forks_need_no_secrets(self):
        validation = read(VALIDATION)
        self.assertNotIn("secrets.", validation)
        self.assertIn("${{ github.workflow }}-validation-", validation)
        self.assertNotIn("head.repo.full_name", validation)
        self.assertIn("converted_to_draft", read(TEST))
        self.assertIn("!github.event.pull_request.draft", job("plan", TEST))
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", read(TEST))
        self.assertIn("--repeat 100", job("common"))
        self.assertIn("--reuse-builds", job("common"))
        self.assertIn("cold-cache", read(TEST))
        self.assertIn("full: true", job("validation", RELEASE))
        # Releases restore the caches of main. The weekly scheduled run stays cold
        # and has its own concurrency group, so a push to main cannot replace it.
        self.assertNotIn("cold-cache", job("validation", RELEASE))
        self.assertEqual(re.findall(r'cron: "([^"]+)"', read(TEST)), ["17 2 * * 0"])
        self.assertIn("github.event_name == 'schedule'", job("common"))
        self.assertIn("github.event_name == 'schedule' && 'weekly'", read(TEST))
        # A skipped draft run must not cancel the run of the ready pull request.
        self.assertIn("${{ github.event.pull_request.draft && '-draft' || '' }}", read(TEST))

    def test_release_only_cache_targets_keep_only_release_dependencies(self):
        for target in platforms.TARGETS.values():
            if not target.supported:
                continue
            build = job("build-" + target.name.replace("_", "-"))
            with self.subTest(target=target.name):
                self.assertEqual("keep-profiles: release" in build, target.name in platforms.RELEASE_ONLY_CACHE_TARGETS)
                if target.name in platforms.RELEASE_ONLY_CACHE_TARGETS:
                    self.assertEqual(build.count("keep-profiles: release"), 2)
                self.assertGreater(build.index("uses: ./.github/actions/rust-cache-save"), build.rindex("upload-artifact@"))
        self.assertNotIn("macos-arm64", platforms.RELEASE_ONLY_CACHE_TARGETS)
        self.assertNotIn(platforms.PR_TARGETS[0], platforms.RELEASE_ONLY_CACHE_TARGETS)

    def test_caches_have_single_saving_owners_and_tests_only_download_artifacts(self):
        validation = read(VALIDATION)
        self.assertNotIn("Swatinem/rust-cache@", validation)
        saving_keys = []
        for match in re.finditer(r"^  ([a-z0-9-]+):\n(.*?)(?=^  [a-z0-9-]+:\n|\Z)", validation, re.MULTILINE | re.DOTALL):
            name, body = match.group(1), match.group(2)
            if "uses: ./.github/actions/rust-cache-save" in body:
                key_match = re.search(r"shared-key: (.+)", body)
                self.assertIsNotNone(key_match, f"Saving job {name} must declare shared-key")
                saving_keys.append(key_match.group(1))
        self.assertEqual(len(saving_keys), len(set(saving_keys)))
        for line in validation.splitlines():
            if "save-if:" in line:
                self.assertIn("github.ref == 'refs/heads/main' && github.event_name == 'push'", line)
        maintenance = read(".github/workflows/maintenance.yml")
        self.assertIn("workflow_dispatch:", maintenance)
        self.assertIn("workflow_run:", maintenance)
        self.assertIn("workflows: [test]", maintenance)
        self.assertIn("branches: [main]", maintenance)
        self.assertIn("workflow_run.event == 'push'", maintenance)
        self.assertIn("head_repository.full_name == github.repository", maintenance)
        self.assertIn("actions: write", maintenance)
        self.assertIn("scripts/ci/rust_caches.py", maintenance)
        self.assertNotIn("ref:", job("cache-cleanup", ".github/workflows/maintenance.yml"))
        self.assertNotIn("cache-cleanup:", validation)
        self.assertNotIn("cache-cleanup:", read(RELEASE))
        self.assertNotIn("actions: write", validation)

    def test_report_only_perf_jobs_run_only_on_main_pushes_and_do_not_block_gates(self):
        ci_needs = set(needs(job("ci-required")))
        common_needs = set(needs(job("common-required")))
        for perf_job in ("perf-backend", "perf-macos-arm64"):
            body = job(perf_job)
            self.assertNotIn(perf_job, ci_needs)
            self.assertNotIn(perf_job, common_needs)
            self.assertIn("if: github.ref == 'refs/heads/main' && github.event_name == 'push'", body)
            self.assertIn("uses: ./.github/actions/rust-cache-restore", body)
            self.assertNotIn("uses: ./.github/actions/rust-cache-save", body)
            self.assertIn("--report-only", body)
        self.assertEqual(needs(job("perf-backend")), ["plan"])
        self.assertEqual(needs(job("perf-macos-arm64")), ["plan", "build-macos-arm64"])
        macos_perf = job("perf-macos-arm64")
        self.assertIn("./qtest install cargo-nextest", macos_perf)
        self.assertLess(macos_perf.index("./qtest install cargo-nextest"), macos_perf.index("./qtest run "))

    def test_workflow_qtest_invocations_parse_with_qtest_cli(self):
        parser = cli.parser()
        pattern = re.compile(r"(?:\./qtest|python scripts/qtest)\s+([^\n#]+)")
        invocations = []
        for workflow in sorted((ROOT / ".github/workflows").glob("*.yml")):
            for line_no, line in enumerate(workflow.read_text(encoding="utf-8").splitlines(), 1):
                match = pattern.search(line)
                if not match:
                    continue
                raw = re.split(r"\s*(?:\|\||&&|\||;)\s*", match.group(1), maxsplit=1)[0]
                argv = [token for token in shlex.split(raw) if not re.fullmatch(r"\$\{[^}]+\}", token)]
                invocations.append((workflow.relative_to(ROOT).as_posix(), line_no, raw, argv))
        self.assertGreaterEqual(len(invocations), 10)
        for path, line_no, raw, argv in invocations:
            with self.subTest(location=f"{path}:{line_no}", command=raw):
                try:
                    parser.parse_args(argv)
                except SystemExit as error:
                    self.fail(f"Invalid qtest invocation at {path}:{line_no}: {raw!r} (exit {error.code})")

    def test_docker_prefetch_reads_all_pinned_server_images(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location("prefetch_docker", ROOT / "scripts/ci/prefetch_docker.py")
        prefetch = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(prefetch)
        images = [image for _, image in prefetch.collect_images(ROOT)]
        for expected in ("apache/kyuubi:", "apache/spark:", "osixia/openldap:", "zookeeper:", "postgres:", "trinodb/trino:", "adobe/s3mock:"):
            self.assertTrue(any(image.startswith(expected) for image in images), expected)
        self.assertIn("python3 scripts/ci/prefetch_docker.py", job("common"))

    def test_linux_setup_splits_build_and_runtime_packages_and_aligns_lld_flags(self):
        setup = read(".github/actions/ci-setup/action.yml")
        self.assertIn("app-build:", setup)
        self.assertIn("app-runtime:", setup)
        self.assertIn("RUSTFLAGS=-C link-arg=-fuse-ld=lld", setup)
        self.assertIn("--no-install-recommends", setup)
        self.assertIn("--no-install-recommends", read("scripts/ci/linux-build-deps.sh"))
        self.assertIn("app-build:", job("common"))
        self.assertIn('app-build: "true"', job("build-linux-x86-64"))
        self.assertIn('app-runtime: "true"', job("test-linux-x86-64"))
        self.assertIn('app-build: "true"', job("build-linux-arm64"))
        self.assertIn('app-runtime: "true"', job("test-linux-arm64"))



class ReleaseWorkflowTests(unittest.TestCase):
    def test_release_promotes_qualified_candidates_without_cargo_builds(self):
        for name in ("dmg", "linux", "windows"):
            body = job(name, RELEASE)
            prerequisites = needs(body) or re.findall(r"^      - (\S+)$", body.split("strategy:")[0], re.MULTILINE)
            self.assertEqual(prerequisites, ["resolve-target", "validation"])
            self.assertNotIn("cargo build", body)
            self.assertIn("receipt", body)
            self.assertIn("sha256", body)
            self.assertIn("platform-evidence-", body)
        dmg = job("dmg", RELEASE)
        for architecture, runner in (("arm64", "macos-15"), ("x86_64", "macos-15-intel")):
            self.assertIn(f"arch: {architecture}\n            runner: {runner}", dmg)
        self.assertIn("scripts/package/dmg.py build", dmg)
        self.assertIn("hdiutil imageinfo", dmg)
        self.assertIn("scripts/package/qualify.py dist --dmg", dmg)
        self.assertIn("lipo -archs", dmg)
        self.assertIn('cp "$dmg_path" "dist/Qrow-${RELEASE_VERSION}.dmg"', dmg)
        windows = job("windows", RELEASE)
        self.assertIn("-setup.exe", windows)
        # The portable archive must match the qualified receipt, like the installer.
        self.assertIn('assert receipt["portable_sha256"] == hashlib.sha256(portable.read_bytes()).hexdigest()', windows)
        self.assertIn("candidate/*-setup.exe\n            candidate/*-windows-*.zip\n", windows)
        publish = job("publish", RELEASE)
        for architecture in ("x86_64", "aarch64"):
            self.assertIn(f'"dist/Qrow-${{RELEASE_VERSION}}-windows-{architecture}-setup.exe"', publish)
            self.assertIn(f'"dist/Qrow-${{RELEASE_VERSION}}-windows-{architecture}.zip"', publish)
        self.assertIn("./*-setup.exe ./*-windows-*.zip > SHA256SUMS", publish)
        for target in ("windows-x86_64", "windows-arm64"):
            self.assertIn(f"name: candidate-{target}\n          path: |\n            target/package/*-setup.exe\n"
                          "            target/package/*-windows-*.zip\n", read(TEST))
        self.assertIn("merge-multiple: true", job("publish", RELEASE))
        self.assertIn("Select the workflow branch at the candidate commit", job("resolve-target", RELEASE))

    def test_release_signs_checksums_before_publication(self):
        publish = job("publish", RELEASE)
        self.assertIn("environment: release", publish)
        self.assertIn("RELEASE_SIGNING_KEY: ${{ secrets.RELEASE_SIGNING_KEY }}", publish)
        # A release without the key must fail; an unsigned release would block app updates.
        self.assertIn('if [ -z "$RELEASE_SIGNING_KEY" ]; then', publish)
        sign = publish.index("name: sign-checksums")
        create = publish.index("name: publish-github-release")
        self.assertLess(sign, create)
        self.assertIn('-t "Qrow release $RELEASE_TAG"', publish[sign:create])
        self.assertIn("release_args+=(dist/SHA256SUMS dist/SHA256SUMS.minisig)", publish)
        # CI checks the signature with the committed public key before and after upload.
        trusted = 'grep --fixed-strings --line-regexp "Trusted comment: Qrow release $RELEASE_TAG"'
        self.assertEqual(publish.count("minisign -V -p assets/release/minisign.pub"), 2)
        self.assertEqual(publish.count(trusted), 2)
        self.assertIn('cmp dist/SHA256SUMS.minisig "$verification_dir/SHA256SUMS.minisig"', publish)
        self.assertLess(publish.index("--draft\n"), publish.index("--draft=false"))
        public_key = read("assets/release/minisign.pub").splitlines()[1]
        # Users verify downloads with the key in the installation guide.
        self.assertEqual(read("docs/installation.md").count(public_key), 2)

    def test_aur_gets_each_release_after_publication(self):
        binary, source = job("aur", RELEASE), job("aur-source", RELEASE)
        # Both channels update the binary package. Only stable releases update qrow.
        self.assertNotIn("if:", binary.split("steps:")[0])
        self.assertIn("if: inputs.channel == 'stable'", source.split("steps:")[0])
        self.assertIn("--package bin --sums", binary)
        self.assertIn('--package source --commit "$TARGET_SHA"', source)
        for body in (binary, source):
            self.assertEqual(needs(body), ["resolve-target", "publish"])
            self.assertIn("environment: release", body)
            self.assertIn("AUR_SSH_PRIVATE_KEY: ${{ secrets.AUR_SSH_PRIVATE_KEY }}", body)
            # The package is built and checked before the push.
            self.assertLess(body.index("sh scripts/package/aur-build.sh aur"),
                            body.index("sh scripts/package/aur-push.sh aur"))
        # Only the pinned host key is trusted.
        push = read("scripts/package/aur-push.sh")
        self.assertIn("StrictHostKeyChecking=yes", push)
        self.assertIn("aur.archlinux.org ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEuBKrPzbawxA/k2g6NcyV5jmqwJ2s+zpgZGZ7tpLIcN",
                      push)
        self.assertNotIn("ssh-keyscan", push)



class WebsiteWorkflowTests(unittest.TestCase):
    def test_only_main_deploys_the_website(self):
        path = ".github/workflows/website.yml"
        workflow = read(path)
        self.assertIn("permissions:\n  contents: read\n", workflow)
        build, deploy = job("build", path), job("deploy", path)
        # Pull requests build the site without the rights to publish it.
        self.assertNotIn("pages: write", build)
        self.assertIn("--exclude README.md --exclude make-og.sh --exclude optimize-media.sh website/ _site/", build)
        # The site serves install.sh. Every other shell script in website/ is a maintenance script.
        scripts = {path.name for path in (ROOT / "website").glob("*.sh")}
        self.assertEqual(scripts - {"install.sh"}, {"make-og.sh", "optimize-media.sh"})
        deploys = "github.ref == 'refs/heads/main' && github.event_name != 'pull_request'"
        self.assertIn(f"if: {deploys}", deploy)
        # A run that cannot deploy must not share the deploy group: it would replace a pending deployment.
        self.assertIn(f"group: website-${{{{ {deploys} && 'deploy' || github.ref }}}}", workflow)
        self.assertIn("cancel-in-progress: ${{ github.ref != 'refs/heads/main' || github.event_name == 'pull_request' }}",
                      workflow)
        self.assertEqual(needs(deploy), ["build"])
        self.assertIn("pages: write", deploy)
        self.assertIn("name: github-pages", deploy)
        for page in ("og:url", "og:image", "canonical"):
            self.assertRegex(read("website/index.html"), rf'"{page}"[^>]*"https://qrow\.dev/')

    def test_website_downloads_name_the_release_files(self):
        # The website links each data-asset suffix to Qrow-VERSION-SUFFIX of the latest release.
        page = read("website/index.html")
        suffixes = set(re.findall(r'data-asset="([^"]+)"', page))
        workflow = read(".github/workflows/release.yml")
        start = workflow.index('release create "$RELEASE_TAG"')
        files = workflow[start:workflow.index("--repo", start)]
        uploads = set(re.findall(r'"dist/Qrow-\$\{RELEASE_VERSION\}-([^"]+)"', files))
        self.assertEqual(len(uploads), 8)
        self.assertLessEqual(suffixes, uploads)
        # The page has one download for each system and processor, as in the PRIMARY table of the script.
        script = read("website/install.js")
        start = script.index("const PRIMARY")
        primary = re.findall(r'(?:arm|x86): "([^"]+)"', script[start:script.index("};", start)])
        self.assertEqual(len(primary), 6)
        self.assertEqual(suffixes, set(primary))

    def test_website_includes_x_conversion_pixel(self):
        page = read("website/index.html")
        head_match = re.search(r"<head>(.*?)</head>", page, re.DOTALL)
        self.assertIsNotNone(head_match)
        head = head_match.group(1)
        self.assertEqual(head.count("https://static.ads-twitter.com/uwt.js"), 1)
        self.assertEqual(head.count("twq('config','ro0gv');"), 1)
        self.assertEqual(page.count("https://static.ads-twitter.com/uwt.js"), 1)
        self.assertEqual(page.count("twq('config','ro0gv');"), 1)


if __name__ == "__main__":
    unittest.main()
