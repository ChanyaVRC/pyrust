#!/usr/bin/env python3
"""Unit tests for the base-vs-PR stdout equality check in tools/benchmark_compare.py (#4255)."""

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

TOOLS_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS_DIR))
import benchmark_compare  # noqa: E402

PY = Path("fake-python")
PR = Path("fake-pr")
BASE = Path("fake-base")


def _fake_runner(outputs: "dict[Path, str]", failing: "set[Path] | None" = None):
    failing = failing or set()

    def fake(program: Path, script: Path):
        if program in failing:
            raise RuntimeError(f"command failed: {program} {script}")
        return 0.001, outputs[program]

    return fake


def _run_benchmark(outputs, failing=None, warmup=True, root=None):
    root = root or Path(tempfile.gettempdir())
    script = root / "crates" / "pyrust" / "tests" / "cases" / "cat" / "test_x.py"
    fake = _fake_runner(outputs, failing)
    with mock.patch.object(benchmark_compare, "run_once_capture", fake):
        return benchmark_compare.benchmark(
            root=root,
            python_bin=PY,
            pyrust_bin=PR,
            scripts=[script],
            iterations=2,
            warmup=warmup,
            base_bin=BASE,
        )


class StdoutEqualityTests(unittest.TestCase):
    def test_matching_stdout_passes(self):
        out = {PY: "1\n2\n", PR: "1\n2\n", BASE: "1\n2\n"}
        for warmup in (True, False):
            rows = _run_benchmark(out, warmup=warmup)
            self.assertEqual(len(rows), 1)
            self.assertTrue(rows[0].has_base)
            self.assertEqual(len(rows[0].base_samples), 2)

    def test_mismatch_fails_with_diff_excerpt(self):
        out = {PY: "42\n", PR: "41\n", BASE: "42\n"}
        for warmup in (True, False):
            with self.assertRaises(benchmark_compare.StdoutMismatchError) as ctx:
                _run_benchmark(out, warmup=warmup)
            msg = str(ctx.exception)
            self.assertIn("test_x.py", msg)
            self.assertIn("-42", msg)
            self.assertIn("+41", msg)
            self.assertIn("base stdout", msg)
            self.assertIn("pr stdout", msg)

    def test_trailing_newline_difference_is_reported(self):
        out = {PY: "x", PR: "x\n", BASE: "x"}
        with self.assertRaises(benchmark_compare.StdoutMismatchError) as ctx:
            _run_benchmark(out)
        self.assertIn("repr", str(ctx.exception))

    def test_base_unsupported_script_is_skipped_not_mismatched(self):
        out = {PY: "a\n", PR: "a\n", BASE: "ignored\n"}
        rows = _run_benchmark(out, failing={BASE})
        self.assertFalse(rows[0].has_base)

    def test_long_diff_is_truncated(self):
        base = "".join(f"line {i}\n" for i in range(500))
        pr = "".join(f"other {i}\n" for i in range(500))
        msg = benchmark_compare.format_stdout_mismatch("s.py", "b", "p", base, pr)
        self.assertIn("more diff lines omitted", msg)
        self.assertLess(len(msg.splitlines()), 80)

    def test_run_once_capture_returns_real_stdout(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "hello.py"
            script.write_text("print('hello')\n", encoding="utf-8")
            elapsed, out = benchmark_compare.run_once_capture(Path(sys.executable), script)
            self.assertGreaterEqual(elapsed, 0.0)
            self.assertEqual(out.strip(), "hello")
            self.assertGreaterEqual(benchmark_compare.run_once(Path(sys.executable), script), 0.0)


if __name__ == "__main__":
    unittest.main()
