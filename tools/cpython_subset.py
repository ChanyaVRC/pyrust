#!/usr/bin/env python3
"""Opt-in curated CPython Lib/test subset pilot runner for PyRust (#4284).

This tool runs a curated, pure-offline subset of upstream CPython 3.12.3
``Lib/test`` modules (defined in ``tools/cpython_subset.allow``) against a
PyRust binary and reports a structured summary table, optional JSON report,
and optional baseline regression comparison.

It is strictly opt-in and non-gating: it is NOT run by default ``cargo test``
and does not require ``Lib/test`` to be installed on CI runners.

Safety guardrails
-----------------
- Always sets ``BROWSER=""`` and ``PYTHONDONTWRITEBYTECODE=1`` in child
  subprocess environments.
- Enforces a hard-coded blocklist of GUI, browser, interactive, and network
  CPython test modules (``test_webbrowser``, ``test_wsgiref``, ``test_tk*``,
  ``test_ttk*``, ``test_idle*``, ``test_turtle*``, ``test_pydoc*``,
  ``test_urllib*net``, ``test_socket*``, ``test_ssl*``, etc.) both when
  parsing the allow-list and as defense-in-depth before launching any
  subprocess.

Exit codes
----------
- ``0``: All executed tests passed, ``--list`` / ``--dry-run`` succeeded, or
  ``--compare-baseline`` detected zero regressions against the baseline.
- ``1``: One or more tests failed/timed out/errored/missing (or, with
  ``--compare-baseline``, one or more ``PASS -> non-PASS`` regressions).
- ``2``: Configuration or validation error (missing ``Lib/test`` directory,
  missing ``pyrust`` binary, invalid/blocked allow-list entry, invalid CLI
  arguments, or unreadable baseline file).

Usage examples
--------------
    python tools/cpython_subset.py --list
    python tools/cpython_subset.py --cpython-lib-test /path/to/cpython/Lib/test
    python tools/cpython_subset.py --pyrust target/debug/pyrust \\
        --cpython-lib-test /path/to/cpython/Lib/test --timeout 30 \\
        --filter json --json-out results.json
    python tools/cpython_subset.py --cpython-lib-test /path/to/cpython/Lib/test \\
        --compare-baseline baseline.json
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import subprocess
import sys
import sysconfig
import time
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Mapping, Sequence

TOOLS_DIR = Path(__file__).resolve().parent
DEFAULT_ALLOW_FILE = TOOLS_DIR / "cpython_subset.allow"
DEFAULT_TIMEOUT_SECONDS = 30.0
SCHEMA_VERSION = 1

STATUS_PASS = "PASS"
STATUS_FAIL = "FAIL"
STATUS_TIMEOUT = "TIMEOUT"
STATUS_ERROR = "ERROR"
STATUS_MISSING = "MISSING"
STATUS_BLOCKED = "BLOCKED"
ALL_STATUSES = (
    STATUS_PASS,
    STATUS_FAIL,
    STATUS_TIMEOUT,
    STATUS_ERROR,
    STATUS_MISSING,
    STATUS_BLOCKED,
)

# Exact CPython test modules prohibited for safety (GUI, browser, interactive,
# audio, or network/external-socket side effects).
BLOCKED_TESTS: dict[str, str] = {
    # Browser / GUI / interactive / audio
    "test_webbrowser": "browser/GUI",
    "test_wsgiref": "browser/network",
    "test_tk": "GUI (tkinter)",
    "test_tkinter": "GUI (tkinter)",
    "test_ttk": "GUI (ttk)",
    "test_ttk_guionly": "GUI (ttk)",
    "test_ttk_textonly": "GUI (ttk)",
    "test_tcl": "GUI (tcl/tk)",
    "test_idle": "GUI (IDLE)",
    "test_turtle": "GUI (turtle)",
    "test_turtledemo": "GUI (turtledemo)",
    "test_pydoc": "browser/interactive (pydoc)",
    "test_antigravity": "browser (antigravity)",
    "test_curses": "interactive terminal (curses)",
    "test_readline": "interactive terminal (readline)",
    "test_repl": "interactive REPL",
    "test_pyrepl": "interactive REPL",
    "test_winsound": "audio (winsound)",
    "test_ossaudiodev": "audio device",
    # Network / sockets / TLS / HTTP / mail / RPC
    "test_urllib": "network (urllib)",
    "test_urllib2": "network (urllib2)",
    "test_urllib2net": "external network (urllib2net)",
    "test_urllib2_localnet": "local network server (urllib2_localnet)",
    "test_urllibnet": "external network (urllibnet)",
    "test_urllib_response": "network (urllib_response)",
    "test_smtpnet": "external network (smtpnet)",
    "test_smtplib": "network (smtplib)",
    "test_ftplib": "network (ftplib)",
    "test_poplib": "network (poplib)",
    "test_imaplib": "network (imaplib)",
    "test_nntplib": "network (nntplib)",
    "test_xmlrpc": "network (xmlrpc)",
    "test_xmlrpc_net": "external network (xmlrpc_net)",
    "test_ssl": "network/TLS (ssl)",
    "test_socket": "network (socket)",
    "test_socketserver": "network (socketserver)",
    "test_httpservers": "network (httpservers)",
    "test_httplib": "network (httplib)",
    "test_asyncio": "network/event-loop (asyncio)",
    "test_asyncore": "network (asyncore)",
    "test_asynchat": "network (asynchat)",
    "test_telnetlib": "network (telnetlib)",
    "test_cgi": "network/HTTP (cgi)",
    "test_cgitb": "network/HTTP (cgitb)",
}

# Prefix blocklist catching variants and sub-suites (e.g. test_ttk*, test_idle*).
BLOCKED_PREFIXES: tuple[tuple[str, str], ...] = (
    ("test_webbrowser", "browser/GUI"),
    ("test_wsgiref", "browser/network"),
    ("test_tk", "GUI (tk/tkinter)"),
    ("test_ttk", "GUI (ttk)"),
    ("test_tcl", "GUI (tcl/tk)"),
    ("test_idle", "GUI (IDLE)"),
    ("test_turtle", "GUI (turtle)"),
    ("test_pydoc", "browser/interactive (pydoc)"),
    ("test_antigravity", "browser (antigravity)"),
    ("test_urllib2net", "external network"),
    ("test_urllibnet", "external network"),
    ("test_smtpnet", "external network"),
    ("test_xmlrpc_net", "external network"),
    ("test_socket", "network (socket)"),
    ("test_ssl", "network/TLS (ssl)"),
    ("test_http", "network (http)"),
    ("test_ftp", "network (ftp)"),
    ("test_pop", "network (pop)"),
    ("test_imap", "network (imap)"),
    ("test_nntp", "network (nntp)"),
    ("test_asyncio", "network (asyncio)"),
)

_MODULE_NAME_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
_DIAGNOSTIC_ERROR_RE = re.compile(
    r"(Error:|Exception:|FAIL:|ERROR:|Traceback|panicked at|AssertionError|ImportError|ModuleNotFoundError)"
)


class SubsetError(Exception):
    """Base error for configuration or validation failures."""


class AllowListError(SubsetError):
    """Raised when an allow-list file is unreadable, malformed, or has duplicates."""


class BlockedTestError(AllowListError):
    """Raised when one or more allow-list entries match the safety blocklist."""

    def __init__(self, blocked: list[tuple[str, str]]) -> None:
        self.blocked = blocked
        details = ", ".join(f"{name} ({reason})" for name, reason in blocked)
        super().__init__(
            "Refusing to allow GUI/browser/network test(s) blocked by safety policy: "
            f"{details}"
        )


class MissingLibTestError(SubsetError):
    """Raised when no valid CPython Lib/test directory is available."""


class MissingPyrustBinaryError(SubsetError):
    """Raised when the target pyrust binary cannot be found."""


class BaselineError(SubsetError):
    """Raised when a baseline comparison JSON file is missing or malformed."""


@dataclass
class TestResult:
    name: str
    status: str
    elapsed_s: float
    returncode: int | None = None
    diagnostic: str = ""
    target_path: str | None = None


@dataclass
class BaselineDiff:
    baseline_path: str
    regressions: list[tuple[str, str, str]] = field(default_factory=list)
    improvements: list[tuple[str, str, str]] = field(default_factory=list)
    changed: list[tuple[str, str, str]] = field(default_factory=list)
    new: list[tuple[str, str]] = field(default_factory=list)
    removed: list[tuple[str, str]] = field(default_factory=list)
    unchanged: list[tuple[str, str]] = field(default_factory=list)

    def to_dict(self) -> dict[str, object]:
        return {
            "baseline_path": self.baseline_path,
            "counts": {
                "regressions": len(self.regressions),
                "improvements": len(self.improvements),
                "changed": len(self.changed),
                "new": len(self.new),
                "removed": len(self.removed),
                "unchanged": len(self.unchanged),
            },
            "regressions": [
                {"name": n, "baseline": old, "current": new}
                for n, old, new in self.regressions
            ],
            "improvements": [
                {"name": n, "baseline": old, "current": new}
                for n, old, new in self.improvements
            ],
            "changed": [
                {"name": n, "baseline": old, "current": new}
                for n, old, new in self.changed
            ],
            "new": [{"name": n, "current": cur} for n, cur in self.new],
            "removed": [{"name": n, "baseline": old} for n, old in self.removed],
        }


def _normalize_for_blocklist(test_name: str) -> str:
    name = test_name.strip().lower()
    if name.startswith("test."):
        name = name[len("test.") :]
    if name.endswith(".py"):
        name = name[: -len(".py")]
    return name


def blocked_reason(test_name: str) -> str | None:
    """Return the blocklist reason if ``test_name`` is prohibited, else ``None``."""
    normalized = _normalize_for_blocklist(test_name)
    if normalized in BLOCKED_TESTS:
        return BLOCKED_TESTS[normalized]
    for prefix, reason in BLOCKED_PREFIXES:
        if normalized.startswith(prefix):
            return reason
    return None


def is_blocked_test(test_name: str) -> bool:
    """Return ``True`` if ``test_name`` is forbidden by the safety blocklist."""
    return blocked_reason(test_name) is not None


def parse_allow_list(
    text: str,
    *,
    source: str = "<allow-list>",
    check_blocklist: bool = True,
) -> list[str]:
    """Parse allow-list text into validated module names in order.

    Ignores blank lines and ``#`` comments. Rejects malformed module names,
    duplicates, and (when ``check_blocklist=True``) any GUI/browser/network
    blocked tests.
    """
    entries: list[str] = []
    seen: dict[str, int] = {}
    blocked: list[tuple[str, str]] = []

    for lineno, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.split("#", 1)[0].strip()
        if not line:
            continue
        if not _MODULE_NAME_RE.match(line):
            raise AllowListError(
                f"{source}:{lineno}: invalid test module name {line!r} "
                "(expected a single Python identifier like 'test_bisect')"
            )
        if line in seen:
            raise AllowListError(
                f"{source}:{lineno}: duplicate allow-list entry {line!r} "
                f"(first seen on line {seen[line]})"
            )
        seen[line] = lineno
        if check_blocklist:
            reason = blocked_reason(line)
            if reason is not None:
                blocked.append((line, reason))
        entries.append(line)

    if blocked:
        raise BlockedTestError(blocked)
    return entries


def load_allow_list(path: Path, *, check_blocklist: bool = True) -> list[str]:
    """Read and validate an allow-list file from disk."""
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise AllowListError(f"failed to read allow-list file {path}: {exc}") from exc
    return parse_allow_list(text, source=str(path), check_blocklist=check_blocklist)


def filter_tests(tests: Sequence[str], substring: str | None) -> list[str]:
    """Filter test module names by optional substring."""
    if not substring:
        return list(tests)
    return [name for name in tests if substring in name]


def find_repo_root() -> Path:
    return TOOLS_DIR.parent


def find_pyrust_binary(
    explicit: Path | None = None,
    *,
    repo_root: Path | None = None,
    env: Mapping[str, str] | None = None,
) -> Path:
    """Resolve the PyRust binary path (explicit > PYRUST_BIN > CARGO_TARGET_DIR > target/debug)."""
    if explicit is not None:
        return explicit

    env_map = os.environ if env is None else env
    exe_name = "pyrust.exe" if platform.system().lower().startswith("win") else "pyrust"

    pyrust_bin = env_map.get("PYRUST_BIN", "").strip()
    if pyrust_bin:
        return Path(pyrust_bin)

    cargo_target_dir = env_map.get("CARGO_TARGET_DIR", "").strip()
    if cargo_target_dir:
        candidate = Path(cargo_target_dir) / "debug" / exe_name
        if candidate.is_file():
            return candidate
        # Keep the configured CARGO_TARGET_DIR path if default target/debug does not exist.
        root = repo_root or find_repo_root()
        default_candidate = root / "target" / "debug" / exe_name
        if default_candidate.is_file():
            return default_candidate
        return candidate

    root = repo_root or find_repo_root()
    return root / "target" / "debug" / exe_name


def _query_python_stdlib_test(python_exe: str) -> Path | None:
    """Ask a Python executable for its ``<stdlib>/test`` path."""
    try:
        proc = subprocess.run(
            [
                python_exe,
                "-c",
                "import sysconfig, pathlib; "
                "p = sysconfig.get_paths().get('stdlib'); "
                "print(pathlib.Path(p) / 'test' if p else '')",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            encoding="utf-8",
            errors="replace",
            timeout=5,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if proc.returncode != 0:
        return None
    out = proc.stdout.strip()
    return Path(out) if out else None


def detect_host_lib_test(
    env: Mapping[str, str] | None = None,
) -> tuple[Path | None, list[Path]]:
    """Auto-detect a local CPython ``Lib/test`` directory.

    Checks ``PYRUST_PYTHON`` (when set) before falling back to the current
    Python interpreter's ``sysconfig.get_paths()['stdlib'] / 'test'``.
    Returns ``(found_dir_or_none, searched_paths)``.
    """
    env_map = os.environ if env is None else env
    searched: list[Path] = []

    pyrust_python = env_map.get("PYRUST_PYTHON", "").strip()
    if pyrust_python:
        py_test_dir = _query_python_stdlib_test(pyrust_python)
        if py_test_dir is not None:
            searched.append(py_test_dir)
            if py_test_dir.is_dir():
                return py_test_dir, searched

    stdlib = sysconfig.get_paths().get("stdlib")
    if stdlib:
        host_test_dir = Path(stdlib) / "test"
        if host_test_dir not in searched:
            searched.append(host_test_dir)
        if host_test_dir.is_dir():
            return host_test_dir, searched

    return None, searched


def resolve_cpython_lib_test(
    explicit: Path | None = None,
    *,
    env: Mapping[str, str] | None = None,
) -> Path:
    """Resolve and validate the CPython ``Lib/test`` directory.

    Precedence: ``--cpython-lib-test`` > ``CPYTHON_LIB_TEST`` env var > host
    Python ``<stdlib>/test`` auto-detection. Raises ``MissingLibTestError``
    with actionable instructions when absent.
    """
    env_map = os.environ if env is None else env

    if explicit is not None:
        if explicit.is_dir():
            return explicit
        raise MissingLibTestError(
            f"CPython Lib/test directory not found: {explicit}\n"
            "Provide a valid CPython 3.12.3 Lib/test directory via "
            "--cpython-lib-test <path> or set CPYTHON_LIB_TEST=<path>."
        )

    env_path = env_map.get("CPYTHON_LIB_TEST", "").strip()
    if env_path:
        candidate = Path(env_path)
        if candidate.is_dir():
            return candidate
        raise MissingLibTestError(
            f"CPYTHON_LIB_TEST points to a missing directory: {candidate}\n"
            "Update CPYTHON_LIB_TEST or pass --cpython-lib-test <path> pointing "
            "at a CPython 3.12.3 Lib/test directory."
        )

    detected, searched = detect_host_lib_test(env=env_map)
    if detected is not None:
        return detected

    searched_str = ", ".join(str(p) for p in searched) if searched else "<none>"
    raise MissingLibTestError(
        "CPython Lib/test directory was not found on this machine.\n"
        f"Searched: {searched_str}\n"
        "Many Python distributions (including uv standalone builds and slim CI images) "
        "omit Lib/test by default.\n"
        "To run the curated subset, pass --cpython-lib-test /path/to/cpython/Lib/test "
        "or set CPYTHON_LIB_TEST=/path/to/cpython/Lib/test.\n"
        "Use --list (or --dry-run) to inspect the allow-listed tests without Lib/test."
    )


def build_child_env(
    extra_pythonpath: Sequence[Path],
    *,
    base_env: Mapping[str, str] | None = None,
) -> dict[str, str]:
    """Construct the hardened subprocess environment for executing a test module."""
    env = dict(os.environ if base_env is None else base_env)
    # Mandatory safety guardrails: never launch a browser, never pollute Lib/test with .pyc.
    env["BROWSER"] = ""
    env["PYTHONDONTWRITEBYTECODE"] = "1"

    parts = [str(p) for p in extra_pythonpath]
    existing = env.get("PYTHONPATH", "").strip()
    if existing:
        parts.append(existing)
    env["PYTHONPATH"] = os.pathsep.join(parts)
    return env


def resolve_test_target(lib_test_dir: Path, test_name: str) -> tuple[Path | None, bool]:
    """Locate ``<test_name>.py`` or ``<test_name>/__init__.py`` inside ``lib_test_dir``."""
    file_target = lib_test_dir / f"{test_name}.py"
    if file_target.is_file():
        return file_target, False
    pkg_target = lib_test_dir / test_name / "__init__.py"
    if pkg_target.is_file():
        return pkg_target, True
    return None, False


def extract_diagnostic(stderr: str, stdout: str = "", max_chars: int = 180) -> str:
    """Extract a concise, single-line diagnostic excerpt from captured output."""
    text = stderr.strip() or stdout.strip()
    if not text:
        return ""

    raw_lines = [line.strip() for line in text.splitlines() if line.strip()]
    lines = [line for line in raw_lines if not set(line) <= {"-", "="}]
    if not lines:
        return ""

    error_line: str | None = None
    for line in reversed(lines):
        if _DIAGNOSTIC_ERROR_RE.search(line):
            error_line = line
            break

    last_line = lines[-1]
    if error_line and error_line != last_line:
        summary = f"{error_line} | {last_line}"
    elif error_line:
        summary = error_line
    elif len(lines) >= 2:
        summary = f"{lines[-2]} | {last_line}"
    else:
        summary = last_line

    summary = " ".join(summary.split())
    if len(summary) > max_chars:
        return summary[: max(0, max_chars - 3)] + "..."
    return summary


def classify_returncode(returncode: int) -> str:
    """Map subprocess exit code to PASS, FAIL, or ERROR."""
    if returncode == 0:
        return STATUS_PASS
    if returncode == 1:
        return STATUS_FAIL
    return STATUS_ERROR


def run_single_test(
    pyrust_bin: Path,
    lib_test_dir: Path,
    test_name: str,
    *,
    timeout_s: float = DEFAULT_TIMEOUT_SECONDS,
    base_env: Mapping[str, str] | None = None,
) -> TestResult:
    """Run one CPython Lib/test module in an isolated subprocess with guardrails."""
    # Defense-in-depth blocklist enforcement even if caller bypassed allow-list validation.
    reason = blocked_reason(test_name)
    if reason is not None:
        return TestResult(
            name=test_name,
            status=STATUS_BLOCKED,
            elapsed_s=0.0,
            returncode=None,
            diagnostic=f"blocked by safety policy ({reason})",
            target_path=None,
        )

    target_path, _is_pkg = resolve_test_target(lib_test_dir, test_name)
    if target_path is None:
        return TestResult(
            name=test_name,
            status=STATUS_MISSING,
            elapsed_s=0.0,
            returncode=None,
            diagnostic=f"not found under {lib_test_dir}",
            target_path=None,
        )

    is_test_pkg = (
        lib_test_dir.name == "test" and (lib_test_dir / "__init__.py").is_file()
    )
    if is_test_pkg:
        pythonpath_entries = [lib_test_dir.parent]
        module_arg = f"test.{test_name}"
        cwd = lib_test_dir.parent
    else:
        pythonpath_entries = [lib_test_dir]
        module_arg = test_name
        cwd = lib_test_dir

    cmd = [str(pyrust_bin), "-m", "unittest", module_arg]
    env = build_child_env(pythonpath_entries, base_env=base_env)

    start = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(cwd),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            encoding="utf-8",
            errors="replace",
            timeout=timeout_s,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        elapsed = time.perf_counter() - start
        stderr_str = _coerce_text(exc.stderr)
        stdout_str = _coerce_text(exc.stdout)
        diag = extract_diagnostic(stderr_str, stdout_str)
        timeout_msg = f"timed out after {timeout_s:g}s"
        if diag:
            timeout_msg = f"{timeout_msg}: {diag}"
        return TestResult(
            name=test_name,
            status=STATUS_TIMEOUT,
            elapsed_s=elapsed,
            returncode=None,
            diagnostic=timeout_msg[:180],
            target_path=str(target_path),
        )
    except OSError as exc:
        elapsed = time.perf_counter() - start
        return TestResult(
            name=test_name,
            status=STATUS_ERROR,
            elapsed_s=elapsed,
            returncode=None,
            diagnostic=f"failed to launch {pyrust_bin}: {exc}"[:180],
            target_path=str(target_path),
        )

    elapsed = time.perf_counter() - start
    status = classify_returncode(proc.returncode)
    diagnostic = ""
    if status != STATUS_PASS:
        diagnostic = extract_diagnostic(proc.stderr, proc.stdout)
        if not diagnostic:
            diagnostic = f"exited with code {proc.returncode}"

    return TestResult(
        name=test_name,
        status=status,
        elapsed_s=elapsed,
        returncode=proc.returncode,
        diagnostic=diagnostic,
        target_path=str(target_path),
    )


def _coerce_text(value: str | bytes | None) -> str:
    if value is None:
        return ""
    if isinstance(value, bytes):
        return value.decode("utf-8", errors="replace")
    return value


def run_subset(
    pyrust_bin: Path,
    lib_test_dir: Path,
    tests: Sequence[str],
    *,
    timeout_s: float = DEFAULT_TIMEOUT_SECONDS,
    base_env: Mapping[str, str] | None = None,
) -> list[TestResult]:
    """Execute all selected test modules sequentially and collect results."""
    return [
        run_single_test(
            pyrust_bin,
            lib_test_dir,
            name,
            timeout_s=timeout_s,
            base_env=base_env,
        )
        for name in tests
    ]


def summarize_counts(results: Sequence[TestResult]) -> dict[str, int]:
    counts: dict[str, int] = {"total": len(results)}
    for status in ALL_STATUSES:
        counts[status] = 0
    for result in results:
        counts[result.status] = counts.get(result.status, 0) + 1
    return counts


def load_baseline(path: Path) -> dict[str, str]:
    """Load test status mapping from a prior ``--json-out`` report."""
    try:
        raw = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise BaselineError(f"failed to read baseline file {path}: {exc}") from exc
    try:
        data = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise BaselineError(f"invalid JSON in baseline file {path}: {exc}") from exc

    if not isinstance(data, dict):
        raise BaselineError(f"baseline file {path} must contain a JSON object")

    mapping: dict[str, str] = {}
    if "results" in data:
        results = data["results"]
        if not isinstance(results, list):
            raise BaselineError(f"baseline file {path}: 'results' must be a list")
        for item in results:
            if (
                not isinstance(item, dict)
                or not isinstance(item.get("name"), str)
                or not isinstance(item.get("status"), str)
            ):
                raise BaselineError(
                    f"baseline file {path}: each result must have string 'name' and 'status'"
                )
            mapping[item["name"]] = item["status"]
        return mapping

    # Also accept a flat {"test_name": "PASS", ...} mapping.
    for key, val in data.items():
        if not isinstance(key, str) or not isinstance(val, str):
            raise BaselineError(
                f"baseline file {path}: expected 'results' list or string status mapping"
            )
        mapping[key] = val
    return mapping


def compare_with_baseline(
    results: Sequence[TestResult],
    baseline: Mapping[str, str],
    *,
    baseline_path: str = "<baseline>",
) -> BaselineDiff:
    """Compare current run results against a baseline status map."""
    diff = BaselineDiff(baseline_path=baseline_path)
    current_names: set[str] = set()

    for res in results:
        current_names.add(res.name)
        if res.name not in baseline:
            diff.new.append((res.name, res.status))
            continue
        old_status = baseline[res.name]
        if old_status == res.status:
            diff.unchanged.append((res.name, res.status))
        elif old_status == STATUS_PASS and res.status != STATUS_PASS:
            diff.regressions.append((res.name, old_status, res.status))
        elif old_status != STATUS_PASS and res.status == STATUS_PASS:
            diff.improvements.append((res.name, old_status, res.status))
        else:
            diff.changed.append((res.name, old_status, res.status))

    for name, old_status in baseline.items():
        if name not in current_names:
            diff.removed.append((name, old_status))

    return diff


def format_summary_table(
    results: Sequence[TestResult],
    *,
    pyrust_bin: Path,
    lib_test_dir: Path,
    allow_file: Path,
    timeout_s: float,
    baseline_diff: BaselineDiff | None = None,
) -> str:
    """Format the structured summary table printed first to stdout."""
    counts = summarize_counts(results)
    total_elapsed = sum(r.elapsed_s for r in results)

    lines: list[str] = [
        "=== CPython Lib/test Subset Summary ===",
        f"pyrust:     {pyrust_bin}",
        f"lib_test:   {lib_test_dir}",
        f"allow_file: {allow_file}",
        f"timeout:    {timeout_s:g}s | total_elapsed: {total_elapsed:.2f}s",
        (
            f"Counts: total={counts['total']} "
            f"PASS={counts[STATUS_PASS]} "
            f"FAIL={counts[STATUS_FAIL]} "
            f"TIMEOUT={counts[STATUS_TIMEOUT]} "
            f"ERROR={counts[STATUS_ERROR]} "
            f"MISSING={counts[STATUS_MISSING]} "
            f"BLOCKED={counts[STATUS_BLOCKED]}"
        ),
        "",
    ]

    test_col_w = max([len("TEST"), *(len(r.name) for r in results)], default=4)
    status_col_w = max(len("STATUS"), *(len(s) for s in ALL_STATUSES))
    time_col_w = max(len("TIME(s)"), 7)

    header = (
        f"{'TEST':<{test_col_w}}  "
        f"{'STATUS':<{status_col_w}}  "
        f"{'TIME(s)':>{time_col_w}}  "
        "DIAGNOSTIC"
    )
    sep = (
        f"{'-' * test_col_w}  "
        f"{'-' * status_col_w}  "
        f"{'-' * time_col_w}  "
        f"{'-' * 10}"
    )
    lines.append(header)
    lines.append(sep)

    if not results:
        lines.append("(no tests matched)")
    else:
        for res in results:
            diag = res.diagnostic or "-"
            lines.append(
                f"{res.name:<{test_col_w}}  "
                f"{res.status:<{status_col_w}}  "
                f"{res.elapsed_s:>{time_col_w}.2f}  "
                f"{diag}"
            )

    if baseline_diff is not None:
        lines.extend(["", "=== Baseline Comparison ==="])
        lines.append(f"baseline: {baseline_diff.baseline_path}")
        lines.append(
            f"Regressions={len(baseline_diff.regressions)} "
            f"Improvements={len(baseline_diff.improvements)} "
            f"Changed={len(baseline_diff.changed)} "
            f"New={len(baseline_diff.new)} "
            f"Removed={len(baseline_diff.removed)} "
            f"Unchanged={len(baseline_diff.unchanged)}"
        )
        if baseline_diff.regressions:
            lines.append("Regressions:")
            for name, old_s, new_s in baseline_diff.regressions:
                lines.append(f"  - {name}: {old_s} -> {new_s}")
        if baseline_diff.improvements:
            lines.append("Improvements:")
            for name, old_s, new_s in baseline_diff.improvements:
                lines.append(f"  + {name}: {old_s} -> {new_s}")
        if baseline_diff.changed:
            lines.append("Changed (non-pass):")
            for name, old_s, new_s in baseline_diff.changed:
                lines.append(f"  ~ {name}: {old_s} -> {new_s}")
        if baseline_diff.new:
            lines.append("New tests (not in baseline):")
            for name, cur_s in baseline_diff.new:
                lines.append(f"  * {name}: {cur_s}")
        if baseline_diff.removed:
            lines.append("Removed tests (in baseline only):")
            for name, old_s in baseline_diff.removed:
                lines.append(f"  x {name}: was {old_s}")

    return "\n".join(lines) + "\n"


def build_json_report(
    results: Sequence[TestResult],
    *,
    pyrust_bin: Path,
    lib_test_dir: Path,
    allow_file: Path,
    timeout_s: float,
    filter_substring: str | None = None,
    baseline_diff: BaselineDiff | None = None,
) -> dict[str, object]:
    """Build the structured JSON report payload."""
    payload: dict[str, object] = {
        "schema_version": SCHEMA_VERSION,
        "pyrust": str(pyrust_bin),
        "cpython_lib_test": str(lib_test_dir),
        "allow_file": str(allow_file),
        "timeout_s": timeout_s,
        "filter": filter_substring,
        "counts": summarize_counts(results),
        "total_elapsed_s": round(sum(r.elapsed_s for r in results), 4),
        "results": [asdict(r) for r in results],
    }
    if baseline_diff is not None:
        payload["baseline_comparison"] = baseline_diff.to_dict()
    return payload


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="cpython_subset.py",
        description=(
            "Opt-in curated CPython Lib/test subset pilot runner for PyRust. "
            "Always enforces BROWSER='' and a hard-coded GUI/browser/network blocklist."
        ),
    )
    parser.add_argument(
        "--pyrust",
        type=Path,
        default=None,
        help=(
            "Path to pyrust binary (defaults to $PYRUST_BIN, "
            "$CARGO_TARGET_DIR/debug/pyrust[.exe], or target/debug/pyrust[.exe])."
        ),
    )
    parser.add_argument(
        "--cpython-lib-test",
        type=Path,
        default=None,
        help=(
            "Path to CPython Lib/test directory (defaults to $CPYTHON_LIB_TEST "
            "or host Python's <stdlib>/test)."
        ),
    )
    parser.add_argument(
        "--allow-file",
        type=Path,
        default=DEFAULT_ALLOW_FILE,
        help=f"Path to allow-list file (default: {DEFAULT_ALLOW_FILE}).",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT_SECONDS,
        help=f"Per-test timeout in seconds (default: {DEFAULT_TIMEOUT_SECONDS:g}).",
    )
    parser.add_argument(
        "--filter",
        dest="filter_substring",
        type=str,
        default=None,
        help="Optional substring filter over allow-listed test module names.",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Optional path to write a structured JSON report.",
    )
    parser.add_argument(
        "--list",
        "--dry-run",
        dest="list_only",
        action="store_true",
        help=(
            "List resolved allow-listed test modules after blocklist and filter "
            "checks without running them (does not require Lib/test or pyrust)."
        ),
    )
    parser.add_argument(
        "--compare-baseline",
        type=Path,
        default=None,
        help="Optional baseline JSON report path to detect regressions and improvements.",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    if args.timeout <= 0:
        print(
            f"error: --timeout must be positive (got {args.timeout})",
            file=sys.stderr,
        )
        return 2

    try:
        allowed = load_allow_list(args.allow_file, check_blocklist=True)
    except SubsetError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    selected = filter_tests(allowed, args.filter_substring)

    if args.list_only:
        for name in selected:
            print(name)
        return 0

    try:
        lib_test_dir = resolve_cpython_lib_test(args.cpython_lib_test)
        pyrust_bin = find_pyrust_binary(args.pyrust)
        if not pyrust_bin.is_file():
            raise MissingPyrustBinaryError(
                f"pyrust binary not found: {pyrust_bin}\n"
                "Build debug pyrust with `cargo build` or pass --pyrust <path>."
            )
        baseline_map: dict[str, str] | None = None
        if args.compare_baseline is not None:
            baseline_map = load_baseline(args.compare_baseline)
    except SubsetError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    results = run_subset(
        pyrust_bin,
        lib_test_dir,
        selected,
        timeout_s=args.timeout,
    )

    baseline_diff: BaselineDiff | None = None
    if baseline_map is not None:
        baseline_diff = compare_with_baseline(
            results,
            baseline_map,
            baseline_path=str(args.compare_baseline),
        )

    summary = format_summary_table(
        results,
        pyrust_bin=pyrust_bin,
        lib_test_dir=lib_test_dir,
        allow_file=args.allow_file,
        timeout_s=args.timeout,
        baseline_diff=baseline_diff,
    )
    sys.stdout.write(summary)

    if args.json_out is not None:
        report = build_json_report(
            results,
            pyrust_bin=pyrust_bin,
            lib_test_dir=lib_test_dir,
            allow_file=args.allow_file,
            timeout_s=args.timeout,
            filter_substring=args.filter_substring,
            baseline_diff=baseline_diff,
        )
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(
            json.dumps(report, indent=2, sort_keys=False) + "\n",
            encoding="utf-8",
        )

    if baseline_diff is not None:
        return 1 if baseline_diff.regressions else 0

    all_passed = all(r.status == STATUS_PASS for r in results)
    return 0 if all_passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
