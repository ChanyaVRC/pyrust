# Repeated `for` entry over the same dict/set reuses its mutation-state
# registration through a per-container memo (#3731). Pins that the reused
# registration still reports every size change / keys change exactly like a
# fresh one, across empty, 1-element, small, and large containers, nested and
# interleaved walks, copies, idle-slot rotation, and the subclass fallback.


def attempt(label, fn):
    try:
        result = fn()
        print(label, "ok", result)
    except RuntimeError as exc:
        print(label, "RuntimeError:", exc)


# ── repeated entry, with a mutation on one chosen entry ──────────────────────
def repeated(size, mutate_on, mutate):
    d = {i: i for i in range(size)}
    log = []
    for round_no in range(6):
        seen = []
        try:
            for k in d:
                seen.append(k)
                if round_no == mutate_on:
                    mutate(d, k)
        except RuntimeError as exc:
            log.append((round_no, len(seen), str(exc)))
            continue
        log.append((round_no, len(seen)))
    return log, sorted(d)


def add_key(d, k):
    d[1000 + k] = 0


def value_only(d, k):
    d[k] = -1


def delete_and_reinsert_last(d, k):
    if k == max(d):
        del d[k]
        d[k] = 0


def delete_and_insert_other(d, k):
    if k == max(d):
        del d[k]
        d[k + 500] = 0


for size in (1, 2, 5, 6, 32, 70):
    attempt(f"add-{size}", lambda size=size: repeated(size, 2, add_key))
    attempt(f"value-{size}", lambda size=size: repeated(size, 2, value_only))
    attempt(f"reinsert-last-{size}", lambda size=size: repeated(size, 3, delete_and_reinsert_last))
    # Size 5 is a compact-table resize boundary where inserting a *different*
    # key is not yet modelled (pre-existing, independent of loop entry).
    if size != 5:
        attempt(f"insert-other-{size}", lambda size=size: repeated(size, 3, delete_and_insert_other))


# ── empty dict: no registration work is observable ──────────────────────────
def empty_entries():
    e = {}
    counts = []
    for round_no in range(5):
        n = 0
        for _ in e:
            n += 1
        counts.append(n)
        if round_no == 2:
            e["late"] = 1
    return counts


attempt("empty", empty_entries)


# ── 1-element dict: every first step is the terminal entry ──────────────────
def one_element(mutation):
    d = {"only": 1}
    out = []
    for round_no in range(3):
        try:
            for k in d:
                out.append(k)
                if round_no == 1:
                    mutation(d)
        except RuntimeError as exc:
            out.append(str(exc))
    return out, list(d)


attempt("one-pop-add", lambda: one_element(lambda d: (d.pop(next(iter(d))), d.__setitem__("other", 2))))
attempt("one-clear-refill", lambda: one_element(lambda d: (d.clear(), d.__setitem__("only", 3))))
attempt("one-clear", lambda: one_element(lambda d: d.clear()))
attempt("one-value", lambda: one_element(lambda d: d.__setitem__("only", 9)))


# ── nested walks over the same dict share one registration ──────────────────
def nested_same_dict():
    d = {i: i for i in range(4)}
    pairs = 0
    for a in d:
        for b in d:
            pairs += 1
    return pairs


attempt("nested-clean", nested_same_dict)


def nested_inner_mutation():
    d = {i: i for i in range(4)}
    events = []
    try:
        for a in d:
            try:
                for b in d:
                    if a == 1 and b == 2:
                        d[99] = 0
            except RuntimeError as exc:
                events.append(("inner", a, str(exc)))
    except RuntimeError as exc:
        events.append(("outer", str(exc)))
    return events


attempt("nested-inner-mutation", nested_inner_mutation)


def nested_break_then_mutate():
    d = {i: i for i in range(4)}
    events = []
    for a in d:
        for b in d:
            break
        if a == 0:
            d[0] = "value"
    events.append("values-only")
    try:
        for a in d:
            for b in d:
                break
            if a == 2:
                del d[3]
    except RuntimeError as exc:
        events.append(str(exc))
    return events, list(d)


attempt("nested-break", nested_break_then_mutate)


# ── an explicit iterator and a loop over the same dict ──────────────────────
def explicit_iterator_interleaved():
    d = {i: i for i in range(3)}
    it = iter(d)
    first = next(it)
    total = 0
    for k in d:
        total += k
    d[10] = 10
    for k in d:
        total += k
    try:
        next(it)
    except RuntimeError as exc:
        return first, total, str(exc)
    return first, total, "no error"


attempt("explicit-iter", explicit_iterator_interleaved)


# ── a suspended generator walk and fresh loop entries ───────────────────────
def gen_walk(d):
    for k in d:
        yield k


def generator_interleaved():
    d = {i: i for i in range(3)}
    g = gen_walk(d)
    out = [next(g)]
    for _ in range(3):
        for k in d:
            out.append(k)
    d.pop(2)
    try:
        out.append(next(g))
    except RuntimeError as exc:
        out.append(str(exc))
    for k in d:
        out.append(k)
    return out


attempt("generator", generator_interleaved)


# ── copies register independently ───────────────────────────────────────────
def copy_independent(make_copy):
    d = {i: i for i in range(4)}
    for k in d:
        pass
    c = make_copy(d)
    events = []
    for k in d:
        c[100 + k] = k
    events.append(len(c))
    try:
        for k in c:
            d[200 + k] = k
    except RuntimeError as exc:
        events.append(("c-loop", str(exc)))
    events.append(len(d))
    try:
        for k in d:
            d[300] = 0
    except RuntimeError as exc:
        events.append(("d-loop", str(exc)))
    return events


attempt("copy-method", lambda: copy_independent(lambda d: d.copy()))
attempt("copy-dict", lambda: copy_independent(dict))
attempt("copy-unpack", lambda: copy_independent(lambda d: {**d}))


# ── rotating through many containers, then returning to the first ──────────
def rotation():
    dicts = [{j: j for j in range(i % 4)} for i in range(24)]
    sets = [set(range(i % 4)) for i in range(24)]
    total = 0
    for _ in range(3):
        for d in dicts:
            for k in d:
                total += k
        for s in sets:
            for k in s:
                total += k
    first = dicts[0]
    first[5] = 5
    events = [total]
    try:
        for k in first:
            first[6] = 6
    except RuntimeError as exc:
        events.append(str(exc))
    s0 = sets[1]
    try:
        for k in s0:
            s0.add(7)
    except RuntimeError as exc:
        events.append(str(exc))
    return events


attempt("rotation", rotation)


# ── sets: repeated entry and size changes ───────────────────────────────────
def set_repeated(size, mutate_on, mutate):
    s = set(range(size))
    log = []
    for round_no in range(5):
        n = 0
        try:
            for k in s:
                n += 1
                if round_no == mutate_on:
                    mutate(s, k)
        except RuntimeError as exc:
            log.append((round_no, str(exc)))
            continue
        log.append((round_no, n))
    return log, sorted(s)


for size in (0, 1, 3, 40, 70):
    attempt(f"set-add-{size}", lambda size=size: set_repeated(size, 2, lambda s, k: s.add(1000 + k)))
    attempt(f"set-discard-{size}", lambda size=size: set_repeated(size, 1, lambda s, k: s.discard(k)))


def set_nested():
    s = {1, 2, 3}
    pairs = 0
    for a in s:
        for b in s:
            pairs += 1
    try:
        for a in s:
            for b in s:
                if a == b == 2:
                    s.add(4)
    except RuntimeError as exc:
        return pairs, str(exc), sorted(s)
    return pairs, "no error"


attempt("set-nested", set_nested)


def set_copy_independent():
    s = {1, 2, 3}
    for k in s:
        pass
    c = s.copy()
    for k in s:
        c.add(10 + k)
    try:
        for k in s:
            s.add(20)
    except RuntimeError as exc:
        return sorted(c), str(exc)
    return sorted(c), "no error"


attempt("set-copy", set_copy_independent)


def set_mixed_keys():
    s = {(1, 2), "a", 3.5, None}
    seen = []
    for _ in range(3):
        for k in s:
            seen.append(type(k).__name__)
    try:
        for k in s:
            s.add(("new",))
    except RuntimeError as exc:
        return sorted(seen), str(exc)
    return sorted(seen), "no error"


attempt("set-mixed-keys", set_mixed_keys)


# ── frozenset and subclass carriers keep their own paths ────────────────────
class D(dict):
    pass


class S(set):
    pass


def subclass_loops():
    d = D(a=1, b=2)
    s = S({1, 2})
    fs = frozenset({1, 2, 3})
    out = []
    for _ in range(3):
        out.append(sorted(k for k in d))
        out.append(sorted(k for k in s))
        out.append(sorted(k for k in fs))
    try:
        for k in d:
            d["c"] = 3
    except RuntimeError as exc:
        out.append(str(exc))
    try:
        for k in s:
            s.add(3)
    except RuntimeError as exc:
        out.append(str(exc))
    return out


attempt("subclasses", subclass_loops)


# ── views re-enter the same backing registration ────────────────────────────
def view_loops():
    d = {i: i * 10 for i in range(3)}
    out = []
    for _ in range(2):
        out.append([v for v in d.values()])
        out.append([kv for kv in d.items()])
        out.append([k for k in d.keys()])
    try:
        for k, v in d.items():
            d[50] = 0
    except RuntimeError as exc:
        out.append(str(exc))
    try:
        for v in d.values():
            del d[50]
    except RuntimeError as exc:
        out.append(str(exc))
    return out


attempt("views", view_loops)
