# CPython 3.12 parity tests for f-string replacement-field SyntaxError messages
# and inner source locations (issue #3435).


def full_attrs(exc):
    return (
        exc.filename,
        exc.lineno,
        exc.offset,
        exc.text,
        exc.end_lineno,
        exc.end_offset,
    )


def loc_attrs(exc):
    return (
        exc.filename,
        exc.lineno,
        exc.offset,
        exc.end_lineno,
        exc.end_offset,
    )


def check_full(label, src, mode="exec"):
    try:
        compile(src, "<p>", mode)
    except SyntaxError as exc:
        print(label, type(exc).__name__, ascii(exc.msg), ascii(full_attrs(exc)))
    else:
        print(label, "no error")


def check_loc(label, src, mode="exec"):
    try:
        compile(src, "<p>", mode)
    except SyntaxError as exc:
        print(label, type(exc).__name__, ascii(exc.msg), ascii(loc_attrs(exc)))
    else:
        print(label, "no error")


print("--- issue #3435 reproducer")
for src in [
    "x = f'{a b}'",
    "x = f'{1 +}'",
    "x = f'{)}'",
    "x = f'{'",
    "x = f'}'",
    "x = f'{lambda x: 1}'",
    "x = (f'{a b}'\n)",
]:
    check_full(ascii(src), src)

print("--- empty and delimiter-only fields")
for src in [
    "x = f'{}'",
    "x = f'{  }'",
    "x = f'{\n}'",
    "x = f'''{\n}'''",
    "x = f'{!r}'",
    "x = f'{:d}'",
    "x = f'{=}'",
    "x = f'{ = }'",
    "x = f'{!}'",
    "x = f'{!z}'",
    "x = f'{a!z}'",
    "x = f'{a!}'",
    "x = f'{a!5}'",
    "x = f'{a!sr}'",
]:
    check_full(ascii(src), src)

print("--- missing comma and trailing tokens")
for src in [
    "x = f'{a b c}'",
    "x = f'{1 2}'",
    "x = f'{a + b c}'",
    "x = f'{a, b c}'",
    "x = f'{a, b, c d}'",
    "x = f'{a b + c}'",
    "x = f'{a b +}'",
    "x = f'{a []}'",
    "x = f'{a ~1}'",
    "x = f'{a not 1}'",
    "x = f'{a {1}}'",
    "x = f'{(a) b}'",
    "x = f'{(a b)}'",
    "x = f'{(a b c)}'",
    "x = f'{[1, 2 3]}'",
    "x = f'{[a b]}'",
    "x = f'{f(a b)}'",
    "x = f'{a += 1}'",
    "x = f'{a; b}'",
    "x = f'{a if b else c d}'",
]:
    check_full(ascii(src), src)

print("--- incomplete and invalid expressions")
for src in [
    "x = f'{1 + 2 +}'",
    "x = f'{1 + 2 *}'",
    "x = f'{1 //}'",
    "x = f'{1 **}'",
    "x = f'{1 ==}'",
    "x = f'{1 not in}'",
    "x = f'{1 is not}'",
    "x = f'{a.}'",
    "x = f'{a if}'",
    "x = f'{a if b}'",
    "x = f'{a if b c}'",
    "x = f'{a if b else}'",
    "x = f'{1, 2 +}'",
    "x = f'{(1 + 2) +}'",
    "x = f'{(1 +)}'",
    "x = f'{[1 +]}'",
    "x = f'{f(1 +)}'",
    "x = f'{1 + (2 * 3 +)}'",
    "x = f'{not}'",
    "x = f'{-}'",
    "x = f'{def}'",
    "x = f'{pass}'",
    "x = f'{$}'",
    "x = f'{a $}'",
    "x = f'{1 + $}'",
    "x = f'{(a $)}'",
    "x = f'{0777}'",
    "x = f'{1 + 0777}'",
]:
    check_full(ascii(src), src)

print("--- debug, conversion, and format spec errors")
for src in [
    "x = f'{a b=}'",
    "x = f'{1 +=}'",
    "x = f'{1 + =}'",
    "x = f'{a = 1}'",
    "x = f'{a= b}'",
    "x = f'{a= 123}'",
    "x = f'{a + = 1}'",
    "x = f'{a b = 1}'",
    "x = f'{a!r b}'",
    "x = f'{a=!r b}'",
    "x = f'{a!r + 1}'",
    'x = f\'{a!r "hi"}\'',
    "x = f'{1 + !r}'",
    "x = f'{1 + !r b}'",
    "x = f'{1 + !z}'",
    "x = f'{a b !z}'",
    "x = f'{1 + :d}'",
    "x = f'{a b!r}'",
    "x = f'{a b:d}'",
    "x = f'{a:'",
    "x = f'{a:10'",
    "x = f'{a:10\n'",
    "x = f'{1 + :'",
    "x = f'{a:{1}'",
    "x = f'{a:{1 + }'",
    "x = f'{a!s'",
    "x = f'{a!z'",
    "x = f'{a!'",
    "x = f'{a='",
    "x = f'{1 + !z'",
]:
    check_full(ascii(src), src)

print("--- unmatched and unclosed delimiters")
for src in [
    "x = f'{]}'",
    "x = f'{a)}'",
    "x = f'{a]}'",
    "x = f'{(a]}'",
    "x = f'{[a)}'",
    "x = f'{(a}'",
    "x = f'{[a}'",
    "x = f'{ {1: 2)} }'",
    "x = f'{{a}'",
    "x = f'{{}}}'",
    "x = f'abc}def'",
    "x = f'{(1 + 2}'",
    "x = f'{(1 + 2'",
    "x = f'{a'",
    "x = f'{a +'",
    "x = f'{\n'",
    "x = f'{",
    "x = f'{a",
    "x = f'{(a",
    "x = f'{[a",
    "x = f'{ {a",
    "x = f'{a:10",
    'x = f\'{"\'',
    "x = f'''{'''",
    "x = f'''{a'''",
    "x = f'''{",
    "x = f'''{a",
    "x = f'''\n{\n'''",
    "x = f'''{a:10\n'''",
]:
    check_full(ascii(src), src)

print("--- unparenthesized lambda")
for src in [
    "x = f'{lambda: 1}'",
    "x = f'{lambda x: x + 1}'",
    "x = f'{lambda x, y=1: x + y}'",
    "x = f'{lambda x=1: x}'",
    "x = f'{lambda *a, **kw: 1}'",
    "x = f'{lambda x,: 1}'",
    "x = f'{lambda *: 1}'",
    "x = f'{1, lambda x: 1}'",
    "x = f'{a if b else lambda x: x}'",
    "x = f'{lambda x:}'",
    "x = f'{lambda}'",
    "x = f'{lambda x}'",
    "x = f'{lambda x=1}'",
    "x = f'{1 + lambda x: x}'",
]:
    check_full(ascii(src), src)

print("--- multiline triple-quoted f-strings")
for src in [
    "x = f'''hello\n  {a\n  b}\n'''",
    "x = f'''hello\n  {1 +\n  }\n'''",
    "x = f'''hello\n  {)}\n'''",
    "x = f'''hello\n  }\n'''",
    "x = f'''hello\n  {'''",
    "x = f'''hello\n  {a'''",
    "x = f'''\n  {\n  }'''",
    "x = f'''\n  {a +\n   b c}\n'''",
]:
    check_full(ascii(src), src)

# CPython 3.12.3 includes earlier lines of a triple-quoted f-string in `e.text`
# for single-line parser errors on later lines; verify exact message and span.
for src in [
    "x = f'''\n{a b}\n'''",
    "x = f'''hello\n  {1 +}\n'''",
    "x = f'''hello\n  {lambda x: 1}\n'''",
    "x = f'''hello\n  {}'''",
    'x = f\'\'\'\n{f"""\n  {a b}\n"""}\n\'\'\'',
]:
    check_loc(ascii(src), src)

print("--- nested f-strings and format specs")
for src in [
    'x = f\'{f"{a b}"}\'',
    'x = f\'{f"{1 +}"}\'',
    'x = f\'{f"{)}"}\'',
    'x = f\'{f"}"}\'',
    'x = f\'{f"{"}\'',
    'x = f\'{f"{lambda x: 1}"}\'',
    'x = f\'{1 + f"{a b}"}\'',
    'x = f\'{f"{a b}" +}\'',
    "x = f'{a:{b c}}'",
    "x = f'{a:{1 +}}'",
    "x = f'{a:{)}}'",
    "x = f'{a:{lambda x: 1}}'",
    "x = f'{a:{}}'",
    "x = f'{a:{b:{1 +}}}'",
]:
    check_full(ascii(src), src)

print("--- adjacent literals, raw f-strings, and modes")
for label, src, mode in [
    ("adj-str", "x = 'hi' f'{a b}'", "exec"),
    ("adj-fstr", "x = f'{1}' f'{a b}'", "exec"),
    ("adj-multiline", "x = (f'{1}'\n  f'{a b}')", "exec"),
    ("raw-rf", "x = rf'{a b}'", "exec"),
    ("raw-fr", "x = fr'{1 +}'", "exec"),
    ("eval-comma", "f'{a b}'", "eval"),
    ("eval-plus", "f'{1 +}'", "eval"),
    ("eval-rparen", "f'{)}'", "eval"),
    ("eval-open", "f'{'", "eval"),
    ("eval-rbrace", "f'}'", "eval"),
    ("eval-lambda", "f'{lambda x: 1}'", "eval"),
    ("single-comma", "x = f'{a b}'", "single"),
]:
    check_full(label, src, mode)

print("--- valid f-strings preserved")
a = 10
b = 20
print(f"{a + b}", f"{a=}", f"{a!r}", f"{a:04d}", f"{(lambda x: x + 1)(a)}")
print(f"{f'{a + b}'}", f"{a:{1 + 2}}", rf"\{a}", f"""{
    a + b  # comment
}""")
