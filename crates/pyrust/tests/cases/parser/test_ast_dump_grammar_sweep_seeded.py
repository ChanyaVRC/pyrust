"""Deterministic fixed-seed grammar differential ast.dump & eval sweep (#4265).

Generates 12 deterministic batches (~820 programs) via `_grammar_gen` (no
`random` dependency), verifies bit-for-bit identical `ast.dump` digests,
attribute-bearing `ast.dump(..., include_attributes=True)` digests on a
representative subset, pure-expression `compile()` + `eval()` result digests,
and `SyntaxError` rejection of invalid syntax without panicking.
"""

import ast
import hashlib

import _grammar_gen


SEED = 0x5EED4265

BASE_EVAL_ENV = {
    "a": 7,
    "b": -3,
    "c": 5,
    "d": 2,
    "s": "pyrust",
    "xs": [1, 2, 3, 4],
    "ys": (10, 20, 30),
    "mp": {"k": 9, "m": 4},
}


def sha256_lines(lines):
    h = hashlib.sha256()
    for line in lines:
        h.update(line.encode("utf-8"))
        h.update(b"\n")
    return h.hexdigest()


def dump_batch(snippets, include_attributes=False):
    dumps = []
    for idx, src in enumerate(snippets):
        tree = ast.parse(src, filename=f"<gen:{idx}>", mode="exec")
        dumps.append(ast.dump(tree, include_attributes=include_attributes))
    return sha256_lines(dumps)


def eval_pure_batch(snippets):
    results = []
    for idx, src in enumerate(snippets):
        code = compile(src, f"<eval:{idx}>", "eval")
        env = dict(BASE_EVAL_ENV)
        val = eval(code, {"__builtins__": __builtins__}, env)
        results.append(f"{type(val).__name__}:{val!r}")
    return sha256_lines(results)


def check_invalid_batch(snippets):
    tags = []
    for idx, src in enumerate(snippets):
        try:
            ast.parse(src, filename=f"<bad:{idx}>", mode="exec")
            tags.append(f"{idx}:UNEXPECTED_OK")
        except IndentationError:
            tags.append(f"{idx}:IndentationError")
        except SyntaxError:
            tags.append(f"{idx}:SyntaxError")
    bad_ok = sum(1 for t in tags if t.endswith(":UNEXPECTED_OK"))
    return sha256_lines(tags), bad_ok


def main():
    batches = _grammar_gen.build_all_batches(SEED)
    total_valid = 0
    total_invalid = 0
    attr_subset = []

    for name, snippets in batches:
        if name == "12_invalid_syntax":
            digest, bad_ok = check_invalid_batch(snippets)
            total_invalid += len(snippets)
            print(f"batch {name}: count={len(snippets)} bad_ok={bad_ok} sha256={digest}")
            continue

        digest = dump_batch(snippets, include_attributes=False)
        total_valid += len(snippets)
        print(f"batch {name}: count={len(snippets)} ast_sha256={digest}")

        # Collect 4 representative snippets per valid batch for include_attributes=True
        attr_subset.extend(snippets[:4])

        if name == "03_eval_pure_expr":
            eval_digest = eval_pure_batch(snippets)
            print(f"batch {name}_eval: count={len(snippets)} eval_sha256={eval_digest}")

    attr_digest = dump_batch(attr_subset, include_attributes=True)
    print(f"subset include_attributes: count={len(attr_subset)} ast_attr_sha256={attr_digest}")
    print(f"totals: batches={len(batches)} valid={total_valid} invalid={total_invalid}")


main()
