# Parity Test Cases

Python behavior parity scripts, run against both CPython 3.12 and pyrust by
`cargo test --release --test parity_compare` (outputs are diffed after
normalization).

## Harness

- Discovery: every `test_*.py` under this tree, recursively. Helper modules a
  fixture imports must NOT match `test_*.py` — prefix them with `_`.
- `PYRUST_PARITY_FILTER=<substring>` runs only fixtures whose path contains the
  substring (the per-fixture debugging loop).
- `PYRUST_PARITY_SHARD=<i>/<n>` runs a deterministic 1-indexed shard
  (`1 <= i <= n`) using round-robin partitioning (`idx % n == i - 1`) over the
  stably-sorted fixture list, spreading fast and slow directories evenly across
  shards with zero overlap and zero drops. Invalid specs (e.g. `0/4`, `5/4`,
  `1/0`, malformed strings) fail immediately with a descriptive error.
- `PYRUST_PARITY_LIST=1` runs in dry-run mode: prints each selected fixture's
  normalized relative path (one per line, forward-slash separated) followed by
  a `#`-prefixed summary line, and passes without spawning CPython or PyRust
  subprocesses. Accepts `1`/`true`/`yes`/`on` (enable) and
  `0`/`false`/`no`/`off`/empty/unset (disable); invalid values fail loudly.
- Selection order is strictly:
  `discover -> stable sort -> PYRUST_PARITY_FILTER -> PYRUST_PARITY_SHARD -> PYRUST_PARITY_LIST / run`.
  Examples:
  - List all fixtures:
    `PYRUST_PARITY_LIST=1 cargo test -p pyrust --test parity_compare compare_against_python_reference_for_all_py_tests -- --nocapture`
  - List shard 1 of 4:
    `PYRUST_PARITY_LIST=1 PYRUST_PARITY_SHARD=1/4 cargo test -p pyrust --test parity_compare compare_against_python_reference_for_all_py_tests -- --nocapture`
  - Run shard 2 of 4 for a filtered subset:
    `PYRUST_PARITY_FILTER=arithmetic/ PYRUST_PARITY_SHARD=2/4 cargo test -p pyrust --test parity_compare`
- `PYRUST_PARITY_JOBS=<n>` overrides the worker count (defaults to the
  machine's parallelism; `1` restores serial order). The CPython and pyrust
  runs of one fixture always stay sequential, so a fixture may use scratch
  files if their names are unique to that fixture.
- `PYRUST_PYTHON=/path/to/python` overrides interpreter discovery.
- Every child runs capped: 4 GiB of address space (`RLIMIT_AS`/`RLIMIT_DATA`,
  unix only) and a 120 s wall clock, so no fixture can exhaust the host. A
  fixture that trips either cap is reported as a failed run, not a hang.
  `PYRUST_PARITY_MEM_MB=<n>` and `PYRUST_PARITY_TIMEOUT_S=<n>` raise the caps
  for a fixture that legitimately needs more — prefer shrinking the fixture.
  Captured output is truncated at 64 MiB per stream (with a marker in the
  diff); fixtures should print orders of magnitude less than that.
- Ad-hoc interpreter runs outside the harness (repros, benches) should go
  through `tools/run-limited.sh -- <cmd>`, which applies the same caps.

## Directory taxonomy

Group by the *mechanism under test*, not by the syntax that happens to appear
in the script:

- `language/`, `functions/`: statements, control flow, operators, functions, f-strings
- `scoping/`: name resolution, closures, global/nonlocal
- `arithmetic/`, `ops/`, `operators/`: numeric semantics and operator dispatch
- `sequences/`, `string/`, `types/`, `builtins/`, `collections/`, `dunder/`, `method_dispatch/`:
  built-in types, their methods, and data-model protocol dispatch
- `classes/`, `pep695/`, `typing/`: class machinery, generics, typing surface
- `exceptions/`, `tracebacks/`: raising, handling, groups, traceback and
  PEP 657 presentation
- `generators/`, `async/`: generator/coroutine protocols and the event loop
- `optimizer/`, `compiler/`, `vm/`, `runtime/`, `performance/`: fixtures that
  pin interpreter-internal transformations (guarded optimizations, codegen
  shapes, iterator machinery) — name the mechanism in the file name
- `stdlib/`, `itertools/`: built-in module behavior
- `parser/`: syntax errors and grammar edges

When adding a fixture for a guarded optimization or a cached fast path, pin
BOTH sides: the fast path's result and at least one deopt/fallback edge.

## Naming and style

- Files must match `test_*.py`; name them `test_<mechanism>_<property>.py`.
- Start each fixture with a short comment saying what it pins and, when
  relevant, the PR/issue that introduced the machinery.
- Keep cases small and sectioned with `print` markers so a mismatch localizes
  by itself; thousands of loop iterations at most — parity runs measure
  correctness, not performance.
- Output must be platform-stable: no raw pointers/ids, no path-flavor
  (PosixPath/WindowsPath) assumptions, no dict-order assumptions beyond
  CPython's insertion-order guarantee, no locale/timezone dependence.
- These tests validate Python-language behavior, not byte-for-byte CPython
  traceback formatting (the harness strips caret underlines and `File`
  headers; assert on `tb_lineno` and messages instead).
