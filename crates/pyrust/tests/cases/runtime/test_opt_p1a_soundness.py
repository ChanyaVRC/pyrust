# Runtime parity regression tests for Optimizer Overhaul Phase 1A (S1-S9).

# S9: Untaken expanding string methods must compile cleanly without huge
# allocations, while taken boundary cases preserve exact CPython semantics.
def s9_untaken_expanding(flag):
    if flag:
        return "a".zfill(10**9)
    if flag:
        return "a".center(10**9)
    if flag:
        return "a".ljust(10**9)
    if flag:
        return "a".rjust(10**9)
    if flag:
        return "\t".expandtabs(10**9)
    if flag:
        return ("a" * 100).replace("a", "b" * 100)
    return (
        len("a".zfill(4096)),
        len("a".zfill(4097)),
        len("\t".expandtabs(4096)),
        len("\t".expandtabs(4097)),
        "hello".replace("l", "L"),
    )


print("s9:", s9_untaken_expanding(False))


# S2: YieldFrom .send() payload must never clobber live locals/temps.
def s2_subgen():
    a = yield "first"
    b = yield f"got:{a}"
    return f"done:{a}:{b}"


def s2_outer(keep_val):
    sentinel = keep_val
    res = yield from s2_subgen()
    return (sentinel, keep_val, res)


g = s2_outer("untouched")
y1 = next(g)
y2 = g.send("payload1")
try:
    g.send("payload2")
except StopIteration as exc:
    print("s2:", y1, y2, exc.value)


# S1 & S7: except* temp liveness across MatchExceptStar / RaiseExceptStarResidual.
def s1_except_star(kind):
    tag = "before"
    seen = []
    try:
        try:
            if kind == 0:
                raise ExceptionGroup("eg", [ValueError("v1"), KeyError("k1")])
            else:
                raise ExceptionGroup("eg", [TypeError("t1")])
        except* ValueError as eg:
            seen.append(("val", tag, len(eg.exceptions)))
            tag = "after_val"
        except* KeyError as eg:
            seen.append(("key", tag, len(eg.exceptions)))
            tag = "after_key"
    except ExceptionGroup as residual:
        seen.append(("residual", tag, [type(e).__name__ for e in residual.exceptions]))
    return (tag, seen)


print("s1_0:", s1_except_star(0))
print("s1_1:", s1_except_star(1))


# S3: Loop-carried constants and zero-trip loop exits.
def s3_loop_carried(items):
    val = 10
    acc = 0
    for x in items:
        acc += val + x
        val = 100
    return (acc, val)


print("s3_empty:", s3_loop_carried([]))
print("s3_three:", s3_loop_carried([1, 2, 3]))


# S4: `not` inside loops with reused boolean expressions.
def s4_not_in_loop(limit):
    flag = False
    out = []
    i = 0
    while True:
        inv = not flag
        out.append((i, inv))
        if not inv:
            break
        flag = i + 1 >= limit
        i += 1
    return out


print("s4:", s4_not_in_loop(3))


# S5: String concat chains interleaved with unpacking (multi-write).
def s5_unpack_concat(pair):
    a = "x"
    b = "y"
    b, c = pair
    return (a + "1" + "2", b + c)


print("s5:", s5_unpack_concat((10, 20)))


# S6: Constant tuple construction where element values are also reused.
def s6_const_tuple_reuse(n):
    out = []
    for _ in range(n):
        x = 7
        y = 9
        t = (x, y)
        out.append((t, y + 1))
    return out


print("s6:", s6_const_tuple_reuse(2))


# S8: UnboundLocalError on dead/unused local reads must never be elided.
def s8_dead_move_unbound(assign):
    if assign:
        x = 42
    _ = x
    return "assigned"


print("s8_ok:", s8_dead_move_unbound(True))
try:
    s8_dead_move_unbound(False)
    print("s8_err: MISSING")
except UnboundLocalError:
    print("s8_err: UnboundLocalError")
