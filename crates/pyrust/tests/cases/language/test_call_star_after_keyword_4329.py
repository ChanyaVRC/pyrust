# `*args` may follow keyword arguments in a call (PEP 448); plain positionals
# may not.  CPython evaluates every positional/`*` argument (in source order)
# before any keyword/`**` argument.
import ast


def log(x):
    print("eval", x)
    return x


def f(*a, **k):
    print(a, k)


class C:
    def m(self, *a, **k):
        print(a, k)


f(a=log("kw"), *log([1]))
f(log(0), x=log("kw"), *log([1]), y=log("y"), *log([2]), **log({"z": 1}))
C().m(x=log("kw"), *log([5]))
f(x=1, *[], **{})
f(*[1], x=1, *[2])

for src in [
    "f(x=1, *a)",
    "f(x=1, *a, y=2, *b, **kw)",
    "f(x=1, 2)",
    "f(x=1, *a, 2)",
    "f(**kw, 1)",
    "f(x=1, **kw, 2)",
    "f(**kw, *args)",
    "f(x=1, **kw, *args)",
    "f(**kw, y=1)",
]:
    for name, fn in (("compile", lambda s: compile(s, "<s>", "eval")), ("ast", ast.parse)):
        try:
            fn(src)
            print(name, src, "ok")
        except SyntaxError as e:
            print(name, src, e.msg, e.lineno)

print(ast.dump(ast.parse("f(x=1, *a, y=2)", mode="eval")))
print(f"{max(key=len, *['a', 'bcd'])}")
