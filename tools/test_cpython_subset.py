#!/usr/bin/env python3
"""Deterministic unit tests for tools/cpython_subset.py (#4284).

Runs quickly on Ubuntu, Windows, and macOS without requiring CPython's
``Lib/test`` directory or a compiled ``pyrust`` binary on the test host.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

TOOLS_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS_DIR))
import cpython_subset  # noqa: E402


def _run_cli(
    args: list[str], *, env: dict[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    run_env = os.environ.copy() if env is None else env.copy()
    return subprocess.run(
        [sys.executable, str(TOOLS_DIR / "cpython_subset.py"), *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        encoding="utf-8",
        errors="replace",
        env=run_env,
        check=False,
    )


def _create_mock_lib_test(root: Path, *, as_test_pkg: bool = True) -> Path:
    lib_test = root / "test" if as_test_pkg else root / "mock_lib_test"
    lib_test.mkdir(parents=True, exist_ok=True)
    if as_test_pkg:
        (lib_test / "__init__.py").write_text("", encoding="utf-8")

    # Passing test that also asserts BROWSER="" and PYTHONDONTWRITEBYTECODE="1"
    # are propagated to child subprocesses.
    (lib_test / "test_pass_env.py").write_text(
        "import os\n"
        "import unittest\n"
        "\n"
        "class EnvCheckTest(unittest.TestCase):\n"
        "    def test_safe_env(self):\n"
        "        self.assertEqual(os.environ.get('BROWSER'), '')\n"
        "        self.assertEqual(os.environ.get('PYTHONDONTWRITEBYTECODE'), '1')\n",
        encoding="utf-8",
    )

    # Failing test (standard unittest failure -> exit code 1 -> FAIL).
    (lib_test / "test_fail_case.py").write_text(
        "import unittest\n"
        "\n"
        "class FailingTest(unittest.TestCase):\n"
        "    def test_mismatch(self):\n"
        "        self.assertEqual(1, 2, 'deliberate mismatch marker')\n",
        encoding="utf-8",
    )

    # Package test (like test_json / test_tomllib in CPython Lib/test).
    pkg = lib_test / "test_pkg_pass"
    pkg.mkdir()
    (pkg / "__init__.py").write_text(
        "import unittest\n"
        "\n"
        "class PkgTest(unittest.TestCase):\n"
        "    def test_ok(self):\n"
        "        self.assertTrue(True)\n",
        encoding="utf-8",
    )

    # Timeout test (sleeps longer than per-test timeout).
    (lib_test / "test_slow_timeout.py").write_text(
        "import time\n"
        "import unittest\n"
        "\n"
        "class SlowTest(unittest.TestCase):\n"
        "    def test_sleep(self):\n"
        "        time.sleep(10.0)\n",
        encoding="utf-8",
    )

    # Crash/error test (non-1 exit code like Rust panic 101 -> ERROR).
    (lib_test / "test_crash_error.py").write_text(
        "import sys\n"
        "sys.stderr.write('thread main panicked at fatal mock error\\n')\n"
        "sys.exit(101)\n",
        encoding="utf-8",
    )

    return lib_test


class AllowListTests(unittest.TestCase):
    def test_checked_in_allow_list_is_valid_and_unblocked(self):
        entries = cpython_subset.load_allow_list(cpython_subset.DEFAULT_ALLOW_FILE)
        self.assertGreaterEqual(len(entries), 15)
        self.assertEqual(len(entries), len(set(entries)))
        for name in entries:
            self.assertIsNone(
                cpython_subset.blocked_reason(name),
                f"checked-in allow-list entry {name!r} tripped safety blocklist",
            )

    def test_parse_comments_blank_lines_and_inline_comments(self):
        text = (
            "\n"
            "# Header comment\n"
            "  test_bisect   # inline comment\n"
            "\n"
            "test_heapq\n"
            "   # another comment\n"
            "test_json\n"
        )
        entries = cpython_subset.parse_allow_list(text)
        self.assertEqual(entries, ["test_bisect", "test_heapq", "test_json"])

    def test_parse_rejects_duplicates(self):
        text = "test_bisect\ntest_heapq\ntest_bisect\n"
        with self.assertRaises(cpython_subset.AllowListError) as ctx:
            cpython_subset.parse_allow_list(text)
        self.assertIn("duplicate", str(ctx.exception).lower())
        self.assertIn("test_bisect", str(ctx.exception))

    def test_parse_rejects_invalid_module_names(self):
        for bad in ("../test_bisect", "test/bisect", "test_bisect.py", "123_bad"):
            with self.subTest(bad=bad):
                with self.assertRaises(cpython_subset.AllowListError):
                    cpython_subset.parse_allow_list(bad + "\n")


class BlocklistTests(unittest.TestCase):
    BLOCKED_SAMPLES = (
        "test_webbrowser",
        "test_wsgiref",
        "test_tkinter",
        "test_tk",
        "test_ttk_guionly",
        "test_ttk_textonly",
        "test_tcl",
        "test_idle",
        "test_turtle",
        "test_turtledemo",
        "test_pydoc",
        "test_antigravity",
        "test_urllib2net",
        "test_urllibnet",
        "test_smtpnet",
        "test_ftplib",
        "test_poplib",
        "test_imaplib",
        "test_nntplib",
        "test_xmlrpc_net",
        "test_ssl",
        "test_socket",
        "test_socketserver",
    )

    def test_parse_allow_list_rejects_blocked_tests(self):
        for name in self.BLOCKED_SAMPLES:
            with self.subTest(name=name):
                self.assertTrue(cpython_subset.is_blocked_test(name))
                with self.assertRaises(cpython_subset.BlockedTestError) as ctx:
                    cpython_subset.parse_allow_list(f"{name}\n")
                self.assertIn(name, str(ctx.exception))

    def test_cli_refuses_allow_file_containing_blocked_test(self):
        with tempfile.TemporaryDirectory() as tmp:
            allow_file = Path(tmp) / "bad.allow"
            allow_file.write_text("test_bisect\ntest_webbrowser\n", encoding="utf-8")
            # Even --list must reject blocked entries.
            proc = _run_cli(["--allow-file", str(allow_file), "--list"])
            self.assertEqual(proc.returncode, 2)
            self.assertIn("test_webbrowser", proc.stderr)
            self.assertIn("blocked", proc.stderr.lower())

    def test_direct_runner_defense_in_depth_returns_blocked_without_spawning(self):
        with tempfile.TemporaryDirectory() as tmp:
            lib_test = _create_mock_lib_test(Path(tmp))
            # Create a dummy test_webbrowser.py that would fail if executed.
            (lib_test / "test_webbrowser.py").write_text(
                "raise SystemExit('MUST NEVER EXECUTE')\n", encoding="utf-8"
            )
            with mock.patch.object(cpython_subset.subprocess, "run") as run_mock:
                result = cpython_subset.run_single_test(
                    Path(sys.executable),
                    lib_test,
                    "test_webbrowser",
                    timeout_s=5.0,
                )
            run_mock.assert_not_called()
            self.assertEqual(result.status, cpython_subset.STATUS_BLOCKED)
            self.assertIn("blocked", result.diagnostic.lower())


class MissingLibTestTests(unittest.TestCase):
    def test_explicit_nonexistent_lib_test_exits_cleanly_with_diagnostic(self):
        with tempfile.TemporaryDirectory() as tmp:
            missing_dir = Path(tmp) / "does_not_exist_lib_test"
            proc = _run_cli(
                [
                    "--pyrust",
                    sys.executable,
                    "--cpython-lib-test",
                    str(missing_dir),
                ]
            )
            self.assertEqual(proc.returncode, 2)
            self.assertIn("not found", proc.stderr.lower())
            self.assertIn("--cpython-lib-test", proc.stderr)

    def test_auto_detect_missing_lib_test_raises_actionable_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake_stdlib = Path(tmp) / "empty_stdlib"
            fake_stdlib.mkdir()
            with mock.patch.object(
                cpython_subset.sysconfig,
                "get_paths",
                return_value={"stdlib": str(fake_stdlib)},
            ):
                with self.assertRaises(cpython_subset.MissingLibTestError) as ctx:
                    cpython_subset.resolve_cpython_lib_test(None, env={})
            msg = str(ctx.exception)
            self.assertIn("CPython Lib/test", msg)
            self.assertIn("--cpython-lib-test", msg)
            self.assertIn("CPYTHON_LIB_TEST", msg)

    def test_cpython_lib_test_env_var_resolution_and_validation(self):
        with tempfile.TemporaryDirectory() as tmp:
            existing = Path(tmp) / "test"
            existing.mkdir()
            resolved = cpython_subset.resolve_cpython_lib_test(
                None, env={"CPYTHON_LIB_TEST": str(existing)}
            )
            self.assertEqual(resolved, existing)

            missing = Path(tmp) / "missing_env_dir"
            with self.assertRaises(cpython_subset.MissingLibTestError) as ctx:
                cpython_subset.resolve_cpython_lib_test(
                    None, env={"CPYTHON_LIB_TEST": str(missing)}
                )
            self.assertIn("CPYTHON_LIB_TEST", str(ctx.exception))


class HelperUnitTests(unittest.TestCase):
    def test_find_pyrust_binary_precedence(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            exe_name = (
                "pyrust.exe" if sys.platform.startswith("win") else "pyrust"
            )
            cargo_bin = tmp_path / "cargo_target" / "debug" / exe_name
            cargo_bin.parent.mkdir(parents=True)
            cargo_bin.write_text("", encoding="utf-8")

            explicit = tmp_path / "custom_pyrust"
            self.assertEqual(
                cpython_subset.find_pyrust_binary(explicit, env={"PYRUST_BIN": "/x"}),
                explicit,
            )
            self.assertEqual(
                cpython_subset.find_pyrust_binary(
                    None, env={"PYRUST_BIN": str(explicit)}
                ),
                explicit,
            )
            self.assertEqual(
                cpython_subset.find_pyrust_binary(
                    None,
                    repo_root=tmp_path,
                    env={"CARGO_TARGET_DIR": str(tmp_path / "cargo_target")},
                ),
                cargo_bin,
            )
            self.assertEqual(
                cpython_subset.find_pyrust_binary(None, repo_root=tmp_path, env={}),
                tmp_path / "target" / "debug" / exe_name,
            )

    def test_extract_diagnostic_truncates_long_stderr(self):
        long_err = "ValueError: " + ("x" * 500) + "\n"
        diag = cpython_subset.extract_diagnostic(long_err, max_chars=80)
        self.assertLessEqual(len(diag), 80)
        self.assertTrue(diag.endswith("..."))
        self.assertTrue(diag.startswith("ValueError:"))

    def test_invalid_timeout_exits_2(self):
        proc = _run_cli(["--timeout", "0", "--list"])
        self.assertEqual(proc.returncode, 2)
        self.assertIn("--timeout", proc.stderr)


class EndToEndMockRunnerTests(unittest.TestCase):
    def test_list_and_filter_work_without_lib_test(self):
        proc = _run_cli(["--list", "--filter", "bisect"])
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stdout.strip().splitlines(), ["test_bisect"])

        proc_dry = _run_cli(["--dry-run", "--filter", "heapq"])
        self.assertEqual(proc_dry.returncode, 0, proc_dry.stderr)
        self.assertEqual(proc_dry.stdout.strip().splitlines(), ["test_heapq"])

    def test_end_to_end_statuses_env_summary_and_json_report(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            lib_test = _create_mock_lib_test(tmp_path, as_test_pkg=True)
            allow_file = tmp_path / "subset.allow"
            allow_file.write_text(
                "# Mock subset covering all non-blocked statuses\n"
                "test_pass_env\n"
                "test_pkg_pass\n"
                "test_fail_case\n"
                "test_slow_timeout\n"
                "test_crash_error\n"
                "test_missing_case\n",
                encoding="utf-8",
            )
            json_out = tmp_path / "report.json"

            # Poison BROWSER in the parent env to verify the runner overrides it to "".
            env = os.environ.copy()
            env["BROWSER"] = "should-be-cleared-by-runner"

            proc = _run_cli(
                [
                    "--pyrust",
                    sys.executable,
                    "--cpython-lib-test",
                    str(lib_test),
                    "--allow-file",
                    str(allow_file),
                    "--timeout",
                    "0.8",
                    "--json-out",
                    str(json_out),
                ],
                env=env,
            )
            # Non-zero exit because fail/timeout/error/missing occurred.
            self.assertEqual(proc.returncode, 1, proc.stderr)

            # Summary table must be printed FIRST on stdout.
            self.assertTrue(
                proc.stdout.startswith("=== CPython Lib/test Subset Summary ==="),
                proc.stdout,
            )
            self.assertIn(
                "Counts: total=6 PASS=2 FAIL=1 TIMEOUT=1 ERROR=1 MISSING=1 BLOCKED=0",
                proc.stdout,
            )
            self.assertIn("test_pass_env", proc.stdout)
            self.assertIn("test_pkg_pass", proc.stdout)
            self.assertIn("deliberate mismatch marker", proc.stdout)
            self.assertIn("timed out after 0.8s", proc.stdout)
            self.assertIn("panicked at fatal mock error", proc.stdout)

            # Validate structured JSON report.
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(report["schema_version"], 1)
            self.assertEqual(
                report["counts"],
                {
                    "total": 6,
                    "PASS": 2,
                    "FAIL": 1,
                    "TIMEOUT": 1,
                    "ERROR": 1,
                    "MISSING": 1,
                    "BLOCKED": 0,
                },
            )
            by_name = {item["name"]: item for item in report["results"]}
            self.assertEqual(by_name["test_pass_env"]["status"], "PASS")
            self.assertEqual(by_name["test_pkg_pass"]["status"], "PASS")
            self.assertEqual(by_name["test_fail_case"]["status"], "FAIL")
            self.assertEqual(by_name["test_slow_timeout"]["status"], "TIMEOUT")
            self.assertEqual(by_name["test_crash_error"]["status"], "ERROR")
            self.assertEqual(by_name["test_missing_case"]["status"], "MISSING")

    def test_flat_directory_layout_and_all_pass_exit_zero(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            lib_test = _create_mock_lib_test(tmp_path, as_test_pkg=False)
            allow_file = tmp_path / "subset.allow"
            allow_file.write_text("test_pass_env\ntest_pkg_pass\n", encoding="utf-8")

            proc = _run_cli(
                [
                    "--pyrust",
                    sys.executable,
                    "--cpython-lib-test",
                    str(lib_test),
                    "--allow-file",
                    str(allow_file),
                    "--filter",
                    "pass",
                ]
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertIn("Counts: total=2 PASS=2 FAIL=0", proc.stdout)

    def test_compare_baseline_detects_regressions_and_improvements(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            lib_test = _create_mock_lib_test(tmp_path, as_test_pkg=True)
            allow_file = tmp_path / "subset.allow"
            allow_file.write_text(
                "test_pass_env\ntest_fail_case\ntest_pkg_pass\n", encoding="utf-8"
            )
            baseline_path = tmp_path / "baseline.json"
            baseline_path.write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "results": [
                            # Was FAIL, now PASS -> improvement
                            {"name": "test_pass_env", "status": "FAIL"},
                            # Was PASS, now FAIL -> regression!
                            {"name": "test_fail_case", "status": "PASS"},
                            # Was PASS, still PASS -> unchanged
                            {"name": "test_pkg_pass", "status": "PASS"},
                            # No longer in run -> removed
                            {"name": "test_removed_old", "status": "FAIL"},
                        ],
                    }
                ),
                encoding="utf-8",
            )
            json_out = tmp_path / "compared.json"

            proc = _run_cli(
                [
                    "--pyrust",
                    sys.executable,
                    "--cpython-lib-test",
                    str(lib_test),
                    "--allow-file",
                    str(allow_file),
                    "--compare-baseline",
                    str(baseline_path),
                    "--json-out",
                    str(json_out),
                ]
            )
            # Regression detected -> exit code 1.
            self.assertEqual(proc.returncode, 1, proc.stderr)
            self.assertIn("=== Baseline Comparison ===", proc.stdout)
            self.assertIn("Regressions=1 Improvements=1", proc.stdout)
            self.assertIn("- test_fail_case: PASS -> FAIL", proc.stdout)
            self.assertIn("+ test_pass_env: FAIL -> PASS", proc.stdout)

            data = json.loads(json_out.read_text(encoding="utf-8"))
            cmp_data = data["baseline_comparison"]
            self.assertEqual(cmp_data["counts"]["regressions"], 1)
            self.assertEqual(cmp_data["counts"]["improvements"], 1)
            self.assertEqual(cmp_data["counts"]["removed"], 1)

    def test_compare_baseline_exits_zero_when_no_regressions(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            lib_test = _create_mock_lib_test(tmp_path, as_test_pkg=True)
            allow_file = tmp_path / "subset.allow"
            allow_file.write_text("test_pass_env\ntest_fail_case\n", encoding="utf-8")
            baseline_path = tmp_path / "baseline.json"
            baseline_path.write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "results": [
                            {"name": "test_pass_env", "status": "PASS"},
                            # Known baseline failure; unchanged -> no regression.
                            {"name": "test_fail_case", "status": "FAIL"},
                        ],
                    }
                ),
                encoding="utf-8",
            )

            proc = _run_cli(
                [
                    "--pyrust",
                    sys.executable,
                    "--cpython-lib-test",
                    str(lib_test),
                    "--allow-file",
                    str(allow_file),
                    "--compare-baseline",
                    str(baseline_path),
                ]
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertIn("Regressions=0 Improvements=0", proc.stdout)


if __name__ == "__main__":
    unittest.main()
